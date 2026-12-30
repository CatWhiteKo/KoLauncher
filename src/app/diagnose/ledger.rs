//! 每个实例只保留最近 64 次异常退出的结构化摘要；日志正文和 JVM 自由参数不进入历史文件。
use super::{signature::Signature, text};
use crate::{
    io::physical::file_id,
    library::{DirectoryId, Instance, identify_directory},
    packs,
};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    path::Path,
};

const LIMIT: usize = 64;
const MAX_BYTES: u64 = 128 * 1024;
const FILE: &str = "kolauncher-crash-index.json";

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Environment {
    pub game: String,
    pub loader: String,
    pub java: String,
    pub heap: Option<u32>,
    // 只保存已启用 JAR 集合的整体摘要，不能据此还原玩家的模组文件名。
    pub mods: Option<(usize, String)>,
}

/// 版本字段来自可编辑的本地配置，限制字符和长度，不能把路径、参数或多行文字塞进摘要。
fn version(value: &str) -> String {
    if !value.is_empty()
        && value.len() <= 96
        && !super::signature::private_id(value)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+ -".contains(&byte))
    {
        value.to_owned()
    } else {
        String::new()
    }
}

impl Environment {
    pub(super) fn new(item: &Instance, java: &str, heap: Option<u32>) -> Self {
        let mut loader = format!("{} {}", item.loader, item.loader_version)
            .trim()
            .to_owned();
        if let Some(extra) = &item.extra_lite {
            loader.push_str(&format!(" + LiteLoader {extra}"));
        }
        Self {
            game: version(&item.version),
            loader: version(&loader),
            java: version(java),
            heap,
            mods: None,
        }
    }

