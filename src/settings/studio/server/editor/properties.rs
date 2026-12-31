//! 配置表只描述可以选择的值，不向缺失字段注入服务端默认值。
use super::*;
use properties_text::{Entry, replace, scan};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Properties {
    entries: BTreeMap<String, Entry>,
    drafts: BTreeMap<String, String>,
    search: String,
    group: usize,
}

#[derive(Clone, Copy)]
enum Input {
    Text,
    Switch,
    Range(i64, i64),
    Select(&'static [(&'static str, &'static str)]),
}
use Input::{Range, Select, Switch, Text};

/// 开关和选项有明确的操作结果。输入框则保留本帧响应，等后面的控件处理完焦点再决定。
enum Change {
    Set(String),
    OnBlur { input: Response, valid: bool },
}

const MODE: Input = Select(&[
    ("survival", "生存"),
    ("creative", "创造"),
    ("adventure", "冒险"),
    ("spectator", "旁观"),
]);
const DIFFICULTY: Input = Select(&[
    ("peaceful", "和平"),
    ("easy", "简单"),
    ("normal", "普通"),
    ("hard", "困难"),
]);
const PORT: Input = Range(1, 65535);
const NATURAL: Input = Range(0, i32::MAX as i64);

/// 分类决定上方入口，分区决定同一底面上并排的设置。字段只在一处登记，搜索也复用这份顺序。
type Setting<'a> = (&'a str, &'a str, Input);

struct Section {
    tab: usize,
    icon: &'static str,
    title: (&'static str, &'static str),
    fields: &'static [Setting<'static>],
}

