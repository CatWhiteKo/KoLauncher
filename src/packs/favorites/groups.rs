//! 可复用预设与收藏分组使用同一份项目集合。只保存平台身份，不复制 JAR、版本锁或用户配置。
use super::*;
use crate::packs::{managed::Item, updates};
use std::collections::BTreeSet;

fn valid_group(group: &str) -> Result<()> {
    ensure!(
        group == group.trim() && !group.is_empty() && valid_text(group, 48),
        "分组名称无效，最多 48 个字符。"
    );
    Ok(())
}

impl Items {
    fn member(&mut self, mut entry: Entry, group: &str, add: bool) -> Result<()> {
        valid_group(group)?;
        entry.validate()?;
        // 已有收藏使用原始图标和描述，重复添加同一个项目只修改成员关系。
        if let Some(old) = self
            .rows
            .iter_mut()
            .find(|e| e.kind == entry.kind && e.source == entry.source && e.id == entry.id)
        {
            if add {
                old.groups.insert(group.to_owned());
            } else {
                old.groups.remove(group);
            }
        } else if add {
            entry.groups.insert(group.to_owned());
            self.index
                .entry((entry.source, entry.kind))
                .or_default()
                .insert(entry.id.clone());
            self.rows.push(entry);
        }
        Ok(())
    }
}

impl Shelf {
    pub(crate) fn writing(&self) -> bool {
        self.pending.is_some()
    }
    pub(crate) fn groups(&self, kind: Kind, source: Option<Source>) -> BTreeSet<String> {
        self.items
            .iter()
            .flat_map(|x| &x.rows)
            .filter(|e| e.kind == kind && source.is_none_or(|s| s == e.source))
            .flat_map(|e| e.groups.iter().cloned())
            .collect()
    }
    pub(crate) fn member(&self, p: &Project, group: &str) -> bool {
        self.items.iter().flat_map(|x| &x.rows).any(|e| {
            e.source == p.source && e.kind == p.kind && e.id == p.id && e.groups.contains(group)
        })
    }
    /// 右键星标可直接加入一个已有或新建的分组，移出最后一个分组仍保留收藏。
    pub(crate) fn assign(
        &mut self,
        ctx: &Context,
        root: &Path,
        p: &Project,
        group: String,
        add: bool,
    ) {
        if !self.ready() {
            return;
        }
        let entry = Entry::from(p);
        let root = root.to_owned();
        self.pending = Some(Task::start(ctx, "更新收藏分组", move |job| {
            let mut items = Items::read(&root)?;
            items.member(entry, &group, add)?;
            job.check()?;
            items.write(&root)?;
            Ok(items)
        }));
    }

    /// 同一个预设可跨 Modrinth 和 CurseForge。重命名同时调整两个目录，不影响其他资源类型。
    pub(crate) fn rename(
        &mut self,
        ctx: &Context,
        root: &Path,
        kind: Kind,
        old: String,
        new: String,
    ) -> Option<std::sync::mpsc::Receiver<String>> {
        if !self.ready() || old == new {
            return None;
        }
        // 成功回执只交给发起操作的浏览器，其他窗口后续刷新不能把一次失败的重命名变成成功。
        let (saved, receipt) = std::sync::mpsc::channel();
        let root = root.to_owned();
        self.pending = Some(Task::start(ctx, "重命名分组", move |job| {
            valid_group(&new)?;
            let mut items = Items::read(&root)?;
            ensure!(
                !items
                    .rows
                    .iter()
                    .any(|e| e.kind == kind && e.groups.contains(&new)),
                "该分组已经存在。"
            );
            for entry in items.rows.iter_mut().filter(|e| e.kind == kind) {
                if entry.groups.remove(&old) {
                    entry.groups.insert(new.clone());
                }
            }
            job.check()?;
            items.write(&root)?;
            // 分组只有落盘后才能被选中。浏览器若已离开原分组，忽略回执不影响已完成的保存。
            let _ = saved.send(new);
            Ok(items)
        }));
        Some(receipt)
    }

