//! 左栏独立展示作者介绍。版本请求、分页及安装任务不会因图文错误或滚动而重启。
use super::*;
use crate::packs::description::{self, Article, Block, Paragraph, Picture};
use eframe::egui::text::LayoutJob;

/// 两栏始终使用同一个分界位置。小窗口保留足够的版本名和输入框空间，大窗口限制段落行长。
pub(super) fn boundary(area: Rect) -> f32 {
    let width = area.width() - 64.;
    area.left() + 32. + (width * 0.575).clamp(390., 790.)
}

#[derive(Default)]
pub(super) struct Reader {
    article: Option<Article>,
    request: Option<Task<Article>>,
    failed: String,
    media: Media,
    selected: usize,
    zoom: Option<Zoom>,
    reset: bool,
    // 可变高度段落只在栏宽或 DPI 变化时整体重新测量。滚动时跳过屏幕以外的字形排版。
    metrics: (f32, f32),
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
    let source = crate::io::decode_image(data, thumbnail)?;
    job.check()?;
    let (w, h) = (source.width(), source.height());
    let filter = image::imageops::FilterType::Triangle;
    let sized = if thumbnail {
        let side = w.min(h);
        source
            .crop_imm((w - side) / 2, (h - side) / 2, side, side)
            .resize_exact(100, 100, filter)
    } else if w > 1440 || h > 960 {
        source.resize(1440, 960, filter)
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
        // 当前页只缓存适量的解码纹理，滚过大量截图时优先回收最久未查看的纹理。
        let mut pixels = self
            .entries
            .values()
            .filter_map(|s| s.texture.as_ref())
            .map(|t| t.size()[0] * t.size()[1])
            .sum::<usize>();
        while pixels > 6_000_000 {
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

    fn texture(&mut self, ctx: &Context, source: Source, pic: &Picture) -> Option<TextureHandle> {
        if let Some(asset) = self.entries.get_mut(&pic.url) {
            asset.used = self.generation;
            return asset.texture.clone();
        }
        // 同时最多处理两张可见配图，不能挤占版本查询和用户发起的下载。
        if self
            .entries
            .values()
            .filter(|e| e.pending.is_some())
            .count()
            >= 2
        {
            return None;
        }
        let picture = pic.clone();
        let pending = Task::start(ctx, "读取项目配图", move |job| {
            let load = |url: &str| decode(&description::image(source, url, job)?, false, job);
            match load(&picture.url) {
                Err(_) if !job.cancelled() && !picture.preview.is_empty() => load(&picture.preview),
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

/// 计算等比包含或居中封面的实际坐标。列表内优先展现主画面，放大时保证整张原图都可见。
fn paint_picture(ui: &Ui, texture: &TextureHandle, area: Rect, cover: bool) {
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
        .corner_radius(10)
        .paint_at(ui, clipped);
}

fn tag_button(ui: &Ui, area: Rect, key: &str, tip: &str) -> bool {
    let response = hit(ui, area, ("picture", key), tip);
    let active = response.hovered() || response.has_focus();
    ui.painter().rect_filled(
        area,
        8,
        Color32::from_rgba_unmultiplied(6, 18, 24, if active { 230 } else { 168 }),
    );
    glyph(
        ui,
        key,
        centered(area.center(), 18.),
        if active { MINT } else { TEXT },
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
    let mut job = LayoutJob::default();
    job.wrap.max_width = (width - inset - if p.pre { 12. } else { 0. }).max(20.);
    job.break_on_newline = true;
    let size = match p.heading {
        1 => 23.,
        2 => 20.,
        3 => 17.,
        4.. => 16.,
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
            Color32::from_rgb(208, 222, 228)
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
            2,
            OUTLINE,
        );
    }
    if p.pre {
        ui.painter().rect_filled(block, 8, PANEL);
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
            .max_rect(Rect::from_min_size(origin, galley.size())),
    );
    child.add(Label::new(galley.clone()).selectable(true));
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
            if response.hovered() || response.has_focus() {
                ui.painter().hline(
                    area.x_range(),
                    area.bottom() - 2.,
                    Stroke::new(1.0_f32, MINT),
                );
            }
            if response.clicked() {
                app.open_site(target);
            }
        }
        row_start += row.char_count_including_newline();
    }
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
        self.zoom = None;
        self.media = Media::default();
    }

    fn poll(&mut self, ctx: &Context, project: &packs::Project, querying: bool) {
        if let Some(result) = Task::take(&mut self.request) {
            match result {
                Ok(doc) => {
                    // 正文到达前可能已经滚动过摘要。仅在首次换入正文时回到开头，翻版本页不触及这里。
                    self.reset = true;
                    self.heights = vec![0.; doc.blocks.len()];
                    self.article = Some(doc);
                }
                Err(error) => {
                    eprintln!("读取整合包介绍失败，{error:#}");
                    self.failed = format!("{error:#}");
                }
            }
        }
        // FTB 和 ATLauncher 的版本与正文来自同一清单，等待版本请求填充缓存，避免同时重复下载。
        let shared = matches!(project.source, Source::Ftb | Source::AtLauncher);
        if self.article.is_none()
            && self.request.is_none()
            && self.failed.is_empty()
            && !(querying && shared)
        {
            let selected = project.clone();
            self.request = Some(Task::start(ctx, "读取项目介绍", move |job| {
                description::load(&selected, job)
            }));
        }
        self.media.poll(ctx);
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        app: &mut Launcher,
        area: Rect,
        project: &packs::Project,
        querying: bool,
    ) {
        self.poll(ui.ctx(), project, querying);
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
        let view = scroll.show(&mut column, |ui| {
            // 给浮动滚动条留白，即使正文含超长网址也不会挤入右栏。
            let width = (ui.available_width() - 12.).max(1.);
            ui.set_width(width);
            let key = (width, ui.ctx().pixels_per_point());
            if self.metrics != key {
                self.heights.fill(0.);
                self.metrics = key;
            }
            let source = project.source;
            let doc = self.article.as_ref();
            if let Some(article) = doc
                && !article.gallery.is_empty()
            {
                // 图库高度与可视区一起变化，初次打开即可读到介绍，不让大图独占小窗口。
                let height = if self.media.failed(&article.gallery[self.selected]) {
                    64.
                } else {
                    (width * 0.455).min(area.height() * 0.49).max(108.)
                };
                let (_, frame) = ui.allocate_space(vec2(width, height));
                if ui.is_rect_visible(frame) {
                    let picture = &article.gallery[self.selected];
                    let img = self.media.texture(ui.ctx(), source, picture);
                    ui.painter().rect_filled(frame, 10, PANEL);
                    if let Some(image) = img {
                        paint_picture(ui, &image, frame, true);
                        let hotspot = if article.gallery.len() > 1 {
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
                        ui.put(centered(frame.center(), 24.), Spinner::new().color(MINT));
                    }
                    let count = article.gallery.len();
                    if count > 1 && !self.media.failed(picture) {
                        let badge = rect(frame.right() - 66., frame.bottom() - 34., 56., 24.);
                        ui.painter()
                            .rect_filled(badge, 8, Color32::from_black_alpha(153));
                        line(
                            ui,
                            badge,
                            &format!("{} / {count}", self.selected + 1),
                            12.,
                            true,
                            TEXT,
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
            if doc.is_none_or(|article| article.blocks.is_empty()) {
                if !project.description.is_empty() {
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
                if !self.failed.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(MUTED, "完整介绍暂时无法加载")
                            .on_hover_text(&self.failed);
                        retry = icon(ui, "refresh", "重试介绍").clicked();
                    });
                } else if doc.is_none() {
                    ui.horizontal(|ui| {
                        ui.add(Spinner::new().color(MINT).size(17.));
                    });
                } else if project.description.is_empty() {
                    ui.colored_label(MUTED, "作者暂未提供介绍。");
                }
            }
            if let Some(article) = doc {
                for (i, block) in article.blocks.iter().enumerate() {
                    if i > 0 {
                        ui.add_space(10.);
                    }
                    match block {
                        Block::Text(p) => paragraph(ui, p, app, &mut self.heights[i]),
                        Block::Rule => {
                            let (_, r) = ui.allocate_space(vec2(width, 8.));
                            ui.painter().hline(
                                r.x_range(),
                                r.center().y,
                                Stroke::new(1.0_f32, OUTLINE),
                            );
                        }
                        Block::Image(picture) => {
                            let height = &mut self.heights[i];
                            let start = ui.next_widget_position();
                            let estimated = if *height > 0. { *height } else { width * 0.4 };
                            if !ui.is_rect_visible(rect(start.x, start.y, width, estimated)) {
                                ui.allocate_space(vec2(width, estimated));
                                continue;
                            }
                            let texture = self.media.texture(ui.ctx(), source, picture);
                            if let Some(texture) = texture {
                                let size = texture.size_vec2();
                                *height = (size.y * (width / size.x).min(1.)).min(560.);
                                let (id, frame) = ui.allocate_space(vec2(width, *height));
                                let span = (*height * size.x / size.y).min(width);
                                let frame =
                                    Rect::from_center_size(frame.center(), vec2(span, *height));
                                paint_picture(ui, &texture, frame, false);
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
                                let (_, frame) = ui.allocate_space(vec2(width, estimated));
                                ui.painter().rect_filled(frame, 10, PANEL);
                                glyph(ui, "photo", centered(frame.center(), 24.), MUTED);
                            }
                        }
                    }
                }
            }
            ui.add_space(12.);
        });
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
            self.clear();
        }
        self.viewer(ui.ctx(), project.source);
    }

    fn viewer(&mut self, ctx: &Context, source: Source) {
        let (Some(zoom), Some(article)) = (&self.zoom, &self.article) else {
            return;
        };
        let pic = match zoom {
            Zoom::Gallery => &article.gallery[self.selected],
            Zoom::Inline(picture) => picture,
        };
        let size = ctx.content_rect().size() - vec2(64., 94.);
        let mut close = false;
        let dialog = Modal::new(Id::new("project-lightbox"))
            .frame(Frame::NONE.inner_margin(8.).fill(BG).corner_radius(14))
            .show(ctx, |ui| {
                // 放大图用包含模式，不裁掉截图里的文字、菜单或游戏边缘。
                let (id, frame) = ui.allocate_space(size);
                if let Some(texture) = self.media.texture(ctx, source, pic) {
                    paint_picture(ui, &texture, frame, false);
                    close = ui
                        .interact(frame, id, Sense::click())
                        .on_hover_cursor(CursorIcon::ZoomOut)
                        .clicked();
                } else if self.media.failed(pic) {
                    if tag_button(ui, centered(frame.center(), 36.), "refresh", "重新加载图片")
                    {
                        self.media.entries.remove(&pic.url);
                    }
                } else {
                    ui.put(centered(frame.center(), 30.), Spinner::new().color(MINT));
                }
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
                    turn(ui, frame, &mut self.selected, article.gallery.len(), true);
                }
            });
        if close || dialog.should_close() {
            self.zoom = None;
        }
    }
}