const SECTIONS: &[Section] = &[
    Section {
        tab: 0,
        icon: "book",
        title: ("服务器描述", "Server description"),
        fields: &[("motd", "服务器描述", Text)],
    },
    Section {
        tab: 0,
        icon: "lan-broadcast",
        title: ("连接与状态", "Connections"),
        fields: &[
            ("server-port", "服务端口", PORT),
            ("max-players", "玩家上限", Range(1, i32::MAX as i64)),
            ("enable-status", "响应状态查询", Switch),
            ("hide-online-players", "隐藏在线玩家", Switch),
        ],
    },
    Section {
        tab: 0,
        icon: "fox",
        title: ("玩家权限", "Player access"),
        fields: &[
            ("online-mode", "在线身份验证", Switch),
            ("enforce-secure-profile", "要求安全档案", Switch),
            ("white-list", "启用白名单", Switch),
            ("enforce-whitelist", "强制执行白名单", Switch),
            ("op-permission-level", "默认管理员等级", Range(1, 4)),
        ],
    },
    Section {
        tab: 0,
        icon: "clock",
        title: ("空闲管理", "Idle timers"),
        fields: &[
            ("player-idle-timeout", "空闲超时（分钟）", NATURAL),
            (
                "pause-when-empty-seconds",
                "空服暂停（秒）",
                Range(-1, i32::MAX as i64),
            ),
        ],
    },
    Section {
        tab: 1,
        icon: "world",
        title: ("世界生成", "Generation"),
        fields: &[
            ("level-name", "世界目录名", Text),
            ("level-seed", "世界种子", Text),
            ("level-type", "世界类型", Text),
            ("generate-structures", "生成结构", Switch),
            ("spawn-protection", "出生点保护半径", NATURAL),
            ("max-world-size", "世界最大半径", Range(1, 29999984)),
        ],
    },
    Section {
        tab: 1,
        icon: "shield",
        title: ("游戏玩法", "Gameplay"),
        fields: &[
            ("gamemode", "游戏模式", MODE),
            ("difficulty", "难度", DIFFICULTY),
            ("force-gamemode", "强制游戏模式", Switch),
            ("hardcore", "极限模式", Switch),
            // 转为游戏规则前，这三项由服务端写入配置，沿用现有的重启生效流程。
            ("pvp", "玩家互相伤害", Switch),
            ("spawn-monsters", "生成怪物", Switch),
            ("enable-command-block", "启用命令方块", Switch),
            ("allow-flight", "允许飞行", Switch),
            ("function-permission-level", "函数权限等级", Range(1, 4)),
        ],
    },
    Section {
        tab: 1,
        icon: "camera",
        title: ("区块与实体", "Simulation"),
        fields: &[
            ("view-distance", "视距（区块）", Range(2, 32)),
            ("simulation-distance", "模拟距离（区块）", Range(3, 32)),
            (
                "entity-broadcast-range-percentage",
                "实体广播范围（%）",
                Range(10, 1000),
            ),
        ],
    },
    Section {
        tab: 2,
        icon: "lan-broadcast",
        title: ("网络传输", "Networking"),
        fields: &[
            ("server-ip", "绑定地址", Text),
            ("rate-limit", "数据包速率限制", NATURAL),
            (
                "network-compression-threshold",
                "压缩阈值（字节）",
                Range(-1, i32::MAX as i64),
            ),
            ("max-tick-time", "单刻超时（毫秒）", Range(-1, i64::MAX)),
            ("prevent-proxy-connections", "限制代理连接", Switch),
            ("use-native-transport", "原生网络传输", Switch),
        ],
    },
    Section {
        tab: 2,
        icon: "release",
        title: ("区块存储", "Chunk storage"),
        fields: &[
            (
                "region-file-compression",
                "区域压缩",
                Select(&[("deflate", "Deflate"), ("lz4", "LZ4"), ("none", "不压缩")]),
            ),
            ("sync-chunk-writes", "同步写入区块", Switch),
        ],
    },
    Section {
        tab: 2,
        icon: "terminal",
        title: ("远程管理", "Remote access"),
        fields: &[
            ("enable-query", "启用 Query", Switch),
            ("query.port", "Query 端口", PORT),
            ("enable-rcon", "启用 RCON", Switch),
            ("rcon.port", "RCON 端口", PORT),
            ("rcon.password", "RCON 密码", Text),
            ("enable-jmx-monitoring", "JMX 监控", Switch),
            ("broadcast-console-to-ops", "向管理员广播控制台", Switch),
            ("broadcast-rcon-to-ops", "向管理员广播 RCON", Switch),
        ],
    },
    Section {
        tab: 2,
        icon: "chest",
        title: ("资源包", "Resource pack"),
        fields: &[
            ("resource-pack", "资源包地址", Text),
            ("resource-pack-sha1", "资源包 SHA-1", Text),
            ("resource-pack-id", "资源包 UUID", Text),
            ("require-resource-pack", "强制使用资源包", Switch),
        ],
    },
    Section {
        tab: 3,
        icon: "mods",
        title: ("扩展属性", "Extensions"),
        fields: &[],
    },
];

fn validate(key: &str, kind: Input, value: &str) -> Result<()> {
    if let Range(low, high) = kind {
        ensure!(
            value
                .parse::<i64>()
                .is_ok_and(|n| (low..=high).contains(&n)),
            "请输入 {low} 至 {high} 的整数。"
        );
    }
    // 改变世界目录不得引入盘符、路径分隔符、设备名或父目录引用。
    match key {
        "level-name" => ensure!(
            packs::safe_relative(value) && !value.contains(['/', '\\']),
            "请使用单个有效的世界目录名。"
        ),
        "resource-pack" if !value.is_empty() => {
            let url = url::Url::parse(value).context("资源包地址无效。")?;
            ensure!(
                matches!(url.scheme(), "http" | "https") && url.has_host(),
                "资源包需要 HTTP 或 HTTPS 地址。"
            );
        }
        "resource-pack-sha1" if !value.is_empty() => ensure!(
            value.len() == 40 && value.bytes().all(|c| c.is_ascii_hexdigit()),
            "SHA-1 需要 40 位十六进制字符。"
        ),
        "resource-pack-id" if !value.is_empty() => {
            uuid::Uuid::parse_str(value).context("资源包 UUID 无效。")?;
        }
        "server-ip" if !value.is_empty() => ensure!(
            value.parse::<std::net::IpAddr>().is_ok() || url::Host::parse(value).is_ok(),
            "请输入有效的绑定地址。"
        ),
        "level-type" => ensure!(
            !value.is_empty() && !value.contains(char::is_whitespace),
            "世界类型不能为空或包含空白。"
        ),
        "generator-settings" => ensure!(
            serde_json::from_str::<serde_json::Value>(value).is_ok_and(|v| v.is_object()),
            "生成器设置需要 JSON 对象。"
        ),
        _ => {}
    }
    Ok(())
}

