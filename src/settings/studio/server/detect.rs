//! 已有服务端的只读入口识别。只探查所选目录和三条固定的 Maven 路径，绝不解释用户脚本。
use super::{identify_directory, validate};
use crate::packs;
use anyhow::{Context as _, Result, ensure};
use std::{
    fs::{self, File},
    io::{BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use zip::ZipArchive;

// 一个目录可能误选成下载目录或模组仓库。超过限额时不将不完整的采样当成唯一入口。
const MAX_ROOT_ITEMS: usize = 4096;
const MAX_JARS: usize = 64;
const MAX_VERSIONS: usize = 128;
const MAX_ARGS: u64 = 128 * 1024;
const MAX_HEADER: u64 = 64 * 1024;
const PLATFORM: &str = if cfg!(windows) {
    "win_args.txt"
} else {
    "unix_args.txt"
};

/// ZIP 读取器会在坏包中反向搜索目录。限制实际读取量，包括反复跳转和压缩输入，
/// 不让一个损坏的服务端包触发全文件扫描。正常的原版捆绑包只需读取很小的索引和清单。
struct Sample {
    file: File,
    left: usize,
}

impl Read for Sample {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let limit = self.left.min(buf.len());
        if limit == 0 && !buf.is_empty() {
            return Err(std::io::Error::other("服务端 JAR 取样已达上限。"));
        }
        let n = self.file.read(&mut buf[..limit])?;
        self.left -= n;
        Ok(n)
    }
}

impl Seek for Sample {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(pos)
    }
}

/// 在 ZIP 库按条目数分配索引之前，先从常规单卷 JAR 尾部核对计数、范围和注释长度。
/// ZIP64 和超大索引留给手动选择，不解包嵌套 JAR，也不读世界、模组或插件目录。
fn archive(file: File) -> Result<ZipArchive<BufReader<Sample>>> {
    let length = file.metadata()?.len();
    let mut sample = Sample {
        file,
        left: 12 * 1024 * 1024,
    };
    let mut tail = vec![0; length.min(22 + u16::MAX as u64) as usize];
    sample.seek(SeekFrom::End(-(tail.len() as i64)))?;
    sample.read_exact(&mut tail)?;
    let end = tail
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .context("缺少 JAR 目录。")?;
    let footer = &tail[end..];
    ensure!(footer.len() >= 22, "JAR 目录尾部不完整。");
    let short = |i: usize| u16::from_le_bytes([footer[i], footer[i + 1]]) as usize;
    let count = short(10);
    let size = u32::from_le_bytes(footer[12..16].try_into()?) as u64;
    let start = u32::from_le_bytes(footer[16..20].try_into()?) as u64;
    ensure!(
        short(4) == 0
            && short(6) == 0
            && short(8) == count
            && (1..=60_000).contains(&count)
            && footer.len() == 22 + short(20)
            && start < u32::MAX as u64
            && size <= 8 * 1024 * 1024
            && size >= 46 * count as u64
            && start + size + footer.len() as u64 == length,
        "JAR 索引异常或过大。"
    );
    let jar = ZipArchive::new(BufReader::new(sample))?;
    ensure!(
        jar.len() == count && jar.central_directory_start() == start,
        "JAR 索引不一致。"
    );
    Ok(jar)
}

/// 只看已展开续行的 Java 主清单。签名分段中的同名字段不能充当入口。
fn main_class(header: &str) -> Option<&str> {
    let mut fields = header
        .lines()
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_once(':'))
        .filter(|(key, _)| key.eq_ignore_ascii_case("Main-Class"));
    let name = fields.next()?.1.trim();
    if fields.next().is_some()
        || name.is_empty()
        || name.len() > 512
        || name.contains(['/', '\\', ':'])
        || name.contains(char::is_whitespace)
        || name.split('.').any(str::is_empty)
    {
        return None;
    }
    Some(name)
}

