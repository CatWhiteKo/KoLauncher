//! 任务调度和网络传输设置。编辑代理时只在本地保留草稿，校验通过才写入偏好。
use super::widgets;
use crate::{
    design::{MUTED, TEXT, Tone, centered, line, rect},
    library::{
        Library,
        network::{Mode, Network},
    },
};
use anyhow::Result;
use egui::*;

fn t(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

fn number(
    ui: &mut Ui,
    title: &str,
    value: &mut u64,
    range: std::ops::RangeInclusive<u64>,
    default: u64,
    suffix: &str,
    tip: &str,
) {
    // 右侧数字可直接键入，键盘输入完整后再限制范围，窄屏不与重置图标重叠。
    let row = widgets::slot(ui, 46.);
    let reset = centered(row.right_center() - vec2(17., 0.), 32.);
    let field = rect(reset.left() - 110., row.center().y - 15., 102., 30.);
    let label = row.with_max_x(field.left() - 8.);
    line(ui, label, title, 16., true, TEXT, Align::Min);
    ui.interact(label, ui.id().with(title), Sense::hover())
        .on_hover_text(tip);
    let mut body = widgets::pane(ui, field, ("network-field", title));
    body.spacing_mut().interact_size = field.size();
    body.put(
        field,
        DragValue::new(value)
            .speed(0.15)
            .range(range)
            .suffix(suffix)
            .update_while_editing(false),
    )
    .on_hover_text(tip);
    if widgets::tool(
        ui,
        reset,
        "reset",
        &format!(
            "{} · {} {default}{suffix}",
            title,
            t("恢复默认值", "Reset to")
        ),
        Tone::Tab,
        *value != default,
    ) {
        *value = default;
    }
}

pub(super) fn show(ui: &mut Ui, lib: &mut Library) -> Result<()> {
    let mut next = lib.network().clone();
    let defaults = Network::default();
    let mut tasks = next.tasks as u64;
    number(
        ui,
        t("并发任务上限", "Concurrent tasks"),
        &mut tasks,
        1..=16,
        defaults.tasks as u64,
        "",
        t(
            "同时处理独立的安装任务，同一实例按顺序写入",
            "Run independent installs in parallel. Writes to the same instance are serialized.",
        ),
    );
    next.tasks = tasks as usize;
    number(
        ui,
        t("网络重试上限", "Download retries"),
        &mut next.retries,
        0..=10,
        defaults.retries,
        "",
        t(
            "临时网络故障的额外重试次数，0 表示不重试",
            "Extra attempts for temporary network failures. Set to 0 to disable.",
        ),
    );
    number(
        ui,
        t("HTTP 超时", "HTTP timeout"),
        &mut next.timeout_seconds,
        1..=900,
        defaults.timeout_seconds,
        t(" 秒", " s"),
        t(
            "大文件按连续无响应时间计算，部分服务有更短的时限",
            "Large downloads use an idle timeout. Some services use a shorter deadline.",
        ),
    );
    ui.separator();
    // 代理地址不会出现在提示或日志中。手动输入未完成时继续使用最后一次有效配置。
    let id = ui.id().with("network-proxy-draft");
    let (mut mode, mut endpoint) = ui
        .data(|d| d.get_temp::<(Mode, String)>(id))
        .unwrap_or_else(|| (next.mode, next.endpoint.clone()));
    ui.horizontal_wrapped(|ui| {
        ui.strong(t("代理服务器", "Proxy"));
        widgets::choice(ui, &mut mode, Mode::System, t("跟随系统", "System"), None);
        widgets::choice(ui, &mut mode, Mode::Direct, t("不使用代理", "Direct"), None);
        widgets::choice(ui, &mut mode, Mode::Manual, t("手动设置", "Manual"), None);
    });
    if mode == Mode::Manual {
        let response = ui.add(
            TextEdit::singleline(&mut endpoint)
                .desired_width(f32::INFINITY)
                .char_limit(512)
                .hint_text("http://127.0.0.1:8080"),
        );
        // 粘贴了含凭据的 URL 时立刻清空，不把用户信息留在跨帧草稿或配置中。
        let credentials = endpoint.contains('@');
        if credentials {
            endpoint.clear();
        }
        let mut candidate = next.clone();
        candidate.mode = mode;
        candidate.endpoint = endpoint.trim().to_owned();
        if candidate.proxy().is_ok() {
            if !response.has_focus() || ui.input(|i| i.key_pressed(Key::Enter)) {
                next = candidate;
            }
        } else {
            ui.colored_label(
                MUTED,
                t(
                    "请输入 HTTP 或 HTTPS 代理地址，不含账号、密码和路径。",
                    "Enter an HTTP or HTTPS proxy address without credentials or a path.",
                ),
            );
        }
    } else {
        next.mode = mode;
        next.endpoint.clear();
        endpoint.clear();
    }
    ui.data_mut(|d| d.insert_temp(id, (mode, endpoint)));
    if &next != lib.network() {
        lib.set_network(next)?;
    }
    Ok(())
}
