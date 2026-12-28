//! 实例交互、创建方式、控制台与更新周期的本机偏好。
use super::*;

/// 询问只针对当前一次重命名，另外两种模式不会重复询问。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum RenameMode {
    Ask,
    Folder,
    Display,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Behavior {
    pub rename: RenameMode,
    pub double_click_edit: bool,
    pub menu_bar: bool,
    pub prepare_games: bool,
    pub prepare_packs: bool,
    pub console_lines: usize,
    pub stop_at_limit: bool,
    pub update_hours: u32,
}

impl Default for Behavior {
    fn default() -> Self {
        // 沿用现有操作和创建时机。自动检查仍需用户开启，周期采用参考界面的 24 小时。
        Self {
            rename: RenameMode::Folder,
            double_click_edit: false,
            menu_bar: false,
            prepare_games: true,
            prepare_packs: false,
            console_lines: 3_000,
            stop_at_limit: false,
            update_hours: 24,
        }
    }
}

impl Behavior {
    pub(crate) fn validate(&self) -> Result<()> {
        // 手动修改配置也不能取消日志内存限制或产生零间隔轮询。
        ensure!(
            (1..=1_000_000).contains(&self.console_lines),
            "日志行数上限应在 1 至 1000000 之间。"
        );
        ensure!(
            (1..=8760).contains(&self.update_hours),
            "检查更新的间隔应在 1 至 8760 小时之间。"
        );
        Ok(())
    }
}

impl Library {
    pub(crate) fn behavior(&self) -> Behavior {
        self.config.behavior
    }

    pub(crate) fn set_behavior(&mut self, value: Behavior) -> Result<()> {
        value.validate()?;
        self.edit(|config| config.behavior = value)
    }

    pub(crate) fn mod_preferences(&self) -> &packs::preferences::Preferences {
        &self.config.mod_preferences
    }

    pub(crate) fn set_mod_preferences(
        &mut self,
        value: packs::preferences::Preferences,
    ) -> Result<()> {
        self.edit(|config| config.mod_preferences = value)
    }

    /// 仅修改 MMC 显示名。重新校验目录身份和原始配置，保留目录键、历史与快捷方式。
    pub(crate) fn rename_display(&mut self, item: &Instance, name: &str) -> Result<String> {
        Instance::validate_name(name)?;
        {
            let _guard = item.cover_guard()?;
            ensure!(
                item.read_target(&self.root)? == *item,
                "实例已变化，请重新选择。"
            );
            let path = item.path.join("instance.cfg");
            let original = io::read_limited(&path, 256 * 1024)?;
            mmc::save_instance(&path, Some(&original), name.trim())?;
        }
        self.scan()?;
        Ok(item.id.clone())
    }
}

/// 延迟创建时仅发布标准组件索引，不生成假的运行记录。首启与手动修复走同一套准备逻辑。
pub(crate) fn publish_deferred(
    root: &Path,
    mc: &str,
    name: &str,
    loader: Option<&LoaderSelection>,
    job: &Job,
) -> Result<String> {
    job.check()?;
    let default = format!("Minecraft {mc}");
    let title = Instance::creation_name(name, &default)?;
    let (kind, build) = loader.map_or(("", ""), |selected| {
        (selected.kind.id(), selected.version.as_str())
    });
    let document = component_index(mc, kind, build)?;
    let folder = folders::ensure_instances(root)?;
    let staging = tempfile::Builder::new()
        .prefix(".ko-game-")
        .tempdir_in(&folder)?;
    let stage = staging.path().join("instance");
    let game = stage.join(".minecraft");
    fs::create_dir_all(&game)?;
    folders::apply_template(root, &game, job)?;
    if loader.is_some() {
        fs::create_dir_all(game.join("mods"))?;
    }
    let optifine = game::optifine::prepare(&stage, mc, loader, job)?;
    game::optifine::publish(optifine, &game, || Ok(()))?;
    // 临时目录中回读 MMC 清单，校验完成再一次性发布，取消不会留下半成品。
    stage_mmc(&stage, title, &document)?;
    publish_directory(&folder, &stage, title, job)
}

#[test]
fn deferred_creation_and_preferences() -> Result<()> {
    // 只使用临时便携库，覆盖延迟创建、只改显示名及重开后保留设置的链路。
    let temp = tempfile::tempdir()?;
    let mut lib = Library::open_portable(temp.path())?;
    let ctx = egui::Context::default();
    let value = Behavior {
        prepare_games: false,
        rename: RenameMode::Display,
        console_lines: 2,
        stop_at_limit: true,
        ..Behavior::default()
    };
    lib.set_behavior(value)?;
    let id = publish_deferred(&lib.root, "1.21.1", "原目录", None, &Job::new(&ctx, "创建"))?;
    lib.scan()?;
    let item = lib.instances[0].clone();
    assert!(item.needs_preparation()?);
    assert_eq!(lib.rename_display(&item, "新名称")?, id);
    drop(lib);
    let lib = Library::open_portable(temp.path())?;
    assert_eq!(lib.behavior(), value);
    assert_eq!(lib.instances[0].path, item.path);
    assert_eq!(lib.instances[0].name, "新名称");

    // 停止记录后保留最初两行，清空后可以继续接收新输出。
    let console = game::Console::configured(lib.behavior());
    console.push(
        "甲
乙
丙",
        false,
    );
    assert_eq!(console.lines().len(), 2);
    assert_eq!(&*console.lines()[0].2, "甲");
    console.clear();
    console.push("丁", false);
    assert_eq!(&*console.lines()[0].2, "丁");
    Ok(())
}
