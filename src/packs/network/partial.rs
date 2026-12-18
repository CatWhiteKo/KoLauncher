//! 断点只保存连续的原始字节，名称由发布清单的摘要决定，不在磁盘存放下载地址和认证头。
use super::*;
use crate::library::identify_directory;
use std::{
    fs::File,
    io::{Seek, SeekFrom},
};
use tempfile::TempPath;

/// 每次重定向都由原来源的校验路径重新构建请求，续传只多带一个不含身份的偏移量。
pub(super) fn request(request: reqwest::RequestBuilder, offset: u64) -> reqwest::RequestBuilder {
    let request = request.header(header::ACCEPT_ENCODING, "identity");
    if offset == 0 {
        request
    } else {
        request.header(header::RANGE, format!("bytes={offset}-"))
    }
}

/// 保留父目录句柄和独占锁，失败、取消或退出时留下断点，完整校验通过后再同盘改名。
pub(super) struct Part {
    pub file: NamedTempFile,
    _parent: File,
    parent_id: crate::library::DirectoryId,
}
impl Part {
    pub fn open(destination: &Path, expected: &str) -> Result<Self> {
        files::bits(expected)?;
        let parent = destination.parent().context("下载缓存目录无效。")?;
        files::check_dir(parent)?;
        let (_parent, parent_id) = identify_directory(parent)?;
        let path = parent.join(format!("{expected}.part"));
        // 已有断点按普通文件方式打开并核实身份。新断点使用独占创建，拒绝同名链接及路径竞争。
        let handle = if files::exists(&path, false)? {
            files::open_checked(&path, true)?
        } else {
            NamedTempFile::new_in(parent)?
                .persist_noclobber(&path)
                .map_err(|e| e.error)?
        };
        handle.try_lock().context("下载断点已被占用。")?;
        let mut file = NamedTempFile::from_parts(handle, TempPath::try_from_path(path)?);
        file.disable_cleanup(true);
        Ok(Self {
            file,
            _parent,
            parent_id,
        })
    }
    pub fn offset(&mut self) -> Result<u64> {
        Ok(self.file.seek(SeekFrom::End(0))?)
    }
    pub fn reset(&mut self) -> Result<()> {
        self.file.as_file().set_len(0)?;
        self.file.rewind()?;
        Ok(())
    }
    pub fn valid(&mut self, size: u64, expected: &str, job: &Job) -> Result<bool> {
        // 重新读取最终文件，连同旧断点、各分段一起校验。即使断点被篡改也不会发布。
        self.file.rewind()?;
        let mut digest = Digest::new(files::bits(expected)?)?;
        files::stream(&mut self.file, size, job, |block| {
            digest.update(block);
            Ok(())
        })?;
        Ok(digest.finish() == expected)
    }
    pub fn publish(self, destination: &Path, job: &Job) -> Result<()> {
        let parent = destination.parent().context("下载缓存目录无效。")?;
        ensure!(
            identify_directory(parent)?.1 == self.parent_id,
            "下载缓存目录已改变。"
        );
        // 直接复核持锁的文件句柄与文件名，避免已验证的内容与实际发布对象分离。
        files::verify_partial(self.file.as_file(), self.file.path())?;
        files::publish(self.file, destination, true, job)
    }
}

#[test]
fn resume_interrupted_pack() -> Result<()> {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    // 仅访问回环地址，先保存中断前的两个字节，再用全新的句柄验证恢复、错位、损坏回退。
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let path = root.join("pack");
    let mut digest = Digest::new(256)?;
    digest.update(b"abcdef");
    let expected = digest.finish();
    let job = Job::new(&egui::Context::default(), "恢复整合包");
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()?;
    for mode in 0..3 {
        let mut part = Part::open(&path, &expected)?;
        part.file.write_all(if mode == 1 { b"xx" } else { b"ab" })?;
        assert!(Part::open(&path, &expected).is_err());
        drop(part);
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}/test", listener.local_addr()?);
        let answer = std::thread::spawn(move || -> Result<()> {
            for request in 0..if mode == 0 { 1 } else { 2 } {
                let (mut socket, _) = listener.accept()?;
                let mut range = None;
                for line in BufReader::new(&socket).lines() {
                    let line = line?.to_ascii_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(v) = line.strip_prefix("range: bytes=") {
                        range = Some(v.to_owned());
                    }
                }
                if request == 0 {
                    assert_eq!(range.as_deref(), Some("2-"));
                    let start = if mode == 2 { 1 } else { 2 };
                    write!(
                        socket,
                        "HTTP/1.1 206 Partial Content\r\nConnection: close\r\nContent-Range: bytes {start}-5/6\r\nContent-Length: 4\r\n\r\ncdef"
                    )?;
                } else {
                    assert_eq!(range, None);
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 6\r\n\r\nabcdef"
                    )?;
                }
            }
            Ok(())
        });
        crate::io::run(
            &job,
            save(
                None,
                |offset| {
                    let req = request(client.get(&url), offset);
                    async move { Ok(req.send().await?) }
                },
                &path,
                &expected,
                6,
                &job,
                |_| {},
            ),
        )?;
        answer.join().unwrap()?;
        assert_eq!(std::fs::read(&path)?, b"abcdef");
        assert!(!root.join(format!("{expected}.part")).exists());
    }
    Ok(())
}
