//! 搜索只筛选本次只读索引。滚动列表只排版可见行，改关键词不重新解压地图。
use super::*;

/// 常用原版物资可以直接输入中文；其他注册名（包括模组）原文展示，不按后缀杜撰译名。
fn chinese(id: &str) -> Option<&'static str> {
    Some(match id.strip_prefix("minecraft:")? {
        "diamond" => "钻石",
        "diamond_block" => "钻石块",
        "diamond_pickaxe" => "钻石镐",
        "diamond_sword" => "钻石剑",
        "emerald" => "绿宝石",
        "iron_ingot" => "铁锭",
        "iron_block" => "铁块",
        "raw_iron" => "粗铁",
        "gold_ingot" => "金锭",
        "gold_block" => "金块",
        "golden_apple" => "金苹果",
        "copper_ingot" => "铜锭",
        "coal" => "煤炭",
        "lapis_lazuli" => "青金石",
        "redstone" => "红石粉",
        "redstone_block" => "红石块",
        "quartz" => "下界石英",
        "netherite_ingot" => "下界合金锭",
        "ancient_debris" => "远古残骸",
        "ender_pearl" => "末影珍珠",
        "ender_eye" => "末影之眼",
        "elytra" => "鞘翅",
        "firework_rocket" => "烟花火箭",
        "totem_of_undying" => "不死图腾",
        "shulker_box" => "潜影盒",
        "enchanted_book" => "附魔书",
        "book" => "书",
        "paper" => "纸",
        "gunpowder" => "火药",
        "bone" => "骨头",
        "string" => "线",
        "wheat" => "小麦",
        "bread" => "面包",
        "torch" => "火把",
        "stone" => "石头",
        "cobblestone" => "圆石",
        "dirt" => "泥土",
        "sand" => "沙子",
        "glass" => "玻璃",
        "obsidian" => "黑曜石",
        "oak_log" => "橡木原木",
        "oak_planks" => "橡木木板",
        "chest" => "箱子",
        "barrel" => "木桶",
        _ => return None,
    })
}

#[derive(Default)]
pub(in crate::settings::saves::worlds::map) struct Warehouse {
    task: Option<Task<Index>>,
    index: Option<Index>,
    query: String,
    filtered: Vec<usize>,
    error: Option<String>,
}

impl Warehouse {
    pub(in crate::settings::saves::worlds::map) fn open(
        &mut self,
        ctx: &Context,
        world: &WorldRef,
        dimension: Dimension,
        center: [f64; 2],
    ) {
        if self.index.is_some() || self.task.is_some() {
            return;
        }
        self.error = None;
        let source = world.clone();
        self.task = Some(Task::start(
            ctx,
            caption("扫描箱子和木桶", "Scanning chests and barrels"),
            move |job| scan(&source, dimension, center, job),
        ));
    }

    pub(in crate::settings::saves::worlds::map) fn cancel(&mut self) {
        // 直接丢弃该轮接收端；新开的索引不会收到旧查询迟到的结果。
        self.task = None;
    }

    fn filter(&mut self) {
        self.filtered.clear();
        let Some(index) = &self.index else { return };
        let query = self.query.trim().to_ascii_lowercase().replace(' ', "_");
        for (number, entry) in index.rows.iter().enumerate() {
            if query.is_empty()
                || entry.id.contains(&query)
                || chinese(&entry.id).is_some_and(|name| name.contains(&query))
            {
                self.filtered.push(number);
            }
        }
    }

