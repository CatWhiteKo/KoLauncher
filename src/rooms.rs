//! 公网房间只在用户主动创建或加入后初始化。每次重新生成端点身份，不发布到 DNS，
//! 不监听外网 TCP，也不把本机游戏地址、账号或邀请码保存到配置和日志。
mod invite;
mod access;
mod minecraft;
pub(crate) use access::{Command, Guests, MAX_INVITES, Ticket};

use crate::packs::room::Manifest;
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
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional, join},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::{interval, timeout},
};

// 第二版在独立准入流上等待审批并推送可撤回的环境快照，不将控制消息混进游戏握手。
const ALPN: &[u8] = b"kolauncher/minecraft/2";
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
    Waiting(String),
    Hosting {
        version: String,
        guests: Arc<Guests>,
    },
    Joined {
        local: Local,
        version: String,
        route: Option<Route>,
        manifest: Option<Arc<Manifest>>,
    },
    Failed(String),
}

/// UI 只读最新快照，不在每一帧堆积网络事件。句柄丢弃会立即通知后台关闭房间。
pub(crate) struct Session {
    updates: watch::Receiver<State>,
    commands: mpsc::Sender<Command>,
    _cancel: oneshot::Sender<()>,
}

impl Session {
    /// 操作只发往创建本房间的线程；队列背压时告知界面，不能把尚未执行的操作画成成功。
    pub(crate) fn send(&self, command: Command) -> Result<()> {
        self.commands.try_send(command).map_err(|_| anyhow::anyhow!(t(
            "房间已结束或操作过于频繁，请重试。",
            "Room closed or busy. Please retry."
        )))
    }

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
        let (commands, control) = mpsc::channel(MAX_PEERS);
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
                                result = run(&endpoint, target, &updates, control) => result,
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
            commands,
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

async fn run(
    endpoint: &Endpoint,
    target: Target,
    updates: &watch::Sender<State>,
    control: mpsc::Receiver<Command>,
) -> Result<()> {
    match target {
        Target::Host(port, version) => {
            timeout(WAIT, endpoint.online()).await.context(t(
                "连接 iroh 公共中继超时，请检查网络后重试。",
                "Timed out connecting to the public iroh relays.",
            ))?;
            host(endpoint, port, &version, updates, control).await
        }
        Target::Join(invite) => {
            let (conn, version, channel) = connect(endpoint, invite, updates).await?;
            // 只有成功验证房间才在访客电脑上分配本机入口。
            guest(conn, version, channel, updates).await
        }
    }
}

/// 首个双向流仅用于准入。证明绑定本次访客的临时公钥，其他端点不能复用这段证明。
async fn connect(
    endpoint: &Endpoint,
    invite: invite::Invite,
    updates: &watch::Sender<State>,
) -> Result<(Connection, String, RecvStream)> {
    // 只给正常建连和第一次响应使用短超时。只有已经验证了凭证的请求才能进入审批等待。
    let (conn, mut rx, mut status) = timeout(WAIT, async {
        let conn = endpoint.connect(invite.addr, ALPN).await?;
        let (mut tx, mut rx) = conn.open_bi().await?;
        let proof = hmac::sign(&invite.key, endpoint.id().as_bytes());
        tx.write_all(proof.as_ref()).await?;
        tx.finish()?;
        let status = rx.read_u8().await?;
        Ok::<_, anyhow::Error>((conn, rx, status))
    })
    .await
    .context(t("连接房主超时。", "Host connection timed out."))?
    .context(t("无法加入，请检查房主和邀请码。", "Check the host and invite code."))?;
    if status == access::PENDING {
        updates.send_replace(State::Waiting(access::label(endpoint.id().as_bytes())));
        status = timeout(access::REVIEW + AUTH, rx.read_u8())
            .await
            .context(t("房主审批超时。", "Approval timed out."))?
            .context(t("房主未批准此次连接。", "The host did not approve this connection."))?;
    }
    ensure!(
        status == access::ACCEPTED,
        t("邀请已失效或房主拒绝了请求。", "Invite expired or request declined.")
    );
    // 版本标签和后续环境只供展示、比较。先限制字节长度，再验证文本，不从中解析命令或 URL。
    let version = timeout(AUTH, async {
        let count = rx.read_u8().await?;
        let mut bytes = vec![0; count as usize];
        rx.read_exact(&mut bytes).await?;
        let version = String::from_utf8(bytes)?;
        ensure!(!version.trim().is_empty() && !version.contains(char::is_control), "房间版本无效。");
        Ok::<_, anyhow::Error>(version)
    })
    .await??;
    Ok((conn, version, rx))
}

/// 准入流在游戏转发期间保持打开。撤回分享时发送空帧，后续新访客也不再获得旧清单。
async fn serve_peer(
    conn: Connection,
    port: u16,
    version: String,
    requests: mpsc::Sender<access::Attempt>,
    environment: watch::Receiver<Option<Arc<Vec<u8>>>>,
) -> Result<()> {
    let mut tx = access::admit(&conn, requests).await?;
    let label: String = version.chars().filter(|ch| !ch.is_control()).take(60).collect();
    timeout(AUTH, async {
        tx.write_all(&[access::ACCEPTED, label.len() as u8]).await?;
        tx.write_all(label.as_bytes()).await?;
        Ok::<_, anyhow::Error>(())
    }).await??;
    tokio::select! {
        result = forward_peer(conn, port) => result,
        result = send_environment(tx, environment) => result,
    }
}

async fn send_environment(
    mut tx: SendStream,
    mut environment: watch::Receiver<Option<Arc<Vec<u8>>>>,
) -> Result<()> {
    loop {
        // 只在内容改变时写流，慢读者不会阻塞审批、其它访客或游戏转发。
        let bytes = environment.borrow_and_update().clone();
        let body = bytes.as_deref().map_or(&[][..], Vec::as_slice);
        timeout(AUTH, async {
            tx.write_all(&(body.len() as u32).to_be_bytes()).await?;
            tx.write_all(body).await?;
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        environment.changed().await?;
    }
}

async fn host(
    endpoint: &Endpoint,
    port: u16,
    version: &str,
    updates: &watch::Sender<State>,
    mut control: mpsc::Receiver<Command>,
) -> Result<()> {
    // 凭证、待审批请求和活动连接均由这个循环串行修改，不让并发验证重复消费一次性邀请。
    let mut gate = access::Gate::new();
    let (requests, mut attempts) = mpsc::channel(MAX_PEERS);
    let mut tasks = JoinSet::new();
    let mut tick = interval(Duration::from_secs(1));
    let mut check = interval(Duration::from_secs(15));
    check.tick().await;
    let mut checking = JoinSet::new();
    let mut missed = 0;
    let mut relay = endpoint.home_relay_status();
    loop {
        gate.expire();
        // 只按最新中继地址编码邀请，重连不重置已消费的邀请，也不丢弃已批准的会话。
        let guests = relay.get().into_iter().find(|status| status.is_connected())
            .map_or_else(|| gate.snapshot(endpoint, None), |status| gate.snapshot(endpoint, Some(status.url())));
        updates.send_replace(State::Hosting { version: version.to_owned(), guests: Arc::new(guests) });
        tokio::select! {
            _ = tick.tick() => (),
            Some(command) = control.recv() => gate.apply(command),
            Some(attempt) = attempts.recv() => gate.request(attempt),
            incoming = endpoint.accept() => {
                let incoming = incoming.context("联机端点已关闭。")?;
                if tasks.len() >= MAX_PEERS {
                    incoming.refuse();
                    continue;
                }
                let requests = requests.clone();
                let version = version.to_owned();
                let environment = gate.subscribe();
                tasks.spawn(async move {
                    let conn = timeout(AUTH, async { incoming.await }).await??;
                    let result = serve_peer(conn.clone(), port, version, requests, environment).await;
                    // 任意失败都显式关闭，不能因为管理列表还持有句柄就留下无效访客。
                    conn.close(0u32.into(), b"ended");
                    result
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

/// 每一帧都有独立的长度上限。没有提供清单时使用零长度，绝不把未知当作纯原版。
async fn read_environment(rx: &mut RecvStream) -> Result<Option<Arc<Manifest>>> {
    let size = rx.read_u32().await? as usize;
    if size == 0 {
        return Ok(None);
    }
    ensure!(size <= Manifest::LIMIT, "房间清单过大。");
    let mut bytes = vec![0; size];
    timeout(AUTH, rx.read_exact(&mut bytes)).await??;
    // 可选清单无法解析时只撤下比较和补齐能力；已越界或截断的帧仍必须终止连接。
    match Manifest::decode(&bytes) {
        Ok(value) => Ok(Some(Arc::new(value))),
        Err(error) => {
            eprintln!("忽略无法核验的联机环境，{error:#}");
            Ok(None)
        }
    }
}

async fn next_environment(mut channel: RecvStream, first: bool) -> (Result<Option<Arc<Manifest>>>, RecvStream) {
    // 限制远端主动刷新频率，避免连续推送大帧占满当前线程。
    if !first {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let result = read_environment(&mut channel).await;
    (result, channel)
}

async fn guest(
    conn: Connection,
    version: String,
    channel: RecvStream,
    updates: &watch::Sender<State>,
) -> Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let alive = Arc::new(());
    let local = Local {
        port: listener.local_addr()?.port(),
        alive: Arc::downgrade(&alive),
    };
    let mut streams = JoinSet::new();
    let mut tick = interval(Duration::from_secs(1));
    let mut manifest = None;
    // 读取独立于 TCP 接入与选路刷新。固定同一个 future，避免 select 取消半帧造成错位。
    let mut reading = Box::pin(next_environment(channel, true));
    loop {
        tokio::select! {
            _ = conn.closed() => anyhow::bail!(t("与房主的连接已断开。", "Disconnected from the host.")),
            (result, channel) = &mut reading => {
                manifest = result?;
                tick.reset_immediately();
                reading = Box::pin(next_environment(channel, false));
            }
            _ = tick.tick() => {
                updates.send_replace(State::Joined {
                    local: local.clone(), version: version.clone(),
                    route: route(&conn), manifest: manifest.clone(),
                });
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
        let mut gate = access::Gate::new();
        let code = gate.snapshot(&server, Some(&relay)).invites[0].code.clone().unwrap();
        let (events, states) = watch::channel(State::Connecting);
        let (requests, mut incoming) = mpsc::channel(MAX_PEERS);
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
                    let (result, ()) = tokio::join!(access::admit(&conn, requests.clone()), async {
                        gate.request(incoming.recv().await.unwrap());
                    });
                    conn.close(0u32.into(), b"denied");
                    Ok::<_, anyhow::Error>(result.is_err())
                },
                connect(&rejected, bad, &events)
            );
            ensure!(denied? && result.is_err(), "错误凭证没有被拒绝。");
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let service = tokio::spawn(game(listener));
        // 真正的访客必须收到待审状态；核对码一致后才放行，验证审批与转发使用同一条连接。
        gate.apply(Command::Approval(true));
        let mut pending = states.clone();
        let (remove, removed) = oneshot::channel::<()>();
        let worker = tokio::spawn(async move {
            let conn = server.accept().await.context("未收到连接。")?.await?;
            let mut forward = Box::pin(serve_peer(conn, port, "Test".into(), requests, gate.subscribe()));
            tokio::select! {
                result = &mut forward => return result,
                attempt = incoming.recv() => gate.request(attempt.unwrap()),
            }
            tokio::select! {
                result = &mut forward => return result,
                changed = pending.changed() => changed?,
            }
            let guests = gate.snapshot(&server, None);
            let peer = &guests.peers[0];
            assert!(matches!(&*pending.borrow(), State::Waiting(code) if *code == peer.label));
            gate.apply(Command::Decide(peer.id, true));
            // 放行后才发送共享快照。访客接收它时，原有控制流和游戏流仍然独立。
            gate.apply(Command::Share(Some(Arc::new(Manifest {
                mc: "1.20.1".into(), loader: String::new(), build: String::new(), mods: Vec::new(),
            }))));
            tokio::select! {
                result = &mut forward => return result,
                signal = removed => signal?,
            }
            gate.apply(Command::Disconnect(peer.id));
            let result = forward.await;
            server.close().await;
            result
        });
        let (conn, version, channel) = timeout(AUTH, connect(&client, invitation, &events)).await??;
        ensure!(version == "Test", "房间握手失败。");
        let (updates, mut states) = watch::channel(State::Connecting);
        let bridge = tokio::spawn(async move { guest(conn, version, channel, &updates).await });
        let _ = timeout(AUTH, states.wait_for(|state| {
            matches!(state, State::Joined { manifest: Some(value), .. } if value.mc == "1.20.1")
        })).await??;
        let State::Joined { local, .. } = states.borrow().clone() else {
            anyhow::bail!("未监听本机端口。")
        };
        assert_eq!(minecraft::probe(local.port).await?, "Test");
        service.await??;
        // 由房主实际移除受试访客，不能用中止访客任务代替验证网络断开。
        assert!(remove.send(()).is_ok());
        assert!(timeout(AUTH, bridge).await??.is_err());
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
        let (_commands, control) = mpsc::channel(MAX_PEERS);
        let worker =
            tokio::spawn(
                async move { run(&server, Target::Host(port, "Test".into()), &events, control).await },
            );
        let code = timeout(WAIT + AUTH, async {
            loop {
                rx.changed().await?;
                if let State::Hosting { guests, .. } = rx.borrow().clone()
                    && let Some(code) = &guests.invites[0].code
                {
                    return Ok::<_, anyhow::Error>(code.clone());
                }
            }
        })
        .await??;
        let service = tokio::spawn(game(listener));
        let (events, mut rx) = watch::channel(State::Connecting);
        let (conn, version, channel) = timeout(WAIT, connect(&client, invite::parse(&code)?, &events)).await??;
        let proxy = tokio::spawn(async move { guest(conn, version, channel, &events).await });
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
