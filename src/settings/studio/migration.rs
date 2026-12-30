//! 只读扫描其他启动器。一律从声明式组件新建实例，不复制启动器设置、账号、启动参数或命令脚本。
use super::*;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

#[derive(Default)]
pub(super) struct Panel {
    source: usize,
    candidates: Vec<Candidate>,
    plan: Option<Plan>,
    task: Option<Task<Output>>,
    created: String,
}
enum Output {
    List(Vec<Candidate>),
    Preview(Plan),
    Created(String),
    Cancelled,
}
#[derive(Clone, Default)]
struct Candidate {
    name: String,
    path: PathBuf,
    mc: String,
    loader: String,
    version: String,
}
struct Plan {
    item: Candidate,
    rows: Vec<(String, u64)>,
    hashes: Vec<[u8; 32]>,
    bytes: u64,
    free: u64,
    identity: library::DirectoryId,
}

/// 旧版 Modrinth 有 profile.json，新版实例的组件信息可能只在启动器数据库里，允许按已知信息手动核对。
fn read_profile(path: &Path, source: usize) -> Result<Candidate> {
    let name = path
        .file_name()
        .context("请选择实例目录。")?
        .to_string_lossy()
        .into_owned();
    let mut item = Candidate {
        path: path.to_owned(),
        name: name.clone(),
        ..Default::default()
    };
    let file = match source {
        3 => "profile.json".to_owned(),
        4 => "minecraftinstance.json".to_owned(),
        _ => format!("{name}.json"),
    };
    let metadata = game::checked_path(path, &file, false)?;
    if metadata.try_exists()? {
        let doc = io::read_json(&metadata)?;
        let field = |key: &str| doc[key].as_str().unwrap_or("").to_owned();
        match source {
            3 => {
                let meta = doc.get("metadata").unwrap_or(&doc);
                item.mc = meta["game_version"].as_str().unwrap_or_default().to_owned();
                item.loader = meta["loader"]
                    .as_str()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                item.version = meta["loader_version"]["id"]
                    .as_str()
                    .or_else(|| meta["loader_version"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                if item.loader == "vanilla" {
                    item.loader.clear();
                    item.version.clear();
                }
            }
            4 => {
                item.mc = field("gameVersion");
                if let Some(name) = doc["baseModLoader"]["name"].as_str()
                    && let Some((loader, version)) = name.split_once('-')
                {
                    item.loader = loader.to_ascii_lowercase();
                    item.version = version.to_owned();
                }
            }
            _ => {
                // 官方、PCL、HMCL 都使用版本目录。只读取游戏标识、继承目标及加载器 Maven 坐标。
                item.mc = field("inheritsFrom");
                if item.mc.is_empty() {
                    item.mc = field("clientVersion");
                }
                if item.mc.is_empty() {
                    item.mc = field("id");
                }
                for dep in doc["libraries"].as_array().into_iter().flatten() {
                    let coordinate = dep["name"].as_str().unwrap_or_default();
                    for (prefix, loader) in [
                        ("net.fabricmc:fabric-loader:", "fabric"),
                        ("org.quiltmc:quilt-loader:", "quilt"),
                        ("net.minecraftforge:forge:", "forge"),
                        ("net.neoforged:neoforge:", "neoforge"),
                    ] {
                        if let Some(v) = coordinate.strip_prefix(prefix) {
                            item.loader = loader.to_owned();
                            let version = v.split(':').next().unwrap_or_default();
                            item.version = if loader == "forge" {
                                version
                                    .split_once('-')
                                    .map(|(mc, v)| {
                                        item.mc = mc.to_owned();
                                        v
                                    })
                                    .unwrap_or(version)
                            } else {
                                version
                            }
                            .to_owned();
                        }
                    }
                }
            }
        }
    }
    if source == 3 && saves::exists(&path.join(".minecraft"), true)? {
        item.path = path.join(".minecraft");
    }
    Ok(item)
}
const GROUPS: [&str; 6] = [
    "mods",
    "resourcepacks",
    "shaderpacks",
    "saves",
    "screenshots",
    "texturepacks",
];
fn has_data(path: &Path) -> bool {
    GROUPS.iter().any(|key| path.join(key).is_dir()) || path.join("options.txt").is_file()
}
fn discover(base: &Path, source: usize, job: &Job) -> Result<Vec<Candidate>> {
    let _guard = identify_directory(base)?;
    let child = match source {
        3 => "profiles",
        4 => "Instances",
        _ => "versions",
    };
    let folder = base.join(child);
    let mut list = Vec::new();
    let direct = has_data(base)
        || ["profile.json", "minecraftinstance.json"]
            .iter()
            .any(|name| base.join(name).is_file())
        || base.file_name().is_some_and(|name| {
            base.join(format!("{}.json", name.to_string_lossy()))
                .is_file()
        });
    if !saves::exists(&folder, true)? && direct {
        return Ok(vec![read_profile(base, source)?]);
    }
    let root = if folder.is_dir() {
        folder.as_path()
    } else {
        base
    };
    let _guard = identify_directory(root)?;
    for child in fs::read_dir(root)? {
        job.check()?;
        let path = child?.path();
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_dir() || !io::regular(&meta) {
            continue;
        }
        let id = path
            .file_name()
            .context("无法读取目录名称。")?
            .to_string_lossy();
        if source <= 2 && !path.join(format!("{id}.json")).is_file() && !has_data(&path) {
            continue;
        }
        if source >= 3
            && !has_data(&path)
            && !path.join(".minecraft").is_dir()
            && !path.join("profile.json").is_file()
            && !path.join("minecraftinstance.json").is_file()
        {
            continue;
        }
        let item = read_profile(&path, source)?;
        // 共享目录和版本隔离目录同时存在时，分别列出，避免悄悄合并来自两个游戏目录的世界。
        if source <= 2 && root != base && has_data(base) {
            let mut shared = item.clone();
            shared.path = base.to_owned();
            list.push(shared);
            if !has_data(&path) {
                continue;
            }
        }
        list.push(item);
    }
    if list.is_empty() && direct {
        list.push(read_profile(base, source)?);
    }
    ensure!(
        !list.is_empty(),
        "未找到实例，请直接选择包含版本文件或游戏内容的目录。"
    );
    list.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(list)
}

/// 不读取来源启动器的登录文件，配置与脚本目录不在允许清单中。模组需要玩家信任后才导入。
fn allowed(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == "options.txt" {
        return true;
    }
    let Some((group, tail)) = lower.split_once('/') else {
        return false;
    };
    if [
        ".exe", ".cmd", ".bat", ".ps1", ".sh", ".vbs", ".dll", ".lnk", ".url", ".com",
    ]
    .iter()
    .any(|s| lower.ends_with(s))
        || tail.split('/').any(|p| {
            matches!(
                p,
                "launcher_profiles.json"
                    | "accounts.json"
                    | "launcher_accounts.json"
                    | "session.lock"
                    | "instance.cfg"
                    | ".kolauncher-id"
            )
        })
    {
        return false;
    }
    match group {
        "mods" => tail.ends_with(".jar") || tail.ends_with(".jar.disabled"),
        "screenshots" => tail.ends_with(".png"),
        "saves" | "resourcepacks" | "texturepacks" | "shaderpacks" => true,
        _ => false,
    }
}
fn digest(path: &Path, bytes: u64, mut target: impl Write, job: &Job) -> Result<[u8; 32]> {
    let mut input = File::open(path)?;
    let mut hash = Sha256::new();
    let mut done = 0;
    let mut block = [0u8; 65536];
    loop {
        job.check()?;
        let n = input.read(&mut block)?;
        if n == 0 {
            break;
        }
        done += n as u64;
        ensure!(done <= bytes, "来源文件已变化。");
        hash.update(&block[..n]);
        target.write_all(&block[..n])?;
    }
    ensure!(done == bytes, "来源文件长度变化，请重新预览。");
    Ok(hash.finalize().into())
}
fn preview(item: Candidate, root: &Path, job: &Job) -> Result<Plan> {
    let (_handle, identity) = identify_directory(&item.path)?;
    let mut rows = vec![];
    let mut hashes = vec![];
    let mut bytes = 0_u64;
    for group in GROUPS.into_iter().chain(["options.txt"]) {
        let dir = item.path.join(group);
        if !saves::exists(&dir, group != "options.txt")? {
            continue;
        }
        for entry in walkdir::WalkDir::new(&dir).follow_root_links(false) {
            job.check()?;
            let entry = entry?;
            let path = entry.path();
            let meta = fs::symlink_metadata(path)?;
            ensure!(
                io::regular(&meta) && (meta.is_dir() || meta.is_file()),
                "来源包含链接或特殊文件。"
            );
            if meta.is_dir() {
                continue;
            }
            let relative = path
                .strip_prefix(&item.path)?
                .to_str()
                .context("来源包含非 UTF-8 文件名。")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            if !allowed(&relative) {
                continue;
            }
            ensure!(
                packs::safe_relative(&relative) && rows.len() < 300000,
                "文件名无效或文件数量过多。"
            );
            bytes = bytes.checked_add(meta.len()).context("来源容量异常。")?;
            hashes.push(digest(path, meta.len(), std::io::sink(), job)?);
            rows.push((relative, meta.len()));
        }
    }
    Ok(Plan {
        item,
        rows,
        hashes,
        bytes,
        // 跨卷实例库以实际发布目录所在卷的空间作为预览依据。
        free: io::space::available(&library::folders::instances(root))?,
        identity,
    })
}
fn publish(plan: Plan, root: &Path, job: &Job) -> Result<String> {
    let item = &plan.item;
    let (_handle, id) = identify_directory(&item.path)?;
    ensure!(id == plan.identity, "来源目录已改变，请重新预览。");
    let index = library::component_index(&item.mc, &item.loader, &item.version)?;
    Instance::validate_name(&item.name)?;
    let folder = library::folders::ensure_instances(root)?;
    let _guard = identify_directory(&folder)?;
    io::space::require(&folder, plan.bytes)?;
    // 暂存顶层无实例索引。逐文件核对预览摘要后才建立全新的 MMC 身份。
    let work = tempfile::tempdir_in(&folder)?;
    let stage = work.path().join("instance");
    let game_dir = stage.join(".minecraft");
    fs::create_dir_all(&game_dir)?;
    for (i, (relative, len)) in plan.rows.iter().enumerate() {
        job.progress(t("迁移实例", "Migrating"), i, plan.rows.len());
        let input = game::checked_path(&item.path, relative, false)?;
        let out = game_dir.join(relative);
        fs::create_dir_all(out.parent().context("无效的目标目录。")?)?;
        ensure!(
            digest(&input, *len, File::create_new(out)?, job)? == plan.hashes[i],
            "文件已变化，请重新预览。"
        );
    }
    library::stage_mmc(&stage, &item.name, &index)?;
    library::publish_directory(&folder, &stage, &item.name, job)
}

impl Panel {
    pub(super) fn job(&self) -> Option<&Job> {
        self.task.as_ref().map(|t| &t.job)
    }
    pub(super) fn poll(&mut self) -> Result<bool> {
        if let Some(result) = Task::take(&mut self.task) {
            match result? {
                Output::Cancelled => (),
                Output::List(list) => self.candidates = list,
                Output::Preview(plan) => self.plan = Some(plan),
                Output::Created(name) => {
                    self.created = name;
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
    pub(super) fn show(&mut self, ui: &mut Ui, lib: &Library) -> Result<()> {
        if let Some(task) = &self.task {
            working(ui, task);
            return Ok(());
        }
        ui.horizontal_wrapped(|ui| {
            for (i, name) in [
                "PCL",
                "HMCL",
                t("官方", "Official"),
                "Modrinth",
                "CurseForge",
            ]
            .iter()
            .enumerate()
            {
                if widgets::choice(ui, &mut self.source, i, name, None).changed() {
                    self.candidates.clear();
                    self.plan = None;
                    self.created.clear();
                }
            }
            if icon(
                ui,
                "folder",
                t(
                    "选择实例或启动器数据目录",
                    "Select profile or launcher data folder",
                ),
            )
            .clicked()
            {
                self.plan = None;
                self.created.clear();
                let source = self.source;
                self.task = Some(Task::start(
                    ui.ctx(),
                    t("扫描实例", "Scanning profiles"),
                    move |job| {
                        let Some(folder) = rfd::FileDialog::new().pick_folder() else {
                            return Ok(Output::Cancelled);
                        };
                        Ok(Output::List(discover(&folder, source, job)?))
                    },
                ));
            }
        });
        hint(
            ui,
            t(
                "只复制游戏内容，跳过启动器配置、账号与命令。模组能执行代码，请仅迁移可信实例。",
                "Only game files are copied. Accounts, commands and launcher settings are excluded. Import mods only from trusted profiles.",
            ),
        );
        if !self.created.is_empty() {
            ui.colored_label(
                MINT,
                format!("{}  {}", t("已创建", "Created"), self.created),
            );
        }
        let Some(plan) = &mut self.plan else {
            if self.candidates.is_empty() {
                hint(
                    ui,
                    match self.source {
                        3 => t(
                            "选择 profiles 或单个实例目录。",
                            "Choose profiles or a single profile folder.",
                        ),
                        4 => t(
                            "选择 Instances 或单个整合包目录。",
                            "Choose Instances or a single pack folder.",
                        ),
                        _ => t(
                            "选择 .minecraft、versions 或单个版本目录。",
                            "Choose .minecraft, versions or a single version folder.",
                        ),
                    },
                );
            }
            for (i, item) in self.candidates.iter().enumerate() {
                let area = widgets::slot(ui, 52.);
                let hit = hit(ui, area, i, &item.path.display().to_string());
                row_highlight(ui, hit.id, area, hit.hovered(), HOVER);
                line(
                    ui,
                    rect(area.left() + 8., area.top(), area.width() - 52., 24.),
                    &format!("{}    {} {}", item.name, item.mc, item.loader),
                    15.,
                    true,
                    TEXT,
                    Align::Min,
                );
                widgets::path_line(
                    ui,
                    rect(area.left() + 8., area.top() + 24., area.width() - 52., 24.),
                    &item.path.display().to_string(),
                    13.,
                    MUTED,
                );
                glyph(
                    ui,
                    "forward",
                    centered(area.right_center() - vec2(18., 0.), 18.),
                    MINT,
                );
                if hit.clicked() {
                    let item = item.clone();
                    let root = lib.root.clone();
                    self.created.clear();
                    self.task = Some(Task::start(
                        ui.ctx(),
                        t("计算文件摘要", "Hashing files"),
                        move |job| Ok(Output::Preview(preview(item, &root, job)?)),
                    ));
                }
            }
            return Ok(());
        };
        // 预览中可校正来源缺失的组件信息。不能推断的版本没有回退值。
        let mut back = false;
        let mut create = false;
        ui.horizontal_wrapped(|ui| {
            back = icon(ui, "back", t("返回实例列表", "Back to profiles")).clicked();
            ui.add(
                TextEdit::singleline(&mut plan.item.name)
                    .hint_text(t("新实例名称", "New profile name"))
                    .desired_width(165.),
            );
            ui.label("Minecraft");
            ui.add(
                TextEdit::singleline(&mut plan.item.mc)
                    .hint_text(t("游戏版本", "Version"))
                    .desired_width(91.),
            );
            crate::design::combo("loader")
                .selected_text(if plan.item.loader.is_empty() {
                    t("原版", "Vanilla")
                } else {
                    &plan.item.loader
                })
                .show_ui(ui, |ui| {
                    for key in ["", "fabric", "forge", "neoforge", "quilt", "liteloader"] {
                        if ui
                            .selectable_value(
                                &mut plan.item.loader,
                                key.to_owned(),
                                if key.is_empty() {
                                    t("原版", "Vanilla")
                                } else {
                                    key
                                },
                            )
                            .changed()
                        {
                            plan.item.version.clear();
                        }
                    }
                });
            if !plan.item.loader.is_empty() {
                ui.add(
                    TextEdit::singleline(&mut plan.item.version)
                        .desired_width(118.)
                        .hint_text(t("加载器版本", "Loader version")),
                );
            }
        });
        let valid = library::component_index(&plan.item.mc, &plan.item.loader, &plan.item.version)
            .is_ok()
            && Instance::validate_name(&plan.item.name).is_ok();
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "{} {}  ·  {}  ·  {} {}",
                plan.rows.len(),
                t("个文件", "files"),
                size(plan.bytes),
                t("可用", "Free"),
                size(plan.free)
            ));
            ui.add_enabled_ui(valid && plan.bytes <= plan.free, |ui| {
                create = button(ui, "add", t("创建新实例", "Create instance"), true).clicked();
            });
        });
        if !valid {
            hint(
                ui,
                t(
                    "请确认名称、游戏与加载器的精确版本。",
                    "Check the name and exact game and loader versions.",
                ),
            );
        }
        files(ui, &plan.rows);
        if back {
            self.plan = None;
        }
        if create && let Some(plan) = self.plan.take() {
            let root = lib.root.clone();
            self.task = Some(Task::start(
                ui.ctx(),
                t("迁移实例", "Migrating"),
                move |job| Ok(Output::Created(publish(plan, &root, job)?)),
            ));
        }
        Ok(())
    }
}

#[test]
fn studio_migration_isolated_and_activity_pause() -> Result<()> {
    // 只在临时目录合成来源文件，固定覆盖迁移白名单、摘要复核和本机统计总开关。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let ctx = Context::default();
    let job = || Job::new(&ctx, "迁移检查");
    let dir = root.join("versions/Example");
    fs::create_dir_all(dir.join("mods"))?;
    io::write_json(
        &dir.join("Example.json"),
        &serde_json::json!({"inheritsFrom":"1.21.1","libraries":[{"name":"net.fabricmc:fabric-loader:0.16.5"}],"arguments":{"game":["unsafe"]}}),
    )?;
    fs::write(dir.join("launcher_accounts.json"), b"private")?;
    fs::write(dir.join("mods/test.jar"), b"private-test")?;
    let candidate = discover(root, 1, &job())?.pop().unwrap();
    assert_eq!(candidate.loader, "fabric");
    let plan = preview(candidate.clone(), root, &job())?;
    assert_eq!(plan.rows.len(), 1);
    fs::write(dir.join("mods/test.jar"), b"changed-test")?;
    assert!(publish(plan, root, &job()).is_err());
    let id = publish(preview(candidate, root, &job())?, root, &job())?;
    let mut lib = Library::open(root.to_owned())?;
    let item = lib.instance(&id).unwrap().clone();
    assert!(!item.game_dir().join("launcher_accounts.json").exists());
    assert!(!item.path.join("version.json").exists());
    // 暂停统计同时保护时长和性能历史，无窗口样本只算到创建进程。
    let sample = library::activity::LaunchSample {
        version: item.version.clone(), java: 21, stages: [1, 2, 3, 4, 5],
        window: None, game: Default::default(), peak: None, crashed: true,
    };
    lib.record_session(&item, 24, true, Some(sample.clone()))?;
    lib.change_activity(|a| a.paused = true)?;
    lib.record_session(&item, 99, false, Some(sample))?;
    let history = &lib.activity().launches[&item.uuid];
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].total_ms(), 15);
    assert_eq!(lib.play_seconds(&id), 24);
    let stats = lib.activity().days.values().next().unwrap()[&item.uuid][&item.version];
    assert_eq!((stats.starts, stats.crashes), (1, 1));
    Ok(())
}
