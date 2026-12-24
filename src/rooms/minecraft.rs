//! 邀请码联机只在这里识别 Java 版协议。客户端填写的地址、端口和模组数据
//! 都是待转发的内容，不能用来选择房主机器上的连接目标。

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

// 握手中给主机名和模组标记共留一个有限的空间，读到包长时就拒绝超限请求。
const MAX_HANDSHAKE: usize = 1024;
// Status 的 JSON 是 String(32767)。每个 UTF-16 码元最多占三个 UTF-8 字节，
// 另给包 ID 和字符串字节数各留一个 VarInt 的空间。
const MAX_STATUS_UNITS: usize = 32_767;
const MAX_STATUS: usize = MAX_STATUS_UNITS * 3 + 2 * 5;

/// 只向本机 IPv4 回环地址查询游戏版本。连接、读写和回显确认共用一次超时。
pub(super) async fn probe(port: u16) -> Result<String> {
    ensure!(port != 0, "本机游戏端口不能为零。");
    timeout(Duration::from_secs(5), async {
        // 直接连接数值地址，握手里的主机名也固定为同一个回环地址。
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .with_context(|| format!("无法连接本机游戏端口 {port}。"))?;

        // 第一个字节预留给包长。握手 ID 为 0，协议号 -1 的 VarInt 占五字节，
        // 用于尚不知道游戏版本时查询状态，不发送任何登录信息。
        let host = b"127.0.0.1";
        let mut request = vec![0, 0, 0xff, 0xff, 0xff, 0xff, 0x0f];
        request.push(host.len() as u8);
        request.extend_from_slice(host);
        request.extend_from_slice(&port.to_be_bytes());
        request.push(1); // 下一状态为 Status。
        // 主机名固定，握手长度始终小于 128。后面的状态请求是独立的一帧。
        request[0] = (request.len() - 1) as u8;
        request.extend_from_slice(&[1, 0]);
        stream
            .write_all(&request)
            .await
            .context("发送游戏状态请求失败。")?;

        // 校验完整的状态帧后再发送随机挑战，拒绝只返回固定横幅或 JSON 的服务。
        let (frame, start) = read_frame(&mut stream, MAX_STATUS).await?;
        let label = version_label(&frame[start..])?;
        let nonce = rand::random::<[u8; 8]>();
        let mut ping = [0u8; 10];
        ping[..2].copy_from_slice(&[9, 1]); // 包长 9、Ping ID 1，后接八字节原样回显值。
        ping[2..].copy_from_slice(&nonce);
        stream
            .write_all(&ping)
            .await
            .context("发送游戏延迟查询失败。")?;

        // Pong 只有包 ID 和回显值。按帧核对也能识别错误包长或多余字段。
        let (frame, start) = read_frame(&mut stream, 5 + nonce.len()).await?;
        let mut pong = &frame[start..];
        ensure!(
            varint(&mut pong)? == 1 && pong == nonce,
            "本机游戏端口的 Pong 响应不匹配。"
        );
        Ok(label)
    })
    .await
    .context("本机游戏端口检测超时。")?
}

fn version_label(mut body: &[u8]) -> Result<String> {
    // 状态响应的包 ID 必须是 0，唯一的字符串必须恰好占满剩余包体。
    ensure!(varint(&mut body)? == 0, "游戏状态响应包类型错误。");
    let json = string(&mut body)?;
    ensure!(
        body.is_empty() && json.encode_utf16().count() <= MAX_STATUS_UNITS,
        "游戏状态响应长度无效。"
    );

    // 同时要求版本名和整数协议号，避免把任意带有 name 的 JSON 当成游戏状态。
    let status: Value = serde_json::from_str(json).context("无效的 Java 版游戏状态。")?;
    let version = &status["version"];
    ensure!(
        version["protocol"]
            .as_i64()
            .is_some_and(|n| (1..=i64::from(i32::MAX)).contains(&n)),
        "游戏状态中的协议号无效。"
    );

    // 版本名来自服务端，只供界面作为单行短标签显示，按字符截取以免切断 UTF-8。
    let label: String = version["name"]
        .as_str()
        .context("游戏状态缺少版本名。")?
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect();
    ensure!(!label.trim().is_empty(), "游戏状态缺少版本名。");
    Ok(label)
}

