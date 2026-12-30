//! ZIP 只读目录和明确点开的成员；目录包逐级持有普通目录句柄。两种来源均不执行、展开或改写包内文件。
use super::{Builder, Category, Entry, Instance, Job, Kind, Source, preview_text, t, write};
use crate::{
    game,
    io::{self, physical::Physical},
    library::{DirectoryId, identify_directory},
    packs::{open_local, safe_relative},
};
use anyhow::{Context as _, Result, ensure};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
};
use zip::ZipArchive;

const MANIFEST: &str = "pack.mcmeta";
const META_LIMIT: u64 = 512 * 1024;
const LANG_LIMIT: u64 = 2 * 1024 * 1024;
const IMAGE_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Budget {
    nodes: usize,
    bytes: u64,
    path_bytes: usize,
}

impl Budget {
    fn visit(&mut self, count: usize) -> Result<()> {
        self.nodes += count;
        ensure!(
            self.nodes <= 240_000,
            "{}",
            t("包内文件总数过多。", "Too many entries across packs.")
        );
        Ok(())
    }

    fn account(&mut self, bytes: usize) -> Result<()> {
        self.bytes += bytes as u64;
        ensure!(
            self.bytes <= 48 * 1024 * 1024,
            "{}",
            t(
                "语言与清单总量超过 48 MiB。",
                "Language and metadata exceed 48 MiB."
            )
        );
        Ok(())
    }
}

#[derive(PartialEq, Eq)]
struct Version {
    identity: Physical,
    size: u64,
    modified: std::time::SystemTime,
}

fn physical(file: &File) -> Result<Version> {
    let metadata = file.metadata()?;
    #[cfg(windows)]
    let identity = io::physical::physical(file);
    #[cfg(unix)]
    let identity = io::physical::physical(&metadata);
    Ok(Version {
        identity: identity.context(t(
            "不能核对资源文件身份。",
            "Cannot verify resource file identity.",
        ))?,
        size: metadata.len(),
        modified: metadata.modified()?,
    })
}

type Archive = ZipArchive<BufReader<File>>;

/// 在 ZIP 库按条目数分配内存之前核对单卷尾记录。只接受受限的普通目录或定长 ZIP64 记录。
pub(in crate::settings::media) fn archive(mut file: File) -> Result<Archive> {
    let length = file.metadata()?.len();
    ensure!(
        (22..=1024 * 1024 * 1024).contains(&length),
        "ZIP 长度无效或超过 1 GiB。"
    );
    let mut tail = vec![0; length.min(22 + u16::MAX as u64 + 76) as usize];
    file.seek(SeekFrom::End(-(tail.len() as i64)))?;
    file.read_exact(&mut tail)?;
    let offset = tail
        .windows(4)
        .rposition(|bytes| bytes == b"PK\x05\x06")
        .context("缺少 ZIP 结束记录。")?;
    let end = &tail[offset..];
    ensure!(end.len() >= 22, "ZIP 结束记录过短。");
    let short = |offset: usize| u16::from_le_bytes([end[offset], end[offset + 1]]);
    ensure!(
        short(4) == 0
            && short(6) == 0
            && short(8) == short(10)
            && end.len() == 22 + usize::from(short(20)),
        "ZIP 分卷或目录不完整。"
    );
    let mut count = u64::from(short(10));
    let mut size = u64::from(u32::from_le_bytes(end[12..16].try_into()?));
    let mut start = u64::from(u32::from_le_bytes(end[16..20].try_into()?));
    let mut footer = length - end.len() as u64;
    if offset >= 20 && &tail[offset - 20..offset - 16] == b"PK\x06\x07" {
        ensure!(offset >= 76, "ZIP64 记录不完整。");
        let record = &tail[offset - 76..offset];
        let wide = |index: usize| -> Result<u64> {
            Ok(u64::from_le_bytes(record[index..index + 8].try_into()?))
        };
        footer -= 76;
        ensure!(
            &record[..4] == b"PK\x06\x06"
                && wide(4)? == 44
                && wide(16)? == 0
                && wide(24)? == wide(32)?
                && record[60..64] == [0; 4]
                && wide(64)? == footer
                && record[72..76] == [1, 0, 0, 0],
            "ZIP64 目录不受支持。"
        );
        count = wide(32)?;
        size = wide(40)?;
        start = wide(48)?;
    }
    ensure!(
        (1..=100_000).contains(&count)
            && size >= 46 * count
            && size <= 16 * 1024 * 1024
            && start.checked_add(size) == Some(footer),
        "ZIP 目录过大或越界。"
    );
    let zip = ZipArchive::new(BufReader::new(file))?;
    ensure!(
        zip.len() as u64 == count && zip.central_directory_start() == start,
        "ZIP 包含重复文件或目录不一致。"
    );
    Ok(zip)
}

