//! 快速进入只接收用户选中的目标。存档和已保存服务器复查磁盘，局域网世界复查发送方地址和端口。
use super::*;
use crate::locale::tr;
use serde_json::Value;
use std::{
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    time::{Duration, Instant},
};

#[derive(Clone)]
pub(crate) enum Quick {
    World(PathBuf, crate::library::DirectoryId),
    Server(usize, String),
    // 临时世界无需先写入 servers.dat。只有发现页能从实际接收的报文构造此目标。
    Lan(servers::LanTarget),
    // 房间只允许当前会话创建的回环监听器。邀请码不经过 Java 命令行或服务器收藏。
    Room(crate::rooms::Local),
}

// 服务器页显示快速进入操作和启动时的最终校验共用游戏参数模板，不按版本号推测。
pub(super) fn supports(metadata: &Value, flag: &str) -> bool {
    metadata["arguments"]["game"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| row["value"].as_array()
            .is_some_and(|values| values.first().and_then(Value::as_str) == Some(flag)))
    })
}

// 已保存服务器与临时局域网世界使用同一个多人参数，保持入口判断和启动参数一致。
pub(super) const MULTIPLAYER: &str = "--quickPlayMultiplayer";

// 独立核验游戏存档、服务器清单和临时联机目标，不接受外部快捷方式传来的路径或地址。
impl Quick {
    // 始终借用用户点选的同一个目标，启动前命令执行完后可再次验证，不从新列表推断身份。
    pub(crate) fn arguments(&self, item: &Instance, metadata: &Value) -> Result<[String; 2]> {
        let _guard = guard(item)?;
        let (flag, value) = match self {
            Self::World(dir, identity) => {
                let saves = item.game_dir().join("saves");
                let _saves = identify_directory(&saves)?;
                let (_world, actual) = identify_directory(dir)?;
                ensure!(
                    dir.parent() == Some(&saves) && actual == *identity,
                    "存档目录已变化，请刷新后重试。"
                );
                worlds::metadata(dir)?;
                let folder = dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .context("存档文件夹名称无效。")?;
                ensure!(
                    !folder.starts_with('-')
                        && !folder.contains(['/', '\\', ':'])
                        && !folder.contains(char::is_control),
                    "无法直接进入此名称的世界。"
                );
                ("--quickPlaySingleplayer", folder.to_owned())
            }
            Self::Server(index, address) => {
                let (host, port) = saved(item, *index, address)?;
                let value = if host.contains(':') {
                    format!("[{host}]:{port}")
                } else {
                    format!("{host}:{port}")
                };
                (MULTIPLAYER, value)
            }
            // 仅把数值 IP 和游戏端口组成一个参数，广播名称不会进入命令行。
            Self::Lan(target) => (MULTIPLAYER, target.argument()?),
            Self::Room(local) => (MULTIPLAYER, local.address()?),
        };
        // 直接看本次启动用的原版模板，不按版本名猜测支持范围。旧客户端不能静默落回主菜单。
        ensure!(
            supports(metadata, flag),
            tr("该版本不支持快速进入，请从游戏内打开。")
        );
        Ok([flag.to_owned(), value])
    }
}

fn saved(item: &Instance, index: usize, address: &str) -> Result<(String, u16)> {
    let _guard = guard(item)?;
    let raw = servers::read(item)?;
    let list = nbt::List::parse(raw.as_deref())?;
    ensure!(
        list.entries
            .get(index)
            .is_some_and(|row| row.address == address),
        "服务器列表已变化，请刷新后重试。"
    );
    endpoint(address)
}

// 游戏默认端口为 25565，域名统一按 IDNA 转换。方括号只用于 IPv6，拒绝用户信息、路径及空端口。
pub(super) fn endpoint(address: &str) -> Result<(String, u16)> {
    let invalid = tr("请输入有效的服务器地址和端口。");
    ensure!(
        !address.is_empty()
            && address.len() <= 1024
            && !address.contains(['/', '\\', '@', '#', '?', '%'])
            && !address.contains(char::is_whitespace)
            && !address.contains(char::is_control),
        invalid
    );
    if let Ok(ip) = address.parse::<std::net::Ipv6Addr>() {
        return Ok((ip.to_string(), 25565));
    }
    if address.starts_with('[') {
        let (ip, suffix) = address[1..].split_once(']').context(invalid)?;
        let host = ip.parse::<std::net::Ipv6Addr>().context(invalid)?;
        let port = if suffix.is_empty() {
            25565
        } else {
            suffix
                .strip_prefix(':')
                .context(invalid)?
                .parse::<u16>()
                .context(invalid)?
        };
        ensure!(port != 0, invalid);
        return Ok((host.to_string(), port));
    }
    let (host, port) = match address.split_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().context(invalid)?),
        None => (address, 25565),
    };
    let host = url::Host::parse(host).context(invalid)?.to_string();
    ensure!(
        port != 0
            && host.len() <= 255
            && host.trim_end_matches('.').split('.').all(|s| !s.is_empty()
                && s.len() <= 63
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')),
        invalid
    );
    Ok((host, port))
}

