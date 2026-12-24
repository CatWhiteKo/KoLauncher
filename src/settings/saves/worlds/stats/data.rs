//! 只按文件声明的类别、单位和状态生成统计，保留原始资源标识供检索与核对。
use super::*;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Section {
    General,
    Combat,
    Mining,
    Travel,
    Items,
    Progress,
}

impl Section {
    pub const ALL: [Self; 6] = [
        Self::General,
        Self::Combat,
        Self::Mining,
        Self::Travel,
        Self::Items,
        Self::Progress,
    ];

    // 每个概览数字同时是该类明细的筛选入口。说明明确汇总口径，尤其区分进度和配方。
    pub fn caption(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::General => ("clock", "游玩时间", "常规统计 · 游玩时长按每秒 20 游戏刻换算"),
            Self::Combat => ("shield", "死亡次数", "战斗 · 死亡次数只取 deaths，不累加死亡原因"),
            Self::Mining => ("cube", "挖掘方块", "挖掘 · 所有已记录的方块挖掘次数之和"),
            Self::Travel => ("run", "移动距离", "移动 · 已记录的各移动方式之和，含载具与坠落"),
            Self::Items => (
                "package",
                "合成物品",
                "物品 · 合成数量合计，下方也可查看使用、损坏与拾取",
            ),
            Self::Progress => (
                "favorite",
                "完成进度",
                "进度 · 只统计明确完成的非配方记录，存档不含全量进度定义",
            ),
        }
    }
}

#[derive(Default)]
pub(super) struct Report {
    pub notes: Vec<String>,
    pub metrics: [Option<String>; 6],
    pub groups: Vec<Group>,
}

pub(super) struct Group {
    pub section: Section,
    pub title: String,
    pub rows: Vec<Row>,
    pub peak: u64,
}

pub(super) struct Row {
    pub title: String,
    pub value: String,
    pub tip: String,
    pub search: String,
    // 数字行按同组峰值绘图；进度行独立保留三态，未声明 done 时绝不从条件数量推断。
    pub number: Option<u64>,
    pub done: Option<bool>,
    pub criteria: Vec<(String, String)>,
    latest: Option<Timestamp>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Unit {
    Ticks,
    Centimetres,
    Damage,
    Count,
}

impl Unit {
    fn display(self, n: u64) -> String {
        match self {
            // 先用整数拆分，避免小于一秒或远超一天的存档被四舍五入成零或循环回绕。
            Self::Ticks if n >= 72_000 => format!("{} 时 {:02} 分", n / 72_000, n / 1200 % 60),
            Self::Ticks if n >= 1200 => format!("{} 分 {:02} 秒", n / 1200, n / 20 % 60),
            Self::Ticks if n % 20 == 0 => format!("{} 秒", n / 20),
            Self::Ticks => format!("{}.{:02} 秒", n / 20, n % 20 * 5),
            Self::Centimetres if n >= 100_000 => format!("{:.2} km", n as f64 / 100_000.),
            Self::Centimetres if n >= 100 => format!("{:.2} m", n as f64 / 100.),
            Self::Centimetres => format!("{n} cm"),
            Self::Damage => format!("{}.{} 点", n / 10, n % 10),
            Self::Count => digits(n),
        }
    }

    fn raw(self) -> &'static str {
        match self {
            Self::Ticks => "游戏刻",
            Self::Centimetres => "厘米",
            Self::Damage => "（每 10 单位为 1 点伤害）",
            Self::Count => "",
        }
    }
}

// 分组数字只用于显示，排序、汇总及图表一律读取未舍入的整数。
fn digits(n: u64) -> String {
    let text = n.to_string();
    let mut result = String::new();
    for (i, c) in text.char_indices() {
        if i > 0 && (text.len() - i) % 3 == 0 {
            result.push(',');
        }
        result.push(c);
    }
    result
}

