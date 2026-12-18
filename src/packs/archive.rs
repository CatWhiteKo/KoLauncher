//! 单卷 ZIP / ZIP64 读取与覆盖层规划。
//!
//! 压缩文件不直接调用“解压到目录”。先审核中央目录和本地头，再在独占的
//! 暂存实例中展开获准的内容。原始名称、大小、权限和输出路径分别检查。

use super::files::{self, MAX_FILE, MIB};
use crate::{
    job::{FileAction, Job},
    mmc::Digest,
};
use anyhow::{Context, Result, bail, ensure};
use flate2::{Decompress, FlushDecompress, Status};
use std::{
    collections::{HashMap, HashSet},
    fs::{File, Metadata},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};
use tempfile::NamedTempFile;
use walkdir::WalkDir;

// 导出也沿用导入器的限额，避免创建连本机都无法再次打开的整合包。
pub(super) const MAX_ENTRIES: usize = 50_000;
pub(super) const MAX_INDEX: u64 = 32 * MIB;
pub(super) const MAX_EXPANDED: u64 = 4096 * MIB;
pub(super) const MAX_MEMBER: u64 = 512 * MIB;
const MAX_RATIO: u64 = 512;

struct Entry {
    path: String,
    directory: bool,
    flags: u16,
    method: u16,
    checksum: u32,
    packed: u64,
    size: u64,
    offset: u64,
    name_length: u16,
}

pub(super) struct Archive {
    file: File,
    initial: Metadata,
    entries: Vec<Entry>,
    pub(super) hash: String,
    pub(super) size: u64,
}

/// 键使用统一的跨平台大小写和组合字符形式，但只有拼写与类型完全一致时才可分层覆盖。
struct Node {
    path: String,
    directory: bool,
    existed: bool,
    winner: Option<(usize, usize)>,
}

#[derive(Default)]
pub(super) struct Paths {
    names: HashMap<String, Node>,
}

impl Paths {
    pub(super) fn add(
        &mut self,
        path: &str,
        directory: bool,
        layer: usize,
        source: usize,
    ) -> Result<()> {
        // 隐式父目录也要登记。即使 ZIP 中没有明确目录项，也能排除 Mods/a 和 mods/b 的别名。
        for end in path
            .match_indices('/')
            .map(|(i, _)| i)
            .chain(std::iter::once(path.len()))
        {
            let leaf = end == path.len();
            let name = &path[..end];
            let folder = !leaf || directory;
            let entry = self.names.entry(files::key(name)).or_insert_with(|| Node {
                path: name.to_owned(),
                directory: folder,
                existed: layer == 0,
                winner: None,
            });
            ensure!(
                entry.path == name && entry.directory == folder,
                "整合包存在路径别名或文件与目录同名。"
            );
            if leaf {
                ensure!(
                    entry.winner.is_none_or(|(current, _)| current != layer),
                    "整合包包含重复路径。"
                );
                if entry.winner.is_none_or(|(current, _)| current < layer) {
                    entry.winner = Some((layer, source));
                }
            }
            ensure!(
                self.names.len() <= 2 * MAX_ENTRIES,
                "整合包包含过多隐式目录。"
            );
        }
        Ok(())
    }

    fn inventory(&mut self, game: &Path, job: &Job) -> Result<()> {
        // 只对本轮尚未发布的实例生成快照。已有实例或系统默认游戏目录不作为展开目标。
        let base = game.parent().context("游戏目录缺少暂存实例。")?;
        ensure!(
            game.is_absolute()
                && game.file_name().is_some_and(|name| name == ".minecraft")
                && !base.join("instance.cfg").try_exists()?
                && !base.join("mmc-pack.json").try_exists()?,
            "整合包只能写入本次新建的暂存实例。"
        );
        for directory in game.ancestors() {
            files::check_dir(directory)?;
        }
        for item in WalkDir::new(game)
            .min_depth(1)
            .max_depth(49)
            .follow_links(false)
        {
            job.check()?;
            let item = item.context("无法读取整合包暂存目录。")?;
            let path = item.path();
            let relative = path
                .strip_prefix(game)?
                .to_str()
                .context("暂存文件名无法解码。")?;
            #[cfg(windows)]
            let relative = &relative.replace('\\', "/");
            let dir = item.file_type().is_dir();
            ensure!(
                files::game_path(relative) && files::exists(path, dir)?,
                "暂存区包含非法路径、链接或其他特殊文件。"
            );
            if !dir {
                // 对可能被覆盖的文件额外检查句柄，禁止写入硬链接或重解析点。
                files::open(path)?;
            }
            self.add(relative, dir, 0, 0)?;
        }
        Ok(())
    }
}

