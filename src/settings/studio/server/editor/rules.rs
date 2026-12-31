//! 规则面板直接使用本次进程回显或停服存档。写入草稿与服务端确认值分开保存。
use super::*;
mod catalog;
mod status;
use catalog::{
    Kind::{Flag, Number},
    Rule,
};
use rule_state::State;

mod controls;

#[derive(Default)]
pub(super) struct Rules {
    // 规则目录只跟随版本，点击物件无需选中，也没有第二套编辑区。
    version: Option<GameVersion>,
    rules: Vec<Rule>,
    group: usize,
    filter: String,
    custom: String,
    custom_ready: bool,
    saved: status::Snapshot,
    // 按实际命令名存放各自的输入，切换分组或搜索时不把某个数字传给别的规则。
    drafts: HashMap<String, String>,
    error: String,
}

/// 这里只保留分组和短名称；像素图直接用规则 ID，提示中的名称和命令由规则目录提供。
fn label(id: &str) -> (usize, &'static str) {
    match id {
        "keep_inventory" => (1, t("保留物品", "Inventory")),
        "immediate_respawn" => (1, t("立即重生", "Respawn")),
        "show_death_messages" => (1, t("死亡消息", "Death info")),
        "natural_health_regeneration" => (1, t("自然恢复", "Healing")),
        "pvp" => (1, t("玩家对战", "PvP")),
        "fall_damage" => (1, t("摔落伤害", "Falls")),
        "fire_damage" => (1, t("火焰伤害", "Fire damage")),
        "drowning_damage" => (1, t("溺水伤害", "Drowning")),
        "freeze_damage" => (1, t("冰冻伤害", "Freezing")),
        "respawn_radius" => (1, t("重生半径", "Spawn area")),
        "players_sleeping_percentage" => (1, t("睡眠比例", "Sleep %")),
        "limited_crafting" => (1, t("限制合成", "Crafting")),
        "show_advancement_messages" => (1, t("进度公告", "Milestones")),
        "advance_time" => (2, t("昼夜更替", "Day cycle")),
        "advance_weather" => (2, t("天气变化", "Weather")),
        "random_tick_speed" => (2, t("随机刻", "Tick speed")),
        "fire_spread_radius_around_player" => (2, t("火焰蔓延", "Fire spread")),
        "max_snow_accumulation_height" => (2, t("积雪高度", "Snow depth")),
        "water_source_conversion" => (2, t("水源再生", "Water")),
        "lava_source_conversion" => (2, t("熔岩再生", "Lava")),
        "spread_vines" => (2, t("藤蔓生长", "Vines")),
        "block_drops" => (2, t("方块掉落", "Block drops")),
        "entity_drops" => (2, t("实体掉落", "Entity drops")),
        "forgive_dead_players" => (3, t("死亡宽恕", "Forgiveness")),
        "universal_anger" => (3, t("普遍愤怒", "Anger")),
        "mob_griefing" => (3, t("生物破坏", "Griefing")),
        "mob_drops" => (3, t("生物掉落", "Mob loot")),
        "spawn_mobs" => (3, t("生成生物", "Spawning")),
        "spawn_monsters" => (3, t("怪物", "Monsters")),
        "spawn_phantoms" => (3, t("幻翼", "Phantoms")),
        "spawn_patrols" => (3, t("巡逻队", "Patrols")),
        "spawn_wandering_traders" => (3, t("流浪商人", "Traders")),
        "spawn_wardens" => (3, t("监守者", "Wardens")),
        "raids" => (3, t("袭击", "Raids")),
        "max_entity_cramming" => (3, t("实体挤压", "Cramming")),
        "reduced_debug_info" => (4, t("精简调试", "Debug info")),
        "send_command_feedback" => (4, t("命令反馈", "Feedback")),
        "command_blocks_work" => (4, t("命令方块", "Cmd blocks")),
        "command_block_output" => (4, t("方块输出", "Output")),
        "log_admin_commands" => (4, t("管理日志", "Admin log")),
        "max_block_modifications" => (4, t("方块上限", "Block limit")),
        "max_command_sequence_length" => (4, t("命令长度", "Chain limit")),
        "max_command_forks" => (4, t("命令分支", "Fork limit")),
        "elytra_movement_check" => (1, t("鞘翅检查", "Elytra check")),
        "player_movement_check" => (1, t("移动检查", "Move check")),
        "players_nether_portal_default_delay" => (1, t("传送等待", "Portal delay")),
        "players_nether_portal_creative_delay" => (1, t("创造传送", "Creative delay")),
        "ender_pearls_vanish_on_death" => (1, t("珍珠消失", "Pearl loss")),
        "spectators_generate_chunks" => (2, t("旁观加载", "Spectators")),
        "spawn_chunk_radius" => (2, t("出生区块", "Spawn chunks")),
        "projectiles_can_break_blocks" => (2, t("弹射破坏", "Projectiles")),
        "block_explosion_drop_decay" => (2, t("方块衰减", "Block decay")),
        "mob_explosion_drop_decay" => (3, t("爆炸衰减", "Mob decay")),
        "tnt_explosion_drop_decay" => (2, t("TNT衰减", "TNT decay")),
        "global_sound_events" => (2, t("全局音效", "Global sounds")),
        "fire_tick" => (2, t("火焰蔓延", "Fire spread")),
        "allow_fire_ticks_away_from_player" => (2, t("远处蔓延", "Distant fires")),
        "tnt_explodes" => (2, t("TNT爆炸", "TNT")),
        "locator_bar" => (1, t("定位栏", "Locator bar")),
        "spawner_blocks_work" => (3, t("刷怪笼", "Spawners")),
        "allow_entering_nether_using_portals" => (2, t("下界传送", "Nether travel")),
        _ => (4, t("自定义", "Custom")),
    }
}

