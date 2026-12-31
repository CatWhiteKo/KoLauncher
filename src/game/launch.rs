//! 原版清单只提供已知参数对。用户命令来自本机偏好，不能由版本或加载器清单指定。

use super::{
    Commands, Console, GameProcess, checked_path, field, loader, matches_file, online,
    plan::{Artifact, CLIENT_MAIN, Plan},
    tweaks,
};
use crate::{
    account::Player,
    global::Global,
    java::{Requirement, Runtime},
    job::Job,
    mmc,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};
use url::Url;

/// 原版与 Forge 26.4 同时声明的固定值。不能放宽为接受任意 JVM 数字或通用 -XX 选项。
pub(super) const STACK_SHADOW_PAGES: &str = "-XX:StackShadowPages=32";

/// 加载器只允许在验证锁定信息后补充这四个部分，不接触登录会话或 Java 的可执行文件。
#[derive(Default)]
pub(super) struct Parts {
    pub classpath: Vec<PathBuf>,
    pub main: String,
    pub jvm: Vec<String>,
    pub game: Vec<String>,
}

/// Classpath 使用 JVM 本地分隔符，不允许任一路径注入额外的类路径项。
pub(super) fn native(path: &Path) -> Result<String> {
    let text = path.to_str().context("游戏路径无法转换为 UTF-8。")?;
    ensure!(
        path.is_absolute() && !text.contains(char::is_control),
        "游戏路径无效。"
    );
    #[cfg(windows)]
    let local = text.replace('/', "\\");
    #[cfg(not(windows))]
    let local = text.to_owned();
    Ok(local)
}

pub(super) fn classpath(paths: &[PathBuf]) -> Result<String> {
    let separator = if cfg!(windows) { ";" } else { ":" };
    let names: Vec<String> = paths
        .iter()
        .map(|path| native(path))
        .collect::<Result<_>>()?;
    ensure!(
        !names.is_empty()
            && names
                .iter()
                .all(|s| !s.contains(separator) && !s.contains('*')),
        "游戏路径不能包含通配符或类路径分隔符。"
    );
    Ok(names.join(separator))
}

/// 按 MMC 规则展开条件参数。无规则的普通项与数组中的每一项都必须是字符串。
fn select(items: &Value) -> Result<Vec<&str>> {
    let mut result = Vec::new();
    for item in items.as_array().context("缺少原版启动参数。")? {
        let value = if item.is_object() {
            if !mmc::rules_allow(item) {
                continue;
            }
            &item["value"]
        } else {
            item
        };
        if let Some(array) = value.as_array() {
            for arg in array {
                result.push(arg.as_str().context("原版启动参数值无效。")?);
            }
        } else {
            result.push(value.as_str().context("原版启动参数类型无效。")?);
        }
    }
    Ok(result)
}

/// JVM 参数只采用已知的原版模板。用户在设置页填写的本机参数单独验证后才追加。
fn vanilla_jvm(items: &Value, natives: &str, libraries: &[PathBuf]) -> Result<Vec<String>> {
    let mut args = Vec::new();
    let mut have_classpath = false;
    let mut template = select(items)?.into_iter();
    while let Some(arg) = template.next() {
        match arg {
            "-XstartOnFirstThread"
            | "-Dos.name=Windows 10"
            | "-Dos.version=10.0"
            | "-XX:HeapDumpPath=MojangTricksIntelDriversForPerformance_javaw.exe_minecraft.exe.heapdump"
            | "--sun-misc-unsafe-memory-access=allow"
            | "--enable-native-access=ALL-UNNAMED"
            | STACK_SHADOW_PAGES => args.push(arg.to_owned()),

            // 原生库解压到实例专属目录，避免不同版本的 JNI 库互相覆盖。
            "-Djava.library.path=${natives_directory}"
            | "-Djava.library.path=${natives_directory}/java"
            | "-Djna.tmpdir=${natives_directory}"
            | "-Djna.tmpdir=${natives_directory}/jna"
            | "-Dorg.lwjgl.system.SharedLibraryExtractPath=${natives_directory}"
            | "-Dorg.lwjgl.system.SharedLibraryExtractPath=${natives_directory}/lwjgl"
            | "-Dio.netty.native.workdir=${natives_directory}"
            | "-Dio.netty.native.workdir=${natives_directory}/netty" => {
                // 同步转换模板附加的子目录分隔符，确保 Windows 长路径也始终使用本机格式。
                let path = arg.replace("${natives_directory}", natives);
                #[cfg(windows)]
                let path = path.replace('/', "\\");
                args.push(path);
            }
            "-Dminecraft.launcher.brand=${launcher_name}" => {
                // 保留游戏和模组既有的 JVM 品牌属性大小写。
                args.push("-Dminecraft.launcher.brand=Kolauncher".into())
            }
            "-Dminecraft.launcher.version=${launcher_version}" => args
                .push(concat!("-Dminecraft.launcher.version=", env!("CARGO_PKG_VERSION")).into()),
            "--add-exports" => {
                let value = "java.base/jdk.internal.misc=ALL-UNNAMED";
                ensure!(template.next() == Some(value), "不支持此原版模块导出参数。");
                args.extend([arg.to_owned(), value.to_owned()]);
            }
            "-cp" if !have_classpath => {
                ensure!(
                    template.next() == Some("${classpath}"),
                    "原版类路径模板不正确。"
                );
                args.extend([arg.to_owned(), classpath(libraries)?]);
                have_classpath = true;
            }
            _ => bail!("此游戏版本包含尚未支持的 JVM 参数。"),
        }
    }
    ensure!(have_classpath, "游戏清单缺少类路径。");
    Ok(args)
}

