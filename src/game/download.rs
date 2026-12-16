//! 游戏下载的公共传输层。无凭据请求按跳检查目的地，只把 200 正文交给校验器。

use super::{
    plan::{LIBRARIES, RESOURCES, official, secure},
    valid_sha1,
};
use crate::mmc::Digest;
use anyhow::{Context, Result, ensure};
use reqwest::{Client, StatusCode, header};
use std::{io::Write, time::Duration};
use tokio::time::{sleep, timeout};
use url::Url;

const MIRROR: &str = "bmclapi2.bangbang93.com";

/// 镜像 URL 只由已验证的 Mojang 地址推导。Maven 组件与哈希资源各自有专用路径前缀。
fn mirror_of(origin: &Url) -> Result<Url> {
    let prefix = match origin.host_str() {
        Some(LIBRARIES) => "/maven",
        Some(RESOURCES) => "/assets",
        _ => "",
    };
    Ok(Url::parse(&format!(
        "https://{MIRROR}{prefix}{}",
        origin.path()
    ))?)
}

/// 允许镜像交给开放节点，但节点路径必须精确指向当前摘要，教育网 Maven 节点必须保持原坐标路径。
fn mirror_redirect(next: &Url, origin: &Url, digest: Option<&str>) -> bool {
    if !secure(next) {
        return false;
    }
    let host = next.host_str().unwrap_or_default();
    if host == MIRROR {
        return true;
    }
    let Some(hash) = digest.filter(|hash| valid_sha1(hash)) else {
        return false;
    };
    if origin.host_str() == Some(LIBRARIES) && host.ends_with(".edu.cn") {
        return next.path() == format!("/bmclapi{}", origin.path());
    }
    (host.starts_with("bmclapi") || host.contains(".bmclapi."))
        && host.matches('.').count() >= 2
        && (next.path() == format!("/download/{hash}")
            || next.path() == format!("/openbmclapi/{}/{hash}", &hash[..2]))
}

/// 仅向指定的加载器仓库请求资源。Prism 提供 Forge 描述文件，Mojang 提供客户端库和摘要。
fn loader_url(url: &Url) -> bool {
    secure(url)
        && url.query().is_none()
        && match url.host_str() {
            // 只允许固定组件下的单层 JSON 文件，不能由整合包选择其他组件、脚本或跳转地址。
            Some("meta.prismlauncher.org") => url
                .path()
                .strip_prefix("/v1/net.minecraftforge/")
                .and_then(|name| name.strip_suffix(".json"))
                .is_some_and(|v| v == "index" || super::valid_id(v)),
            // 旧版 LiteLoader 只接受逐个固定的官方归档与 ASM 地址，不能开放整个构建服务器。
            _ if super::liteloader::allowed_url(url.as_str()) => true,
            Some(LIBRARIES) => url.path().ends_with(".jar") || url.path().ends_with(".jar.sha1"),
            Some(
                "meta.fabricmc.net"
                | "maven.fabricmc.net"
                | "meta.quiltmc.org"
                | "maven.quiltmc.org"
                | "files.minecraftforge.net"
                | "maven.minecraftforge.net"
                | "maven.neoforged.net",
            ) => true,
            _ => false,
        }
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Official,
    Mirror,
    Loader,
    LoaderRetry,
}

