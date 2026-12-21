//! CurseForge 直连适配。目录优先从 MCIM 查询。若维护者在当前进程配置了官方密钥，
//! 官方接口可以补齐缺失条目和正文。镜像、同文件匹配、CDN 跳转均不接收密钥。
use super::{Failure, METADATA_LIMIT, address, bytes, mime, run, save, secure, status, transient};
use crate::{job::Job, packs::curse::File};
use anyhow::{Context, Result, ensure};
use percent_encoding::percent_decode_str;
use reqwest::{
    Client, RequestBuilder, Response,
    header::{self, HeaderValue},
};
use serde_json::Value;
use std::{path::Path, sync::LazyLock, time::Duration};
use url::Url;

const API: &str = "api.curseforge.com";
pub(super) const EDGE: &str = "edge.forgecdn.net";
const MIRROR: &str = "mod.mcimirror.top";

/// 仅在运行时读取，禁止将密钥拼在地址里或编入启动器。敏感请求头在调试输出中也会脱敏。
static KEY: LazyLock<Option<HeaderValue>> = LazyLock::new(|| {
    let raw = std::env::var("CURSEFORGE_API_KEY").ok()?;
    if raw.is_empty() {
        return None;
    }
    if raw.len() > 512 || !raw.bytes().all(|c| c.is_ascii_graphic()) {
        eprintln!("CurseForge 官方密钥格式无效，本次只使用 MCIM。");
        return None;
    }
    let mut value = HeaderValue::from_str(&raw).ok()?;
    value.set_sensitive(true);
    Some(value)
});

/// 仅在已有合法备用来源时缩短首个来源等待响应头的时间。实际下载仍按原有读超时完成，
/// 不会截断正在传输的大文件，也不会同时向两个站点发送同一请求。
async fn send(request: RequestBuilder, has_alternate: bool) -> Result<Response> {
    let response = request.send();
    let result = if has_alternate {
        tokio::time::timeout(Duration::from_secs(8), response)
            .await
            .map_err(|_| Failure {
                status: 408,
                after: None,
                temporary: true,
            })?
    } else {
        response.await
    };
    result.map_err(|error| Failure::from(error).into())
}

/// 起始 URL 必须由内置适配器按官方路径构造。查询参数已经经过 URL 编码，切换镜像时保持原值。
fn catalog(url: &Url, body: Option<&Value>, key: Option<&HeaderValue>, job: &Job) -> Result<Value> {
    let mut result = query(url, body, key, job);
    // 只重发目录的只读查询。存在合法官方备用接口时优先交给上层切换，避免两边叠加等待。
    if key.is_some() || KEY.is_none() {
        for _ in 0..crate::library::network::retries() {
            if !result.as_ref().is_err_and(transient) {
                break;
            }
            super::wait(job, Duration::from_millis(600))?;
            result = query(url, body, key, job);
        }
    }
    result
}

fn query(url: &Url, body: Option<&Value>, key: Option<&HeaderValue>, job: &Job) -> Result<Value> {
    ensure!(
        secure(url) && url.host_str() == Some(API) && url.path().starts_with("/v1/"),
        "CurseForge 目录地址无效。"
    );
    let mut target = url.clone();
    if key.is_none() {
        target.set_host(Some(MIRROR))?;
        target.set_path(&format!("/curseforge{}", url.path()));
    }
    // 客户端禁用自动重定向，带密钥的请求只能送达官方 API。POST 只用于批量查询数字编号。
    run(job, |client| async move {
        let mut request = match body {
            Some(payload) => client.post(target).json(payload),
            None => client.get(target),
        };
        if let Some(key) = key {
            request = request.header("x-api-key", key.clone());
        }
        let request = request
            .header(header::ACCEPT, "application/json")
            .header(header::CACHE_CONTROL, "no-store")
            .timeout(crate::library::network::bounded(Duration::from_secs(24)));
        // 未配置官方密钥时只有 MCIM 可用，保留完整的目录请求时限。
        let response = send(request, key.is_none() && KEY.is_some()).await?;
        status(&response)?;
        ensure!(
            mime(&response).eq_ignore_ascii_case("application/json"),
            "CurseForge 目录返回的类型无效。"
        );
        serde_json::from_slice(&bytes(response, METADATA_LIMIT, job).await?)
            .context("CurseForge 目录返回的 JSON 无效。")
    })
}