impl FileModel for Properties {
    fn has_draft(&self) -> bool {
        // 绘制输入框时也会填充 drafts，必须与原值逐项比较，不能把只浏览过的页面判为已修改。
        self.drafts.iter().any(|(key, draft)| {
            draft != self.entries.get(key).map_or("", |entry| entry.value.as_str())
        })
    }
}

#[cfg(test)]
#[test]
fn server_regression_properties_after_exit() -> Result<()> {
    // 同一份属性文件分别由干净页面和带草稿的页面打开，两者都不观察中间的运行状态。
    let root = tempfile::tempdir()?;
    let other = tempfile::tempdir()?;
    let path = root.path().join("server.properties");
    fs::write(&path, "motd=before")?;
    let open = || -> Result<Page<Properties>> {
        let snapshot = storage::Snapshot::open(root.path(), "server.properties")?;
        let model = Properties::parse(snapshot.source())?;
        Ok(Page {
            document: Some((snapshot, model)),
            ..Page::default()
        })
    };
    let mut clean = open()?;
    let mut dirty = open()?;
    let (_, model) = dirty.document.as_mut().expect("应已打开属性页");
    model.drafts.insert("motd".to_owned(), "draft".to_owned());
    let neighbor = storage::Snapshot::open(other.path(), "server.properties")?;
    let roster = storage::Snapshot::open(root.path(), "whitelist.json")?;

    // 模拟另一入口的进程自行落盘后退出。退出通知必须按物理目录生效，不影响其他目录或名单。
    fs::write(&path, "motd=after")?;
    invalidate_properties(identify_directory(&root.path().join("."))?.1);
    assert!(!neighbor.stale() && !roster.stale());
    assert!(!clean.reconcile(false, &[]));
    assert!(clean.document.is_none());
    assert_eq!(open()?.document.unwrap().0.source(), "motd=after");

    // 冲突页保留草稿和原始正文，拒绝覆盖服务器新值；只有显式重读才放弃输入。
    assert!(dirty.reconcile(false, &[]));
    let (snapshot, model) = dirty.document.as_mut().expect("应保留有草稿的快照");
    assert_eq!(model.drafts["motd"], "draft");
    assert_eq!(snapshot.source(), "motd=before");
    assert!(snapshot.commit("motd=draft".to_owned()).is_err());
    assert_eq!(fs::read_to_string(&path)?, "motd=after");
    assert!(!dirty.reconcile(true, &[]));
    assert!(dirty.document.is_none());
    Ok(())
}

