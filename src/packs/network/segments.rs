//! 只给允许按字节读取的大文件借用空闲请求名额。分段共享进度，按序合并后检查完整摘要。
use super::{curseforge, files, receive, status};
use crate::job::{Connection, Job};
use anyhow::{Context, Result};
use futures_util::future::try_join_all;
use reqwest::{Client, Response, StatusCode, header};
use std::{
    cell::RefCell,
    io::{Seek, Write},
    time::Duration,
};
use tempfile::NamedTempFile;

// 至少 8 MiB 才分段，避免连接开销超过收益。主动限速时不额外争用连接。
const MIN_SIZE: u64 = 8 * files::MIB;
const MAX_PARTS: usize = 4;

/// 游戏文件与整合包使用同一个可暂停连接池；等待期间让出运行时线程给其他在途文件。
pub(crate) async fn game_slot(job: &Job) -> Result<Connection> {
    Connection::acquire(job).await
}

pub(crate) struct Parts {
    // 整合包把主连接交给首段，其他独立下载入口仍由调用方持有自己的主连接。
    primary: Option<Connection>,
    responses: Vec<(Response, Connection)>,
}

/// 计算左闭右开的字节区间，处理不能整除的文件大小。请求和写盘使用完全相同的边界。
fn bounds(index: u64, count: u64, size: u64) -> (u64, u64) {
    (size * index / count, size * (index + 1) / count)
}

fn identity(response: &Response) -> bool {
    response
        .headers()
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .all(|value| value.as_bytes().eq_ignore_ascii_case(b"identity"))
}

pub(crate) async fn prepare(
    client: &Client,
    first: &Response,
    size: u64,
    destination: &std::path::Path,
    job: &Job,
) -> Result<Option<Parts>> {
    // 首个响应已通过来源和重定向检查。官方密钥只允许用于原始首跳，不在该域名上追加请求。
    if size < MIN_SIZE
        || job.rate_limited()
        || first.status() != StatusCode::OK
        || first.headers().contains_key(header::CONTENT_RANGE)
        || first.content_length().is_some_and(|n| n != size)
        || first.url().host_str() == Some(curseforge::EDGE)
        || !identity(first)
        || !first
            .headers()
            .get(header::ACCEPT_RANGES)
            .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"bytes"))
    {
        return Ok(None);
    }
    job.check()?;
    let wanted = (size / (4 * files::MIB)).min(MAX_PARTS as u64) as usize;
    // 每个区间各持一份许可，余量不足立即缩减分段数，不能拿着主连接等其他路。
    let slots: Vec<_> = (1..wanted).map_while(|_| Connection::spare(job)).collect();
    if slots.is_empty() {
        return Ok(None);
    }
    let count = slots.len() as u64 + 1;
    // 合并时需短暂同时保有下一段和新写入的前缀。空间紧张时直接使用已打开的单路响应。
    if crate::io::space::available(destination)? < size + size.div_ceil(count) {
        return Ok(None);
    }
    let probes = slots.into_iter().enumerate().map(|(index, slot)| async move {
        // 探测尚未发出就已暂停时退回原响应，避免恢复时必须同时拿齐所有分段才能通过探测。
        if !slot.granted() {
            return Ok::<_, anyhow::Error>(None);
        }
        let (start, end) = bounds(index as u64 + 1, count, size);
        let range = format!("{start}-{}", end - 1);
        // 只复用同一最终地址，客户端禁止自动跳转。不复制原请求的任何认证头。
        let mut request = client
            .get(first.url().clone())
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::RANGE, format!("bytes={range}"));
        if let Some(tag) = first.headers().get(header::ETAG)
            && tag.as_bytes().starts_with(b"\"")
        {
            // 强 ETag 变化时服务端会返回整文件，此时直接继续使用最初的完整响应。
            request = request.header(header::IF_RANGE, tag.clone());
        }
        let Ok(part) = request.send().await else {
            return Ok::<_, anyhow::Error>(None);
        };
        if part.status() == StatusCode::TOO_MANY_REQUESTS {
            // 交给现有的来源限流处理，保留 Retry-After，不能把 429 当作普通分段不支持。
            status(&part)?;
        }
        // 只采纳精确的单区间。忽略 Range、返回 416、跳转或区间不符都不消费这些响应的正文。
        let valid = part.status() == StatusCode::PARTIAL_CONTENT
            && identity(&part)
            && part.headers().get_all(header::CONTENT_RANGE).iter().count() == 1
            && part
                .headers()
                .get(header::CONTENT_RANGE)
                .is_some_and(|value| value == format!("bytes {range}/{size}").as_str())
            && part
                .content_length()
                .is_none_or(|length| length == end - start);
        Ok(valid.then_some((part, slot)))
    });
    // 在所有区间得到确认之前保留首个响应，慢节点不会让原本可用的单路下载长时间等待。
    let Ok(result) = tokio::time::timeout(Duration::from_secs(2), try_join_all(probes)).await
    else {
        return Ok(None);
    };
    Ok(result?
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .map(|responses| Parts { primary: None, responses }))
}