/// MCIM 尚无完整的作者正文接口。显式使用官方接口时，没有本地密钥就跳过请求。
pub(in crate::packs) fn official_api(
    url: &Url,
    body: Option<&Value>,
    job: &Job,
) -> Result<Option<Value>> {
    KEY.as_ref()
        .map(|key| catalog(url, body, Some(key), job))
        .transpose()
}

/// 原始页面保持来自同一服务，缺页、超时或批量漏项才尝试官方接口。明确的权限拒绝不能触发重试。
pub(in crate::packs) fn curse_api(url: &Url, body: Option<&Value>, job: &Job) -> Result<Value> {
    let mirror = catalog(url, body, None, job);
    job.check()?;
    let missing = match &mirror {
        Ok(reply) => {
            let wanted = body
                .and_then(|p| p.get("fileIds").or_else(|| p.get("modIds")))
                .and_then(Value::as_array)
                .map_or(1, Vec::len);
            reply["data"].is_null()
                || reply["data"]
                    .as_array()
                    .is_some_and(|rows| rows.len() < wanted)
        }
        Err(e) => {
            transient(e)
                || e.downcast_ref::<Failure>()
                    .is_some_and(|f| matches!(f.status, 404 | 500))
        }
    };
    if missing {
        // 不把不同来源的分页或权限混在一起。官方补查失败时，镜像原有的合法结果仍然可用。
        match official_api(url, body, job) {
            Ok(Some(reply)) => return Ok(reply),
            Ok(None) => {}
            Err(error) if mirror.as_ref().is_ok_and(|value| !value["data"].is_null()) => {
                job.check()?;
                eprintln!("CurseForge 官方补查失败，保留 MCIM 结果。{error:#}");
            }
            Err(error) => return Err(error.context("MCIM 和 CurseForge 官方目录均不可用。")),
        }
    }
    mirror.context("MCIM 目录查询失败。")
}

/// 只接受接口实际给出的文件地址。目录编号、文件名和摘要缺一不可，绝不拿文件号猜下载路径。
fn same_file(url: &Url, id: u64, name: &str) -> bool {
    if !secure(url) {
        return false;
    }
    let mut segments = url.path().split('/');
    let (Some(""), Some("files"), Some(a), Some(b), Some(leaf), None) = (
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
    ) else {
        return false;
    };
    // 路径最后一组数字会省略前导零。按数值比较，同时拒绝额外路径段和转义分隔符。
    if a.is_empty()
        || !(1..=3).contains(&b.len())
        || !a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit())
        || a.parse::<u64>().ok() != Some(id / 1000)
        || b.parse::<u64>().ok() != Some(id % 1000)
    {
        return false;
    }
    let Ok(actual) = percent_decode_str(leaf).decode_utf8() else {
        return false;
    };
    actual == name || actual == name.replace(' ', "+")
}

pub(in crate::packs) fn file_source(raw: &str, id: u64, name: &str) -> Option<Url> {
    let url = address(raw)?;
    (url.host_str() == Some(EDGE) && url.query().is_none() && same_file(&url, id, name))
        .then_some(url)
}

/// 无效重定向按远端文件不可用处理，允许进入同摘要匹配或本地补齐，不把地址和签名写入日志。
fn invalid_location() -> Failure {
    Failure {
        status: 302,
        after: None,
        temporary: false,
    }
}

