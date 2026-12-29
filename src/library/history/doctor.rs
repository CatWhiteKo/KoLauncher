//! 排错副本采用白名单建库，避免普通复制把存档、账号偏好、服务器列表和日志带入测试实例。
use super::*;

/// 同一次正常退出不代表同一套模组：游戏运行期间允许安装新的 JAR。
/// 摘要仅用于快速找候选，只有候选快照需要在后台实读文件，不拖慢日常启动和历史列表。
#[derive(Clone)]
pub(crate) struct StableRun {
    pub digest: String,
    pub enabled: BTreeMap<String, String>,
}

impl StableRun {
    pub(crate) fn verify(&self, entry: &Entry, job: &Job) -> Result<()> {
        let (_snapshot, manifest) = space::recheck(entry)?;
        let source = game::checked_path(&entry.path, "instance", true)?;
        let _instance = identify_directory(&source)?;
        let record = game::checked_path(&source, GOOD_RUN, false)?;
        ensure!(
            manifest.reason == "游戏退出后" && stream(&record, None, job)? == self.digest,
            "快照的正常退出记录已改变。"
        );
        // 先比较快照清单，避免把多装、停用、替换的版本误当成已运行过的组合。
        let folder = mmc::pack::game_folder(&source)?;
        let prefix = format!("{folder}/mods/");
        let active = |name: &str| packs::managed::jar_name(name).is_some_and(|(_, enabled)| enabled);
        let listed = manifest.tree.iter().filter_map(|(path, hash)| {
            let name = path.strip_prefix(&prefix)?;
            (!hash.is_empty() && active(name)).then_some(name)
        });
        ensure!(listed.eq(self.enabled.keys().map(String::as_str)), "快照中的启用模组与上次运行不符。");
        // 不从记录中的文件名直接构造读取路径。按目录真实枚举再逐个核对两套摘要，
        // 既验证运行时 SHA-1，也验证对应快照的 SHA-256，不复用启动缓存。
        let mods = game::checked_path(&source, &format!("{folder}/mods"), true)?;
        if !mods.try_exists()? {
            ensure!(self.enabled.is_empty(), "快照缺少模组目录。");
            return Ok(());
        }
        let _mods = identify_directory(&mods)?;
        let mut files = Vec::new();
        for row in fs::read_dir(&mods)? {
            job.check()?;
            let row = row?;
            let name = row.file_name().into_string().map_err(|_| anyhow::anyhow!("模组文件名无效。"))?;
            if active(&name) {
                let path = game::checked_path(&mods, &name, false)?;
                let hash = self.enabled.get(&name).context("快照含未经本轮运行验证的模组。")?;
                files.push((name, path, hash));
            }
        }
        ensure!(files.len() == self.enabled.len(), "快照缺少已启用模组。");
        io::check_files(&files, "核对正常退出快照", job, |(name, path, hash)| {
            let actual = stream_checked(path, None, Some(hash), job)?;
            ensure!(manifest.tree.get(&format!("{prefix}{name}")) == Some(&actual), "快照中的模组内容已变化。");
            Ok(())
        })?;
        job.check()
    }
}

/// 只比较扫描结果，文件路径仍必须从磁盘重新枚举。旧记录不能要求启用已禁用的文件。
#[derive(Clone)]
pub(crate) struct StableTest {
    keep: BTreeMap<String, String>,
    current: BTreeMap<String, String>,
}

impl StableTest {
    pub(crate) fn new(
        keep: &BTreeMap<String, String>,
        current: &BTreeMap<String, String>,
    ) -> Option<Self> {
        // 旧版模组已缺失或被覆盖时，不能宣称仅排除新增模组就能复现旧组合。
        (keep.len() < current.len()
            && keep
                .iter()
                .all(|(name, hash)| current.get(name) == Some(hash)))
        .then(|| Self {
            keep: keep.clone(),
            current: current.clone(),
        })
    }

    pub(crate) fn excluded(&self) -> usize {
        self.current.len() - self.keep.len()
    }
}

pub(crate) fn duplicate_stable(
    root: &Path,
    item: &Instance,
    plan: &StableTest,
    job: &Job,
) -> Result<String> {
    let name = format!(
        "{} · {}",
        if crate::locale::english() {
            "Test"
        } else {
            "排错"
        },
        item.name.chars().take(28).collect::<String>()
    );
    duplicate(root, item, &name, Some(plan), job)
}

pub(crate) fn duplicate_test(
    root: &Path,
    item: &Instance,
    name: &str,
    job: &Job,
) -> Result<String> {
    duplicate(root, item, name, None, job)
}

