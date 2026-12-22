//! 左栏独立展示作者介绍。版本请求、分页及安装任务不会因图文错误或滚动而重启。
mod translation;
mod video;

use super::*;
use crate::packs::description::{self, Article, Block, Paragraph, Picture};
use egui::text::LayoutJob;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Reader {
    // 页面只持有解析后的不可变正文。缓存命中不复制整篇文章，译文仍按需独立生成。
    article: Option<Arc<Article>>,
    request: Option<Task<Arc<Article>>>,
    // 磁盘只提供占位正文。线上结果先到时随即取消磁盘读取，旧快照不能反向覆盖。
    local: Option<Task<Option<Arc<Article>>>>,
    // 单独记录是否需要核对正文，允许刷新或离开页面时保留旧稿与滚动位置。
    settled: bool,
    // FTB 等待清单时也只检查一次本地副本，未命中不随重绘循环读盘。
    checked: bool,
    failed: bool,
    // 原站确认后再补来的图库单独存放，不因多出几张截图而深拷贝已共享的长文。
    confirmed_gallery: Option<Vec<Picture>>,
    gallery_checked: bool,
    // 翻译仅属于当前详情。更换项目时与原文一起释放，旧任务的分批结果也无法进入新页面。
    translation: translation::Translation,
    // 同一篇介绍至多有一个活动视频，翻译只改变文字，不会重新打开播放器。
    player: video::Player,
    media: Media,
    // 视频封面可能来自当前网络无法访问的站点。单独排队，避免挡住后面的正文插图。
    posters: Media,
    // 预览图与点开放大的原图分开持有。离开放大视图时立即释放原图纹理和未完成的请求。
    enlarged: Media,
    selected: usize,
    zoom: Option<Zoom>,
    reset: bool,
    // 可变高度段落只在栏宽或 DPI 变化时整体重新测量。滚动时跳过屏幕以外的字形排版。
    metrics: (f32, f32),
    // 保存视口顶端所在的正文块与阅读比例，拖动、收栏和 DPI 变化后仍能接着阅读。
    anchor: Option<(usize, f32)>,
    heights: Vec<f32>,
}

enum Zoom {
    Gallery,
    Inline(Picture),
}

#[derive(Default)]
struct Media {
    entries: HashMap<String, Asset>,
    generation: u64,
}

struct Asset {
    pending: Option<Task<ColorImage>>,
    texture: Option<TextureHandle>,
    used: u64,
}

/// 所有图像解码都在后台完成。项目图标正方裁剪，介绍配图保留原始宽高比。
pub(super) fn decode(data: &[u8], thumbnail: bool, job: &Job) -> Result<ColorImage> {
    // 实例主封面保留原有 1440 × 960 上限，文章内的小图由对应可见区域单独指定上限。
    decode_fitted(data, thumbnail, [1440, 960], job)
}

fn decode_fitted(data: &[u8], thumbnail: bool, bounds: [u32; 2], job: &Job) -> Result<ColorImage> {
    let source = crate::io::decode_image(data, thumbnail)?;
    job.check()?;
    let (w, h) = (source.width(), source.height());
    let filter = image::imageops::FilterType::Triangle;
    let sized = if thumbnail {
        let side = w.min(h);
        source
            .crop_imm((w - side) / 2, (h - side) / 2, side, side)
            .resize_exact(100, 100, filter)
    } else if w > bounds[0] || h > bounds[1] {
        source.resize(bounds[0], bounds[1], filter)
    } else {
        source
    };
    job.check()?;
    Ok(ColorImage::from_rgba_unmultiplied(
        [sized.width() as usize, sized.height() as usize],
        &sized.into_rgba8(),
    ))
}

impl Media {
    fn poll(&mut self, ctx: &Context) {
        self.generation = self.generation.wrapping_add(1);
        for asset in self.entries.values_mut() {
            if let Some(result) = Task::take(&mut asset.pending) {
                // 不把可能包含查询参数的媒体地址写入日志或图形调试标记。
                if let Err(error) = &result {
                    eprintln!("项目配图未能加载，{error:#}");
                }
                asset.texture = result
                    .ok()
                    .map(|image| ctx.load_texture("项目配图", image, TextureOptions::LINEAR));
            }
        }
        // 仅保留约两到三张常规可见配图的滚动缓冲，超过后先回收已滚出视口的纹理。
        let mut pixels = self
            .entries
            .values()
            .filter_map(|s| s.texture.as_ref())
            .map(|t| t.size()[0] * t.size()[1])
            .sum::<usize>();
        while pixels > 768_000 {
            let Some((_, asset)) = self
                .entries
                .iter_mut()
                .filter(|(_, v)| v.texture.is_some() && v.used + 1 < self.generation)
                .min_by_key(|(_, v)| v.used)
            else {
                break;
            };
            let size = asset.texture.take().expect("已筛选的图片").size();
            pixels -= size[0] * size[1];
            asset.used = 0;
        }
        self.entries.retain(|_, asset| asset.used != 0);
    }

