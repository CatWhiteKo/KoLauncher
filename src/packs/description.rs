//! 作者维护的项目详情。联网和 HTML 解析都在工作线程完成，前台只接收静态排版数据。
//! 这里的任何地址都不能作为安装来源、游戏参数或本地路径使用。

use super::{Kind, Project, Source, atlauncher, curse, ftb, modrinth, network, rows, text};
use crate::job::Job;
use anyhow::{Context, Result, ensure};
use ego_tree::NodeRef;
use pulldown_cmark::{Options, Parser, html};
use regex::Regex;
use scraper::{Html, Node};
use serde_json::Value;
use std::sync::{Arc, LazyLock};
use url::Url;

mod video;
pub use video::Video;

/// 图片只带显示所需的内容，地址在下载前还要经过独立的静态媒体白名单。
#[derive(Clone, Default)]
pub struct Picture {
    pub url: String,
    pub preview: String,
    pub caption: String,
    pub link: Option<Arc<str>>,
    // 仅给正文图片预留版面。解码上限与真实分辨率始终由图片加载器确定。
    pub dimensions: Option<[u16; 2]>,
}

#[derive(Clone, Default)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<Arc<str>>,
}

#[derive(Clone)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

#[derive(Clone, Default)]
pub struct Paragraph {
    pub spans: Vec<Span>,
    pub heading: u8,
    pub quote: bool,
    pub pre: bool,
    pub centered: bool,
    pub bullet: Option<usize>,
    pub indent: usize,
}

#[derive(Clone)]
pub enum Block {
    Text(Paragraph),
    Image(Picture),
    Video(Video),
    Rule,
}

#[derive(Clone, Default)]
pub struct Article {
    pub gallery: Vec<Picture>,
    pub blocks: Vec<Block>,
    // 正文与截图可来自不同接口。正文失败时保留图库，让阅读器提供重试入口。
    pub error: Option<String>,
}

/// 展示图用独立的流量预算，不能占用整合包下载缓存或获得 API 请求头。
pub fn image(source: Source, raw: &str, job: &Job) -> Result<Vec<u8>> {
    network::illustration(source, raw, job)
}

fn picture(source: Source, row: &Value) -> Option<Picture> {
    // Modrinth 的 url 通常是 350 像素预览，优先使用原图，读取失败时可回退到预览。
    let accepted =
        |field: &str| network::illustration_url(source, text(&row[field])).map(String::from);
    let preview = accepted("url");
    let url = accepted("raw_url").or_else(|| preview.clone())?;
    let mut labels = Vec::new();
    for key in ["title", "description"] {
        let value = text(&row[key]).trim();
        if !value.is_empty() && !labels.contains(&value) {
            labels.push(value);
        }
    }
    Some(Picture {
        preview: preview.filter(|value| *value != url).unwrap_or_default(),
        url,
        caption: labels.join("  ·  ").chars().take(512).collect(),
        link: None,
        dimensions: None,
    })
}

/// 详情和自动封面共用同一组按项目编号、游戏、内容类型校验的来源接口。
fn metadata(project: &Project, job: &Job) -> Result<Arc<Value>> {
    job.check()?;
    let data = match project.source {
        Source::Modrinth => Arc::new(modrinth::details(project, job)?),
        Source::Ftb => Arc::new(ftb::details(project, job)?),
        Source::AtLauncher => atlauncher::details(project, job)?,
        Source::CurseForge => curse::details(project, job)?,
    };
    job.check()?;
    Ok(data)
}