/// 常用项仅引用原有规则，搜索时各条命令仍只出现一次，不产生第二份参数状态。
fn common(id: &str) -> bool {
    matches!(
        id,
        "keep_inventory"
            | "immediate_respawn"
            | "pvp"
            | "players_sleeping_percentage"
            | "advance_time"
            | "advance_weather"
            | "random_tick_speed"
            | "mob_griefing"
    )
}

fn title(rule: &Rule) -> String {
    let (id, zh) = (rule.id, rule.zh);
    if id.is_empty() {
        t("自定义规则", "Custom rule").to_owned()
    } else if english() {
        readable(id)
    } else {
        zh.to_owned()
    }
}

impl Rules {
    /// 分类图案与规则物件都用原色像素图。小窗口统一收起文字，保留完整提示与键盘导航。
    fn toolbar(&mut self, ui: &mut Ui) {
        let mut bar = row(ui, 38.);
        let width = (bar.width() * 0.33)
            .clamp(128., 300.)
            .min((bar.width() - 175.).max(96.));
        let search = take_right(&mut bar, width).shrink2(vec2(0., 2.));
        search_field_with_icons(
            ui,
            search,
            "rule-filter",
            &mut self.filter,
            if width < 185. {
                t("搜索", "Search")
            } else {
                t("搜索规则或 ID", "Find rule or ID")
            },
            true,
            |ui, key, area, _| {
                items::rule(
                    ui,
                    if key == "search" {
                        "find_rule"
                    } else {
                        "clear_rule"
                    },
                    area,
                );
            },
        );
        let groups = [
            ("group_common", t("常用", "Common")),
            ("group_player", t("玩家", "Players")),
            ("group_world", t("世界", "World")),
            ("group_mobs", t("生物", "Mobs")),
            ("group_commands", t("指令", "Commands")),
            ("custom_rule", t("自定义", "Custom")),
        ];
        // 前五项均分可用宽度，自定义入口紧邻搜索栏。宽度不足时整行只绘制物件。
        let custom = take_right(&mut bar, 36.);
        let width = (bar.width() / 5.).min(122.);
        let full = width >= if english() { 108. } else { 70. };
        for (i, (icon, name)) in groups.into_iter().enumerate() {
            let area = if i == 5 {
                custom
            } else {
                rect(
                    bar.left() + width * i as f32,
                    bar.top(),
                    width,
                    bar.height(),
                )
            }
            .shrink2(vec2(1., 1.));
            let active = self.group == i && self.filter.trim().is_empty();
            let response = hit(ui, area, ("rule-group", i), name);
            response.widget_info(|| {
                WidgetInfo::selected(WidgetType::SelectableLabel, true, active, name)
            });
            if active && glass::active() {
                // 筛选后没有选中分组时不画指示线，保持原有搜索和分类切换语义。
                glass::selected(ui, area, 1.);
            } else if active {
                ui.painter().rect_filled(area, CORNER_RADIUS, SELECTED);
            } else {
                row_highlight(
                    ui,
                    response.id,
                    area,
                    response.hovered() || response.has_focus(),
                    HOVER,
                );
            }
            if full && i != 5 {
                let color = if active { MINT } else { TEXT };
                let span = ui
                    .painter()
                    .layout_no_wrap(name.into(), face(14., true), color)
                    .size()
                    .x;
                let center = area.center() - vec2((span + 6.) * 0.5, 0.);
                items::rule(ui, icon, centered(center, 21.));
                line(
                    ui,
                    area.with_min_x(center.x + 16.),
                    name,
                    14.,
                    true,
                    color,
                    Align::Min,
                );
            } else {
                items::rule(ui, icon, centered(area.center(), area.width().min(23.)));
            }
            if response.clicked() {
                self.group = i;
                self.filter.clear();
                self.error.clear();
                ui.ctx().request_repaint();
            }
        }
    }

