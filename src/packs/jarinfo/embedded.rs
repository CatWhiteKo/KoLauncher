//! 在内存中递归读取内嵌模组。只报告真实模组清单，不将 JarJar 的 Maven 坐标当作模组 ID。
use super::{
    DESCRIPTION_LIMIT, Descriptor, Environment, Job, Value, files, label, member, metadata,
    read_member,
};
use std::{
    collections::HashSet,
    io::{Cursor, Read, Seek},
};
use zip::ZipArchive;

// 每个顶层文件独立计费。归档数量同时限制空包、损坏包和大量极小条目的解析开销。
const MAX_DEPTH: usize = 3;
const MAX_JARS: usize = 128;
const MAX_MODS: usize = 512;
const MAX_JAR: u64 = 16 * files::MIB;
const MAX_TOTAL: u64 = 64 * files::MIB;
const JARJAR: &str = "META-INF/jarjar/metadata.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddedMod {
    pub name: String,
    pub id: String,
    pub version: String,
    // 只用于展示，分隔符表示进入下一层归档，不能将这条链作为磁盘路径使用。
    pub path: String,
    pub environment: Environment,
    // 与外层统一，便于悬浮时核对内嵌组件自身的运行侧依据。
    pub environment_source: String,
    // 单纯在文件中发现模组不代表会被加载。该标志仅供本地诊断使用。
    pub(in crate::packs) provider: bool,
}

#[derive(Default)]
pub(super) struct Manifest {
    pub(super) path: &'static str,
    pub(super) default_environment: bool,
    paths: Vec<String>,
    names: Vec<(String, String)>,
    incomplete: bool,
    schema_valid: bool,
}

impl Manifest {
    // Fabric 使用对象中的 file，Quilt 使用字符串数组。只接收各自格式允许的类型。
    pub(super) fn json(&mut self, root: &Value, component: &Value, quilt: bool) {
        // 不能让清洗后的显示名或 ID 冒充加载器能接受的原始声明。
        let schema = if quilt {
            "schema_version"
        } else {
            "schemaVersion"
        };
        self.schema_valid = root[schema] == 1
            && component["id"].as_str().is_some_and(|id| {
                // 运行时组件只能由实例提供，不能让同名内嵌文件接管 Java 或加载器检查。
                !matches!(
                    id,
                    "minecraft"
                        | "java"
                        | "fabricloader"
                        | "quilt_loader"
                        | "forge"
                        | "neoforge"
                        | "fml"
                        | "javafml"
                ) && (2..=64).contains(&id.len())
                    && id.as_bytes()[0].is_ascii_lowercase()
                    && id.bytes().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-')
                    })
            })
            && component["version"]
                .as_str()
                .is_some_and(|v| v == v.trim() && label(v).is_some());
        let Some(jars) = component.get("jars") else {
            return;
        };
        let Some(entries) = jars.as_array() else {
            self.incomplete = true;
            return;
        };
        self.incomplete |= entries.len() > MAX_JARS;
        for entry in entries.iter().take(MAX_JARS) {
            let value = if quilt { entry } else { &entry["file"] };
            if let Some(path) = value.as_str().filter(|p| valid_path(p)) {
                self.paths.push(path.to_owned());
            } else {
                self.incomplete = true;
            }
        }
    }

    // 与 Declarations::forge 使用相同的条目上限和 ID 清洗方式，避免名称错位。
    pub(super) fn forge(&mut self, mods: &[toml::Value]) {
        self.incomplete = mods.len() > 128;
        for entry in mods.iter().take(128) {
            if let Some(id) = entry
                .get("modId")
                .and_then(toml::Value::as_str)
                .and_then(label)
                && let Some(name) = entry
                    .get("displayName")
                    .and_then(toml::Value::as_str)
                    .and_then(label)
            {
                self.names.push((id, name));
            }
        }
    }

    // JarJar 还要由加载器按 Maven 区间在多个容器间选版，不能仅凭 path 断定最终加载。
    // 这里只用索引确定扫描优先级，损坏索引仍允许从真实条目恢复展示信息。
    fn jarjar<R: Read + Seek>(&mut self, jar: &mut ZipArchive<R>) -> Option<()> {
        let raw = member(jar, JARJAR, DESCRIPTION_LIMIT)?;
        let data: Value = serde_json::from_slice(&raw).ok()?;
        let entries = data["jars"].as_array()?;
        for entry in entries {
            let path = entry["path"].as_str()?;
            if self.paths.len() >= MAX_JARS || !valid_path(path) {
                return None;
            }
            self.paths.push(path.to_owned());
        }
        Some(())
    }

    // 依赖诊断只认加载器原生清单。跨加载器回退、未知环境与非标准清单只展示。
    fn supports(&self, loader: &str, info: &Descriptor) -> bool {
        self.schema_valid
            && !self.incomplete
            && matches!(
                (loader, self.path),
                ("fabric", "fabric.mod.json") | ("quilt", "quilt.mod.json")
            )
            && matches!(info.environment, Environment::Client | Environment::Both)
    }
}

