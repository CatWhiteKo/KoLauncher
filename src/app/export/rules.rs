//! 文件树的行内分发菜单。客户端和服务端分别设置，不用切换整份整合包的运行侧。
use super::*;
use packs::{ExportFile, ExportNeed, ExportRule};

/// 文件的勾选状态跨格式共享，平台专有设置彼此独立；只有当前格式的规则进入后台快照。
#[derive(Clone, Copy, Default)]
pub(super) struct Rules {
    modrinth: ExportRule,
    curse: ExportNeed,
}

impl Rules {
    pub(super) fn selected(self, format: ExportFormat) -> ExportRule {
        match format {
            ExportFormat::Mmc => ExportRule::default(),
            ExportFormat::CurseForge => ExportRule {
                client: self.curse,
                server: self.curse,
            },
            ExportFormat::Modrinth => self.modrinth,
        }
    }

    /// 在文件行右端留出固定插槽。英文较长，超窄时收为运行侧和状态图标，保留完整悬浮说明。
    pub(super) fn width(format: ExportFormat, row_width: f32) -> f32 {
        let slot = if row_width < 415. {
            58.
        } else if crate::locale::english() {
            104.
        } else {
            82.
        };
        match format {
            ExportFormat::Mmc => 0.,
            ExportFormat::CurseForge => slot,
            ExportFormat::Modrinth => slot * 2. + 4.,
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &Ui,
        area: Rect,
        id: usize,
        format: ExportFormat,
        file: &ExportFile,
    ) {
        let optional = file.can_offer_optional(format);
        match format {
            ExportFormat::Mmc => {}
            ExportFormat::CurseForge => {
                // 只有单一 required 标志，绝不展示客户端、服务端或不安装的伪选项。
                menu(
                    ui,
                    area,
                    id,
                    Column::Global,
                    &mut self.curse,
                    optional,
                    false,
                );
            }
            ExportFormat::Modrinth => {
                let width = (area.width() - 4.) * 0.5;
                let client = rect(area.left(), area.top(), width, area.height());
                let server = client.translate(vec2(width + 4., 0.));
                // 两侧都不安装等价于不导出，统一交给行首的文件复选框操作。
                let server_on = self.modrinth.server != ExportNeed::Unsupported;
                menu(
                    ui,
                    client,
                    id,
                    Column::Client,
                    &mut self.modrinth.client,
                    optional,
                    server_on,
                );
                let client_on = self.modrinth.client != ExportNeed::Unsupported;
                menu(
                    ui,
                    server,
                    id,
                    Column::Server,
                    &mut self.modrinth.server,
                    optional,
                    client_on,
                );
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Column {
    Global,
    Client,
    Server,
}

fn label(need: ExportNeed) -> &'static str {
    match need {
        ExportNeed::Required => language("必装", "Required"),
        ExportNeed::Optional => language("选装", "Optional"),
        ExportNeed::Unsupported => language("不装", "Off"),
    }
}

/// 每格独立响应键盘和鼠标；稳定标识跟随树节点而非滚动行号，打开菜单不会切换文件勾选。
fn menu(
    ui: &Ui,
    area: Rect,
    id: usize,
    column: Column,
    need: &mut ExportNeed,
    optional: bool,
    can_exclude: bool,
) {
    let (symbol, title) = match column {
        Column::Global => ("", "CurseForge"),
        Column::Client => ("screen", tr("客户端")),
        Column::Server => ("server", tr("服务端")),
    };
    let unavailable = if column == Column::Global {
        language(
            "仅可选装有匹配安装记录且未锁定的非前置附件。",
            "Optional files need a matching record and cannot be locked or automatic dependencies.",
        )
    } else {
        language(
            "覆盖文件和锁定项不能选装，可只附带到一侧。",
            "Overrides and locked files cannot be optional. They can be bundled for one side.",
        )
    };
    let editable = column != Column::Global || optional;
    let tip = format!("{title} · {}", label(*need));
    let key = ("export-install-rule", id, column);
    let response = if editable {
        hit(ui, area, key, &tip)
    } else {
        ui.interact(area, ui.id().with(key), Sense::hover())
            .on_hover_text(unavailable)
    };
    response
        .widget_info(|| WidgetInfo::labeled(WidgetType::Button, editable && ui.is_enabled(), &tip));
    let field = area.shrink2(vec2(0., 3.));
    if editable {
        ui.painter().rect_filled(field, CORNER_RADIUS, SURFACE);
        row_highlight(
            ui,
            response.id,
            field,
            response.hovered() || response.has_focus(),
            HOVER,
        );
    }
    let (state, tint) = match *need {
        ExportNeed::Required => ("check", if editable { TEXT } else { MUTED }),
        ExportNeed::Optional => ("choice", AMBER),
        ExportNeed::Unsupported => ("close", MUTED),
    };
    // 固定侧别图标、状态与下拉箭头各自的边距，不让长文件名挤进命中区。
    let mut inner = field.shrink2(vec2(5., 0.));
    if !symbol.is_empty() {
        glyph(
            ui,
            symbol,
            centered(inner.left_center() + vec2(8., 0.), 16.),
            tint,
        );
        inner.min.x += 18.;
    }
    if editable {
        glyph(
            ui,
            "down",
            centered(inner.right_center() - vec2(6., 0.), 12.),
            MUTED,
        );
        inner.max.x -= 13.;
    }
    if area.width() < 65. {
        glyph(ui, state, centered(inner.center(), 14.), tint);
    } else {
        line(ui, inner, label(*need), 13., false, tint, Align::Center);
    }
    if !editable {
        return;
    }
    Popup::menu(&response).show(|ui| {
        ui.set_width(142.);
        ui.label(RichText::new(title).color(MUTED).font(face(13., true)));
        for choice in [
            ExportNeed::Required,
            ExportNeed::Optional,
            ExportNeed::Unsupported,
        ] {
            if choice == ExportNeed::Unsupported && column == Column::Global {
                continue;
            }
            let reason = match choice {
                ExportNeed::Optional if !optional => Some(unavailable),
                ExportNeed::Unsupported if !can_exclude => Some(language(
                    "至少保留一侧，或取消勾选文件。",
                    "Keep at least one side, or deselect the file.",
                )),
                _ => None,
            };
            let response = ui
                .add_enabled_ui(reason.is_none(), |ui| {
                    ui.selectable_label(*need == choice, label(choice))
                })
                .inner;
            if let Some(reason) = reason {
                response.on_disabled_hover_text(reason);
            } else if response.clicked() {
                *need = choice;
                ui.close();
            }
        }
    });
}

/// 分侧设置不能漏入 CurseForge，两个平台的选装位也不能影响本地完整副本。
#[cfg(test)]
#[test]
fn export_rules_are_format_specific() {
    let mut draft = Rules::default();
    draft.modrinth.client = ExportNeed::Optional;
    draft.modrinth.server = ExportNeed::Unsupported;
    assert_eq!(
        draft.selected(ExportFormat::CurseForge),
        ExportRule::default()
    );
    draft.curse = ExportNeed::Optional;
    assert_eq!(draft.selected(ExportFormat::Mmc), ExportRule::default());
    assert_eq!(draft.selected(ExportFormat::Modrinth), draft.modrinth);
    assert_eq!(
        draft.selected(ExportFormat::CurseForge),
        ExportRule {
            client: ExportNeed::Optional,
            server: ExportNeed::Optional,
        }
    );
}
