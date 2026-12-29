//! Azul Zulu JRE 的分页清单、精确构建选择与同盘发布。安装入口只接受经过清单筛选的 Release，
//! 不允许通过配置或界面传入任意下载地址和本地目标目录。

use super::{
    Runtime, archive, inventory,
    runtime::{self, JAVA, MARKER, Managed},
};
use crate::io::resume::{Part, range_total};
use crate::{
    io::{self, run},
    job::Job,
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, StatusCode, header};
use serde::Serialize;
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{ErrorKind, Write},
    time::Duration,
};
use tokio::time::timeout;
use url::Url;

const MAX_JSON: usize = 1024 * 1024;
const MAX_ARCHIVE: usize = 256 * 1024 * 1024;
const PAGE_SIZE: usize = 100;
const MAX_PACKAGES: usize = 10_000;
const METADATA: &str = "https://api.azul.com/metadata/v1/zulu/packages/";
const CDN: &str = "https://cdn.azul.com/zulu/bin/";

/// 地址与摘要只驻留于当前清单快照。公开字段只供展示，安装时还要核对其绑定的原始构建。
#[derive(Clone, Debug, Serialize)]
pub struct Release {
    pub major: u32,
    pub version: String,
    pub build: u32,
    #[serde(skip)]
    source: Source,
}

#[derive(Clone, Debug)]
struct Source {
    version: Vec<u32>,
    build: u32,
    distribution: Vec<u32>,
    url: Url,
    sha256: String,
}

