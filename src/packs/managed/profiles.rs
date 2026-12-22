//! 模组方案只记录启用的 JAR 基名与摘要。所有目标都来自本机复核后的扫描，方案文件不能指定文件操作路径。
use super::*;
use crate::library::Instance;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const FILE: &str = "mod-profiles.json";
type Enabled = BTreeMap<String, String>;

#[derive(Default, Clone, Serialize, Deserialize, PartialEq)]
struct Data {
    profiles: BTreeMap<String, Enabled>,
    // 上次切换前后的状态一起保存，用户后来手工调整过时不提供可能误伤新设置的撤回。
    undo: Option<(Enabled, Enabled)>,
}

impl Data {
    fn read(instance: &Instance) -> Result<Self> {
        let path = instance.path.join(FILE);
        if !files::exists(&path, false)? {
            return Ok(Self::default());
        }
        let data: Self = serde_json::from_slice(&io::read_limited(&path, io::MAX_CONFIG)?)
            .context("模组方案文件损坏，请检查 mod-profiles.json。")?;
        for name in data.profiles.keys() {
            validate_name(name)?;
        }
        for set in data
            .profiles
            .values()
            .chain(data.undo.iter().flat_map(|(a, b)| [a, b]))
        {
            for (file, hash) in set {
                ensure!(
                    jar_name(file).is_some_and(|(_, enabled)| enabled)
                        && files::hash(hash, 40)? == *hash,
                    "模组方案中的文件名或摘要无效。"
                );
            }
        }
        Ok(data)
    }
}

fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.trim() == name
            && name.chars().count() <= 32
            && !name.chars().any(char::is_control),
        "方案名须为 1 到 32 个有效字符。"
    );
    Ok(())
}

#[derive(Clone)]
pub(crate) struct Book {
    data: Data,
    current: Enabled,
}

pub(crate) enum Edit {
    Create(String),
    Rename(String, String),
    Replace(String),
    Remove(String),
}

#[derive(PartialEq)]
pub(crate) struct Preview {
    // None 是撤回，不占用玩家可以命名的方案名称。
    pub name: Option<String>,
    pub enable: Vec<String>,
    pub disable: Vec<String>,
    pub blocked: Vec<String>,
    pub warnings: Vec<String>,
    before: Enabled,
    after: Enabled,
}

impl Book {
    pub(crate) fn load(instance: &Instance, items: &[Item]) -> Result<Self> {
        let _guard = instance.cover_guard()?;
        let data = Data::read(instance)?;
        let current = items
            .iter()
            .filter(|item| item.enabled)
            .map(|item| (item.file.clone(), item.sha1.clone()))
            .collect();
        Ok(Self { data, current })
    }

    pub(crate) fn entries(&self) -> impl Iterator<Item = (&str, usize, bool)> {
        self.data
            .profiles
            .iter()
            .map(|(name, set)| (name.as_str(), set.len(), *set == self.current))
    }

    pub(crate) fn can_undo(&self) -> bool {
        self.data
            .undo
            .as_ref()
            .is_some_and(|(_, after)| *after == self.current)
    }

    /// 只修改方案元数据，覆盖和删除由面板二次确认。写入失败保持原来的列表和撤回点。
    pub(crate) fn edit(&mut self, instance: &Instance, edit: Edit) -> Result<()> {
        let mut next = self.data.clone();
        let profiles = &mut next.profiles;
        let mut insert = |name: String, old: Option<String>| -> Result<()> {
            validate_name(&name)?;
            ensure!(!profiles.contains_key(&name), "此方案名已存在。");
            let set = match old {
                Some(key) => profiles.remove(&key).context("方案已不存在。")?,
                None => self.current.clone(),
            };
            profiles.insert(name, set);
            Ok(())
        };
        match edit {
            Edit::Create(name) => insert(name, None)?,
            Edit::Rename(old, name) => insert(name, Some(old))?,
            Edit::Replace(name) => {
                *profiles.get_mut(&name).context("方案已不存在。")? = self.current.clone()
            }
            Edit::Remove(name) => {
                profiles.remove(&name).context("方案已不存在。")?;
            }
        }
        let _guard = instance.cover_guard()?;
        ensure!(
            Data::read(instance)? == self.data,
            "方案列表已改变，请重新打开。"
        );
        io::write_json(&instance.path.join(FILE), &serde_json::to_value(&next)?)?;
        self.data = next;
        Ok(())
    }

