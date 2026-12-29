//! 仅展示已启用的模组与可审核的文本配置。运行侧来自项目现有的清单与平台摘要核验。
use super::*;
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;

const MODS: usize = 0;
const UNKNOWN: usize = 1;
const CLIENT: usize = 2;
const CONFIG: usize = 3;

#[derive(Clone)]
pub(super) struct Entry {
    pub relative: String,
    pub bytes: u64,
    pub sha1: String,
}

struct Row {
    entry: Entry,
    title: String,
    detail: String,
    category: usize,
    include: bool,
    // 偏好与源实例、版本和文件内容绑定，换包后重新审核，绝不按同名继承授权。
    key: String,
}

pub(super) struct Plan {
    pub item: Instance,
    pub root: PathBuf,
    rows: Vec<Row>,
    preferences: PathBuf,
    saved: BTreeMap<String, bool>,
}

/// 发布任务只带走选中的文件，但审核依据必须包含全部启用模组，包括未勾选和纯客户端项。
pub(super) struct Selection {
    pub entries: Vec<Entry>,
    mods: BTreeMap<String, String>,
}

impl Selection {
    pub(super) fn verify(&self, root: &Path, item: &Instance, job: &Job) -> Result<()> {
        // 与启动诊断共用受保护的目录枚举和摘要缓存。同名换包、增删和切换 .disabled 都会被识别。
        ensure!(
            item.loader.is_empty()
                || packs::managed::launch_inventory(root, item, job)? == self.mods,
            "启用的模组已变化，请重新审核后再创建服务端。"
        );
        Ok(())
    }
}

fn key(item: &Instance, entry: &Entry) -> String {
    let mut hash = sha2::Sha256::new();
    for field in [
        &item.uuid,
        &item.id,
        &item.version,
        &item.loader,
        &item.loader_version,
        &entry.relative,
        &entry.sha1,
    ] {
        hash.update(field.as_bytes());
        hash.update([0]);
    }
    hex::encode(hash.finalize())
}

// 配置只允许逐项选取。先按目录和文件名排除私人数据，再检测文本中的常见凭据字段。
fn private(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "token",
        "secret",
        "credential",
        "sessionid",
        "authkey",
        "api_key",
        "api-key",
        "apikey",
        "private key",
        "private_key",
        "webhook",
        "accesskey",
        "bearer ",
        "rcon.",
        "client_secret",
        "authorization",
        "cookie",
        "://",
        ":\\users\\",
        "/home/",
        "/users/",
        "密码",
        "密钥",
    ]
    .iter()
    .any(|needle| lower.contains(*needle))
}

