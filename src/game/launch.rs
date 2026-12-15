//! 原版启动模板与游戏进程。只拼装受支持的参数对，不执行脚本，不记录完整命令或账号令牌。

use super::{
    Console, GameProcess, checked_path, field, loader, matches_file,
    plan::{CLIENT_MAIN, Plan},
};
use crate::{
    account::{Player, client_id},
    io::java_command,
    java::Runtime,
    job::Job,
    mmc,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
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

/// 按名称绑定每个占位符，杜绝把令牌放进其他可见参数。离线时也验证微软字段模板，但整对省略。
fn game_arguments(
    metadata: &Value,
    root: &Path,
    game_dir: &Path,
    player: &Player,
) -> Result<Vec<String>> {
    let account = &player.account;
    let offline = account.offline();
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    let mut template = select(&metadata["arguments"]["game"])?.into_iter();
    while let Some(name) = template.next() {
        ensure!(seen.insert(name), "原版清单中出现重复的游戏参数。");
        let (placeholder, value) = match name {
            "--username" => ("${auth_player_name}", account.name.clone()),
            "--version" => ("${version_name}", field(metadata, "id")?.to_owned()),
            "--gameDir" => ("${game_directory}", native(game_dir)?),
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
        ensure!(
            account.valid()
                && account.client_id == client_id()
                && player.xuid.parse::<u64>().is_ok_and(|id| id > 0)
                && !player.access_token.is_empty()
                && player.access_token != "0",
            "启动游戏前需要通过微软登录并验证 Minecraft Java 版许可。"
        );
    }
    Ok(())
}

/// 启动任务完成运行时探测和账号验证后，再核对一次快照与实例是否匹配，防止错用其他实例的结果。
#[allow(clippy::too_many_arguments)]
pub fn launch<'a>(
    root: &Path,
    game_dir: &Path,
    metadata: &Value,
    java: &Runtime,
    player: &'a Player,
    jvm: &'a [String],
    job: &Job,
    console: &Console,
) -> Result<GameProcess<'a>> {
    job.check()?;
    check_session(player)?;
    let major = super::required_java(metadata)?;
    // 便携版扫描只读取 release，尚未执行过该程序。必须先由 Java 子系统探测并返回真实快照。
    ensure!(
        !java.portable && java.compatible(major) && java.path.is_absolute() && java.path.is_file(),
        "此实例需要 Java {major}，请检查所选运行时。"
    );
    let plan = Plan::parse(metadata)?;
    let mut parts = Parts {
        classpath: Vec::new(),
        main: CLIENT_MAIN.into(),
        jvm: Vec::new(),
        game: Vec::new(),
    };
    let mut logging = None;

    // 启动前核验将进入 JVM 的全部 JAR 与日志配置。资源对象只在安装和修复时批量验证。
    job.progress("校验游戏文件", 0, plan.files.len());
    for (index, file) in plan.files.iter().enumerate() {
        job.check()?;
        let path = checked_path(root, &file.path, false)?;
        let size = file.size.context("游戏依赖缺少预期大小。")?;
        ensure!(
            matches_file(&path, size, &file.sha1, job)?,
            "游戏文件 {} 缺失或校验失败，请修复实例。",
            file.path
        );
        if file.path.ends_with(".jar") {
            parts.classpath.push(path);
        } else {
            logging =
                Some(Url::from_file_path(path).map_err(|_| anyhow::anyhow!("日志文件路径无效。"))?);
        }
        job.progress("校验游戏文件", index + 1, plan.files.len());
    }
    loader::apply(root, game_dir, metadata, &mut parts, job)?;

    // 原生库目录位于实例各自的 .minecraft 内。同版本的两个实例共享只读依赖，不共享提取目录。
    let relative = format!(".kolauncher/natives/{}", field(metadata, "id")?);
    let natives = checked_path(game_dir, &relative, true)?;
    let mut args = vanilla_jvm(
        &metadata["arguments"]["jvm"],
        &native(&natives)?,
        &parts.classpath,
    )?;
    if let Some(url) = logging {
        args.push(format!("-Dlog4j.configurationFile={url}"));
    }
    append_loader_jvm(&mut args, parts.jvm);
    args.extend_from_slice(jvm);
    args.push(parts.main);
    args.extend(game_arguments(metadata, root, game_dir, player)?);
    args.extend(parts.game);
    job.check()?;
    for dir in ["java", "jna", "lwjgl", "netty"] {
        fs::create_dir_all(checked_path(&natives, dir, true)?)?;
    }

    // 参数始终按独立项传入，不拼接命令行。进程运行期间仅借用会话字段过滤输出，不写入日志对象。
    let mut command = java_command(&java.path);
    command
        .current_dir(game_dir)
        .args(args)
        .stdin(Stdio::null());
    GameProcess::spawn(command, player, jvm, job, console)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::Account;
    use serde_json::json;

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
        };
        check_session(&player)?;
        let offline = game_arguments(&version, root, &game, &player)?;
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
        check_session(&player)?;
        let online = game_arguments(&version, root, &game, &player)?;
        assert_eq!(
            online.iter().filter(|s| **s == player.access_token).count(),
            1
        );
        assert_eq!(online[12], "--accessToken");
        assert_eq!(online[13], player.access_token);
        version["arguments"]["game"][1] = json!("${auth_access_token}");
        let error =
            game_arguments(&version, root, &game, &player).expect_err("错误的占位符必须被拒绝");
        assert!(!error.to_string().contains(&player.access_token));
        Ok(())
    }
}