/// 原版和加载器可以同时声明栈保护页。只合并这个独立标志，保持其他选项及其操作数的顺序。
fn append_loader_jvm(args: &mut Vec<String>, loader: Vec<String>) {
    for arg in loader {
        if arg == STACK_SHADOW_PAGES && args.iter().any(|item| item == STACK_SHADOW_PAGES) {
            continue;
        }
        args.push(arg);
    }
}

/// 早期启动器使用位置参数，而非现在的命名参数。只认 Mojang 的固定模板，不能把
/// 版本文件里的任意文字当作启动指令。最早的 RubyDung 没有目录参数，使用实例工作目录。
fn classic_arguments(
    template: &[&str],
    game_dir: &Path,
    player: &Player,
    session: &str,
) -> Result<Vec<String>> {
    let mut values = vec![player.account.name.clone(), session.to_owned()];
    match template {
        ["${auth_player_name}", "${auth_session}"] => {}
        [
            "${auth_player_name}",
            "${auth_session}",
            "--gameDir",
            "${game_directory}",
            "--assetsDir",
            "${game_assets}",
            rest @ ..,
        ] => {
            values.extend([
                "--gameDir".into(),
                native(game_dir)?,
                "--assetsDir".into(),
                native(&game_dir.join("resources"))?,
            ]);
            if !rest.is_empty() {
                ensure!(
                    rest == [
                        "--tweakClass",
                        "net.minecraft.launchwrapper.AlphaVanillaTweaker"
                    ],
                    "早期客户端的启动组件不符合官方模板。"
                );
                values.extend(rest.iter().map(|arg| (*arg).to_owned()));
            }
        }
        _ => bail!("早期客户端的位置参数模板无效。"),
    }
    Ok(values)
}

