//! Java 版局域网世界。仅在发现视图可见时接收组播，不发送探测包、不查询状态、不解析域名。
mod view;

use super::*;
use std::{
    collections::HashMap,
    io::ErrorKind,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

// 游戏约每 1.5 秒广播一次。允许漏收几轮，短时丢包不会让条目反复消失。
const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 2, 60);
const PORT: u16 = 4445;
const LIFETIME: Duration = Duration::from_secs(8);
const INTERVAL: Duration = Duration::from_millis(250);
const MAX_PACKET: usize = 1024;
const MAX_WORLDS: usize = 128;

/// 私有字段保证只有本模块能创建临时目标。启动流程拿到的值不含标题、域名或可编辑字符串。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Target(SocketAddrV4);

impl Target {
    fn valid(self) -> bool {
        // 仅接受 IPv4 私网和链路本地单播，排除公网、回环、未指定地址、组播及零端口。
        let host = self.0.ip();
        (host.is_private() || host.is_link_local()) && self.0.port() != 0
    }

    pub(in crate::settings::saves) fn argument(self) -> Result<String> {
        // 登录或准备游戏后再次检查数值地址，绝不把报文中的任意文本作为启动参数。
        ensure!(self.valid(), "局域网主机或端口无效，请重新发现。");
        Ok(self.0.to_string())
    }
}

struct World {
    target: Target,
    title: String,
    seen: Instant,
}

/// 报文必须完整匹配一个 MOTD 和一个十进制端口。源 UDP 端口与游戏端口无关。
fn announcement(sender: SocketAddr, packet: &[u8], seen: Instant) -> Option<World> {
    let SocketAddr::V4(source) = sender else {
        return None;
    };
    let text = std::str::from_utf8(packet).ok()?;
    let (motd, port) = text
        .strip_prefix("[MOTD]")?
        .strip_suffix("[/AD]")?
        .split_once("[/MOTD][AD]")?;
    if !(1..=5).contains(&port.len()) || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // 主机只能取内核返回的发送方。即使名称里写入其他 IP，也不能覆盖真实目标。
    let target = Target(SocketAddrV4::new(*source.ip(), port.parse().ok()?));
    if !target.valid()
        || ["[MOTD]", "[/MOTD]", "[AD]", "[/AD]"]
            .iter()
            .any(|tag| motd.contains(*tag))
    {
        return None;
    }
    // 隔离游戏格式码、控制符、换行与双向覆盖字符，限制可见名称长度。标题仅作为纯文本。
    let mut chars = motd.chars();
    let mut title = String::new();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
        } else if !c.is_control()
            && !matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        {
            title.push(c);
        }
    }
    let mut title: String = title.trim().chars().take(64).collect();
    if title.is_empty() {
        title.push_str("局域网世界");
    }
    Some(World {
        target,
        title,
        seen,
    })
}

fn listen() -> Result<UdpSocket> {
    // 只绑定本机接收端并加入游戏组播组。任何一步失败都会释放之前创建的套接字。
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT))
        .context("无法监听 UDP 4445，请检查端口占用。")?;
    socket
        .set_nonblocking(true)
        .context("无法启用非阻塞接收。")?;
    socket
        .join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED)
        .context("无法加入局域网组播，请检查网络连接。")?;
    Ok(socket)
}

struct Session {
    viewport: ViewportId,
    pass: u64,
    socket: Option<UdpSocket>,
    error: String,
    polled: Option<Instant>,
    worlds: Vec<World>,
    // 只为本次打开建立地址索引，值为已保存条目的位置和隐藏标记，不另外持久化。
    saved: HashMap<SocketAddrV4, (usize, bool)>,
}

impl Session {
    fn index(&mut self, list: Option<&List>) {
        self.saved.clear();
        let Some(list) = list else { return };
        for (index, row) in list.entries.iter().enumerate() {
            // 只比较数值地址。未指定端口按游戏规则处理，绝不为去重发起 DNS 请求。
            let raw = row.address.trim();
            let Ok(address) = raw.parse::<SocketAddrV4>().or_else(|_| {
                raw.parse::<Ipv4Addr>()
                    .map(|ip| SocketAddrV4::new(ip, 25565))
            }) else {
                continue;
            };
            // 同一端点已有可见条目时，避免再把隐藏记录恢复成第二条。
            if !row.hidden || !self.saved.contains_key(&address) {
                self.saved.insert(address, (index, row.hidden));
            }
        }
    }

    fn restart(&mut self) {
        // 先关闭旧端口再绑定，刷新时丢弃旧队列和所有过期结果，不沿用上一张网卡的广播。
        self.socket = None;
        self.polled = None;
        self.worlds.clear();
        self.error.clear();
        match listen() {
            Ok(socket) => self.socket = Some(socket),
            Err(err) => self.fail(err),
        }
    }

