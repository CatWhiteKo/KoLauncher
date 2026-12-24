//! 资源收藏只记录公开目录信息。按平台和类型分组，同一资源可在不同实例里重新选择兼容版本。
mod groups;
use super::{Kind, Page, Project, Query, Source, modrinth, valid_text};
use crate::{game, io, job::Task, locale::english};
use anyhow::{Context as _, Result, ensure};
use egui::Context;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

// 明确列举可保存的字段，避免把已授权的附件、下载地址和账号信息带出当前会话。
#[derive(Serialize, Deserialize)]
struct Entry {
    // 一个项目可以同时属于多个预设。没有分组的收藏也能直接浏览。
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    groups: std::collections::BTreeSet<String>,
    source: Source,
    kind: Kind,
    id: String,
    name: String,
    author: String,
    description: String,
    icon: String,
    website: String,
    downloads: Option<u64>,
}

impl From<&Project> for Entry {
    fn from(item: &Project) -> Self {
        Self {
            groups: Default::default(),
            source: item.source,
            kind: item.kind,
            id: item.id.clone(),
            name: item.name.clone(),
            author: item.author.clone(),
            description: item.description.clone(),
            icon: item.icon.clone(),
            website: item.website.clone(),
            downloads: item.downloads(),
        }
    }
}

impl Entry {
    /// 本地文件可能被改过。编号和分类在进入任意平台接口前重新校验。
    fn validate(&self) -> Result<()> {
        let valid_id = match self.source {
            Source::Modrinth => modrinth::id(&self.id),
            Source::Ftb | Source::CurseForge => self
                .id
                .parse::<i32>()
                .is_ok_and(|id| id > 0 && id.to_string() == self.id),
        };
        ensure!(
            valid_id
                && (self.source != Source::Ftb || self.kind == Kind::Pack)
                && self.groups.iter().all(|s| valid_text(s, 48))
                && valid_text(&self.name, 256)
                && self.description.chars().count() <= 2048
                && self.author.len() <= 16384
                && self.icon.len() <= 8192
                && self.website.len() <= 8192,
            "收藏项目的编号、分类或展示信息无效。"
        );
        Ok(())
    }

    /// 官网入口从已验证的编号重建。只有用户打开项目时，原版本流程才按当前实例查询安装文件。
    fn project(&self) -> Project {
        let id = &self.id;
        let (website, data) = match self.source {
            Source::CurseForge => {
                // 此处不能恢复 gameId 和分发许可。文件页链接仍由 curse::website 复核域名和路径。
                let number = id.parse::<i32>().expect("收藏编号已校验");
                (
                    format!("https://www.curseforge.com/projects/{number}"),
                    json!({"id":number, "downloadCount":self.downloads, "links":{"websiteUrl":self.website}}),
                )
            }
            Source::Modrinth => {
                // 短名称只用于官网及平台的备用查询，主查询和下载归属始终依赖不可变的项目编号。
                let prefix = format!("https://modrinth.com/{}/", modrinth::category(self.kind));
                let slug = self
                    .website
                    .strip_prefix(&prefix)
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= 64
                            && !s.starts_with(['.', '+'])
                            && s.bytes()
                                .all(|c| c.is_ascii_alphanumeric() || b"_-.+".contains(&c))
                    })
                    .unwrap_or(id);
                (
                    format!("{prefix}{slug}"),
                    json!({"slug":slug, "downloadCount":self.downloads}),
                )
            }
            Source::Ftb => (
                format!("https://www.feed-the-beast.com/modpacks/{id}"),
                serde_json::Value::Null,
            ),
        };
        Project {
            source: self.source,
            kind: self.kind,
            id: id.clone(),
            name: self.name.clone(),
            author: self.author.clone(),
            description: self.description.clone(),
            // 缩略图由目录下载器按当前平台的 CDN 白名单再次核对。
            icon: self.icon.clone(),
            website,
            data: data.into(),
        }
    }
}

// 按收藏顺序保留展示行；用索引标注在线目录的每一行，滚动时不反复遍历完整收藏。
#[derive(Default)]
struct Items {
    rows: Vec<Entry>,
    index: HashMap<(Source, Kind), HashSet<String>>,
}

impl Items {
    fn read(root: &Path) -> Result<Self> {
        let path = game::checked_path(root, "resource-favorites.json", false)?;
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let rows: Vec<Entry> = serde_json::from_slice(&io::read_limited(&path, io::MAX_CONFIG)?)?;
        let mut items = Self::default();
        for row in rows {
            row.validate()?;
            ensure!(
                items
                    .index
                    .entry((row.source, row.kind))
                    .or_default()
                    .insert(row.id.clone()),
                "收藏项目重复。"
            );
            items.rows.push(row);
        }
        Ok(items)
    }

    fn set(&mut self, root: &Path, entry: Entry, add: bool) -> Result<()> {
        // 从最新磁盘状态执行明确的加入或取消，文件损坏时拒绝用空表覆盖用户记录。
        entry.validate()?;
        let ids = self.index.entry((entry.source, entry.kind)).or_default();
        if add {
            if !ids.insert(entry.id.clone()) {
                return Ok(());
            }
            self.rows.push(entry);
        } else {
            ids.remove(&entry.id);
            self.rows.retain(|item| {
                item.source != entry.source || item.kind != entry.kind || item.id != entry.id
            });
        }
        self.write(root)
    }