/// 对声明长度、实际解压量和压缩长度分别限流。读至末尾以便 ZIP 库检查 CRC。
fn read_checked(reader: impl Read, size: u64, limit: u64, job: &Job) -> Result<Vec<u8>> {
    ensure!(
        size <= limit,
        "{}",
        t("资源过大，未读取。", "Resource is too large to preview.")
    );
    let mut result = Vec::with_capacity(size as usize);
    let mut input = reader.take(size + 1);
    let mut block = [0u8; 32 * 1024];
    loop {
        job.check()?;
        let count = input.read(&mut block)?;
        if count == 0 {
            break;
        }
        result.extend_from_slice(&block[..count]);
    }
    ensure!(result.len() as u64 == size, "资源大小与声明不符。");
    Ok(result)
}

fn member(zip: &mut Archive, path: &str, limit: u64, job: &Job) -> Result<Vec<u8>> {
    let start = zip.central_directory_start();
    let file = zip.by_name(path)?;
    ensure!(
        file.is_file()
            && !file.is_symlink()
            && !file.encrypted()
            && file.name_raw() == path.as_bytes()
            && file.compressed_size() <= limit * 2
            && file
                .data_start()
                .checked_add(file.compressed_size())
                .is_some_and(|end| end <= start),
        "ZIP 成员无效或过大。"
    );
    let size = file.size();
    read_checked(file, size, limit, job)
}

fn payload(path: &str) -> Option<u64> {
    if path == MANIFEST {
        Some(META_LIMIT)
    } else if Category::of(path) == Some(Category::Language) {
        Some(LANG_LIMIT)
    } else {
        None
    }
}

type Members = BTreeMap<Arc<str>, Version>;

/// 只进入根清单和 assets 的三类子树；每一层的目录句柄都活到递归返回，拒绝链接和设备。
fn collect(
    root: &Path,
    prefix: &str,
    files: &mut Members,
    budget: &mut Budget,
    job: &Job,
) -> Result<()> {
    let directory = root.join(prefix);
    let _guard = identify_directory(&directory)?;
    let depth = prefix.matches('/').count() + usize::from(!prefix.is_empty());
    ensure!(depth <= 32, "资源目录层数过多。");
    for child in fs::read_dir(directory)? {
        // 发布后的逐成员复核也走这里。取消需要明确传到事务边界，不能误吞真实的文件错误。
        write::check(job)?;
        budget.visit(1)?;
        let child = child?;
        let Some(name) = child.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if (depth == 0 && name != MANIFEST && name != "assets")
            || (depth == 2 && !matches!(name.as_str(), "models" | "lang" | "textures"))
        {
            continue;
        }
        let path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        ensure!(
            path.len() <= 768 && safe_relative(&path),
            "资源包中存在不安全路径。"
        );
        let metadata = fs::symlink_metadata(child.path())?;
        ensure!(io::regular(&metadata), "资源目录包含链接或特殊文件。");
        if metadata.is_dir() {
            collect(root, &path, files, budget, job)?;
        } else if path == MANIFEST || Category::of(&path).is_some() {
            ensure!(metadata.is_file(), "无效的资源文件类型。");
            // 还未解析语言表时就可能积累大量长路径，先约束目录快照本身占用的内存。
            budget.path_bytes += path.len();
            ensure!(budget.path_bytes <= 32 * 1024 * 1024, "资源路径索引过大。");
            let file = open_local(&child.path())?;
            files.insert(path.into(), physical(&file)?);
        }
    }
    Ok(())
}