async fn attachment(
    client: &Client,
    file: &File,
    source: &Url,
    key: Option<&HeaderValue>,
    offset: u64,
) -> Result<Response> {
    ensure!(
        source.host_str() == Some(EDGE)
            && source.query().is_none()
            && same_file(source, file.id, &file.name),
        "CurseForge 文件地址与选中版本不符。"
    );
    let mut url = source.clone();
    if key.is_none() {
        // 仅替换经过验证的 edge 域名。镜像负责选择节点，客户端不会自行拼接备用站的路径。
        url.set_host(Some(MIRROR))?;
    }
    for hop in 0..=4 {
        let mut request = super::partial::request(client.get(url.clone()), offset)
            .header(header::CACHE_CONTROL, "no-store");
        // 每一跳重新构造请求，既不转发上一次响应里的请求头，也不向 CDN 或 MCIM 发送官方密钥。
        if hop == 0
            && url.host_str() == Some(EDGE)
            && let Some(key) = key
        {
            request = request.header("x-api-key", key.clone());
        }
        // 仅持有官方授权的直连允许在暂时故障后切至 MCIM，拒绝授权和限流仍由原流程处理。
        let response = send(request, key.is_some()).await?;
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            if offset != 0 && response.status().as_u16() == 416 {
                return Ok(response);
            }
            if offset == 0 || response.status().as_u16() != 206 {
                status(&response)?;
            }
            let kind = mime(&response).to_ascii_lowercase();
            // 某些节点把错误页也标成 HTTP 200。作为来源不可用交给补齐流程，不能写进文件缓存。
            if kind.starts_with("text/") || kind.contains("json") || kind.contains("xml") {
                return Err(Failure {
                    status: 200,
                    after: None,
                    temporary: false,
                }
                .into());
            }
            return Ok(response);
        }
        // 仅跟随同一文件到受信任的文件站，禁止重定向到未经校验的主机或其它文件。
        let location = response
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty() && !s.contains('\\') && !s.contains(char::is_control))
            .ok_or_else(invalid_location)?;
        let next = url.join(location).map_err(|_| invalid_location())?;
        let host = next.host_str().unwrap_or_default();
        if !(host.ends_with(".forgecdn.net") || (key.is_none() && host.ends_with(".mcimirror.top")))
            || !same_file(&next, file.id, &file.name)
        {
            return Err(invalid_location().into());
        }
        url = next;
    }
    Err(invalid_location().into())
}

/// 同摘要附件只访问已核验的 Modrinth CDN。原站仍按官方授权或 MCIM 流程下载。
pub(in crate::packs) fn authorized(
    file: &File,
    alternate: Option<&Url>,
    destination: &Path,
    split: bool,
    has_fallback: bool,
    job: &Job,
    progress: impl FnMut(u64),
) -> Result<()> {
    run(job, |_| async move {
        let client = &super::file_client(file.size)?;
        let fetch = |offset| async move {
            let response = if let Some(url) = alternate {
                // Modrinth 备用附件只允许来自其公开 CDN，同样按原始 CurseForge 长度与 SHA-1 校验。
                ensure!(
                    secure(url)
                        && url.host_str() == Some("cdn.modrinth.com")
                        && url.path().starts_with("/data/")
                        && !url.path().ends_with('/'),
                    "同文件下载地址无效。"
                );
                let request = super::partial::request(client.get(url.clone()), offset);
                // 有可用原源时缩短等待首个响应的时间，持续传输的大文件不受总时长限制。
                send(request, has_fallback).await?
            } else {
                let source = file.download.as_ref().context("当前文件未获准自动下载。")?;
                match attachment(client, file, source, KEY.as_ref(), offset).await {
                    Err(error) if KEY.is_some() && transient(&error) => {
                        job.check()?;
                        attachment(client, file, source, None, offset).await?
                    }
                    result => result?,
                }
            };
            Ok(response)
        };
        save(
            split.then_some(client),
            fetch,
            destination,
            &file.sha1,
            file.size,
            job,
            progress,
        )
        .await
    })
}
