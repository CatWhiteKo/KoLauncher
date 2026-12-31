//! 经典首页侧栏：上方是当前实例的近七天，下方是整个实例库的累计时长。
use super::*;
use crate::library::activity::{self, Totals};
use jiff::{Timestamp, civil::Date};

#[derive(Clone, Copy)]
struct Week {
    days: [(Date, Totals); 7],
    seconds: u64,
    peak: u64,
}

impl Week {
    // 最紧凑时仍给标题、柱子、星期分别保留 24、17、21 点。
    const MIN_HEIGHT: f32 = 62.;

    /// 与游玩日历使用相同的本地退出日和实例 UUID，跨版本的结算记录合并到同一根柱子。
    fn read(lib: &Library, item: &Instance) -> Result<Option<Self>> {
        let mut date = activity::today()?;
        let mut days = [(date, Totals::default()); 7];
        let mut seconds = 0_u64;
        let mut peak = 0_u64;
        // 最右侧始终是今天。逐日回退而非减去固定秒数，避免跨月、跨年或夏令时偏移。
        for (day, daily) in days.iter_mut().rev() {
            *day = date;
            if let Some(versions) = lib
                .activity()
                .days
                .get(&date.to_string())
                .and_then(|records| records.get(&item.uuid))
            {
                for record in versions.values() {
                    daily.merge(*record);
                }
                seconds = seconds.saturating_add(daily.seconds);
                peak = peak.max(daily.seconds);
            }
            date = date.yesterday()?;
        }
        // 只记录到启动次数、没有实际游玩时长时，不画空图也不占用列表高度。
        Ok((peak > 0).then_some(Self {
            days,
            seconds,
            peak,
        }))
    }

    fn cached(ui: &Ui, lib: &Library, item: &Instance) -> Option<Self> {
        // 只保留当前侧栏的一份快照。切换实例、刷新目录或游戏退出结算后当帧失效。
        let key = ui.id().with("sidebar-week");
        let minute = Timestamp::now().as_second().div_euclid(60);
        let stamp = Id::new((
            &item.uuid,
            lib.icon_revision(),
            lib.play_seconds(&item.id),
            minute,
        ));
        if let Some((previous, week)) = ui.data(|data| data.get_temp::<(Id, Option<Self>)>(key))
            && previous == stamp
        {
            return week;
        }
        // 空结果也缓存，避免每帧查询七个日期；日期读取失败只影响周图，不影响全库总时长。
        let week = Self::read(lib, item).unwrap_or_else(|error| {
            eprintln!("读取本机游玩日期失败，{error:#}");
            None
        });
        ui.ctx()
            .data_mut(|data| data.insert_temp(key, (stamp, week)));
        week
    }

    fn draw(&self, ui: &Ui, area: Rect, item: &Instance, hours_only: bool) -> Option<Date> {
        // 摘要与全库总计共用左右对齐线。悬停摘要可核对所统计的实例，不重复常驻实例名。
        let heading = area.with_max_y(area.top() + 24.);
        let duration = time_label(self.seconds, hours_only);
        let english = crate::locale::english();
        let title = if english {
            tr("近 7 天")
        } else {
            "近七天"
        };
        summary(ui, heading, title, &duration);
        ui.interact(heading, ui.id().with("week-scope"), Sense::hover())
            .on_hover_text(format!("{}  ·  {duration}", item.label()));

        // 矮窗先收紧上下留白，保留完整星期和整列点击区。宽栏再展开英文星期名称。
        let pad = ((area.height() - Self::MIN_HEIGHT) * 0.26).min(9.);
        let graph = area.with_min_y(heading.bottom()).shrink2(vec2(-3., pad));
        let step = graph.width() / 7.;
        let width = (step * 0.46).clamp(9., 18.);
        let labels = if !english {
            ["一", "二", "三", "四", "五", "六", "日"]
        } else if step < 32. {
            ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]
        } else {
            ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        };
        let mut selected = None;
        for (index, (date, daily)) in self.days.iter().enumerate() {
            // 日期与 UUID 同时参与命中标识，换日或切换实例后不会把松手事件交给另一份记录。
            let cell = rect(
                graph.left() + index as f32 * step,
                graph.top(),
                step,
                graph.height(),
            );
            let response = hit(ui, cell, ("usage-day", &item.uuid, date), "");
            let action = tr("查看游玩日历");
            response.widget_info(|| {
                WidgetInfo::labeled(
                    WidgetType::Button,
                    ui.is_enabled(),
                    format!("{date}  {action}"),
                )
            });
            if response.clicked() {
                selected = Some(*date);
            }
            // 空日也要能看清键盘焦点，不用虚构柱高来标识当前位置。
            if response.has_focus() {
                ui.painter().rect_stroke(
                    cell.shrink(1.),
                    4,
                    Stroke::new(1_f32, MINT),
                    StrokeKind::Inside,
                );
            }
            // 仅非零记录有柱高。今天用完整主题强调色，历史日期降低亮度，不给空日补底柱。
            let active = response.hovered() || response.has_focus();
            let bottom = cell.bottom() - 21.;
            if daily.seconds > 0 {
                let ratio = daily.seconds as f32 / self.peak as f32;
                let height = ((bottom - cell.top()) * ratio).max(2.);
                let bar = rect(
                    cell.center().x - width * 0.5,
                    bottom - height,
                    width,
                    height,
                );
                let color = if active {
                    AMBER
                } else if index == 6 {
                    MINT
                } else {
                    liquid::mix(SELECTED, MINT, 0.48)
                };
                ui.painter().rect_filled(bar, 3, color);
            }
            let weekday = labels[date.weekday().to_monday_zero_offset() as usize];
            let ink = if active { TEXT } else { MUTED };
            line(
                ui,
                cell.with_min_y(bottom + 1.),
                weekday,
                12.,
                false,
                ink,
                Align::Center,
            );
            // 真实零秒与没有记录分开提示。点击空日也可定位到该实例对应月份。
            if response.hovered() {
                let time = if daily.starts == 0 && daily.seconds == 0 {
                    tr("未记录").to_owned()
                } else {
                    time_label(daily.seconds, hours_only)
                };
                response.on_hover_text(format!("{date}  ·  {time}\n{action}"));
            }
        }
        selected
    }
}