// 下面的固定长度读取仅使用已经过边界检查的字段。ZIP 数值为小端，不能假设结构体对齐。
fn short(bytes: &[u8], index: usize) -> u16 {
    u16::from_le_bytes([bytes[index], bytes[index + 1]])
}

fn number(bytes: &[u8], index: usize) -> u64 {
    u32::from_le_bytes(
        bytes[index..index + 4]
            .try_into()
            .expect("ZIP 固定字段为四字节"),
    ) as u64
}

fn wide(bytes: &[u8], index: usize) -> Result<u64> {
    let field = bytes
        .get(index..index + 8)
        .context("ZIP64 扩展字段不完整。")?;
    let value = u64::from_le_bytes(field.try_into()?);
    // 先限制宽字段范围，再进行长度与偏移相加，避免溢出或按不可信长度分配内存。
    ensure!(value <= MAX_FILE, "ZIP64 字段超过整合包允许的范围。");
    Ok(value)
}

fn read_at(input: &mut File, position: u64, length: usize) -> Result<Vec<u8>> {
    input.seek(SeekFrom::Start(position))?;
    let mut bytes = vec![0u8; length];
    input
        .read_exact(&mut bytes)
        .context("整合包 ZIP 数据不完整。")?;
    Ok(bytes)
}

/// 需要 ZIP64 字段时，同时校验定位器、单卷结束记录以及常规结束记录中没有使用占位符的值。
fn zip64(input: &mut File, end: u64, fields: &mut [u64; 3]) -> Result<u64> {
    ensure!(end >= 76, "ZIP64 结束记录不完整。");
    let locator = read_at(input, end - 20, 20)?;
    ensure!(
        number(&locator, 0) == 0x07064b50 && number(&locator, 4) == 0 && number(&locator, 16) == 1,
        "无法读取单卷 ZIP64 定位器。"
    );
    let offset = wide(&locator, 8)?;
    ensure!(offset <= end - 76, "ZIP64 目录定位器越界。");
    let record = read_at(input, offset, 56)?;
    ensure!(
        number(&record, 0) == 0x06064b50
            && wide(&record, 4)? == end - 20 - offset - 12
            && number(&record, 16) == 0
            && number(&record, 20) == 0
            && wide(&record, 24)? == wide(&record, 32)?,
        "ZIP64 结束记录无效或包含多个分卷。"
    );
    for (position, field) in fields.iter_mut().enumerate() {
        let extended = wide(&record, 32 + 8 * position)?;
        let marker = if position == 0 { 0xffff } else { 0xffff_ffff };
        ensure!(
            *field == marker || *field == extended,
            "ZIP64 索引与常规索引不一致。"
        );
        *field = extended;
    }
    Ok(offset)
}

pub(super) fn directory(input: &mut File, length: u64) -> Result<(u64, usize, Vec<u8>)> {
    ensure!(
        (22..=MAX_FILE).contains(&length),
        "ZIP 不完整或超过 2 GiB。"
    );
    let tail_size = length.min(65535 + 22);
    let tail = read_at(input, length - tail_size, tail_size as usize)?;
    // 搜索末尾的完整结束记录；注释中的伪签名不能代替真的 ZIP 结束记录。
    let pos = (0..=tail.len() - 22)
        .rev()
        .find(|&i| {
            number(&tail, i) == 0x06054b50 && short(&tail, i + 20) as usize == tail.len() - i - 22
        })
        .context("找不到 ZIP 中央目录。")?;
    let footer = &tail[pos..];
    ensure!(
        number(footer, 4) == 0 && short(footer, 8) == short(footer, 10),
        "仅支持单卷整合包。"
    );
    let mut fields = [
        u64::from(short(footer, 10)),
        number(footer, 12),
        number(footer, 16),
    ];
    let mut end = length - tail_size + pos as u64;
    if fields[1] + fields[2] != end {
        end = zip64(input, end, &mut fields)?;
    }
    let [count, bytes, start] = fields;
    ensure!(
        count <= MAX_ENTRIES as u64
            && (count != 0 || start == 0)
            && bytes <= MAX_INDEX
            && start + bytes == end,
        "整合包中央目录越界或超过读取限额。"
    );
    Ok((
        start,
        count as usize,
        read_at(input, start, bytes as usize)?,
    ))
}

