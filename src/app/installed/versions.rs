//! 单模组的新版、历史版本和忽略记录共用同一份已校验的发布列表，避免重新选择时误换发布。
use super::*;

#[derive(Default, PartialEq, Copy, Clone, Hash)]
enum Tab {
    #[default]
    New,
    Older,
    Ignored,
}

#[derive(Default)]
pub(super) struct Picker {
    tab: Tab,
    // 只有降级需要第二步确认，索引始终指向本弹窗持有的不可变历史列表。
    confirm: Option<usize>,
}

impl Picker {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        app: &mut Launcher,
        target: &Instance,
        item: &Item,
        versions: &mut Available,
    ) -> Option<ModChange> {
        // 降级确认替换整个选择器；真实版本号、文件名和依赖内容不作为动效身份。
        liquid::page(ui, "mod-version-view", self.confirm.is_some());
        if let Some(i) = self.confirm {
            let old = &versions.history[i];
            let (added, removed) = versions.dependency_changes(old);
            ui.colored_label(AMBER, "降级前请确认存档与配置兼容性");
            ScrollArea::vertical().id_salt("older-details").max_height(170.).show(ui, |ui| {
                ui.add(Label::new(RichText::new(&old.name).strong()).wrap());
                ui.add(Label::new(old.file_name()).wrap().selectable(true));
                if !added.is_empty() {
                    ui.label(format!("新增必需依赖  {}", added.join("、")));
                }
                if !removed.is_empty() {
                    ui.label(format!("不再要求  {}", removed.join("、")));
                }
                ui.colored_label(MUTED,"将检查依赖并保留原模组，可在模组历史中撤销。存档和配置不会随模组一起回退。");
            });
            return ui
                .horizontal_wrapped(|ui| {
                    if button(ui, "", "返回", false).clicked() {
                        self.confirm = None;
                    }
                    button(ui, "download", "确认降级", true).clicked().then(|| {
                        ModChange::Update(Box::new((versions.project.clone(), old.clone())), true)
                    })
                })
                .inner;
        }
        // 用独立标签隔开历史版本，避免把没有更新的项目误显示为可升级。
        let count = versions.ignored.len();
        ui.horizontal_wrapped(|ui| {
            for (key, label, n) in [
                (Tab::New, "新版", versions.releases.len() - count),
                (Tab::Older, "历史版本", versions.history.len()),
                (Tab::Ignored, "已忽略", count),
            ] {
                if ui
                    .selectable_label(self.tab == key, format!("{label}  {n}"))
                    .clicked()
                {
                    self.tab = key;
                }
            }
        });
        // 普通分类只替换标签下方的列表，等本轮点击生效后再读取新分类。
        liquid::page(ui, "mod-version-tab", self.tab);
        let older = self.tab == Tab::Older;
        let hidden = self.tab == Tab::Ignored;
        let rows: Vec<_> = if older {
            versions.history.iter().collect()
        } else {
            versions
                .releases
                .iter()
                .filter(|v| versions.ignored.contains(&v.id) == hidden)
                .collect()
        };
        if rows.is_empty() {
            ui.colored_label(
                MUTED,
                match self.tab {
                    Tab::New => "当前渠道没有可用更新",
                    Tab::Older => "当前渠道没有更早的兼容版本",
                    Tab::Ignored => "没有已忽略的兼容新版",
                },
            );
            return None;
        }
        let source = if versions.project.source == Source::Modrinth {
            "Modrinth"
        } else {
            "CurseForge"
        };
        let deps = if app.lib.mod_preferences().dependencies {
            "自动补齐必需依赖"
        } else {
            "需自行安装前置"
        };
        let state = if item.enabled { "" } else { " · 保持禁用" };
        if hidden {
            ui.colored_label(MUTED, "恢复提醒后可在新版列表中选择安装。");
        } else {
            ui.colored_label(MUTED, format!("{source} · {deps}{state}"));
        }
        let mut change = None;
        let mut reminder = None;
        let height = (ui.ctx().content_rect().height() - 300.).clamp(94., 320.);
        ui.spacing_mut().item_spacing.y = 0.;
        ScrollArea::vertical()
            .id_salt((&item.sha1, older, hidden))
            .max_height(height)
            .show_rows(ui, 56., rows.len(), |ui, range| {
                for i in range {
                    let row = rows[i];
                    let (area, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 56.), Sense::hover());
                    // 忽略按钮的热区与安装行完全分离，点恢复提醒永远不会触发下载。
                    let mut body = area;
                    if !older {
                        body.max.x -= 42.;
                    }
                    let verb = if hidden {
                        "恢复提醒"
                    } else if older {
                        "查看降级详情"
                    } else {
                        "更新"
                    };
                    let response = hit(
                        ui,
                        body,
                        ("version", &row.id),
                        &format!("{verb} · {}", row.file_name()),
                    );
                    row_highlight(
                        ui,
                        response.id,
                        body.shrink(1.),
                        response.hovered() || response.has_focus(),
                        SELECTED,
                    );
                    let text_width = (body.width() - 54.).max(1.);
                    let left = body.left() + 8.;
                    line(
                        ui,
                        rect(left, body.top() + 4., text_width, 24.),
                        &row.name,
                        15.,
                        true,
                        TEXT,
                        Align::Min,
                    );
                    let meta = [
                        row.channel().to_owned(),
                        row.date().to_owned(),
                        row.size().map(bytes_text).unwrap_or_default(),
                    ]
                    .into_iter()
                    .filter(|v| !v.is_empty())
                    .collect::<Vec<_>>()
                    .join("   ·   ");
                    line(
                        ui,
                        rect(left, body.top() + 28., text_width, 22.),
                        &meta,
                        13.,
                        false,
                        if row.channel() == "正式版" {
                            MUTED
                        } else {
                            AMBER
                        },
                        Align::Min,
                    );
                    if !hidden {
                        glyph(
                            ui,
                            if older { "clock" } else { "download" },
                            centered(body.right_center() - vec2(20., 0.), 19.),
                            MINT,
                        );
                    }
                    let toggle = !older
                        && btn(
                            ui,
                            centered(area.right_center() - vec2(19., 0.), 34.),
                            if hidden { "restore" } else { "unwear" },
                            "",
                            if hidden {
                                "恢复更新提醒"
                            } else {
                                "仅忽略这个版本"
                            },
                            Tone::Tab,
                        )
                        .clicked();
                    if toggle || (hidden && response.clicked()) {
                        reminder = Some(row);
                    } else if response.clicked() {
                        if older {
                            self.confirm = Some(i);
                        } else {
                            change = Some(ModChange::Update(
                                Box::new((versions.project.clone(), row.clone())),
                                false,
                            ));
                        }
                    }
                }
            });
        // 存盘完成后再改变分组计数，写入失败时保留当前行，用户可直接重试。
        if let Some(row) = reminder {
            let result = packs::updates::set_ignored(&app.lib.root, &target.target(), row, !hidden);
            if app.report(result).is_some() {
                if hidden {
                    versions.ignored.remove(&row.id);
                } else {
                    versions.ignored.insert(row.id.clone());
                }
            }
        }
        change
    }
}