    /// 从勾选的本地模组生成项目列表。无来源文件只按玩家明确发起的识别操作查询摘要。
    pub(crate) fn preset(&mut self, ctx: &Context, root: &Path, mods: Vec<Item>, group: String) {
        if !self.ready() {
            return;
        }
        let root = root.to_owned();
        self.pending = Some(Task::start(ctx, "创建模组预设", move |job| {
            valid_group(&group)?;
            ensure!(!mods.is_empty(), "请先选择模组。");
            let mut entries = Vec::new();
            for (i, item) in mods.iter().enumerate() {
                job.check()?;
                job.progress(&item.name, i, mods.len());
                let (source, id) = if let Some(source) = item.source {
                    (source, item.project.clone())
                } else {
                    ensure!(
                        !item.locked,
                        "{} 已锁定且缺少来源，请先取消勾选。",
                        item.file
                    );
                    (
                        Source::Modrinth,
                        updates::identify(item, job)
                            .with_context(|| format!("无法识别 {}，预设未写入。", item.file))?
                            .0,
                    )
                };
                entries.push(Entry {
                    groups: Default::default(),
                    source,
                    kind: Kind::Mod,
                    id,
                    name: item.name.clone(),
                    author: item.author.clone(),
                    description: String::new(),
                    icon: String::new(),
                    website: String::new(),
                    downloads: None,
                });
            }
            // 所有项目识别成功才一次提交，网络错误或取消不会写出不完整预设。
            let mut items = Items::read(&root)?;
            for entry in entries {
                items.member(entry, &group, true)?;
            }
            job.check()?;
            items.write(&root)?;
            Ok(items)
        }));
    }
}

#[test]
fn overlapping_presets_keep_the_original_favorite() -> Result<()> {
    let mut items = Items::default();
    let entry = || Entry {
        groups: Default::default(),
        source: Source::CurseForge,
        kind: Kind::Mod,
        id: "42".into(),
        name: "Create".into(),
        author: String::new(),
        description: String::new(),
        icon: String::new(),
        website: String::new(),
        downloads: None,
    };
    items.member(entry(), "机械", true)?;
    items.member(entry(), "生存", true)?;
    items.member(entry(), "机械", false)?;
    let mut shelf = Shelf {
        items: Some(items),
        attempted: true,
        ..Default::default()
    };
    let mut q = Query {
        term: "jxdl".into(),
        kind: Kind::Mod,
        ..Default::default()
    };
    assert_eq!(shelf.page(&mut q, "机械").total, 0);
    assert_eq!(shelf.page(&mut q, "生存").total, 1);
    assert_eq!(shelf.page(&mut q, "").total, 1);

    // 名称冲突不能发出成功回执，随后重命名仍然作用于原分组。
    let temp = tempfile::tempdir()?;
    let ctx = Context::default();
    let items = shelf.items.as_mut().unwrap();
    items.member(entry(), "机械", true)?;
    items.write(temp.path())?;
    let wait = |shelf: &mut Shelf| -> Result<()> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while shelf.writing() {
            ensure!(std::time::Instant::now() < deadline, "收藏分组操作未完成。");
            shelf.poll(&ctx, temp.path())?;
            std::thread::yield_now();
        }
        Ok(())
    };
    let rejected = shelf.rename(&ctx, temp.path(), Kind::Mod, "生存".into(), "机械".into()).unwrap();
    assert!(wait(&mut shelf).is_err() && rejected.try_recv().is_err());
    let saved = shelf.rename(&ctx, temp.path(), Kind::Mod, "生存".into(), "建造".into()).unwrap();
    wait(&mut shelf)?;
    assert_eq!(saved.try_recv()?, "建造");
    assert_eq!(shelf.page(&mut q, "机械").total, 1);
    assert_eq!(shelf.page(&mut q, "建造").total, 1);
    Ok(())
}