/// 慢连接仍在传输时，只借用一个空闲名额尝试续传。新请求的范围确认后才替换原响应。
/// 无空位、服务忽略 Range 或节点不可用均继续读原来的连接，不丢弃已写好的前缀。
pub(super) async fn resume(
    current: &mut Response,
    size: u64,
    offset: u64,
    attempts: &mut usize,
    job: &Job,
) -> Result<bool> {
    if job.rate_limited()
        || current.url().host_str() == Some(curseforge::EDGE)
        || !identity(current)
        || offset >= size
    {
        return Ok(false);
    }
    let Some(slot) = Connection::spare(job) else {
        return Ok(false);
    };
    job.check()?;
    // 使用独立连接重取剩余字节，禁止跟随跳转或复制认证头。仍须校验最终完整文件的摘要。
    let mut request = super::file_client(size)?
        .get(current.url().clone())
        .header(header::ACCEPT_ENCODING, "identity")
        .header(header::RANGE, format!("bytes={offset}-"));
    if let Some(tag) = current.headers().get(header::ETAG)
        && tag.as_bytes().starts_with(b"\"")
    {
        request = request.header(header::IF_RANGE, tag.clone());
    }
    // 检查点或创建连接期间可能经历过暂停或调速，发送前再次核对许可与限速。
    if !slot.granted() || job.rate_limited() {
        return Ok(false);
    }
    // 只在真正发起续传时扣减预算。未借到名额可以下次再试，超时或返回完整文件也算一次。
    *attempts += 1;
    let Ok(Ok(reply)) = tokio::time::timeout(Duration::from_secs(5), request.send()).await else {
        return Ok(false);
    };
    if reply.status() == StatusCode::TOO_MANY_REQUESTS {
        status(&reply)?;
    }
    if crate::io::resume::range_total(&reply, offset, size, true).is_none() {
        return Ok(false);
    }
    *current = reply;
    Ok(true)
}

impl Parts {
    /// 首段完成就归还主连接，不把它占到其他区间全部合并之后。
    pub(crate) fn with_primary(mut self, connection: Connection) -> Self {
        self.primary = Some(connection);
        self
    }