fn configurations(item: &Instance, rows: &mut Vec<Row>, job: &Job) -> Result<()> {
    let game = item.game_dir();
    job.progress(t("筛选配置", "Reviewing configuration"), 0, 0);
    for name in ["config", "defaultconfigs"] {
        let dir = game::checked_path(&game, name, true)?;
        if !dir.try_exists()? {
            continue;
        }
        // 不跟随链接或重解析点，不进入隐藏目录和地图、账号等私人数据目录。
        let walk = walkdir::WalkDir::new(&dir)
            .follow_root_links(false)
            .max_depth(16)
            .into_iter()
            .filter_entry(|entry| {
                let Some(part) = entry.file_name().to_str() else {
                    return false;
                };
                let lower = part.to_ascii_lowercase();
                !part.starts_with('.')
                    && !private(part)
                    && ![
                        "client",
                        "account",
                        "profile",
                        "player",
                        "usercache",
                        "history",
                        "serverlist",
                        "waypoint",
                        "minimap",
                        "login",
                        "session",
                        "whitelist",
                        "blacklist",
                        "banned",
                        "eula",
                        "authlib",
                        "chatlog",
                        "options.",
                    ]
                    .iter()
                    .any(|word| lower.contains(*word))
                    && fs::symlink_metadata(entry.path()).is_ok_and(|m| io::regular(&m))
            });
        for entry in walk {
            job.check()?;
            let entry = entry?;
            let path = entry.path();
            if !entry.file_type().is_file() {
                continue;
            }
            let suffix = path
                .extension()
                .and_then(|v| v.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if !matches!(
                suffix.as_str(),
                "toml"
                    | "json"
                    | "json5"
                    | "jsonc"
                    | "cfg"
                    | "conf"
                    | "properties"
                    | "ini"
                    | "yml"
                    | "yaml"
            ) {
                continue;
            }
            let relative = path
                .strip_prefix(&game)?
                .to_str()
                .context("配置路径无法编码。")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            if !packs::safe_relative(&relative) || relative.contains(';') {
                continue;
            }
            // 限制单个文件的内存开销，二进制、过大和疑似含敏感内容的文件不进入预览。
            let file = packs::open_local(&game::checked_path(&game, &relative, false)?)?;
            if file.metadata()?.len() > io::MAX_CONFIG {
                continue;
            }
            let mut bytes = Vec::new();
            file.take(io::MAX_CONFIG + 1).read_to_end(&mut bytes)?;
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };
            if bytes.len() as u64 > io::MAX_CONFIG || text.contains('\0') || private(text) {
                continue;
            }
            let data = Entry {
                relative: relative.clone(),
                bytes: bytes.len() as u64,
                sha1: hex::encode(Sha1::digest(&bytes)),
            };
            rows.push(Row {
                key: key(item, &data),
                entry: data,
                title: relative,
                detail: String::new(),
                category: CONFIG,
                include: false,
            });
        }
    }
    Ok(())
}

pub(super) fn scan(root: PathBuf, item: Instance, job: &Job) -> Result<Plan> {
    let _guard = item.cover_guard()?;
    item.check_repair_target(&root)?;
    let mut rows = Vec::new();
    // 原版不加载 mods，避免把实例中残留的模组和配置带入原版服务端。
    if !item.loader.is_empty() && item.game_dir().try_exists()? {
        for m in packs::managed::rescan(&root, &item.target(), &[], false, job)? {
            if !m.enabled {
                continue;
            }
            let category = match m.environment {
                Environment::Client => CLIENT,
                Environment::Unknown => UNKNOWN,
                Environment::Server | Environment::Both => MODS,
            };
            let data = Entry {
                relative: format!("mods/{}", m.file),
                bytes: m.size,
                sha1: m.sha1,
            };
            rows.push(Row {
                key: key(&item, &data),
                entry: data,
                title: m.name,
                detail: format!("{}   {}", m.version, m.environment_source),
                category,
                include: category == MODS,
            });
        }
        configurations(&item, &mut rows, job)?;
    }
    // 本机偏好只存不可逆标识和布尔值，不写路径、配置内容或本地核心选择。
    let preferences = game::checked_path(&root, "server-creator.json", false)?;
    let saved: BTreeMap<String, bool> = if preferences.try_exists()? {
        serde_json::from_slice(&io::read_limited(&preferences, io::MAX_CONFIG)?)?
    } else {
        BTreeMap::new()
    };
    for row in &mut rows {
        if row.category != CLIENT
            && let Some(include) = saved.get(&row.key)
        {
            row.include = *include;
        }
    }
    rows.sort_by_cached_key(|row| (row.category, row.title.to_lowercase()));
    item.check_repair_target(&root)?;
    Ok(Plan {
        item,
        root,
        rows,
        preferences,
        saved,
    })
}