impl Properties {
    pub(super) fn parse(source: &str) -> Result<Self> {
        Ok(Self {
            entries: scan(source)?,
            ..Self::default()
        })
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        mut bar: Rect,
        file: &mut storage::Snapshot,
        version: Option<GameVersion>,
    ) -> Result<()> {
        // 保留当前帧的类别与筛选结果，确保点击类别或搜索框时原字段仍能完成失焦提交。
        let group = self.group;
        let filter = self.search.trim().to_lowercase();
        // 左侧四个分类与右侧搜索保持同一基线。分类随可用宽度依次收起文字，图标始终可点。
        let search_width = (bar.width() * 0.4)
            .clamp(132., 340.)
            .min(bar.width() - 146.);
        let search_box = take_right(&mut bar, search_width);
        if search(
            ui,
            search_box,
            "property-search",
            &mut self.search,
            if search_width < 202. {
                t("搜索", "Search")
            } else {
                t("搜索属性或键名", "Find property or key")
            },
        )
        .on_hover_text(t("搜索全部属性和键名", "Search all properties and keys"))
        .changed()
        {
            ui.ctx().request_repaint();
        }
        if filter.is_empty() {
            let groups = [
                ("settings", t("常规", "General")),
                ("globe", t("世界", "World")),
                ("gear", t("高级", "Advanced")),
                ("more", t("其他", "Other")),
            ];
            let full = groups
                .iter()
                .map(|(_, name)| widgets::choice_size(ui, name, false).0 + 20.)
                .sum::<f32>();
            let icons = bar.width() < full;
            let mut x = bar.left();
            for (index, (symbol, name)) in groups.into_iter().enumerate() {
                let width = if icons {
                    (bar.width() / 4.).min(54.)
                } else {
                    widgets::choice_size(ui, name, false).0 + 20.
                };
                let cell = rect(x, bar.top(), width - 2., bar.height());
                let tone = if group == index {
                    Tone::Active
                } else {
                    Tone::Tab
                };
                if btn(
                    ui,
                    cell,
                    symbol,
                    if icons { "" } else { name },
                    if icons { name } else { "" },
                    tone,
                )
                .clicked()
                {
                    self.group = index;
                    ui.ctx().request_repaint();
                }
                x += width;
            }
        }
        // 搜索保留分区的相邻关系，清空后回到原分类。无匹配的分区不占标题和留白。
        let mut found = 0;
        let mut changes = Vec::new();
        for section in SECTIONS {
            if filter.is_empty() && group != section.tab {
                continue;
            }
            let mut fields: Vec<Setting<'_>> = section.fields.to_vec();
            if section.tab == 3 {
                // 未收录的属性只从当前文件取，不补默认值。只有明确的布尔字面量才使用开关。
                for (key, item) in &self.entries {
                    if key.is_empty()
                        || SECTIONS.iter().any(|s| s.fields.iter().any(|f| f.0 == key))
                    {
                        continue;
                    }
                    let kind = if item.value.parse::<bool>().is_ok() {
                        Switch
                    } else {
                        Text
                    };
                    fields.push((key, key, kind));
                }
            }
            fields.retain(|&(key, title, _)| {
                // 仅在实际文件已有对应属性时展示，避免为新版核心添加失效键。
                if matches!(key, "pvp" | "spawn-monsters" | "enable-command-block")
                    && (version.is_some_and(|v| v >= GameVersion(1, 21, 9))
                        || !self.entries.contains_key(key))
                {
                    return false;
                }
                filter.is_empty()
                    || key.to_lowercase().contains(&filter)
                    || title.to_lowercase().contains(&filter)
                    || (english() && readable(key).to_lowercase().contains(&filter))
            });
            if fields.is_empty() {
                continue;
            }
            found += fields.len();
            // 所有输入保留到本页绘制结束再判断焦点。这里只收集响应和属性名，不改文件。
            draw_section(
                ui,
                section,
                &fields,
                &self.entries,
                &mut self.drafts,
                &mut changes,
            );
        }
        // 搜索涵盖四类及模组扩展属性，用匹配数量替代会误导用户的分类选中状态。
        if !filter.is_empty() {
            let total = format!("{}  ·  {}", t("全部属性", "All properties"), found);
            line(
                ui,
                bar.shrink2(vec2(5., 0.)),
                &total,
                14.,
                true,
                MINT,
                Align::Min,
            );
        }
        if found == 0 {
            let area = row(ui, 62.);
            line(
                ui,
                area,
                t("没有匹配的属性", "No matching properties"),
                14.,
                false,
                MUTED,
                Align::Center,
            );
        }
        // 后画的输入框可能在按下时才取得焦点。整页画完再读 lost_focus，
        // 这样从上往下和从下往上切换都能捕获原输入框的失焦。
        for (key, change) in changes {
            let value = match change {
                Change::Set(value) => value,
                Change::OnBlur { input, valid } => {
                    if !input.lost_focus() {
                        continue;
                    }
                    // Esc 连未通过校验的输入也可以撤回。普通失焦则保留错误和草稿供修正。
                    if ui.input(|i| i.key_pressed(Key::Escape)) {
                        self.drafts.remove(&key);
                        ui.ctx().request_repaint();
                        continue;
                    }
                    if !valid {
                        continue;
                    }
                    self.drafts[&key].clone()
                }
            };
            if self
                .entries
                .get(&key)
                .is_some_and(|entry| entry.value == value)
            {
                continue;
            }
            // 同一帧可能既有输入失焦，也有开关点击。每次只替换一个键，并从上一笔成功的源文重新定位。
            let candidate = replace(file.source(), &key, self.entries.get(&key), &value);
            let parsed = scan(&candidate)?;
            ensure!(
                parsed.get(&key).is_some_and(|entry| entry.value == value),
                "属性写回校验失败。"
            );
            file.commit(candidate)?;
            self.entries = parsed;
            self.drafts.remove(&key);
            ui.ctx().request_repaint();
        }
        Ok(())
    }
}

