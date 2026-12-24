//! 只在内存中读取固定描述文件、顶层图标及限额内的嵌套 JAR，不加载类或执行脚本。
//! 声明用于展示与依赖诊断，不能决定文件名、安装路径、远端项目身份或启动参数。

use super::{archive, files};
use crate::job::Job;
use serde_json::Value;
use std::{
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};
use zip::ZipArchive;

mod embedded;
mod environment;
mod relations;
pub use embedded::EmbeddedMod;
pub use environment::Environment;
pub(super) use relations::{Declarations, analyse};

// 描述文件通常很小。签名 JAR 的主清单还包含各个类的摘要，给它单独的读取上限。
const DESCRIPTION_LIMIT: u64 = 256 * 1024;
const MANIFEST_LIMIT: u64 = 2 * files::MIB;
// 列表图标约 40 个逻辑像素，保留两倍分辨率以适配高 DPI 屏幕。
const ICON_SIDE: u32 = 80;
const ICON_LIMIT: u64 = 2 * files::MIB;

#[derive(Default)]
pub(super) struct Descriptor {
    pub name: String,
    pub author: String,
    pub version: String,
    pub declarations: Declarations,
    // 同时保留展示结果和判定依据，使界面无需再次打开文件。
    pub environment: Environment,
    pub environment_source: String,
    pub embedded: Vec<EmbeddedMod>,
    pub embedded_incomplete: bool,
    // 仅扫描期间使用。外层和内层共享解析逻辑，但不合并模组身份。
    manifest: embedded::Manifest,
    // 仅在同一个归档中按名称查找，绝不拼接到磁盘目录或作为网址访问。
    icon: Option<String>,
}

/// Fabric 和 Quilt 都支持直接路径及按像素尺寸列出的多张图标。
fn icon_path(icon: &Value) -> Option<String> {
    if let Some(path) = icon.as_str() {
        return Some(path.to_owned());
    }
    // 优先取满足显示尺寸的最小图片，全是小图时选最大的一张。
    icon.as_object()?
        .iter()
        .filter_map(|(size, path)| {
            let side = size.parse::<u32>().ok()?;
            let path = path.as_str()?;
            (side > 0 && files::relative(path)).then_some((side, path))
        })
        .min_by_key(|(side, _)| (*side < ICON_SIDE, side.abs_diff(ICON_SIDE)))
        .map(|(_, path)| path.to_owned())
}

/// 在后台扫描时生成小图。读取失败只影响图标，已有名称、版本和管理操作仍然有效。
fn thumbnail<R: Read + Seek>(jar: &mut ZipArchive<R>, path: &str) -> Option<image::RgbaImage> {
    if !files::relative(path) {
        return None;
    }
    let raw = member(jar, path, ICON_LIMIT)?;
    let image = crate::io::decode_image(&raw, true).ok()?;
    // 只缩小大图，保留原始比例与透明通道，避免切掉横向标志或放大小型像素图。
    let scaled = if image.width().max(image.height()) > ICON_SIDE {
        image.resize(ICON_SIDE, ICON_SIDE, image::imageops::FilterType::Triangle)
    } else {
        image
    };
    Some(scaled.into_rgba8())
}

/// ZIP 库解析每条记录都会查询或重新定位文件游标，普通的 BufReader 在 seek 时会丢弃缓冲。
/// 直接复用已校验过的中央目录，数千个类文件的索引只读一次。其余内容仍在同一个文件句柄上按需读取。
struct IndexedJar<R> {
    file: R,
    directory: Vec<u8>,
    start: u64,
    length: u64,
    position: u64,
}

impl<R> Seek for IndexedJar<R> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        // 只移动逻辑游标，在确实需要读取文件数据时再移动底层句柄。
        self.position = match from {
            SeekFrom::Start(pos) => Some(pos),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
            SeekFrom::End(delta) => self.length.checked_add_signed(delta),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

impl<R: Read + Seek> Read for IndexedJar<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.length || buffer.is_empty() {
            return Ok(0);
        }
        let offset = self.position.checked_sub(self.start);
        let read = match offset.and_then(|n| self.directory.get(n as usize..)) {
            Some(mut bytes) if !bytes.is_empty() => bytes.read(buffer)?,
            _ => {
                self.file.seek(SeekFrom::Start(self.position))?;
                self.file.read(buffer)?
            }
        };
        self.position += read as u64;
        Ok(read)
    }
}

/// 只接受完全匹配的普通文件。压缩长度和解压长度都受限，不能只依赖中央目录中声明的长度。
fn member<R: Read + Seek>(jar: &mut ZipArchive<R>, name: &str, limit: u64) -> Option<Vec<u8>> {
    // 固定元数据已有独立上限，只有嵌套归档需要跨条目共用可变预算。
    let mut remaining = u64::MAX;
    read_member(jar, name, limit, &mut remaining)
}