fn extended_entry(mut extra: &[u8], fields: &mut [u64; 3]) -> Result<()> {
    // 扩展中仅存储常规字段使用了占位符的值，不假定长度和偏移总是同时扩展。
    while extra.len() >= 4 {
        let tag = short(extra, 0);
        let size = short(extra, 2) as usize;
        let bytes = extra.get(4..4 + size).context("ZIP 扩展字段越界。")?;
        if tag == 1 {
            let mut pos = 0;
            for field in fields {
                if *field == 0xffff_ffff {
                    *field = wide(bytes, pos)?;
                    pos += 8;
                }
            }
            return Ok(());
        }
        extra = &extra[4 + size..];
    }
    bail!("整合包缺少 ZIP64 条目扩展。")
}

fn ratio_ok(size: u64, packed: u64) -> bool {
    size <= 16 * MIB || size <= packed * MAX_RATIO
}

/// 流式 ZIP 可在写入本地头后才得知 CRC 和长度，由压缩数据之后的描述符提供。
/// 描述符可省略签名，ZIP64 则使用八字节长度。四种形式都须与中央目录完全一致。
fn verify_descriptor(input: &mut File, entry: &Entry, end: u64, next: u64) -> Result<()> {
    ensure!(
        end <= next && next - end >= 12,
        "ZIP 条目缺少完整的数据描述符。"
    );
    let bytes = read_at(input, end, (next - end).min(24) as usize)?;
    // 内容 CRC 本身也可能恰好等于签名，带签名形式不符时仍须核对无签名形式。
    for offset in [4usize, 0] {
        if (offset == 4 && number(&bytes, 0) != 0x08074b50)
            || bytes.len() < offset + 12
            || number(&bytes, offset) != u64::from(entry.checksum)
        {
            continue;
        }
        let fields = &bytes[offset + 4..];
        if (number(fields, 0) == entry.packed && number(fields, 4) == entry.size)
            || (fields.len() >= 16
                && wide(fields, 0).is_ok_and(|n| n == entry.packed)
                && wide(fields, 8).is_ok_and(|n| n == entry.size))
        {
            return Ok(());
        }
    }
    bail!("ZIP 数据描述符与中央目录不符。")
}

/// 用同一读取器复查即将发布的 ZIP 结构，包含文件头、档案大小和压缩比上限。
pub(super) fn verify_export(file: &mut File, job: &Job) -> Result<()> {
    let size = file.metadata()?.len();
    index(file, size, job)?;
    Ok(())
}