/// 两端分别排版，英文或长时长放不下时先缩小字号，再让标题省略，不让两段文字重叠。
fn summary(ui: &Ui, area: Rect, title: &str, duration: &str) {
    let measure = |text: &str, bold| {
        ui.painter()
            .layout_no_wrap(text.into(), face(14., bold), TEXT)
            .size()
            .x
            .ceil()
    };
    let size = if measure(title, false) + measure(duration, true) + 6. <= area.width() {
        14.
    } else {
        12.
    };
    let used = line(ui, area, duration, size, true, TEXT, Align::Max);
    let label = area.with_max_x(area.right() - used - 6.);
    line(ui, label, title, size, false, MUTED, Align::Min);
}

impl Launcher {
    /// 自底向上排布，返回列表应让出的实际高度；两项都不可见时仅保留原来的底边距。
    pub(super) fn usage_footer(&mut self, ui: &mut Ui, side: Rect, start: f32, step: f32) -> f32 {
        let count = self.lib.instances.len();
        const MIN_TOTAL: f32 = 36.;
        let room = side.bottom() - start - 3. * step;
        if count == 0 || room < MIN_TOTAL {
            return 10.;
        }
        // 此时列表尚未更新 filtered_out，直接按本帧分组与搜索判断当前实例是否可见。
        let item = self.lib.instance(&self.current).filter(|item| {
            self.sidebar
                .group
                .as_ref()
                .is_none_or(|group| group == &self.lib.placement(item).group)
                && self.matches_search(item, &self.filter.trim().to_lowercase())
        });
        let display = self.time_display(item.map(|item| item.id.as_str()));
        let body = side.shrink2(vec2((side.width() * 0.083).clamp(14., 20.), 0.));
        // 总计不受搜索、分组影响，沿用原本的实时计时。单实例时由主区显示，不再重复。
        let total = if display.show_total && count > 1 {
            self.lib.instances.iter().fold(0_u64, |sum, instance| {
                sum.saturating_add(self.seconds(&instance.id))
            })
        } else {
            0
        };
        // 先按两项的最小高度判断能否共存，临界高度只收紧总计行，不提前藏掉周图。
        let minimum = if total > 0 { MIN_TOTAL } else { 0. };
        let week = item
            .filter(|_| display.visible(count) && room >= minimum + Week::MIN_HEIGHT)
            .and_then(|item| Week::cached(ui, &self.lib, item).map(|week| (item, week)));
        let mut footer = 0_f32;
        if total > 0 {
            let reserved = if week.is_some() { Week::MIN_HEIGHT } else { 0. };
            footer = (room - reserved).min(56.);
            let row = body.with_min_y(body.bottom() - footer);
            ui.painter()
                .hline(row.x_range(), row.top(), Stroke::new(1_f32, DIVIDER));
            let icon = centered(row.left_center() + vec2(9., 0.), 18.);
            glyph(ui, "line-gamepad", icon, MUTED);
            let duration = time_label(total, display.hours_only);
            summary(
                ui,
                row.with_min_x(row.left() + 24.),
                tr("总时长"),
                &duration,
            );
            ui.interact(row, ui.id().with("play-clock"), Sense::hover())
                .on_hover_text(format!("{}  {duration}", tr("所有实例的游戏总时长")));
        }
        // 周图与主区使用同一显示偏好。高度不足先让出周图，绝不挤占搜索框和前三行实例。
        if let Some((item, week)) = week {
            let height = (room - footer).min(110.);
            let area = rect(
                body.left(),
                body.bottom() - footer - height,
                body.width(),
                height,
            );
            footer += height;
            // 聚焦时跨日自动刷新；只有实际点击才复制目标，沿用同一实例的日历入口。
            if ui.input(|input| input.focused) {
                ui.ctx().request_repaint_after(Duration::from_secs(60));
            }
            if let Some(date) = week.draw(ui, area, item, display.hours_only) {
                let target = item.clone();
                self.play_calendar(&target, Some(date));
            }
        }
        footer.max(10.)
    }
}