/// 在读取前扣除本次开销。即使 CRC 或压缩流损坏，也不能靠反复失败绕过累计上限。
fn read_member<R: Read + Seek>(
    jar: &mut ZipArchive<R>, name: &str, limit: u64, remaining: &mut u64,
) -> Option<Vec<u8>> {
    let directory = jar.central_directory_start();
    let entry = jar.by_name(name).ok()?;
    let size = entry.size();
    if !entry.is_file()
        || entry.encrypted()
        || entry.name_raw() != name.as_bytes()
        || !(1..=limit).contains(&size)
        || entry.compressed_size() > limit + 65_536
        || entry.data_start().checked_add(entry.compressed_size())? > directory
    {
        return None;
    }
    *remaining = (*remaining).checked_sub(size.max(entry.compressed_size()))?;
    // 额外读取一个字节，让 ZIP 读取器完成 CRC 校验，也能识别实际解压量比声明更大的条目。
    let mut bytes = Vec::with_capacity(size as usize);
    entry.take(size + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 == size).then_some(bytes)
}

/// 不展示未替换的构建占位符，也不允许控制字符和双向覆盖字符改变列表中相邻内容的显示。
fn label(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.is_empty()
        || value.len() > 512
        || value.contains("${")
        || value.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return None;
    }
    Some(value.to_owned())
}

/// JAR 主清单按字节换行，空格开头的下一行是上一字段的延续。先拼接再解码，避免截断中文字符。
fn implementation_version(bytes: &[u8]) -> Option<String> {
    let mut value = Vec::new();
    let mut collecting = false;
    for line in bytes.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        // 空行后是各包或资源自己的属性，不能将它们当作整个模组的版本。
        if line.is_empty() {
            break;
        }
        if let Some(rest) = line.strip_prefix(b" ") {
            if collecting {
                value.extend_from_slice(rest);
            }
            continue;
        }
        if collecting {
            break;
        }
        if let Some(colon) = line.iter().position(|&b| b == b':')
            && line[..colon].eq_ignore_ascii_case(b"Implementation-Version")
        {
            collecting = true;
            value.extend_from_slice(&line[colon + 1..]);
        }
    }
    label(std::str::from_utf8(&value).ok()?)
}

/// Quilt 将名称放在 quilt_loader.metadata 下，版本和 ID 则和 Fabric 一样放在各自的模组对象中。
fn json_mod(source: &str, quilt: bool) -> Option<Descriptor> {
    let root: Value = serde_json::from_str(source).ok()?;
    let component = if quilt {
        root.get("quilt_loader")?
    } else {
        &root
    };
    let metadata = if quilt {
        &component["metadata"]
    } else {
        component
    };
    let name = metadata["name"]
        .as_str()
        .and_then(label)
        .or_else(|| component["id"].as_str().and_then(label))?;
    let version = component["version"]
        .as_str()
        .and_then(label)
        .unwrap_or_default();
    // Quilt 的运行侧属于根对象的 minecraft，不能从 quilt_loader 或某个 mixin 推断。
    let mut info = Descriptor {
        name,
        // 兼容作者字符串与带名称的对象；Quilt 的贡献者以名称作为键。
        author: metadata["authors"].as_array().into_iter().flatten()
            .filter_map(|v|v.as_str().or_else(||v["name"].as_str()))
            .chain(metadata["contributors"].as_object().into_iter().flat_map(|m|m.keys().map(String::as_str)))
            .filter_map(label).take(32).collect::<Vec<_>>().join(" "),
        declarations: Declarations::json(component, quilt, &version),
        version,
        icon: icon_path(&metadata["icon"]),
        ..Default::default()
    };
    info.json_environment(&root, quilt);
    info.manifest.json(&root, component, quilt);
    Some(info)
}