fn short(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

fn category<'a>(kind: &'a str, id: &'a str) -> (Section, &'a str, Unit, &'a str) {
    use Section::*;
    use Unit::*;
    // 仅对已知原版字段赋予单位。来自模组的相似命名按原始标识和原值独立展示。
    let simple = short(id);
    let (section, group) = match kind {
        "minecraft:mined" => (Mining, "挖掘"),
        "minecraft:crafted" => (Items, "合成"),
        "minecraft:used" => (Items, "使用"),
        "minecraft:broken" => (Items, "损坏"),
        "minecraft:picked_up" => (Items, "拾取"),
        "minecraft:dropped" => (Items, "丢弃"),
        "minecraft:killed" => (Combat, "击杀生物"),
        "minecraft:killed_by" => (Combat, "死于生物"),
        "minecraft:custom" => {
            let Some(key) = id.strip_prefix("minecraft:") else {
                return (General, "自定义", Count, id);
            };
            let name = match key {
                "walk_one_cm" => "步行",
                "sprint_one_cm" => "疾跑",
                "crouch_one_cm" => "潜行",
                "walk_on_water_one_cm" => "水面行走",
                "walk_under_water_one_cm" => "水下行走",
                "swim_one_cm" => "游泳",
                "fall_one_cm" => "坠落",
                "climb_one_cm" => "攀爬",
                "fly_one_cm" => "飞行",
                "aviate_one_cm" => "鞘翅滑翔",
                "minecart_one_cm" => "矿车",
                "boat_one_cm" => "乘船",
                "horse_one_cm" => "骑马",
                "pig_one_cm" => "骑猪",
                "strider_one_cm" => "骑炽足兽",
                "nautilus_one_cm" => "骑鹦鹉螺",
                "play_time" => "游玩时间",
                "total_world_time" => "世界总时间",
                "time_since_death" => "距上次死亡",
                "time_since_rest" => "距上次休息",
                "sneak_time" => "潜行时间",
                "deaths" => "死亡次数",
                "mob_kills" => "生物击杀次数",
                "player_kills" => "玩家击杀次数",
                "damage_dealt" => "造成伤害",
                "damage_taken" => "受到伤害",
                "damage_absorbed" => "吸收伤害",
                "damage_blocked_by_shield" => "盾牌格挡",
                "damage_resisted" => "抵抗伤害",
                "damage_dealt_absorbed" => "被吸收的伤害",
                "damage_dealt_resisted" => "被抵抗的伤害",
                "jump" => "跳跃",
                "leave_game" => "离开游戏",
                "sleep_in_bed" => "上床睡觉",
                "fish_caught" => "钓到鱼",
                "animals_bred" => "繁殖动物",
                "open_chest" => "打开箱子",
                "traded_with_villager" => "村民交易",
                "talked_to_villager" => "与村民交谈",
                "drop" => "丢弃物品",
                _ => key,
            };
            return match key {
                "play_time" | "total_world_time" | "sneak_time" | "time_since_death"
                | "time_since_rest" => (General, "时间", Ticks, name),
                "deaths" | "mob_kills" | "player_kills" => (Combat, "战斗", Count, name),
                _ if key.ends_with("_one_cm") => (Travel, "移动方式", Centimetres, name),
                _ if key.starts_with("damage_") => (Combat, "伤害", Damage, name),
                _ => (General, "常规", Count, name),
            };
        }
        _ => (General, kind),
    };
    (section, group, Count, simple)
}

impl Report {
    pub fn statistics(&mut self, doc: &Value, job: &Job) -> Result<()> {
        let stats = doc
            .get("stats")
            .and_then(Value::as_object)
            .context("缺少 stats 对象。")?;
        let mut groups = BTreeMap::new();
        let mut invalid = 0;
        let mut count = 0;
        // 等整份统计通过大小与数量校验后才发布概览，防止失败文件留下局部数字。
        let mut play_time = None;
        let mut deaths = None;
        let mut incomplete = [false; 6];
        for (kind, values) in stats {
            job.check()?;
            let Some(values) = values.as_object() else {
                invalid += 1;
                continue;
            };
            // 分类名将用于每行的检索索引，先限制长度，避免异常长键重复放大内存。
            ensure!(kind.len() <= 256, "统计分类名称过长。");
            for (id, value) in values {
                count += 1;
                if count % 512 == 0 {
                    job.check()?;
                }
                ensure!(count <= 100_000, "统计条目过多。");
                let (section, title, unit, name) = category(kind, id);
                let Some(n) = value.as_u64().filter(|_| !id.is_empty() && id.len() <= 1024) else {
                    invalid += 1;
                    // 使用或拾取数据损坏不影响独立的合成总数。
                    if section != Section::Items || kind == "minecraft:crafted" {
                        incomplete[section as usize] = true;
                    }
                    continue;
                };
                // 游玩时间与死亡次数只使用 custom 中的原始记录，绝不拿其他计时器替代。
                if kind == "minecraft:custom" {
                    match id.as_str() {
                        "minecraft:play_time" => play_time = Some(unit.display(n)),
                        "minecraft:deaths" => deaths = Some(unit.display(n)),
                        _ => (),
                    }
                }
                let group = groups
                    .entry((section, unit, title, kind))
                    .or_insert_with(|| Group {
                        section,
                        title: title.to_owned(),
                        rows: Vec::new(),
                        peak: 0,
                    });
                group.peak = group.peak.max(n);
                group.rows.push(Row {
                    title: name.to_owned(),
                    value: unit.display(n),
                    tip: format!("{kind}\n{id}\n{n} {}", unit.raw()),
                    search: format!("{title} {kind} {name} {id}").to_lowercase(),
                    number: Some(n),
                    done: None,
                    criteria: Vec::new(),
                    latest: None,
                });
            }
        }
        self.metrics[Section::General as usize] = play_time;
        self.metrics[Section::Combat as usize] = deaths;
        for ((section, unit, _, kind), mut group) in groups {
            // 只对单位一致且明细完整的类别求和。空类别和溢出都保持未知。
            if (matches!(section, Section::Mining | Section::Travel) || kind == "minecraft:crafted")
                && !incomplete[section as usize]
            {
                let sum = group
                    .rows
                    .iter()
                    .try_fold(0_u64, |sum, row| sum.checked_add(row.number?));
                self.metrics[section as usize] = sum.map(|n| unit.display(n));
                if sum.is_none() {
                    self.notes.push(format!("{}合计超出范围", group.title));
                }
            }
            // 同值保留资源标识的稳定顺序，切换搜索条件不会改变条形图的比例尺。
            group.rows.sort_by_key(|r| std::cmp::Reverse(r.number));
            self.groups.push(group);
        }
        if invalid > 0 {
            self.notes.push(format!("已跳过 {invalid} 项无效统计"));
        }
        Ok(())
    }