    /// 在私有副本上模拟整组启停，再一次性检查依赖与冲突，不让变更途中的短暂缺失误导用户。
    pub(crate) fn preview(
        &self,
        instance: &Instance,
        name: Option<String>,
        mut items: Vec<Item>,
        job: &Job,
    ) -> Result<Preview> {
        let _guard = instance.cover_guard()?;
        let after = match &name {
            Some(key) => self.data.profiles.get(key).context("方案已不存在。")?,
            None => {
                ensure!(self.can_undo(), "上次切换后模组已改变，请重新打开。");
                &self.data.undo.as_ref().context("暂无可撤回的切换。")?.0
            }
        };
        let pins = locks(&instance.path)?;
        let mut plan = Preview {
            name,
            before: self.current.clone(),
            after: after.clone(),
            enable: vec![],
            disable: vec![],
            blocked: vec![],
            warnings: vec![],
        };
        let mut missing = after.clone();
        let mut seen = HashSet::new();
        for item in &mut items {
            job.check()?;
            let (base, _) = jar_name(&item.file).context("模组文件名无效。")?;
            ensure!(
                seen.insert(files::key(base)),
                "同时存在同名或大小写重复的模组，请先处理 {base}。"
            );
            // 版本锁允许启停，但绝不替换文件或解除锁定。实际内容与锁不符时停止。
            if pins.get(base).is_some_and(|hash| hash != &item.sha1) {
                plan.blocked.push(format!("锁定版本不符 · {base}"));
            }
            let wanted = missing.remove(base);
            if wanted.as_ref().is_some_and(|hash| *hash != item.sha1) {
                plan.blocked.push(format!("文件内容已改变 · {base}"));
            }
            let enabled = wanted.is_some();
            if item.enabled != enabled {
                let dest = if enabled {
                    &mut plan.enable
                } else {
                    &mut plan.disable
                };
                dest.push(base.to_owned());
                item.enabled = enabled;
                item.file = if enabled {
                    base.to_owned()
                } else {
                    format!("{base}.disabled")
                };
            }
        }
        plan.blocked
            .extend(missing.keys().map(|file| format!("缺少文件 · {file}")));
        // 即使用户在常规列表隐藏了冲突，方案确认页仍明确展示将要启用的组合中的风险。
        jarinfo::analyse(&mut items, &instance.target(), true, job)?;
        for item in items.iter().filter(|i| i.enabled && i.issues > 0) {
            for (_, issue) in item.relations.iter().filter(|(bad, _)| *bad) {
                plan.warnings.push(format!("{} · {issue}", item.name));
            }
        }
        Ok(plan)
    }
}

/// 提交使用与单个模组相同的独占改名和平台记录格式。所有 JAR、两份平台记录与撤回点共用回退表。
pub(crate) fn apply(root: &Path, instance: &Instance, plan: Preview, job: &Job) -> Result<()> {
    let _guard = instance.cover_guard()?;
    ensure!(
        instance.read_target(root)? == *instance,
        "实例已改变，请刷新。"
    );
    let target = instance.target();
    let location = locate(root, &target)?.context("模组目录不存在。")?;
    let mut records = Records::read(&target, job)?;
    let pins = locks(&target.path)?;
    let items = scan(root, &target, job)?;
    let book = Book::load(instance, &items)?;
    // 重新读取实际 JAR 和平台登记，预览后新增的启用项、变化的文件或依赖问题都必须再次确认。
    ensure!(
        plan.blocked.is_empty()
            && plan.before != plan.after
            && book.preview(instance, plan.name.clone(), items.clone(), job)? == plan,
        "模组或方案在预览后发生了变化，请重新预览。"
    );
    let mut next = book.data.clone();
    next.undo = plan
        .name
        .is_some()
        .then(|| (plan.before, plan.after.clone()));
    let stage = tempfile::Builder::new()
        .prefix(".ko-profile-")
        .tempdir_in(&target.path)?;
    let staged = stage.path().join(FILE);
    io::write_json(&staged, &serde_json::to_value(&next)?)?;
    // 所有改名目标都由真实 JAR 推导，同名目录、链接和 Unicode 别名一并作为占位检查。
    let occupied = fs::read_dir(&location.mods)?
        .map(|row| row.map(|entry| files::key(&entry.file_name().to_string_lossy())))
        .collect::<std::io::Result<HashSet<_>>>()?;
    let mut moves = Vec::new();
    let mut updates = Vec::new();
    for item in &items {
        let (base, enabled) = jar_name(&item.file).context("模组文件名无效。")?;
        if enabled == plan.after.contains_key(base) {
            continue;
        }
        let to = if enabled {
            format!("{base}.disabled")
        } else {
            base.to_owned()
        };
        ensure!(
            jar_name(&to).is_some() && !occupied.contains(&files::key(&to)),
            "无法安全改名为 {to}。"
        );
        updates.push((item, Some(!enabled)));
        moves.push((item, to));
    }
    let writes = prepare(&mut records, &updates, stage.path(), job)?;
    // 只在即将写入前关闭取消。用户在扫描预览期间取消不会更改任何启用状态。
    records.check(job)?;
    check_location(root, &target, &location.key)?;
    ensure!(
        pins == locks(&target.path)? && Data::read(instance)? == book.data,
        "锁定状态或模组方案已改变。"
    );
    for item in &items {
        ensure!(
            item.snapshot.instance == location.key
                && files::identity(&location.mods.join(&item.file))? == item.snapshot.identity,
            "模组文件已变化，请重新预览。"
        );
    }
    job.commit()?;
    let mut changes = install::Changes::default();
    let result = (|| -> Result<()> {
        for (index, (item, to)) in moves.iter().enumerate() {
            job.progress("切换模组方案", index, moves.len());
            changes.hold(
                location.mods.join(&item.file),
                location.mods.join(to),
                item.snapshot.identity.clone(),
            )?;
        }
        check_location(root, &target, &location.key)?;
        records.check(job)?;
        for write in writes {
            let path = records.documents[write.document].path.clone();
            ensure!(
                files::identity(&write.staged)? == write.identity,
                "模组安装记录已改变。"
            );
            changes.publish(write.staged, path, Some(write.backup))?;
        }
        // 最后一步原子替换撤回点。失败时先前的清单与 JAR 一并按逆序回退。
        ensure!(Data::read(instance)? == book.data, "方案列表已改变。");
        fs::rename(&staged, instance.path.join(FILE)).context("无法写入方案撤回点。")?;
        Ok(())
    })();
    if let Err(error) = result {
        if let Err(reason) = changes.restore() {
            return Err(error).context(format!(
                "回退未完成，备份保留于 {}，{reason:#}",
                stage.keep().display()
            ));
        }
        return Err(error);
    }
    job.progress("切换模组方案", moves.len(), moves.len());
    Ok(())
}

