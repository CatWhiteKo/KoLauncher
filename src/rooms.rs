//! 公网房间只在用户主动创建或加入后初始化。每次重新生成端点身份，不发布到 DNS，
//! 不监听外网 TCP，也不把本机游戏地址、账号或邀请码保存到配置和日志。
mod invite;
mod minecraft;

use anyhow::{Context as _, Result, ensure};
use iroh::{
    Endpoint, EndpointAddr, RelayMode, Watcher,
    endpoint::{Connection, QuicTransportConfig, RecvStream, SendStream, presets},
};
use ring::hmac;
use std::{
    net::Ipv4Addr,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    io::{AsyncWriteExt, copy_bidirectional, join},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::{interval, timeout},
};

const ALPN: &[u8] = b"kolauncher/minecraft/1";
const WAIT: Duration = Duration::from_secs(25);
const AUTH: Duration = Duration::from_secs(10);
// 限制握手和并发转发数量，防止一个失效的客户端无限积压任务。
const MAX_PEERS: usize = 32;
const STREAMS: usize = 8;

pub(crate) fn t(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

/// 快速加入只接受当前会话创建的本机监听器。启动前的延迟登录不能复用已释放的端口。
#[derive(Clone)]
pub(crate) struct Local {
    port: u16,
    alive: Weak<()>,
}

impl Local {
    pub(crate) fn address(&self) -> Result<String> {
        ensure!(
            self.alive.upgrade().is_some(),
            "联机房间已断开，请重新加入。"
        );
        Ok(format!("127.0.0.1:{}", self.port))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Route {
    pub direct: bool,
    pub ms: u128,
}

fn route(conn: &Connection) -> Option<Route> {
    // 使用 iroh 的实际选路。存在直连候选不代表已切换到直连。
    conn.paths()
        .iter()
        .find(|p| p.is_selected())
        .map(|path| Route {
            direct: path.is_ip(),
            ms: path.rtt().as_millis(),
        })
}

pub(crate) enum Request {
    Host(u16),
    Join(String),
}

#[derive(Clone)]
pub(crate) enum State {
    Connecting,
    Hosting {
        code: Option<String>,
        version: String,
        peers: Vec<Option<Route>>,
    },
    Joined {
        local: Local,
        version: String,
        route: Option<Route>,
    },
    Failed(String),
}

/// UI 只读最新快照，不在每一帧堆积网络事件。句柄丢弃会立即通知后台关闭房间。
pub(crate) struct Session {
    updates: watch::Receiver<State>,
    _cancel: oneshot::Sender<()>,
}

impl Session {
    pub(crate) fn state(&self) -> State {
        // 后台意外退出时也要释放页面，不能一直显示上次的在线状态和失效邀请码。
        let state = self.updates.borrow().clone();
        if self.updates.has_changed().is_err() && !matches!(state, State::Failed(_)) {
            return State::Failed(
                t(
                    "联机会话已停止，请重新连接。",
                    "Room stopped. Please reconnect.",
                )
                .into(),
            );
        }
        state
    }

    pub(crate) fn start(ctx: &egui::Context, request: Request) -> Result<Self> {
        let (updates, rx) = watch::channel(State::Connecting);
        let (cancel, mut stop) = oneshot::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("ko-room".into())
            .spawn(move || {
                // 运行时只属于本次会话。离开房间会一起释放端口、所有转发任务和临时密钥。
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(anyhow::Error::from)
                    .and_then(|runtime| {
                        runtime.block_on(async {
                            let (target, server) = tokio::select! {
                                _ = &mut stop => return Ok(()),
                                prepared = prepare(request) => prepared?,
                            };
                            let endpoint = tokio::select! {
                                _ = &mut stop => return Ok(()),
                                bound = bind(server, RelayMode::Default) => bound?,
                            };
                            let result = tokio::select! {
                                biased;
                                _ = &mut stop => Ok(()),
                                result = run(&endpoint, target, &updates) => result,
                            };
                            // 主循环退出即停止接受新连接，给 QUIC 留出发送关闭通知的机会。
                            let _ = timeout(Duration::from_secs(2), endpoint.close()).await;
                            result
                        })
                    });
                if let Err(error) = result {
                    eprintln!("联机会话结束，{error:#}");
                    updates.send_replace(State::Failed(error.to_string()));
                }
                ctx.request_repaint();
            })?;
        Ok(Self {
            updates: rx,
            _cancel: cancel,
        })
    }
}

enum Target {
    Host(u16, String),
    Join(invite::Invite),
}

async fn prepare(request: Request) -> Result<(Target, bool)> {
    match request {
        Request::Host(port) => {
            // 未通过 Java 版状态检测就不联系中继。任何客户端都不能指定房主的目标端口。
            let version = minecraft::probe(port).await.context(t(
                "无法确认本机游戏端口，请检查世界已开放、服务端已就绪且支持状态查询。",
                "Check the local game port and ensure the server is ready with status queries enabled.",
            ))?;
            Ok((Target::Host(port, version), true))
        }
        Request::Join(code) => Ok((Target::Join(invite::parse(&code)?), false)),
    }
}

async fn bind(host: bool, mode: RelayMode) -> Result<Endpoint> {
    // Minimal 不注册公共 DNS 发布器。只由邀请码定位中继，连接后自动尝试直连。
    let transport = QuicTransportConfig::builder()
        .max_concurrent_bidi_streams((STREAMS as u32 + 1).into())
        .max_concurrent_uni_streams(0u32.into())
        .build();
    let mut builder = Endpoint::builder(presets::Minimal)
        .relay_mode(mode)
        .transport_config(transport);
    if host {
        builder = builder.alpns(vec![ALPN.to_vec()]);
    }
    Ok(builder
        .bind()
        .await
        .context(t("无法初始化 iroh 联机端点。", "Could not start iroh."))?)
}

async fn run(endpoint: &Endpoint, target: Target, updates: &watch::Sender<State>) -> Result<()> {
    match target {
        Target::Host(port, version) => {
            timeout(WAIT, endpoint.online()).await.context(t(
                "连接 iroh 公共中继超时，请检查网络后重试。",
                "Timed out connecting to the public iroh relays.",
            ))?;
            host(endpoint, port, &version, updates).await
        }
        Target::Join(invite) => {
            let (conn, version) = timeout(WAIT, connect(endpoint, invite))
                .await
                .context(t(
                    "加入超时，请确认房主在线并重新复制邀请码。",
                    "Timed out. Check the host and copy a fresh invite.",
                ))?
                .context(t(
                    "无法加入，请确认房间仍开放且邀请码有效。",
                    "Check that the room is open and the invitation is valid.",
                ))?;
            // 只有成功验证房间才在访客电脑上分配本机入口。
            guest(conn, version, updates).await
        }
    }
}

/// 首个双向流仅用于准入。证明绑定本次访客的临时公钥，其他端点不能复用这段证明。
async fn connect(endpoint: &Endpoint, invite: invite::Invite) -> Result<(Connection, String)> {
    let conn = endpoint.connect(invite.addr, ALPN).await?;
    let (mut tx, mut rx) = conn.open_bi().await?;
    let proof = hmac::sign(&invite.key, endpoint.id().as_bytes());
    tx.write_all(proof.as_ref()).await?;
    tx.finish()?;
    let reply = rx.read_to_end(256).await?;
    ensure!(reply.first() == Some(&1), "房主未接受本次邀请。");
    let version = std::str::from_utf8(&reply[1..])?;
    ensure!(
        version.chars().all(|c| !c.is_control()),
        "房间版本信息格式异常。"
    );
    Ok((conn, version.to_owned()))
}

async fn admit(conn: &Connection, key: &hmac::Key, version: &str) -> Result<()> {
    let (mut tx, mut rx) = conn.accept_bi().await?;
    let proof = rx.read_to_end(32).await?;
    hmac::verify(key, conn.remote_id().as_bytes(), &proof)
        .map_err(|_| anyhow::anyhow!("无效的房间凭证。"))?;
    let version: String = version
        .chars()
        .filter(|c| !c.is_control())
        .take(60)
        .collect();
    tx.write_all(&[1]).await?;
    tx.write_all(version.as_bytes()).await?;
    tx.finish()?;
    Ok(())
}

async fn host(
    endpoint: &Endpoint,
    port: u16,
    version: &str,
    updates: &watch::Sender<State>,
) -> Result<()> {
    let secret: [u8; 16] = rand::random();
    let key = invite::key(&secret);
    let (accepted, mut ready) = mpsc::channel::<Connection>(MAX_PEERS);
    let mut peers: Vec<Connection> = Vec::new();
    let mut tasks = JoinSet::new();
    let mut tick = interval(Duration::from_secs(1));
    let mut check = interval(Duration::from_secs(15));
    check.tick().await;
    let mut checking = JoinSet::new();
    let mut missed = 0;
    let mut relay = endpoint.home_relay_status();
    loop {
        tokio::select! {
            _ = tick.tick() => {
                // 中继切换时重新生成定位信息，不将失联的地址显示为可复制的邀请。
                let code = relay.get().into_iter().find(|status| status.is_connected())
                    .map(|status| invite::encode(endpoint.id(), &secret, status.url()));
                peers.retain(|conn| conn.close_reason().is_none());
                updates.send_replace(State::Hosting {
                    code, version: version.to_owned(), peers: peers.iter().map(route).collect(),
                });
            }
            Some(conn) = ready.recv() => peers.push(conn),
            incoming = endpoint.accept() => {
                let incoming = incoming.context("联机端点已关闭。")?;
                if tasks.len() >= MAX_PEERS {
                    incoming.refuse();
                    continue;
                }
                let key = key.clone();
                let version = version.to_owned();
                let accepted = accepted.clone();
                tasks.spawn(async move {
                    let conn = timeout(AUTH, async {
                        let conn = incoming.await?;
                        admit(&conn, &key, &version).await?;
                        Ok::<_, anyhow::Error>(conn)
                    }).await??;
                    accepted.send(conn.clone()).await?;
                    forward_peer(conn, port).await
                });
            }
            Some(result) = tasks.join_next() => report(result),
            // 手填端口也要跟随游戏关闭。探测独立执行，不阻塞已连接好友的数据流。
            _ = check.tick(), if checking.is_empty() => { checking.spawn(minecraft::probe(port)); }
            Some(result) = checking.join_next() => {
                if result?.is_ok() { missed = 0; } else { missed += 1; }
                ensure!(missed < 2, t("本机游戏已停止响应，房间已关闭。", "Local game stopped responding. Room closed."));
            }
        }
    }
}

/// 同一位好友会先查询服务器状态，再单独建立游戏连接。每条连接使用独立的 QUIC 双向流。
async fn forward_peer(conn: Connection, port: u16) -> Result<()> {
    let mut streams = JoinSet::new();
    loop {
        tokio::select! {
            _ = conn.closed() => return Ok(()),
            stream = conn.accept_bi(), if streams.len() < STREAMS => {
                let (tx, mut rx) = stream?;
                streams.spawn(async move {
                    // 只有收到受限的游戏握手后才访问原定的本机端口，访客不能改写目标。
                    let hello = timeout(AUTH, minecraft::handshake(&mut rx)).await??;
                    let mut socket = timeout(AUTH, TcpStream::connect((Ipv4Addr::LOCALHOST, port))).await??;
                    socket.write_all(&hello).await?;
                    bridge(socket, tx, rx).await
                });
            }
            Some(result) = streams.join_next() => report(result),
        }
    }
}

async fn bridge(mut socket: TcpStream, tx: SendStream, rx: RecvStream) -> Result<()> {
    socket.set_nodelay(true)?;
    let mut stream = join(rx, tx);
    copy_bidirectional(&mut socket, &mut stream).await?;
    Ok(())
}

fn report(result: std::result::Result<Result<()>, tokio::task::JoinError>) {
    if let Err(error) = result.map_err(anyhow::Error::from).and_then(|value| value) {
        eprintln!("联机连接结束，{error:#}");
    }
}

async fn guest(conn: Connection, version: String, updates: &watch::Sender<State>) -> Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let alive = Arc::new(());
    let local = Local {
        port: listener.local_addr()?.port(),
        alive: Arc::downgrade(&alive),
    };
    let mut streams = JoinSet::new();
    let mut tick = interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = conn.closed() => anyhow::bail!(t("与房主的连接已断开。", "Disconnected from the host.")),
            _ = tick.tick() => {
                updates.send_replace(State::Joined { local: local.clone(), version: version.clone(), route: route(&conn) });
            }
            result = listener.accept(), if streams.len() < STREAMS => {
                let (mut socket, _) = result?;
                let peer = conn.clone();
                streams.spawn(async move {
                    // 仅向已认证的房主转发本机游戏请求，忽略其它应用发来的数据。
                    let hello = timeout(AUTH, minecraft::handshake(&mut socket)).await??;
                    let (mut tx, rx) = peer.open_bi().await?;
                    tx.write_all(&hello).await?;
                    bridge(socket, tx, rx).await
                });
            }
            Some(result) = streams.join_next() => report(result),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    /// 模拟最小 Java 版状态查询。只回送虚构版本与随机 Ping，绝不接触真实玩家、服务器或存档。
    async fn game(listener: TcpListener) -> Result<()> {
        let (mut stream, _) = listener.accept().await?;
        minecraft::handshake(&mut stream).await?;
        let mut status = [0u8; 2];
        stream.read_exact(&mut status).await?;
        ensure!(status == [1, 0], "缺少状态查询。");
        let info = br#"{"version":{"name":"Test","protocol":767}}"#;
        stream
            .write_all(&[info.len() as u8 + 2, 0, info.len() as u8])
            .await?;
        stream.write_all(info).await?;
        let mut ping = [0; 10];
        stream.read_exact(&mut ping).await?;
        stream.write_all(&ping).await?;
        Ok(())
    }

    /// 离线验证真实 iroh 加密通道、无效邀请码、准入限制和两端的 Minecraft TCP 转发。
    #[tokio::test]
    async fn room_bridge() -> Result<()> {
        let server = bind(true, RelayMode::Disabled).await?;
        let client = bind(false, RelayMode::Disabled).await?;
        let relay = RelayMode::Default.relay_map().urls::<Vec<_>>().remove(0);
        let code = invite::encode(server.id(), &[7; 16], &relay);
        assert!(invite::parse(&code[..code.len() - 1]).is_err());
        let mut invitation = invite::parse(&code)?;
        ensure!(invitation.addr.id == server.id(), "邀请码目标错误。");
        // 测试只使用本机直连地址，替换邀请码中的中继定位信息，不查询公网。
        invitation.addr = server.addr();
        // 使用另一位访客和错误凭证验证拒绝路径。被拒的请求不能进入后续转发。
        let rejected = bind(false, RelayMode::Disabled).await?;
        let bad = invite::Invite {
            addr: server.addr(),
            key: invite::key(&[8; 16]),
        };
        timeout(AUTH, async {
            let (denied, result) = tokio::join!(
                async {
                    let conn = server.accept().await.context("未收到验证请求。")?.await?;
                    let denied = admit(&conn, &invite::key(&[7; 16]), "Test").await.is_err();
                    conn.close(0u32.into(), b"denied");
                    Ok::<_, anyhow::Error>(denied)
                },
                connect(&rejected, bad)
            );
            ensure!(denied? && result.is_err(), "错误凭证没有被拒绝。");
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let service = tokio::spawn(game(listener));
        let worker = tokio::spawn(async move {
            let conn = server.accept().await.context("未收到连接。")?.await?;
            admit(&conn, &invite::key(&[7; 16]), "Test").await?;
            forward_peer(conn, port).await
        });
        let (conn, version) = timeout(AUTH, connect(&client, invitation)).await??;
        ensure!(version == "Test", "房间握手失败。");
        let (updates, mut states) = watch::channel(State::Connecting);
        let bridge = tokio::spawn(async move { guest(conn, version, &updates).await });
        timeout(AUTH, states.changed()).await??;
        let State::Joined { local, .. } = states.borrow().clone() else {
            anyhow::bail!("未监听本机端口。")
        };
        assert_eq!(minecraft::probe(local.port).await?, "Test");
        service.await??;
        bridge.abort();
        let _ = bridge.await;
        ensure!(local.address().is_err(), "关闭后入口未失效。");
        client.close().await;
        worker.abort();
        Ok(())
    }

    /// 手动验证公共中继，默认测试不联网。邀请码仅在本进程两个端点间传递。
    #[tokio::test]
    #[ignore]
    async fn public_room() -> Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let server = bind(true, RelayMode::Default).await?;
        let client = bind(false, RelayMode::Default).await?;
        let (events, mut rx) = watch::channel(State::Connecting);
        let worker =
            tokio::spawn(
                async move { run(&server, Target::Host(port, "Test".into()), &events).await },
            );
        let code = timeout(WAIT + AUTH, async {
            loop {
                rx.changed().await?;
                if let State::Hosting {
                    code: Some(code), ..
                } = rx.borrow().clone()
                {
                    return Ok::<_, anyhow::Error>(code);
                }
            }
        })
        .await??;
        let service = tokio::spawn(game(listener));
        let (conn, version) = timeout(WAIT, connect(&client, invite::parse(&code)?)).await??;
        let (events, mut rx) = watch::channel(State::Connecting);
        let proxy = tokio::spawn(async move { guest(conn, version, &events).await });
        timeout(AUTH, rx.changed()).await??;
        let State::Joined { local, .. } = rx.borrow().clone() else {
            anyhow::bail!("未连接。")
        };
        assert_eq!(minecraft::probe(local.port).await?, "Test");
        service.await??;
        worker.abort();
        proxy.abort();
        client.close().await;
        Ok(())
    }
}