/// 一个 Forge 文件可声明多个组件。列表按 JAR 管理，使用首个有名称或标识的组件及其自身的版本。
fn forge_mod<R: Read + Seek>(jar: &mut ZipArchive<R>, source: &str) -> Option<Descriptor> {
    let table = source.parse::<toml::Table>().ok()?;
    let mods = table.get("mods")?.as_array()?;
    // 多个组件可共用同一个主清单版本，最多读取一次，避免重复解压签名清单。
    let manifest_version = mods.iter().take(128).any(|component| {
        component.get("version").and_then(toml::Value::as_str).map(str::trim)
            == Some("${file.jarVersion}")
    }).then(|| member(jar, "META-INF/MANIFEST.MF", MANIFEST_LIMIT)
        .and_then(|bytes| implementation_version(&bytes))).flatten();
    let mut info = mods.iter().take(128).find_map(|component| {
        let name = ["displayName", "modId"]
            .into_iter()
            .find_map(|key| label(component.get(key)?.as_str()?))?;
        // 仅解析加载器定义的主清单引用。缺失版本保留空值，不从文件名或依赖声明猜测。
        let version = match component
            .get("version")
            .and_then(toml::Value::as_str)
            .map(str::trim)
        {
            Some("${file.jarVersion}") => manifest_version.clone(),
            Some(value) => label(value),
            None => None,
        };
        // 使用当前组件自己的 logoFile，多模组归档中不混用其他组件的图片。
        let icon = component
            .get("logoFile")
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        Some(Descriptor {
            name,
            author: component.get("authors").and_then(toml::Value::as_str).and_then(label).unwrap_or_default(),
            declarations: Declarations::forge(&table, manifest_version.as_deref()),
            version: version.unwrap_or_default(),
            icon,
            ..Default::default()
        })
    })?;
    // 为内嵌多模组文件保留各自的名称，不套用第一个组件的展示名。
    info.manifest.forge(mods);
    if table.get("clientSideOnly").and_then(toml::Value::as_bool) == Some(true) {
        info.environment = Environment::Client;
    }
    Some(info)
}

/// 多加载器 JAR 可同时提供几种描述，逐个尝试固定主清单。损坏的辅助描述不能盖过另一个有效描述。
fn metadata<R: Read + Seek>(jar: &mut ZipArchive<R>, loader: &str) -> Option<Descriptor> {
    // 同一个归档可提供不同的加载器清单，优先采用当前实例实际会读取的那一个。
    let mut candidates = [
        "fabric.mod.json",
        "quilt.mod.json",
        "META-INF/neoforge.mods.toml",
        "META-INF/mods.toml",
    ];
    match loader {
        "quilt" => candidates.swap(0, 1),
        "neoforge" => candidates.rotate_left(2),
        "forge" => candidates.rotate_right(1),
        _ => (),
    }
    for path in candidates {
        let Some(bytes) = member(jar, path, DESCRIPTION_LIMIT) else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let source = text.trim_start_matches('\u{feff}');
        let result = match path {
            "quilt.mod.json" => json_mod(source, true),
            "fabric.mod.json" => json_mod(source, false),
            _ => forge_mod(jar, source),
        };
        if let Some(mut info) = result {
            // 记录实际命中的清单，跨加载器回退只用于展示，不能假定它会被实例加载。
            info.manifest.path = path;
            info.finish_environment(loader);
            return Some(info);
        }
    }
    None
}

/// 复用整合包模块的普通文件句柄检查和 ZIP64 中央目录限额。读取失败时由界面回退到原文件名。
fn open_jar(path: &Path) -> Option<ZipArchive<IndexedJar<std::fs::File>>> {
    let mut file = files::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let (start, count, directory) = archive::directory(&mut file, length).ok()?;
    // 每个中央目录记录至少有 46 字节。ZIP64 结束记录可携带任意长度的扩展区，ZIP 库会整块分配，
    // 因此在交给它解析前，另为常规注释和 ZIP64 扩展区各预留约 64 KiB 的上限。
    let trailer = length
        .checked_sub(start)?
        .checked_sub(directory.len() as u64)?;
    if directory.len() < count * 46 || !directory.starts_with(b"PK\x01\x02") || trailer > 128 * 1024
    {
        return None;
    }
    let jar = ZipArchive::new(IndexedJar {
        file,
        directory,
        start,
        length,
        position: 0,
    })
    .ok()?;
    // ZIP 库会按名称合并重复条目，发现数量变化或目录偏移不同就拒绝使用有歧义的内容。
    if jar.len() != count || jar.central_directory_start() != start {
        return None;
    }
    Some(jar)
}

/// 搜索只读模组声明，跳过缩略图解码，损坏或无声明时由调用者显示文件名。
pub(super) fn title(path: &Path, loader: &str) -> Option<Descriptor> {
    metadata(&mut open_jar(path)?, loader)
}

/// 手动导入兼容未声明现代模组清单的旧版 JAR，但同样要求中央目录可读且非空。
pub(super) fn valid(path: &Path) -> bool {
    open_jar(path).is_some_and(|jar| !jar.is_empty())
}