#[cfg(test)]
#[test]
fn server_regression_review_enabled_mods() -> Result<()> {
    // 用临时 Fabric 实例模拟只改后缀的启停，实例索引和版本始终不变。
    let temporary = tempfile::tempdir()?;
    let root = temporary.path();
    let folder = root.join("instances/demo");
    let mods = folder.join(".minecraft/mods");
    fs::create_dir_all(&mods)?;
    let item = library::stage_mmc(
        &folder,
        "demo",
        &library::component_index("1.20.1", "fabric", "0.15.11")?,
    )?;
    for (name, id) in [("base.jar", "base"), ("extra.jar.disabled", "extra")] {
        let mut archive = ZipWriter::new(File::create(mods.join(name))?);
        archive.start_file("fabric.mod.json", SimpleFileOptions::default())?;
        let manifest = serde_json::json!({"schemaVersion":1,"id":id,"version":"1","environment":"*"});
        serde_json::to_writer(&mut archive, &manifest)?;
        archive.finish()?;
    }
    let job = Job::new(&Context::default(), "审核模组");
    let plan = scan(root.to_owned(), item.clone(), &job)?;
    assert_eq!(plan.rows.len(), 1);
    // 已排除的原模组仍须保留偏好，新启用项则按自己的运行侧进入审核。
    let saved = serde_json::json!({(plan.rows[0].key.clone()): false});
    io::write_json(&plan.preferences, &saved)?;
    let enabled = mods.join("extra.jar");
    let disabled = mods.join("extra.jar.disabled");
    fs::rename(&disabled, &enabled)?;
    assert!(plan.selected().verify(root, &item, &job).is_err());
    let plan = plan.recheck(&job)?;
    let selection = plan.selected();
    selection.verify(root, &item, &job)?;
    assert_eq!(selection.entries.len(), 1);
    assert_eq!(selection.entries[0].relative, "mods/extra.jar");
    fs::rename(&enabled, &disabled)?;
    assert!(selection.verify(root, &item, &job).is_err());
    assert!(plan.recheck(&job)?.selected().entries.is_empty());
    Ok(())
}

/// 文件分类共用一条导航，选中项只移动下划线。空间充足时分层展示图标、类别和包含数量。
fn categories(ui: &Ui, area: Rect, group: &mut usize, totals: [usize; 4], counts: [usize; 4]) {
    let labels = [
        (
            "both-sides",
            t("服务端", "Server"),
            t("双端或服务端模组", "Server or both sides"),
        ),
        (
            "unknown-side",
            t("待核对", "Review"),
            t("运行侧未知", "Unknown environment"),
        ),
        (
            "screen",
            t("已排除", "Excluded"),
            t("纯客户端模组", "Client-only mods"),
        ),
        (
            "gear",
            t("配置", "Config"),
            t("配置文件", "Configuration files"),
        ),
    ];
    let count = totals.iter().filter(|&&n| n > 0).count().max(1);
    let span = (area.width() / count as f32).min(188.);
    let mut x = area.left();
    let mut next = *group;
    for (i, (key, title, tip)) in labels.into_iter().enumerate() {
        if totals[i] == 0 {
            continue;
        }
        // 客户端专用项目始终排除，数量只显示总数。其余组显示包含数和总数，不因搜索而变化。
        let number = if i == CLIENT {
            totals[i].to_string()
        } else {
            format!("{}/{}", counts[i], totals[i])
        };
        let slot = rect(x, area.top(), span, area.height());
        x += span;
        let r = hit(
            ui,
            slot,
            ("review-category", i),
            &format!("{tip}  ·  {number}"),
        );
        if r.clicked() {
            next = i;
        }
        let on = *group == i;
        r.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), on, title)
        });
        row_highlight(
            ui,
            r.id,
            slot.shrink(2.),
            r.hovered() || r.has_focus(),
            HOVER,
        );
        let color = if on {
            MINT
        } else if i == UNKNOWN {
            AMBER
        } else {
            MUTED
        };
        let tall = area.height() > 45.;
        let measure = |value: &str| {
            ui.painter()
                .layout_no_wrap(value.to_owned(), face(14., true), TEXT)
                .size()
                .x
        };
        // 英文标题与多位计数按实际字宽决定是否折叠，最窄仅保留图标和悬浮说明。
        let text = if tall { title } else { number.as_str() };
        let label_width = measure(text);
        let fits = label_width + 40. <= span;
        let cx = slot.center().x;
        let cy = slot.center().y - if tall { 10. } else { 1. };
        let icon_x = if fits {
            cx - (label_width + 7.) * 0.5
        } else {
            cx
        };
        glyph(ui, key, centered(pos2(icon_x, cy), 17.), color);
        if fits {
            line(
                ui,
                rect(icon_x + 15., cy - 11., label_width + 2., 22.),
                text,
                14.,
                on,
                if on { TEXT } else { MUTED },
                Align::Min,
            );
        }
        if tall {
            line(
                ui,
                slot.with_min_y(cy + 9.).with_max_y(slot.bottom() - 4.),
                &number,
                13.,
                false,
                color,
                Align::Center,
            );
        }
        if on {
            let marker = rect(slot.left() + 7., slot.bottom() - 3., span - 14., 3.);
            liquid::selection(ui, ui.id().with("file-group"), marker, MINT);
        }
    }
    // 每帧只给一处下划线提供动画目标，切换后再清空旧组的搜索词。
    *group = next;
}