    fn valid(&self) -> bool {
        [&self.game, &self.loader, &self.java]
            .into_iter()
            .all(|value| version(value) == *value)
            && self.mods.as_ref().is_none_or(|(_, value)| {
                value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
    }

    pub(super) fn description(&self) -> String {
        let mut parts = Vec::new();
        if !self.game.is_empty() {
            parts.push(format!("Minecraft {}", self.game));
        }
        if !self.loader.is_empty() {
            parts.push(self.loader.clone());
        }
        if !self.java.is_empty() {
            parts.push(format!("Java {}", self.java));
        }
        if let Some(heap) = self.heap {
            parts.push(format!("-Xmx {heap} MiB"));
        }
        if let Some((count, _)) = self.mods.as_ref() {
            parts.push(format!("{count} {}", text("个模组", "mods")));
        }
        parts.join("  ·  ")
    }

    pub(super) fn changes(&self, older: &Self) -> Vec<String> {
        let mut changes = Vec::new();
        // 只比较实际记录过的值；缺失采样不能解释成启用模组数为零或移除了堆上限。
        for (label, before, now) in [
            ("Minecraft", &older.game, &self.game),
            (text("加载器", "Loader"), &older.loader, &self.loader),
            ("Java", &older.java, &self.java),
        ] {
            if !before.is_empty() && !now.is_empty() && before != now {
                changes.push(format!("{label}  {before} → {now}"));
            }
        }
        if let (Some(before), Some(now)) = (older.heap, self.heap)
            && before != now
        {
            changes.push(format!("-Xmx  {before} → {now} MiB"));
        }
        if let (Some((before, prior)), Some((now, current))) = (&older.mods, &self.mods)
            && prior != current
        {
            changes.push(if before == now {
                text(
                    "启用的模组内容已变，数量相同",
                    "Active mods changed, count unchanged",
                )
                .into()
            } else {
                format!("{}  {before} → {now}", text("启用模组", "Active mods"))
            });
        }
        changes
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Event {
    pub at: i64,
    pub code: Option<i32>,
    pub signature: Option<Signature>,
    pub environment: Environment,
}

impl Event {
    pub(super) fn time(&self) -> String {
        jiff::Timestamp::from_millisecond(self.at)
            .map(|date| date.strftime("%Y-%m-%d %H:%M:%S UTC").to_string())
            .unwrap_or_default()
    }

    pub(super) fn same_fault(&self, other: &Self) -> bool {
        // 两次都无证据不能视为同一个错误，即使退出码完全一致也分开显示。
        self.signature.is_some() && self.signature == other.signature
    }
}

pub(super) struct Incident {
    pub event: Event,
    pub count: usize,
    pub first: Option<i64>,
    pub changes: Vec<String>,
    pub saved: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Index {
    instance: String,
    events: Vec<Event>,
}

// 身份和原字节都要匹配，手动编辑或同名替换后不抢占文件；不存在和无法读取不能混为一谈。
#[derive(PartialEq, Eq)]
struct Original {
    id: (u64, u128),
    bytes: Vec<u8>,
}

fn original(path: &Path) -> Result<Option<Original>> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(meta) => ensure!(meta.len() <= MAX_BYTES, "崩溃索引过大。"),
    }
    let file = packs::open_local(path)?;
    let id = file_id(&file)?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_BYTES, "崩溃索引读取时发生变化。");
    Ok(Some(Original { id, bytes }))
}

fn decode(item: &Instance, source: Option<&Original>) -> Result<Index> {
    let Some(source) = source else {
        return Ok(Index {
            instance: item.uuid.clone(),
            events: Vec::new(),
        });
    };
    let index: Index = serde_json::from_slice(&source.bytes)?;
    ensure!(
        index.instance == item.uuid
            && index.events.len() <= LIMIT
            && index.events.iter().all(|event| {
                jiff::Timestamp::from_millisecond(event.at).is_ok()
                    && event.signature.as_ref().is_none_or(Signature::valid)
                    && event.environment.valid()
            }),
        "{}",
        text(
            "崩溃索引损坏或不属于此实例。",
            "The crash index is invalid or belongs to another instance."
        )
    );
    Ok(index)
}

pub(super) fn read(item: &Instance) -> Result<Vec<Event>> {
    let _guard = item.cover_guard()?;
    let source = original(&item.path.join(FILE))?;
    Ok(decode(item, source.as_ref())?.events)
}

/// 由已有的异常退出工作线程调用，不在启动或正常退出时遍历历史，也不另扫任何模组。
pub(super) fn record(item: &Instance, game: Option<DirectoryId>, incident: &mut Incident) {
    if let Err(error) = update(item, game, incident) {
        // 诊断附属记录失败不能吞掉原故障；弹窗里仍保留本轮指纹，并明确说明未保存。
        eprintln!("无法更新本地崩溃索引，{error:#}");
    } else {
        incident.saved = true;
    }
}

fn update(item: &Instance, game: Option<DirectoryId>, incident: &mut Incident) -> Result<()> {
    let _guard = item.cover_guard()?;
    let (_game, identity) = identify_directory(&item.game_dir())?;
    ensure!(game == Some(identity), "运行期间游戏目录已变化。");
    let path = item.path.join(FILE);
    let before = original(&path)?;
    let mut index = decode(item, before.as_ref())?;
    if index.events.len() == LIMIT {
        index.events.remove(0);
    }
    // 复发次数和环境差异只针对同一个结构化指纹，不拿所有异常退出充当基线。
    let mut previous = None;
    for earlier in &index.events {
        if incident.event.same_fault(earlier) {
            incident.count += 1;
            incident.first.get_or_insert(earlier.at);
            previous = Some(earlier);
        }
    }
    if let Some(earlier) = previous {
        incident.changes = incident.event.environment.changes(&earlier.environment);
    }
    index.events.push(incident.event.clone());
    let bytes = serde_json::to_vec(&index)?;
    ensure!(bytes.len() as u64 <= MAX_BYTES, "崩溃索引超过大小限制。");
    // 主库已有独占锁，仍在提交前复核用户改动。新文件只能无覆盖发布，损坏旧索引绝不重建覆盖。
    let mut temp = tempfile::NamedTempFile::new_in(&item.path)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    let _recheck = item.cover_guard()?;
    ensure!(
        identify_directory(&item.game_dir())?.1 == identity && original(&path)? == before,
        "崩溃索引或实例已改变。"
    );
    if before.is_none() {
        temp.persist_noclobber(&path)
            .context("无法新建崩溃索引。")?;
    } else {
        temp.persist(&path).context("无法发布崩溃索引。")?;
    }
    Ok(())
}

/// 历史页按最近发生顺序分组，每一组从新到旧排列。未知原因保留为独立事件。
pub(super) fn groups(events: Vec<Event>) -> Vec<Vec<Event>> {
    let mut grouped: Vec<Vec<Event>> = Vec::new();
    for event in events.into_iter().rev() {
        if let Some(group) = grouped.iter_mut().find(|group| group[0].same_fault(&event)) {
            group.push(event);
        } else {
            grouped.push(vec![event]);
        }
    }
    grouped
}

#[cfg(test)]
#[test]
fn ledger_keeps_unknown_exits_separate_and_detects_mod_replacements() {
    let mut entry = Event {
        at: 1,
        code: Some(1),
        signature: None,
        environment: Environment {
            game: "1.21".into(),
            loader: "Fabric".into(),
            java: "21".into(),
            heap: Some(2048),
            mods: Some((2, "a".repeat(64))),
        },
    };
    assert_eq!(groups(vec![entry.clone(), entry.clone()]).len(), 2);
    entry.signature = Some(Signature {
        key: "f".repeat(64),
        label: "CrashException".into(),
    });
    let mut next = entry.clone();
    next.at = 2;
    next.environment.mods = Some((2, "b".repeat(64)));
    assert_eq!(next.environment.changes(&entry.environment).len(), 1);
    let grouped = groups(vec![entry, next]);
    assert_eq!(grouped.len(), 1);
    assert_eq!(grouped[0][0].at, 2);
}
