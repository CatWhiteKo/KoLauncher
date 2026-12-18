//! 将已通过官方 SHA-256 的 JRE 解到本轮私有空目录。路径、总量、校验和与文件类型仍逐项检查。
//! tar 中常见的授权文本软链接只在内存中解析，最后复制已核验的普通文件，不在磁盘上建立链接。

use super::runtime::{self, JAVA};
use crate::job::Job;
use anyhow::{Context, Result, bail, ensure};
use flate2::bufread::MultiGzDecoder;
use regex::Regex;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::LazyLock,
};
use unicode_normalization::UnicodeNormalization;

const MIB: u64 = 1024 * 1024;
const MAX_FILE: u64 = 512 * MIB;
const MAX_EXPANDED: u64 = 1024 * MIB;
const MAX_ENTRIES: usize = 20_000;
const MAX_LINKS: usize = 32;

/// 路径按包内原始斜杠拆分，不把盘符、反斜杠或设备名交给文件系统自行解释。
fn checked_path(name: &str, relative_to: Option<&str>) -> Result<String> {
    static DEVICE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\A(?:con|prn|aux|nul|conin\$|conout\$|(?:com|lpt)[0-9¹²³]) *(?:\.|\z)")
            .expect("固定设备名正则")
    });
    ensure!(
        !name.is_empty()
            && name.encode_utf16().count() <= 1024
            && name.matches('/').count() < 48
            && !name.contains(['<', '>', ':', '"', '\\', '|', '?', '*', '\u{fffd}'])
            && !name.contains(char::is_control),
        "Java 压缩包包含无效路径。"
    );
    let mut parts = Vec::new();
    if let Some(source) = relative_to {
        // 软链接从所在目录解析，硬链接及普通文件一律从包根开始。
        parts.extend(source.split('/'));
        parts.pop();
    }
    for part in name.split('/') {
        if relative_to.is_some() {
            match part {
                "." => continue,
                ".." => {
                    ensure!(parts.pop().is_some(), "Java 压缩包链接越过包根。");
                    continue;
                }
                _ => {}
            }
        }
        ensure!(
            !part.is_empty()
                && part.encode_utf16().count() <= 255
                && !part.ends_with(['.', ' '])
                && !DEVICE.is_match(part),
            "Java 压缩包包含设备路径或不合法的文件名。"
        );
        parts.push(part);
    }
    ensure!(!parts.is_empty(), "Java 压缩包中的链接缺少目标文件。");
    Ok(parts.join("/"))
}