    fn fail(&mut self, err: anyhow::Error) {
        self.socket = None;
        self.worlds.clear();
        self.error = format!("{err:#}");
        eprintln!("局域网发现失败，{}", self.error);
    }

    fn poll(&mut self, ctx: &Context) -> Result<()> {
        if self.socket.is_none() {
            return Ok(());
        }
        let now = Instant::now();
        // 每次绘制都先淘汰失效项。系统挂起或窗口长期未绘制后，不能把积压旧包当作新公告。
        self.worlds
            .retain(|world| now.duration_since(world.seen) < LIFETIME);
        if let Some(last) = self.polled {
            let elapsed = now.duration_since(last);
            if elapsed < INTERVAL {
                ctx.request_repaint_after(INTERVAL - elapsed);
                return Ok(());
            }
            if elapsed >= LIFETIME {
                self.restart();
            }
        }
        let Some(socket) = &self.socket else {
            return Ok(());
        };
        self.polled = Some(now);
        ctx.request_repaint_after(INTERVAL);
        // 非阻塞且每轮限量，即使同一网络出现大量无效数据也不会一直占用 UI 线程。
        // 多留一个字节，能识别系统按缓冲区大小截断的超长报文。
        let mut packet = [0u8; MAX_PACKET + 1];
        for _ in 0..64 {
            let (size, sender) = match socket.recv_from(&mut packet) {
                Ok(pair) => pair,
                Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                // Windows 截断超长数据报时返回 WSAEMSGSIZE；忽略这一包即可继续接收。
                #[cfg(windows)]
                Err(err) if err.raw_os_error() == Some(10040) => continue,
                Err(err) => return Err(err).context("接收局域网公告失败，请刷新重试。"),
            };
            if size > MAX_PACKET {
                continue;
            }
            let Some(world) = announcement(sender, &packet[..size], now) else {
                continue;
            };
            // 端点是唯一标识。同名不同端口分别保留，重复心跳原位更新，避免点击时跳行。
            if let Some(old) = self.worlds.iter_mut().find(|w| w.target == world.target) {
                *old = world;
            } else if self.worlds.len() < MAX_WORLDS {
                self.worlds.push(world);
            }
        }
        Ok(())
    }
}

// 设置窗口会保留其他栏目的页面状态。使用单个 egui 插件在绘制结束时回收本轮未显示的会话。
// 页面持有唯一强引用，窗口销毁会直接关闭套接字；插件只持有弱引用，不创建后台线程或常驻计时器。
type Slot = mutex::Mutex<Option<Session>>;

#[derive(Default)]
pub(super) struct Panel(Arc<Slot>);

#[derive(Default)]
struct Watch(Vec<Weak<Slot>>);

impl Plugin for Watch {
    fn debug_name(&self) -> &'static str {
        "局域网发现离页清理"
    }

    fn on_end_pass(&mut self, ctx: &Context) {
        self.0.retain(|weak| {
            let Some(slot) = weak.upgrade() else {
                return false;
            };
            let mut active = slot.lock();
            let Some(session) = active.as_ref() else {
                return false;
            };
            // 其他视口的绘制不影响当前实例。离页当轮立即退组并丢弃世界列表，返回时需重新点开。
            if session.viewport == ctx.viewport_id() && session.pass != ctx.cumulative_pass_nr() {
                *active = None;
                return false;
            }
            true
        });
    }
}

impl Servers {
    pub(super) fn open_lan(&mut self, ctx: &Context, item: &Instance) {
        // 每次主动进入都重新核对当前实例的清单，外部正在使用时仍可查看和复制。
        self.reload(item);
        let mut session = Session {
            viewport: ctx.viewport_id(),
            pass: ctx.cumulative_pass_nr(),
            socket: None,
            error: String::new(),
            polled: None,
            worlds: Vec::new(),
            saved: HashMap::new(),
        };
        session.index(self.state.as_ref());
        session.restart();
        self.lan = Panel(Arc::new(mutex::Mutex::new(Some(session))));
        ctx.plugin_or_default::<Watch>()
            .lock()
            .0
            .push(Arc::downgrade(&self.lan.0));
    }
}

#[test]
fn lan_announcement_uses_sender() -> Result<()> {
    // 构造单条游戏广播，不开套接字。世界名中的另一地址不能替代发包主机。
    let now = Instant::now();
    let source = "192.168.1.10:41922".parse()?;
    let entry = announcement(source, b"[MOTD]other.host[/MOTD][AD]53004[/AD]", now)
        .context("有效广播解析失败。")?;
    assert_eq!(entry.target.argument()?, "192.168.1.10:53004");
    for port in ["0", "65536", "22x", "1[/AD][AD]2"] {
        let packet = format!("[MOTD]title[/MOTD][AD]{port}[/AD]");
        assert!(announcement(source, packet.as_bytes(), now).is_none());
    }
    Ok(())
}
