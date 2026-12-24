//! 只读取客户端和数据包自己的格式声明。命名空间是共享提示，同路径才可能发生覆盖。
use super::*;
use crate::packs::{open_local, safe_relative};
use serde_json::Value;
use std::{collections::BTreeSet, io::Read};
use zip::ZipArchive;

pub(super) const MAX_ZIP: u64 = 256 * 1024 * 1024;
pub(super) const MAX_EXPANDED: u64 = 1024 * 1024 * 1024;
pub(super) const MAX_FILES: usize = 65_536;
const MAX_META: u64 = 512 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Format(i32, i32);

impl std::fmt::Display for Format {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.1 == i32::MAX || self.1 == 0 {
            write!(f, "{}", self.0)
        } else {
            write!(f, "{}.{}", self.0, self.1)
        }
    }
}

/// Java 版格式号使用非负 int。拒绝浮点、负数和越界输入，不能截断或默认为零。
fn number(value: &Value) -> Result<i32> {
    Ok(i32::try_from(
        value.as_u64().context("数据包格式号无效。")?,
    )?)
}

pub(super) fn client(mc: &str) -> Result<Format> {
    let root = io::launcher_dir()?.join("data");
    let file = crate::game::checked_path(&root, &format!("versions/{mc}/{mc}.jar"), false)?;
    let mut jar = ZipArchive::new(fs::File::open(file)?)?;
    let mut bytes = Vec::new();
    jar.by_name("version.json")?
        .take(MAX_META + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_META, "客户端版本信息过大。");
    let doc: Value = serde_json::from_slice(&bytes)?;
    ensure!(doc["id"] == mc, "客户端版本与实例不符。");
    let pack = &doc["pack_version"];
    if let Some(major) = pack.get("data_major") {
        return Ok(Format(number(major)?, number(&pack["data_minor"])?));
    }
    // 早期客户端使用单一数字，之后将资源包和数据包分别记录。
    Ok(Format(number(pack.get("data").unwrap_or(pack))?, 0))
}

/// 新版 [主版本, 次版本] 表示一个边界，省略的最大次版本覆盖整个主版本。
fn bound(value: &Value, max: bool) -> Result<Format> {
    let minor = if max { i32::MAX } else { 0 };
    match value.as_array().map(Vec::as_slice) {
        None => Ok(Format(number(value)?, minor)),
        Some([major]) => Ok(Format(number(major)?, minor)),
        Some([major, sub]) => Ok(Format(number(major)?, number(sub)?)),
        _ => bail!("数据包版本边界无效。"),
    }
}

fn range(pack: &Value) -> Result<(Format, Format)> {
    let (min, max) = if pack.get("min_format").is_some() || pack.get("max_format").is_some() {
        (
            bound(&pack["min_format"], false)?,
            bound(&pack["max_format"], true)?,
        )
    } else {
        // supported_formats 的两元素列表表示主版本区间，语义与新版的单个边界不同。
        let legacy = number(&pack["pack_format"])?;
        let (a, b) = match pack.get("supported_formats") {
            None => (legacy, legacy),
            Some(Value::Object(obj)) => (
                number(obj.get("min_inclusive").context("缺少最低格式。")?)?,
                number(obj.get("max_inclusive").context("缺少最高格式。")?)?,
            ),
            Some(Value::Array(v)) if v.len() == 2 => (number(&v[0])?, number(&v[1])?),
            Some(v) => (number(v)?, number(v)?),
        };
        ensure!(
            (a..=b).contains(&legacy),
            "pack_format 不在声明的兼容范围内。"
        );
        (Format(a, 0), Format(b, i32::MAX))
    };
    ensure!(min <= max, "最低数据包格式高于最高格式。");
    // 数据包格式 82 起改用主、次版本边界。跨越分界线时仍需为旧客户端提供格式声明。
    if min.0 >= 82 {
        ensure!(
            pack.get("min_format").is_some() && pack.get("max_format").is_some(),
            "格式 82 起必须声明 min_format 和 max_format。"
        );
        ensure!(
            pack.get("supported_formats").is_none(),
            "仅面向格式 82 及以上时不能声明 supported_formats。"
        );
    } else {
        number(&pack["pack_format"]).context("兼容格式 82 之前的版本需要 pack_format。")?;
    }
    Ok((min, max))
}

#[derive(PartialEq, Eq)]
pub(super) struct Info {
    pub description: String,
    pub format: String,
    pub compatible: Option<bool>,
    pub terrain: bool,
    pub namespaces: BTreeSet<String>,
    pub files: BTreeSet<String>,
}