/// 按名称绑定每个占位符，杜绝把令牌放进其他可见参数。离线时也验证微软字段模板，但整对省略。
fn game_arguments(
    metadata: &Value,
    root: &Path,
    game_dir: &Path,
    player: &Player,
    legacy_online: bool,
) -> Result<Vec<String>> {
    let account = &player.account;
    let offline = account.offline();
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    // 老的明文登录接口已停用。只有启用在线修复且确实支持该版本时，才交付现代会话。
    let session = if !offline && legacy_online && online::supported(metadata) {
        format!("token:{}:{}", player.access_token, account.uuid)
    } else {
        "0".to_owned()
    };
    let legacy = metadata["minecraftArguments"].as_str();
    let fields = if let Some(template) = legacy {
        let fields: Vec<_> = template.split_ascii_whitespace().collect();
        if fields.first() == Some(&"${auth_player_name}") {
            return classic_arguments(&fields, game_dir, player, &session);
        }
        fields
    } else {
        select(&metadata["arguments"]["game"])?
    };
    let mut template = fields.into_iter().peekable();
    while let Some(name) = template.next() {
        ensure!(seen.insert(name), "原版清单中出现重复的游戏参数。");
        let (placeholder, value) = match name {
            "--username" => ("${auth_player_name}", account.name.clone()),
            "--session" if legacy.is_some() => ("${auth_session}", session.clone()),
            "--userProperties" => ("${user_properties}", "{}".to_owned()),
            "--version" => ("${version_name}", field(metadata, "id")?.to_owned()),
            "--gameDir" => ("${game_directory}", native(game_dir)?),
            "--workDir" if legacy.is_some() => ("${game_directory}", native(game_dir)?),
            "--assetsDir" if legacy.is_some() && template.peek() == Some(&"${game_assets}") => {
                // 早期索引把文件铺到实例 resources，后来的虚拟索引使用按名称还原的共享目录。
                let index = field(&metadata["assetIndex"], "id")?;
                let path = if index == "pre-1.6" {
                    game_dir.join("resources")
                } else {
                    checked_path(root, &format!("assets/virtual/{index}"), true)?
                };
                ("${game_assets}", native(&path)?)
            }
            "--assetsDir" => ("${assets_root}", native(&root.join("assets"))?),
            "--assetIndex" => (
                "${assets_index_name}",
                field(&metadata["assetIndex"], "id")?.to_owned(),
            ),
            "--uuid" => ("${auth_uuid}", account.uuid.clone()),
            "--accessToken" => (
                "${auth_access_token}",
                if offline {
                    "0".into()
                } else {
                    player.access_token.clone()
                },
            ),
            "--clientId" => ("${clientid}", account.client_id.clone()),
            "--xuid" => ("${auth_xuid}", player.xuid.clone()),
            "--userType" => (
                "${user_type}",
                if offline { "legacy" } else { "msa" }.to_owned(),
            ),
            "--versionType" => ("${version_type}", field(metadata, "type")?.to_owned()),
            _ => bail!("游戏清单包含尚未支持的启动参数。"),
        };
        ensure!(
            template.next() == Some(placeholder),
            "游戏参数占位符与名称不匹配。"
        );
        if offline && matches!(name, "--clientId" | "--xuid") {
            continue;
        }
        ensure!(
            !value.is_empty()
                && !value.starts_with(['@', '-'])
                && !value.contains(char::is_control),
            "游戏参数或登录资料无效。"
        );
        result.extend([name.to_owned(), value]);
    }
    if legacy.is_some() {
        // 1.6 前后的快照缺少版本、资源索引或 UUID，但必须有且仅有一组账号和工作目录参数。
        ensure!(
            seen.contains("--username")
                && (seen.contains("--gameDir") ^ seen.contains("--workDir"))
                && (seen.contains("--session") ^ seen.contains("--accessToken")),
            "旧版游戏清单缺少必要的身份或目录参数。"
        );
        return Ok(result);
    }
    for required in [
        "--username",
        "--version",
        "--gameDir",
        "--assetsDir",
        "--assetIndex",
        "--uuid",
        "--accessToken",
    ] {
        ensure!(seen.contains(required), "游戏清单缺少必要参数 {required}。");
    }
    Ok(result)
}

/// 启动时重新核对身份的一致性。只有已通过微软许可验证的会话才可以携带在线令牌。
fn check_session(player: &Player) -> Result<()> {
    let account = &player.account;
    if account.offline() {
        ensure!(
            account.valid() && player.access_token.is_empty() && player.xuid.is_empty(),
            "离线角色资料不一致，请重新添加离线账号。"
        );
    } else {
        // 资源准备可能耗时较长，交给游戏前再次按本机时钟检查，不能把已经过期的令牌传给 Java。
        ensure!(
            player.can_launch(),
            "启动游戏前需要通过微软登录并验证 Minecraft Java 版许可。"
        );
    }
    Ok(())
}

/// 按清单并行核对原版依赖。每次都读取实际内容，不把可伪造的大小和时间戳当作可执行文件的凭据。
fn verified_paths(root: &Path, files: &[Artifact], job: &Job) -> Result<Vec<PathBuf>> {
    crate::io::check_files(files, "校验游戏文件", job, |file| {
        // 逐级检查路径后再打开文件，任一文件缺失或摘要不符都不能交给 Java。
        let path = checked_path(root, &file.path, false)?;
        let size = file.size.context("游戏依赖缺少预期大小。")?;
        ensure!(
            matches_file(&path, size, &file.sha1, job)?,
            "游戏文件 {} 缺失或校验失败，请修复实例。",
            file.path
        );
        Ok(path)
    })
}