/// 需要服务端迹象，避免把同目录的通用 Java 工具一并列出。Fabric 的官方服务端引导类
/// 自身就在 installer 包内，因此不能看到 installer 字样就排除整个 Java 包。
fn server_class(name: &str, main: &str) -> bool {
    let file = name.to_ascii_lowercase();
    let class = main.to_ascii_lowercase();
    let installer = class.ends_with("installer")
        || class.ends_with("installermain")
        || (class.contains(".installer.") && !class.contains(".installer.server"));
    let tool_name = file
        .trim_end_matches(".jar")
        .split(['-', '_', '.'])
        .any(|part| part == "client" || (part == "installer" && !class.contains("server")));
    if installer
        || tool_name
        || class.contains(".client.")
        || class.ends_with("client")
        || class.ends_with("clientmain")
        || file.ends_with("-installer.jar")
        || file == "installer.jar"
    {
        return false;
    }
    class.contains("server")
        || class == "net.minecraft.bundler.main"
        || class == "net.minecraftforge.bootstrap.shim.main"
        || [
            "paperclip",
            "craftbukkit",
            "mohistmc",
            "arclight",
            "spongevanilla",
        ]
        .iter()
        .any(|part| class.contains(*part))
        || [
            "server",
            "paper",
            "spigot",
            "bukkit",
            "folia",
            "purpur",
            "pufferfish",
            "核心",
            "服务端",
        ]
        .iter()
        .any(|part| file.contains(*part))
}

/// 只打开已通过父模块入口校验的同一个普通文件句柄。无主类的库和只有安装描述的包均不参与。
fn runnable(root: &Path, path: &Path) -> Result<bool> {
    ensure!(validate(path)? == root, "服务端 JAR 不在所选目录。");
    let mut jar = archive(packs::open_local(path)?)?;
    if jar.index_for_name("install_profile.json").is_some() {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    jar.by_name("META-INF/MANIFEST.MF")?
        .take(MAX_HEADER + 1)
        .read_to_end(&mut bytes)?;
    // 大型签名 JAR 的完整清单可能有数兆字节，只要主属性段已结束即可停止。
    let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
    let header = match text.split_once("\n\n") {
        Some((header, _)) => header,
        None if bytes.len() as u64 <= MAX_HEADER => &text,
        None => return Ok(false),
    };
    let header = header.replace("\n ", "");
    let Some(main) = main_class(&header) else {
        return Ok(false);
    };
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("文件名无效。")?;
    if !server_class(name, main) {
        return Ok(false);
    }
    // 常规核心自带入口类；薄引导包也可以通过清单声明本地类路径。这里只核对声明，
    // 不沿清单路径打开外部文件，也不从 Class-Path 扩大搜索范围。
    let class = format!("{}.class", main.replace('.', "/"));
    Ok(jar.index_for_name(&class).is_some()
        || header.lines().any(|line| {
            line.split_once(':').is_some_and(|(key, value)| {
                key.eq_ignore_ascii_case("Class-Path")
                    && !value.trim().is_empty()
                    && value.split_whitespace().all(packs::safe_relative)
            })
        }))
}

#[derive(PartialEq, Eq, Debug)]
enum Target {
    Server,
    Shim,
}

/// 仅读取官方参数的入口标志，不展开 @文件、环境变量或脚本。忽略说明行里的示例命令。
/// NeoForge 既有使用 launchTarget 的版本，也有直接提供服务端 Java 主类的版本。
fn target(text: &str, shim: &str) -> Option<Target> {
    let mut tokens = text
        .trim_start_matches('\u{feff}')
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace)
        .map(|word| word.trim_matches(['"', '\'']));
    let mut direct = false;
    let mut launch_target = false;
    while let Some(word) = tokens.next() {
        let lower = word.to_ascii_lowercase();
        if word.starts_with(['@', '/', '\\'])
            || word.contains('\0')
            || ["../", "..\\", ":/", ":\\", "=/", "=\\"]
                .iter()
                .any(|s| word.contains(*s))
            || lower.starts_with("-javaagent")
            || lower.starts_with("-agent")
            || lower.starts_with("-xbootclasspath")
            || lower.contains(".startup.client")
            || lower.contains("minecraft.client.")
            || lower.ends_with("knotclient")
        {
            return None;
        }
        if word == "-jar" {
            // 官方转发参数以当前坐标的根级 shim 结尾，不允许参数指定任意其他 JAR。
            let name = tokens.next()?;
            return (!direct && !launch_target && name == shim && tokens.next().is_none())
                .then_some(Target::Shim);
        }
        let launch = if word == "--launchTarget" {
            Some(tokens.next()?)
        } else {
            word.strip_prefix("--launchTarget=")
        };
        if let Some(value) = launch {
            if launch_target
                || !matches!(
                    value,
                    "forgeserver"
                        | "forge_server"
                        | "fmlserver"
                        | "neoforgeserver"
                        | "neoforge_server"
                )
            {
                return None;
            }
            launch_target = true;
        } else if word == "net.neoforged.fml.startup.Server" {
            direct = true;
        }
    }
    (direct || launch_target).then_some(Target::Server)
}