    fn texture(
        &mut self,
        ctx: &Context,
        source: Source,
        pic: &Picture,
        area: Vec2,
        enlarged: bool,
    ) -> Option<TextureHandle> {
        if let Some(asset) = self.entries.get_mut(&pic.url) {
            asset.used = self.generation;
            return asset.texture.clone();
        }
        // 让同一正文内的解码串行完成，降低高分辨率原图展开时的瞬时占用。
        if self.entries.values().any(|e| e.pending.is_some()) {
            return None;
        }
        // 根据逻辑尺寸与屏幕 DPI 生成纹理，进入放大视图后才申请高分辨率图片。
        let pixels = area * ctx.pixels_per_point();
        let limit = if enlarged { [1440, 960] } else { [960, 720] };
        let bounds = [
            (pixels.x.ceil() as u32).clamp(1, limit[0]),
            (pixels.y.ceil() as u32).clamp(1, limit[1]),
        ];
        let picture = pic.clone();
        let pending = Task::start(ctx, "读取项目配图", move |job| {
            // 普通浏览优先采用平台提供的预览图。点开放大时优先原图，不可用时仍能回退显示。
            let (first, fallback) = if enlarged || picture.preview.is_empty() {
                (&picture.url, &picture.preview)
            } else {
                (&picture.preview, &picture.url)
            };
            let load = |url: &str| {
                decode_fitted(&description::image(source, url, job)?, false, bounds, job)
            };
            match load(first) {
                Err(_) if !job.cancelled() && !fallback.is_empty() => load(fallback),
                result => result,
            }
        });
        self.entries.insert(
            pic.url.clone(),
            Asset {
                pending: Some(pending),
                texture: None,
                used: self.generation,
            },
        );
        None
    }

    fn failed(&self, pic: &Picture) -> bool {
        self.entries
            .get(&pic.url)
            .is_some_and(|s| s.texture.is_none() && s.pending.is_none())
    }
}

const INLINE_MAX_HEIGHT: f32 = 560.;

/// 正文占位和实图使用相同的尺寸上限，窄栏按比例缩小，徽章等小图保留自己的宽度。
fn inline_size(size: Vec2, width: f32) -> Vec2 {
    let limit = vec2(width, INLINE_MAX_HEIGHT);
    let scale = (limit / size).min_elem().min(1.);
    (size * scale).max(Vec2::splat(1.)).min(limit)
}

/// 返回实际绘制的区域，声明宽高比与原图不符时，图片两侧或上下的留白不参与点击。
fn paint_picture(ui: &Ui, texture: &TextureHandle, area: Rect, cover: bool) -> Rect {
    let size = texture.size_vec2();
    let ratio = area.size() / size;
    let scale = if cover {
        ratio.max_elem()
    } else {
        ratio.min_elem()
    };
    let region = Rect::from_center_size(area.center(), size * scale);
    let clipped = area.intersect(region);
    let uv = Rect::from_min_max(
        ((clipped.min - region.min) / region.size()).to_pos2(),
        ((clipped.max - region.min) / region.size()).to_pos2(),
    );
    Image::new((texture.id(), clipped.size()))
        .uv(uv)
        .corner_radius(CORNER_RADIUS)
        .paint_at(ui, clipped);
    clipped
}

// 介绍、画廊与大图共用等待进度条，滚出可见区后由进度绘制器停止请求刷新。
fn waiting(ui: &Ui, key: &str, center: Pos2) {
    liquid::progress(
        ui,
        ui.id().with(("article-loading", key)),
        Rect::from_center_size(center, vec2(42., 6.)),
        None,
        MINT,
    );
}