fn join_parts(version: &[u32]) -> String {
    version
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

impl Release {
    /// 保留包括第四、第五段在内的所有厂商补丁号，避免同主版本不同构建指向相同目录。
    pub fn id(&self) -> String {
        format!("{}+{}", self.version, self.build)
    }

    fn checked(&self) -> Result<Managed> {
        ensure!(
            self.major == self.source.version[0]
                && self.version == join_parts(&self.source.version)
                && self.build == self.source.build,
            "Java 构建与官方清单快照不符，请刷新。"
        );
        Managed::parse(&self.id()).context("Java 构建标识无效。")
    }
}

/// 按数值比较各版本段与构建号，拒绝负数、小数、空数组及溢出数值。
fn numbers(entry: &Value) -> Option<Vec<u32>> {
    let parts = entry.as_array()?;
    if !(1..=16).contains(&parts.len()) {
        return None;
    }
    parts
        .iter()
        .map(|part| {
            let value = part.as_u64()?;
            (value <= i32::MAX as u64).then_some(value as u32)
        })
        .collect()
}

struct Platform {
    os: &'static str,
    arch: &'static str,
    bits: u32,
    format: &'static str,
    libc: Option<&'static str>,
}

impl Platform {
    fn current() -> Result<Self> {
        let (os, format, libc) = match std::env::consts::OS {
            "windows" => ("windows", "zip", None),
            "macos" => ("macos", "tar.gz", None),
            "linux" => (
                "linux",
                "tar.gz",
                Some(if cfg!(target_env = "musl") {
                    "musl"
                } else {
                    "glibc"
                }),
            ),
            _ => bail!("当前系统不支持 Java 自动安装。"),
        };
        let (arch, bits) = match std::env::consts::ARCH {
            "x86" => ("x86", 32),
            "x86_64" => ("x86", 64),
            "aarch64" => ("arm", 64),
            _ => bail!("当前处理器架构不支持 Java 自动安装。"),
        };
        Ok(Self {
            os,
            arch,
            bits,
            format,
            libc,
        })
    }

    fn listing(&self, major: u32, page: usize) -> Result<Url> {
        // 不加 latest，确保历史补丁及同版本的不同构建都在返回范围内。
        let mut url = Url::parse(METADATA)?;
        url.query_pairs_mut()
            .append_pair("java_version", &major.to_string())
            .append_pair("os", self.os)
            .append_pair("arch", self.arch)
            .append_pair("archive_type", self.format)
            .append_pair("java_package_type", "jre")
            .append_pair("javafx_bundled", "false")
            .append_pair("crac_supported", "false")
            .append_pair("release_status", "ga")
            .append_pair("availability_types", "CA")
            .append_pair("page", &page.to_string())
            .append_pair("page_size", &PAGE_SIZE.to_string())
            .append_pair(
                "include_fields",
                "sha256_hash,os,arch,hw_bitness,archive_type,java_package_type,java_package_features,javafx_bundled,crac_supported,release_status,lib_c_type",
            );
        Ok(url)
    }

    fn package(&self, data: &Value, major: u32) -> Option<Source> {
        // API 可能同时返回不同位数、libc 与无图形组件的包，逐项核对，不从文件名猜架构。
        if data["product"] != "zulu"
            || data["os"] != self.os
            || data["arch"] != self.arch
            || data["hw_bitness"] != self.bits
            || data["archive_type"] != self.format
            || data["java_package_type"] != "jre"
            || data["release_status"] != "ga"
            || data["availability_type"] != "CA"
            || data["javafx_bundled"] != false
            || data["crac_supported"] != false
            || !data["java_package_features"]
                .as_array()?
                .iter()
                .any(|feature| feature == "headfull")
            || self.libc.is_some_and(|kind| data["lib_c_type"] != kind)
        {
            return None;
        }
        // 下载地址必须精确落在官方 CDN 的单一文件名下，拒绝路径分隔、重定向、片段和查询参数。
        let name = data["name"].as_str()?;
        let link = data["download_url"].as_str()?;
        let sha256 = data["sha256_hash"].as_str()?.to_ascii_lowercase();
        if !name.starts_with("zulu")
            || name.len() > 164
            || !name.ends_with(&format!(".{}", self.format))
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || link != format!("{CDN}{name}")
            || sha256.len() != 64
            || !sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        let version = numbers(&data["java_version"])?;
        let build = data["openjdk_build_number"].as_u64()?;
        if version[0] != major || build == 0 || build > i32::MAX as u64 {
            return None;
        }
        Some(Source {
            version,
            build: build as u32,
            distribution: numbers(&data["distro_version"]).unwrap_or_default(),
            url: Url::parse(link).ok()?,
            sha256,
        })
    }
}

struct Received {
    body: Vec<u8>,
    pagination: Vec<u8>,
}

/// 元数据不落盘。归档以官方清单的摘要建立独占分片。
async fn receive(
    client: &Client,
    url: &Url,
    mut target: Option<(&mut Part, &str)>,
    job: &Job,
) -> Result<Received> {
    let download = target.is_some();
    let limit = if download { MAX_ARCHIVE } else { MAX_JSON };
    let wait = Duration::from_secs(if download { 45 } else { 15 });
    let retries = crate::library::network::retries();
    // 仅无断点的归档允许分段。回退时重用本轮序号，即使网络重试设为零也能走一次单路。
    let mut allow_segments = download;
    let mut attempts = 0..=retries;
    'request: while let Some(attempt) = attempts.next() {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        job.check()?;
        let mut request = client
            .get(url.clone())
            .header(header::ACCEPT_ENCODING, "identity");
        let mut offset = 0u64;
        let mut full = None;
        if let Some((part, expected)) = &mut target {
            offset = part.file.as_file().metadata()?.len();
            if offset > limit as u64 {
                part.reset()?;
                offset = 0;
            }
            // 网络中断可能发生在最后一块落盘之后，已校验完整的包无需再次请求。
            if offset > 0 {
                // 即使服务忽略 Range 返回 200，本轮及后续重试仍沿用原有的单路续传流程。
                allow_segments = false;
                if part.digest(256, job)?.finish() == *expected {
                    return Ok(Received {
                        body: vec![],
                        pagination: vec![],
                    });
                }
                request = request.header(header::RANGE, format!("bytes={offset}-"));
            }
        }
        // 命中完整缓存时无需排队。体检可能并行查询多个主版本，清单与归档每次请求共享全局名额。
        let connection = crate::packs::game_slot(job).await?;
        let mut response = match timeout(wait, request.send()).await {
            Ok(Ok(response)) if response.status() == StatusCode::OK => {
                if let Some((part, _)) = &mut target {
                    // 只有完整响应可以替换本地断点，不能将带区间的正文当作整件归档。
                    ensure!(
                        !response.headers().contains_key(header::CONTENT_RANGE),
                        "Java 完整响应包含异常下载区间。"
                    );
                    part.reset()?;
                    offset = 0;
                }
                response
            }
            Ok(Ok(response))
                if offset > 0
                    && matches!(
                        response.status(),
                        StatusCode::PARTIAL_CONTENT | StatusCode::RANGE_NOT_SATISFIABLE
                    ) =>
            {
                full = range_total(&response, offset, limit as u64, false);
                if full.is_none() {
                    if let Some((part, _)) = &mut target {
                        part.reset()?;
                    }
                    if attempt < retries {
                        continue;
                    }
                    bail!("Java 下载区间不匹配。");
                }
                response
            }
            Ok(Ok(response)) if attempt < retries && response.status().is_server_error() => {
                continue;
            }
            Ok(Ok(response)) => bail!("Java 服务返回 HTTP {}。", response.status().as_u16()),
            _ if attempt < retries => continue,
            Ok(Err(reason)) => return Err(reason.without_url()).context("无法连接 Java 服务。"),
            Err(_) => bail!("连接 Java 服务超时。"),
        };
        // 响应头等待期间也可能暂停，主请求重新获准后才允许借用余量探测分段。
        connection.ready().await?;
        let size = full.or_else(|| response.content_length());
        ensure!(
            size.is_none_or(|n| n <= limit as u64),
            "Java 下载内容超过大小限制。"
        );
        // 收到实际长度以后、写临时包以前检查 Java 所在磁盘。
        if download && let Some(bytes) = size {
            io::space::require(
                runtime::root().context("无法定位 Java 安装目录。")?,
                bytes - offset,
            )?;
        }
        // 只有长度已知的完整包才能计算各段边界。探测未取得分段时，继续消费当前响应。
        if allow_segments
            && offset == 0
            && let Some(bytes) = size
            && let Some((part, expected)) = &mut target
            && let Some(parts) =
                crate::packs::segments::prepare(client, &response, bytes, part.file.path(), job)
                    .await?
        {
            // 各段可能乱序到达，公共接收器已经计量网络流量，回调只累加进度。
            let mut done = 0u64;
            // 主许可随首段独立归还，暂停后调低并发时其他区间无需等待整组完成。
            let result = parts
                .with_primary(connection)
                .write(response, &mut part.file, bytes, job, |count| {
                    done += count as u64;
                    job.download_progress("正在下载 Java", done, bytes);
                })
                .await;
            // 合并后从同一独占句柄按文件顺序核验，禁止仅凭进度或分段长度发布归档。
            match result {
                Ok(())
                    if done == bytes
                        && part.file.as_file().metadata()?.len() == bytes
                        && part.digest(256, job)?.finish() == *expected =>
                {
                    return Ok(Received {
                        body: vec![],
                        pagination: vec![],
                    });
                }
                Ok(()) => eprintln!("Java 分段包长度或 SHA-256 不符，改用单路下载。"),
                Err(error) => {
                    // 用户取消时保留公共写入器留下的连续前缀，下一次安装可正常续传。
                    job.check()?;
                    eprintln!("Java 分段下载失败，改用单路下载，{error:#}");
                }
            }
            // 已消费的响应无法重读。清空本次分段内容并禁用分段，避免错误数据参与续传。
            part.reset()?;
            allow_segments = false;
            attempts = attempt..=retries;
            continue;
        }
        let pagination = response
            .headers()
            .get("X-Pagination")
            .map(|h| h.as_bytes().to_vec())
            .unwrap_or_default();
        // 不重复计算本地断点已接收的网络流量。
        let mut body = Vec::new();
        let mut received = offset as usize;
        loop {
            job.check()?;
            // 清单和单路归档都在继续读取前重新确认名额，排队时间不计入单次读取超时。
            connection.ready().await?;
            let Some(next) = crate::job::Connection::read(
                Some(&connection),
                timeout(wait, response.chunk()),
            ).await else {
                continue;
            };
            let chunk = match next {
                Ok(Ok(Some(bytes))) => bytes,
                Ok(Ok(None)) => break,
                _ if attempt < retries => continue 'request,
                Ok(Err(reason)) => return Err(reason.without_url()).context("Java 数据接收中断。"),
                Err(_) => bail!("接收 Java 数据超时。"),
            };
            ensure!(
                chunk.len() <= limit - received,
                "Java 下载内容超过大小限制。"
            );
            job.received(chunk.len() as u64)?;
            received += chunk.len();
            if let Some((part, _)) = &mut target {
                part.file
                    .write_all(&chunk)
                    .context("无法写入 Java 安装包，请检查磁盘空间。")?;
                job.download_progress("正在下载 Java", received as u64, size.unwrap_or_default());
            } else {
                body.extend_from_slice(&chunk);
            }
        }
        ensure!(
            received > 0 && size.is_none_or(|n| n == received as u64),
            "Java 下载内容不完整。"
        );
        if let Some((part, expected)) = &mut target {
            part.file.flush()?;
            if part.digest(256, job)?.finish() != *expected {
                part.reset()?;
                if offset > 0 && attempt < retries {
                    continue;
                }
                bail!("Java 安装包 SHA-256 校验失败，已停止安装。");
            }
        }
        return Ok(Received { body, pagination });
    }
    bail!("Java 下载失败，请稍后重试。")
}

