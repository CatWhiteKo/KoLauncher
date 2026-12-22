//! 正文里的视频只在点击后播放。预览图复用文章的图片缓存，不提前创建网页控件。
use super::*;
use crate::packs::description::Video;

const ASPECT: f32 = 16. / 9.;

#[derive(Default)]
pub(super) struct Player {
    // 桌面播放器持有本次点击对应的固定地址，分批翻译或正文重排不会切换正在播放的视频。
    #[cfg(windows)]
    current: Option<Video>,
    #[cfg(windows)]
    error: Option<String>,
}

/// 沿用文章配图的圆角。无封面时绘制低对比度底色，有封面时只压暗底部以衬托标题。
fn gradient(ui: &Ui, frame: Rect, top: Color32, bottom: Color32) {
    let mut outline = Vec::new();
    egui::epaint::tessellator::path::rounded_rectangle(&mut outline, frame, CORNER_RADIUS.into());
    let mut mesh = Mesh::default();
    for point in outline {
        let y = (point.y - frame.top()) / frame.height();
        mesh.colored_vertex(point, liquid::mix(top, bottom, y));
    }
    // 圆角矩形是凸多边形，直接扇形连接边缘顶点，无需创建额外的渐变纹理。
    for i in 2..mesh.vertices.len() as u32 {
        mesh.add_triangle(0, i - 1, i);
    }
    ui.painter().add(Shape::mesh(mesh));
}