/// 只记录实际资源路径，忽略说明文件、封面及资源包资产。覆盖层也可能影响维度，
/// 静态扫描保守覆盖所有层，界面明确提示这是一份潜在冲突列表。
fn summarize(raw: &[u8], paths: Vec<String>, target: Option<Format>) -> Result<Info> {
    let meta: Value = serde_json::from_slice(raw).context("pack.mcmeta 不是有效 JSON。")?;
    let pack = &meta["pack"];
    let (min, max) = range(pack)?;
    let desc = &pack["description"];
    let description = desc
        .as_str()
        .or_else(|| desc["text"].as_str())
        .or_else(|| desc["translate"].as_str())
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(220)
        .collect();
    let mut info = Info {
        description,
        format: if min.0 == max.0 && min.1 == 0 && max.1 == i32::MAX || min == max {
            format!("{min}")
        } else if max.1 == i32::MAX {
            format!("{min} – {}.*", max.0)
        } else {
            format!("{min} – {}.{}", max.0, max.1)
        },
        compatible: target.map(|f| (min..=max).contains(&f)),
        terrain: false,
        namespaces: BTreeSet::new(),
        files: BTreeSet::new(),
    };
    let overlays: BTreeSet<_> = meta["overlays"]["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["directory"].as_str())
        .collect();
    for path in paths {
        let base = match path.split_once('/') {
            Some((first, tail)) if overlays.contains(first) => tail,
            _ => &path,
        };
        let Some((ns, rest)) = base.strip_prefix("data/").and_then(|s| s.split_once('/')) else {
            continue;
        };
        ensure!(
            !ns.is_empty()
                && ns.bytes().all(|c| c.is_ascii_lowercase()
                    || c.is_ascii_digit()
                    || matches!(c, b'_' | b'-' | b'.')),
            "命名空间 {ns} 无效。"
        );
        if matches!(
            rest.split('/').next(),
            Some("dimension" | "dimension_type" | "worldgen" | "structure" | "structures")
        ) {
            info.terrain = true;
        }
        info.namespaces.insert(ns.to_owned());
        info.files.insert(base.to_owned());
    }
    ensure!(
        !info.files.is_empty() || meta.get("filter").is_some(),
        "未找到 data/命名空间/ 下的数据文件。"
    );
    Ok(info)
}

/// 校验根目录结构和所有成员名称。导入时还按实际解压长度读取到 EOF，
/// 由 ZIP 读取器检查 CRC，但任何成员都不会解压到磁盘。
pub(super) fn archive(
    file: fs::File,
    target: Option<Format>,
    verify: bool,
    job: &Job,
) -> Result<Info> {
    ensure!(
        file.metadata()?.len() <= MAX_ZIP,
        "数据包 ZIP 超过 256 MiB。"
    );
    let mut zip = ZipArchive::new(file).context("无法打开数据包 ZIP。")?;
    ensure!(zip.len() <= MAX_FILES, "数据包 ZIP 成员过多。");
    let mut paths = Vec::new();
    let mut raw = Vec::new();
    let mut remaining = MAX_EXPANDED;
    let mut buffer = [0u8; 64 * 1024];
    for i in 0..zip.len() {
        job.check()?;
        let mut item = zip.by_index(i)?;
        let name = std::str::from_utf8(item.name_raw())
            .context("ZIP 文件名需要使用 UTF-8。")?
            .to_owned();
        let mode = item.unix_mode().unwrap_or(0) & 0o170000;
        ensure!(
            !item.encrypted()
                && !item.is_symlink()
                && safe_relative(name.strip_suffix('/').unwrap_or(&name))
                && (mode == 0 || mode == if item.is_dir() { 0o040000 } else { 0o100000 }),
            "ZIP 含不安全的路径、链接或加密文件。"
        );
        if item.is_dir() {
            continue;
        }
        let size = item.size();
        remaining = remaining
            .checked_sub(size)
            .context("数据包解压后超过 1 GiB。")?;
        let metadata = name == "pack.mcmeta";
        if metadata {
            ensure!(size <= MAX_META, "pack.mcmeta 过大。");
        }
        if verify || metadata {
            let mut total = 0;
            loop {
                job.check()?;
                let n = item.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                total += n as u64;
                ensure!(total <= size, "ZIP 成员实际长度超出声明值。");
                if metadata {
                    raw.extend_from_slice(&buffer[..n]);
                }
            }
            ensure!(total == size, "ZIP 成员不完整。");
        }
        paths.push(name);
    }
    ensure!(
        !raw.is_empty(),
        "ZIP 根目录缺少 pack.mcmeta，请检查是否多套了一层文件夹。"
    );
    summarize(&raw, paths, target)
}

pub(super) fn inspect(
    path: &Path,
    directory: bool,
    target: Option<Format>,
    job: &Job,
) -> Result<Info> {
    if !directory {
        return archive(open_local(path)?, target, false, job);
    }
    let _dir = identify_directory(path)?;
    let raw = io::read_limited(&path.join("pack.mcmeta"), MAX_META)?;
    let mut paths = Vec::new();
    for item in walkdir::WalkDir::new(path).min_depth(1).follow_links(false) {
        job.check()?;
        let item = item?;
        let meta = fs::symlink_metadata(item.path())?;
        ensure!(
            io::regular(&meta) && (meta.is_dir() || meta.is_file()),
            "数据包中包含链接或特殊文件。"
        );
        if meta.is_dir() {
            continue;
        }
        let name = item
            .path()
            .strip_prefix(path)?
            .to_str()
            .context("数据包路径不是有效的 Unicode。")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        ensure!(
            paths.len() < MAX_FILES && safe_relative(&name),
            "数据包文件过多或路径无效。"
        );
        paths.push(name);
    }
    summarize(&raw, paths, target)
}