/// 只消费首个握手帧。调用方负责超时，失败或取消时应关闭该连接，不能从中途重试。
pub(super) async fn handshake(input: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>> {
    // 先完整读取有界帧，再仅从内存切片解析。即使内层长度伪造也不会读到下一帧。
    let (frame, start) = read_frame(input, MAX_HANDSHAKE).await?;
    let mut body = &frame[start..];
    ensure!(varint(&mut body)? == 0, "首包不是 Java 版游戏握手。");
    let protocol = varint(&mut body)?;

    // Forge 等模组可以用 NUL 分隔主机名和附加信息（例如 \0FML2\0）。
    // 只对第一段检查主机名长度，不按域名规则重写地址，也不要求特定加载器标记。
    let address = string(&mut body)?;
    let host = address.split_once('\0').map_or(address, |(host, _)| host);
    ensure!(
        !host.is_empty()
            && host.encode_utf16().count() <= 255
            && !host.contains(char::is_whitespace)
            && !address.chars().any(|c| c != '\0' && c.is_control()),
        "游戏握手中的服务器地址无效。"
    );

    // 客户端连的是入口端口，未必与房主的本机端口相同。只检查两字节大端端口有效。
    let [high, low, rest @ ..] = body else {
        bail!("游戏握手缺少服务器端口。");
    };
    ensure!(u16::from_be_bytes([*high, *low]) != 0, "游戏握手端口无效。");

    // Status 可使用未知版本 -1，登录和转移需要实际协议号。拒绝附在包内的多余数据。
    body = rest;
    let intent = varint(&mut body)?;
    ensure!(
        matches!(intent, 1..=3) && body.is_empty(),
        "游戏握手状态或长度无效。"
    );
    ensure!(
        protocol > 0 || (protocol == -1 && intent == 1),
        "游戏握手中的协议号无效。"
    );
    // 不重新编码任何字段，保留原始包长、地址附加信息和所有 VarInt 的字节表示。
    Ok(frame)
}

/// 返回带原始长度前缀的帧及包体起点。外层包长最多占三个字节，不能按普通 VarInt 读五字节。
async fn read_frame(
    input: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> Result<(Vec<u8>, usize)> {
    let mut prefix = [0u8; 3];
    let mut size = 0usize;
    for index in 0..prefix.len() {
        // 每次只取一个长度字节，避免把短包之后紧跟的登录或状态请求提前取走。
        let byte = input.read_u8().await.context("读取游戏包长度失败。")?;
        prefix[index] = byte;
        size |= usize::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            // 确认上限后才分配内存，读取范围严格限制在当前包体。
            ensure!((1..=limit).contains(&size), "游戏包长度无效。");
            let start = index + 1;
            let mut frame = vec![0; start + size];
            frame[..start].copy_from_slice(&prefix[..start]);
            input
                .read_exact(&mut frame[start..])
                .await
                .context("游戏包不完整。")?;
            return Ok((frame, start));
        }
    }
    bail!("游戏包长度前缀超过三个字节。")
}

/// Java 版 VarInt 是有符号 32 位整数，低七位在前，负数直接使用补码。
fn varint(input: &mut &[u8]) -> Result<i32> {
    let mut value = 0u32;
    for shift in [0, 7, 14, 21, 28] {
        let (&byte, rest) = input.split_first().context("游戏包中的 VarInt 不完整。")?;
        *input = rest;
        // 前四字节已占 28 位，第五字节只能再带四位，禁止溢出后被截成合法的包 ID。
        ensure!(shift != 28 || byte <= 0x0f, "游戏包中的 VarInt 溢出。");
        value |= u32::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value as i32);
        }
    }
    bail!("游戏包中的 VarInt 过长。")
}

/// 字符串前缀表示 UTF-8 字节数。只借用当前帧的内容，不按对端声明的长度另行分配。
fn string<'a>(input: &mut &'a [u8]) -> Result<&'a str> {
    let size = usize::try_from(varint(input)?).context("游戏字符串长度为负数。")?;
    let (bytes, rest) = input
        .split_at_checked(size)
        .context("游戏字符串超过包体范围。")?;
    *input = rest;
    std::str::from_utf8(bytes).context("游戏字符串不是有效的 UTF-8。")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn preserves_modded_handshake_and_leaves_next_frame() -> Result<()> {
        // 同一段输入里紧跟下一帧，握手中的 NUL、协议号和长度前缀都应原样保留。
        let first = b"\x16\x00\xff\x05\x0flocalhost\0FML2\0\x63\xdd\x02";
        let bytes = [first.as_slice(), &[1, 0]].concat();
        let mut input = bytes.as_slice();
        assert_eq!(handshake(&mut input).await?, first.as_slice());
        assert_eq!(input, &[1, 0]);
        Ok(())
    }

    #[tokio::test]
    async fn rejects_invalid_lengths_and_trailing_data() {
        // 声明包长 1025 时停在前缀末尾，不能继续读取包体。
        let mut oversized = &[0x81, 0x08, 0x42][..];
        assert!(handshake(&mut oversized).await.is_err());
        assert_eq!(oversized, &[0x42]);

        // 首帧中的地址越界不能借用下一帧的数据，状态字段之后也不能多出字节。
        let mut truncated = &b"\x03\x00\x2f\x05\x01\x00"[..];
        assert!(handshake(&mut truncated).await.is_err());
        assert_eq!(truncated, &[1, 0]);
        let mut trailing = &b"\x08\x00\x2f\x01a\x63\xdd\x02\x00"[..];
        assert!(handshake(&mut trailing).await.is_err());
    }

    #[test]
    fn requires_status_version_and_exact_length() -> Result<()> {
        // 只构造短状态包，分别检查有效版本、缺少协议号和声明范围外的尾字节。
        let packet = |json: &[u8]| {
            let mut body = vec![0, json.len() as u8];
            body.extend_from_slice(json);
            body
        };
        let mut valid = packet(br#"{"version":{"name":"1.21","protocol":767}}"#);
        assert_eq!(version_label(&valid)?, "1.21");
        valid.push(0);
        assert!(version_label(&valid).is_err());
        assert!(version_label(&packet(br#"{"version":{"name":"1.21"}}"#)).is_err());
        Ok(())
    }
}