impl Player {
    pub(super) fn preview(
        &mut self,
        ui: &mut Ui,
        app: &mut Launcher,
        media: &mut Media,
        source: Source,
        video: &Video,
        width: f32,
    ) {
        // 封面成功、缺失或仍在加载时高度一致，滚到视口之外的预览不触发下载。
        let (id, frame) = ui.allocate_space(vec2(width, width / ASPECT));
        if !ui.is_rect_visible(frame) {
            return;
        }
        let poster = video
            .poster
            .as_ref()
            .and_then(|picture| media.texture(ui.ctx(), source, picture, frame.size(), false));
        // 图片上的暗色渐变与浅色主题独立，缺图时文字跟随面板主题。
        let caption_color = if poster.is_some() { Color32::WHITE } else { TEXT };
        if let Some(texture) = poster {
            paint_picture(ui, &texture, frame, true);
            gradient(
                ui,
                frame,
                Color32::TRANSPARENT,
                Color32::from_black_alpha(160),
            );
        } else {
            gradient(ui, frame, ACCENT_FILL, PANEL);
        }
        let play = ui
            .interact(frame, id, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let heat = liquid::ease(
            ui.ctx(),
            id.with("play"),
            play.hovered() || play.has_focus(),
        );
        let radius = 23. + heat * 2.;
        ui.painter()
            .circle_filled(frame.center(), radius + 2., Color32::from_black_alpha(72));
        ui.painter()
            .circle_filled(frame.center(), radius, liquid::mix(TEXT, MINT, heat));
        glyph(
            ui,
            "play",
            centered(frame.center() + vec2(1., 0.), radius),
            BG,
        );
        if play.has_focus() {
            ui.painter()
                .rect_stroke(frame, CORNER_RADIUS, Stroke::new(1.5_f32, MINT), StrokeKind::Inside);
        }

        // 平台和外链各占一侧。每个视频使用段落独立 ID，同一文章放多段视频时仍可逐个操作。
        let provider =
            ui.painter()
                .layout_no_wrap(video.provider.to_owned(), face(14., true), Color32::WHITE);
        let label = rect(
            frame.left() + 10.,
            frame.top() + 10.,
            provider.size().x + 18.,
            28.,
        );
        ui.painter()
            .rect_filled(label, CORNER_RADIUS, Color32::from_black_alpha(148));
        ui.painter()
            .galley(label.center() - provider.size() * 0.5, provider, Color32::WHITE);
        let overlay = ui.new_child(UiBuilder::new().id_salt(id).max_rect(frame));
        let external = tag_button(
            &overlay,
            rect(frame.right() - 42., frame.top() + 10., 32., 32.),
            "link",
            "在浏览器中观看",
        );

        // 作者标题只占一行。没有有效标题时保留平台和播放图标，不重复显示平台名称。
        let title = video.title.trim();
        let caption = rect(frame.left() + 14., frame.bottom() - 38., width - 28., 28.);
        let clipped = !title.is_empty()
            && title != video.provider
            && line(ui, caption, title, 15., true, caption_color, Align::Min) >= caption.width() - 14.;
        let clicked = play.clicked();
        play.on_hover_text(if clipped {
            title
        } else if cfg!(windows) {
            "播放视频"
        } else {
            "在浏览器中观看"
        });
        if external {
            app.open_site(&video.website);
        } else if clicked {
            // 非 Windows 平台没有内嵌宿主，点击封面直接打开校验过的原站播放页。
            #[cfg(not(windows))]
            app.open_site(&video.website);
            #[cfg(windows)]
            {
                self.current = Some(video.clone());
                self.error = None;
                ui.ctx().request_repaint();
            }
        }
    }

    #[cfg(windows)]
    pub(super) fn show(&mut self, ctx: &Context, app: &mut Launcher) {
        let Some(video) = &self.current else { return };
        // 先扣掉四周 16 像素留白、8 像素内边距和独立标题栏，再用两个方向的约束等比放大。
        // 按本帧尺寸定位左上角，窗口缩放时不依赖上帧的弹层尺寸。
        const HEADER: f32 = 44.;
        let viewport = ctx.content_rect().size();
        let available = viewport - vec2(48., 48. + HEADER);
        let width = available.x.min(available.y * ASPECT).floor().max(1.);
        let size = vec2(width, width / ASPECT + HEADER);
        let outer = size + Vec2::splat(16.);
        let id = Id::new("article-video");
        let area = Modal::default_area(id)
            .anchor(Align2::LEFT_TOP, (viewport - outer) * 0.5)
            .default_size(outer)
            .constrain(false);
        let mut close = false;
        let mut external = false;
        let dialog = Modal::new(id)
            .area(area)
            .backdrop_color(Color32::from_black_alpha(182))
            .frame(Frame::NONE.inner_margin(8.).fill(SURFACE).corner_radius(CORNER_RADIUS))
            .show(ctx, |ui| {
                let (_, bounds) = ui.allocate_space(size);
                let player = Rect::from_min_max(bounds.min + vec2(0., HEADER), bounds.max);
                let top = bounds.top() + 1.;
                // 标题和操作按钮完全位于原生播放区域之外，WebView2 不能盖住关闭或原站入口。
                let headline = rect(bounds.left() + 8., top, width - 96., 34.);
                let title = if video.title.trim().is_empty() {
                    video.provider
                } else {
                    video.title.trim()
                };
                if line(ui, headline, title, 16., true, TEXT, Align::Min) >= headline.width() - 16.
                {
                    ui.interact(headline, id.with("title"), Sense::hover())
                        .on_hover_text(title);
                }
                external = btn(
                    ui,
                    rect(bounds.right() - 74., top, 34., 34.),
                    "link",
                    "",
                    "在浏览器中观看",
                    Tone::Tab,
                )
                .clicked();
                close = btn(
                    ui,
                    rect(bounds.right() - 34., top, 34., 34.),
                    "close",
                    "",
                    "关闭视频",
                    Tone::Tab,
                )
                .clicked();
                ui.painter().rect_filled(player, 0, Color32::BLACK);
                // 原生播放器加载完成后会自然遮住等待文字，底层不运行持续刷新的动画。
                let message = self.error.as_deref().unwrap_or("正在加载播放器…");
                let row = rect(
                    player.left() + 16.,
                    player.center().y - 15.,
                    width - 32.,
                    30.,
                );
                if line(ui, row, message, 15., false, COVER_MUTED, Align::Center) >= row.width() - 14. {
                    ui.interact(row, id.with("message"), Sense::hover())
                        .on_hover_text(message);
                }
                (!ui.is_sizing_pass() && ui.is_visible()).then_some(player)
            });
        if external || close || dialog.should_close() || app.closing {
            // 切到浏览器也要先结束本地播放，防止同一段视频在两个窗口同时出声。
            if external {
                app.open_site(&video.website);
            }
            *self = Self::default();
            ctx.request_repaint();
            return;
        }
        // 只有实际显示在最上层时才提交逻辑坐标。关闭、离开项目及其他弹窗覆盖时，
        // 当前帧不再提交，原生宿主据此释放播放器；失败后仍逐帧接收宿主的错误状态。
        if dialog.is_top_modal
            && let Some(player) = dialog.inner
        {
            let error = crate::native::video::show(ctx, player, &video.source).err();
            if self.error != error {
                self.error = error;
                ctx.request_repaint();
            }
        }
    }
}