fn local(root: &Path, files: &Members, path: &str, limit: u64, job: &Job) -> Result<Vec<u8>> {
    let expected = files.get(path).context("未索引此资源。")?;
    let file = open_local(&game::checked_path(root, path, false)?)?;
    ensure!(physical(&file)? == *expected, "资源文件已在外部修改。");
    let bytes = read_checked(&file, file.metadata()?.len(), limit, job)?;
    ensure!(physical(&file)? == *expected, "资源文件在预览中发生变化。");
    Ok(bytes)
}

enum Identity {
    Zip(Version),
    Folder(DirectoryId, Members),
}

pub(super) struct Pack {
    pub(super) entry: Entry,
    identity: Identity,
}

impl Pack {
    pub(super) fn inspect(
        item: &Instance,
        kind: Kind,
        entry: Entry,
        index: usize,
        builder: &mut Builder,
        budget: &mut Budget,
        job: &Job,
    ) -> Result<Self> {
        ensure!(
            !entry.error && safe_relative(&entry.name) && !entry.name.contains('/'),
            "资源包清单无效。"
        );
        let path = entry.check(item, kind)?;
        let identity = if entry.stamp.folder {
            let (_folder, directory) = identify_directory(&path)?;
            let mut members = Members::new();
            collect(&path, "", &mut members, budget, job)?;
            ensure!(members.contains_key(MANIFEST), "缺少 pack.mcmeta。");
            for name in members.keys() {
                job.check()?;
                let data = if let Some(limit) = payload(name) {
                    let bytes = local(&path, &members, name, limit, job)?;
                    budget.account(bytes.len())?;
                    Some(bytes)
                } else {
                    None
                };
                builder.record(index, name.clone(), data, job)?;
            }
            Identity::Folder(directory, members)
        } else {
            let file = open_local(&path)?;
            let identity = physical(&file)?;
            let mut zip = archive(file)?;
            budget.visit(zip.len())?;
            ensure!(zip.index_for_name(MANIFEST).is_some(), "缺少 pack.mcmeta。");
            // 纹理、模型只检查成员元数据；点击具体冲突时再读取图片或模型正文。
            for position in 0..zip.len() {
                job.check()?;
                let name = zip.name_for_index(position).context("资源包索引缺失。")?;
                if name != MANIFEST && Category::of(name).is_none() {
                    continue;
                }
                ensure!(safe_relative(name), "资源包中存在不安全路径。");
                let name: Arc<str> = name.into();
                let data = if let Some(limit) = payload(&name) {
                    let bytes = member(&mut zip, &name, limit, job)?;
                    budget.account(bytes.len())?;
                    Some(bytes)
                } else {
                    let file = zip.by_index_raw(position)?;
                    ensure!(
                        file.is_file()
                            && !file.encrypted()
                            && !file.is_symlink()
                            && file.name_raw() == name.as_bytes(),
                        "非普通 ZIP 成员。"
                    );
                    None
                };
                builder.record(index, name, data, job)?;
            }
            Identity::Zip(identity)
        };
        let pack = Self { entry, identity };
        pack.check_root(item, kind)?;
        Ok(pack)
    }