/// 一组设置共用一块底面。宽窗在左侧保留像素物件和组名，窄窗将其收进一行。
fn draw_section(
    ui: &mut Ui,
    section: &Section,
    fields: &[Setting<'_>],
    entries: &BTreeMap<String, Entry>,
    drafts: &mut BTreeMap<String, String>,
    changes: &mut Vec<(String, Change)>,
) {
    // 页 ID 已包含服务端、文件和重读版本。分栏或搜索改变行号时，输入框仍属于原键。
    let page = ui.id();
    let message = fields[0].0 == "motd";
    let title = t(section.title.0, section.title.1);
    ui.add_space(5.);
    Frame::new()
        .corner_radius(CORNER_RADIUS)
        // 长表单只用浅色层分组，避免多段实底把外层玻璃完全盖住。
        .fill(group_fill(if message { SELECTED } else { PANEL }))
        .inner_margin(Margin::symmetric(16, 13))
        .show(ui, |ui| {
            let width = ui.available_width();
            let rail = if message {
                // 描述是可直接编辑的告示，始终独占一整行，只留一本书的插图位置。
                if width >= 540. { 88. } else { 60. }
            } else if width >= 600. && fields.len() > 1 {
                126.
            } else {
                let head = row(ui, 28.);
                let icon = section_art(section.icon, head.left_center() + vec2(17., 0.), 24.);
                items::symbol(ui, section.icon, icon, MINT);
                line(
                    ui,
                    head.with_min_x(head.left() + 41.),
                    title,
                    16.,
                    true,
                    TEXT,
                    Align::Min,
                );
                0.
            };
            let space = ui.available_rect_before_wrap();
            let body = space.with_min_x(space.left() + rail);
            let long = |key: &str| {
                matches!(
                    key,
                    "motd"
                        | "resource-pack"
                        | "resource-pack-sha1"
                        | "resource-pack-id"
                        | "generator-settings"
                ) || entries
                    .get(key)
                    .is_some_and(|item| item.value.contains('\n'))
            };
            // 先画右侧内容，用实际高度给插图定位。错误提示和多行文本可以自然撑高底面。
            let content = ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
                ui.set_width(body.width());
                ui.spacing_mut().item_spacing = vec2(20., 9.);
                if rail > 0. {
                    ui.set_min_height(if message { 66. } else { 74. });
                }
                let mut index = 0;
                while index < fields.len() {
                    // 短数值、枚举在 390 宽的窗口也能并排。开关需给未配置下拉框预留完整宽度。
                    let can_pair = index + 1 < fields.len()
                        && body.width() >= 330.
                        && fields[index..index + 2].iter().all(|&(key, _, kind)| {
                            !long(key) && (!matches!(kind, Switch) || body.width() >= 482.)
                        });
                    let columns = if can_pair { 2 } else { 1 };
                    ui.columns(columns, |cells| {
                        for (offset, cell) in cells.iter_mut().enumerate() {
                            let (key, title, kind) = fields[index + offset];
                            let old = entries.get(key).map(|item| item.value.as_str());
                            let label = if english() && section.tab != 3 {
                                readable(key)
                            } else {
                                title.to_owned()
                            };
                            // 不继承列的自动 ID，避免换列时数字框的临时文本或撤销栈串到相邻字段。
                            let builder = UiBuilder::new()
                                .id(page.with(("property", key)))
                                .layout(Layout::top_down(Align::Min));
                            let change = cell
                                .scope_builder(builder, |ui| {
                                    ui.spacing_mut().item_spacing = vec2(6., 4.);
                                    // 开关与有上标题的控件配对时，轨道对齐输入框，避免悬在标题旁边。
                                    if can_pair
                                        && matches!(kind, Switch)
                                        && !matches!(fields[index + 1 - offset].2, Switch)
                                    {
                                        ui.add_space(24.);
                                    }
                                    setting(ui, key, &label, kind, old, drafts)
                                })
                                .inner;
                            if let Some(change) = change {
                                changes.push((key.to_owned(), change));
                            }
                        }
                    });
                    index += columns;
                }
            });
            if rail > 0. {
                let art = rect(
                    space.left(),
                    space.top(),
                    rail - 12.,
                    content.response.rect.height().min(154.),
                );
                draw_emblem(ui, art, section.icon, title, message);
            }
        });
}