/// 与启动时走同一条 server_root / validate 链，读取时再次拒绝链接和特殊文件。
fn arguments(root: &Path, entry: &Path, shim: &str) -> Result<Option<Target>> {
    ensure!(validate(entry)? == root, "参数文件未指向所选服务端。");
    let file = packs::open_local(entry)?;
    ensure!(file.metadata()?.len() <= MAX_ARGS, "服务端参数过大。");
    let mut text = String::new();
    file.take(MAX_ARGS + 1).read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= MAX_ARGS, "服务端参数读取超过限额。");
    Ok(target(&text, shim))
}

/// 比较游戏版本的三个数字段，避免把 1.21.10 当作 1.21.1 或混入加载器版本号。
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct GameVersion(pub u16, pub u16, pub u16);

impl GameVersion {
    pub(super) fn parse(input: &str) -> Option<Self> {
        // 预发布版与候选版沿用所属发布线。独立快照没有可靠对应关系，不猜测指令格式。
        let release = input
            .split_once("-pre")
            .or_else(|| input.split_once("-rc"))
            .map_or(input, |(base, _)| base);
        let mut parts = release.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next().map(str::parse).transpose().ok()?.unwrap_or(0);
        (parts.next().is_none() && (major == 1 || major >= 26)).then_some(Self(major, minor, patch))
    }

    /// 只接受服务端自己打印的启动行，不从聊天、回显的命令或目录名提取版本。
    pub(super) fn startup(line: &str) -> Option<Option<Self>> {
        let (_, body) = line.split_once("]: ").unwrap_or(("", line));
        let version = body.strip_prefix("Starting minecraft server version ")?;
        Some(Self::parse(version.split_whitespace().next()?))
    }
}

/// 停服预览或核心没有打印版本时，只从所选入口的元数据取版本。缺失时保留未知状态。
pub(super) fn game_version(entry: &Path) -> Option<GameVersion> {
    let root = validate(entry).ok()?;
    let file = packs::open_local(entry).ok()?;
    if entry.parent() == Some(root) {
        // 原版捆绑包在根层提供 version.json。复用识别入口时的 ZIP 读取上限。
        let mut jar = archive(file).ok()?;
        let meta = jar.by_name("version.json").ok()?;
        if meta.size() > MAX_HEADER {
            return None;
        }
        let json: serde_json::Value = serde_json::from_reader(meta.take(MAX_HEADER)).ok()?;
        return GameVersion::parse(json.get("id")?.as_str()?);
    }
    // Forge 和 NeoForge 明确给出游戏版本，其他参数里的库版本和注释都不能作为依据。
    let mut args = String::new();
    file.take(MAX_ARGS + 1).read_to_string(&mut args).ok()?;
    if args.len() as u64 > MAX_ARGS {
        return None;
    }
    let mut words = args
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace)
        .map(|s| s.trim_matches('"'));
    while let Some(word) = words.next() {
        if word.eq_ignore_ascii_case("--fml.mcVersion") {
            return GameVersion::parse(words.next()?);
        }
        if let Some((key, value)) = word.split_once('=')
            && key.eq_ignore_ascii_case("--fml.mcVersion")
        {
            return GameVersion::parse(value.trim_matches('"'));
        }
    }
    None
}

