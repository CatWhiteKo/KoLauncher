//! 停服时的启动环境。入口和运行时直接显示当前值，长路径只在指向时展开。
use super::*;

/// Java 目录通常包含发行版和版本，java.exe 本身无法区分多个运行时。
/// 遇到不常见的目录结构直接保留原路径，不根据文件名推测 Java 版本。
fn runtime_label(path: &Path) -> String {
    if let Some(bin) = path.parent()
        && bin
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("bin"))
        && let Some(name) = bin.parent().and_then(Path::file_name)
    {
        return name.to_string_lossy().into_owned();
    }
    path.display().to_string()
}

/// 每个值连同图标、标题和箭头是一个完整热区。停用时仍可悬停确认实际文件位置。
fn setting(
    ui: &Ui,
    area: Rect,
    icon: &str,
    caption: &str,
    value: &str,
    tip: &str,
    active: bool,
) -> bool {
    let response = if active {
        hit(ui, area, ("server-setting", icon), tip)
    } else {
        ui.interact(area, ui.id().with(("server-info", icon)), Sense::hover())
            .on_hover_text(tip)
    };
    let hover = active && (response.hovered() || response.has_focus());
    row_highlight(ui, response.id, area, hover, HOVER);
    let color = if active { MINT } else { MUTED };
    glyph(
        ui,
        icon,
        centered(area.left_center() + vec2(22., 0.), 22.),
        color,
    );
    let text = area
        .with_min_x(area.left() + 43.)
        .with_max_x(area.right() - if active { 27. } else { 6. });
    // 普通窗口保留两行信息，矮窗口将标题和值合并成单行，优先给场景和重新定位操作留高度。
    if area.height() >= 50. {
        let label = text
            .with_min_y(text.center().y - 21.)
            .with_max_y(text.center().y - 1.);
        line(ui, label, caption, 13., false, MUTED, Align::Min);
        middle_line(
            ui,
            text.with_min_y(text.center().y - 1.)
                .with_max_y(text.center().y + 22.),
            value,
            15.,
            true,
            TEXT,
        );
    } else {
        middle_line(ui, text, value, 14., true, TEXT);
    }
    if active {
        glyph(
            ui,
            "forward",
            centered(area.right_center() - vec2(14., 0.), 14.),
            if hover { MINT } else { MUTED },
        );
    }
    active && response.clicked()
}

impl Session {
    /// 从底部划出启动环境，将剩余矩形交给世界场景或入口修复面板。两列之间的分隔线不属于任一点击区。
    pub(super) fn environment(
        &self,
        ui: &mut Ui,
        lib: &Library,
        server: &Server,
        editable: bool,
        action: &mut Option<Action>,
    ) -> Rect {
        let area = ui.available_rect_before_wrap();
        let height = if area.height() < 235. { 40. } else { 62. };
        let strip = area.with_min_y((area.bottom() - height).max(area.top()));
        let split = strip.center().x;
        ui.painter().vline(
            split,
            strip.top() + 8. ..=strip.bottom() - 8.,
            Stroke::new(1_f32, DIVIDER),
        );
        // 场景内只展示能从入口确认的加载器信息。这里直接呈现真实文件名，悬停时展示参数文件的完整路径。
        let entry = server
            .entry
            .file_name()
            .unwrap_or(server.entry.as_os_str())
            .to_string_lossy();
        let hint = format!(
            "{}\n{}",
            t("更换启动文件", "Change server entry"),
            server.entry.display()
        );
        if setting(
            ui,
            strip.with_max_x(split - 6.),
            "package",
            t("启动文件", "Server entry"),
            &entry,
            &hint,
            editable,
        ) {
            *action = Some(Action::Relink);
        }

        // 使用自定义路径时额外显示恢复全局图标。分出独立宽度，点击恢复不会同时打开文件选择器。
        let mut right = strip.with_min_x(split + 6.);
        let java = server.java_path(lib);
        // 入口仍可重新定位，只有改选和恢复继承需要等待 Java 回收写回。
        let editable = editable && !lib.java_removal_pending();
        if server.java.is_some() && editable {
            let reset = centered(right.right_center() - vec2(17., 0.), 34.);
            right.max.x = reset.left() - 2.;
            if btn(
                ui,
                reset,
                "reset",
                "",
                t("恢复使用全局 Java", "Use global Java"),
                Tone::Tab,
            )
            .clicked()
            {
                *action = Some(Action::InheritJava);
            }
        }
        let label = if java.is_some() && !self.java_ready() {
            // 跟随全局时标明路径来源，以便用户决定独立改选还是去全局设置修复。
            if server.java.is_none() {
                t("全局路径已失效", "Global path unavailable").to_owned()
            } else {
                t("路径已失效", "Path unavailable").to_owned()
            }
        } else if let Some(path) = &server.java {
            runtime_label(path)
        } else if java.is_some() {
            t("跟随全局设置", "Use global settings").to_owned()
        } else {
            t("未指定", "Not selected").to_owned()
        };
        let mut tip = t("为此服务端指定 Java", "Choose Java for this server").to_owned();
        if let Some(path) = java {
            tip.push_str(&format!("\n{}", path.display()));
        }
        // 未指定或失效时由主按钮引导重选；仅在主按钮用于重新定位服务端时保留本行入口。
        let can_choose = editable && (self.java_ready() || self.status() == details::Status::Missing);
        if setting(ui, right, "java", "Java", &label, &tip, can_choose) {
            *action = Some(Action::Java);
        }
        area.with_max_y((strip.top() - 9.).max(area.top()))
    }
}