/// 错误页不会作为可执行文件写入。小文件使用短等待，大型文件只限制连续停顿时间。
async fn transfer(
    client: &Client,
    origin: &Url,
    source: Source,
    limit: u64,
    expected: Option<&str>,
    sink: &mut impl Write,
) -> Result<u64> {
    let large = limit >= 1024 * 1024;
    let wait = Duration::from_secs(match source {
        Source::Mirror => {
            if large {
                18
            } else {
                8
            }
        }
        Source::Official => {
            if large {
                35
            } else {
                15
            }
        }
        Source::Loader | Source::LoaderRetry => 30,
    });
    let mut url = match source {
        Source::Mirror => mirror_of(origin)?,
        _ => origin.clone(),
    };

    // 客户端禁用自动重定向。仅标准跳转状态可继续，加载器仓库甚至不接受同站跳转。
    let mut hops = 0;
    let mut response = loop {
        let mut request = client
            .get(url.clone())
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::CACHE_CONTROL, "no-store");
        if source == Source::LoaderRetry {
            request = request.version(reqwest::Version::HTTP_11);
        }
        let reply = timeout(wait, request.send())
            .await
            .context("等待下载连接超时。")?
            .map_err(reqwest::Error::without_url)?;
        if reply.status() == StatusCode::OK {
            break reply;
        }
        let status = reply.status().as_u16();
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Err(DownloadStatus(status).into());
        }
        ensure!(hops < 5, "下载重定向次数超限。");
        let location = reply
            .headers()
            .get(header::LOCATION)
            .context("分发地址为空。")?
            .to_str()?;
        let next = url.join(location)?;
        let allowed = match source {
            Source::Official => next.host_str() == origin.host_str() && official(&next),
            Source::Mirror => mirror_redirect(&next, origin, expected),
            _ => false,
        };
        ensure!(allowed, "分发节点不符合下载规则。");
        url = next;
        hops += 1;
    };

    // 有无 Content-Length 都要累计真实字节数，连分块响应也不能超过上限。
    ensure!(
        response.content_length().is_none_or(|n| n <= limit),
        "文件大小超过预期。"
    );
    let mut received = 0u64;
    let mut digest = expected.map(|_| Digest::new(160)).transpose()?;
    while let Some(chunk) = timeout(wait, response.chunk())
        .await
        .context("读取游戏文件超时。")?
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(
            chunk.len() as u64 <= limit - received,
            "下载内容超出预期大小。"
        );
        if let Some(hasher) = &mut digest {
            hasher.update(&chunk);
        }
        sink.write_all(&chunk).context("无法写入游戏文件。")?;
        received += chunk.len() as u64;
    }
    if let (Some(validator), Some(sha1)) = (digest, expected) {
        ensure!(validator.finish() == sha1, "游戏文件 SHA-1 校验失败。");
    }
    Ok(received)
}

/// 身份和长度都由安装计划固定，镜像无权改动。清单本身只有官方端点的应答可进入可信缓存。
pub(super) async fn mojang(
    client: &Client,
    url: &Url,
    mirror: bool,
    limit: u64,
    sha1: Option<&str>,
    sink: &mut impl Write,
) -> Result<u64> {
    ensure!(
        official(url) && sha1.is_none_or(valid_sha1),
        "游戏资源地址或摘要无效。"
    );
    let source = if mirror {
        Source::Mirror
    } else {
        Source::Official
    };
    transfer(client, url, source, limit, sha1, sink).await
}

/// 保留状态码以便区分临时网关故障和已下架版本，不显示上游的错误正文。
#[derive(Debug)]
struct DownloadStatus(u16);

impl std::fmt::Display for DownloadStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HTTP {}", self.0)
    }
}

impl std::error::Error for DownloadStatus {}

/// 仅在按游戏版本查询可用构建时，404 表示没有对应的加载器清单。
/// 安装阶段的 404 仍应作为文件缺失上报，不能退回原版继续安装。
pub(super) fn missing(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<DownloadStatus>()
        .is_some_and(|status| status.0 == 404)
}

fn transient(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<DownloadStatus>()
        .is_some_and(|status| matches!(status.0, 408 | 502 | 503 | 504))
        || error.is::<tokio::time::error::Elapsed>()
        || error
            .downcast_ref::<reqwest::Error>()
            .is_some_and(|e| e.is_connect() || e.is_timeout() || e.is_body())
}

/// 加载器元数据和官方安装器有单独的严格大小上限。仅临时网络故障重试一次，第二次使用 HTTP/1.1。
pub(super) async fn loader(client: &Client, address: &str, limit: u64) -> Result<Vec<u8>> {
    let url = Url::parse(address)?;
    ensure!(loader_url(&url) && limit > 0, "加载器仓库或文件大小无效。");
    let mut bytes = Vec::new();
    if let Err(error) = transfer(client, &url, Source::Loader, limit, None, &mut bytes).await {
        if !transient(&error) {
            return Err(error).with_context(|| format!("加载器下载失败，{address}。"));
        }
        sleep(Duration::from_millis(600)).await;
        bytes.clear();
        transfer(client, &url, Source::LoaderRetry, limit, None, &mut bytes)
            .await
            .with_context(|| format!("加载器下载失败，{address}。"))?;
    }
    ensure!(!bytes.is_empty(), "加载器返回空文件。");
    Ok(bytes)
}

/// Maven 仓库有的只返回散列，有的还附带文件名；只读取第一个完整的十六进制字段。
pub(super) async fn maven_sha1(client: &Client, address: &str) -> Result<String> {
    let bytes = loader(client, &format!("{address}.sha1"), 1024).await?;
    let hash = std::str::from_utf8(&bytes)?
        .split_ascii_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    ensure!(valid_sha1(&hash), "Maven 仓库未提供有效的 SHA-1 摘要。");
    Ok(hash)
}