fn index(input: &mut File, length: u64, job: &Job) -> Result<Vec<Entry>> {
    let (start, count, bytes) = directory(input, length)?;
    let mut entries = Vec::with_capacity(count);
    let mut names = Paths::default();
    let (mut position, mut expanded, mut compressed) = (0, 0, 0);
    for i in 0..count {
        job.check()?;
        let header = bytes
            .get(position..position + 46)
            .context("ZIP 文件头被截断。")?;
        ensure!(
            number(header, 0) == 0x02014b50 && short(header, 34) == 0,
            "整合包目录格式错误。"
        );
        let name_length = short(header, 28);
        let name_start = position + 46;
        let extra_start = name_start + usize::from(name_length);
        let comment_start = extra_start + usize::from(short(header, 30));
        position = comment_start + usize::from(short(header, 32));
        ensure!(position <= bytes.len(), "ZIP 条目名称或扩展越界。");
        let raw = std::str::from_utf8(&bytes[name_start..extra_start])
            .context("整合包路径不是 UTF-8。")?;
        let flags = short(header, 8);
        let method = short(header, 10);
        let attributes = number(header, 38);
        let kind = (attributes >> 16) & 0o170000;
        let directory = raw.ends_with('/') || kind == 0o040000 || attributes & 0x10 != 0;
        // 拒绝加密条目、特殊设备、链接、重解析点、卷标。只接受普通存储或 DEFLATE。
        ensure!(
            flags & 0x2041 == 0
                && attributes & 0x448 == 0
                && matches!(kind, 0 | 0o040000 | 0o100000)
                && !(directory && kind == 0o100000)
                && matches!(method, 0 | 8),
            "整合包包含加密文件、链接、设备或不支持的压缩方式。"
        );
        let path = raw.strip_suffix('/').unwrap_or(raw);
        ensure!(files::relative(path), "整合包存在非法相对路径。");
        names.add(path, directory, 0, i)?;
        let mut fields = [number(header, 24), number(header, 20), number(header, 42)];
        if fields.contains(&0xffff_ffff) {
            extended_entry(&bytes[extra_start..comment_start], &mut fields)?;
        }
        let [size, packed, offset] = fields;
        expanded += size;
        compressed += packed;
        ensure!(
            (!directory || size == 0)
                && size <= MAX_MEMBER
                && expanded <= MAX_EXPANDED
                && (size == 0 || packed != 0)
                && (method != 0 || packed == size)
                && ratio_ok(size, packed),
            "整合包解压后超过 4 GiB、单文件超过 512 MiB 或压缩比过高。"
        );
        entries.push(Entry {
            path: path.to_owned(),
            directory,
            flags,
            method,
            checksum: number(header, 16) as u32,
            packed,
            size,
            offset,
            name_length,
        });
    }
    ensure!(
        position == bytes.len() && ratio_ok(expanded, compressed),
        "整合包索引长度或总压缩比无效。"
    );
    // 中央目录排列不代表物理顺序。按原始头偏移排序，检查每个压缩区间互不重叠并复核原始名称。
    entries.sort_unstable_by_key(|entry| entry.offset);
    for i in 0..entries.len() {
        job.check()?;
        // 每项以紧邻的下一个本地头为读取上限，最后一项则止于中央目录。
        let next = entries.get(i + 1).map_or(start, |entry| entry.offset);
        let entry = &mut entries[i];
        ensure!(
            next <= start && entry.offset + 30 <= next,
            "整合包文件偏移越界或重叠。"
        );
        let local = read_at(input, entry.offset, 30)?;
        ensure!(
            number(&local, 0) == 0x04034b50
                && short(&local, 6) == entry.flags
                && short(&local, 8) == entry.method
                && short(&local, 26) == entry.name_length,
            "整合包本地文件头与中央目录不符。"
        );
        let name_start = entry.offset + 30;
        let extra_start = name_start + u64::from(entry.name_length);
        let extra_length = short(&local, 28);
        entry.offset = extra_start + u64::from(extra_length);
        let end = entry.offset + entry.packed;
        ensure!(end <= next, "ZIP 条目与下一文件或中央目录重叠。");
        let raw = read_at(input, name_start, entry.name_length as usize)?;
        let expected = entry.path.as_bytes();
        ensure!(
            raw == expected || (entry.directory && raw.strip_suffix(b"/") == Some(expected)),
            "整合包本地文件名与索引不符。"
        );
        // 不能只采用中央目录的声明。普通头须带准确值，流式写入时仅允许以零占位。
        let descriptor = entry.flags & 8 != 0;
        let mut lengths = [number(&local, 22), number(&local, 18), 0];
        if lengths.contains(&0xffff_ffff) {
            let extra = read_at(input, extra_start, usize::from(extra_length))?;
            extended_entry(&extra, &mut lengths)?;
        }
        let agrees = |local, expected| local == expected || (descriptor && local == 0);
        ensure!(
            agrees(number(&local, 14), u64::from(entry.checksum))
                && agrees(lengths[0], entry.size)
                && agrees(lengths[1], entry.packed),
            "ZIP 本地文件头与中央目录的 CRC 或长度不符。"
        );
        if descriptor {
            verify_descriptor(input, entry, end, next)?;
        }
    }
    Ok(entries)
}