    pub(in crate::settings::saves::worlds::map) fn show(
        &mut self,
        ui: &mut Ui,
        world: &WorldRef,
        dimension: Dimension,
        center: [f64; 2],
        focused: Option<Position>,
    ) -> Option<Position> {
        let mut reset = false;
        if let Some(answer) = Task::take(&mut self.task) {
            match answer {
                Ok(index) => {
                    self.index = Some(index);
                    reset = true;
                }
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        let header = widgets::slot(ui, 32.);
        let field = header.with_max_x(header.right() - 36.);
        let hint = caption("物品名或 ID", "Item name or ID");
        if search(ui, field, "container-item", &mut self.query, hint).changed() {
            self.query.truncate(self.query.floor_char_boundary(128));
            reset = true;
        }
        if reset {
            self.filter();
        }
        let button = centered(header.right_center() - vec2(15., 0.), 30.);
        if let Some(task) = &self.task {
            let progress = task.job.snapshot();
            if widgets::tool(
                ui,
                button,
                "stop",
                caption("取消扫描", "Cancel scan"),
                Tone::Tab,
                true,
            ) {
                self.cancel();
                return None;
            }
            let area = ui.available_rect_before_wrap();
            let span = (area.width() - 20.).clamp(1., 190.);
            let track = Rect::from_center_size(area.center() + vec2(0., 9.), vec2(span, 4.));
            let ratio = (progress.total > 0).then(|| progress.done as f32 / progress.total as f32);
            let text = if progress.total > 0 {
                format!("{}   {}/{}", progress.phase, progress.done, progress.total)
            } else {
                progress.phase
            };
            line(
                ui,
                area.translate(vec2(0., -9.)),
                &text,
                13.,
                false,
                MUTED,
                Align::Center,
            );
            widgets::progress(ui, "scan-containers", track, ratio);
            return None;
        }
        if widgets::tool(
            ui,
            button,
            "refresh",
            caption("重新扫描三个维度", "Rescan all dimensions"),
            Tone::Tab,
            true,
        ) {
            self.index = None;
            self.filtered.clear();
            self.open(ui.ctx(), world, dimension, center);
            return None;
        }
        let Some(index) = &self.index else {
            let area = ui.available_rect_before_wrap();
            let (text, color) = if let Some(error) = &self.error {
                ui.interact(area, ui.id().with("warehouse-error"), Sense::hover())
                    .on_hover_text(error);
                (
                    caption(
                        "扫描失败，请确认世界未被占用",
                        "Scan failed. Check the world lock.",
                    ),
                    ERROR,
                )
            } else {
                (caption("扫描已取消", "Scan canceled"), MUTED)
            };
            line(ui, area, text, 13., false, color, Align::Center);
            return None;
        };
        // 预算不足、文件损坏与确实无匹配分开呈现。详情明确说明未展开战利品或嵌套容器。
        let bar = widgets::slot(ui, 22.);
        let partial = index.limited || index.skipped > 0;
        let mut detail = format!(
            "{}  ·  {} {}",
            self.filtered.len(),
            index.chunks,
            caption("区块", "chunks")
        );
        if partial {
            detail.push_str(caption("  ·  部分结果", "  ·  Partial"));
        }
        line(
            ui,
            bar,
            &detail,
            12.,
            false,
            if partial { AMBER } else { MUTED },
            Align::Min,
        );
        let mut tip = format!(
            "{}: {}",
            caption("跳过的异常记录", "Skipped invalid records"),
            index.skipped
        );
        if index.limited {
            tip.push_str(caption("\n已达扫描上限。", "\nScan limit reached."));
        }
        tip.push_str(caption(
            "\n仅统计已保存的箱子、陷阱箱和木桶，不展开内层容器。? 表示数量不可确认。",
            "\nSaved chests, trapped chests and barrels only. Nested inventories excluded. ? = unknown count.",
        ));
        ui.interact(bar, ui.id().with("warehouse-details"), Sense::hover())
            .on_hover_text(tip);
        if self.filtered.is_empty() {
            line(
                ui,
                ui.available_rect_before_wrap(),
                caption("未找到物品", "No items found"),
                13.,
                false,
                MUTED,
                Align::Center,
            );
            return None;
        }
        let mut list = ScrollArea::vertical()
            .id_salt("warehouse-results")
            .auto_shrink([false, false])
            .min_scrolled_height(1.);
        if reset {
            list = list.vertical_scroll_offset(0.);
        }
        let mut locate = None;
        list.show_rows(ui, 49., self.filtered.len(), |ui, range| {
            for number in range {
                let entry = &index.rows[self.filtered[number]];
                let row = widgets::slot(ui, 49.);
                let point = entry.position;
                let coords = point.coordinates();
                let count = entry.quantity.display();
                let tip = format!(
                    "{}   × {count}\n{} · {}\n{coords}",
                    entry.id,
                    point.dimension.title(),
                    entry.container.title()
                );
                let response = hit(ui, row, (point, &entry.id), &tip);
                let active = focused == Some(point);
                row_highlight(
                    ui,
                    response.id,
                    row,
                    active || response.hovered(),
                    if active {
                        crate::design::SELECTED
                    } else {
                        HOVER
                    },
                );
                glyph(
                    ui,
                    point.dimension.icon(),
                    centered(row.left_center() + vec2(13., 0.), 19.),
                    MINT,
                );
                let text = row
                    .with_min_x(row.left() + 29.)
                    .with_max_x(row.right() - 4.);
                let title = text.with_max_y(row.top() + 25.);
                let width = (count.len() as f32 * 8. + 24.).min(text.width() * 0.55);
                let id = entry.id.as_str();
                let name = if crate::locale::english() {
                    id.strip_prefix("minecraft:").unwrap_or(id)
                } else {
                    chinese(id).unwrap_or(id)
                };
                line(
                    ui,
                    title.with_max_x(title.right() - width),
                    name,
                    14.,
                    true,
                    TEXT,
                    Align::Min,
                );
                line(
                    ui,
                    title.with_min_x(title.right() - width),
                    &format!("× {count}"),
                    13.,
                    true,
                    MINT,
                    Align::Max,
                );
                line(
                    ui,
                    text.with_min_y(title.bottom()),
                    &coords,
                    12.,
                    false,
                    MUTED,
                    Align::Min,
                );
                if response.clicked() {
                    locate = Some(point);
                }
            }
        });
        locate
    }
}