#[test]
fn profile_switch_verifies_files_and_undo_restores_both_directions() -> Result<()> {
    // 仅在隔离的临时实例里模拟一个启用项和一个禁用项，验证来源记录与两次反向改名。
    use crate::library::{component_index, stage_mmc};
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let dir = root.join("instances/test");
    let mods = dir.join(".minecraft/mods");
    fs::create_dir_all(&mods)?;
    let instance = stage_mmc(
        &dir,
        "test",
        &component_index("1.21.1", "fabric", "0.16.0")?,
    )?;
    let job = || Job::new(&egui::Context::default(), "切换模组方案");
    let items = || scan(root, &instance.target(), &job());
    let a = mods.join("a.jar");
    let b = mods.join("b.jar");
    let off_a = mods.join("a.jar.disabled");
    let off_b = mods.join("b.jar.disabled");
    fs::write(&a, b"first")?;
    fs::write(&off_b, b"second")?;
    let records = dir.join("modrinth.json");
    io::write_json(
        &records,
        &serde_json::json!({"projectA":{"file":"a.jar","size":5,"hash":files::digest(&a,5,160,&job())?,"versionId":"old00001","keep":true}}),
    )?;
    let mut book = Book::load(&instance, &items()?)?;
    book.edit(&instance, Edit::Create("日常".into()))?;
    // 外部切换启用状态后重新读取，确认预览后的同名替换会终止整次操作。
    fs::rename(&a, &off_a)?;
    fs::rename(&off_b, &b)?;
    let preview = || {
        Book::load(&instance, &items()?)?.preview(&instance, Some("日常".into()), items()?, &job())
    };
    let stale = preview()?;
    fs::write(&off_a, b"other")?;
    assert!(apply(root, &instance, stale, &job()).is_err());
    assert!(b.exists() && off_a.exists());
    fs::write(&off_a, b"first")?;
    apply(root, &instance, preview()?, &job())?;
    assert!(a.exists() && off_b.exists());
    // 模拟关闭再打开启动器，持久化撤回点仍与当前实际启用项匹配。
    let book = Book::load(&instance, &items()?)?;
    let undo = book.preview(&instance, None, items()?, &job())?;
    apply(root, &instance, undo, &job())?;
    assert!(b.exists() && off_a.exists() && !a.exists() && !off_b.exists());
    let document = io::read_json(&records)?;
    assert_eq!(document["projectA"]["disabled"], true);
    assert_eq!(document["projectA"]["keep"], true);
    assert!(!Book::load(&instance, &items()?)?.can_undo());
    Ok(())
}
