//! 二分排错采用白名单建库，避免普通复制把存档、账号偏好、服务器列表和日志带入测试实例。
use super::*;

pub(crate) fn duplicate_test(
    root: &Path,
    item: &Instance,
    name: &str,
    job: &Job,
) -> Result<String> {
    Instance::validate_name(name)?;
    let _guard = item.cover_guard()?;
    verify(root, item)?;
    // 从本机受校验的模组快照读取真实文件名，禁用文件不参与排错，也不复制到新目录。
    let items = packs::managed::scan(root, &item.target(), job)?;
    let active: Vec<_> = items.iter().filter(|m| m.enabled).collect();
    ensure!(active.len() >= 2, "二分排错至少需要两个已启用的模组。");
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
        let digest = stream(&path, Some(&target), job)?;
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