    pub fn advancements(&mut self, doc: &Value, job: &Job) -> Result<()> {
        let entries = doc.as_object().context("进度文件顶层不是对象。")?;
        ensure!(entries.len() <= 100_000, "进度条目过多。");
        let mut groups = BTreeMap::new();
        let mut invalid = 0;
        let mut completed = 0;
        let mut known = false;
        let mut unknown = false;
        for (id, record) in entries {
            job.check()?;
            if id == "DataVersion" {
                continue;
            }
            let Some((namespace, path)) = id
                .split_once(':')
                .filter(|(ns, p)| !ns.is_empty() && !p.is_empty() && id.len() <= 1024)
            else {
                invalid += 1;
                continue;
            };
            // 配方是单独的解锁记录。只使用 done 布尔值，未记录的进度和状态都不能充当分母。
            let recipe = path.starts_with("recipes/");
            let done = record.get("done").and_then(Value::as_bool);
            if !recipe {
                known |= done.is_some();
                unknown |= done.is_none();
                completed += usize::from(done == Some(true));
            }
            let state = match done {
                Some(true) => "已完成",
                Some(false) => "未完成",
                None => "状态未知",
            };
            let chapter = path.split('/').next().unwrap_or(path);
            let title = match (namespace, chapter) {
                (_, "recipes") => "配方解锁",
                ("minecraft", "story") => "主线",
                ("minecraft", "adventure") => "冒险",
                ("minecraft", "nether") => "下界",
                ("minecraft", "end") => "末地",
                ("minecraft", "husbandry") => "农牧业",
                ("minecraft", _) => chapter,
                _ => namespace,
            };
            let mut search = format!("进度 {title} {id} {state}");
            let mut criteria = Vec::new();
            let mut latest = None;
            if let Some(values) = record.get("criteria").and_then(Value::as_object) {
                for (name, date) in values {
                    let Some(raw) = date.as_str().filter(|s| s.len() <= 128 && name.len() <= 1024) else {
                        invalid += 1;
                        continue;
                    };
                    // 时间只代表该条件的记录时刻，不能当作整个进度的完成日期。展开时保留原始时区。
                    let time = Timestamp::strptime("%F %T %z", raw).ok();
                    latest = latest.max(time);
                    criteria.push((name.clone(), raw.to_owned()));
                    search.push_str(&format!(" {name} {raw}"));
                }
            } else if record.get("criteria").is_some() || !record.is_object() {
                invalid += 1;
            }
            let group = groups.entry((recipe, title)).or_insert_with(|| Group {
                section: Section::Progress,
                title: title.to_owned(),
                rows: Vec::new(),
                peak: 0,
            });
            group.rows.push(Row {
                title: short(id).to_owned(),
                value: state.to_owned(),
                tip: id.clone(),
                search: search.to_lowercase(),
                number: None,
                done,
                criteria,
                latest,
            });
        }
        // 只有明确写入的状态才参与汇总。有未知状态时保留可核实的下限，避免报出精确总数。
        if known && (completed > 0 || (!unknown && invalid == 0)) {
            self.metrics[Section::Progress as usize] = Some(if unknown || invalid > 0 {
                format!("至少 {completed}")
            } else {
                completed.to_string()
            });
        }
        for (_, mut group) in groups {
            group.rows.sort_by_key(|row| std::cmp::Reverse(row.latest));
            self.groups.push(group);
        }
        if invalid > 0 {
            self.notes.push(format!("{invalid} 项进度或条件格式异常"));
        }
        Ok(())
    }
}