/// 一次调用交付完整且已去重的清单。任一分页异常都会报错，不会把不完整结果交给设置页缓存。
pub fn releases(major: u32, job: &Job) -> Result<Vec<Release>> {
    ensure!(major >= super::MIN_MAJOR, "该 Java 主版本不支持自动安装。");
    let platform = Platform::current()?;
    let mut packages = run(job, async {
        let client = io::async_client()?;
        let mut packages = Vec::new();
        let mut expected = None;
        for page in 1..=MAX_PACKAGES / PAGE_SIZE {
            job.check()?;
            let query = platform.listing(major, page)?;
            let response = receive(&client, &query, None, job).await?;
            let rows: Vec<Value> =
                serde_json::from_slice(&response.body).context("Java 清单格式错误。")?;
            let info: Value = serde_json::from_slice(&response.pagination)
                .context("Java 清单缺少有效分页信息。")?;
            let count = info["total"]
                .as_u64()
                .filter(|n| *n <= MAX_PACKAGES as u64)
                .context("Java 清单数量异常。")? as usize;
            let pages = count.div_ceil(PAGE_SIZE);
            let offset = (page - 1) * PAGE_SIZE;
            // 校验的是原始记录数，不能因为某页全是其他架构就提前结束。
            ensure!(
                expected.is_none_or(|n| n == count)
                    && info["total_pages"] == pages
                    && (count == 0 || info["page"] == page)
                    && offset <= count
                    && rows.len() == PAGE_SIZE.min(count - offset)
                    && (page >= pages || info["next_page"] == page + 1),
                "Java 版本清单分页异常，请刷新。"
            );
            expected = Some(count);
            packages.extend(rows.iter().filter_map(|row| platform.package(row, major)));
            if page >= pages {
                break;
            }
        }
        Ok(packages)
    })?;

    // 同一 OpenJDK 构建可能被厂商重新发布；仅保留发行版号最高且 URL 稳定的那个官方包。
    packages.sort_by(|a, b| {
        b.version
            .cmp(&a.version)
            .then_with(|| b.build.cmp(&a.build))
            .then_with(|| b.distribution.cmp(&a.distribution))
            .then_with(|| a.url.as_str().cmp(b.url.as_str()))
    });
    packages.dedup_by(|a, b| a.version == b.version && a.build == b.build);
    job.check()?;
    Ok(packages
        .into_iter()
        .map(|source| Release {
            major,
            version: join_parts(&source.version),
            build: source.build,
            source,
        })
        .collect())
}