    fn write(&self, root: &Path) -> Result<()> {
        let bytes = serde_json::to_vec(&self.rows)?;
        ensure!(
            bytes.len() as u64 <= io::MAX_CONFIG,
            "收藏夹超过配置大小上限。"
        );
        io::write_atomic(
            &game::checked_path(root, "resource-favorites.json", false)?,
            &bytes,
        )
    }
}

/// 各浏览器共享同一份已落盘的集合。首次打开目录再加载，读写均在后台完成。
#[derive(Default)]
pub(crate) struct Shelf {
    items: Option<Items>,
    pending: Option<Task<Items>>,
    attempted: bool,
    pub(crate) revision: u64,
}

impl Shelf {
    pub(crate) fn reload(&mut self, ctx: &Context, root: &Path) {
        if self.pending.is_none() {
            self.attempted = true;
            let root = root.to_owned();
            self.pending = Some(Task::start(ctx, "读取资源收藏", move |_| {
                Items::read(&root)
            }));
        }
    }

    pub(crate) fn poll(&mut self, ctx: &Context, root: &Path) -> Result<()> {
        if !self.attempted {
            self.reload(ctx, root);
        }
        if let Some(result) = Task::take(&mut self.pending) {
            // 写入失败保留旧列表。所有已打开的收藏页在下一帧按同一版本号刷新。
            self.items = Some(result.context(if english() {
                "Could not read or save resource favorites."
            } else {
                "无法读取或保存资源收藏。"
            })?);
            self.revision += 1;
        }
        Ok(())
    }

    pub(crate) fn ready(&self) -> bool {
        self.items.is_some() && self.pending.is_none()
    }

    pub(crate) fn contains(&self, project: &Project) -> bool {
        self.items
            .as_ref()
            .and_then(|items| items.index.get(&(project.source, project.kind)))
            .is_some_and(|ids| ids.contains(&project.id))
    }

    pub(crate) fn toggle(&mut self, ctx: &Context, root: &Path, project: &Project) {
        if !self.ready() {
            return;
        }
        let root = root.to_owned();
        let add = !self.contains(project);
        let entry = Entry::from(project);
        self.pending = Some(Task::start(ctx, "保存资源收藏", move |_| {
            let mut items = Items::read(&root)?;
            items.set(&root, entry, add)?;
            Ok(items)
        }));
    }

    pub(crate) fn page(&self, query: &mut Query, group: &str) -> Page<Project> {
        // 只在收藏内容或筛选条件变化时搜索。末页删空后回退一页，不跳回列表开头。
        let keyword = query.term.trim().to_lowercase();
        let matches = self
            .items
            .iter()
            .flat_map(|items| items.rows.iter().rev())
            .filter(|row| row.kind == query.kind && row.source == query.source)
            .filter(|row| group.is_empty() || row.groups.contains(group))
            .filter(|row| {
                keyword.is_empty()
                    || (row.kind == Kind::Mod
                        && super::managed::labels::matches(&row.name, &keyword))
                    || row
                        .groups
                        .iter()
                        .any(|g| g.to_lowercase().contains(&keyword))
                    || [&row.name, &row.author, &row.id]
                        .iter()
                        .any(|field| field.to_lowercase().contains(&keyword))
            })
            .collect::<Vec<_>>();
        let total = matches.len();
        query.offset = query
            .offset
            .min(total.saturating_sub(1) / query.limit * query.limit);
        let items = matches
            .into_iter()
            .skip(query.offset)
            .take(query.limit)
            .map(Entry::project)
            .collect();
        Page { items, total }
    }
}

#[test]
fn favorites_persist_by_source_and_kind() -> Result<()> {
    // 仅用临时目录验证收藏可跨重启读取，同一编号不会在不同类别中串用。
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let mut items = Items::read(root)?;
    let entry = |kind| Entry {
        groups: Default::default(),
        source: Source::CurseForge,
        kind,
        id: "123".into(),
        name: "测试资源".into(),
        author: "Creator".into(),
        description: String::new(),
        icon: String::new(),
        website: String::new(),
        downloads: None,
    };
    items.set(root, entry(Kind::Mod), true)?;
    items.set(root, entry(Kind::Pack), true)?;
    items.set(root, entry(Kind::Mod), false)?;
    let shelf = Shelf {
        items: Some(Items::read(root)?),
        ..Default::default()
    };
    let mut query = Query {
        term: "creator".into(),
        ..Default::default()
    };
    assert_eq!(shelf.page(&mut query, "").total, 1);
    query.kind = Kind::Mod;
    assert_eq!(shelf.page(&mut query, "").total, 0);
    query.kind = Kind::Pack;
    query.source = Source::Modrinth;
    assert_eq!(shelf.page(&mut query, "").total, 0);
    Ok(())
}