/// 一行只有一个命中区域和一个键盘焦点，避免复选框与文件名分别响应同一次点击。
fn file_row(ui: &Ui, area: Rect, row: &mut Row) -> bool {
    let editable = row.category != CLIENT;
    let bytes = size(row.entry.bytes);
    // 配置标题本身就是相对路径，悬浮时不重复同一行。
    let tip = if row.title == row.entry.relative {
        format!("{}  ·  {bytes}", row.title)
    } else {
        format!(
            "{}\n{}  ·  {bytes}\n{}",
            row.title, row.entry.relative, row.detail
        )
    };
    let response = if editable {
        hit(ui, area, ("review", &row.key), tip.trim())
    } else {
        ui.interact(area, ui.id().with(("excluded", &row.key)), Sense::hover())
            .on_hover_text(tip.trim())
    };
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::Checkbox,
            editable && ui.is_enabled(),
            row.include,
            &row.title,
        )
    });
    let changed = editable && response.clicked();
    if changed {
        row.include = !row.include;
    }
    row_highlight(
        ui,
        response.id,
        area,
        response.hovered() || response.has_focus(),
        HOVER,
    );
    let mark = centered(area.left_center() + vec2(17., 0.), 17.);
    if !editable {
        glyph(ui, "mod-lock", mark, MUTED);
    } else if row.include {
        ui.painter().rect_filled(mark, CornerRadius::same(5), MINT);
        glyph(ui, "check", mark.shrink(1.), BG);
    } else {
        ui.painter().rect_stroke(
            mark,
            CornerRadius::same(5),
            Stroke::new(1.3_f32, OUTLINE),
            StrokeKind::Inside,
        );
    }
    // 大小列固定在滚动条左边，窄窗优先保留文件名首尾和版本。次行只显示有意义的元数据。
    let text = area
        .with_min_x(area.left() + 35.)
        .with_max_x(area.right() - 91.);
    let detail = area.height() >= 46. && !row.detail.trim().is_empty();
    let title = if detail {
        text.with_max_y(area.center().y + 2.)
    } else {
        text
    };
    middle_line(
        ui,
        title,
        &row.title,
        14.,
        false,
        if editable { TEXT } else { MUTED },
    );
    if detail {
        middle_line(
            ui,
            text.with_min_y(area.center().y - 2.),
            row.detail.trim(),
            12.,
            false,
            MUTED,
        );
    }
    line(
        ui,
        area.with_min_x(text.right() + 6.)
            .with_max_x(area.right() - 6.),
        &bytes,
        13.,
        false,
        MUTED,
        Align::Max,
    );
    changed
}

