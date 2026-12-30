//! 最近启动的分段耗时。与月历分开显示，避免跨月比较时遗漏上一次启动。
use super::*;
use library::activity::LaunchSample;

fn seconds(ms: u64) -> String {
    format!("{:.2} s", ms as f64 / 1000.)
}

fn endpoint(sample: &LaunchSample) -> &'static str {
    if sample.window.is_some() {
        t("到游戏窗口", "To game window")
    } else {
        t("到进程创建", "To process start")
    }
}

pub(super) fn show(ui: &mut Ui, lib: &Library, uuid: &str) {
    ui.separator();
    ui.strong(t("启动性能 · 最近 10 次", "Launch performance · Last 10"));
    let Some(samples) = lib.activity().launches.get(uuid).filter(|v| !v.is_empty()) else {
        hint(
            ui,
            if uuid.is_empty() {
                t(
                    "选择一个实例查看启动耗时和内存峰值。",
                    "Choose an instance to see launch times and peak memory.",
                )
            } else {
                t(
                    "启用统计后，退出游戏即可在此查看本次启动记录。",
                    "With tracking enabled, exit the game to see launch metrics.",
                )
            },
        );
        return;
    };
    let latest = samples.len() - 1;
    // 选择保存在界面会话内。新场次到达后自动定位最新一列。
    let last = &samples[latest];
    let id = ui.id().with((
        "launch-sample",
        uuid,
        samples.len(),
        last.stages,
        last.window,
    ));
    let mut index = ui
        .data(|d| d.get_temp::<usize>(id))
        .unwrap_or(latest)
        .min(latest);
    let width = ui.available_width();
    let chart = ui.allocate_space(vec2(width, 78.)).1;
    let step = width / samples.len() as f32;
    let peak = samples
        .iter()
        .map(LaunchSample::total_ms)
        .max()
        .unwrap_or(1)
        .max(1) as f32;
    for (n, sample) in samples.iter().enumerate() {
        let slot = rect(
            chart.left() + step * n as f32,
            chart.top(),
            step,
            chart.height(),
        );
        let r = hit(
            ui,
            slot,
            ("launch-bar", n),
            &format!(
                "Minecraft {} · Java {}\n{} · {}",
                sample.version,
                sample.java,
                endpoint(sample),
                seconds(sample.total_ms())
            ),
        );
        if r.clicked() {
            index = n;
            ui.data_mut(|d| {
                if n == latest {
                    d.remove::<usize>(id);
                } else {
                    d.insert_temp(id, n);
                }
            });
        }
        let active = index == n || r.hovered();
        let w = (step * 0.65).clamp(2., 46.);
        let height = |ms: u64| (ms as f32 / peak * 56.).max(2.);
        // 第一段总是截至进程创建，第二段只在收到实际窗口事件时绘制。
        for (ms, color) in [
            (sample.total_ms(), if active { AMBER } else { OUTLINE }),
            (sample.process_ms(), if active { MINT } else { MUTED }),
        ] {
            let h = height(ms);
            ui.painter().rect_filled(
                rect(slot.center().x - w * 0.5, slot.bottom() - 18. - h, w, h),
                4,
                color,
            );
        }
        let label = if n == latest {
            t("最新", "Latest").to_owned()
        } else {
            format!("-{}", latest - n)
        };
        line(
            ui,
            slot.with_min_y(slot.bottom() - 18.),
            &label,
            12.,
            false,
            if sample.crashed {
                ERROR
            } else if active {
                TEXT
            } else {
                MUTED
            },
            Align::Center,
        );
    }
    let sample = &samples[index];
    ui.horizontal_wrapped(|ui| {
        ui.strong(format!(
            "{}  {}",
            endpoint(sample),
            seconds(sample.total_ms())
        ));
        ui.weak(format!(
            "Minecraft {} · Java {}",
            sample.version, sample.java
        ));
        if sample.crashed {
            ui.colored_label(ERROR, t("异常退出", "Crashed"));
        }
        if let Some(bytes) = sample.peak {
            ui.colored_label(
                MINT,
                format!("{}  {}", t("内存采样峰值", "Peak RSS"), size(bytes)),
            );
        }
    });
    // 只和同版本、同观察终点的正常记录比较，不用进程创建时间代替窗口时间。
    let previous = samples[..index].iter().rev().filter(|p| {
        !p.crashed && p.version == sample.version && p.window.is_some() == sample.window.is_some()
    });
    let mut baseline: Vec<_> = previous.take(5).map(LaunchSample::total_ms).collect();
    if let Some(&last) = baseline.first() {
        let delta = (sample.total_ms() as f64 - last as f64) / 1000.;
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "{}  {delta:+.2} s",
                t("较上次同版本正常运行", "vs. previous successful launch")
            ));
            // 至少三次可比较的运行才提示异常，同时设相对和绝对门槛，排除毫秒级抖动。
            if baseline.len() >= 3 && !sample.crashed {
                baseline.sort_unstable();
                let median = baseline[baseline.len() / 2];
                if sample.total_ms().saturating_sub(median) > (median / 2).max(3000) {
                    ui.colored_label(AMBER, t("启动明显变慢", "Slower than usual"))
                        .on_hover_text(format!(
                            "{}  {}",
                            t("近期中位数", "Recent median"),
                            seconds(median)
                        ));
                }
            }
        });
    }
    let labels = [
        t("账号验证", "Account"),
        t("准备组件与文件", "Game preparation"),
        t("Java 选择与检查", "Java selection"),
        t("启动准备", "Preflight"),
        t("创建进程", "Start process"),
        t("等待游戏窗口", "Wait for window"),
    ];
    for (n, label) in labels.into_iter().enumerate() {
        let value = sample.stages.get(n).copied().or(sample.window);
        let row = widgets::slot(ui, 20.);
        let left = row.left() + (row.width() * 0.46).min(170.);
        let right = row.right() - 85.;
        line(
            ui,
            row.with_max_x(left - 6.),
            label,
            13.,
            false,
            TEXT,
            Align::Min,
        );
        line(
            ui,
            row.with_min_x(right + 3.),
            &value
                .map(seconds)
                .unwrap_or_else(|| t("未检测到", "N/A").into()),
            13.,
            false,
            MUTED,
            Align::Max,
        );
        if let Some(ms) = value
            && right > left
        {
            let track = rect(left, row.center().y - 2., right - left, 4.);
            ui.painter().rect_filled(track, 2, OUTLINE);
            let fraction = ms as f32 / sample.total_ms().max(1) as f32;
            ui.painter().rect_filled(
                track.with_max_x(left + (right - left) * fraction),
                2,
                if n == 5 { AMBER } else { MINT },
            );
        }
    }
    // 窗口和日志标记可能交错，不能把两者相加。手动选档所花的时间也不是世界加载时间。
    let marks = sample.game;
    ui.add_space(8.);
    ui.strong(t("游戏阶段 · 从进程创建起", "Game events · Since process start"));
    let rows = [
        (t("开始加载资源", "Resource loading"), marks.resources),
        (t("显示主菜单", "Main menu"), marks.menu),
        (if marks.remote.is_some() {
            t("开始连接服务器", "Server connection")
        } else {
            t("开始进入世界", "World loading")
        }, marks.local.or(marks.remote)),
        (t("首次进入世界", "First world entry"), marks.joined),
    ];
    let scale = rows.iter().filter_map(|(_, value)| *value).max().unwrap_or(1).max(1);
    for (label, value) in rows {
        let row = widgets::slot(ui, 22.);
        let left = row.left() + (row.width() * 0.50).min(170.);
        let right = row.right() - 90.;
        line(ui, row.with_max_x(left - 5.), label, 13., false, TEXT, Align::Min);
        line(ui, row.with_min_x(right), &value.map(seconds).unwrap_or_else(||
            t("未检测到", "N/A").into()), 13., false, MUTED, Align::Max);
        if let Some(time) = value && right > left {
            let rail = rect(left, row.center().y - 1., right - left, 2.);
            ui.painter().rect_filled(rail, 1, OUTLINE);
            let center = pos2(left + rail.width() * time as f32 / scale as f32, row.center().y);
            ui.painter().circle_filled(center, 4., MINT);
        }
    }
    if let Some(wait) = marks.local.or(marks.remote).zip(marks.joined)
        .and_then(|(start, end)| end.checked_sub(start)) {
        ui.label(format!("{}  {}", t("进入世界耗时", "Time to join"), seconds(wait)));
    }
    hint(ui, t(
        "仅列出本次游戏日志确认的时间点，含主菜单停留时间。未报告的阶段不作推算。",
        "Only events reported by this game are timed. Waiting in menus is included. Missing events are not estimated.",
    ));
}
