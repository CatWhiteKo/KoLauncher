//! 排错副本采用白名单建库，避免普通复制把存档、账号偏好、服务器列表和日志带入测试实例。
use super::*;

/// 只比较扫描结果，文件路径仍必须从磁盘重新枚举。旧记录不能要求启用已禁用的文件。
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