    /// 自定义规则保留独立的 ID 输入栏，确认 ID 后同样直接显示开关或数值框。
    fn custom_name(&mut self, ui: &mut Ui) {
        let area = row(ui, 40.);
        let bounds = Rect::from_center_size(area.center(), vec2(area.width().min(480.), 34.));
        let id = ui.id().with("custom-rule-id");
        liquid::field(ui, id, bounds, ui.memory(|m| m.has_focus(id)));
        let hint = if self.version.is_some_and(|v| v >= catalog::REGISTRY) {
            "namespace:rule"
        } else {
            t("规则 ID", "Rule ID")
        };
        let input = ui.place(
            bounds.shrink2(vec2(12., 2.)),
            TextEdit::singleline(&mut self.custom)
                .frame(false)
                .id(id)
                .desired_width(bounds.width() - 24.)
                .char_limit(161)
                .vertical_align(Align::Center)
                .hint_text(hint),
        );
        if input.changed() {
            self.custom_ready = false;
            self.error.clear();
        }
        if input.lost_focus()
            && !self.custom.is_empty()
            && !ui.input(|i| i.key_pressed(Key::Escape))
        {
            // 先校验完整标识再自动查询，输入途中不发送不完整的模组命令。
            let check = catalog::command(
                &self.rules,
                self.version,
                self.rules.len() - 1,
                &self.custom,
                None,
            );
            self.custom_ready = check.is_ok();
            self.error = check.err().map_or_else(String::new, |e| e.to_string());
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        folder: &Path,
        process: Option<&Running>,
        version: Option<GameVersion>,
    ) {
        // 一次进程一个目录和状态缓存。晚到的启动行改变版本时，不把旧命令的输入带到新版本。
        if self.rules.is_empty() || self.version != version {
            *self = Self {
                version,
                rules: catalog::catalog(version),
                ..Self::default()
            };
        }
        if process.is_none() {
            self.saved.load(ui, folder);
        }
        if version.is_some() {
            self.toolbar(ui);
        }
        let custom = version.is_none() || (self.group == 5 && self.filter.trim().is_empty());
        if custom {
            self.custom_name(ui);
        }
        if !self.error.is_empty() {
            ui.add(Label::new(RichText::new(&self.error).color(ERROR)).wrap());
        }
        if custom && !self.custom_ready {
            return;
        }

        // 搜索命中项仍引用同一条规则，常用分组和原分组共享输入及最新状态。
        let filter = self.filter.trim().to_lowercase();
        let visible: Vec<_> = self
            .rules
            .iter()
            .enumerate()
            .filter_map(|(i, rule)| {
                if rule.id.is_empty() {
                    return custom.then_some(i);
                }
                let (group, short) = label(rule.id);
                let show = if custom {
                    false
                } else if !filter.is_empty() {
                    rule.key.to_lowercase().contains(&filter)
                        || rule.zh.contains(&filter)
                        || short.to_lowercase().contains(&filter)
                        || title(rule).to_lowercase().contains(&filter)
                } else if self.group == 0 {
                    common(rule.id)
                } else {
                    group == self.group
                };
                show.then_some(i)
            })
            .collect();
        if visible.is_empty() {
            let area = row(ui, 50.);
            line(
                ui,
                area,
                t("无匹配规则", "No matching rules"),
                14.,
                false,
                MUTED,
                Align::Center,
            );
            return;
        }

        // 确保每格都容得下可编辑的数值框。最后一行单独居中，矮窗沿用工作区的单层滚动。
        let count = visible.len();
        let fit = ((ui.available_width() / 112.).floor() as usize).clamp(1, 8);
        let rows = count.div_ceil(fit);
        let columns = count.div_ceil(rows);
        let available = (ui.clip_rect().height() - 60.).max(0.);
        let height = (available / rows as f32).clamp(121., 176.);
        let total = height * rows as f32;
        ui.add_space(8. + ((available - total) * 0.5).clamp(0., 50.));
        let area = row(ui, total);
        let width = (area.width() / columns as f32).min(174.);
        let live = process.filter(|p| !p.stopping);
        for (n, index) in visible.into_iter().enumerate() {
            let in_row = (count - n / columns * columns).min(columns);
            let x = area.center().x + ((n % columns) as f32 - in_row as f32 * 0.5) * width;
            let slot = rect(x, area.top() + (n / columns) as f32 * height, width, height);
            // 每条命令单独确定命中区与焦点，既不把数字输入转发给图标，也不抢相邻开关的点击。
            let rule = &self.rules[index];
            let key = if rule.id.is_empty() {
                &self.custom
            } else {
                &rule.key
            };
            if !ui.is_rect_visible(slot) && !self.drafts.contains_key(key) {
                continue;
            }
            let state = self.current(rule, process);
            let mut tip = format!("{} · {}\n{}", title(rule), status::description(state), key);
            if live.is_none() {
                let reason = if process.is_some() {
                    t("正在停服", "Stopping server")
                } else {
                    self.saved.failure().unwrap_or(t(
                        "上次存档值，开服后可修改",
                        "Last saved value. Start server to edit.",
                    ))
                };
                tip.push('\n');
                tip.push_str(reason);
            }
            let mut cell = widgets::pane(ui, slot, ("rule-cell", key));
            let value = controls::draw(
                &mut cell,
                slot,
                rule,
                key,
                state,
                live.is_some(),
                &tip,
                &mut self.drafts,
            );
            let (Some(value), Some(server)) = (value, live) else {
                continue;
            };
            // 同一点击只有这一个投递点；显示值继续由服务端确认，自定义规则仍按其原始语义处理。
            let result = catalog::command(&self.rules, version, index, &self.custom, Some(&value))
                .and_then(|command| server.rules.set(&server.tx, key, command));
            match result {
                Ok(()) => {
                    self.error.clear();
                    self.drafts.remove(key);
                }
                Err(error) => self.error = format!("{} · {error}", title(rule)),
            }
            ui.ctx().request_repaint();
        }
    }
}