impl Entry {
    fn inflate(
        &self,
        mut input: impl Read,
        job: &Job,
        mut consume: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        // Read 接口遇到源 EOF 时可能只返回零字节，无法区分真实结束与缺少末尾 DEFLATE 块。
        // 显式检查 StreamEnd，并在每一块输出之前限制总量，防止截断内容被当作成功解压。
        let mut decoder = Decompress::new(false);
        let mut compressed = vec![0; files::BLOCK];
        let mut expanded = vec![0; files::BLOCK];
        let (mut position, mut count) = (0, 0);
        loop {
            job.check()?;
            if position == count {
                count = input.read(&mut compressed)?;
                position = 0;
            }
            let remaining = &compressed[position..count];
            let flush = if remaining.is_empty() {
                FlushDecompress::Finish
            } else {
                FlushDecompress::None
            };
            let (before_in, before_out) = (decoder.total_in(), decoder.total_out());
            let status = decoder
                .decompress(remaining, &mut expanded, flush)
                .context("ZIP 压缩数据损坏。")?;
            let used = (decoder.total_in() - before_in) as usize;
            let produced = (decoder.total_out() - before_out) as usize;
            ensure!(
                decoder.total_out() <= self.size,
                "ZIP 解压结果超过声明大小。"
            );
            if produced > 0 {
                consume(&expanded[..produced])?;
            }
            if status == Status::StreamEnd {
                ensure!(
                    decoder.total_in() == self.packed && decoder.total_out() == self.size,
                    "ZIP 压缩数据长度与清单不符。"
                );
                return Ok(());
            }
            ensure!(used != 0 || produced != 0, "ZIP 压缩数据被截断。");
            position += used;
        }
    }

    fn copy(&self, input: &mut File, output: &mut impl Write, job: &Job) -> Result<()> {
        input.seek(SeekFrom::Start(self.offset))?;
        // 仅向解压器提供本条目的压缩区间。数据描述符和相邻条目不能被当作当前文件读入。
        let mut data = input.take(self.packed);
        let mut checksum = crc32fast::Hasher::new();
        let mut consume = |block: &[u8]| -> Result<()> {
            checksum.update(block);
            output.write_all(block)?;
            Ok(())
        };
        if self.method == 8 {
            self.inflate(data, job, &mut consume)?;
        } else {
            files::stream(&mut data, self.size, job, &mut consume)?;
        }
        ensure!(
            checksum.finalize() == self.checksum,
            "整合包条目 CRC 校验失败。"
        );
        Ok(())
    }
}