/// 只给宽窗的分区和独占一行的告示留出插图栏。物件不参与命中，也不模拟服务器状态。
fn draw_emblem(ui: &Ui, area: Rect, icon: &str, title: &str, message: bool) {
    if !ui.is_rect_visible(area) {
        return;
    }
    // 长分区只在首屏附近画一次组名。图标与文字共享中轴，窄窗不为装饰牺牲输入空间。
    let center = area.center();
    let pixel = matches!(
        icon,
        "book"
            | "fox"
            | "world"
            | "camera"
            | "release"
            | "chest"
            | "lan-broadcast"
            | "shield"
            | "terminal"
            | "clock"
    );
    let size = if glass::active() {
        // 线图按相同视觉重量排列，分区标题仍沿用原来的中轴和基线。
        28.
    } else if message {
        (area.width() - 4.).min(62.)
    } else if pixel {
        48.
    } else {
        32.
    };
    let point = if message {
        center
    } else {
        center - vec2(0., 13.)
    };
    let art = section_art(icon, point, size);
    if !glass::active() && message && area.width() >= 76. {
        // 书页两侧的像素星点和场景中的光点呼应，全部落在插图栏内。
        for offset in [vec2(-30., -16.), vec2(30., 17.)] {
            let star = point + offset;
            for span in [vec2(2., 10.), vec2(10., 2.)] {
                ui.painter()
                    .rect_filled(Rect::from_center_size(star, span), 0., AMBER);
            }
        }
    }
    items::symbol(ui, icon, art, MINT);
    if !message {
        let caption = Rect::from_center_size(center + vec2(0., 24.), vec2(area.width(), 23.));
        line(ui, caption, title, 15., true, TEXT, Align::Center);
    }
}

/// 狐狸原图为横向画幅，窄窗移至组名左侧时也保持尾巴和脚下投影的比例。
fn section_art(icon: &str, center: Pos2, size: f32) -> Rect {
    let ratio = if !glass::active() && icon == "fox" { 1.4 } else { 1. };
    Rect::from_center_size(center, vec2(size * ratio, size))
}