fn tag_button(ui: &Ui, area: Rect, key: &str, tip: &str) -> bool {
    let response = hit(ui, area, ("picture", key), tip);
    // 只缩放按钮内的缓存图标，避免翻页时反复缩放或上传整张预览图。
    let heat = liquid::ease(
        ui.ctx(),
        response.id.with("tag-hover"),
        response.hovered() || response.has_focus(),
    );
    ui.painter().rect_filled(
        area,
        CORNER_RADIUS,
        Color32::from_rgba_unmultiplied(6, 18, 24, (168. + 62. * heat) as u8),
    );
    glyph(
        ui,
        key,
        centered(area.center(), 18. + 2. * heat),
        Color32::WHITE,
    );
    response.clicked()
}

fn turn(ui: &Ui, area: Rect, index: &mut usize, count: usize, zoom: bool) {
    if count < 2 {
        return;
    }
    let left = rect(area.left() + 10., area.center().y - 16., 32., 32.);
    let right = rect(area.right() - 42., area.center().y - 16., 32., 32.);
    // 鼠标或键盘均可连续查看。全屏查看时左右键只控制图库。
    let back = tag_button(ui, left, "back", "上一张")
        || zoom && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft));
    let next = tag_button(ui, right, "forward", "下一张")
        || zoom && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight));
    if back || next {
        *index = (*index + if back { count - 1 } else { 1 }) % count;
        ui.ctx().request_repaint();
    }
}

/// 统一处理所有来源的段落。以字符区间建立链接热区，跨行时分段命中，整段文字仍可选择复制。
fn paragraph(ui: &mut Ui, p: &Paragraph, app: &mut Launcher, height: &mut f32) {
    let width = ui.available_width();
    let start = ui.next_widget_position();
    if *height > 0. && !ui.is_rect_visible(rect(start.x, start.y, width, *height)) {
        ui.allocate_space(vec2(width, *height));
        return;
    }
    let quote = if p.quote { 15. } else { 0. };
    let inset = quote + p.indent as f32 * 19. + if p.pre { 12. } else { 0. };
    // 每一行都由 egui 在相同的内容宽度内对齐，自动换行后的末行也能独立居中。
    let alignment = if p.centered {
        Align::Center
    } else {
        Align::Min
    };
    let text_width = (width - inset - if p.pre { 12. } else { 0. }).max(20.);
    let mut job = LayoutJob::default();
    job.wrap.max_width = text_width;
    job.halign = alignment;
    job.break_on_newline = true;
    let size = match p.heading {
        1 => 21.,
        2 => 18.,
        3 => 16.,
        4.. => 15.,
        _ => 14.5,
    };
    let mut links = Vec::new();
    let mut chars = 0usize;
    for span in &p.spans {
        let style = &span.style;
        let color = if style.link.is_some() {
            MINT
        } else if p.heading != 0 || style.bold {
            TEXT
        } else if style.code {
            AMBER
        } else if p.quote {
            MUTED
        } else {
            TEXT.gamma_multiply(0.89)
        };
        let mut fmt = TextFormat {
            font_id: face(
                if style.code { 14. } else { size },
                p.heading > 0 || style.bold,
            ),
            color,
            italics: style.italic,
            line_height: Some(size + 7.),
            ..Default::default()
        };
        if style.strike {
            fmt.strikethrough = Stroke::new(1.0_f32, color);
        }
        if style.code && !p.pre {
            fmt.background = PANEL;
        }
        let end = chars + span.text.chars().count();
        if let Some(link) = &style.link {
            links.push((chars..end, link));
        }
        chars = end;
        job.append(&span.text, 0., fmt);
    }
    let galley = ui.painter().layout_job(job);
    let above = if p.pre {
        9.
    } else if p.heading > 0 {
        6.
    } else {
        0.
    };
    let block_height = above + galley.size().y + if p.pre { 9. } else { 0. };
    *height = block_height;
    let (id, block) = ui.allocate_space(vec2(width, block_height));
    if !ui.is_rect_visible(block) {
        return;
    }
    if p.quote {
        ui.painter().rect_filled(
            rect(block.left() + 1., block.top(), 3., block.height()),
            CORNER_RADIUS,
            OUTLINE,
        );
    }
    if p.pre {
        ui.painter().rect_filled(block, CORNER_RADIUS, PANEL);
    }
    let origin = block.left_top() + vec2(inset, above);
    if let Some(index) = p.bullet {
        if index == 0 {
            ui.painter()
                .circle_filled(origin + vec2(-11., 11.), 2.5, MINT);
        } else {
            line(
                ui,
                rect(origin.x - 34., origin.y, 28., 22.),
                &format!("{index}."),
                13.,
                true,
                MINT,
                Align::Max,
            );
        }
    }

    // 使用同一份 galley 绘制和定位。临时子容器不会把已分配的高度再次加入滚动布局。
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt(id)
            .layout(Layout::top_down(alignment))
            .max_rect(Rect::from_min_size(
                origin,
                vec2(text_width, galley.size().y),
            )),
    );
    let label = child.add(Label::new(galley.clone()).selectable(true));
    // 居中行的 row.pos.x 相对于标签中心计算。链接热区和选区都跟随真实标签的绘制原点。
    let origin = if p.centered {
        label.rect.center_top()
    } else {
        label.rect.left_top()
    };
    let mut row_start = 0;
    let mut first = 0;
    for (i, row) in galley.rows.iter().enumerate() {
        let end = row_start + row.char_count_excluding_newline();
        while first < links.len() && links[first].0.end <= row_start {
            first += 1;
        }
        for (range, target) in &links[first..] {
            if range.start >= end {
                break;
            }
            let x = row.x_offset(range.start.saturating_sub(row_start));
            let width = row.x_offset(range.end.min(end) - row_start) - x;
            if width <= 0. {
                continue;
            }
            let area = rect(
                origin.x + row.pos.x + x,
                origin.y + row.pos.y,
                width,
                row.height(),
            );
            let response = ui
                .interact(area, id.with((i, range.start)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(target.as_ref());
            // 链接下划线从中间向两边展开，滚出阅读区域的文字不再驱动动画。
            if ui.is_rect_visible(area) {
                let amount = liquid::ease(
                    ui.ctx(),
                    response.id.with("underline"),
                    response.hovered() || response.has_focus(),
                );
                let half = area.width() * 0.5 * amount;
                if half > 0. {
                    ui.painter().hline(
                        area.center().x - half..=area.center().x + half,
                        area.bottom() - 2.,
                        Stroke::new(1.0_f32, MINT.gamma_multiply(amount)),
                    );
                }
            }
            if response.clicked() {
                app.open_site(target);
            }
        }
        row_start += row.char_count_including_newline();
    }
}

/// 已核对的图库允许先于正文展示。译文只有在图片完全对应时才接管图注。
fn visible_gallery<'a>(
    doc: Option<&'a Article>,
    confirmed: Option<&'a [Picture]>,
) -> &'a [Picture] {
    let gallery = doc.map_or(&[][..], |article| article.gallery.as_slice());
    if let Some(pictures) = confirmed
        && !gallery
            .iter()
            .map(|p| &p.url)
            .eq(pictures.iter().map(|p| &p.url))
    {
        return pictures;
    }
    gallery
}