/// 归档路径检查在写入前完成。只测试内存中的路径运算，不创建临时目录或下载 Java。
#[cfg(test)]
#[test]
fn java_archive_paths_stay_in_the_package() -> Result<()> {
    // 许可文件可以通过相对链接引用归档内已有文件，但解析后绝不能离开包根。
    let source = Some("jre/legal/java.base/LICENSE");
    assert_eq!(
        checked_path("../common/LICENSE", source)?,
        "jre/legal/common/LICENSE"
    );
    assert!(checked_path("../../../../outside", source).is_err());
    for invalid in [
        "../bin/java",
        "C:/bin/java",
        "bin/aux.txt",
        r"bin\java.exe",
        "/etc/java",
    ] {
        assert!(checked_path(invalid, None).is_err());
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Entry {
    size: u64,
    #[cfg(unix)]
    executable: bool,
}

impl Entry {
    fn new(size: u64, _mode: u32) -> Self {
        Self {
            size,
            #[cfg(unix)]
            executable: _mode & 0o111 != 0,
        }
    }
}

struct Extractor<'a> {
    root: &'a Path,
    job: &'a Job,
    names: HashSet<String>,
    directories: HashMap<String, bool>,
    files: HashMap<String, Entry>,
    links: HashMap<String, String>,
    expanded: u64,
    buffer: Vec<u8>,
}

impl Extractor<'_> {
    /// 累计隐式目录，防止深路径绕过条目上限。先写子项、后写目录本身时，可补登记目录一次。
    fn prepare(&mut self, raw: &str, directory: bool) -> Result<String> {
        let name = if directory {
            raw.strip_suffix('/').unwrap_or(raw)
        } else {
            raw
        };
        let path = checked_path(name, None)?;
        let mut prefix = String::new();
        for part in path.split('/') {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            let last = prefix.len() == path.len();
            let target = self.root.join(&prefix);
            if let Some(explicit) = self.directories.get_mut(&prefix) {
                if last {
                    ensure!(directory && !*explicit, "Java 文件与目录冲突或重复。");
                    *explicit = true;
                }
            } else {
                let key: String = prefix.nfc().flat_map(char::to_lowercase).collect();
                ensure!(
                    self.names.len() < MAX_ENTRIES && self.names.insert(key),
                    "Java 条目重名或超过数量上限。"
                );
                if last && !directory {
                    break;
                }
                let builder = fs::DirBuilder::new();
                #[cfg(unix)]
                let builder = {
                    use std::os::unix::fs::DirBuilderExt;
                    let mut builder = builder;
                    builder.mode(0o700);
                    builder
                };
                builder.create(&target).context("无法创建 Java 子目录。")?;
                self.directories.insert(prefix.clone(), last);
            }
            ensure!(runtime::plain_dir(&target), "Java 解压位置已被替换。");
        }
        Ok(path)
    }

    /// 普通条目和链接副本走同一限额与落盘路径。即便读满声明大小，也继续读到 EOF 以触发 ZIP 校验。
    fn write_file(&mut self, path: String, item: Entry, mut input: impl Read) -> Result<()> {
        ensure!(item.size <= MAX_FILE, "Java 单个文件超过 512 MiB。");
        ensure!(
            item.size <= MAX_EXPANDED - self.expanded,
            "Java 解压总量超过 1 GiB。"
        );
        // 流式解压 tar 时下一项长度尚不可知，每个普通文件写入前按声明长度检查。
        crate::io::space::require(self.root, item.size)?;
        self.expanded += item.size;
        let destination = self.root.join(&path);
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = options.open(&destination).context("无法新建 Java 文件。")?;
        let mut remaining = item.size;
        loop {
            self.job.check()?;
            let n = input
                .read(&mut self.buffer)
                .context("Java 压缩包文件校验失败。")?;
            if n == 0 {
                break;
            }
            ensure!((n as u64) <= remaining, "Java 文件超过声明大小。");
            output
                .write_all(&self.buffer[..n])
                .context("写入 Java 文件失败，请检查磁盘空间。")?;
            remaining -= n as u64;
        }
        ensure!(remaining == 0, "Java 文件内容不完整。");
        output.flush()?;
        #[cfg(unix)]
        if item.executable {
            use std::os::unix::fs::PermissionsExt;
            // 只恢复所有者的执行权限，忽略归档中可能存在的特权模式及其他用户权限。
            output.set_permissions(fs::Permissions::from_mode(0o700))?;
        }
        self.files.insert(path, item);
        Ok(())
    }

    fn extract_zip(&mut self, mut file: File) -> Result<()> {
        // ZipArchive 的目录以文件名为键。先取得原始条目数，避免同名文件在构造索引时被静默合并。
        let count = zip_count(&mut file)?;
        file.rewind()?;
        let mut zip = zip::ZipArchive::new(file).context("无法读取 Java ZIP 目录。")?;
        ensure!(zip.len() == count, "Java ZIP 含重名文件或目录计数错误。");
        for index in 0..count {
            self.job.check()?;
            let mut item = zip.by_index(index)?;
            let directory = item.is_dir();
            let mode = item.unix_mode().unwrap_or(0);
            let kind = mode & 0o170000;
            // 不解包 ZIP 的链接、设备、加密条目或带数据的目录。
            ensure!(
                !item.encrypted()
                    && !item.is_symlink()
                    && (!directory || item.size() == 0)
                    && (kind == 0 || kind == if directory { 0o040000 } else { 0o100000 }),
                "Java ZIP 包含不支持的文件类型。"
            );
            let raw = std::str::from_utf8(item.name_raw()).context("Java ZIP 文件名编码无效。")?;
            let path = self.prepare(raw, directory)?;
            if !directory {
                let info = Entry::new(item.size(), mode);
                self.write_file(path, info, &mut item)?;
            }
        }
        Ok(())
    }

    fn extract_tar(&mut self, file: File) -> Result<()> {
        // tar 头部与对齐字节也限制解压量，防止大量前导元数据绕过实际文件大小上限。
        // 连续 gzip 成员共享一个总量上限。读到最后一个成员，防止首段之后的额外内容绕过结尾检查。
        let decoder = MultiGzDecoder::new(BufReader::new(file)).take(MAX_EXPANDED + 64 * MIB);
        let mut archive = tar::Archive::new(decoder);
        for (index, entry) in archive.entries()?.enumerate() {
            self.job.check()?;
            ensure!(index < MAX_ENTRIES, "Java 压缩包条目过多。");
            let mut item = entry?;
            let kind = item.header().entry_type();
            let size = item.size();
            ensure!(
                kind.is_file()
                    || (size == 0 && (kind.is_dir() || kind.is_symlink() || kind.is_hard_link())),
                "Java tar 包包含特殊文件或非空链接。"
            );
            let path = self.prepare(std::str::from_utf8(&item.path_bytes())?, kind.is_dir())?;
            if kind.is_dir() {
                continue;
            }
            if kind.is_symlink() || kind.is_hard_link() {
                let name = item.link_name_bytes().context("Java 链接缺少目标。")?;
                let relative = kind.is_symlink().then_some(path.as_str());
                let target = checked_path(std::str::from_utf8(&name)?, relative)?;
                self.links.insert(path, target);
            } else {
                let info = Entry::new(size, item.header().mode()?);
                self.write_file(path, info, &mut item)?;
            }
        }
        // tar 读取到终止块时 gzip 可能尚未校验尾部。读到真正的 EOF，拒绝尾随非填充内容。
        let mut stream = archive.into_inner();
        loop {
            self.job.check()?;
            let n = stream.read(&mut self.buffer)?;
            if n == 0 {
                break;
            }
            ensure!(
                self.buffer[..n].iter().all(|b| *b == 0),
                "Java tar 归档末尾存在额外内容。"
            );
        }
        ensure!(stream.limit() != 0, "Java 解压内容超过大小上限。");
        Ok(())
    }

    fn finish(mut self) -> Result<PathBuf> {
        // 前向引用在所有普通文件写入后统一处理；不让已复制的链接改变其他链的深度判断。
        let links = std::mem::take(&mut self.links);
        for name in links.keys() {
            self.job.check()?;
            let mut target = name;
            for _ in 0..MAX_LINKS {
                let Some(next) = links.get(target) else { break };
                target = next;
            }
            ensure!(
                !links.contains_key(target),
                "Java 压缩包包含循环或过长的链接。"
            );
            let item = *self
                .files
                .get(target)
                .context("Java 链接未指向包内普通文件。")?;
            let original = runtime::open_plain(&self.root.join(target))?;
            self.write_file(name.clone(), item, original)?;
        }
        // 只识别本轮成功写入的文件对。不递归猜测入口；macOS 的 Contents/Home 布局自然包含在匹配中。
        let mut home = None;
        for name in self.files.keys() {
            self.job.check()?;
            let Some(prefix) = name.strip_suffix("release") else {
                continue;
            };
            if (!prefix.is_empty() && !prefix.ends_with('/'))
                || !self.files.contains_key(&format!("{prefix}bin/{JAVA}"))
            {
                continue;
            }
            ensure!(home.is_none(), "压缩包内含多个 Java 安装目录。");
            // 去掉包内结尾的斜杠，再用原生分隔符组装绝对路径，供 Windows 原子移动目录。
            let mut directory = self.root.to_path_buf();
            directory.extend(prefix.split('/').filter(|part| !part.is_empty()));
            home = Some(directory);
        }
        home.context("未找到完整的 Java 安装目录。")
    }
}

