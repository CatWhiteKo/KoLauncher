//! 游戏子系统。目录浏览只提供选择，安装会按版本号回到 Mojang 清单核验摘要。
//! 原版安装、修复与进程启动共用依赖计划。只有加载器的锁定文件可补充启动参数。

pub(crate) mod catalog;
mod benchmark;
mod commands;
mod console;
mod performance;
mod download;
mod forge;
// 只有 Windows 启动进程时才需要临时协调同一 Java 路径的图形偏好。
#[cfg(windows)]
mod gpu;
mod install;
mod launch;
pub(crate) mod network;
mod legacy_files;
mod loader;
mod online;
pub(crate) mod optifine;
mod plan;
mod repair;
mod sources;
mod tweaks;
mod window;

pub(crate) use commands::Commands;
pub use console::{Console, GameProcess, Stop};
pub use install::{install, local_versions, versions};
pub(crate) use forge::install_forge_server;
pub(crate) use benchmark::benchmark;
pub(crate) use sources::{DownloadKind, DownloadSources, SourceRates};
pub use launch::launch;
pub(crate) use loader::liteloader;
pub use loader::{loader_versions, prepare_loader};
pub use plan::required_java;
pub use repair::{LoaderRepair, repair_loader};

/// 首次准备前只按 MMC 中的精确版本号判断目录。1.6 之前的正式版和早期客户端使用材质包。
pub(crate) fn legacy_texture_version(version: &str) -> bool {
    version
        .strip_prefix("1.")
        .and_then(|s| s.split(['.', '-', ' ']).next()?.parse::<u32>().ok())
        .is_some_and(|minor| minor < 6)
        || ["a1.", "b1.", "c0.", "inf-", "rd-"].iter().any(|prefix| version.starts_with(prefix))
        // 周快照从 13w24a 开始使用 resourcepacks，直接比较年份和周数，无需联网取版本清单。
        || version.split_once('w').is_some_and(|(year, week)| {
            year.len() == 2 && week.len() == 3 && year.bytes().all(|b| b.is_ascii_digit())
                && week.get(..2).is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()) && (year, n) < ("13", "24"))
        })
}

/// 资源包管理与在线安装共用目录规则，准备完毕后还可按官方的实际发行日期识别早期版本。
pub(crate) fn legacy_textures(version: &str, metadata: &serde_json::Value) -> bool {
    legacy_texture_version(version)
        || metadata["releaseTime"]
            .as_str()
            .and_then(|s| s.get(..10))
            .is_some_and(|date| date < "2013-06-13")
}

/// 组件页复用实际安装计划。过滤系统架构、展开旧版原生库分类器后只返回依赖路径，
/// 客户端、本地日志配置与索引已经在各自的条目中表示，不计入依赖库数量。
pub(crate) fn component_jars(metadata: &serde_json::Value) -> anyhow::Result<Vec<String>> {
    Ok(plan::Plan::parse(metadata)?
        .files
        .into_iter()
        .filter_map(|file| file.path.strip_prefix("libraries/").map(str::to_owned))
        .collect())
}

/// 手动安装只允许已经接入并能校验的加载器。纯原版没有加载器，用 None 表达。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
pub enum ModLoader {
    Fabric,
    Quilt,
    Forge,
    NeoForge,
}

impl ModLoader {
    /// 界面和实例锁共用这四种标识。作者提供的文本不能决定下载仓库或程序入口。
    pub fn id(self) -> &'static str {
        match self {
            Self::Fabric => "fabric",
            Self::Quilt => "quilt",
            Self::Forge => "forge",
            Self::NeoForge => "neoforge",
        }
    }
}

/// 是否需要用 Java 执行客户端补丁安装器。LaunchWrapper 直接装载已校验的库，不运行补丁安装器。
pub(crate) fn installer_needs_java(mc: &str, name: &str) -> bool {
    matches!(name, "forge" | "neoforge") && !loader::launchwrapper(mc, name)
}

/// 界面只保存来源提供的精确构建号及展示状态，真正安装时仍由对应的安装器验证清单。
#[derive(Clone, PartialEq, Eq)]
pub struct LoaderVersion {
    pub version: String,
    pub recommended: bool,
    pub preview: bool,
}

/// 新建实例时锁定用户已选的加载器和构建号，不能在下载结束时改成后来发布的版本。
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LoaderSelection {
    pub kind: ModLoader,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optifine: Option<String>,
}

