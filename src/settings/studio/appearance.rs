//! 主题实时预览与逐日统计。图片只在用户选择或启动器恢复本机选择时读取一次。
mod home;

use super::*;
use crate::design::theme::{Wallpaper, WallpaperLight};
use jiff::civil::Date;
use library::activity::{Totals, today};
use std::collections::BTreeMap;

/// 两张待上传的位图只在后台任务交付前共存，不在设置面板再保留一份缓存。
struct Decoded {
    path: PathBuf,
    picture: ColorImage,
    soft: ColorImage,
    light: WallpaperLight,
}

#[derive(Default)]
pub(super) struct Panel {
    load: Option<Task<Option<Decoded>>>,
    month: Option<Date>,
    pub(super) selected: String,
    pub(super) reveal: Option<ActivityTarget>,
    zoom: Option<i16>,
    dim: Option<u8>,
}
fn decode(path: PathBuf) -> Result<Option<Decoded>> {
    // 只读本机绝对文件。限制文件和解码尺寸，不通过 HTTP 或网络共享加载远程背景。
    ensure!(
        path.is_absolute()
            && (cfg!(unix) || path.to_string_lossy().as_bytes().get(1) == Some(&b':')),
        "请选择本机图片。"
    );
    // 只解码一次。先在缩放前取样，避免透明区的隐藏颜色被缩放混入受光和柔焦图。
    let source = io::decode_image(&io::read_limited(&path, 32 << 20)?, false)?;
    // 返回 None 只表示用户取消选图；背景没有可见像素时按读取失败提示，并保留上次选择。
    let (soft, light) = Wallpaper::sample(&source).context("背景图片未取到可见像素。")?;
    // 原图仍走原有缩放与颜色转换路径，转换前释放解码源，避免同时持有三份大图。
    let image = source.thumbnail(2560, 1600).into_rgba8();
    drop(source);
    Ok(Some(Decoded {
        path,
        picture: ColorImage::from_rgba_unmultiplied(
            [image.width() as usize, image.height() as usize],
            &image,
        ),
        soft,
        light,
    }))
}

/// 外观标题与下方偏好行对齐，选项和滑块只占用标题列以外的空间。
fn caption(ui: &mut Ui, width: f32, title: &str) {
    let (slot, _) = ui.allocate_exact_size(vec2(width, 34.), Sense::hover());
    line(
        ui,
        slot.with_min_x(slot.left() + widgets::SETTING_INSET),
        title,
        15.,
        true,
        TEXT,
        Align::Min,
    );
}