/// 封面只采用平台图库，不能从作者正文里选中徽章或第三方广告。
fn gallery(source: Source, data: &Value, cover: bool) -> Vec<Picture> {
    let pictures = match source {
        Source::Modrinth => {
            let mut images = rows(&data["gallery"]).iter().take(256).collect::<Vec<_>>();
            // 保留作者的展示顺序，打开时优先显示作者指定的精选照。
            images.sort_by_key(|row| (row["featured"] != true, row["ordering"].as_i64()));
            images
        }
        Source::Ftb => {
            let mut images = rows(&data["art"])
                .iter()
                .take(128)
                .filter(|r| matches!(text(&r["type"]), "splash" | "screenshot" | "banner"))
                .collect::<Vec<_>>();
            // 实例封面优先横幅，详情仍按原顺序先展示宣传图和截图。
            images.sort_by_key(|row| match (text(&row["type"]), cover) {
                ("banner", true) | ("splash", false) => 0,
                ("splash", true) | ("screenshot", false) => 1,
                _ => 2,
            });
            images
        }
        Source::CurseForge => rows(&data["screenshots"]).iter().take(24).collect(),
        Source::AtLauncher => vec![],
    };
    let mut gallery: Vec<Picture> = Vec::new();
    for row in pictures {
        if let Some(pic) = picture(source, row)
            && !gallery.iter().any(|item| item.url == pic.url)
        {
            gallery.push(pic);
            if gallery.len() == 24 {
                break;
            }
        }
    }
    gallery
}

/// 按 modpack.json 的来源和项目编号读取展示图片。回调的布尔位表示回退到项目图标，
/// 此时前台应完整显示图标，避免将方形标识铺满宽幅区域后裁掉主体。
pub fn pack_cover<T>(
    source: &str,
    project: &str,
    job: &Job,
    accept: impl Fn(Vec<u8>, bool) -> Result<T>,
) -> Result<Option<T>> {
    job.check()?;
    // 实例内只读取项目身份，所有地址都由对应平台重新提供。Modrinth 与 FTB 的
    // 详情接口在构造 URL 前分别核对八位编号和十进制编号。
    let (source, data, icon) = match source {
        "modrinth" => (Source::Modrinth, Value::Null, None),
        "ftb" => (Source::Ftb, Value::Null, None),
        "curseforge" => {
            let id = project
                .parse::<u64>()
                .context("CurseForge 项目编号无效。")?;
            ensure!(
                (1..=i32::MAX as u64).contains(&id) && project == id.to_string(),
                "CurseForge 项目编号无效。"
            );
            (
                Source::CurseForge,
                serde_json::json!({"id":id}),
                curse::pack_icon(id),
            )
        }
        // ATLauncher 的公开项目目录没有可核验的封面字段，本地 ZIP 也没有可信项目编号。
        _ => return Ok(None),
    };
    let mut pack = Project {
        source,
        kind: Kind::Pack,
        id: project.to_owned(),
        name: String::new(),
        author: String::new(),
        description: String::new(),
        website: String::new(),
        icon: icon.unwrap_or_default(),
        data: Arc::new(data),
    };
    // 已通过目录和文件核验的图标允许在详情服务暂时不可用时继续展示。
    let data = match metadata(&pack, job) {
        Ok(data) => data,
        Err(error) if !pack.icon.is_empty() && !job.cancelled() => {
            eprintln!("KoLauncher，读取整合包展示图失败，尝试项目图标。{error:#}");
            return accept(network::icon(&pack, job)?, true).map(Some);
        }
        Err(error) => return Err(error),
    };
    // 仅尝试首选展示图及其缩略图，不因某张图失效而连续请求整套图库。
    let mut failed = None;
    if let Some(pic) = gallery(source, &data, true).first() {
        for url in [&pic.url, &pic.preview]
            .into_iter()
            .filter(|url| !url.is_empty())
        {
            job.check()?;
            // HTTP 成功也可能得到超大原图或不支持的编码。解码后才接受这张图，
            // 否则继续尝试较小的预览和项目图标，不把无效数据写到本机。
            match image(source, url, job).and_then(|bytes| accept(bytes, false)) {
                Ok(picture) => return Ok(Some(picture)),
                Err(error) => failed = Some(error),
            }
        }
    }
    job.check()?;
    // 图标使用比正文更严格的平台域名限制。优先复用刚刚选中的 CurseForge 项目图标。
    if pack.icon.is_empty() {
        pack.icon = match source {
            Source::Modrinth => text(&data["icon_url"]),
            Source::Ftb => rows(&data["art"])
                .iter()
                .take(128)
                .find(|row| row["type"] == "square")
                .map(|row| text(&row["url"]))
                .unwrap_or_default(),
            Source::CurseForge => text(&data["logo"]["thumbnailUrl"]),
            Source::AtLauncher => "",
        }
        .to_owned();
    }
    if !pack.icon.is_empty() {
        return accept(network::icon(&pack, job)?, true).map(Some);
    }
    // 区分平台没有图片与图片下载失败，后者留给调用方记录日志并允许稍后重试。
    if let Some(error) = failed {
        return Err(error);
    }
    Ok(None)
}

