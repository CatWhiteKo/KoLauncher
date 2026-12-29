//! 自动选择与设置页共用的候选来源。只把系统登记、常见安装位置和玩家已选的路径交给 JVM 探测。
//! 其他磁盘位置由 portable 单独只读扫描，不能直接成为自动执行的候选。

use super::{
    Requirement, Runtime, path_key, portable,
    runtime::{self, JAVA, Managed, candidate, probe_candidate},
};
use crate::job::Job;
use anyhow::{Result, ensure};
use rayon::{ThreadPool, ThreadPoolBuilder, prelude::*};
use regex::Regex;
use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
    thread,
};

/// JVM 并发开销远高于简单文件读取，限制每轮最多四个探测进程，避免与游戏或下载任务抢占资源。
fn probe_pool() -> Result<ThreadPool> {
    let cpu = thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1);
    Ok(ThreadPoolBuilder::new()
        .num_threads((cpu / 2).clamp(1, 4))
        .thread_name(|n| format!("java-probe-{n}"))
        .build()?)
}

/// 本地构建按完整数字版本和构建号比较。先收集名字，自动选择命中后不再读取更早版本的文件。
fn managed_versions(job: &Job) -> Vec<Managed> {
    let Some(root) = runtime::root().filter(|path| runtime::plain_dir(path)) else {
        return Vec::new();
    };
    let mut versions = Vec::new();
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        if job.cancelled() {
            break;
        }
        let Some(version) = entry.file_name().to_str().and_then(Managed::parse) else {
            continue;
        };
        if runtime::plain_dir(&entry.path()) {
            versions.push(version);
        }
    }
    versions.sort_by(|a, b| {
        b.parts
            .cmp(&a.parts)
            .then_with(|| b.build.cmp(&a.build))
            .then_with(|| a.id.cmp(&b.id))
    });
    versions
}

/// 子目录只展开一层；先排序再添加候选，确保相同环境中自动选择结果可复现。
fn subdirs(path: &Path, job: &Job) -> Vec<PathBuf> {
    if !path.is_absolute() || runtime::excluded(path, false) || job.cancelled() {
        return Vec::new();
    }
    let mut paths: Vec<_> = fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .take_while(|_| !job.cancelled())
        .map(|item| item.path())
        .filter(|p| p.is_dir())
        .collect();
    paths.sort();
    paths
}

fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}

