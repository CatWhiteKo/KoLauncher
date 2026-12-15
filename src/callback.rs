//! 微软桌面授权回调。每次授权单独绑定回环端口，关闭任务后旧地址立即失效。
use crate::job::Job;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::{
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    time::{Duration, Instant},
};

const LIMIT: usize = 16 * 1024;
struct Peer {
    stream: TcpStream,
    start: Instant,
    bytes: Vec<u8>,
}

pub struct Listener {
    sockets: Vec<TcpListener>,
    port: u16,
}

impl Listener {
    pub fn bind() -> Result<Self> {
        // IPv4 由操作系统分配随机端口，支持 IPv6 时一并接受使用 localhost 的浏览器回调。
        let ipv4 = TcpListener::bind(("127.0.0.1", 0))
            .context("无法启动浏览器回调，请改用设备码登录。")?;
        let port = ipv4.local_addr()?.port();
        let mut sockets = vec![ipv4];
        if let Ok(ipv6) = TcpListener::bind(("::1", port)) {
            sockets.push(ipv6);
        }
        for socket in &sockets {
            socket.set_nonblocking(true)?;
        }
        Ok(Self { sockets, port })
    }

    pub fn redirect(&self) -> String {
        format!("http://localhost:{}/", self.port)
    }

    pub fn wait(self, expected: &str, job: &Job) -> Result<String> {
        // 浏览器可能预连多个空套接字。逐个非阻塞读取，任一空连接都不能阻塞有效授权。
        let mut peers = Vec::<Peer>::new();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(600) {
            job.check()?;
            for socket in &self.sockets {
                match socket.accept() {
                    Ok((stream, addr)) if addr.ip().is_loopback() && peers.len() < 8 => {
                        stream.set_nonblocking(true)?;
                        peers.push(Peer {
                            stream,
                            start: Instant::now(),
                            bytes: Vec::new(),
                        });
                    }
                    Ok(_) => (),
                    Err(error) if error.kind() == ErrorKind::WouldBlock => (),
                    Err(error) => return Err(error.into()),
                }
            }
            let mut chunk = [0u8; 4096];
            for i in (0..peers.len()).rev() {
                let peer = &mut peers[i];
                if peer.start.elapsed() < Duration::from_secs(5) {
                    match peer.stream.read(&mut chunk) {
                        Ok(n) if n > 0 && peer.bytes.len() + n <= LIMIT => {
                            peer.bytes.extend_from_slice(&chunk[..n]);
                            if !peer.bytes.windows(4).any(|part| part == b"\r\n\r\n") {
                                continue;
                            }
                            if let Some(outcome) = parse(&peer.bytes, self.port, expected) {
                                // 正确的 state 只能消费一次。先关闭监听，再安全地发送无票据的固定页面。
                                drop(self);
                                job.check()?;
                                let _ = reply(&mut peer.stream, outcome.is_ok());
                                return outcome;
                            }
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => continue,
                        _ => (),
                    }
                }
                peers.swap_remove(i);
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        bail!("浏览器登录等待超时，请重新登录或使用设备码。")
    }
}

fn parse(bytes: &[u8], port: u16, expected: &str) -> Option<Result<String>> {
    // 只接受单个根路径 GET，不允许正文、重复 Host、折行或额外消息。
    let request = std::str::from_utf8(bytes).ok()?.strip_suffix("\r\n\r\n")?;
    let mut lines = request.split("\r\n");
    let mut first = lines.next()?.split(' ');
    if first.next()? != "GET" {
        return None;
    }
    let query = first.next()?.strip_prefix("/?")?;
    if !matches!(first.next()?, "HTTP/1.0" | "HTTP/1.1")
        || first.next().is_some()
        || query.contains('#')
        || !query.bytes().all(|b| b.is_ascii_graphic())
    {
        return None;
    }
    let mut seen = false;
    for (i, header) in lines.enumerate() {
        let (key, value) = header.split_once(':')?;
        if i >= 127
            || key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || value.contains(['\r', '\n', '\0'])
        {
            return None;
        }
        match key.to_ascii_lowercase().as_str() {
            "transfer-encoding" | "content-length" => return None,
            "host"
                if seen
                    || !value
                        .trim()
                        .eq_ignore_ascii_case(&format!("localhost:{port}")) =>
            {
                return None;
            }
            "host" => seen = true,
            _ => (),
        }
    }
    // 畸形转义、重复参数与同时携带 code/error 的响应都不能消耗当前授权。
    if !seen
        || expected.is_empty()
        || query.match_indices('%').any(|(i, _)| {
            !query
                .as_bytes()
                .get(i + 1..i + 3)
                .is_some_and(|s| s.iter().all(u8::is_ascii_hexdigit))
        })
    {
        return None;
    }
    let mut state = false;
    let mut result = None;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "state" if !state && value == expected => state = true,
            "code"
                if result.is_none()
                    && !value.is_empty()
                    && value.bytes().all(|b| b.is_ascii_graphic()) =>
            {
                result = Some(Ok(value.into_owned()))
            }
            "error"
                if result.is_none()
                    && matches!(
                        value.as_ref(),
                        "access_denied"
                            | "authorization_declined"
                            | "invalid_request"
                            | "unauthorized_client"
                            | "invalid_client"
                            | "unsupported_response_type"
                            | "invalid_scope"
                            | "server_error"
                            | "temporarily_unavailable"
                            | "interaction_required"
                            | "login_required"
                            | "account_selection_required"
                            | "consent_required"
                    ) =>
            {
                result = Some(Err(anyhow::anyhow!("微软授权未完成，请重新登录。")))
            }
            "state" | "code" | "error" => return None,
            _ => (),
        }
    }
    if state { result } else { None }
}

fn reply(peer: &mut TcpStream, success: bool) -> Result<()> {
    // 清除地址栏中的临时授权信息，页面不请求任何第三方资源。
    let script = "history.replaceState(null,'','/');";
    let hash = STANDARD.encode(Sha256::digest(script));
    let message = if success {
        "已收到微软授权"
    } else {
        "授权未完成"
    };
    let html = format!(
        r#"<!doctype html><html lang="zh-CN"><meta charset="utf-8"><title>KoLauncher</title>
<script>{script}</script><style>body{{display:grid;place-content:center;min-height:100vh;margin:0;background:#101e27;color:#edf4f5;text-align:center;font:16px system-ui}}b{{color:#ffcd82}}</style>
<main><b>KoLauncher</b><h1>{message}</h1><p>可以关闭此页，返回启动器查看结果。</p></main></html>"#
    );
    peer.set_nonblocking(false)?;
    peer.set_write_timeout(Some(Duration::from_secs(2)))?;
    ensure!(peer.peer_addr()?.ip().is_loopback(), "回调地址无效。");
    write!(
        peer,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'; style-src 'unsafe-inline'; script-src 'sha256-{hash}'\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{html}",
        html.len()
    )?;
    Ok(())
}
