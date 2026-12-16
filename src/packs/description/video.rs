//! 将公开项目介绍中可识别的播放器转换为固定来源的播放信息。
//! 只读取视频编号和可选起点、分集，原网页的脚本、事件、嵌入代码和其他查询参数都不会进入播放器。
use super::{Picture, Source, network, web_link};
use url::Url;

#[derive(Clone)]
pub struct Video {
    pub source: String,
    pub website: String,
    pub provider: &'static str,
    pub title: String,
    pub poster: Option<Picture>,
}

fn param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find_map(|(k, v)| (k == key).then(|| v.into_owned()))
}

/// 只允许十进制非零编号或分集，排除附带其他路径的值。
fn number(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<u64>().ok().filter(|n| *n != 0)
}

fn youtube(url: &Url) -> Option<Video> {
    let path = url.path().trim_end_matches('/');
    let id = match (url.domain()?, path) {
        ("youtu.be", _) => path.strip_prefix('/')?.to_owned(),
        (_, "/watch") => param(url, "v")?,
        _ => path
            .strip_prefix("/embed/")
            .or_else(|| path.strip_prefix("/shorts/"))
            .or_else(|| path.strip_prefix("/live/"))?
            .to_owned(),
    };
    // 只从标准的 11 字符视频编号构造播放页和封面。忽略作者附带的自动播放、追踪和跳转参数。
    if id.len() != 11
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
    {
        return None;
    }
    let mut source = format!("https://www.youtube-nocookie.com/embed/{id}");
    let mut website = format!("https://www.youtube.com/watch?v={id}");
    if let Some(start) = param(url, "start")
        .or_else(|| param(url, "t"))
        .and_then(|v| number(v.strip_suffix('s').unwrap_or(&v)))
        .filter(|n| *n <= u32::MAX as u64)
    {
        source.push_str(&format!("?start={start}"));
        website.push_str(&format!("&t={start}s"));
    }
    // 封面直接请求清晰版本，16:9 卡片会裁掉上下黑边。站点不可达时不在同域重复等待。
    let poster = Picture {
        url: format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"),
        ..Default::default()
    };
    Some(Video {
        source,
        website,
        provider: "YouTube",
        title: String::new(),
        poster: Some(poster),
    })
}

fn bilibili(url: &Url) -> Option<Video> {
    // 支持官方分享用的播放器、BV 视频页和数字 av 视频页。分集需在两个入口中保持一致。
    let id = if url.domain()? == "player.bilibili.com" && url.path() == "/player.html" {
        param(url, "bvid").or_else(|| param(url, "aid").map(|aid| format!("av{aid}")))?
    } else {
        url.path()
            .trim_end_matches('/')
            .strip_prefix("/video/")?
            .to_owned()
    };
    let key = if id.len() == 12
        && id.starts_with("BV")
        && id.bytes().all(|c| c.is_ascii_alphanumeric())
    {
        format!("bvid={id}")
    } else {
        let aid = number(id.strip_prefix("av")?)?;
        format!("aid={aid}")
    };
    let page = param(url, "p")
        .or_else(|| param(url, "page"))
        .and_then(|v| number(&v))
        .filter(|p| *p <= u32::MAX as u64)
        .unwrap_or(1);
    Some(Video {
        source: format!("https://player.bilibili.com/player.html?{key}&p={page}"),
        website: format!("https://www.bilibili.com/video/{id}?p={page}"),
        provider: "哔哩哔哩",
        title: String::new(),
        poster: None,
    })
}

impl Video {
    pub(super) fn parse(
        raw: &str,
        title: &str,
        poster: &str,
        base: &Url,
        platform: Source,
    ) -> Option<Self> {
        let link = web_link(raw, Some(base))?;
        let url = network::address(&link)?;
        let mut item = match url.domain()? {
            "www.youtube.com"
            | "youtube.com"
            | "m.youtube.com"
            | "youtu.be"
            | "www.youtube-nocookie.com"
            | "youtube-nocookie.com" => youtube(&url)?,
            "player.bilibili.com" | "www.bilibili.com" | "bilibili.com" | "m.bilibili.com" => {
                bilibili(&url)?
            }
            "cdn.modrinth.com"
            | "media.forgecdn.net"
            | "cdn.feed-the-beast.com"
            | "i.imgur.com"
                if url.query().is_none()
                    && url.path().rsplit_once('.').is_some_and(|(_, ext)| {
                        ext.eq_ignore_ascii_case("mp4") || ext.eq_ignore_ascii_case("webm")
                    }) =>
            {
                Self {
                    source: url.as_str().to_owned(),
                    website: url.into(),
                    provider: "视频",
                    title: String::new(),
                    poster: None,
                }
            }
            _ => return None,
        };
        // 作者提供的海报也只走普通图片通道。播放器启动前仅请求可见封面，不打开嵌入页面。
        if let Some(link) = web_link(poster, Some(base))
            && let Some(url) = network::illustration_url(platform, &link)
        {
            item.poster = Some(Picture {
                url: url.into(),
                ..Default::default()
            });
        }
        item.title = title
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(160)
            .collect();
        Some(item)
    }
}
