//! 主题实时预览与逐日统计。图片只在用户选择或启动器恢复本机选择时读取一次。
use super::*;
use jiff::civil::Date;
use library::activity::{Totals, today};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Panel {
    image: Option<TextureHandle>,
    load: Option<Task<Option<(PathBuf, ColorImage)>>>,
    month: Option<Date>,
    selected: String,
    zoom: Option<i16>,
    dim: Option<u8>,
}
fn decode(path: PathBuf) -> Result<Option<(PathBuf, ColorImage)>> {
    // 只读本机绝对文件。限制文件和解码尺寸，不通过 HTTP 或网络共享加载远程背景。
    ensure!(
        path.is_absolute()
            && (cfg!(unix) || path.to_string_lossy().as_bytes().get(1) == Some(&b':')),
        "请选择本机图片。"
    );
    let data = io::read_limited(&path, 32 << 20)?;
    let image = io::decode_image(&data, false)?
        .thumbnail(2560, 1600)
        .into_rgba8();
    Ok(Some((
        path,
        ColorImage::from_rgba_unmultiplied(
            [image.width() as usize, image.height() as usize],
            &image,
        ),
    )))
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
            && let Some((path, image)) = result.context("无法读取背景图片，请重新选择。")?
        {
            // 解码成功才提交偏好，避免损坏的图片覆盖现有预览。
            if lib.activity().look.image.as_ref() != Some(&path)
                || lib.activity().look.backdrop != 3
            {
                lib.change_activity(|a| {
                    a.look.image = Some(path);
                    a.look.backdrop = 3;
                })?;
            }
            self.image = Some(ctx.load_texture("ko-wallpaper", image, TextureOptions::LINEAR));
            lib.activity().look.apply(ctx, self.image.clone());
        }
        Ok(())
    }
    pub(super) fn look(&mut self, ui: &mut Ui, lib: &mut Library) -> Result<()> {
        let mut look = lib.activity().look.clone();
        // 预览直接调用首页同一构图函数，标题侧和顶部的明暗与实际应用一致。
        let preview = widgets::slot(ui, 132.);
        scene(ui, "valley", preview);
        line(
            ui,
            preview.shrink(20.),
            "KoLauncher",
            28.,
            true,
            TEXT,
            Align::Min,
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(t("主题", "Theme"));
            for (i, name) in [
                t("薄荷", "Mint"),
                t("冰川", "Glacier"),
                t("暮樱", "Blossom"),
                t("深林", "Forest"),
            ]
            .iter()
            .enumerate()
            {
                ui.selectable_value(&mut look.palette, i as u8, *name);
            }
            if icon(ui, "reset", t("还原默认外观", "Reset appearance")).clicked() {
                look = Default::default();
                self.load = None;
                self.image = None;
                self.dim = None;
                self.zoom = None;
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(t("背景", "Background"));
            for (n, label) in [
                t("随页面", "Automatic"),
                t("山谷", "Valley"),
                t("晴空", "Sky"),
            ]
            .iter()
            .enumerate()
            {
                if ui
                    .selectable_value(&mut look.backdrop, n as u8, *label)
                    .clicked()
                {
                    self.load = None;
                    look.image = None;
                    self.image = None;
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
        // 缩放只在松开时改变实际布局，防止鼠标跟随滑块产生反复跳变。
        ui.horizontal_wrapped(|ui| {
            ui.label(t("界面缩放", "Scale"));
            let mut percent = self.zoom.unwrap_or(look.zoom) + 100;
            let slider = ui.add(Slider::new(&mut percent, 80..=125).step_by(5.).suffix("%"));
            self.zoom = slider.dragged().then_some(percent - 100);
            if self.zoom.is_none() {
                look.zoom = percent - 100;
            }
            ui.label(t("背景压暗", "Dim background"));
            let mut value = self.dim.unwrap_or(look.dim);
            let slider = ui.add(Slider::new(&mut value, 0..=80).suffix("%"));
            self.dim = slider.dragged().then_some(value);
            if self.dim.is_none() {
                look.dim = value;
            }
        });
        let row = widgets::slot(ui, 56.);
        if widgets::setting_row(
            ui,
            row,
            "pause",
            t("减少动态效果", "Reduce motion"),
            t(
                "关闭切页、侧栏、弹窗和控件动画",
                "Disable page, sidebar, popup and control animations",
            ),
            Some(look.still),
            true,
        ) {
            look.still = !look.still;
        }
        if look != lib.activity().look {
            lib.change_activity(|a| a.look = look.clone())?;
            look.apply(ui.ctx(), self.image.clone());
        }
        Ok(())
    }
    pub(super) fn activity(&mut self, ui: &mut Ui, lib: &mut Library) -> Result<()> {
        let row = widgets::slot(ui, 56.);
        if widgets::setting_row(
            ui,
            row,
            "clock",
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
        let month = self.month.get_or_insert(today.first_of_month());
        let selected = lib
            .instances
            .iter()
            .find(|item| item.uuid == self.selected)
            .map(Instance::label)
            .unwrap_or(t("全部实例", "All instances"));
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
            ComboBox::from_id_salt("stats-scope")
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
                    Color32::from_rgb(41, 112, 91),
                    data.seconds as f32 / longest as f32,
                )
            };
            ui.painter().rect_filled(slot, 5, fill);
            if data.crashes > 0 {
                ui.painter()
                    .circle_filled(slot.right_top() + vec2(-6., 6.), 2.5, ERROR);
            }
            if *month == today.first_of_month() && day == today.day() as usize {
                ui.painter()
                    .rect_stroke(slot, 5, Stroke::new(1.0_f32, MINT), StrokeKind::Inside);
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
