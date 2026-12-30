//! 列表、筛选菜单和组件明细使用相同的环境分类。没有明确依据时保留未知，不从名称猜测。
use super::*;
use packs::managed::Environment;

fn identity(side: Environment) -> (&'static str, &'static str) {
    match side {
        Environment::Client => ("screen", tr("客户端")),
        Environment::Server => ("server", tr("服务端")),
        Environment::Both => ("both-sides", tr("双端可用")),
        Environment::Unknown => ("unknown-side", tr("环境未知")),
    }
}

#[derive(Default, PartialEq, Clone, Copy)]
pub(super) struct Filter {
    side: Option<Environment>,
    nested: bool,
    // 只保留筛选意图，不跨扫描复用文件归属。None 为两层，true 为作者原件，false 为个人扩展。
    pub(super) author: Option<bool>,
}
impl Filter {
    pub(super) fn active(self) -> bool {
        self.side.is_some() || self.nested || self.author.is_some()
    }
    pub(super) fn icon(self) -> &'static str {
        if let Some(author) = self.author {
            return if author { "package" } else { "user" };
        }
        self.side
            .map(|s| identity(s).0)
            .unwrap_or(if self.nested { "nested" } else { "tag" })
    }
    pub(super) fn matches(self, item: &Item) -> bool {
        self.side.is_none_or(|side| side == item.environment)
            && (!self.nested || !item.embedded.is_empty())
    }

    /// 运行环境、内嵌条件和文本查询可以叠加。菜单只在打开时统计数量。
    pub(super) fn menu(&mut self, ui: &mut Ui, items: &[Item]) -> bool {
        let before = *self;
        if ui
            .selectable_label(self.side.is_none() && !self.nested, tr("全部运行环境"))
            .clicked()
        {
            // 运行侧与整合包归属为独立维度，重置其中一个不能清空另一个。
            self.side = None;
            self.nested = false;
        }
        for side in [
            Environment::Client,
            Environment::Server,
            Environment::Both,
            Environment::Unknown,
        ] {
            let (key, name) = identity(side);
            let n = items
                .iter()
                .filter(|v| v.environment == side && (!self.nested || !v.embedded.is_empty()))
                .count();
            let selected = self.side == Some(side);
            let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.), Sense::hover());
            if btn(
                ui,
                area,
                key,
                &format!("{name}    {n}"),
                "",
                if selected { Tone::Active } else { Tone::Tab },
            )
            .clicked()
            {
                self.side = (!selected).then_some(side);
            }
        }
        ui.add(crate::design::pixel_check(&mut self.nested, tr("仅显示含内嵌模组的文件")));
        before != *self
    }
}

/// 副标题中的环境图标展示判定来源。内嵌图标只打开只读明细，不参与外层 JAR 的启停与更新。
pub(super) fn badges(ui: &Ui, item: &Item, start: Pos2) -> (f32, bool) {
    let (key, name) = identity(item.environment);
    let slot = centered(start + vec2(8., 0.), 16.);
    glyph(ui, key, slot, MUTED);
    let tip = if item.environment_source.is_empty() {
        name.to_owned()
    } else {
        format!("{name} · {}", item.environment_source)
    };
    ui.interact(slot.expand(2.), ui.id().with("side"), Sense::hover())
        .on_hover_text(tip);
    if item.embedded.is_empty() && !item.embedded_incomplete {
        return (22., false);
    }
    let area = centered(start + vec2(30., 0.), 20.);
    // 只根据扫描状态补充提示，不改写内嵌模组的名称、路径和判定来源。
    let tip = if crate::locale::english() {
        let count = item.embedded.len();
        if item.embedded_incomplete {
            format!("Nested mods found: {count}. Some entries could not be read.")
        } else {
            format!("View nested mods ({count})")
        }
    } else if item.embedded_incomplete {
        format!("已识别 {} 个内嵌模组，部分内容未解析", item.embedded.len())
    } else {
        format!("查看 {} 个内嵌模组", item.embedded.len())
    };
    let open = hit(ui, area, "nested", &tip);
    glyph(
        ui,
        "nested",
        area.shrink(2.),
        if item.embedded_incomplete {
            AMBER
        } else {
            MINT
        },
    );
    (44., open.clicked())
}

pub(super) fn details(ui: &mut Ui, item: &Item) {
    if item.embedded_incomplete {
        ui.colored_label(
            AMBER,
            tr("部分归档无法读取或超出扫描限制，以下仅列出已核实的组件。"),
        );
    }
    // 组件没有独立的磁盘文件。路径只供核对，不提供会误操作外层模组的按钮。
    let height = (ui.ctx().content_rect().height() - 290.).clamp(90., 400.);
    ScrollArea::vertical()
        .max_height(height)
        .id_salt(("nested-list", &item.sha1))
        .show_rows(ui, 48., item.embedded.len(), |ui, range| {
            for i in range {
                let child = &item.embedded[i];
                let (key, label) = identity(child.environment);
                let (area, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 48.), Sense::hover());
                let slot = centered(area.left_center() + vec2(12., 0.), 18.);
                glyph(ui, key, slot, MUTED);
                ui.interact(slot, ui.id().with(("side", i)), Sense::hover())
                    .on_hover_text(if child.environment_source.is_empty() {
                        label.to_owned()
                    } else {
                        format!("{label} · {}", child.environment_source)
                    });
                let title = format!("{}  {}", child.name, child.version);
                let meta = format!("{}   ·   {}", child.id, child.path);
                let left = area.left() + 30.;
                line(
                    ui,
                    rect(left, area.top(), area.width() - 32., 23.),
                    &title,
                    15.,
                    true,
                    TEXT,
                    Align::Min,
                );
                line(
                    ui,
                    rect(left, area.top() + 24., area.width() - 32., 21.),
                    &meta,
                    13.,
                    false,
                    MUTED,
                    Align::Min,
                );
                ui.interact(
                    rect(left, area.top(), area.width() - 32., 48.),
                    ui.id().with(("info", i)),
                    Sense::hover(),
                )
                .on_hover_text(format!("{title}\n{meta}"));
            }
        });
}
