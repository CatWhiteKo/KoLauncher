//! 短期下载授权和流式中继。客户端始终只能选择已核验的精确文件。
use crate::{
    Checked, Failure, constrain,
    contract::{self, MAX_FILE},
    quota, request,
};
use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{StreamExt, stream};
use hkdf::Hkdf;
use serde_json::{Value, json};
use sha2::Sha256;
use std::collections::HashSet;
use url::Url;
use worker::{AbortController, AbortSignal, ByteStream, Env, Fetch, Response};

const EDGE: &str = "edge.forgecdn.net";
const IDLE: u64 = 45;
const LIFETIME: u64 = 600_000;

fn file_url(raw: &str, previous: Option<&Url>) -> Option<Url> {
    // 第一跳只接受 API 给出的 edge 入口，后续跳转必须仍然是同一路径的官方镜像。
    if raw.contains(['#', '\\']) || raw.contains(char::is_control) {
        return None;
    }
    let url = if let Some(prev) = previous {
        prev.join(raw).ok()?
    } else {
        Url::parse(raw).ok()?
    };
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let parts: Vec<_> = url.path_segments()?.collect();
    if parts.len() != 4
        || !parts[0].eq_ignore_ascii_case("files")
        || parts[3].is_empty()
        || parts[1..3]
            .iter()
            .any(|s| s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()))
        || url.path().to_lowercase().contains("%2f")
        || url.path().to_lowercase().contains("%5c")
    {
        return None;
    }
    let host = url.host_str()?;
    let valid = if let Some(prev) = previous {
        contract::cdn(host) && prev.path() == url.path()
    } else {
        host == EDGE && url.query().is_none()
    };
    valid.then_some(url)
}

fn cipher(secret: &str) -> Checked<Aes256Gcm> {
    // 通过独立用途的 HKDF 派生票据密钥。更换项目密钥后旧票据自动失效。
    let mut key = [0u8; 32];
    Hkdf::<Sha256>::new(Some(b"KoLauncher/CurseForge"), secret.as_bytes())
        .expand(b"file-ticket-v1", &mut key)
        .map_err(|_| Failure(503))?;
    Ok(Aes256Gcm::new((&key).into()))
}

fn binding(project: u64, file: u64, sha1: &str, size: u64) -> Vec<u8> {
    // 把四项身份绑定到附加认证数据，任意一项被替换都会导致解密失败。
    json!([project, file, sha1, size]).to_string().into_bytes()
}

pub fn issue(files: &mut [Value], allowed: &HashSet<u64>, secret: &str, now: u64) -> Checked<()> {
    let key = cipher(secret)?;
    for item in files {
        // 先移除内部地址，再判断开关与授权。即使无法签发票据也绝不回传直链。
        let Some(address) = item
            .as_object_mut()
            .ok_or(Failure(502))?
            .remove("downloadUrl")
        else {
            continue;
        };
        let project = contract::id(&item["modId"]).ok_or(Failure(502))?;
        let raw = address.as_str().ok_or(Failure(502))?;
        if !allowed.contains(&project) || raw.contains(secret) || raw.len() > 2600 {
            continue;
        }
        let Some(url) = file_url(raw, None) else {
            continue;
        };
        let aad = binding(
            project,
            contract::id(&item["id"]).ok_or(Failure(502))?,
            item["hashes"][0]["value"].as_str().ok_or(Failure(502))?,
            item["fileLength"].as_u64().ok_or(Failure(502))?,
        );
        let mut iv = [0u8; 12];
        getrandom::getrandom(&mut iv).map_err(|_| Failure(503))?;
        let plain = json!([now + LIFETIME, url.as_str()]).to_string();
        let encrypted = key
            .encrypt(
                Nonce::from_slice(&iv),
                Payload {
                    msg: plain.as_bytes(),
                    aad: &aad,
                },
            )
            .map_err(|_| Failure(503))?;
        let mut bytes = iv.to_vec();
        bytes.extend(encrypted);
        item["downloadTicket"] = Value::String(URL_SAFE_NO_PAD.encode(bytes));
    }
    Ok(())
}

