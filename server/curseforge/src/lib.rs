//! Cloudflare Workers 入口。目录、分发授权和文件转发各自独立计量，失败只暴露 HTTP 状态码。
mod contract;
mod relay;

use futures_util::{
    StreamExt,
    future::{Either, select},
};
use serde_json::{Value, json};
use std::{collections::HashSet, future::Future, time::Duration};
use worker::{
    AbortSignal, ByteStream, CacheMode, Context, Delay, Env, Fetch, Headers, Method, Request,
    RequestInit, RequestRedirect, Response, console_warn, event, web_sys,
};

#[derive(Clone, Copy, Debug)]
struct Failure(u16);
type Checked<T> = std::result::Result<T, Failure>;
impl From<worker::Error> for Failure {
    // 不将可能包含请求正文、凭据或上游链接的异常转换成可见字符串。
    fn from(_: worker::Error) -> Self {
        Self(502)
    }
}

fn reply(code: u16, value: Value) -> worker::Result<Response> {
    let response = Response::from_json(&value)?.with_status(code);
    response
        .headers()
        .set("Content-Type", "application/json; charset=utf-8")?;
    response
        .headers()
        .set("Cache-Control", "private, no-store")?;
    response
        .headers()
        .set("X-Content-Type-Options", "nosniff")?;
    if code == 429 {
        response.headers().set("Retry-After", "60")?;
    }
    Ok(response)
}

fn combine(client: &AbortSignal, task: &AbortSignal) -> AbortSignal {
    // 上游同时观察客户端断开和本次任务终止，文件传输另外按每个块计算空闲超时。
    let signals = js_sys::Array::new();
    signals.push(client.as_ref());
    signals.push(task.as_ref());
    web_sys::AbortSignal::any(&signals).into()
}

async fn constrain<T>(future: impl Future<Output = T>, seconds: u64) -> Checked<T> {
    match select(
        Box::pin(future),
        Box::pin(Delay::from(Duration::from_secs(seconds))),
    )
    .await
    {
        Either::Left((value, _)) => Ok(value),
        Either::Right(_) => Err(Failure(504)),
    }
}

async fn quota(env: &Env, name: &str, key: &str) -> Checked<()> {
    let limiter = env.rate_limiter(name).map_err(|_| Failure(503))?;
    if !limiter
        .limit(key.to_owned())
        .await
        .map_err(|_| Failure(503))?
        .success
    {
        return Err(Failure(429));
    }
    Ok(())
}

fn request() -> Checked<RequestInit> {
    // 只发送自己构造的请求头，客户端 IP、Cookie 和授权头均不得带到 CurseForge。
    let mut init = RequestInit::new();
    init.with_redirect(RequestRedirect::Manual)
        .with_cache(CacheMode::NoStore);
    init.headers.set(
        "User-Agent",
        "KoLauncher/0.1.0 (https://github.com/CatWhiteKo/KoLauncher; CurseForge)",
    )?;
    init.headers.set("Cache-Control", "no-store")?;
    Ok(init)
}

fn json_content(headers: &Headers) -> Checked<bool> {
    Ok(headers.get("content-type")?.is_some_and(|value| {
        value
            .split(';')
            .next()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
    }))
}

async fn read_json(
    mut stream: ByteStream,
    headers: &Headers,
    limit: usize,
    failure: u16,
) -> Checked<Value> {
    // 既核对声明长度，也限制分块累计读取量，防止压缩或分段响应绕过约束。
    let too_large = Failure(if failure == 400 { 413 } else { failure });
    if headers
        .get("content-length")?
        .is_some_and(|v| v.parse::<u64>().map_or(true, |n| n > limit as u64))
    {
        return Err(too_large);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| Failure(failure))?;
        if chunk.len() > limit - bytes.len() {
            return Err(too_large);
        }
        bytes.extend(chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| Failure(failure))
}

async fn lookup(
    op: &str,
    input: &Value,
    env: &Env,
    secret: &str,
    signal: &AbortSignal,
) -> Checked<Value> {
    let plan = contract::plan(op, input).ok_or(Failure(400))?;
    quota(env, "UPSTREAM_LIMIT", "curseforge-minecraft").await?;
    let mut init = request()?;
    init.headers.set("Accept", "application/json")?;
    init.headers.set("x-api-key", secret)?;
    if let Some(body) = &plan.body {
        init.headers.set("Content-Type", "application/json")?;
        init.with_method(Method::Post)
            .with_body(Some(body.to_string().into()));
    }
    // 只允许原始 API 返回的 JSON，重定向、鉴权错误和网页一律不透传。
    let req = Request::new_with_init(plan.url.as_str(), &init)?;
    let mut res = Fetch::Request(req).send_with_signal(signal).await?;
    match res.status_code() {
        200 if json_content(res.headers())? => (),
        401 | 403 => return Err(Failure(503)),
        code @ (400 | 404 | 429) => return Err(Failure(code)),
        _ => return Err(Failure(502)),
    }
    // 给正文的 JSON 转义预留空间，但不允许单条介绍耗用整页目录的内存。
    let limit = if matches!(op, "metadata" | "description") {
        4
    } else {
        16
    };
    let data = read_json(res.stream()?, res.headers(), limit * 1024 * 1024, 502).await?;
    contract::project_response(op, input, &plan, &data).ok_or(Failure(502))
}

