//! 只读取正版档案列出的官方材质。下载客户端不接收玩家会话，图片请求绝不携带认证头。
use super::{Cape, Skin};
use crate::job::Job;
use anyhow::{Context, Result, anyhow, ensure};
use image::{ImageFormat, ImageReader, Limits};
use rayon::prelude::*;
use reqwest::blocking::Client;
use serde_json::Value;
use std::{
    collections::VecDeque,
    io::{Cursor, Read},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use url::Url;
use uuid::Uuid;

// 皮肤仅有 64×64 像素。分别限制传输量、解码尺寸和整批加载时间，防止异常数据拖住账号中心。
const MAX_BYTES: usize = 1024 * 1024;
const FETCH_TIME: Duration = Duration::from_secs(10);

/// 以 PNG 解码器验证真实格式，先限制尺寸再解码。重新编码只保留像素，移除所有附加数据。
pub(super) fn clean_png(data: &[u8], cape: bool) -> Result<Vec<u8>> {
    ensure!(data.len() <= MAX_BYTES, "角色图片超过 1 MiB。");
    let mut reader = ImageReader::with_format(Cursor::new(data), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(64);
    limits.max_image_height = Some(64);
    limits.max_alloc = Some(4 * MAX_BYTES as u64);
    reader.limits(limits);
    let image = reader
        .decode()
        .context("无法读取角色 PNG 图片。")?
        .into_rgba8();
    // 官方披风用 64×32 图集，皮肤的 64×32 图集交给界面的同一套皮肤加载器展开。
    ensure!(
        image.dimensions() == (64, 32) || (!cape && image.dimensions() == (64, 64)),
        "角色图片尺寸异常。"
    );
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, ImageFormat::Png)?;
    Ok(png.into_inner())
}

fn texture_key(raw: &str) -> Result<String> {
    // 服务端可能给出 HTTP 地址，只提取受限的十六进制纹理标识，实际访问始终重新构造 HTTPS。
    let url = Url::parse(raw).context("纹理地址无效。")?;
    ensure!(
        matches!(url.scheme(), "https" | "http")
            && url.host_str() == Some("textures.minecraft.net")
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "纹理来源无效。"
    );
    let key = url
        .path()
        .strip_prefix("/texture/")
        .context("纹理路径无效。")?;
    // 服务端的早期标识可能省略前导零，不强制补位或改变其大小写。
    ensure!(
        (32..=64).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_hexdigit()),
        "纹理标识无效。"
    );
    Ok(key.to_owned())
}

struct Cached {
    key: String,
    cape: bool,
    png: Vec<u8>,
}

// 纹理标识按内容寻址。缓存只在内存保留少量脱敏图片，换装和刷新时可复用未变更的素材。
static IMAGES: Mutex<VecDeque<Cached>> = Mutex::new(VecDeque::new());

fn download(client: &Client, raw: &str, cape: bool, deadline: Instant) -> Result<Vec<u8>> {
    let key = texture_key(raw)?;
    {
        let images = IMAGES.lock().expect("角色图片缓存锁异常");
        if let Some(item) = images
            .iter()
            .find(|item| item.key == key && item.cape == cape)
        {
            return Ok(item.png.clone());
        }
    }
    // 网络和解码期间不持有缓存锁。io::client 已禁用重定向，此处也不跟随任何外部地址。
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .context("纹理加载超时。")?;
    let response = client
        .get(format!("https://textures.minecraft.net/texture/{key}"))
        .timeout(crate::library::network::bounded(remaining))
        .send()
        .map_err(|_| anyhow!("无法连接 Minecraft 纹理服务。"))?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "读取纹理失败（HTTP {}）。",
        response.status().as_u16()
    );
    let mut bytes = Vec::new();
    response
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow!("接收角色图片失败。"))?;
    let png = clean_png(&bytes, cape)?;
    let mut images = IMAGES.lock().expect("角色图片缓存锁异常");
    if images.len() >= 96 {
        images.pop_front();
    }
    images.push_back(Cached {
        key,
        cape,
        png: png.clone(),
    });
    Ok(png)
}

/// 等待下载的记录将纹理与档案中的 ID 绑定，即使并行请求乱序返回也不会错配。
struct Entry<'a> {
    id: &'a str,
    item: &'a Value,
    cape: bool,
    active: bool,
    png: Option<Vec<u8>>,
}

pub(super) fn load(
    client: &Client,
    body: &Value,
    job: &Job,
    warnings: &mut Vec<String>,
) -> Result<(Vec<Skin>, Vec<Cape>)> {
    let mut entries = Vec::new();
    let mut incomplete = false;
    for (field, cape) in [("skins", false), ("capes", true)] {
        let Some(rows) = body[field].as_array() else {
            incomplete = true;
            continue;
        };
        // 畸形或超长列表不能触发任意数量的请求。缺失的条目不会影响同一账号的有效外观。
        incomplete |= rows.len() > 128;
        for item in rows.iter().take(128) {
            // 先核对标识再请求图片，非正常条目不参与下载或提交。
            let Some(id) = item["id"].as_str().filter(|id| Uuid::parse_str(id).is_ok()) else {
                incomplete = true;
                continue;
            };
            let active = match item["state"].as_str() {
                Some("ACTIVE") => true,
                Some("INACTIVE") => false,
                _ => {
                    incomplete = true;
                    continue;
                }
            };
            entries.push(Entry {
                id,
                item,
                cape,
                active,
                png: None,
            });
        }
    }
    // 先取身上穿戴的素材，每批最多四项，共用一个截止时间。单张失败仍保留其服务端状态。
    entries.sort_by_key(|entry| !entry.active);
    let deadline = Instant::now() + FETCH_TIME;
    let reported = AtomicBool::new(false);
    for batch in entries.chunks_mut(4) {
        job.check()?;
        batch.par_iter_mut().for_each(|entry| {
            if !job.cancelled()
                && let Some(url) = entry.item["url"].as_str()
            {
                // 同一轮连接失败只记录第一次原因，日志不写图片地址及账号信息。
                entry.png = download(client, url, entry.cape, deadline)
                    .inspect_err(|error| {
                        if !reported.swap(true, Ordering::Relaxed) {
                            eprintln!("读取角色纹理失败，{error}");
                        }
                    })
                    .ok();
            }
        });
    }
    // 只将已知模型、状态及真实 ID 暴露给界面。披风别名仅用于显示，不参与实际穿戴请求。
    let mut skins = Vec::<Skin>::new();
    let mut capes = Vec::<Cape>::new();
    for Entry {
        id,
        item,
        cape,
        active,
        png,
    } in entries
    {
        incomplete |= png.is_none();
        if cape {
            let alias = item["alias"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 128 && !s.contains(char::is_control))
                .unwrap_or(id);
            if !capes.iter().any(|c| c.id == id) {
                capes.push(Cape {
                    id: id.into(),
                    alias: alias.into(),
                    active,
                    png,
                });
            }
        } else {
            let slim = match item["variant"].as_str() {
                Some("CLASSIC") => false,
                Some("SLIM") => true,
                _ => {
                    incomplete = true;
                    continue;
                }
            };
            if !skins.iter().any(|s| s.id == id) {
                skins.push(Skin {
                    id: id.into(),
                    slim,
                    active,
                    png,
                });
            }
        }
    }
    if incomplete {
        warnings.push("部分角色外观未能加载，请稍后刷新。".into());
    }
    Ok((skins, capes))
}