impl Plan {
    pub(super) fn initial_group(&self) -> usize {
        if self.rows.iter().any(|r| r.category == UNKNOWN) {
            UNKNOWN
        } else {
            self.rows.first().map_or(MODS, |r| r.category)
        }
    }

    fn mods(&self) -> BTreeMap<String, String> {
        // 审核行以游戏目录为基准，诊断清单只使用 mods 下的文件名，不把配置文件计入比较。
        self.rows
            .iter()
            .filter_map(|row| {
                let name = row.entry.relative.strip_prefix("mods/")?;
                Some((name.to_owned(), row.entry.sha1.clone()))
            })
            .collect()
    }

    pub(super) fn recheck(self, job: &Job) -> Result<Self> {
        // 返回页面时只复核原实例。集合未变就沿用原清单，变化后按内容键恢复仍有效的偏好。
        if packs::managed::launch_inventory(&self.root, &self.item, job)? == self.mods() {
            return Ok(self);
        }
        scan(self.root, self.item, job)
    }

    pub(super) fn selected(&self) -> Selection {
        Selection {
            entries: self
                .rows
                .iter()
                .filter(|row| row.include && row.category != CLIENT)
                .map(|row| row.entry.clone())
                .collect(),
            mods: self.mods(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// 统计实际随服复制的文件；客户端专用模组始终排除，过滤关键词不影响合计。
    pub(super) fn summary(&self) -> (usize, u64) {
        self.rows
            .iter()
            .filter(|row| row.category != CLIENT && row.include)
            .fold((0usize, 0u64), |(count, bytes), row| {
                (count + 1, bytes.saturating_add(row.entry.bytes))
            })
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        group: &mut usize,
        filter: &mut String,
    ) -> Result<()> {
        let area = ui.available_rect_before_wrap();
        let mut totals = [0usize; 4];
        let mut counts = [0usize; 4];
        for row in &self.rows {
            totals[row.category] += 1;
            counts[row.category] += usize::from(row.include);
        }
        // 极矮窗口将类别和搜索放在同一条工具栏，保留至少一行完整的审核内容。
        let compact = area.height() < 155.;
        let groups = totals.iter().filter(|&&n| n > 0).count();
        let tabs_width = if compact {
            (area.width() - 205.).min(groups as f32 * 114.)
        } else {
            area.width()
        };
        let tabs_height = if area.height() >= 190. { 56. } else { 34. };
        let tabs = rect(area.left(), area.top(), tabs_width, tabs_height);
        let previous = *group;
        categories(ui, tabs, group, totals, counts);
        if previous != *group {
            filter.clear();
            ui.ctx().request_repaint();
        }
        let tools = if compact {
            rect(
                tabs.right() + 6.,
                area.top(),
                area.right() - tabs.right() - 6.,
                34.,
            )
        } else {
            rect(area.left(), tabs.bottom() + 6., area.width(), 34.)
        };
        let can_bulk = matches!(*group, MODS | UNKNOWN);
        // 搜索框左侧始终为整组选取保留相同宽度，键入首字时不会跳动或把点击移到其它控件。
        let search_box = if can_bulk {
            tools.with_min_x(tools.left() + 36.)
        } else {
            tools
        };
        let placeholder = if search_box.width() < 242. {
            t("筛选文件", "Filter files")
        } else {
            t("筛选名称或路径", "Filter by name or path")
        };
        let input = search(ui, search_box, "creator-filter", filter, placeholder);
        let mut changed = false;
        if can_bulk {
            // 有筛选时只允许逐行修改，不得对被隐藏的文件批量授权。
            let check = centered(tools.left_center() + vec2(17., 0.), 30.);
            let mut slot = widgets::pane(ui, check, "bulk-select");
            let enabled = filter.is_empty();
            if !enabled {
                slot.disable();
            }
            let mut all = counts[*group] == totals[*group];
            let partial = counts[*group] > 0 && !all;
            let toggle = slot
                .place(
                    check,
                    crate::design::check_state(&mut all, (), partial),
                )
                .on_hover_text(t("选择或取消本组全部模组", "Toggle all mods in this group"))
                .on_disabled_hover_text(t(
                    "清空筛选后可整组选取",
                    "Clear the filter to toggle the group",
                ));
            if toggle.changed() && enabled {
                for row in self.rows.iter_mut().filter(|row| row.category == *group) {
                    row.include = all;
                }
                changed = true;
            }
        }

        // 只有需要人工核验的组展示提示，客户端专用项使用锁图标，不提供可误触的复选框。
        let mut top = tools.bottom() + 5.;
        let warning = match *group {
            UNKNOWN => Some(t(
                "运行侧未知，仅选服务端需要的模组",
                "Unknown side. Include only required mods.",
            )),
            CONFIG => Some(t(
                "逐项核对，避免带入私人信息",
                "Review each file for private information.",
            )),
            CLIENT => Some(t("纯客户端模组已排除", "Client-only mods are excluded.")),
            _ => None,
        };
        if let Some(note) = warning {
            let notice = rect(area.left(), top, area.width(), 22.);
            let (key, color) = if *group == CLIENT {
                ("mod-lock", MUTED)
            } else {
                ("notice", AMBER)
            };
            glyph(
                ui,
                key,
                centered(notice.left_center() + vec2(17., 0.), 15.),
                color,
            );
            line(
                ui,
                notice.with_min_x(notice.left() + 34.),
                note,
                13.,
                false,
                color,
                Align::Min,
            );
            ui.interact(notice, ui.id().with("creator-warning"), Sense::hover())
                .on_hover_text(note);
            top += 24.;
        }
        let list = area.with_min_y(top);
        let query = filter.trim().to_lowercase();
        let mut visible: Vec<_> = self
            .rows
            .iter_mut()
            .filter(|row| {
                row.category == *group
                    && (query.is_empty()
                        || row.title.to_lowercase().contains(&query)
                        || row.entry.relative.to_lowercase().contains(&query))
            })
            .collect();
        if visible.is_empty() {
            line(
                ui,
                list,
                t("没有匹配的文件", "No matching files"),
                14.,
                false,
                MUTED,
                Align::Center,
            );
        } else {
            // 固定行高并按可见范围构造控件，大型整合包滚动时仅排版屏幕内的条目。
            let mut body = widgets::pane(ui, list, "review-list");
            body.spacing_mut().item_spacing.y = 2.;
            let height = if list.height() < 135. {
                32.
            } else if *group == CONFIG {
                38.
            } else {
                48.
            };
            let mut scroll = ScrollArea::vertical()
                .id_salt(("creator-files", *group, &self.item.uuid))
                .min_scrolled_height(0.)
                .auto_shrink([false, false]);
            if input.changed() || previous != *group {
                scroll = scroll.vertical_scroll_offset(0.);
            }
            scroll.show_rows(&mut body, height, visible.len(), |ui, range| {
                for index in range {
                    let row = &mut visible[index];
                    let area = widgets::slot(ui, height);
                    changed |= file_row(ui, area, row);
                }
            });
        }
        if changed {
            // 分组计数和全选状态在文件行之前绘制，下一帧同步更新到最新选择。
            ui.ctx().request_repaint();
            // 整组操作也只原子写入一次，恢复默认值时不保留冗余条目。
            let mut saved = self.saved.clone();
            for row in &self.rows {
                if row.include == (row.category == MODS) {
                    saved.remove(&row.key);
                } else {
                    saved.insert(row.key.clone(), row.include);
                }
            }
            let bytes = serde_json::to_vec(&saved)?;
            ensure!(bytes.len() as u64 <= io::MAX_CONFIG, "服务端选择记录过大。");
            io::write_atomic(&self.preferences, &bytes).context("无法保存服务端文件选择。")?;
            self.saved = saved;
        }
        Ok(())
    }
}