fn valid_path(path: &str) -> bool {
    // 拒绝父目录、设备路径、控制字符和会伪造层级的分隔符；匹配时保留原始大小写。
    path.len() <= 512
        && !path.contains("!/")
        && files::relative(path)
        && path.to_ascii_lowercase().ends_with(".jar")
}

/// 内层输入是切片，不能复用只接受 File 的外层 ZIP64 索引器。在 ZIP 库分配前先限制
/// 普通单卷中央目录、条目数与结束记录，拒绝 ZIP64 定位器和带歧义的注释签名。
fn open(bytes: &[u8]) -> Option<ZipArchive<Cursor<&[u8]>>> {
    let tail = bytes.len().saturating_sub(65535 + 22);
    let end = tail + bytes[tail..].windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let footer = bytes.get(end..end + 22)?;
    let short = |i: usize| u16::from_le_bytes([footer[i], footer[i + 1]]) as usize;
    let number = |i: usize| {
        u32::from_le_bytes([footer[i], footer[i + 1], footer[i + 2], footer[i + 3]]) as usize
    };
    let (count, length, start) = (short(10), number(12), number(16));
    if end + 22 + short(20) != bytes.len()
        || number(4) != 0
        || short(8) != count
        || count > 16_384
        || length > 4 * 1024 * 1024
        || length < count * 46
        || start.checked_add(length)? != end
        || (end >= 20 && &bytes[end - 20..end - 16] == b"PK\x06\x07")
    {
        return None;
    }
    // 再核对库实际选择的目录，重复成员名被库合并时整份内层归档都不采信。
    let jar = ZipArchive::new(Cursor::new(bytes)).ok()?;
    (jar.len() == count && jar.central_directory_start() == start as u64).then_some(jar)
}

struct Scan<'a> {
    loader: &'a str,
    job: &'a Job,
    remaining: u64,
    attempts: usize,
    results: Vec<EmbeddedMod>,
    incomplete: bool,
}