fn encode(mut n: u32, out: &mut Vec<u8>) {
    // Minecraft VarInt 采用低七位在前的编码，最高位为后续字节标记。
    while n >= 128 {
        out.push((n as u8 & 127) | 128);
        n >>= 7;
    }
    out.push(n as u8);
}
fn decode(input: &mut impl Read) -> Result<usize> {
    let mut n = 0usize;
    for shift in [0, 7, 14, 21, 28] {
        let mut byte = [0];
        input.read_exact(&mut byte)?;
        ensure!(shift != 28 || byte[0] < 8, "响应长度无效。");
        n |= ((byte[0] & 127) as usize) << shift;
        if byte[0] & 128 == 0 {
            return Ok(n);
        }
    }
    anyhow::bail!("响应长度过大。")
}

// 每次系统读取都以同一截止时间为准，避免服务器缓慢发送字节时占住任务。
struct Deadline(TcpStream, Instant);
impl Read for Deadline {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        self.0.set_read_timeout(Some(
            self.1
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1)),
        ))?;
        if Instant::now() >= self.1 {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.0.read(out)
    }
}

pub(super) fn status(item: &Instance, index: usize, address: &str, job: &Job) -> Result<String> {
    let (host, port) = saved(item, index, address)?;
    let addresses = (host.as_str(), port).to_socket_addrs()?;
    let until = Instant::now() + Duration::from_secs(5);
    let mut connected = None;
    // 仅连接刚确认过的目标，任一解析结果成功即停止。查询不发送玩家资料或登录包。
    for addr in addresses {
        job.check()?;
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        if let Ok(socket) = TcpStream::connect_timeout(&addr, left.min(Duration::from_secs(2))) {
            connected = Some(socket);
            break;
        }
    }
    let mut stream = Deadline(connected.context(tr("无法连接服务器。"))?, until);
    stream.0.set_write_timeout(Some(Duration::from_secs(2)))?;
    // 标准 Java 版状态握手，协议 -1 表示只询问版本，下一状态固定为 Status。
    let mut hello = vec![0];
    encode(u32::MAX, &mut hello);
    encode(host.len() as u32, &mut hello);
    hello.extend(host.bytes());
    hello.extend(port.to_be_bytes());
    hello.push(1);
    let mut request = Vec::new();
    encode(hello.len() as u32, &mut request);
    request.extend(hello);
    request.extend([1, 0]);
    stream.0.write_all(&request)?;
    let size = decode(&mut stream)?;
    ensure!((3..=131072).contains(&size), "服务器状态响应过大或不完整。");
    let mut frame = vec![0; size];
    stream.read_exact(&mut frame)?;
    let mut body = &frame[..];
    ensure!(
        decode(&mut body)? == 0 && decode(&mut body)? == body.len(),
        "服务器状态格式无效。"
    );
    let data: Value = serde_json::from_slice(body)?;
    // 只呈现版本与汇总人数，不下载图标或渲染服务器提供的富文本与链接。
    let version = data["version"]["name"]
        .as_str()
        .context("服务器未返回版本。")?
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect::<String>();
    let players = match (
        data["players"]["online"].as_u64(),
        data["players"]["max"].as_u64(),
    ) {
        (Some(online), Some(max)) => format!("{online}/{max}  ·  "),
        _ => String::new(),
    };
    job.check()?;
    let started = Instant::now();
    let mut ping = [0u8; 10];
    ping[..2].copy_from_slice(&[9, 1]);
    ping[2..].copy_from_slice(&rand::random::<u64>().to_be_bytes());
    stream.0.write_all(&ping)?;
    let mut pong = [0u8; 10];
    stream.read_exact(&mut pong)?;
    ensure!(pong == ping, "服务器状态回包不匹配。");
    Ok(format!(
        "{} ms  ·  {players}{version}",
        started.elapsed().as_millis()
    ))
}