/// IDE 只在有产品标识且位于约定安装位置时尝试其自带运行环境。
#[cfg(not(target_os = "macos"))]
fn collect_tools(base: &Path, bundled: &mut Vec<PathBuf>, job: &Job) {
    for ide in subdirs(base, job) {
        let name = filename(&ide);
        let recognized = [
            "idea", "intellij", "pycharm", "webstorm", "clion", "datagrip",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
            || (name.starts_with("android") && name.contains("studio"));
        if recognized && ide.join("product-info.json").is_file() {
            bundled.push(ide.join("jbr"));
        }
    }
}

/// 对安装、组件和工具路径分别分组，最后保持独立安装优先于 IDE 自带版本的约定。
#[derive(Default)]
struct Locations {
    homes: Vec<PathBuf>,
    roots: Vec<PathBuf>,
    bundled: Vec<PathBuf>,
    minecraft: Vec<PathBuf>,
}

fn variable(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

#[cfg(windows)]
fn registered_homes(locations: &mut Locations, job: &Job) {
    use winreg::{
        RegKey,
        enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE},
    };

    // 注册表中只取目录值，绝不读取或解析软件的卸载命令。
    let children = |key: &RegKey| -> Vec<RegKey> {
        key.enum_keys()
            .take_while(|_| !job.cancelled())
            .flatten()
            .filter_map(|name| key.open_subkey(name).ok())
            .collect()
    };
    let location = |key: &RegKey, name: &str| -> Option<PathBuf> {
        let path = PathBuf::from(key.get_value::<String, _>(name).ok()?);
        path.is_absolute().then_some(path)
    };
    let jdk = Regex::new(r"(?i)\b(openjdk|jdk|jre|temurin|corretto|zulu|liberica|graalvm)\b")
        .expect("固定 Java 软件名称正则");
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let Ok(software) = RegKey::predef(hive).open_subkey("SOFTWARE") else {
            continue;
        };
        for view in [r"JavaSoft", r"WOW6432Node\JavaSoft"] {
            for product in [
                "JDK",
                "JRE",
                "Java Development Kit",
                "Java Runtime Environment",
            ] {
                if job.cancelled() {
                    return;
                }
                if let Ok(key) = software.open_subkey(format!(r"{view}\{product}")) {
                    locations.homes.extend(
                        children(&key)
                            .iter()
                            .filter_map(|v| location(v, "JavaHome")),
                    );
                }
            }
        }
        if let Ok(key) = software.open_subkey("JetBrains") {
            for app in children(&key) {
                for version in children(&app) {
                    if let Some(ide) = location(&version, "") {
                        locations.bundled.push(ide.join("jbr"));
                    }
                }
            }
        }
        let Ok(apps) = software.open_subkey(r"Microsoft\Windows\CurrentVersion\Uninstall") else {
            continue;
        };
        // 已安装程序列表可能很长，逐个打开和释放句柄，在条目之间检查取消。
        for name in apps.enum_keys().flatten() {
            if job.cancelled() {
                return;
            }
            let Ok(app) = apps.open_subkey(name) else {
                continue;
            };
            let Some(root) = location(&app, "InstallLocation") else {
                continue;
            };
            let Ok(name) = app.get_value::<String, _>("DisplayName") else {
                continue;
            };
            if jdk.is_match(&name) {
                locations.homes.push(root);
            } else if ["Android Studio", "IntelliJ", "PyCharm"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
            {
                locations.bundled.push(root.join("jbr"));
            } else if name.starts_with("DBeaver") {
                locations.bundled.push(root.join("jre"));
            }
        }
    }
}

#[cfg(windows)]
fn system_locations(locations: &mut Locations, home: Option<&Path>, job: &Job) {
    registered_homes(locations, job);
    let mut programs: Vec<_> = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(variable)
        .collect();
    if let Some(local) = variable("LOCALAPPDATA") {
        programs.push(local.join("Programs"));
        locations.minecraft.push(
            local.join(
                "Packages/Microsoft.4297127D64EC6_8wekyb3d8bbwe/LocalCache/Local/game/runtime",
            ),
        );
    }
    // 其他盘仅在固定磁盘的标准软件位置查找，不打开网络盘、移动设备和光驱。
    for drive in portable::fixed_drives() {
        programs.push(drive.join("Program Files"));
        programs.push(drive.join("Program Files (x86)"));
    }
    let mut seen = HashSet::new();
    for root in programs {
        if job.cancelled() {
            return;
        }
        if !seen.insert(path_key(&root)) {
            continue;
        }
        for vendor in [
            "Java",
            "Eclipse Adoptium",
            "Microsoft",
            "Zulu",
            "BellSoft",
            "Amazon Corretto",
            "Semeru",
        ] {
            locations.roots.push(root.join(vendor));
        }
        collect_tools(&root.join("JetBrains"), &mut locations.bundled, job);
        locations
            .bundled
            .push(root.join("Android/Android Studio/jbr"));
        locations
            .minecraft
            .push(root.join("Minecraft Launcher/runtime"));
        // 较早的官方启动器把 Java 8 放在 Minecraft/runtime/jre-x64/1.8.0_25。
        // 只在约定安装位置查找，不把整盘扫描到的未知程序加入自动启动。
        locations.minecraft.push(root.join("Minecraft/runtime"));
    }
    // Scoop 的 current 链接与版本子目录可能指向同个文件，后续按程序规范路径去重。
    if let Some(scoop) = variable("SCOOP").or_else(|| home.map(|p| p.join("scoop"))) {
        for app in subdirs(&scoop.join("apps"), job) {
            let name = filename(&app);
            if name.contains("jdk")
                || name.contains("jre")
                || ["temurin", "zulu", "graalvm"]
                    .iter()
                    .any(|p| name.starts_with(p))
            {
                locations.roots.push(app);
            }
        }
    }
    if let Some(roaming) = variable("APPDATA") {
        locations.minecraft.push(roaming.join(".minecraft/runtime"));
        locations.roots.push(roaming.join("PrismLauncher/java"));
        locations
            .roots
            .push(roaming.join("com.modrinth.theseus/meta/java"));
    }
}

#[cfg(unix)]
fn system_locations(locations: &mut Locations, home: Option<&Path>, _job: &Job) {
    // 用户安装工具优先采用其配置的根目录，未声明时再使用约定安装位置。
    let data = variable("XDG_DATA_HOME").or_else(|| home.map(|p| p.join(".local/share")));
    let candidates = variable("SDKMAN_CANDIDATES_DIR").or_else(|| {
        variable("SDKMAN_DIR")
            .or_else(|| home.map(|p| p.join(".sdkman")))
            .map(|p| p.join("candidates"))
    });
    if let Some(base) = candidates {
        locations.roots.push(base.join("java"));
    }
    for (name, default, relative) in [
        ("JENV_ROOT", ".jenv", "versions"),
        ("ASDF_DATA_DIR", ".asdf", "installs/java"),
    ] {
        if let Some(base) = variable(name).or_else(|| home.map(|p| p.join(default))) {
            locations.roots.push(base.join(relative));
        }
    }
    if let Some(mise) = variable("MISE_DATA_DIR").or_else(|| data.as_ref().map(|p| p.join("mise")))
    {
        locations.roots.push(mise.join("installs/java"));
    }
    #[cfg(target_os = "macos")]
    {
        locations
            .roots
            .push("/Library/Java/JavaVirtualMachines".into());
        if let Some(home) = home {
            let support = home.join("Library/Application Support");
            locations
                .roots
                .push(home.join("Library/Java/JavaVirtualMachines"));
            locations.roots.push(support.join("PrismLauncher/java"));
            locations
                .roots
                .push(support.join("com.modrinth.theseus/meta/java"));
            locations.minecraft.push(support.join("minecraft/runtime"));
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        use std::io::Read;

        // Debian、RPM 系统只读 alternatives 的程序路径，不调用系统管理命令或执行记录中的参数。
        locations.homes.extend(
            [
                "/etc/alternatives/java",
                "/usr/bin/java",
                "/usr/local/bin/java",
            ]
            .map(PathBuf::from),
        );
        for filename in [
            "/var/lib/dpkg/alternatives/java",
            "/var/lib/alternatives/java",
        ] {
            let mut data = String::new();
            if let Ok(file) = fs::File::open(filename)
                && file.take(256 * 1024).read_to_string(&mut data).is_ok()
            {
                locations.homes.extend(
                    data.lines()
                        .filter(|line| line.starts_with('/') && line.ends_with("/bin/java"))
                        .map(PathBuf::from),
                );
            }
        }
        locations.roots.extend(
            [
                "/usr/lib/jvm",
                "/usr/lib64/jvm",
                "/usr/local/lib/jvm",
                "/usr/java",
                "/usr/local/java",
                "/opt/java",
                "/opt/jdk",
            ]
            .map(PathBuf::from),
        );
        let mut tools = vec![PathBuf::from("/opt"), PathBuf::from("/usr/local")];
        if let Some(home) = home {
            locations.roots.push(home.join(".local/lib/jvm"));
            locations.roots.push(
                home.join(".var/app/org.prismlauncher.PrismLauncher/data/PrismLauncher/java"),
            );
            locations.minecraft.push(home.join(".minecraft/runtime"));
            locations
                .minecraft
                .push(home.join(".var/app/com.mojang.Minecraft/.minecraft/runtime"));
            tools.push(home.join(".local/opt"));
        }
        if let Some(data) = data {
            locations.roots.push(data.join("PrismLauncher/java"));
            locations
                .roots
                .push(data.join("com.modrinth.theseus/meta/java"));
            tools.push(data.join("JetBrains/Toolbox/apps"));
        }
        for base in tools {
            collect_tools(&base, &mut locations.bundled, _job);
        }
    }
}

fn system_paths(job: &Job) -> Vec<PathBuf> {
    let mut locations = Locations::default();
    // PATH 内每个目录分别尝试，系统默认 Java 版本不符时仍能找到后续的其他安装。
    locations.homes.extend(
        ["JAVA_HOME", "JDK_HOME", "JRE_HOME", "GRAALVM_HOME"]
            .into_iter()
            .filter_map(variable),
    );
    if let Some(paths) = env::var_os("PATH") {
        locations.homes.extend(
            env::split_paths(&paths)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(JAVA)),
        );
    }
    let versioned = Regex::new(r"\A(JAVA|JDK|JRE)(_?[0-9]+_HOME|_HOME_[0-9]+(_[A-Z0-9]+)?)\z")
        .expect("固定 Java 环境变量正则");
    for (name, value) in env::vars_os() {
        if name.to_str().is_some_and(|v| versioned.is_match(v)) {
            locations.homes.push(value.into());
        }
    }
    let home = env::home_dir();
    if let Some(home) = &home {
        locations.roots.push(home.join(".jdks"));
    }
    if let Some(gradle) =
        variable("GRADLE_USER_HOME").or_else(|| home.as_ref().map(|p| p.join(".gradle")))
    {
        locations.roots.push(gradle.join("jdks"));
    }
    system_locations(&mut locations, home.as_deref(), job);

    // 官方启动器可能采用「组件 / 平台 / 组件」嵌套布局，也兼容直接放在 runtime 下的 JDK。
    #[cfg(windows)]
    let platforms = ["windows-x64", "windows-x86", "windows-arm64"];
    #[cfg(target_os = "macos")]
    let platforms = ["mac-os", "mac-os-arm64"];
    #[cfg(all(unix, not(target_os = "macos")))]
    let platforms = ["linux", "linux-i386", "linux-arm64"];
    for base in locations.minecraft {
        for component in subdirs(&base, job) {
            let Some(name) = component.file_name() else {
                continue;
            };
            for platform in platforms {
                let folder = component.join(platform).join(name);
                #[cfg(target_os = "macos")]
                locations.homes.push(folder.join("jre.bundle"));
                locations.homes.push(folder);
            }
            #[cfg(windows)]
            if name.eq_ignore_ascii_case("jre-x64") || name.eq_ignore_ascii_case("jre-x86") {
                // 旧目录需多展开一层，只接受完整的 Java 8 更新号。优先保留新布局的运行时。
                for home in subdirs(&component, job) {
                    if filename(&home)
                        .strip_prefix("1.8.0_")
                        .is_some_and(|update| {
                            !update.is_empty() && update.bytes().all(|c| c.is_ascii_digit())
                        })
                    {
                        locations.bundled.push(home);
                    }
                }
            }
            locations.homes.push(component);
        }
    }
    let mut seen = HashSet::new();
    for root in locations.roots {
        if job.cancelled() {
            break;
        }
        if seen.insert(path_key(&root)) {
            let children = subdirs(&root, job);
            locations.homes.push(root);
            locations.homes.extend(children);
        }
    }
    locations.homes.extend(locations.bundled);
    locations.homes
}

/// 主动保存的额外路径可以位于任意目录，但绝不将整盘发现的未确认程序带入自动启动。
pub(super) fn candidates(
    extra: &[PathBuf],
    list_all: bool,
    attempted: &mut HashSet<String>,
    job: &Job,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut append = |path: PathBuf| {
        if attempted.insert(path_key(&path)) {
            paths.push(path);
        }
    };
    for saved in extra {
        if job.cancelled() {
            return Vec::new();
        }
        if let Some(path) = candidate(saved, true)
            && (list_all || runtime::managed_entry(&path).is_none())
        {
            append(path);
        }
    }
    if list_all {
        for version in managed_versions(job) {
            if let Some(path) = version.entry() {
                append(path);
            }
        }
    }
    for location in system_paths(job) {
        if job.cancelled() {
            break;
        }
        if let Some(path) = candidate(&location, false) {
            append(path);
        }
    }
    paths
}

/// 某个候选不存在或无法运行是正常的查找分支。仅记录实际试运行失败的路径和原因，不输出 JVM 属性。
fn try_probe(path: &Path, job: &Job) -> Option<Runtime> {
    if job.cancelled() {
        return None;
    }
    probe_candidate(path, job)
        .map_err(|reason| {
            if !job.cancelled() {
                eprintln!("无法核验 Java（{}）{reason:#}", path.display());
            }
        })
        .ok()
}

/// 先尊重用户的显式顺序。只有这些路径都不可用，才在受管目录与系统中做自动匹配。
pub(crate) fn select<'a>(
    requirement: Requirement,
    preferred: impl IntoIterator<Item = &'a Path>,
    job: &Job,
) -> Result<Option<Runtime>> {
    job.check()?;
    let recommended = requirement.major();
    ensure!(
        requirement == Requirement::Game(0) || recommended >= super::MIN_MAJOR,
        "游戏要求的 Java 主版本不受支持。"
    );
    let mut attempted = HashSet::new();
    // 先按实例、全局的顺序核验。只要客户端运行时可用，就不因主版本不同而替换玩家的选择。
    for path in preferred {
        job.check()?;
        if let Some(entry) = candidate(path, true)
            && attempted.insert(path_key(&entry))
            && let Some(selected) = try_probe(&entry, job)
            && requirement.accepts(&selected)
        {
            return Ok(Some(selected));
        }
    }
    // 首次准备之前只预览玩家明确选过的路径。没有版本清单就不探测系统候选，
    // 更不能把 0 当作排序基准，误选本机最低版本并把它显示为将要使用的 Java。
    if requirement == Requirement::Game(0) {
        job.check()?;
        return Ok(None);
    }
    // 先按补丁和构建号从新到旧查找受管推荐版。其他版本暂不执行，系统也可能装有推荐版。
    let mut managed_fallbacks = Vec::new();
    for managed in managed_versions(job) {
        job.check()?;
        let major = managed.parts[0];
        if !requirement.accepts_major(major) {
            continue;
        }
        let Some(entry) = managed.entry() else {
            continue;
        };
        if !attempted.insert(path_key(&entry)) {
            continue;
        }
        if major != recommended {
            managed_fallbacks.push((major, entry));
        } else if let Some(selected) = try_probe(&entry, job).filter(|entry| entry.compatible(major)) {
            return Ok(Some(selected));
        }
    }
    // 其他实例的私人路径只供设置页枚举，不参与本次自动核验，更不能优先于系统运行环境。
    let paths = candidates(&[], false, &mut attempted, job);
    job.check()?;
    // 推荐版一旦按来源顺序命中即可短路。每条路径独占一个备用槽，不加锁也不重复执行 JVM。
    let mut alternatives = vec![None; paths.len()];
    let exact = probe_pool()?.install(|| {
        paths
            .par_iter()
            .zip(alternatives.par_iter_mut())
            .find_map_first(|(path, alternative)| {
                let runtime = try_probe(path, job)?;
                if runtime.compatible(recommended) {
                    return Some(runtime);
                }
                if requirement.accepts(&runtime) {
                    *alternative = Some(runtime);
                }
                None
            })
    });
    job.check()?;
    if exact.is_some() {
        return Ok(exact);
    }
    // 没有推荐版时所有候选都已检查，主版本相同则取原始来源顺序靠前的一项。
    let system = alternatives
        .into_iter()
        .flatten()
        .min_by_key(|runtime| requirement.auto_priority(runtime.major));
    // 两类来源按相同规则比较，稳定排序保留同代最新构建优先，平手优先受管版。
    managed_fallbacks.sort_by_key(|(major, _)| requirement.auto_priority(*major));
    for (major, path) in managed_fallbacks {
        if system.as_ref().is_some_and(|runtime| {
            requirement.auto_priority(runtime.major) < requirement.auto_priority(major)
        }) {
            break;
        }
        job.check()?;
        if let Some(runtime) = try_probe(&path, job).filter(|entry| entry.compatible(major)) {
            return Ok(Some(runtime));
        }
    }
    job.check()?;
    Ok(system)
}

/// 设置页可以边找边选。系统探测和便携扫描分别结束，已选路径的可用状态由系统探测结果决定。
pub fn discover(extra: &[PathBuf], job: &Job, emit: impl Fn(Runtime) + Sync) -> Result<()> {
    job.check()?;
    let paths = candidates(extra, true, &mut HashSet::new(), job);
    probe_pool()?.install(|| {
        paths
            .par_iter()
            .filter_map(|path| try_probe(path, job))
            .for_each(&emit)
    });
    job.check()
}

/// 自动选择已经穷尽了常规候选。补选只需执行不启动 JVM 的只读扫描，避免再次试运行所有程序。
pub fn discover_portable(job: &Job, emit: impl Fn(Runtime) + Sync) -> Result<()> {
    job.check()?;
    portable::scan(job, &emit);
    job.check()
}