pub(super) fn read(
    path: &Path, loader: &str, job: &Job,
) -> anyhow::Result<Option<(Descriptor, Option<image::RgbaImage>)>> {
    // 名称和图标共用同一份中央目录，滚动列表时无需重新打开 JAR。
    let Some(mut jar) = open_jar(path) else { return Ok(None) };
    // 纯容器可只带 JarJar 索引。即使没有外层模组声明也能展示内部组件。
    let mut info = metadata(&mut jar, loader).unwrap_or_default();
    embedded::scan(&mut jar, loader, &mut info, job)?;
    // 仍然让调用者区分普通 ZIP 和可识别的模组，不能将空描述用于候选核验。
    if info.manifest.path.is_empty() && info.embedded.is_empty() && !info.embedded_incomplete {
        return Ok(None);
    }
    let icon = info
        .icon
        .as_deref()
        .and_then(|path| thumbnail(&mut jar, path));
    Ok(Some((info, icon)))
}

/// 只有通过发布文件摘要核验后才允许用这份声明判断依赖范围。路径、来源和启动参数仍由启动器决定。
pub(super) fn fabric(path: &Path) -> Option<Value> {
    let mut jar = open_jar(path)?;
    let raw = member(&mut jar, "fabric.mod.json", DESCRIPTION_LIMIT)?;
    let data: Value = serde_json::from_slice(&raw).ok()?;
    (data["schemaVersion"] == 1
        && data["id"].as_str().is_some_and(|s| !s.is_empty())
        && data["version"].as_str().is_some_and(|s| !s.is_empty()))
    .then_some(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn descriptors_and_manifest_stay_in_memory() -> anyhow::Result<()> {
        // JSON 中的 ID 可替代缺省名称，缺失的版本必须保持空值。
        let fabric = json_mod(
            r#"{"id":"example","version":"2","icon":"assets/example.png"}"#,
            false,
        )
        .unwrap();
        assert_eq!(
            (fabric.name.as_str(), fabric.version.as_str()),
            ("example", "2")
        );
        assert_eq!(fabric.icon.as_deref(), Some("assets/example.png"));
        // 多尺寸图标选取适合高分屏的资源，忽略非法路径。
        let quilt = json_mod(r#"{"quilt_loader":{"metadata":{"name":"示例","icon":{"32":"small.png","80":"../outside.png","128":"logo.png","512":"big.png"}}}}"#, true).unwrap();
        assert_eq!((quilt.name.as_str(), quilt.version.as_str()), ("示例", ""));
        assert_eq!(quilt.icon.as_deref(), Some("logo.png"));

        // 故意放入无效的 JSON 和带续行的主清单，确认不会读到依赖或单个包的版本。
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default();
        writer.start_file("fabric.mod.json", options)?;
        writer.write_all(b"broken")?;
        writer.start_file("META-INF/neoforge.mods.toml", options)?;
        writer.write_all(
            r#"[[mods]]
displayName = "示例 #1"
logoFile = "logo.png"
version = "${file.jarVersion}"
[[dependencies.example]]
versionRange = "[1.21,)"
"#
            .as_bytes(),
        )?;
        // 用内存 PNG 验证缩小后宽高比和透明度，不写入实例目录。
        let mut png = Cursor::new(Vec::new());
        let pixels = image::RgbaImage::from_pixel(160, 80, image::Rgba([20, 80, 160, 128]));
        pixels.write_to(&mut png, image::ImageFormat::Png)?;
        writer.start_file("logo.png", options)?;
        writer.write_all(png.get_ref())?;
        writer.start_file("META-INF/MANIFEST.MF", options)?;
        writer.write_all(b"Manifest-Version: 1.0\r\nImplementation-Version: 1.2.\r\n 3\r\n\r\nName: test\r\nImplementation-Version: 9.9\r\n")?;
        // 在内存中模拟已完成目录预读的文件，覆盖 ZIP 库在索引和描述文件之间来回定位的路径。
        let file = writer.finish()?;
        let length = file.get_ref().len() as u64;
        let start = ZipArchive::new(file.clone())?.central_directory_start();
        let directory = file.get_ref()[start as usize..file.get_ref().len() - 22].to_vec();
        let mut jar = ZipArchive::new(IndexedJar {
            file,
            directory,
            start,
            length,
            position: 0,
        })?;
        assert!(member(&mut jar, "fabric.mod.json", 5).is_none());
        let info = metadata(&mut jar, "neoforge").unwrap();
        assert_eq!(
            (info.name.as_str(), info.version.as_str()),
            ("示例 #1", "1.2.3")
        );
        let icon = thumbnail(&mut jar, info.icon.as_deref().unwrap()).unwrap();
        assert_eq!(icon.dimensions(), (80, 40));
        assert_eq!(icon.get_pixel(0, 0)[3], 128);
        assert!(thumbnail(&mut jar, "fabric.mod.json").is_none());
        let plain = forge_mod(&mut jar, "[[mods]]\nmodId = 'example'").unwrap();
        assert_eq!(
            (plain.name.as_str(), plain.version.as_str()),
            ("example", "")
        );
        assert!(plain.icon.is_none());
        Ok(())
    }
}
