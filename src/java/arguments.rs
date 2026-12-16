//! JVM 选项在编辑与启动时使用同一套校验。报错只指出位置和原因，不回显属性值或完整参数。

use anyhow::{Result, bail, ensure};
use regex::Regex;
use std::sync::LazyLock;

/// 仅用于绘制内存刻度。取不到物理内存时隐藏刻度，不擅自修改用户填写的上下限。
pub fn physical_mib() -> u32 {
    #[cfg(windows)]
    let bytes = {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: 传入按系统要求设置长度的结构体，调用期间独占且在返回后才读取。
        if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
            return 0;
        }
        status.ullTotalPhys
    };
    #[cfg(target_os = "macos")]
    let bytes = {
        let mut bytes = 0_u64;
        let mut size = size_of::<u64>();
        // SAFETY: 只读 hw.memsize，输出缓存及长度在系统调用期间均有效，最后两个空参数禁止写系统配置。
        let result = unsafe {
            libc::sysctlbyname(
                c"hw.memsize".as_ptr(),
                (&raw mut bytes).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if result != 0 || size != size_of::<u64>() {
            return 0;
        }
        bytes
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let bytes = {
        // SAFETY: 两次 sysconf 仅查询本机物理页数与页大小，无指针参数。
        let (pages, page_size) = unsafe {
            (
                libc::sysconf(libc::_SC_PHYS_PAGES),
                libc::sysconf(libc::_SC_PAGESIZE),
            )
        };
        if pages <= 0 || page_size <= 0 {
            return 0;
        }
        (pages as u64).saturating_mul(page_size as u64)
    };
    (bytes / 1_048_576).min(u32::MAX as u64) as u32
}

/// 仅允许确实接收独立值的 Java 选项使用下一项，不能让后续的主类或加载器参数成为操作数。
fn takes_value(key: &str) -> bool {
    matches!(
        key,
        "--add-opens"
            | "--add-exports"
            | "--add-reads"
            | "--add-modules"
            | "--enable-native-access"
            | "--limit-modules"
            | "--enable-final-field-mutation"
            | "--illegal-final-field-mutation"
            | "--illegal-native-access"
            | "--sun-misc-unsafe-memory-access"
            | "--finalization"
    )
}

/// 模块名与包名允许 Unicode 字母、数字、下划线、美元符号和分段符号，拒绝空项和参数文件。
fn valid_operand(key: &str, value: &str) -> bool {
    static NAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A[\p{L}\p{N}_$]+(?:[.-][\p{L}\p{N}_$]+)*\z").expect("固定模块名正则")
    });
    let name = |v: &str| NAME.is_match(v);
    let list = |v: &str| v.split(',').all(name);
    match key {
        "--add-opens" | "--add-exports" => {
            value.split_once('=').is_some_and(|(source, targets)| {
                source
                    .split_once('/')
                    .is_some_and(|(module, package)| name(module) && name(package))
                    && list(targets)
            })
        }
        "--add-reads" => value
            .split_once('=')
            .is_some_and(|(source, targets)| name(source) && list(targets)),
        _ => list(value),
    }
}