/// 文本和数字采用上标题、下控件。短开关贴右对齐，留给名称的宽度由实际控件决定。
fn setting(
    ui: &mut Ui,
    key: &str,
    label: &str,
    kind: Input,
    old: Option<&str>,
    drafts: &mut BTreeMap<String, String>,
) -> Option<Change> {
    let full = ui.available_rect_before_wrap();
    let switch = matches!(kind, Switch);
    let configured = switch
        && old.is_some_and(|s| s.eq_ignore_ascii_case("true") || s.eq_ignore_ascii_case("false"));
    // 非法布尔值仍由原控件显示原文。其余开关与标题同高，未配置时不能伪装成关闭。
    let inline = switch && (configured || old.is_none());
    let (mut caption, value) = if inline {
        let left = full.right() - if configured { 48. } else { 100. };
        (
            rect(full.left(), full.top(), left - full.left() - 8., 34.),
            full.with_min_x(left),
        )
    } else {
        (row(ui, 21.), ui.available_rect_before_wrap())
    };
    // 选择型游戏设置用图标直接切换。只展示文件中实际存在的选项，未知值不改写为第一项。
    if let Select(choices) = kind
        && game_icons(key).is_some()
    {
        let current = choices
            .iter()
            .find(|choice| Some(choice.0) == old)
            .map_or(old.unwrap_or(t("未配置", "Unset")), |&(id, zh)| {
                t(zh, id)
            });
        let state = caption.with_min_x(caption.center().x);
        let used = line(
            ui,
            state,
            current,
            13.,
            true,
            if old.is_some() { MINT } else { MUTED },
            Align::Max,
        );
        ui.interact(
            state.with_min_x(state.right() - used),
            ui.id().with("current"),
            Sense::hover(),
        )
        .on_hover_text(current);
        caption.max.x -= used + 6.;
    }
    let tip = if label == key {
        key.to_owned()
    } else {
        format!("{label}\n{key}")
    };
    let hover = ui
        .interact(caption, ui.id().with("caption"), Sense::hover())
        .on_hover_text(tip);
    let message = key == "motd";
    let color = if hover.hovered() {
        MINT
    } else if message {
        AMBER
    } else if switch {
        TEXT
    } else {
        MUTED
    };
    middle_line(
        ui,
        caption,
        label,
        if message { 16. } else { 14. },
        message,
        color,
    );
    // 每个控件只在自身的可用宽度内绘制，底部由实际内容决定，外层滚动区统一处理溢出的高度。
    ui.scope_builder(UiBuilder::new().max_rect(value), |ui| {
        // 外层滚动时，首屏以下的可用高度可能为零，故只限制左右边界。
        ui.shrink_clip_rect(
            ui.clip_rect()
                .with_min_x(value.left() - 1.)
                .with_max_x(value.right() + 1.),
        );
        control(ui, key, kind, old, drafts)
    })
    .inner
}

/// 顺序与 MODE、DIFFICULTY 中的四个原版值一致，悬停给出完整的中英文选项名。
fn game_icons(key: &str) -> Option<[&'static str; 4]> {
    match key {
        "gamemode" => Some(["shield", "cube", "world-map", "focus"]),
        "difficulty" => Some(["seed", "walk", "mountain", "flame"]),
        _ => None,
    }
}