async fn catalog(
    op: &str,
    input: Value,
    env: &Env,
    secret: &str,
    relay: bool,
    signal: &AbortSignal,
) -> Checked<Response> {
    let mut data = if op == "description" {
        // 两次请求共用客户端中断信号和总时限，分别消耗上游配额，不转发项目中的任意链接。
        let mut detail = lookup("metadata", &input, env, secret, signal).await?;
        detail["body"] = lookup(op, &input, env, secret, signal).await?;
        json!({"data":detail})
    } else {
        lookup(op, &input, env, secret, signal).await?
    };
    if matches!(op, "versions" | "files") {
        let files = data["data"].as_array_mut().ok_or(Failure(502))?;
        let ids: HashSet<_> = files
            .iter()
            .filter(|v| v["downloadUrl"].is_string())
            .filter_map(|v| contract::id(&v["modId"]))
            .collect();
        let mut allowed = HashSet::new();
        // 每次签发前独立核对官方项目的分发授权。无开关或无授权时仍可用摘要识别本地文件。
        if relay && !ids.is_empty() {
            let projects = lookup("projects", &json!({"modIds":ids}), env, secret, signal).await?;
            for row in projects["data"].as_array().ok_or(Failure(502))? {
                if row["allowModDistribution"] != false {
                    allowed.insert(contract::id(&row["id"]).ok_or(Failure(502))?);
                }
            }
        }
        relay::issue(files, &allowed, secret, js_sys::Date::now() as u64)?;
    }
    let result = data.to_string();
    if result.len() > 4 * 1024 * 1024 || result.contains(secret) {
        return Err(Failure(502));
    }
    Ok(reply(200, data)?)
}

async fn route(mut req: Request, env: &Env, signal: &AbortSignal) -> Checked<Response> {
    // 就绪检查只读绑定，不访问源站，也不向调用者揭示具体缺失哪项凭据。
    let secret = env
        .secret("CURSEFORGE_API_KEY")
        .map(|s| s.to_string())
        .unwrap_or_default();
    let relay = env
        .var("CF_FILE_RELAY")
        .is_ok_and(|s| s.to_string() == "true");
    let ready = (1..=512).contains(&secret.len())
        && secret.bytes().all(|b| b.is_ascii_graphic())
        && ["CLIENT_LIMIT", "UPSTREAM_LIMIT"]
            .iter()
            .all(|k| env.rate_limiter(k).is_ok())
        && (!relay
            || ["FILE_LIMIT", "CDN_LIMIT"]
                .iter()
                .all(|k| env.rate_limiter(k).is_ok()));
    let url = req.url().map_err(|_| Failure(400))?;
    if url.query().is_some() {
        return Err(Failure(404));
    }
    if url.path() == "/healthz" && req.method() == Method::Get {
        return Ok(reply(
            if ready { 200 } else { 503 },
            json!({"ready":ready,"fileRelay":ready && relay}),
        )?);
    }
    let op = url
        .path()
        .strip_prefix("/v1/curseforge/")
        .filter(|op| {
            matches!(
                *op,
                "search" | "versions" | "projects" | "files" | "description" | "download"
            )
        })
        .ok_or(Failure(404))?;
    if req.method() != Method::Post {
        return Err(Failure(405));
    }
    for name in ["origin", "authorization", "x-api-key"] {
        if req.headers().has(name)? {
            return Err(Failure(403));
        }
    }
    if !json_content(req.headers())? || req.headers().has("content-encoding")? {
        return Err(Failure(415));
    }
    let file = op == "download";
    if !ready || file && !relay {
        return Err(Failure(503));
    }
    let ip = req
        .headers()
        .get("cf-connecting-ip")?
        .unwrap_or_else(|| "unknown".into());
    quota(env, if file { "FILE_LIMIT" } else { "CLIENT_LIMIT" }, &ip).await?;
    let bytes = req.stream().map_err(|_| Failure(400))?;
    let input = constrain(read_json(bytes, req.headers(), 4096, 400), 18).await??;
    if file {
        return relay::download(env, &input, &secret, signal).await;
    }
    // 目录的 18 秒总时限跨越查询和可能发生的授权复核，超时会中断上游读取。
    let deadline: AbortSignal = web_sys::AbortSignal::timeout_with_u32(18_000).into();
    let result = catalog(op, input, env, &secret, relay, &combine(signal, &deadline)).await;
    if deadline.aborted() {
        Err(Failure(504))
    } else {
        result
    }
}

#[event(fetch)]
pub async fn fetch(req: Request, env: Env, _ctx: Context) -> worker::Result<Response> {
    let signal = req.signal();
    match route(req, &env, &signal).await {
        Ok(result) => Ok(result),
        Err(Failure(code)) => {
            let status = if signal.aborted() { 499 } else { code };
            if status >= 500 {
                console_warn!("CurseForge 服务请求失败，状态码 {}", status);
            }
            reply(status, json!({"error":status}))
        }
    }
}
