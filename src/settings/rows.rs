//! 本机 Java 单选行与在线版本行。正文、回收和选择指示器的命中区域彼此分离，宽度不足时先省略次要信息。

use super::{Choice, widgets};
use crate::{
    design::{
        AMBER, ERROR, HOVER, MINT, MUTED, OUTLINE, SELECTED, TEXT, centered, face, glyph, hit,
        line, rect,
    },
    java::Release,
};
use eframe::egui::*;

pub(super) struct Local<'a> {
    pub key: &'a str,
    pub symbol: &'a str,
    pub title: &'a str,
    pub detail: &'a str,
    pub item: Option<&'a Choice>,
    pub checked: bool,
    pub enabled: bool,
    pub removing: bool,
    pub removable: bool,
    pub reason: &'a str,
}

pub(super) struct Click {
    pub choose: bool,
    pub remove: bool,
}

impl<'a> Local<'a> {
    /// 自动匹配、继承和失效路径也是唯一单选组的一部分。
    pub fn plain(
        symbol: &'a str,
        title: &'a str,
        detail: &'a str,
        checked: bool,
        enabled: bool,
    ) -> Self {
        Self {
            key: symbol,
            symbol,
            title,
            detail,
            item: None,
            checked,
            enabled,
            removing: false,
            removable: false,
            reason: "",
        }
    }

    fn tooltip(&self) -> String {
        let Some(item) = self.item else {
            return self.detail.to_owned();
        };
        let extra = if self.removing {
            "正在移到回收站"
        } else if item.runtime.major < 17 {
            "需要 Java 17 或更高版本"
        } else if !item.runtime.compatible(0) {
            "处理器架构不匹配"
        } else if item.managed.is_some() {
            "启动器目录"
        } else if item.runtime.portable {
            "选用时检查此便携运行环境"
        } else {
            ""
        };
        let mut lines = Vec::new();
        if !extra.is_empty() {
            lines.push(extra);
        }
        lines.push(self.detail);
        lines.join("\n")
    }

    pub fn draw(&self, ui: &mut Ui, reveal: &mut bool) -> Click {
        let area = widgets::slot(ui, 66.0);
        let mid = area.center().y;
        let circle = pos2(area.right() - 25.0, mid);
        let trash = centered(pos2(area.right() - 65.0, mid), 34.0);
        // 整行选择与回收始终互斥。禁用垃圾桶后，该区域仍不会落到选择操作。
        let select = if self.removable {
            rect(
                area.left(),
                area.top(),
                trash.left() - area.left(),
                area.height(),
            )
        } else {
            area
        };
        let mut response = if self.enabled {
            hit(ui, select, ("local-java", self.key), "")
        } else {
            ui.interact(
                select,
                ui.id().with(("local-java", self.key)),
                Sense::hover(),
            )
        };
        if self.removable && self.enabled {
            let end = rect(
                trash.right(),
                area.top(),
                area.right() - trash.right(),
                area.height(),
            );
            response = response.union(hit(ui, end, ("local-radio", self.key), ""));
        }
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::RadioButton,
                self.enabled,
                self.checked,
                self.title,
            )
        });
        if *reveal && self.checked {
            response.scroll_to_me(None);
            *reveal = false;
        }
        if !ui.is_rect_visible(area) {
            return Click {
                choose: false,
                remove: false,
            };
        }
        let response = response.on_hover_text(self.tooltip());
        let active = response.has_focus() || (response.hovered() && self.enabled);
        let painter = ui.painter();
        if self.checked || active {
            let outline = if response.has_focus() {
                MINT
            } else if self.checked {
                Color32::from_rgb(89, 183, 169)
            } else {
                OUTLINE
            };
            painter.rect(
                area.shrink2(vec2(1.0, 2.0)),
                10,
                if self.checked {
                    Color32::from_rgb(29, 68, 73)
                } else {
                    HOVER
                },
                Stroke::new(1.0_f32, outline),
                StrokeKind::Inside,
            );
        } else {
            painter.hline(
                area.left() + 48.0..=area.right() - 13.0,
                area.bottom() - 1.0,
                Stroke::new(1.0_f32, Color32::from_rgb(36, 63, 76)),
            );
        }

        // 最右侧始终保留唯一的选择状态。已移除或不可用的运行时只能显示提示。
        let tint = if self.symbol == "notice" {
            AMBER
        } else if self.checked {
            MINT
        } else if self.enabled {
            MUTED
        } else {
            Color32::from_rgb(120, 147, 162)
        };
        glyph(
            ui,
            self.symbol,
            centered(pos2(area.left() + 25.0, mid), 22.0),
            tint,
        );
        if self.removing {
            glyph(ui, "refresh", centered(circle, 18.0), AMBER);
        } else if !self.enabled && !self.checked {
            glyph(ui, "notice", centered(circle, 18.0), AMBER);
        } else {
            let stroke = Stroke::new(
                1.5_f32,
                if self.checked {
                    MINT
                } else {
                    Color32::from_rgb(113, 148, 163)
                },
            );
            painter.circle(
                circle,
                8.5,
                if self.checked {
                    MINT
                } else {
                    Color32::TRANSPARENT
                },
                stroke,
            );
            if self.checked {
                glyph(
                    ui,
                    "check",
                    centered(circle, 14.0),
                    Color32::from_rgb(16, 58, 60),
                );
            }
        }

        let mut right = area.right() - if self.removable { 90.0 } else { 49.0 };
        if let Some(item) = self.item {
            // 有足够空间时才绘制架构标记，优先保留版本和选择入口。
            if !item.runtime.arch.is_empty()
                && area.width() >= if self.removable { 410.0 } else { 370.0 }
            {
                let width = ui
                    .painter()
                    .layout_no_wrap(item.runtime.arch.clone(), face(12.0, false), TEXT)
                    .size()
                    .x
                    .min(78.0)
                    + 14.0;
                right -= width;
                let badge = rect(right, mid - 11.0, width, 22.0);
                painter.rect_filled(
                    badge,
                    6,
                    if self.checked {
                        Color32::from_rgb(39, 88, 84)
                    } else {
                        SELECTED
                    },
                );
                line(
                    ui,
                    badge.shrink2(vec2(5.0, 0.0)),
                    &item.runtime.arch,
                    12.0,
                    false,
                    if self.checked {
                        Color32::from_rgb(177, 237, 221)
                    } else {
                        MUTED
                    },
                    Align::Center,
                );
                right -= 10.0;
            }
            if item.managed.is_some() && right - area.left() >= 170.0 {
                right -= 24.0;
                glyph(ui, "package", centered(pos2(right + 9.0, mid), 18.0), MINT);
            }
        }
        let x = area.left() + 49.0;
        let span = right - x;
        let title_area = rect(x, mid - 23.0, span, 23.0);
        let used = line(
            ui,
            title_area,
            self.title,
            15.0,
            true,
            if self.enabled || self.checked {
                TEXT
            } else {
                MUTED
            },
            Align::Min,
        );
        let secondary = if self.checked {
            Color32::from_rgb(183, 220, 215)
        } else {
            MUTED
        };
        if let Some(item) = self.item
            && span - used >= 48.0
        {
            line(
                ui,
                rect(x + used + 11.0, mid - 22.0, span - used - 11.0, 23.0),
                &item.runtime.vendor,
                12.0,
                false,
                secondary,
                Align::Min,
            );
        }
        let detail = if self.removing {
            "正在移到回收站…"
        } else {
            self.detail
        };
        let detail_area = rect(x, mid + 2.0, span, 20.0);
        if self.item.is_some() || matches!(self.symbol, "notice" | "refresh") {
            widgets::path_line(ui, detail_area, detail, 12.0, secondary);
        } else {
            line(ui, detail_area, detail, 12.0, false, secondary, Align::Min);
        }

        let mut remove = false;
        if self.removable {
            let key = ("recycle-java", self.key);
            let recycle = if self.reason.is_empty() {
                hit(ui, trash, key, "移到回收站")
            } else {
                ui.interact(trash, ui.id().with(key), Sense::hover())
                    .on_hover_text(self.reason)
            };
            recycle.widget_info(|| {
                WidgetInfo::labeled(
                    WidgetType::Button,
                    self.reason.is_empty(),
                    format!("将 {} 移到回收站", self.title),
                )
            });
            if recycle.hovered() && self.reason.is_empty() || recycle.has_focus() {
                painter.rect_filled(trash, 8, Color32::from_rgb(94, 49, 52));
            }
            glyph(
                ui,
                "trash",
                centered(trash.center(), 19.0),
                if self.reason.is_empty() {
                    ERROR
                } else {
                    MUTED.gamma_multiply(0.5)
                },
            );
            remove = self.reason.is_empty() && recycle.clicked();
        }
        Click {
            choose: self.enabled && response.clicked(),
            remove,
        }
    }
}