fn open(input: &Value, secret: &str, now: u64) -> Checked<(Url, u64)> {
    // 先验证字段集合、ASCII、大小上限，再解密；所有校验都在占用 CDN 配额前完成。
    let invalid = Failure(400);
    if input.as_object().ok_or(invalid)?.len() != 5 {
        return Err(invalid);
    }
    let project = contract::id(&input["projectId"]).ok_or(invalid)?;
    let file = contract::id(&input["fileId"]).ok_or(invalid)?;
    let size = input["size"]
        .as_u64()
        .filter(|n| (1..=MAX_FILE).contains(n))
        .ok_or(invalid)?;
    let hash = input["sha1"]
        .as_str()
        .filter(|s| {
            s.len() == 40
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        .ok_or(invalid)?;
    let ticket = input["ticket"]
        .as_str()
        .filter(|s| (64..=3600).contains(&s.len()))
        .ok_or(invalid)?;
    let bytes = URL_SAFE_NO_PAD.decode(ticket).map_err(|_| invalid)?;
    let (nonce, msg) = bytes.split_at(12);
    let aad = binding(project, file, hash, size);
    let plain = cipher(secret)?
        .decrypt(Nonce::from_slice(nonce), Payload { msg, aad: &aad })
        .map_err(|_| Failure(410))?;
    let (expires, address): (u64, String) =
        serde_json::from_slice(&plain).map_err(|_| Failure(410))?;
    if now >= expires {
        return Err(Failure(410));
    }
    Ok((file_url(&address, None).ok_or(Failure(403))?, size))
}

// 中断、客户端断开、非法长度或超时都会释放流状态并取消仍在进行的上游请求。
struct Transfer {
    controller: Option<AbortController>,
    stream: ByteStream,
    remaining: u64,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        if let Some(controller) = self.controller.take() {
            controller.abort()
        }
    }
}

fn stream_file(transfer: Transfer) -> Checked<Response> {
    let stream = stream::try_unfold(transfer, |mut state| async move {
        // 只在下游请求下一块时读取。每块单独计时，无需将整个文件装入 Wasm 内存。
        let error = || worker::Error::RustError("文件转发中断或长度异常。".into());
        let next = constrain(state.stream.next(), IDLE)
            .await
            .map_err(|_| error())?;
        match next {
            Some(Ok(chunk)) if chunk.len() as u64 <= state.remaining => {
                state.remaining -= chunk.len() as u64;
                Ok(Some((chunk, state)))
            }
            None if state.remaining == 0 => {
                drop(state.controller.take());
                Ok(None)
            }
            _ => Err(error()),
        }
    });
    let response = Response::from_stream(stream)?;
    response
        .headers()
        .set("Content-Type", "application/octet-stream")?;
    response
        .headers()
        .set("Cache-Control", "private, no-store, no-transform")?;
    response
        .headers()
        .set("X-Content-Type-Options", "nosniff")?;
    Ok(response)
}

pub async fn download(
    env: &Env,
    input: &Value,
    secret: &str,
    client: &AbortSignal,
) -> Checked<Response> {
    let (mut url, size) = open(input, secret, js_sys::Date::now() as u64)?;
    for _ in 0..=3 {
        quota(env, "CDN_LIMIT", "curseforge-download").await?;
        // 每一次跳转都使用全新头部。镜像只获得文件 URL，不获得项目凭据。
        let init = request()?;
        init.headers.set("Accept-Encoding", "identity")?;
        if url.host_str() == Some(EDGE) {
            init.headers.set("x-api-key", secret)?;
        }
        let req = worker::Request::new_with_init(url.as_str(), &init)?;
        let controller = AbortController::default();
        let signal = crate::combine(client, &controller.signal());
        let fetch = Fetch::Request(req);
        let result = constrain(fetch.send_with_signal(&signal), IDLE).await;
        let mut response = match result {
            Ok(response) => response?,
            Err(e) => {
                controller.abort();
                return Err(e);
            }
        };
        let headers = response.headers();
        let status = response.status_code();
        if status == 200 {
            let length = headers.get("content-length")?;
            let encoding = headers.get("content-encoding")?;
            let kind = headers
                .get("content-type")?
                .unwrap_or_default()
                .to_ascii_lowercase();
            if length.is_none_or(|n| n.parse::<u64>() == Ok(size))
                && encoding.is_none_or(|s| s == "identity")
                && !kind.starts_with("text/")
                && !kind.contains("json")
                && !kind.contains("xml")
            {
                return stream_file(Transfer {
                    controller: Some(controller),
                    stream: response.stream()?,
                    remaining: size,
                });
            }
        }
        controller.abort();
        match status {
            301 | 302 | 303 | 307 | 308 => {
                let next = headers
                    .get("location")?
                    .filter(|s| !s.is_empty() && !s.contains(secret))
                    .ok_or(Failure(502))?;
                url = file_url(&next, Some(&url)).ok_or(Failure(502))?;
            }
            401 => return Err(Failure(503)),
            403 | 404 | 429 => return Err(Failure(status)),
            _ => return Err(Failure(502)),
        }
    }
    Err(Failure(502))
}