/// 受大小、条目数限制的 Windows JRE 包须为单卷常规 ZIP。只接受与实际尾部和目录范围一致的记录。
fn zip_count(file: &mut File) -> Result<usize> {
    let size = file.metadata()?.len();
    let offset = size.saturating_sub(65_535 + 22);
    file.seek(SeekFrom::Start(offset))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    for i in (0..=tail.len().saturating_sub(22)).rev() {
        let bytes = &tail[i..];
        if bytes.len() < 22 || !bytes.starts_with(b"PK\x05\x06") {
            continue;
        }
        let word = |pos| u16::from_le_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        let number = |pos| {
            u32::from_le_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as u64
        };
        if 22 + word(20) != bytes.len() {
            continue;
        }
        let count = word(10);
        ensure!(
            word(4) == 0
                && word(6) == 0
                && word(8) == count
                && (1..=MAX_ENTRIES).contains(&count)
                && number(12) + number(16) == offset + i as u64,
            "Java ZIP 分卷、条目数量或目录范围无效。"
        );
        return Ok(count);
    }
    bail!("找不到 Java ZIP 文件目录。")
}

/// 输入始终为刚下载并核验的同一文件句柄。暂存目录由安装器独占，失败和取消后由临时目录统一收回。
pub(super) fn extract(mut file: File, root: &Path, job: &Job) -> Result<PathBuf> {
    job.check()?;
    ensure!(
        runtime::plain_dir(root) && fs::read_dir(root)?.next().is_none(),
        "Java 暂存目录无效或非空。"
    );
    ensure!(
        (1..=512 * MIB).contains(&file.metadata()?.len()),
        "无法读取 Java 包或超过大小上限。"
    );
    file.rewind()?;
    let mut magic = [0_u8; 4];
    file.read_exact(&mut magic)?;
    file.rewind()?;
    let mut extractor = Extractor {
        root,
        job,
        names: HashSet::new(),
        directories: HashMap::new(),
        files: HashMap::new(),
        links: HashMap::new(),
        expanded: 0,
        buffer: vec![0_u8; 128 * 1024],
    };
    if cfg!(windows) && &magic == b"PK\x03\x04" {
        extractor.extract_zip(file)?;
    } else if !cfg!(windows) && magic.starts_with(&[0x1f, 0x8b]) {
        extractor.extract_tar(file)?;
    } else {
        bail!("Java 压缩格式与当前系统不符。");
    }
    extractor.finish()
}