pub fn load(project: &Project, job: &Job) -> Result<Article> {
    let source = project.source;
    let data = metadata(project, job)?;
    let mut article = Article {
        gallery: gallery(source, &data, false),
        ..Article::default()
    };

    // 只在打开阅读器时加载正文。来自 CFWidget 和官方的 HTML 共用同一套静态解析与媒体校验。
    let render = |body: &str| {
        if body.trim().is_empty() {
            Ok(Vec::new())
        } else {
            parse(source, &project.website, body.trim(), job)
        }
    };
    let blocks = match source {
        Source::CurseForge => curse::description(project, job).and_then(|body| render(&body)),
        Source::Modrinth => render(text(&data["body"])),
        Source::AtLauncher | Source::Ftb => render(text(&data["description"])),
    };
    match blocks {
        Ok(blocks) => article.blocks = blocks,
        Err(error) => {
            // 取消必须结束任务。普通网络或排版错误只影响正文，已有的简介、图库和版本照常显示。
            job.check()?;
            article.error = Some(format!("{error:#}"));
            return Ok(article);
        }
    }
    // 公开接口中单独列出的支持地址只在正文没有同一链接时补入页尾。
    let links: &[(&str, &str)] = match source {
        Source::Modrinth => &[
            ("wiki_url", "百科"),
            ("source_url", "源码"),
            ("issues_url", "问题反馈"),
            ("discord_url", "Discord"),
        ],
        Source::AtLauncher => &[
            ("websiteURL", "作者网站"),
            ("supportURL", "获取帮助"),
            ("discordInviteURL", "Discord"),
        ],
        _ => &[],
    };
    let mut footer = Paragraph::default();
    for (key, label) in links {
        let Some(link) = web_link(text(&data[*key]), None) else {
            continue;
        };
        if article.blocks.iter().any(|block| match block {
            Block::Text(p) => p.spans.iter().any(|s| s.style.link.as_ref() == Some(&link)),
            Block::Image(pic) => pic.link.as_ref() == Some(&link),
            Block::Video(clip) => clip.website == link.as_ref(),
            Block::Rule => false,
        }) || footer
            .spans
            .iter()
            .any(|s| s.style.link.as_ref() == Some(&link))
        {
            continue;
        }
        if !footer.spans.is_empty() {
            footer.spans.push(Span {
                text: "     ".to_owned(),
                style: Style::default(),
            });
        }
        footer.spans.push(Span {
            text: (*label).to_owned(),
            style: Style {
                link: Some(link),
                ..Style::default()
            },
        });
    }
    if !footer.spans.is_empty() {
        // 有些作者只填了项目简介和支持地址，不能让页尾链接把列表里的有效简介挤掉。
        if article.blocks.is_empty() && !project.description.trim().is_empty() {
            article.blocks.push(Block::Text(Paragraph {
                spans: vec![Span {
                    text: project.description.trim().to_owned(),
                    style: Style::default(),
                }],
                ..Paragraph::default()
            }));
        }
        if !article.blocks.is_empty() {
            article.blocks.push(Block::Rule);
        }
        article.blocks.push(Block::Text(footer));
    }
    job.check()?;
    Ok(article)
}

/// 文章超链接由用户主动点击，不参与后台请求。只允许普通的公共 HTTPS 域名。
fn web_link(raw: &str, base: Option<&Url>) -> Option<Arc<str>> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 4096 || raw.contains('\\') || raw.contains(char::is_control) {
        return None;
    }
    let url = if let Some(base) = base {
        base.join(raw)
    } else {
        Url::parse(raw)
    }
    .ok()?;
    let host = url.domain()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !host.contains('.')
        || host.ends_with(".local")
        || host.ends_with(".localhost")
        || url.as_str().len() > 4096
    {
        return None;
    }
    Some(Arc::from(url.as_str()))
}

