//! 邀请码只携带本轮临时公钥、房间随机凭证和默认中继的标识。
//! 解析时使用本机已知的中继表，不接受邀请人指定的域名、IP、端口或命令行参数。
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use iroh::{EndpointId, RelayUrl};
use ring::hmac;
use sha2::{Digest, Sha256};

const PREFIX: &str = "KO1-";
const SIZE: usize = 32 + 16 + 4 + 4;

// 不派生 Debug、序列化或日志输出，房间结束后凭证随会话丢弃。
pub(super) struct Invite {
    pub addr: EndpointAddr,
    pub key: hmac::Key,
}

fn tag(relay: &RelayUrl) -> [u8; 4] {
    let hash = Sha256::digest(relay.to_string().as_bytes());
    [hash[0], hash[1], hash[2], hash[3]]
}

pub(super) fn key(secret: &[u8; 16]) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, secret)
}

/// 校验码仅用于发现复制错误，准入验证独立通过 iroh 加密连接完成。
pub(super) fn encode(id: EndpointId, secret: &[u8; 16], relay: &RelayUrl) -> String {
    let mut bytes = Vec::with_capacity(SIZE);
    bytes.extend(id.as_bytes());
    bytes.extend(secret);
    bytes.extend(tag(relay));
    bytes.extend(crc32fast::hash(&bytes).to_be_bytes());
    format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))
}

pub(super) fn parse(code: &str) -> Result<Invite> {
    let invalid = t(
        "邀请码无效，请复制完整的 KO1- 邀请码。",
        "Copy the full KO1- invitation code.",
    );
    let code = code.trim().strip_prefix(PREFIX).context(invalid)?;
    ensure!(
        code.len() == URL_SAFE_NO_PAD.encode([0; SIZE]).len(),
        invalid
    );
    let bytes = URL_SAFE_NO_PAD.decode(code).context(invalid)?;
    ensure!(
        bytes.len() == SIZE && crc32fast::hash(&bytes[..52]).to_be_bytes() == bytes[52..],
        invalid
    );
    let id = EndpointId::from_bytes(bytes[..32].try_into()?).context(invalid)?;
    let relay = RelayMode::Default
        .relay_map()
        .urls::<Vec<_>>()
        .into_iter()
        .find(|relay| tag(relay) == bytes[48..52])
        .context(t(
            "此中继不可用，请核对双方的启动器版本。",
            "Unknown relay. Check both launcher versions.",
        ))?;
    Ok(Invite {
        addr: EndpointAddr::new(id).with_relay_url(relay),
        key: key(bytes[32..48].try_into()?),
    })
}