/// 启动任务完成运行时探测和账号验证后，再核对一次快照与实例是否匹配，防止错用其他实例的结果。
#[allow(clippy::too_many_arguments)]
pub fn launch<'a, Session>(
    root: &Path,
    instance: &crate::library::Instance,
    metadata: &Value,
    java: &Runtime,
    player: &'a Player,
    jvm: &'a [String],
    options: &'a Global,
    profile: &crate::settings::GameProfile,
    commands: &mut Commands,
    quick: Option<crate::settings::saves::Quick>,
    job: &Job,
    console: &Console,
    prepare_session: impl FnOnce() -> Result<Session>,
) -> Result<(GameProcess<'a>, Session)> {
    job.check()?;
    // 参数、工作目录和游戏内偏好始终指向任务启动时绑定的同一个实例。
    let game_dir = &instance.game_dir();
    check_session(player)?;
    let major = super::required_java(metadata)?;
    // 推荐版本不阻止启动，但仍禁止未探测的便携快照、架构不符或已经失效的入口。
    ensure!(
        !java.portable
            && Requirement::Game(major).accepts(java)
            && java.path.is_absolute()
            && java.path.is_file(),
        "所选 Java 不可用，请检查运行时路径和架构。"
    );
    let plan = Plan::parse(metadata)?;
    let mut parts = Parts {
        classpath: Vec::new(),
        // Plan 已经按代际核对原版入口。仅经过校验的加载器能在下方替换主类。
        main: field(metadata, "mainClass")?.to_owned(),
        jvm: Vec::new(),
        game: Vec::new(),
    };
    let mut logging = None;

    // 全部核验通过后按原始清单顺序组装 JVM 类路径。美术资源仍只在安装和修复时批量验证。
    let paths = verified_paths(root, &plan.files, job)?;
    for (file, path) in plan.files.iter().zip(paths) {
        if plan.is_native(&file.path) {
            // 压缩的本机库只作解压输入，不能让它遮蔽类路径中的同名 Java 类。
        } else if file.path.ends_with(".jar") {
            parts.classpath.push(path);
        } else {
            logging =
                Some(Url::from_file_path(path).map_err(|_| anyhow::anyhow!("日志文件路径无效。"))?);
        }
    }
    loader::apply(root, game_dir, metadata, &mut parts, job)?;

    // 原生库目录位于实例各自的 .minecraft 内。同版本的两个实例共享只读依赖，不共享提取目录。
    let relative = format!(".kolauncher/natives/{}", field(metadata, "id")?);
    let natives = checked_path(game_dir, &relative, true)?;
    plan.prepare_legacy(root, game_dir, &natives, job)?;
    let mut args = if metadata["minecraftArguments"].is_string() {
        // 单字符串时代没有 JVM 模板。只指定本次已校验的类路径与独立解压目录。
        vec![
            format!("-Djava.library.path={}", native(&natives)?),
            "-Djava.util.Arrays.useLegacyMergeSort=true".to_owned(),
            "-cp".to_owned(),
            classpath(&parts.classpath)?,
        ]
    } else {
        vanilla_jvm(
            &metadata["arguments"]["jvm"],
            &native(&natives)?,
            &parts.classpath,
        )?
    };
    if let Some(url) = logging {
        args.push(format!("-Dlog4j.configurationFile={url}"));
    }
    // 老版本同时使用 Mojang 当前清单签发的日志配置和禁用消息查找的 JVM 属性。
    if major <= 17 {
        args.push("-Dlog4j2.formatMsgNoLookups=true".into());
    }
    append_loader_jvm(&mut args, parts.jvm);
    args.extend_from_slice(jvm);
    // LWJGL 在主类加载前读取系统属性。仅替换所选的单个库，保留原版的其他提取路径。
    tweaks::apply(options, &plan.files, &mut args, console)?;
    if options.legacy_online {
        online::apply(root, metadata, &mut args, job)?;
    }
    // 经典版用位置参数传递身份。给命令的可见参数单独记录边界，不能把这两个值复制进环境。
    let positional = field(metadata, "mainClass")? != CLIENT_MAIN;
    args.push(parts.main);
    let public_end = args.len();
    args.extend(game_arguments(
        metadata,
        root,
        game_dir,
        player,
        options.legacy_online,
    )?);
    args.extend(parts.game);
    // 仅接收已核验的 Quick Play 选项和一个独立值，禁止叠加加载器自带的另一目标。
    let destination = quick
        .as_ref()
        .map(|target| target.arguments(instance, metadata))
        .transpose()?;
    if let Some([key, value]) = &destination {
        ensure!(
            matches!(key.as_str(), "--quickPlaySingleplayer" | "--quickPlayMultiplayer")
                && !args.iter().any(|arg| arg.starts_with("--quickPlay") || arg == "--server"),
            "快速进入参数冲突。"
        );
        args.extend([key.clone(), value.clone()]);
    }
    // MMC 不展开条件分辨率模板。固定追加一次受类型约束的数值，最大化交给真实窗口处理。
    // 这样保留还原后的窗口大小，也不会把桌面最大化误作全屏独占。
    ensure!(
        options.width > 0 && options.height > 0,
        "游戏窗口的宽度和高度必须大于零。"
    );
    args.extend([
        "--width".to_owned(),
        options.width.to_string(),
        "--height".to_owned(),
        options.height.to_string(),
    ]);
    job.check()?;
    for dir in ["java", "jna", "lwjgl", "netty"] {
        fs::create_dir_all(checked_path(&natives, dir, true)?)?;
    }

    // 参数始终按独立项传入，不拼接命令行。进程运行期间仅借用会话字段过滤输出，不写入日志对象。
    commands.before_launch(
        &java.path,
        if positional {
            &args[..public_end]
        } else {
            &args
        },
        job,
    )?;
    // 脚本可能同步存档甚至替换整个实例。普通无脚本启动不重复读取存档或扫描模组。
    if !options.pre_launch.trim().is_empty() {
        crate::settings::saves::protect_for_launch(root, instance, job)?;
    }
    // 脚本可能刚刚同步模组、写入日志或修改游戏选项。此时再取诊断基线并按最新原文合并，
    // 实际发布前仍会复核文件身份及内容，创建进程失败时回退到脚本完成后的状态。
    let session = prepare_session()?;
    let preferences = crate::settings::GamePreferences::prepare(root, instance, profile)?;
    // 重新检查原世界身份、服务器地址或房间会话；绝不把过期的参数交给游戏。
    if let Some(target) = quick {
        ensure!(
            Some(target.arguments(instance, metadata)?) == destination,
            "快速进入目标已变化，请重新选择。"
        );
    }
    job.check()?;
    let command = commands.game(&java.path, &args, game_dir)?;
    // 位置参数时代的窗口通常忽略宽高选项，Windows 可在首次显示时再校正客户区。
    let legacy_size = (cfg!(windows) && positional).then_some((options.width, options.height));
    let process = GameProcess::spawn(command, player, jvm, options, legacy_size, preferences, job, console)?;
    Ok((process, session))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{Account, Validity, client_id};
    use serde_json::json;

    #[test]
    fn launch_files_keep_order_and_reject_changes() -> Result<()> {
        // 使用大小不同的本机样本，即使首项较慢，它仍必须排在类路径最前面。
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path().canonicalize()?;
        let job = Job::new(&egui::Context::default(), "并行校验");
        let mut files = Vec::new();
        let mut expected = Vec::new();
        for (name, size) in [("large.jar", 262144), ("small.jar", 8), ("last.jar", 32)] {
            let data = vec![1; size];
            let path = root.join(name);
            fs::write(&path, &data)?;
            files.push(Artifact {
                url: Url::from_file_path(&path).unwrap(),
                path: name.to_owned(),
                size: Some(size as u64),
                sha1: crate::game::sha1(&data)?,
            });
            expected.push(path);
        }
        assert_eq!(verified_paths(&root, &files, &job)?, expected);
        assert_eq!(job.snapshot().done, files.len());
        // 同长度篡改仍必须失败，取消的任务也不能继续组装类路径。
        fs::write(&expected[1], [2; 8])?;
        let error = verified_paths(&root, &files, &job).unwrap_err();
        assert!(error.to_string().contains("small.jar"));
        job.cancel();
        let error = verified_paths(&root, &files, &job).unwrap_err();
        assert!(error.to_string().contains("取消"));
        Ok(())
    }

    #[test]
    fn launch_arguments_merge_forge_flags_and_isolate_account_tokens() -> Result<()> {
        // 仅构建参数，无需用户数据、网络或真实 Java。带空格和中文的目录仍然是一个参数。
        let root = if cfg!(windows) {
            Path::new(r"C:\启动器 Test")
        } else {
            Path::new("/tmp/启动器 Test")
        };
        let game = root.join("instances/player/.minecraft");
        // Forge 67.0.5 的实际启动选项。原版同时声明保护页，合并后必须保留一次且不能接收任意值。
        let mut jvm = vanilla_jvm(
            &json!(["-XX:StackShadowPages=32", "-cp", "${classpath}"]),
            &native(&game)?,
            &[root.join("versions/26.4/26.4.jar")],
        )?;
        let mut forge = json!({"jvm":[
            "-Djava.net.preferIPv6Addresses=system", "-XX:+UseCompactObjectHeaders", "-XX:StackShadowPages=32"
        ]});
        let flags = crate::game::forge::jvm_arguments(&forge, "26.4", root, &[])?;
        assert_eq!(flags.len(), 3);
        append_loader_jvm(&mut jvm, flags);
        assert_eq!(
            jvm.iter()
                .filter(|s| s.as_str() == "-XX:StackShadowPages=32")
                .count(),
            1
        );
        assert_eq!(
            jvm.last().map(String::as_str),
            Some("-XX:+UseCompactObjectHeaders")
        );
        forge["jvm"][2] = json!("-XX:StackShadowPages=0");
        assert!(crate::game::forge::jvm_arguments(&forge, "26.4", root, &[]).is_err());

        // 两种登录方式在用户名、UUID、访问令牌和微软专用参数上不得交叉复用。
        let mut version = json!({
            "id":"1.21.1", "assetIndex":{"id":"17"}, "arguments":{"game":[
                "--username","${auth_player_name}", "--version","${version_name}",
                "--gameDir","${game_directory}", "--assetsDir","${assets_root}",
                "--assetIndex","${assets_index_name}", "--uuid","${auth_uuid}",
                "--accessToken","${auth_access_token}", "--clientId","${clientid}", "--xuid","${auth_xuid}"
            ]}
        });
        let mut player = Player {
            account: Account::local("Test_Player")?,
            access_token: String::new(),
            xuid: String::new(),
            validity: None,
        };
        check_session(&player)?;
        let offline = game_arguments(&version, root, &game, &player, false)?;
        assert_eq!(offline[5], native(&game)?);
        assert_eq!(offline[13], "0");
        assert!(
            !offline
                .iter()
                .any(|arg| matches!(arg.as_str(), "--xuid" | "--clientId"))
        );

        // 令牌只能出现在微软会话的指定参数后，静态错误信息中也不能出现令牌内容。
        player.access_token = "test_only_marker".into();
        assert!(check_session(&player).is_err());
        player.account.client_id = client_id().to_owned();
        player.xuid = "1".into();
        // 进入提前续期窗口不等同于令牌过期。验证本地检查拒绝过期票据但接受仍有效的临期票据。
        let now = jiff::Timestamp::now().as_second();
        let login = json!({"expires_in": 3600});
        player.validity = Some(Validity::from_login(&login, now - 3600)?);
        assert!(check_session(&player).is_err());
        player.validity = Some(Validity::from_login(&login, now - 3480)?);
        assert!(player.refresh_in().is_zero());
        check_session(&player)?;
        let online = game_arguments(&version, root, &game, &player, false)?;
        assert_eq!(
            online.iter().filter(|s| **s == player.access_token).count(),
            1
        );
        assert_eq!(online[12], "--accessToken");
        assert_eq!(online[13], player.access_token);
        version["arguments"]["game"][1] = json!("${auth_access_token}");
        let error = game_arguments(&version, root, &game, &player, false)
            .expect_err("错误的占位符必须被拒绝");
        assert!(!error.to_string().contains(&player.access_token));
        Ok(())
    }
}