/// 只比较 -D 的键名。属性值可以包含目录、连字符、等号和经引号包裹的空格。
fn reserved_property(key: &str) -> bool {
    matches!(
        key,
        // JVM 自身的加载、入口与安全配置。
        "java.class.path" | "java.system.class.loader" | "java.library.path" | "java.home"
            | "user.dir" | "sun.boot.class.path" | "sun.boot.library.path" | "jdk.boot.class.path.append"
            | "sun.java.command" | "sun.java.launcher" | "java.ext.dirs" | "java.endorsed.dirs"
            | "java.security.manager" | "java.security.properties" | "java.util.logging.manager"
            | "java.util.logging.config.class"
            // 游戏依赖的原生目录、日志与平台判定。
            | "os.name" | "os.version" | "jna.tmpdir" | "jna.boot.library.path" | "jna.library.path"
            | "org.lwjgl.librarypath" | "org.lwjgl.system.sharedlibraryextractpath"
            // 三种本机库统一从全局微调页取值，防止 JVM 参数与选定的路径相互覆盖。
            | "org.lwjgl.glfw.libname" | "org.lwjgl.openal.libname" | "org.lwjgl.sdl.libname"
            | "io.netty.native.workdir" | "log4j.configurationfile" | "log4j2.configurationfile"
            | "log4j.configuration"
            // Mod 加载器查找游戏、模组及依赖所使用的属性。
            | "fabricmcemu" | "fabric.addmods" | "fabric.classpathgroups" | "fabric.remapclasspathfile"
            | "fabric.gamejarpath" | "fabric.systemlibraries" | "quilt.loader.addmods"
            | "quilt.loader.gamejarpath" | "quilt.loader.classpathgroups"
            | "quilt.loader.remapclasspathfile" | "quilt.loader.systemlibraries" | "librarydirectory"
            | "ignorelist" | "mergemodules" | "legacyclasspath" | "legacyclasspath.file"
            | "fml.pluginlayerlibraries" | "fml.gamelayerlibraries" | "fml.modfolders"
    ) || [
        "minecraft.launcher.",
        "jdk.module.",
        "fabric.gamejarpath.",
        "quilt.loader.gamejarpath.",
        "com.sun.management.",
    ]
    .iter()
    .any(|prefix| key.starts_with(prefix))
}

/// 返回 true 表示还需要下一项作为值。其余选项必须在自己这一项内表达完整。
fn check_option(arg: &str) -> Result<bool> {
    ensure!(!arg.starts_with('@'), "不能引用外部参数文件。");
    ensure!(
        arg.starts_with('-') && arg != "-" && arg != "--",
        "需要独立的 JVM 选项，不能指定主类或游戏参数。"
    );
    let (key, value) = arg
        .split_once('=')
        .map_or((arg, None), |(k, v)| (k, Some(v)));
    if takes_value(key) {
        if let Some(value) = value {
            ensure!(valid_operand(key, value), "选项缺少值或值的格式不正确。");
        }
        return Ok(value.is_none());
    }

    // 只对选项名折叠大小写。传递给 JVM 的原始大小写与内容保持不变。
    let lower = key.to_ascii_lowercase();
    let mut fields = lower.split(':');
    let flag = fields.next().unwrap_or_default();
    ensure!(
        flag != "-" && flag != "--" && !flag.contains(char::is_whitespace),
        "选项名无效，请用空白分隔不同选项。"
    );
    // 输入内存开关时可能在 -Xm 处停顿，不能让这段不完整的前缀通过延迟保存后影响下次启动。
    ensure!(
        flag != "-xm",
        "内存选项未写完整，请在「内存分配」中设置堆大小。"
    );
    if arg.starts_with("-D") {
        ensure!(
            key.len() > 2 && !key.contains(char::is_whitespace),
            "系统属性缺少有效的属性名。"
        );
        ensure!(
            !reserved_property(&lower[2..]),
            "该系统属性由启动器或加载器管理。"
        );
        return Ok(false);
    }

    // -XX 的布尔开关带正负号，字符串还支持 :=，两者都需提取真正的高级选项名称。
    let xx = if flag == "-xx" {
        let raw = fields.next().unwrap_or_default();
        let option = raw.strip_prefix(['+', '-']).unwrap_or(raw);
        ensure!(
            !option.is_empty() && !option.contains(char::is_whitespace),
            "请填写有效的 JVM 高级选项名。"
        );
        option
    } else {
        ""
    };
    if ["-xms", "-xmx", "-xsoftmx", "-ms", "-mx"]
        .iter()
        .any(|prefix| flag.starts_with(prefix))
        || matches!(
            xx,
            "initialheapsize"
                | "minheapsize"
                | "maxheapsize"
                | "softmaxheapsize"
                | "ergoheapsizelimit"
                | "maxram"
                | "initialrampercentage"
                | "minrampercentage"
                | "maxrampercentage"
                | "initialramfraction"
                | "minramfraction"
                | "maxramfraction"
                | "defaultmaxramfraction"
        )
    {
        bail!("请在「内存分配」中设置初始和最大堆内存。");
    }

    // 禁止代理、替换虚拟机、外部选项文件以及异常回调。堆以外的 GC 和虚拟机调优仍可使用。
    if matches!(
        flag,
        "-javaagent" | "-agentlib" | "-agentpath" | "-xxaltjvm" | "-xoptionsfile"
    ) || flag.starts_with("-xrun")
        || flag.starts_with("-j-")
        || lower.starts_with("-xdump:tool")
        || matches!(
            xx,
            "onerror" | "onoutofmemoryerror" | "vmoptionsfile" | "flags" | "jvmcilibpath"
        )
        || lower == "-xx:+enabledynamicagentloading"
    {
        bail!("不能加载代理、引入外部选项或执行外部程序。");
    }

    // 玩家只能追加 JVM 参数，游戏启动模式、类路径、身份绑定和加载器参数始终由启动器创建。
    if matches!(
        flag,
        "-cp"
            | "-classpath"
            | "--class-path"
            | "-jar"
            | "-m"
            | "--module"
            | "-p"
            | "--module-path"
            | "--upgrade-module-path"
            | "--patch-module"
            | "--source"
            | "--main-class"
            | "-d"
            | "--describe-module"
            | "--dry-run"
            | "--list-modules"
            | "--validate-modules"
            | "-version"
            | "--version"
            | "-help"
            | "--help"
            | "--help-extra"
            | "-h"
            | "-?"
            | "-x"
            | "-fullversion"
            | "-xinternalversion"
            | "--disable-@files"
            | "--username"
            | "--gamedir"
            | "--assetsdir"
            | "--assetindex"
            | "--uuid"
            | "--accesstoken"
            | "--clientid"
            | "--xuid"
            | "--usertype"
            | "--versiontype"
            | "--session"
            | "--userproperties"
            | "--profileproperties"
            | "--launchtarget"
            | "--tweakclass"
            | "--installclient"
    ) || flag.starts_with("-xbootclasspath")
        || flag.starts_with("--fml.")
        || lower == "-xshare:dump"
    {
        bail!("不能修改启动入口、类路径、账号或加载器参数。");
    }
    Ok(false)
}