fn control(
    ui: &mut Ui,
    key: &str,
    kind: Input,
    old: Option<&str>,
    drafts: &mut BTreeMap<String, String>,
) -> Option<Change> {
    let empty = t("未配置", "Unset");
    ui.spacing_mut().interact_size.y = 32.;
    match kind {
        Switch => {
            let state = old.and_then(|s| s.to_ascii_lowercase().parse::<bool>().ok());
            if state.is_none()
                && let Some(raw) = old
            {
                ui.add(Label::new(RichText::new(raw).color(AMBER)).truncate())
                    .on_hover_text(raw);
            }
            return boolean(ui, state, key).map(|b| Change::Set(b.to_string()));
        }
        Select(choices) => {
            let mut selected = None;
            if let Some(icons) = game_icons(key) {
                // 四个操作共享凹槽。未配置或文件中的值无法识别时，没有任何图标处于选中态。
                let area = row(ui, 34.);
                ui.painter().rect_filled(area, CORNER_RADIUS, BG);
                let width = area.width() / 4.;
                for (index, (&(id, zh), icon)) in choices.iter().zip(icons).enumerate() {
                    let cell = rect(area.left() + width * index as f32, area.top(), width, 34.);
                    let tone = if old == Some(id) {
                        Tone::Active
                    } else {
                        Tone::Tab
                    };
                    if btn(ui, cell, icon, "", t(zh, id), tone).clicked() {
                        selected = Some(id.to_owned());
                    }
                }
                return selected.map(Change::Set);
            }
            let current = choices
                .iter()
                .find(|choice| Some(choice.0) == old)
                .map_or(old.unwrap_or(empty), |&(id, zh)| t(zh, id));
            crate::design::combo("enum")
                .width(ui.available_width())
                .truncate()
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for &(id, zh) in choices {
                        if ui.selectable_label(Some(id) == old, t(zh, id)).clicked() {
                            selected = Some(id.to_owned());
                        }
                    }
                });
            return selected.map(Change::Set);
        }
        _ => {}
    }
    // 仅草稿承接中途的负号、空串等不完整值，绘制控件不会修正文件中的越界值。
    let draft = drafts
        .entry(key.to_owned())
        .or_insert_with(|| old.unwrap_or("").to_owned());
    let (input, immediate) = if let Range(min, max) = kind
        && max <= 1000
        && let Some(raw) = old
        && let Ok(saved) = raw.parse::<i64>()
        && (min..=max).contains(&saved)
        && let Ok(mut number) = draft.parse::<i64>()
    {
        ui.spacing_mut().slider_width = (ui.available_width() - 70.).clamp(40., 185.);
        // 滑块内的数字框也会被后画的输入框抢走焦点。键入时只同步数字草稿，
        // 未完成的数字退回原值，防止把无效输入中曾经合法的前缀写进文件。
        let response = ui.add(
            Slider::new(&mut number, min..=max)
                .update_while_editing(true)
                .custom_parser(|text| Some(text.trim().parse::<i64>().unwrap_or(saved) as f64)),
        );
        if response.changed() {
            // 回到原数值时保留原始写法，避免取消编辑时改写前导零等格式。
            *draft = if number == saved {
                raw.to_owned()
            } else {
                number.to_string()
            };
        }
        // 数字框内拖选文字也会结束拖动。有输入焦点时只更新草稿，真正拖动滑块结束才直接写入。
        let immediate = !ui.memory(|m| m.has_focus(response.id))
            && (response.drag_stopped() || (response.changed() && !response.dragged()));
        (response, immediate)
    } else {
        let lower = key.to_ascii_lowercase();
        let secret = ["password", "secret", "token"]
            .iter()
            .any(|part| lower.contains(*part));
        // 范围属于输入限制，悬停时再显示。空字段不会把范围或示例值当成服务器当前值。
        let tip = match kind {
            Range(min, max) => format!("{key}\n{min} … {max}"),
            _ => key.to_owned(),
        };
        let edit = if !secret && (key == "motd" || old.is_some_and(|s| s.contains('\n'))) {
            TextEdit::multiline(draft).desired_rows(2)
        } else {
            TextEdit::singleline(draft).password(secret)
        };
        // 只对单行设置最小高度，多行保留全部实际行数，光标和撤销栈跟随属性键。
        let input = ui
            .add(
                edit.id_salt("property-input")
                    .desired_width(f32::INFINITY)
                    .min_size(vec2(0., 32.))
                    .vertical_align(Align::Center)
                    .hint_text(empty),
            )
            .on_hover_text(tip);
        (input, false)
    };
    if draft == old.unwrap_or("") {
        return None;
    }
    // 校验提示随输入刷新，失败时仍把响应交给页尾处理 Esc，不提交无效值。
    let result = validate(key, kind, draft);
    if let Err(error) = &result {
        ui.add(Label::new(RichText::new(error.to_string()).color(ERROR)).wrap());
    }
    if immediate {
        result.is_ok().then(|| Change::Set(draft.clone()))
    } else {
        Some(Change::OnBlur {
            input,
            valid: result.is_ok(),
        })
    }
}