impl Reader {
    pub(super) fn clear(&mut self) {
        *self = Self {
            reset: true,
            ..Default::default()
        };
    }

    pub(super) fn leave(&mut self) {
        // 保留作者文本与原滚动位置，离开来源后不再下载或持有大图。
        self.request = None;
        if self.local.take().is_some() {
            self.checked = false;
        }
        self.translation.cancel();
        self.player = video::Player::default();
        self.zoom = None;
        self.media = Media::default();
        self.posters = Media::default();
        self.enlarged = Media::default();
    }

    /// 详情工具栏只负责摆放操作入口，任务、缓存和当前语言均由阅读器持有。
    pub(super) fn translation_button(&mut self, ui: &Ui, right: f32, top: f32) -> f32 {
        self.translation.button(ui, right, top)
    }

    /// 主动刷新会先递增网络缓存轮次。这里只撤回上轮请求，直到新正文可用才替换旧稿。
    pub(super) fn refresh(&mut self) {
        self.request = None;
        self.local = None;
        self.settled = false;
        self.checked = false;
        self.failed = false;
        // 重新确认失败也保留已有截图。收到新的确认结果后再替换。
        self.gallery_checked = false;
    }

    fn publish(&mut self, doc: Arc<Article>) {
        // 更新同一篇介绍时保持当前位置。换稿后不能沿用旧图的下标或旧译文的段落高度。
        if self.article.is_some() {
            self.translation.replace_source();
            self.zoom = None;
            self.enlarged = Media::default();
            self.player = video::Player::default();
            self.selected = 0;
        } else {
            self.reset = true;
        }
        self.heights = vec![0.; doc.blocks.len()];
        self.article = Some(doc);
    }