/// 只枚举固定工件目录的下一层。即便有多个构建号也不猜测哪个更新或更适合用户。
fn versions(
    root: &Path,
    group: &str,
    artifact: &str,
    jars: &mut Vec<PathBuf>,
    found: &mut Vec<PathBuf>,
) -> Result<()> {
    // 每次只向下走一层，先验证再访问子目录；持有句柄直到这一分支枚举完毕。
    let mut base = root.to_owned();
    let mut guards = Vec::new();
    for part in ["libraries", "net", group, artifact] {
        base.push(part);
        let Ok((handle, _)) = identify_directory(&base) else {
            return Ok(());
        };
        guards.push(handle);
    }
    for (i, item) in fs::read_dir(&base)?.enumerate() {
        ensure!(i < MAX_VERSIONS, "服务端构建目录过多，请手动指定入口。");
        let item = item?;
        let Ok(version) = item.file_name().into_string() else {
            continue;
        };
        // 构建目录来自本机枚举，只接受普通的 Maven 版本段，绝不把参数中的路径拼到根目录。
        if !version.starts_with(|c: char| c.is_ascii_digit())
            || version.len() > 128
            || !version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_+".contains(&b))
        {
            continue;
        }
        let Ok((_version, _)) = identify_directory(&item.path()) else {
            continue;
        };
        let entry = item.path().join(PLATFORM);
        let shim = format!("{artifact}-{version}-shim.jar");
        match arguments(root, &entry, &shim) {
            Ok(Some(Target::Server)) => found.push(entry),
            Ok(Some(Target::Shim)) => {
                // 仅合并已经独立通过主清单检查的同名 JAR。缺失或损坏的 shim 不能伪装成可启动参数。
                let Some(index) = jars.iter().position(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| {
                            if cfg!(windows) {
                                name.eq_ignore_ascii_case(&shim)
                            } else {
                                name == shim
                            }
                        })
                }) else {
                    continue;
                };
                jars.swap_remove(index);
                found.push(entry);
            }
            // 一个过期目录、缺失的平台文件或损坏的参数不影响同一根下的其他有效候选。
            Ok(None) | Err(_) => (),
        }
    }
    Ok(())
}

/// 由后台调用。用户选择的根目录必须是普通本机目录；始终返回绝对入口，空结果交给手动选择。
pub(super) fn entries(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    // 不用 canonicalize 消除链接，否则无法区分用户实际选择的路径与链接目标。
    let root = std::path::absolute(root)?;
    packs::check_local(&root)?;
    let (_guard, identity) = identify_directory(&root)?;
    let mut jars = Vec::new();
    let mut inspected = 0;
    for (i, item) in fs::read_dir(&root)?.enumerate() {
        ensure!(i < MAX_ROOT_ITEMS, "目录条目过多，请手动指定服务端入口。");
        let path = item?.path();
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
        {
            continue;
        }
        inspected += 1;
        ensure!(
            inspected <= MAX_JARS,
            "根目录中的 JAR 过多，请手动指定服务端入口。"
        );
        // 一个非 ZIP 文件、缺失主清单的库或链接只淘汰自身，不遮挡可用核心。
        if matches!(runnable(&root, &path), Ok(true)) {
            jars.push(path);
        }
    }

    // 早期 NeoForge 仍使用 forge 工件名。只查询父模块能启动的三个固定目录。
    let mut found = Vec::new();
    for (group, artifact) in [
        ("minecraftforge", "forge"),
        ("neoforged", "neoforge"),
        ("neoforged", "forge"),
    ] {
        versions(&root, group, artifact, &mut jars, &mut found)?;
    }
    // 没有对应参数文件的独立 shim 仍可直启。按路径稳定排列，排序不代表版本优先级。
    found.extend(jars);
    found.sort();
    ensure!(
        identify_directory(&root)?.1 == identity,
        "服务端目录已变化，请重新选择。"
    );
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguish_server_entries() {
        // 同一个 installer 包里的安装器和服务端引导类必须分别处理。
        assert!(server_class(
            "fabric-server.jar",
            "net.fabricmc.installer.ServerLauncher"
        ));
        assert!(!server_class("server.jar", "net.fabricmc.installer.Main"));
        assert!(!server_class(
            "server.jar",
            "net.minecraft.client.main.Main"
        ));
        assert_eq!(
            main_class("Manifest-Version: 1.0\n\nMain-Class: fake.Server"),
            None
        );
    }

    #[test]
    fn match_only_the_declared_shim() {
        // 仅接受同一版本的转发目标，保留完整 Forge 参数与 NeoForge 独立主类入口。
        let shim = "forge-1.21.1-52.1.22-shim.jar";
        let args = format!("-Djava.net.preferIPv6Addresses=system -jar {shim}");
        assert_eq!(target(&args, shim), Some(Target::Shim));
        assert_eq!(target(&args, "forge-1.21.1-52.1.21-shim.jar"), None);
        assert_eq!(
            target("--launchTarget forge_server", shim),
            Some(Target::Server)
        );
        assert_eq!(
            target("net.neoforged.fml.startup.Server", shim),
            Some(Target::Server)
        );
        assert_eq!(target("--launchTarget forge_client", shim), None);
    }
}