/// 该任务只返回本轮新安装的凭据。复用既有目录时只交付已核验的运行时，绝不把旧目录认作自己创建。
pub fn install(release: &Release, job: &Job) -> Result<(Runtime, Option<String>)> {
    job.check()?;
    Platform::current()?;
    let version = release.checked()?;
    let root = runtime::root().context("无法定位 Java 安装目录。")?;
    let destination = version.home().context("无法定位 Java 构建目录。")?;
    let entry = version.entry().context("无法定位 Java 入口。")?;
    match fs::create_dir(root) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error).context("无法创建 java 目录，请检查启动器目录写入权限。"),
    }
    ensure!(runtime::plain_dir(root), "Java 安装目录无效或存在重定向。");
    match destination.symlink_metadata() {
        Ok(_) => {
            job.progress("正在核验已安装的 Java", 0, 0);
            ensure!(
                runtime::validate_home(&destination, &version)
                    .is_ok_and(|sha| sha == release.source.sha256),
                "java/{} 已存在且无法复用，原文件已保留。",
                version.id
            );
            let java = runtime::probe(&entry, job)?;
            ensure!(
                java.compatible(release.major)
                    && java.managed_id().as_deref() == Some(version.id.as_str()),
                "已安装的 Java 版本或架构不符。"
            );
            return Ok((java, None));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("无法检查 Java 目标目录。"),
    }

    // 空间、权限或取消导致失败时，只回收本次创建的私有暂存内容，绝不影响原有运行时。
    let staging = tempfile::Builder::new()
        .prefix(".install-")
        .rand_bytes(6)
        .tempdir_in(root)
        .context("无法创建 Java 暂存目录，请检查写入权限。")?;
    // 续传分片核验后以同盘改名移交解压器。受管 Java 选在另一卷时，分片也需放在目标卷。
    let base = io::launcher_dir()?;
    let data = base.join("data");
    let cache = if root == base.join("java") {
        data.as_path()
    } else {
        root
    };
    let mut part = Part::open(cache, &release.source.sha256)?;
    job.progress("正在下载 Java", 0, 0);
    run(job, async {
        let client = io::async_client()?;
        receive(
            &client,
            &release.source.url,
            Some((&mut part, &release.source.sha256)),
            job,
        )
        .await
    })?;
    // 保留同一已核验文件句柄，将分片移交本轮私有暂存区，解压完成后随之回收。
    let file = part
        .file
        .persist_noclobber(staging.path().join("release.bin"))?;

    // 直接将核验过的文件句柄交给解压器。唯一入口须在新安装目录中，与 release 文件对应。
    job.progress("正在解压 Java", 0, 0);
    let unpack = staging.path().join("unpack");
    fs::create_dir(&unpack)?;
    let home = archive::extract(file, &unpack, job)?;
    job.progress("正在核验 Java", 0, 0);
    let mut marker = File::create_new(home.join(MARKER)).context("无法保存 Java 发布标记。")?;
    marker.write_all(release.source.sha256.as_bytes())?;
    marker.sync_all()?;
    drop(marker);
    // 在执行 JVM 前固定文件清单，试运行生成的额外内容不授予回收权限。
    let receipt = inventory::issue(&home, &version, &release.source.sha256, job)?;
    let mut java = runtime::run_probe(&home.join("bin").join(JAVA), Some(&version), job)?;
    ensure!(
        java.compatible(release.major),
        "Java 实际版本或处理器架构与所选构建不符。"
    );

    // 取消与最终发布之间只有一个胜者。改名成功后才能向调用方交付可持久化的安装凭据。
    let lock = runtime::installation_lock(&version.id);
    let _guard = lock.write().expect("Java 构建锁意外中止");
    job.commit()?;
    job.progress("正在安装 Java", 0, 0);
    io::move_directory(&home, &destination).context("无法发布 Java，请检查目录占用和写入权限。")?;
    java.path = entry;
    Ok((java, Some(receipt)))
}