impl Archive {
    fn unchanged(&self) -> Result<()> {
        // Windows 打开句柄时已经禁止并行写入；Unix 也核对更改时间，避免校验后原地修改归档。
        let current = self.file.metadata()?;
        ensure!(
            current.len() == self.initial.len()
                && current.modified()? == self.initial.modified()?,
            "整合包读取过程中内容已改变，请重新选择。"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                current.ctime() == self.initial.ctime()
                    && current.ctime_nsec() == self.initial.ctime_nsec()
                    && current.nlink() == 1,
                "整合包读取过程中被修改或替换。"
            );
        }
        Ok(())
    }

    pub(super) fn open(path: &Path, expected: Option<(&str, u64)>, job: &Job) -> Result<Self> {
        let mut file = files::open(path)?;
        let initial = file.metadata()?;
        let size = initial.len();
        ensure!(
            (22..=MAX_FILE).contains(&size),
            "请选择不超过 2 GiB 的完整 ZIP。"
        );
        let bits = if let Some((hash, length)) = expected {
            ensure!(length == size, "整合包大小已改变，请重新选择。");
            files::bits(hash)?
        } else {
            // 本地导入没有平台提供的摘要，使用 SHA-256 将本次预览与后续安装绑定。
            256
        };
        let mut digest = Digest::new(bits)?;
        files::stream(&mut file, size, job, |bytes| {
            digest.update(bytes);
            Ok(())
        })?;
        let hash = digest.finish();
        ensure!(
            expected.is_none_or(|(value, _)| value == hash),
            "整合包在预览后已改变，请重新选择。"
        );
        let entries = index(&mut file, size, job)?;
        let archive = Self {
            file,
            initial,
            entries,
            hash,
            size,
        };
        archive.unchanged()?;
        Ok(archive)
    }

    /// 只公开已通过 ZIP 校验的相对路径及文件类型。MMC 导入用它定位唯一的实例根目录。
    pub(super) fn paths(&self) -> impl Iterator<Item = (&str, bool)> {
        self.entries
            .iter()
            .map(|entry| (entry.path.as_str(), entry.directory))
    }

    /// 资源类只需确认根目录中存在真实的纹理或着色器文件，跳过目录项与空文件。
    pub(super) fn contains_file(&self, matches: impl Fn(&str) -> bool) -> bool {
        self.entries
            .iter()
            .any(|entry| !entry.directory && entry.size > 0 && matches(&entry.path))
    }

    pub(super) fn member(&mut self, name: &str, limit: u64, job: &Job) -> Result<Vec<u8>> {
        // 必须是完整的精确相对路径。不能按后缀、折叠键或首个相似文件猜测清单。
        let entry = self
            .entries
            .iter()
            .find(|entry| !entry.directory && entry.path == name)
            .with_context(|| format!("整合包根目录缺少 {name}。"))?;
        ensure!(
            entry.size > 0 && entry.size <= limit,
            "整合包清单为空或过大。"
        );
        let mut data = Vec::with_capacity(entry.size as usize);
        entry.copy(&mut self.file, &mut data, job)?;
        self.unchanged()?;
        Ok(data)
    }

    fn layers(&self, prefixes: &[String], paths: &mut Paths, job: &Job) -> Result<()> {
        let mut names = HashSet::new();
        for (layer, prefix) in prefixes.iter().enumerate() {
            let folded = files::key(prefix);
            ensure!(
                (prefix.is_empty() || files::relative(prefix)) && names.insert(folded.clone()),
                "整合包覆盖目录格式无效或重复。"
            );
            for (i, entry) in self.entries.iter().enumerate() {
                job.check()?;
                // 仅匹配完整目录段。前缀本身不得被普通文件占用，也不允许大小写别名。
                let relative = if prefix.is_empty() {
                    entry.path.as_str()
                } else {
                    let depth = prefix.matches('/').count();
                    let end = entry
                        .path
                        .match_indices('/')
                        .nth(depth)
                        .map_or(entry.path.len(), |(at, _)| at);
                    let candidate = &entry.path[..end];
                    if files::key(candidate) != folded {
                        continue;
                    }
                    ensure!(candidate == prefix, "整合包覆盖目录存在别名。");
                    if end == entry.path.len() {
                        ensure!(entry.directory, "整合包覆盖目录被普通文件占用。");
                        continue;
                    }
                    &entry.path[end + 1..]
                };
                ensure!(
                    files::game_path(relative),
                    "整合包不能写入启动器配置、账号或运行时目录。"
                );
                paths.add(relative, entry.directory, layer + 1, i)?;
            }
        }
        Ok(())
    }

    pub(super) fn audit(&self, prefixes: &[String], job: &Job) -> Result<()> {
        self.layers(prefixes, &mut Paths::default(), job)
    }

    pub(super) fn extract(&mut self, prefixes: &[String], game: &Path, job: &Job) -> Result<()> {
        let mut paths = Paths::default();
        paths.inventory(game, job)?;
        self.layers(prefixes, &mut paths, job)?;
        let mut dirs = Vec::new();
        let mut targets = Vec::new();
        let mut total = 0;
        // 覆盖优先级由 prefixes 定义，与 ZIP 存储顺序无关。写入前一次性校验最终大小。
        for node in paths.names.into_values() {
            if node.directory {
                if !node.existed {
                    dirs.push(node.path);
                }
            } else if let Some((layer, index)) = node.winner
                && layer > 0
            {
                total += self.entries[index].size;
                ensure!(total <= MAX_EXPANDED, "整合包实际写入量超过 4 GiB。");
                targets.push((index, node.path, node.existed));
            }
        }
        // 仅计算最终胜出的文件，忽略不会解压的条目。
        crate::io::space::require(game, total)?;
        dirs.sort_unstable();
        for path in dirs {
            job.check()?;
            let dir = files::target(game, &path, false)?;
            std::fs::create_dir(&dir).context("无法独占创建整合包目录。")?;
            files::check_dir(&dir)?;
        }
        targets.sort_unstable_by_key(|(index, _, _)| *index);
        // 只统计最终生效的文件，目录、被上层覆盖的条目和已有的无关文件都不占进度。
        let count = targets.len();
        if count > 0 {
            job.progress("解压整合包文件", 0, count);
        }
        for (done, (index, path, replace)) in targets.into_iter().enumerate() {
            job.check()?;
            let dest = files::target(game, &path, false)?;
            ensure!(
                files::exists(&dest, false)? == replace,
                "整合包目标文件发生变化。"
            );
            let mut temp = NamedTempFile::new_in(dest.parent().context("暂存目录无效。")?)?;
            // 展示安装后的相对路径。条目通过 CRC 校验并写入暂存实例后才计为完成。
            let entry = &self.entries[index];
            let activity = job.track_file(&path, entry.size, FileAction::Extract);
            entry.copy(&mut self.file, &mut temp, job)?;
            files::publish(temp, &dest, replace, job)?;
            activity.finish();
            job.progress("解压整合包文件", done + 1, count);
        }
        self.unchanged()
    }
}