/// 只有一对明确的像素尺寸才能计算宽高比。百分比、零、负数和溢出值都沿用原有占位方式。
fn image_dimensions(width: &str, height: &str) -> Option<[u16; 2]> {
    let pixels = |raw: &str| {
        let raw = raw.trim();
        raw.strip_suffix("px")
            .unwrap_or(raw)
            .trim_end()
            .parse::<u16>()
            .ok()
            .filter(|n| *n > 0)
    };
    Some([pixels(width)?, pixels(height)?])
}

/// 只提取块级元素的居中标志。内联 text-align 优先于 align，嵌套段落可显式恢复普通排版。
/// 值按固定关键字匹配，不解释其余 CSS、选择器、表达式或资源地址。
fn paragraph_centered(style: &str, align: &str, inherited: bool) -> bool {
    let alignment = |value: &str| {
        let value = value.trim();
        if value.eq_ignore_ascii_case("center") {
            Some(true)
        } else if ["left", "start", "right", "end", "justify"]
            .iter()
            .any(|key| value.eq_ignore_ascii_case(key))
        {
            Some(false)
        } else {
            None
        }
    };
    style
        .rsplit(';')
        .find_map(|entry| {
            let (name, value) = entry.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("text-align") {
                alignment(value)
            } else {
                None
            }
        })
        .or_else(|| alignment(align))
        .unwrap_or(inherited)
}

fn parse(source: Source, website: &str, body: &str, job: &Job) -> Result<Vec<Block>> {
    // Markdown 和原生 HTML 进入同一个静态解析器。限制原文、展开大小和标签数量，防止畸形页面卡住排版。
    ensure!(
        body.len() <= 512 * 1024 && !body.contains('\0'),
        "项目介绍过长或包含无效字符。"
    );
    let mut markup = String::new();
    match source {
        Source::CurseForge => markup.push_str(body),
        Source::Modrinth | Source::Ftb => {
            let flags =
                Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
            html::push_html(&mut markup, Parser::new_ext(body, flags));
        }
        Source::AtLauncher => {
            // ATLauncher 的公开目录返回纯文本，保留换行，尖括号不应开启 HTML 标签。
            for line in body.lines() {
                if !markup.is_empty() {
                    markup.push_str("<br>");
                }
                markup.push_str(
                    &line
                        .replace('&', "&amp;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;"),
                );
            }
        }
    }
    ensure!(
        markup.len() <= 1536 * 1024 && markup.matches('<').count() <= 16000,
        "项目介绍的排版过于复杂。"
    );
    job.check()?;
    let doc = Html::parse_fragment(&markup);
    let mut flow = Flow {
        base: Url::parse(website).context("项目主页无效。")?,
        source,
        job,
        blocks: vec![],
        paragraph: Paragraph::default(),
        count: 0,
        quotes: 0,
        lists: Vec::new(),
        space: false,
        pre: false,
        centered: false,
    };
    flow.node(doc.tree.root(), &Style::default(), 0)?;
    flow.finish();
    if matches!(flow.blocks.last(), Some(Block::Rule)) {
        flow.blocks.pop();
    }
    Ok(flow.blocks)
}

struct Flow<'a> {
    base: Url,
    source: Source,
    job: &'a Job,
    blocks: Vec<Block>,
    paragraph: Paragraph,
    count: usize,
    quotes: usize,
    lists: Vec<Option<usize>>,
    space: bool,
    pre: bool,
    centered: bool,
}