    pub(super) fn check_root(&self, item: &Instance, kind: Kind) -> Result<PathBuf> {
        let path = self.entry.check(item, kind)?;
        let same = match &self.identity {
            Identity::Zip(expected) => physical(&open_local(&path)?)? == *expected,
            Identity::Folder(expected, _) => identify_directory(&path)?.1 == *expected,
        };
        ensure!(
            same,
            "{}",
            t(
                "资源包已替换，请刷新。",
                "Pack replaced. Rescan before continuing."
            )
        );
        Ok(path)
    }

    pub(super) fn verify(
        &self,
        item: &Instance,
        kind: Kind,
        budget: &mut Budget,
        job: &Job,
    ) -> Result<()> {
        let path = self.check_root(item, kind)?;
        if let Identity::Folder(_, expected) = &self.identity {
            // 深层修改不一定更新顶层目录时间，发布前后都要比较成员集合与每个物理文件身份。
            let mut current = Members::new();
            collect(&path, "", &mut current, budget, job)?;
            ensure!(
                current == *expected,
                "{}",
                t(
                    "资源包内容已变化，请刷新。",
                    "Pack contents changed. Rescan the packs."
                )
            );
        }
        Ok(())
    }

    fn bytes(
        &self,
        item: &Instance,
        kind: Kind,
        name: &str,
        limit: u64,
        job: &Job,
    ) -> Result<Vec<u8>> {
        let _guard = item.cover_guard()?;
        let root = self.check_root(item, kind)?;
        let data = match &self.identity {
            Identity::Zip(expected) => {
                let file = open_local(&root)?;
                ensure!(physical(&file)? == *expected, "ZIP 已变化。");
                member(&mut archive(file)?, name, limit, job)?
            }
            Identity::Folder(_, members) => local(&root, members, name, limit, job)?,
        };
        self.check_root(item, kind)?;
        Ok(data)
    }

    pub(super) fn sample(
        &self,
        item: &Instance,
        kind: Kind,
        source: &Source,
        category: Category,
        job: &Job,
    ) -> Result<Sample> {
        job.check()?;
        if let Some(phrase) = &source.phrase {
            return Ok(Sample {
                text: phrase.clone(),
                image: None,
            });
        }
        if category == Category::Texture {
            let bytes = self.bytes(item, kind, &source.path, IMAGE_LIMIT, job)?;
            ensure!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "纹理不是 PNG。");
            let image = io::decode_image(&bytes, true)?;
            job.check()?;
            let text = format!("{} × {}", image.width(), image.height());
            let reduced = if image.width().max(image.height()) > 144 {
                image.thumbnail(144, 144)
            } else {
                image
            };
            let dims = [reduced.width() as usize, reduced.height() as usize];
            let image =
                egui::ColorImage::from_rgba_unmultiplied(dims, reduced.into_rgba8().as_raw());
            return Ok(Sample {
                text,
                image: Some(image),
            });
        }
        let bytes = self.bytes(item, kind, &source.path, META_LIMIT, job)?;
        let model: serde_json::Value = serde_json::from_slice(&bytes)?;
        ensure!(model.is_object(), "模型不是有效对象。");
        // 仅展示包内原始父模型和贴图引用，不解析为本地路径或向网络发请求。
        let mut lines = Vec::new();
        if let Some(parent) = model["parent"].as_str() {
            lines.push(format!(
                "{}: {}",
                t("父模型", "Parent"),
                preview_text(parent)
            ));
        }
        if let Some(parts) = model["elements"].as_array() {
            lines.push(format!("{}: {}", t("元素", "Elements"), parts.len()));
        }
        if let Some(textures) = model["textures"].as_object() {
            for (key, value) in textures.iter().take(4) {
                if let Some(name) = value.as_str() {
                    lines.push(format!("{}: {}", preview_text(key), preview_text(name)));
                }
            }
        }
        if lines.is_empty() {
            lines.push(preview_text(&model.to_string()));
        }
        Ok(Sample {
            text: lines.join("\n"),
            image: None,
        })
    }
}

pub(super) struct Sample {
    pub(super) text: String,
    pub(super) image: Option<egui::ColorImage>,
}