fn duplicate(
    root: &Path,
    item: &Instance,
    name: &str,
    stable: Option<&StableTest>,
    job: &Job,
) -> Result<String> {
    Instance::validate_name(name)?;
    let _guard = item.cover_guard()?;
    verify(root, item)?;
    // 从本机受校验的模组快照读取真实文件名，禁用文件不参与排错，也不复制到新目录。
    let items = packs::managed::scan(root, &item.target(), job)?;
    let mut active: Vec<_> = items.iter().filter(|m| m.enabled).collect();
    if let Some(plan) = stable {
        // 崩溃后外部工具也可能更改模组。逐个复核后仅复制原有模组，稳定组合允许为空。
        ensure!(
            active.len() == plan.current.len()
                && active
                    .iter()
                    .all(|m| plan.current.get(&m.file) == Some(&m.sha1)),
            "崩溃后启用的模组已改变，请重新检查。"
        );
        active.retain(|m| plan.keep.contains_key(&m.file));
    } else {
        ensure!(active.len() >= 2, "二分排错至少需要两个已启用的模组。");
    }
    // 复制所需容量只包含活动模组及组件清单，原实例中大型存档不计入本轮开销。
    let metadata = packs::open_local(&item.path.join("mmc-pack.json"))?
        .metadata()?
        .len();
    let bytes = active
        .iter()
        .fold(metadata, |sum, m| sum.saturating_add(m.size));
    let parent = folders::ensure_instances(root)?;
    io::space::require(&parent, bytes)?;
    let source = item.game_dir();
    let _game = identify_directory(&source)?;
    let _mods = identify_directory(&source.join("mods"))?;
    let temp = Builder::new().prefix(".ko-test-").tempdir_in(&parent)?;
    let stage = temp.path().join("instance");
    let dest = stage.join(item.game_folder).join("mods");
    fs::create_dir_all(&dest)?;
    // MMC 组件清单决定游戏版本和加载器，启动所需的其余运行记录由首次启动流程准备。
    stream(
        &item.path.join("mmc-pack.json"),
        Some(&stage.join("mmc-pack.json")),
        job,
    )?;
    mmc::save_instance(&stage.join("instance.cfg"), None, name)?;
    crate::library::identity::renew(&stage)?;
    for (i, m) in active.iter().enumerate() {
        job.progress(crate::locale::tr("复制测试模组"), i, active.len());
        let path = source.join("mods").join(&m.file);
        let target = dest.join(&m.file);
        let digest = stream_checked(&path, Some(&target), Some(&m.sha1), job)?;
        ensure!(
            stream(&target, None, job)? == digest,
            "测试模组写入后校验失败。"
        );
    }
    // 发布之前再次核对来源与新目录，原实例没有任何写入步骤。
    Instance::load(stage.clone())?;
    verify(root, item)?;
    publish_directory(&parent, &stage, name, job)
}

#[test]
fn stable_snapshot_checks_real_enabled_mods() -> Result<()> {
    // 不启动游戏；在临时实例中模拟同一轮正常退出记录和退出时的真实文件。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let instance = root.join("instances/demo");
    let mods = instance.join(".minecraft/mods");
    fs::create_dir_all(&mods)?;
    let item = stage_mmc(&instance, "demo", &component_index("1.20.1", "", "")?)?;
    fs::write(instance.join(GOOD_RUN), b"session")?;
    fs::write(mods.join("a.jar"), b"old")?;
    fs::write(mods.join("b.jar.disabled"), b"disabled")?;
    let stable = StableRun {
        digest: hex::encode(Sha256::digest(b"session")),
        enabled: BTreeMap::from([("a.jar".to_owned(), hex::encode(sha1::Sha1::digest(b"old")))]),
    };
    let job = Job::new(&egui::Context::default(), "核验正常退出记录");
    let snapshot = || entry(&save_reason(root, &item, "游戏退出后", &job)?);
    let clean = snapshot()?;
    stable.verify(&clean, &job)?;

    // 清单没有变化但快照内的同名文件被改写时，不能再将该快照推荐为稳定版本。
    fs::write(clean.path.join("instance/.minecraft/mods/a.jar"), b"new")?;
    assert!(stable.verify(&clean, &job).is_err());
    // 游戏期间安装的新模组会被正常备份，但它并未在这一轮实际运行，不能借用旧记录。
    fs::write(mods.join("extra.jar"), b"extra")?;
    assert!(stable.verify(&snapshot()?, &job).is_err());
    Ok(())
}

#[cfg(test)]
#[test]
fn isolated_test_requires_complete_original_set() {
    let old = BTreeMap::from([("a.jar".into(), "1".into())]);
    let mut now = old.clone();
    assert!(StableTest::new(&old, &now).is_none());
    now.insert("b.jar".into(), "2".into());
    assert_eq!(StableTest::new(&old, &now).unwrap().excluded(), 1);
    now.insert("a.jar".into(), "3".into());
    assert!(StableTest::new(&old, &now).is_none());
    now.remove("a.jar");
    assert!(StableTest::new(&old, &now).is_none());
}