impl Flow<'_> {
    fn finish(&mut self) {
        // 空段和仅包含换行的容器不占空间。嵌套列表的项目标记保留到首个实际段落。
        self.space = false;
        if self.paragraph.spans.is_empty() {
            return;
        }
        // 仅将独占一段的视频链接变成播放器，句子中的超链接、代码与编号列表保持原样。
        if !self.pre
            && self.lists.is_empty()
            && let [span] = self.paragraph.spans.as_slice()
            && !span.style.code
            && let Some(link) = span.style.link.as_deref()
            && let Some(clip) = Video::parse(
                link,
                if link == span.text { "" } else { &span.text },
                "",
                &self.base,
                self.source,
            )
        {
            self.paragraph = Paragraph::default();
            self.blocks.push(Block::Video(clip));
            return;
        }
        self.paragraph.quote = self.quotes > 0;
        self.paragraph.indent = self.lists.len().min(4);
        self.paragraph.pre = self.pre;
        // 列表各行和序号共享固定缩进，代码块按原始空白排版，两者不跟随外层居中。
        self.paragraph.centered =
            self.centered && self.lists.is_empty() && self.paragraph.bullet.is_none() && !self.pre;
        self.blocks
            .push(Block::Text(std::mem::take(&mut self.paragraph)));
    }

    fn span(&mut self, content: &str, style: &Style) {
        if content.is_empty() {
            return;
        }
        // 折叠 HTML 的格式化空白，保留中文相邻标签之间原本没有空格的排版。
        let mut value = String::new();
        if self.pre {
            value.push_str(content);
        } else {
            for ch in content.chars() {
                if ch.is_whitespace() {
                    self.space = true;
                    continue;
                }
                if std::mem::take(&mut self.space)
                    && (!self.paragraph.spans.is_empty() || !value.is_empty())
                {
                    value.push(' ');
                }
                if !ch.is_control() {
                    value.push(ch);
                }
            }
        }
        if value.is_empty() {
            return;
        }
        if self.paragraph.spans.last().is_some_and(|s| {
            s.style.link.is_some() && style.link.is_some() && s.style.link != style.link
        }) {
            // 相邻的图形链接回退为文字后仍需容易区分，不能变成一个连续的点击区域。
            self.paragraph.spans.push(Span {
                text: "    ".into(),
                style: Style::default(),
            });
            value = value.trim_start().to_owned();
        }
        self.paragraph.spans.push(Span {
            text: value,
            style: style.clone(),
        });
    }

    fn inline(&mut self, raw: &str, style: &Style) {
        // 部分 ATLauncher 介绍和 FTB 段落直接写入网址，无需作者额外使用 Markdown 链接。
        static LINK: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"https://[^\s<>"']+"#).expect("内置 HTTPS 网址模式应当有效")
        });
        if style.link.is_some() || style.code || self.pre {
            self.span(raw, style);
            return;
        }
        let mut cursor = 0;
        for found in LINK.find_iter(raw) {
            let label = found
                .as_str()
                .trim_end_matches(['.', ',', ':', '!', ')', ']', '。', '，', '）']);
            let Some(link) = web_link(label, None) else {
                continue;
            };
            self.span(&raw[cursor..found.start()], style);
            self.span(
                label,
                &Style {
                    link: Some(link),
                    ..style.clone()
                },
            );
            cursor = found.start() + label.len();
        }
        self.span(&raw[cursor..], style);
    }

    fn illustration(
        &mut self,
        raw: &str,
        caption: &str,
        dimensions: Option<[u16; 2]>,
        style: &Style,
    ) {
        // 兼容作者直接将视频页填在 img.src 以及用海报链接到视频的两种写法。
        // 图片与链接只合成一张卡片，避免同一海报下再出现一行播放链接。
        if let Some(clip) = style
            .link
            .as_deref()
            .and_then(|link| Video::parse(link, caption, raw, &self.base, self.source))
            .or_else(|| Video::parse(raw, caption, "", &self.base, self.source))
        {
            self.finish();
            self.blocks.push(Block::Video(clip));
            return;
        }
        let link = web_link(raw, Some(&self.base));
        let media = link
            .as_deref()
            .and_then(|url| network::illustration_url(self.source, url));
        let label = caption.trim();
        if let Some(url) = media {
            self.finish();
            self.blocks.push(Block::Image(Picture {
                url: url.into(),
                preview: String::new(),
                caption: label.chars().take(384).collect(),
                link: style.link.clone(),
                dimensions,
            }));
        } else if let Some(target) = style.link.clone().or(link) {
            // 第三方徽章、视频封面或不允许自动加载的图床改用原链接，不向这些站点发送后台请求。
            let name = Url::parse(&target)
                .ok()
                .and_then(|u| u.domain().map(str::to_owned))
                .unwrap_or_default();
            self.span(
                if label.is_empty() { &name } else { label },
                &Style {
                    link: Some(target),
                    ..style.clone()
                },
            );
        } else if !label.is_empty() {
            self.span(label, style);
        }
    }

    fn node(&mut self, node: NodeRef<'_, Node>, inherited: &Style, depth: usize) -> Result<()> {
        self.count += 1;
        ensure!(
            depth <= 48 && self.count <= 24000 && self.blocks.len() < 4096,
            "项目介绍的嵌套过深或段落过多。"
        );
        if self.count.is_multiple_of(128) {
            self.job.check()?;
        }
        if let Node::Text(s) = node.value() {
            self.inline(s, inherited);
            return Ok(());
        }
        let el = node.value().as_element();
        let name = el.map_or("", |v| v.name());
        let attr = |key: &str| el.and_then(|v| v.attr(key)).unwrap_or("");
        // 忽略整个可执行、嵌入式或不可见子树。没有脚本、事件处理、样式表或本机文件读取。
        if matches!(
            name,
            "script"
                | "style"
                | "object"
                | "embed"
                | "template"
                | "head"
                | "link"
                | "svg"
                | "math"
                | "canvas"
                | "form"
                | "noscript"
                | "audio"
                | "button"
        ) || el.is_some_and(|v| v.attr("hidden").is_some())
            || attr("aria-hidden") == "true"
        {
            return Ok(());
        }
        let mut style = inherited.clone();
        let paragraph = matches!(
            name,
            "p" | "div"
                | "article"
                | "section"
                | "aside"
                | "header"
                | "blockquote"
                | "summary"
                | "details"
                | "center"
                | "figcaption"
                | "figure"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "ul"
                | "ol"
                | "li"
                | "pre"
                | "tr"
                | "table"
        );
        // 先结算上一段再应用当前块的对齐。块内的换行和图片可以拆段，但不能丢掉父级对齐。
        let parent_centered = self.centered;
        if paragraph {
            self.finish();
            self.centered = paragraph_centered(
                attr("style"),
                attr("align"),
                name == "center" || parent_centered,
            );
        }
        match name {
            "a" => style.link = web_link(attr("href"), Some(&self.base)),
            "b" | "strong" | "summary" => style.bold = true,
            "em" | "i" => style.italic = true,
            "s" | "del" | "strike" => style.strike = true,
            "code" | "kbd" => style.code = true,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.paragraph.heading = name.as_bytes()[1] - b'0';
            }
            "blockquote" => self.quotes += 1,
            "pre" => {
                self.pre = true;
                style.code = true;
            }
            "ul" => self.lists.push(None),
            "ol" => self
                .lists
                .push(Some(attr("start").parse::<u16>().unwrap_or(1) as usize)),
            "li" => {
                let index = self.lists.last_mut().and_then(Option::as_mut);
                self.paragraph.bullet = Some(index.map_or(0, |i| {
                    *i += 1;
                    *i - 1
                }));
            }
            "th" | "td" => {
                style.bold |= name == "th";
                if !self.paragraph.spans.is_empty() {
                    self.paragraph.spans.push(Span {
                        text: "      ".into(),
                        style: Style::default(),
                    });
                }
            }
            "br" => self.finish(),
            "hr" => {
                self.finish();
                if !self.blocks.is_empty() && !matches!(self.blocks.last(), Some(Block::Rule)) {
                    self.blocks.push(Block::Rule);
                }
            }
            "img" => {
                let label = if attr("alt").is_empty() {
                    attr("title")
                } else {
                    attr("alt")
                };
                let dimensions = image_dimensions(attr("width"), attr("height"));
                self.illustration(attr("src"), label, dimensions, &style);
            }
            "video" | "iframe" => {
                // 从 video/source 列表挑选首个支持的来源。不执行原有 iframe、脚本或事件。
                let sources = std::iter::once(attr("src")).chain(
                    node.children()
                        .filter_map(|child| child.value().as_element())
                        .filter(|el| name == "video" && el.name() == "source")
                        .filter_map(|el| el.attr("src")),
                );
                let mut fallback = None;
                for raw in sources {
                    if let Some(clip) =
                        Video::parse(raw, attr("title"), attr("poster"), &self.base, self.source)
                    {
                        self.finish();
                        self.blocks.push(Block::Video(clip));
                        return Ok(());
                    }
                    fallback = fallback.or_else(|| web_link(raw, Some(&self.base)));
                }
                // 未识别的来源仍由用户决定是否在浏览器打开，禁止作为内嵌页自动加载。
                if let Some(link) = fallback {
                    self.span(
                        "在原站打开视频",
                        &Style {
                            link: Some(link),
                            ..style
                        },
                    );
                }
                return Ok(());
            }
            _ => {}
        }
        for child in node.children() {
            self.node(child, &style, depth + 1)?;
        }
        if paragraph {
            self.finish();
            self.centered = parent_centered;
        }
        match name {
            "ul" | "ol" => {
                self.lists.pop();
            }
            "blockquote" => self.quotes -= 1,
            "pre" => self.pre = false,
            "li" => self.paragraph.bullet = None,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.paragraph.heading = 0,
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn article_keeps_content_and_rejects_active_elements() -> Result<()> {
        // 同时覆盖作者常用的 Markdown 引用链接、内嵌 HTML 和普通文本。全程不发出图片或网页请求。
        let job = Job::new(&egui::Context::default(), "读取项目介绍");
        let base = "https://modrinth.com/modpack/example";
        let blocks = parse(
            Source::Modrinth,
            base,
            r#"## 作者介绍

[![安装说明](https://unknown.invalid/image.png)][help]

- **第一项** &amp; 第二项
- [本地地址](file:///C:/example.txt)

[help]: https://example.com/help#installation
"#,
            &job,
        )?;
        let Block::Text(title) = &blocks[0] else {
            panic!("缺少标题")
        };
        assert_eq!(title.heading, 2);
        let Block::Text(link) = &blocks[1] else {
            panic!("第三方徽章应保留为文字入口")
        };
        assert_eq!(link.spans[0].text, "安装说明");
        assert_eq!(
            link.spans[0].style.link.as_deref(),
            Some("https://example.com/help#installation")
        );
        let Block::Text(item) = &blocks[2] else {
            panic!("缺少列表正文")
        };
        assert_eq!(item.bullet, Some(0));
        assert!(item.spans[0].style.bold);
        assert_eq!(
            item.spans
                .iter()
                .map(|s| s.text.as_str())
                .collect::<String>(),
            "第一项 & 第二项"
        );
        let Block::Text(local) = &blocks[3] else {
            panic!("缺少第二项")
        };
        assert!(local.spans.iter().all(|s| s.style.link.is_none()));
        let html = parse(
            Source::CurseForge,
            "https://www.curseforge.com/projects/52",
            r#"<script>skip()</script><p hidden>隐藏</p><p>图文&nbsp;介绍</p><img src="https://media.forgecdn.net/example.webp"><a href="javascript:void(0)">文字</a>"#,
            &job,
        )?;
        assert_eq!(html.len(), 3);
        assert!(matches!(&html[1],Block::Image(pic) if pic.url.ends_with("example.webp")));
        assert!(matches!(&html[2],Block::Text(p) if p.spans[0].style.link.is_none()));
        let at = parse(
            Source::AtLauncher,
            "https://atlauncher.com/pack/UserPack",
            "第一行\nhttps://example.com/go",
            &job,
        )?;
        assert_eq!(at.len(), 2);
        assert!(matches!(&at[1],Block::Text(p) if p.spans[0].style.link.is_some()));
        Ok(())
    }
}