    fn poll(&mut self, ctx: &Context, root: &Path, project: &packs::Project, querying: bool) {
        // 索引项目与已核对的项目共享编号。确认通知可能早于或晚于正文，独立接收一次即可。
        if !self.gallery_checked
            && let Some(pictures) = description::confirmed_gallery(project)
        {
            self.gallery_checked = true;
            self.confirmed_gallery = Some(pictures);
            self.selected = 0;
            self.zoom = None;
        }
        if !self.settled && !self.checked {
            self.checked = true;
            if let Some(article) = description::cached(root, project) {
                self.publish(article);
                self.settled = true;
            } else if self.article.is_none() {
                // 本机缓存与联网并行，避免机械硬盘或慢网互相阻塞。所有文件校验留在工作线程。
                let selected = project.clone();
                let root = root.to_owned();
                self.local = Some(Task::start(ctx, "读取本地项目介绍", move |job| {
                    description::restore(&root, &selected, job)
                }));
            }
        }
        // 仅 FTB 需等版本共用的清单。其他平台立即请求，不依赖项目确认、版本筛选或翻页。
        if !self.settled && self.request.is_none() && !(querying && project.source == Source::Ftb) {
            let selected = project.clone();
            let root = root.to_owned();
            self.request = Some(Task::start(ctx, "读取项目介绍", move |job| {
                description::load(&root, &selected, job)
            }));
        }
        if let Some(result) = Task::take(&mut self.request) {
            self.settled = true;
            match result {
                Ok(doc) if doc.error.is_none() => {
                    self.local = None;
                    self.publish(doc);
                }
                Ok(doc) => {
                    // 排版失败也可能拿到可用的图库。优先保留已有完整正文。
                    self.failed = true;
                    if let Some(error) = &doc.error {
                        eprintln!("项目介绍排版失败，{error}");
                    }
                    if self.article.is_none() {
                        self.publish(doc);
                    }
                }
                Err(error) => {
                    self.failed = true;
                    eprintln!("读取项目介绍失败，{error:#}");
                }
            }
        }
        if let Some(result) = Task::take(&mut self.local) {
            match result {
                Ok(Some(doc)) => self.publish(doc),
                Ok(None) => (),
                Err(error) => eprintln!("忽略不可用的项目介绍缓存，{error:#}"),
            }
        }
        // 失败时也保留原先的摘要与翻译入口，避免自动重复发送请求。
        if self.settled && self.local.is_none() && self.article.is_none() {
            self.publish(Arc::new(Article::default()));
        }
        // 目录摘要不是最终正文，等正文成功或明确失败后再处理排队的翻译请求。
        if project.kind == Kind::Pack
            && self.settled
            && self.local.is_none()
            && let Some(original) = self.article.as_ref()
        {
            // 直接复用阅读器保存的视口位置。点击时先翻当前段落和后文，再补齐前面的段落。
            let first_text = self.anchor.map_or(0, |(index, _)| index);
            self.translation.poll(
                ctx,
                original,
                self.confirmed_gallery.as_deref(),
                &self.heights,
                &project.description,
                first_text,
            );
        }
        self.media.poll(ctx);
        self.posters.poll(ctx);
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        app: &mut Launcher,
        area: Rect,
        project: &packs::Project,
        querying: bool,
    ) {
        self.poll(ui.ctx(), &app.lib.root, project, querying);
        let mut column = ui.new_child(
            UiBuilder::new()
                .max_rect(area)
                .id_salt(("introduction", project.source, &project.id))
                .layout(Layout::top_down(Align::Min)),
        );
        column.set_clip_rect(area.intersect(ui.clip_rect()));
        column.spacing_mut().item_spacing.y = 0.;
        let mut scroll = ScrollArea::vertical()
            .id_salt("article-scroll")
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.reset) {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let mut retry = false;
        let previous = self.anchor.take();
        // 译文可能在阅读过程中陆续抵达。以原段落定位，避免上一屏译完后正在看的内容跳走。
        // 用户此时正在滚动则优先执行本次滚动，不能用旧位置抵消滚轮输入。
        let translated = self.translation.take_reflow()
            && ui.input(|input| {
                input.smooth_scroll_delta.y == 0. && !input.pointer.is_decidedly_dragging()
            });
        let mut restore = None;
        let mut view = scroll.show(&mut column, |ui| {
            let origin = ui.next_widget_position().y;
            // 给浮动滚动条留白，即使正文含超长网址也不会挤入右栏。
            let width = (ui.available_width() - 12.).max(1.);
            ui.set_width(width);
            let key = (width, ui.ctx().pixels_per_point());
            let resized = self.metrics != key;
            if resized {
                self.heights.fill(0.);
                self.translation.invalidate_layout();
                self.metrics = key;
            }
            let source = project.source;
            // 首批译文到达前保持原文可读。图库始终沿用原始索引与图片缓存，切换语言不重载。
            let (doc, heights) = match self.translation.visible() {
                Some((translated, heights)) => (Some(translated), heights),
                None => (self.article.as_deref(), self.heights.as_mut_slice()),
            };
            let gallery = visible_gallery(doc, self.confirmed_gallery.as_deref());
            if !gallery.is_empty() {
                self.selected = self.selected.min(gallery.len() - 1);
                // 图库高度与可视区一起变化，初次打开即可读到介绍，不让大图独占小窗口。
                let height = if self.media.failed(&gallery[self.selected]) {
                    64.
                } else {
                    (width * 0.44).min(area.height() * 0.44).max(108.)
                };
                let (_, frame) = ui.allocate_space(vec2(width, height));
                if ui.is_rect_visible(frame) {
                    let picture = &gallery[self.selected];
                    // 画廊使用居中裁切，给窄长截图留出额外的垂直像素，避免先压扁再放大。
                    let img = self.media.texture(
                        ui.ctx(),
                        source,
                        picture,
                        vec2(width, width.max(height).min(560.)),
                        false,
                    );
                    ui.painter().rect_filled(frame, CORNER_RADIUS, PANEL);
                    if let Some(image) = img {
                        // 图片单独淡入，翻页键、页码与下方图文保持清晰。
                        let opacity = ui.opacity();
                        liquid::page(ui, "article-gallery", &picture.url);
                        paint_picture(ui, &image, frame, true);
                        ui.set_opacity(opacity);
                        let hotspot = if gallery.len() > 1 {
                            frame.shrink2(vec2(47., 0.))
                        } else {
                            frame
                        };
                        let response = ui
                            .interact(hotspot, ui.id().with("enlarge"), Sense::click())
                            .on_hover_cursor(CursorIcon::ZoomIn);
                        if response.clicked() {
                            self.zoom = Some(Zoom::Gallery);
                        }
                        if !picture.caption.is_empty() {
                            response.on_hover_text(&picture.caption);
                        }
                    } else if self.media.failed(picture) {
                        if tag_button(ui, centered(frame.center(), 34.), "refresh", "重新加载图片")
                        {
                            self.media.entries.remove(&picture.url);
                        }
                    } else {
                        waiting(ui, "gallery", frame.center());
                    }
                    let count = gallery.len();
                    if count > 1 && !self.media.failed(picture) {
                        let badge = rect(frame.right() - 66., frame.bottom() - 34., 56., 24.);
                        ui.painter()
                            .rect_filled(badge, CORNER_RADIUS, Color32::from_black_alpha(153));
                        line(
                            ui,
                            badge,
                            &format!("{} / {count}", self.selected + 1),
                            12.,
                            true,
                            Color32::WHITE,
                            Align::Center,
                        );
                    }
                    if count > 1 {
                        turn(ui, frame, &mut self.selected, count, false);
                    }
                }
                ui.add_space(14.);
            }
            // 长文来自接口原文。只在未准备好、正文为空或接口失败时显示目录摘要，避免同一介绍出现两次。
            let empty = doc.is_none_or(|article| article.blocks.is_empty());
            if empty && !project.description.is_empty() {
                ui.add(
                    Label::new(
                        RichText::new(&project.description)
                            .font(face(15., false))
                            .color(TEXT),
                    )
                    .wrap(),
                );
                ui.add_space(14.);
            }
            // 当译文只有摘要时，仍可独立重试原始详情接口，不再重复输出列表中的原文摘要。
            if self.failed {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        MUTED,
                        if empty {
                            "完整介绍暂时无法加载"
                        } else {
                            "更新介绍失败"
                        },
                    );
                    retry = icon(ui, "refresh", "重试介绍").clicked();
                });
                if !empty {
                    ui.add_space(10.);
                }
            } else if doc.is_none() {
                let (_, row) = ui.allocate_space(vec2(ui.available_width(), 17.));
                waiting(ui, "description", row.center());
            } else if empty && project.description.is_empty() {
                ui.colored_label(MUTED, "作者暂未提供介绍。");
            }
            if let Some(article) = doc {
                for (i, block) in article.blocks.iter().enumerate() {
                    if i > 0 {
                        ui.add_space(10.);
                    }
                    // 移动分隔线会改变上方所有段落的高度，原有的像素偏移不再代表阅读位置。
                    // 使用实际排版高度，图片、译文、屏幕之外的占位块按相同规则折算。
                    let top = ui.next_widget_position().y;
                    let mut locate = |bottom: f32| {
                        let height = (bottom - top + 10.).max(1.);
                        if (resized || translated)
                            && let Some((id, fraction)) = previous
                            && id == i
                        {
                            restore = Some(top - origin + height * fraction);
                        }
                        if top <= area.top() && area.top() < top + height {
                            self.anchor = Some((i, (area.top() - top) / height));
                        }
                    };
                    match block {
                        Block::Text(p) => paragraph(ui, p, app, &mut heights[i]),
                        Block::Rule => {
                            let (_, r) = ui.allocate_space(vec2(width, 8.));
                            ui.painter().hline(
                                r.x_range(),
                                r.center().y,
                                Stroke::new(1.0_f32, OUTLINE),
                            );
                        }
                        Block::Video(clip) => {
                            self.player
                                .preview(ui, app, &mut self.posters, source, clip, width);
                        }
                        Block::Image(picture) => {
                            let height = &mut heights[i];
                            let start = ui.next_widget_position();
                            // 首帧就按作者提供的尺寸计算离屏图片高度，避免滚动到图片时才大幅推移下文。
                            // 没有尺寸时沿用原来的估计值，加载过或已回退为文字时优先复用实测高度。
                            let declared = picture
                                .dimensions
                                .map(|[w, h]| inline_size(vec2(f32::from(w), f32::from(h)), width));
                            let mut placeholder = declared.unwrap_or(vec2(width, width * 0.4));
                            if *height > 0. {
                                placeholder.y = *height;
                            }
                            let row = vec2(width, placeholder.y);
                            if !ui.is_rect_visible(Rect::from_min_size(start, row)) {
                                ui.allocate_space(row);
                                locate(ui.next_widget_position().y);
                                continue;
                            }
                            let texture = self.media.texture(
                                ui.ctx(),
                                source,
                                picture,
                                vec2(width, INLINE_MAX_HEIGHT),
                                false,
                            );
                            if let Some(texture) = texture {
                                // 声明尺寸只决定版面。按纹理实际比例完整绘制，避免 DPI 或解码缩放引起跳动。
                                let size = declared
                                    .unwrap_or_else(|| inline_size(texture.size_vec2(), width));
                                *height = size.y;
                                let (id, frame) = ui.allocate_space(vec2(width, *height));
                                let frame = Rect::from_center_size(frame.center(), size);
                                let frame = paint_picture(ui, &texture, frame, false);
                                let r = ui.interact(frame, id, Sense::click());
                                if let Some(target) = &picture.link {
                                    if r.on_hover_cursor(CursorIcon::PointingHand)
                                        .on_hover_text(target.as_ref())
                                        .clicked()
                                    {
                                        app.open_site(target);
                                    }
                                } else if r.on_hover_cursor(CursorIcon::ZoomIn).clicked() {
                                    self.zoom = Some(Zoom::Inline(picture.clone()));
                                }
                            } else if self.media.failed(picture) {
                                // 单幅图损坏只退回替代文字和原链接，不吞掉其余段落或产生巨大空白。
                                let label = if picture.caption.is_empty() {
                                    "查看原图"
                                } else {
                                    &picture.caption
                                };
                                let target = picture.link.as_deref().unwrap_or(&picture.url);
                                let response = ui
                                    .add(Link::new(RichText::new(label).color(MINT)))
                                    .on_hover_text(target);
                                *height = response.rect.height();
                                if response.clicked() {
                                    app.open_site(target);
                                }
                            } else {
                                let (_, frame) = ui.allocate_space(row);
                                let frame = Rect::from_center_size(frame.center(), placeholder);
                                ui.painter().rect_filled(frame, CORNER_RADIUS, PANEL);
                                if frame.size().min_elem() >= 24. {
                                    glyph(ui, "photo", centered(frame.center(), 24.), MUTED);
                                }
                            }
                        }
                    }
                    locate(ui.next_widget_position().y);
                }
            }
            ui.add_space(12.);
        });
        if let Some(offset) = restore {
            // 到达结尾时以最后一行可见为准。仅当偏移确实改变才重排，不打断普通滚轮操作。
            let end = (view.content_size.y - view.inner_rect.height()).max(0.);
            let target = offset.clamp(0., end);
            if (target - view.state.offset.y).abs() > 0.5 {
                view.state.offset.y = target;
                view.state.store(ui.ctx(), view.id);
                self.anchor = previous;
                ui.ctx().request_discard("正文重新排版后对齐原段落");
            }
        }
        // 仅当下方仍有正文时渐隐最后一行，抵达文末后完全展示尾段和链接。
        if view.state.offset.y + view.inner_rect.height() + 1. < view.content_size.y {
            let fade = rect(area.left(), area.bottom() - 20., area.width() - 10., 20.);
            let mut mesh = Mesh::default();
            mesh.colored_vertex(fade.left_top(), Color32::TRANSPARENT);
            mesh.colored_vertex(fade.right_top(), Color32::TRANSPARENT);
            mesh.colored_vertex(fade.right_bottom(), BG);
            mesh.colored_vertex(fade.left_bottom(), BG);
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            ui.painter().add(Shape::mesh(mesh));
        }
        if retry {
            self.refresh();
            ui.ctx().request_repaint();
        }
        self.viewer(ui.ctx(), project.source);
        #[cfg(windows)]
        self.player.show(ui.ctx(), app);
    }

    fn viewer(&mut self, ctx: &Context, source: Source) {
        // 使用详情页当前显示的语言读取图注。图片缓存和选中下标在两个版本间共用。
        let doc = self
            .translation
            .visible()
            .map(|(article, _)| article)
            .or(self.article.as_deref());
        let Some(zoom) = &self.zoom else {
            return;
        };
        let gallery = visible_gallery(doc, self.confirmed_gallery.as_deref());
        let pic = match zoom {
            Zoom::Gallery => {
                let Some(picture) = gallery.get(self.selected) else {
                    self.zoom = None;
                    return;
                };
                picture
            }
            Zoom::Inline(picture) => picture,
        };
        let size = ctx.content_rect().size() - vec2(64., 94.);
        // 翻页时只保留当前放大图。加载期间可继续查看正文中的缩略图。
        self.enlarged.entries.retain(|url, _| url == &pic.url);
        self.enlarged.poll(ctx);
        let mut close = false;
        let dialog = Modal::new(Id::new("project-lightbox"))
            .frame(Frame::NONE.inner_margin(8.).fill(BG).corner_radius(CORNER_RADIUS))
            .show(ctx, |ui| {
                // 放大浏览时只过渡图片，新纹理替换同一张缩略图时延续当前进度。
                let opacity = ui.opacity();
                liquid::page(ui, "article-lightbox", &pic.url);
                // 放大图用包含模式，不裁掉截图里的文字、菜单或游戏边缘。
                let (id, frame) = ui.allocate_space(size);
                if let Some(texture) = self.enlarged.texture(ctx, source, pic, size, true) {
                    paint_picture(ui, &texture, frame, false);
                    close = ui
                        .interact(frame, id, Sense::click())
                        .on_hover_cursor(CursorIcon::ZoomOut)
                        .clicked();
                } else if self.enlarged.failed(pic) {
                    if tag_button(ui, centered(frame.center(), 36.), "refresh", "重新加载图片")
                    {
                        self.enlarged.entries.remove(&pic.url);
                    }
                } else {
                    if let Some(texture) = self
                        .media
                        .entries
                        .get(&pic.url)
                        .and_then(|a| a.texture.as_ref())
                    {
                        paint_picture(ui, texture, frame, false);
                    }
                    waiting(ui, "lightbox", frame.center());
                }
                ui.set_opacity(opacity);
                close |= tag_button(
                    ui,
                    rect(frame.right() - 44., frame.top() + 10., 34., 34.),
                    "close",
                    "关闭图片",
                );
                let (_, caption) = ui.allocate_space(vec2(size.x, 28.));
                line(
                    ui,
                    caption.shrink2(vec2(8., 0.)),
                    &pic.caption,
                    14.,
                    false,
                    TEXT,
                    Align::Center,
                );
                if matches!(zoom, Zoom::Gallery) {
                    turn(ui, frame, &mut self.selected, gallery.len(), true);
                }
            });
        if close || dialog.should_close() {
            self.zoom = None;
            self.enlarged = Media::default();
        }
    }
}