    pub(crate) async fn write(
        self,
        first: Response,
        temp: &mut NamedTempFile,
        size: u64,
        job: &Job,
        advance: impl FnMut(usize),
    ) -> Result<()> {
        job.check()?;
        // 主文件只保存连续前缀，后续乱序区间写入同目录的匿名临时文件。异常退出不会留下带空洞的断点。
        let count = self.responses.len() as u64 + 1;
        let folder = temp
            .path()
            .parent()
            .context("缺少下载缓存目录。")?
            .to_owned();
        let progress = RefCell::new(advance);
        let first_end = bounds(0, count, size).1;
        let prefix = receive(
            first,
            self.primary,
            temp.as_file_mut(),
            first_end,
            true,
            false,
            job,
            |block| progress.borrow_mut()(block.len()),
        );
        let rest = try_join_all(
            self.responses
                .into_iter()
                .enumerate()
                .map(|(index, (response, slot))| {
                    let progress = &progress;
                    let folder = &folder;
                    async move {
                        let (start, end) = bounds(index as u64 + 1, count, size);
                        let mut file = tempfile::tempfile_in(folder)?;
                        receive(
                            response,
                            Some(slot),
                            &mut file,
                            end - start,
                            false,
                            false,
                            job,
                            |block| progress.borrow_mut()(block.len()),
                        )
                        .await?;
                        file.rewind()?;
                        Ok::<_, anyhow::Error>((file, end - start))
                    }
                }),
        );
        // 每次仅持有下一段的复制开销。逐段合并时再校验精确长度，最终由调用方核对整件摘要。
        let (_, tails) = tokio::try_join!(prefix, rest)?;
        for (mut file, len) in tails {
            crate::io::space::require(&folder, len)?;
            files::stream(&mut file, len, job, |block| {
                temp.write_all(block)?;
                Ok(())
            })?;
        }
        Ok(())
    }
}

// 这两个用例都断言进程级余量，不能让并行测试线程互相借走预期中的最后一路。
#[cfg(test)]
static TEST_BUDGET: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn paused_connection_requeues_without_unlocking_cache() -> Result<()> {
    use futures_util::poll;
    use std::path::Path;

    // 只登记虚拟缓存路径，不创建文件、不连接网络。界面操作父任务，实际下载由子任务执行。
    let _guard = TEST_BUDGET.lock().unwrap();
    let context = egui::Context::default();
    let (ceiling, limits) = tokio::sync::watch::channel(2);
    let parent = Job::with_downloads(&context, "暂停整合包", limits.clone());
    let child = parent.batch_item(1, 1, "附件");
    let other = Job::with_downloads(&context, "独立游戏文件", limits);
    let path = Path::new("pause-budget-test/attachment");
    let _cache = super::reserve_download(path, &child)?;
    crate::io::run(&other, async {
        let deadline = Duration::from_secs(3);
        let original = tokio::time::timeout(deadline, game_slot(&child)).await??;
        let tail = tokio::time::timeout(deadline, game_slot(&child)).await??;
        // 两路传输期间调低为单路。暂停必须连同尾段一起让出名额，但不能交出同一文件的写入权。
        ceiling.send_replace(1);
        parent.pause(true);
        assert!(!original.granted() && !tail.granted());
        let independent = tokio::time::timeout(deadline, game_slot(&other)).await??;
        assert!(super::DOWNLOADS.lock().unwrap().active.iter().any(|entry| entry.path.as_ref() == path));

        // 独立下载未结束时继续原任务，只能排队。手动轮询一次验证阻塞，不靠休眠猜测时序。
        parent.pause(false);
        {
            let next = tail.ready();
            tokio::pin!(next);
            {
                let resume = original.ready();
                tokio::pin!(resume);
                assert!(poll!(resume.as_mut()).is_pending());
                assert!(poll!(next.as_mut()).is_pending());
                drop(independent);
                // 后到的分段探测不能插队；先轮询后排的尾段也不能越过首段。
                assert!(Connection::spare(&other).is_none());
                assert!(poll!(next.as_mut()).is_pending());
                assert!(tokio::time::timeout(deadline, resume).await??);
            }
            drop(original);
            assert!(tokio::time::timeout(deadline, next).await??);
        }

        // 再次暂停后直接取消，旧句柄不能抢回名额，也不能在析构时误释放新持有者的许可。
        parent.pause(true);
        let replacement = tokio::time::timeout(deadline, game_slot(&other)).await??;
        parent.cancel();
        assert!(tokio::time::timeout(deadline, tail.ready()).await?.is_err());
        drop(tail);
        assert!(replacement.granted() && Connection::spare(&other).is_none());
        Ok(())
    })
}

