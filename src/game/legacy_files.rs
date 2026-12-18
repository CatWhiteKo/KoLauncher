//! 旧客户端在启动时直接读取动态库和按名称排列的资源。下载仍走原版的摘要校验链，
//! 这里仅从已安装的缓存生成客户端需要的副本，绝不将解压条目的名称当作系统路径。

use super::{checked_path, field, matches_file, plan::Plan, sha1, valid_sha1};
use crate::{
    io::{read_limited, write_atomic},
    job::Job,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    collections::HashSet,
    io::{Cursor, Read},
    path::Path,
};
use zip::ZipArchive;

// 原生分类包与旧资源对象都很小。限制单次内存使用和展开后的总量，避免本地清单受损耗尽磁盘。
const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_EXPANDED: u64 = 512 * 1024 * 1024;

/// 校验本次实际读取的字节，防止校验缓存后、重新打开压缩包或资源时文件发生变化。
fn verified(path: &Path, size: u64, hash: &str) -> Result<Vec<u8>> {
    ensure!(size <= MAX_FILE, "旧版依赖文件超过大小限制。");
    let bytes = read_limited(path, size)
        .with_context(|| format!("无法读取 {}，请修复实例。", path.display()))?;
    ensure!(
        bytes.len() as u64 == size && sha1(&bytes)? == hash,
        "{} 已损坏，请修复实例。",
        path.display()
    );
    Ok(bytes)
}

impl Plan {
    /// 只跳过需要自行解压的旧式原生包。现代版本在类路径中加载的带平台后缀的 JAR 仍需保留。
    pub(super) fn is_native(&self, path: &str) -> bool {
        self.natives.contains_key(path)
    }

    /// 按库声明顺序读取当前系统的原生包。所有输出都限制在本次实例的版本专属目录内。
    pub(super) fn prepare_legacy(
        &self,
        root: &Path,
        game_dir: &Path,
        natives: &Path,
        job: &Job,
    ) -> Result<()> {
        if !self.natives.is_empty() {
            ensure!(
                natives.starts_with(game_dir) && natives != game_dir,
                "原生库目录不在当前游戏实例内。"
            );
            let mut remaining = MAX_EXPANDED;
            let mut written = HashSet::new();
            job.progress("解压游戏原生库", 0, self.natives.len());
            for (index, file) in self
                .files
                .iter()
                .filter(|f| self.is_native(&f.path))
                .enumerate()
            {
                job.check()?;
                let path = checked_path(root, &file.path, false)?;
                let size = file.size.context("原生库缺少预期大小。")?;
                let bytes = verified(&path, size, &file.sha1)?;
                let exclude = &self.natives[&file.path];
                let mut zip =
                    ZipArchive::new(Cursor::new(bytes)).context("无法读取原生库压缩包。")?;
                ensure!(zip.len() <= 4096, "原生库压缩包条目过多。");
                for ordinal in 0..zip.len() {
                    job.check()?;
                    let mut entry = zip.by_index(ordinal)?;
                    let name =
                        std::str::from_utf8(entry.name_raw()).context("原生库文件名无效。")?;
                    if entry.is_dir()
                        || name.starts_with("META-INF/")
                        || exclude.iter().any(|prefix| name.starts_with(prefix))
                    {
                        continue;
                    }
                    // 归档只能提供普通文件，链接、设备、加密条目及路径穿越均不能落盘。
                    let kind = entry.unix_mode().unwrap_or(0) & 0o170000;
                    ensure!(
                        !entry.encrypted() && !entry.is_symlink() && matches!(kind, 0 | 0o100000),
                        "原生库压缩包包含不受支持的文件类型。"
                    );
                    let destination = checked_path(natives, name, false)?;
                    // 只提取动态库，签名、清单、许可证和无关的附加内容不参与本机加载。
                    let key = name.to_ascii_lowercase();
                    if ![".dll", ".so", ".jnilib", ".dylib"]
                        .iter()
                        .any(|ext| key.ends_with(ext))
                        && !key.contains(".so.")
                    {
                        continue;
                    }
                    ensure!(written.insert(key), "不同原生库包包含同名文件 {name}。");
                    let size = entry.size();
                    ensure!(
                        size > 0 && size <= MAX_FILE && size <= remaining,
                        "原生库解压大小无效。"
                    );
                    remaining -= size;
                    // 读到 EOF 触发 zip 的 CRC 校验，多读一个字节可发现实际长度超过声明的条目。
                    let mut data = Vec::with_capacity(size as usize);
                    entry.by_ref().take(size + 1).read_to_end(&mut data)?;
                    ensure!(data.len() as u64 == size, "原生库文件长度与声明不符。");
                    if !matches_file(&destination, size, &sha1(&data)?, job)? {
                        // 只为确实需要重写的原生库检查临时文件空间。
                        crate::io::space::require(&destination, size)?;
                        write_atomic(&destination, &data)?;
                    }
                }
                job.progress("解压游戏原生库", index + 1, self.natives.len());
            }
        }
        self.map_assets(root, game_dir, job)
    }

    /// pre-1.6 从实例的 resources 读取声音等资源，legacy 则通过 game_assets 使用共享虚拟目录。
    /// 现代版本直接读取分片对象，不增加启动时的磁盘访问。
    fn map_assets(&self, root: &Path, game_dir: &Path, job: &Job) -> Result<()> {
        let (base, relative, flag) = match self.index_id.as_str() {
            "pre-1.6" => (game_dir, "resources", "map_to_resources"),
            "legacy" => (root, "assets/virtual/legacy", "virtual"),
            _ => return Ok(()),
        };
        job.check()?;
        let target = checked_path(base, relative, true)?;
        let path = checked_path(root, &self.index.path, false)?;
        let size = self.index.size.context("旧版资源索引缺少预期长度。")?;
        let index: Value = serde_json::from_slice(&verified(&path, size, &self.index.sha1)?)?;
        ensure!(index[flag] == true, "旧版资源索引缺少对应的目录映射标记。");
        let objects = index["objects"]
            .as_object()
            .filter(|m| !m.is_empty())
            .context("旧版资源索引缺少对象。")?;
        let mut remaining = MAX_EXPANDED;
        let mut names = HashSet::new();
        job.progress("准备旧版游戏资源", 0, objects.len());
        for (i, (name, object)) in objects.iter().enumerate() {
            job.check()?;
            let hash = field(object, "hash")?;
            let size = object["size"].as_u64().context("旧版资源对象大小无效。")?;
            ensure!(
                valid_sha1(hash)
                    && size <= MAX_FILE
                    && size <= remaining
                    && names.insert(name.to_ascii_lowercase()),
                "旧版资源索引包含无效或重复的文件。"
            );
            remaining -= size;
            // 映射名称可能含多级目录，逐层检查设备名、路径分隔符、符号链接和 Windows 重解析点。
            let destination = checked_path(&target, name, false)?;
            if !matches_file(&destination, size, hash, job)? {
                let source = checked_path(
                    root,
                    &format!("assets/objects/{}/{hash}", &hash[..2]),
                    false,
                )?;
                crate::io::space::require(&destination, size)?;
                let data = verified(&source, size, hash)?;
                // 复制文件而不创建硬链接，游戏修改实例的资源不会污染共享对象或其他版本。
                job.check()?;
                write_atomic(&destination, &data)?;
            }
            job.progress("准备旧版游戏资源", i + 1, objects.len());
        }
        Ok(())
    }
}