/// 按独立参数分词，保留 Windows 路径反斜线。仅配对的单、双引号有界定功能，不调用 shell。
pub fn parse_arguments(text: &str) -> Result<Vec<String>> {
    let mut result: Vec<String> = Vec::new();
    let mut input = text.chars().peekable();
    let mut index = 0;
    let mut pending = false;
    while input.peek().is_some() {
        if input.peek().is_some_and(|c| c.is_whitespace()) {
            input.next();
            continue;
        }
        let mut arg = String::new();
        let mut quote = None;
        index += 1;
        for c in input.by_ref() {
            if quote.is_none() && c.is_whitespace() {
                break;
            }
            ensure!(
                !matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'),
                "第 {index} 项有误，引号未闭合，参数不能跨行。"
            );
            ensure!(
                !c.is_control() || c == '\t',
                "第 {index} 项有误，参数含有无效控制字符。"
            );
            if quote.is_none() && matches!(c, '\'' | '"') {
                quote = Some(c);
            } else if Some(c) == quote {
                quote = None;
            } else {
                arg.push(c);
            }
        }
        ensure!(quote.is_none(), "第 {index} 项有误，引号未闭合。");

        // 旧 JVM 可能忽略未知选项，把后面的独立值当成主类。较新选项统一合并为 key=value。
        if pending {
            let key = result.last_mut().expect("等待值时已存入选项");
            ensure!(
                valid_operand(key, &arg),
                "第 {} 项有误，选项缺少值或下一项格式不正确。",
                index - 1
            );
            pending = false;
            if !key.starts_with("--add-")
                && key != "--enable-native-access"
                && key != "--limit-modules"
            {
                key.push('=');
                key.push_str(&arg);
                continue;
            }
        } else {
            pending = check_option(&arg)
                .map_err(|error| anyhow::anyhow!("第 {index} 项有误，{error}"))?;
        }
        result.push(arg);
    }
    ensure!(!pending, "第 {index} 项有误，选项缺少值。");
    Ok(result)
}