impl Panel {
    pub(super) fn new(ctx: &Context, lib: &Library) -> Self {
        let look = &lib.activity().look;
        look.apply(ctx, None);
        let mut panel = Self::default();
        if look.backdrop == 3
            && let Some(path) = look.image.clone()
        {
            panel.load = Some(Task::start(
                ctx,
                t("加载背景", "Loading background"),
                move |_| decode(path),
            ));
        }
        panel
    }
    pub(super) fn poll(&mut self, ctx: &Context, lib: &mut Library) -> Result<()> {
        if let Some(result) = Task::take(&mut self.load)
            && let Some(decoded) = result.context("无法读取背景图片，请重新选择。")?
        {
            // 解码成功才提交偏好，避免损坏的图片覆盖现有预览。
            let path = decoded.path;
            if lib.activity().look.image.as_ref() != Some(&path)
                || lib.activity().look.backdrop != 3
            {
                lib.change_activity(|a| {
                    a.look.image = Some(path);
                    a.look.backdrop = 3;
                })?;
            }
            // 偏好写入成功后再一次性替换全局缓存，角色和其他页面始终看到同一张图。
            let wallpaper = Wallpaper {
                picture: ctx.load_texture("ko-wallpaper", decoded.picture, TextureOptions::LINEAR),
                // 本机柔焦小图交给场景按需上传。只使用实例封面时不占用角色页的纹理。
                soft: decoded.soft.into(),
                light: decoded.light,
            };
            lib.activity().look.apply(ctx, Some(wallpaper));
        }
        Ok(())
    }
    pub(super) fn look(&mut self, ui: &mut Ui, lib: &mut Library) -> Result<()> {
        let mut look = lib.activity().look.clone();
        // 按当前语言的实际粗体字宽共享标题列；额外两像素吸收非整数缩放的取整误差。
        let theme = t("主题", "Theme");
        let home_title = t("首页布局", "Home layout");
        let background = t("背景", "Background");
        let scale_title = t("界面缩放", "Scale");
        let dim_title = t("背景压暗", "Dim background");
        let caption_width = [theme, home_title, background, scale_title, dim_title]
            .into_iter()
            .map(|title| {
                ui.painter()
                    .layout_no_wrap(title.into(), face(15., true), TEXT)
                    .size()
                    .x
                    .ceil()
            })
            .fold(0., f32::max)
            + widgets::SETTING_INSET
            + 2.;
        let column = caption_width + ui.spacing().item_spacing.x;
        // 页头负责预览当前背景；正文直接展示五种可操作的主题，避免页面重复绘制整幅风景。
        let names = [
            t("星夜", "Starlight"),
            t("冰川", "Glacier"),
            t("暮樱", "Blossom"),
            t("紫罗兰", "Violet"),
            t("初雪", "Snow"),
        ];
        // 五个微缩窗口等宽排列，预留右侧还原图标。窄窗口把组名和还原移到上方，完整保留五个选项。
        let gap = 6.;
        let metrics = names.map(|name| widgets::choice_size(ui, name, true));
        let needed = metrics.iter().map(|p| p.0).fold(0., f32::max) * 5. + 4. * gap;
        let stacked = ui.available_width() - 8. < column + needed + 44.;
        let height = metrics[0].1;
        let area = widgets::slot(ui, if stacked { height + 38. } else { height });
        let top = if stacked {
            area.top()
        } else {
            area.center().y - 17.
        };
        let heading = rect(area.left(), top, column, 34.);
        let mut label = widgets::pane(ui, heading, "appearance-title");
        caption(&mut label, caption_width, theme);
        let reset = centered(pos2(area.right() - 17., top + 17.), 34.);
        let choices = if stacked {
            area.with_min_y(area.top() + 38.)
        } else {
            area.with_min_x(heading.right())
                .with_max_x(reset.left() - 10.)
        };
        let width = ((choices.width() - 4. * gap) / 5.).min(136.);
        for (i, name) in names.into_iter().enumerate() {
            let cell = rect(
                choices.left() + (width + gap) * i as f32,
                choices.top(),
                width,
                height,
            );
            let mut choice = widgets::pane(ui, cell, ("theme-option", i));
            widgets::choice(&mut choice, &mut look.palette, i as u8, name, Some(i as u8));
        }
        // 恢复时同时丢弃尚未提交的缩放或压暗草稿，避免后续控件又写回旧偏好。
        if btn(
            ui,
            reset,
            "reset",
            "",
            t("还原默认外观", "Reset appearance"),
            Tone::Tab,
        )
        .clicked()
        {
            look = Default::default();
            self.load = None;
            self.dim = None;
            self.zoom = None;
        }
        // 直接编辑本帧的外观值，沿用上方的整组还原与行末的变更保存。
        home::row(ui, caption_width, home_title, &mut look.home);
        ui.horizontal_wrapped(|ui| {
            caption(ui, caption_width, background);
            for (n, label) in [
                t("随页面", "Automatic"),
                t("山谷", "Valley"),
                t("晴空", "Sky"),
            ]
            .iter()
            .enumerate()
            {
                if widgets::choice(ui, &mut look.backdrop, n as u8, label, None).clicked() {
                    self.load = None;
                    look.image = None;
                }
            }
            if icon(ui, "photo", t("选择本机图片", "Choose local image")).clicked() {
                self.load = Some(Task::start(
                    ui.ctx(),
                    t("选择背景", "Choose background"),
                    |_| {
                        let Some(path) = rfd::FileDialog::new()
                            .add_filter(
                                "PNG · JPG · WebP · GIF",
                                &["png", "jpeg", "jpg", "webp", "gif"],
                            )
                            .pick_file()
                        else {
                            return Ok(None);
                        };
                        decode(path)
                    },
                ));
            }
            if let Some(path) = &look.image {
                clipped(ui, &path.file_name().unwrap_or_default().to_string_lossy());
            }
        });
        if let Some(task) = &self.load {
            working(ui, task);
        }
        // 仅改动当前滑轨的视觉样式，保留原生拖动、键盘微调与点击数字编辑。
        let rail = |ui: &mut Ui| {
            let visuals = ui.visuals_mut();
            visuals.widgets.inactive.bg_fill = OUTLINE;
            visuals.widgets.inactive.fg_stroke = Stroke::new(2_f32, TEXT);
            visuals.selection.bg_fill = MINT;
            visuals.slider_trailing_fill = true;
            visuals.handle_shape = egui::style::HandleShape::Circle;
        };
        // 每个滑块至少保留 96 像素轨道和 78 像素数值区；窄窗时标题与滑块一起换行。
        let half = (ui.available_width() - 24.) * 0.5;
        let split = half >= column + 96. + 78.;
        let area = widgets::slot(ui, if split { 34. } else { 76. });
        let (left, right) = if split {
            (
                area.with_max_x(area.center().x - 8.),
                area.with_min_x(area.center().x + 8.),
            )
        } else {
            (
                area.with_max_y(area.top() + 34.),
                area.with_min_y(area.bottom() - 34.),
            )
        };
        // 缩放只在松开时改变实际布局，防止鼠标跟随滑块产生反复跳变。
        let mut scale = widgets::pane(ui, left, "interface-scale");
        scale.horizontal_centered(|ui| {
            caption(ui, caption_width, scale_title);
            // 数字输入与百分号预留固定空间，两种语言的滑轨使用相同的剩余宽度。
            ui.spacing_mut().slider_width = (ui.available_width() - 78.).clamp(64., 280.);
            rail(ui);
            let mut percent = self.zoom.unwrap_or(look.zoom) + 100;
            let slider = ui.add(Slider::new(&mut percent, 80..=125).step_by(5.).suffix("%"));
            self.zoom = slider.dragged().then_some(percent - 100);
            if self.zoom.is_none() {
                look.zoom = percent - 100;
            }
        });
        let mut dim = widgets::pane(ui, right, "background-dim");
        dim.horizontal_centered(|ui| {
            caption(ui, caption_width, dim_title);
            ui.spacing_mut().slider_width = (ui.available_width() - 78.).clamp(64., 280.);
            rail(ui);
            let mut value = self.dim.unwrap_or(look.dim);
            let slider = ui.add(Slider::new(&mut value, 0..=80).suffix("%"));
            self.dim = slider.dragged().then_some(value);
            if self.dim.is_none() {
                look.dim = value;
            }
        });
        widgets::toggle(
            ui,
            "reduce-motion",
            t("减少动态效果", "Reduce motion"),
            t(
                "关闭界面过渡和首页人物待机动画，保留进度条动画",
                "Disable transitions and home character motion, keeping progress bars animated",
            ),
            &mut look.still,
        );
        if look != lib.activity().look {
            lib.change_activity(|a| a.look = look.clone())?;
            // 更换主题、缩放或压暗时复用已上传的素材，退出本机模式则由 apply 一并释放。
            look.apply(ui.ctx(), theme::wallpaper(ui));
        }
        Ok(())
    }
    pub(super) fn activity(&mut self, ui: &mut Ui, lib: &mut Library) -> Result<()> {
        let row = widgets::slot(ui, 56.);
        if widgets::setting_row(
            ui,
            row,
            "track-activity",
            t("仅在本机记录游戏统计", "Track activity locally"),
            t(
                "按退出日记录，遵循实例的时长设置。关闭后保留历史。",
                "Grouped by exit date. Respects instance tracking. Turning off keeps history.",
            ),
            Some(!lib.activity().paused),
            true,
        ) {
            lib.change_activity(|a| a.paused = !a.paused)?;
        }
        let today = today()?;
        // 时长栏回到本月，近七天跨月时按点选的实际日期跳转。后续绘制不再抢占滚动位置。
        let destination = self.reveal.take();
        if let Some(ActivityTarget::Calendar(date)) = &destination {
            self.month = Some(date.unwrap_or(today).first_of_month());
            ui.scroll_to_cursor(Some(Align::Min));
        }
        let month = self.month.get_or_insert(today.first_of_month());
        let selected = lib
            .instances
            .iter()
            .find(|item| item.uuid == self.selected)
            .map(Instance::label)
            .unwrap_or_else(|| {
                // 面板会跨页面保留。实例已移除时同步清掉筛选键，让月历、汇总和启动性能都读取全部历史。
                self.selected.clear();
                t("全部实例", "All instances")
            });
        ui.horizontal_wrapped(|ui| {
            if icon(ui, "back", t("上个月", "Previous month")).clicked()
                && let Ok(prev) = month.yesterday()
            {
                *month = prev.first_of_month();
            }
            if ui
                .selectable_label(false, format!("{} / {:02}", month.year(), month.month()))
                .on_hover_text(t("本月", "This month"))
                .clicked()
            {
                *month = today.first_of_month();
            }
            if icon(ui, "forward", t("下个月", "Next month")).clicked()
                && *month < today.first_of_month()
            {
                *month = month.last_of_month().tomorrow().unwrap_or(*month);
            }
            crate::design::combo("stats-scope")
                .width(210.)
                .truncate()
                .selected_text(selected)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.selected,
                        String::new(),
                        t("全部实例", "All instances"),
                    );
                    for item in &lib.instances {
                        ui.selectable_value(&mut self.selected, item.uuid.clone(), item.label());
                    }
                });
        });
        // 月份和统计范围变化时仅过渡日历与汇总，新场次写入不触发切页。
        crate::design::liquid::page(ui, "activity-month", (*month, &self.selected));
        // 一次遍历当前月，日历与版本列表使用同一聚合结果，永远不推算未记录的旧场次。
        let mut days = [Totals::default(); 32];
        let mut versions = BTreeMap::<&str, Totals>::new();
        let mut total = Totals::default();
        for (date, instances) in lib
            .activity()
            .days
            .range(month.to_string()..=month.last_of_month().to_string())
        {
            let day = date.parse::<Date>()?.day() as usize;
            for (uuid, records) in instances {
                if !self.selected.is_empty() && self.selected != *uuid {
                    continue;
                }
                for (version, record) in records {
                    days[day].merge(*record);
                    total.merge(*record);
                    versions.entry(version).or_default().merge(*record);
                }
            }
        }
        ui.label(
            RichText::new(summary(total))
                .color(MINT)
                .font(face(18., true)),
        );
        let labels = if english() {
            ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        } else {
            ["一", "二", "三", "四", "五", "六", "日"]
        };
        let offset = month.weekday().to_monday_zero_offset() as usize;
        let count = month.days_in_month() as usize;
        let area = widgets::slot(ui, ((count + offset).div_ceil(7) + 1) as f32 * 29.);
        let step = area.width() / 7.;
        let cell = |i: usize| {
            rect(
                area.left() + (i % 7) as f32 * step,
                area.top() + (i / 7) as f32 * 29.,
                step - 4.,
                26.,
            )
        };
        for (i, label) in labels.iter().enumerate() {
            line(ui, cell(i), label, 13., false, MUTED, Align::Center);
        }
        let longest = days.iter().map(|r| r.seconds).max().unwrap_or(0).max(1);
        for (day, data) in days.iter().enumerate().take(count + 1).skip(1) {
            let slot = cell(6 + day + offset);
            let fill = if data.starts == 0 {
                PANEL
            } else {
                liquid::mix(
                    SELECTED,
                    liquid::mix(ACCENT_FILL, MINT, 0.27),
                    data.seconds as f32 / longest as f32,
                )
            };
            ui.painter().rect_filled(slot, CORNER_RADIUS, fill);
            if data.crashes > 0 {
                ui.painter()
                    .circle_filled(slot.right_top() + vec2(-6., 6.), 2.5, ERROR);
            }
            if *month == today.first_of_month() && day == today.day() as usize {
                ui.painter()
                    .rect_stroke(slot, CORNER_RADIUS, Stroke::new(1.0_f32, MINT), StrokeKind::Inside);
            }
            line(
                ui,
                slot,
                &day.to_string(),
                14.,
                false,
                if data.starts > 0 { TEXT } else { MUTED },
                Align::Center,
            );
            ui.interact(slot, ui.id().with(day), Sense::hover())
                .on_hover_text(summary(*data));
        }
        for (version, record) in versions {
            ui.horizontal_wrapped(|ui| {
                ui.strong(version);
                hint(ui, summary(record));
            });
        }
        // 仅在命令面板直达时滚到性能区域，日常选择实例时保留月历的滚动位置。
        if matches!(destination, Some(ActivityTarget::Performance)) {
            ui.scroll_to_cursor(Some(Align::Min));
        }
        launches::show(ui, lib, &self.selected);
        Ok(())
    }
}
fn summary(r: Totals) -> String {
    format!(
        "{} h {:02} m {:02} s    ·    {} {}    ·    {} {}",
        r.seconds / 3600,
        r.seconds / 60 % 60,
        r.seconds % 60,
        r.starts,
        t("次启动", "starts"),
        r.crashes,
        t("次崩溃", "crashes")
    )
}