impl Scan<'_> {
    fn visit<R: Read + Seek>(
        &mut self,
        jar: &mut ZipArchive<R>,
        info: &mut Descriptor,
        prefix: &str,
        depth: usize,
        parent_active: bool,
    ) -> anyhow::Result<()> {
        // 先记录 JSON 显式引用的数量。随后追加的 JarJar 或未声明文件只能用于展示。
        let declared = info.manifest.paths.len();
        let has_jarjar = jar.file_names().any(|name| name == JARJAR);
        if has_jarjar && info.manifest.jarjar(jar).is_none() {
            info.manifest.incomplete = true;
        }
        self.incomplete |= info.manifest.incomplete;
        let active = parent_active && info.manifest.supports(self.loader, info);
        let mut paths = std::mem::take(&mut info.manifest.paths);
        let mut seen: HashSet<_> = paths.iter().cloned().collect();
        // 仍展示未在索引登记的内嵌模组，普通 Java 库没有模组清单，不会生成虚构条目。
        for name in jar.file_names() {
            if !name
                .as_bytes()
                .last_chunk::<4>()
                .is_some_and(|s| s.eq_ignore_ascii_case(b".jar"))
            {
                continue;
            }
            if paths.len() >= MAX_JARS && !seen.contains(name) {
                self.incomplete = true;
                break;
            }
            if !valid_path(name) {
                self.incomplete = true;
            } else if seen.insert(name.to_owned()) {
                paths.push(name.to_owned());
            }
        }
        seen.clear();
        for (index, path) in paths.into_iter().enumerate() {
            self.job.check()?;
            if !seen.insert(path.clone()) {
                continue;
            }
            // 所有层共用一次预算，遇到超限只中止当前分支，不丢弃已读出的兄弟节点。
            if depth >= MAX_DEPTH || self.attempts >= MAX_JARS || self.results.len() >= MAX_MODS {
                self.incomplete = true;
                break;
            }
            self.attempts += 1;
            let Some(bytes) = read_member(jar, &path, MAX_JAR, &mut self.remaining) else {
                self.incomplete = true;
                continue;
            };
            let Some(mut child) = open(&bytes) else {
                self.incomplete = true;
                continue;
            };
            // 二次解压的固定描述文件也计入总额，防止大量小包反复解压大型主清单。
            let mut has_descriptor = false;
            let mut charge = 0u64;
            for name in [
                "fabric.mod.json",
                "quilt.mod.json",
                "META-INF/mods.toml",
                "META-INF/neoforge.mods.toml",
                JARJAR,
                "META-INF/MANIFEST.MF",
            ] {
                if let Ok(entry) = child.by_name(name) {
                    has_descriptor |= !matches!(name, JARJAR | "META-INF/MANIFEST.MF");
                    charge = charge.saturating_add(entry.size().max(entry.compressed_size()));
                }
            }
            let Some(left) = self.remaining.checked_sub(charge) else {
                self.incomplete = true;
                continue;
            };
            self.remaining = left;
            let mut nested = metadata(&mut child, self.loader).unwrap_or_default();
            // 普通库允许没有模组身份。已带模组清单却解析不出本体时，明确标记结果不完整。
            self.incomplete |= has_descriptor
                && !nested
                    .declarations
                    .providers
                    .iter()
                    .any(|(_, _, alias)| !alias);
            let provider =
                active && index < declared && nested.manifest.supports(self.loader, &nested);
            let location = if prefix.is_empty() {
                path
            } else {
                format!("{prefix}!/{path}")
            };
            // 只列出实际组件，不将 provides 别名重复展示为独立模组。
            for (id, version, alias) in &nested.declarations.providers {
                if *alias {
                    continue;
                }
                if self.results.len() >= MAX_MODS {
                    self.incomplete = true;
                    break;
                }
                let name = match nested.manifest.path {
                    "META-INF/mods.toml" | "META-INF/neoforge.mods.toml" => nested
                        .manifest
                        .names
                        .iter()
                        .find(|(key, _)| key == id)
                        .map(|(_, name)| name)
                        .unwrap_or(id),
                    _ => &nested.name,
                };
                self.results.push(EmbeddedMod {
                    name: name.clone(),
                    id: id.clone(),
                    version: version.clone(),
                    path: location.clone(),
                    environment: nested.environment,
                    environment_source: nested.environment_source.clone(),
                    provider,
                });
            }
            // 递归只传递当前分支的资格，未声明或仅服务端的父包不能借子包满足依赖。
            self.visit(&mut child, &mut nested, &location, depth + 1, provider)?;
        }
        Ok(())
    }
}

pub(super) fn scan<R: Read + Seek>(
    jar: &mut ZipArchive<R>,
    loader: &str,
    info: &mut Descriptor,
    job: &Job,
) -> anyhow::Result<()> {
    let mut scan = Scan {
        loader,
        job,
        remaining: MAX_TOTAL,
        attempts: 0,
        results: Vec::new(),
        incomplete: false,
    };
    scan.visit(jar, info, "", 0, true)?;
    info.embedded = scan.results;
    info.embedded_incomplete = scan.incomplete;
    Ok(())
}