use crate::{
    io::{read_limited, regular},
    job::Job,
    mmc::Digest,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

// 限制不带大小标记的 JSON。客户端、库和美术资源逐块流式处理，不占用同等大小的内存。
const MAX_JSON: u64 = crate::io::MAX_CONFIG;
const BLOCK: usize = 128 * 1024;

/// 必填字段由调用处决定，错误中只显示字段名，不打印网络返回的整份内容。
fn field<'a>(object: &'a Value, key: &str) -> Result<&'a str> {
    object[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("游戏配置缺少有效的 {key} 字段。"))
}

/// 版本同时可能进入文件系统和 URL，只允许 ASCII 标识，排除通配符、分隔符与设备路径。
fn valid_id(id: &str) -> bool {
    id.len() <= 128
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
        && !id.ends_with('.')
        && !device_name(id)
}

/// 官方早期预发布版及 3D Shareware 在版本号中包含空格。逐段检查后可安全地用作单个文件名，
/// 但加载器的 Maven 坐标、资源索引和其他标识仍然只接受不含空格的 valid_id。
pub(crate) fn valid_version_id(id: &str) -> bool {
    id.len() <= 128 && id.split(' ').all(valid_id)
}

/// Windows 的保留设备名即使加了扩展名也不能作为普通文件，跨平台使用同一套路径约束。
fn device_name(part: &str) -> bool {
    let base = part
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((base.starts_with("LPT") || base.starts_with("COM"))
            && base.len() == 4
            && base.as_bytes()[3].is_ascii_digit())
}

/// 统一使用小写十六进制，不能让截断或非十六进制输入参与下载和路径生成。
fn valid_sha1(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// 只接受预期类型的普通目录或文件。符号链接和 Windows 重解析点都可能绕过数据目录。
fn check_kind(path: &Path, directory: bool) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).with_context(|| format!("无法检查 {}。", path.display())),
    };
    if !regular(&meta) || (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        // 保留 I/O 错误类型。修复流程只重建缺失或损坏的内容，绝不把链接或异常目录当成缓存未命中。
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "游戏路径不是预期的普通文件或目录，已停止访问 {}。",
                path.display()
            ),
        )
        .into());
    }
    Ok(())
}

/// 自固定的本地根目录向下逐层验证，不能只查最终文件。新文件可在验证后由调用方创建。
pub(crate) fn checked_path(base: &Path, relative: &str, directory: bool) -> Result<PathBuf> {
    ensure!(base.is_absolute(), "游戏数据目录必须是绝对路径。");
    check_kind(base, true)?;
    let mut path = base.to_owned();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        ensure!(
            !part.is_empty()
                && !part.ends_with(['.', ' '])
                && !part.contains(char::is_control)
                && !part.contains(['\\', ':', '\0', ';', '*', '?', '<', '>', '|', '"'])
                && !device_name(part),
            "游戏文件路径不安全。"
        );
        path.push(part);
        check_kind(&path, directory || parts.peek().is_some())?;
    }
    Ok(path)
}

/// 与下载阶段使用同一 MMC 分块校验器。大小吻合只是预检，修复和启动均核对真实内容。
pub(crate) fn matches_file(path: &Path, size: u64, sha1: &str, job: &Job) -> Result<bool> {
    Ok(valid_sha1(sha1) && file_sha1(path, size, job)?.as_deref() == Some(sha1))
}

/// 对确定长度的文件计算摘要。文件不存在、被截断或读取时增长都不能作为可信的校验结果。
fn file_sha1(path: &Path, size: u64, job: &Job) -> Result<Option<String>> {
    job.check()?;
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("无法读取 {}。", path.display())),
    };
    if file.metadata()?.len() != size {
        return Ok(None);
    }
    let mut digest = Digest::new(160)?;
    // 数千个小型资产各自只分配实际需要的缓冲，空文件仍保留一字节以识别并发追加。
    let mut block = vec![0; size.clamp(1, BLOCK as u64) as usize];
    let mut total = 0;
    loop {
        // 遍历大量缓存或大型 JAR 时也响应取消，避免一直等到下一次网络请求。
        job.check()?;
        let n = file.read(&mut block)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > size {
            return Ok(None);
        }
        digest.update(&block[..n]);
    }
    Ok((total == size).then(|| digest.finish()))
}

/// 元数据直接对即将解析的字节做摘要，避免先验文件再重新打开造成内容不一致。
fn sha1(bytes: &[u8]) -> Result<String> {
    let mut digest = Digest::new(160)?;
    digest.update(bytes);
    Ok(digest.finish())
}