#[test]
fn parallel_ranges_and_fallback() -> Result<()> {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
        time::Instant,
    };

    // 只访问回环地址，故意让文件长度不能整除分段数。不同位置使用不同内容，错位写入会破坏摘要。
    let _guard = TEST_BUDGET.lock().unwrap();
    let body: Vec<_> = (0..16 * files::MIB + 3).map(|i| (i % 251) as u8).collect();
    let size = body.len() as u64;
    let mut hash = super::Digest::new(160)?;
    hash.update(&body);
    let expected = hash.finish();
    let dir = tempfile::tempdir()?;
    let context = egui::Context::default();
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?;
    // 即使服务端支持 Range，单路配置也只允许发出原始请求。两路配置只能额外借用一个名额。
    for (mode, advertised, accept, limit) in [
        ("单路", "bytes", true, 1),
        ("两路", "bytes", true, 2),
        ("四路", "bytes", true, 16),
        ("回退", "bytes", false, 32),
    ] {
        let job = Job::with_download_limit(&context, "分段下载", limit);
        let path = dir.path().canonicalize()?.join(mode);
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let url = format!("http://{}/pack", listener.local_addr()?);
        let mut ranges = 0;
        thread::scope(|scope| -> Result<()> {
            // 直接调用实际下载写盘流程，检查各段合并后进度严格递增、仅在成功发布时到达终点。
            let task = scope.spawn(|| {
                crate::io::run(&job, async {
                    let _slot = super::reserve_download(&path, &job)?;
                    let start = Instant::now();
                    let mut last = 0;
                    super::save(
                        Some(&client),
                        |_| async { Ok(client.get(&url).send().await?) },
                        &path,
                        &expected,
                        size,
                        &job,
                        |n| {
                            assert!(n > last && n <= size);
                            assert_eq!(path.exists(), n == size);
                            last = n;
                        },
                    )
                    .await?;
                    assert_eq!(last, size);
                    eprintln!("{mode}耗时 {:.3} 秒", start.elapsed().as_secs_f64());
                    Ok(())
                })
            });
            while !task.is_finished() {
                let (mut socket, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(err) => return Err(err.into()),
                };
                // Windows 的新连接会继承监听套接字的非阻塞设置，读取请求头前切回阻塞模式。
                socket.set_nonblocking(false)?;
                socket.set_read_timeout(Some(Duration::from_secs(3)))?;
                let mut data = body.as_slice();
                let mut status = "200 OK";
                let mut content_range = String::new();
                for line in BufReader::new(&socket).lines() {
                    let line = line?.to_ascii_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(range) = line.strip_prefix("range: bytes=") {
                        ranges += 1;
                        if accept {
                            let (start, end) = range.split_once('-').unwrap();
                            data = &body[start.parse::<usize>()?..=end.parse::<usize>()?];
                            status = "206 Partial Content";
                            content_range = format!("Content-Range: bytes {range}/{size}\r\n");
                        } else {
                            status = "416 Range Not Satisfiable";
                            data = &[];
                        }
                    }
                }
                // 每路按相同节奏发送。分段成功时客户端会提前关闭完整响应，服务端正常停止发送。
                scope.spawn(move || {
                    let headers = format!("HTTP/1.1 {status}\r\nConnection: close\r\nAccept-Ranges: {advertised}\r\n{content_range}Content-Length: {}\r\n\r\n", data.len());
                    if socket.write_all(headers.as_bytes()).is_err() { return; }
                    for block in data.chunks(files::BLOCK) {
                        thread::sleep(Duration::from_millis(4));
                        if socket.write_all(block).is_err() { break; }
                    }
                });
            }
            task.join().unwrap()
        })?;
        assert_eq!(ranges, limit.min(MAX_PARTS) - 1);
        assert_eq!(std::fs::read(path)?, body);
    }
    Ok(())
}