/// 已安装的精确构建只显示包图标。在线列表不显示单选状态，避免误读为当前运行环境。
pub(super) fn release(ui: &mut Ui, release: &Release, installed: bool, latest: bool) -> bool {
    let area = widgets::slot(ui, 50.0);
    let id = release.id();
    let tip = if installed {
        format!("已安装 Java {id}")
    } else {
        format!("下载并安装 Java {id}")
    };
    let key = ("java-version", id.as_str());
    let response = if installed {
        ui.interact(area, ui.id().with(key), Sense::hover())
            .on_hover_text(&tip)
    } else {
        hit(ui, area, key, &tip)
    };
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, !installed, &tip));
    if !installed && (response.hovered() || response.has_focus()) {
        ui.painter()
            .rect_filled(area.shrink2(vec2(0.0, 2.0)), 8, SELECTED);
    } else {
        ui.painter().hline(
            area.left() + 10.0..=area.right() - 10.0,
            area.bottom() - 1.0,
            Stroke::new(1.0_f32, OUTLINE),
        );
    }
    let mid = area.center().y;
    let right = area.right() - 43.0;
    glyph(
        ui,
        if installed { "package" } else { "download" },
        centered(pos2(area.right() - 22.0, mid), 20.0),
        if installed { MUTED } else { MINT },
    );
    let x = area.left() + 14.0;
    let span = (right - x - 92.0).max(70.0);
    let used = line(
        ui,
        rect(x, area.top(), span, area.height()),
        &release.version,
        15.0,
        true,
        if installed { MUTED } else { TEXT },
        Align::Min,
    );
    let build_x = (x + used + 16.0).max(area.left() + (area.width() / 3.0).min(175.0));
    line(
        ui,
        rect(build_x, area.top(), right - build_x - 8.0, area.height()),
        &format!("构建 {}", release.build),
        13.0,
        false,
        MUTED,
        Align::Min,
    );
    if latest && right - build_x > 165.0 {
        line(
            ui,
            rect(right - 57.0, area.top(), 47.0, area.height()),
            "最新",
            13.0,
            false,
            AMBER,
            Align::Center,
        );
    }
    !installed && response.clicked()
}
