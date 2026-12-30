//! 选择单个世界同步。两端都以内容摘要预览，冲突只能另存副本，绝不覆盖已有世界。
pub(crate) mod automatic;
mod endpoint;
use super::*;
use reqwest::{StatusCode, header::IF_NONE_MATCH};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
};
use tempfile::{NamedTempFile, TempDir};
use url::Url;
use zip::{ZipWriter, write::SimpleFileOptions};

const MAX: u64 = 64 << 30;
type Index = BTreeMap<String, (u64, [u8; 32])>;
#[derive(Default)]
pub(super) struct Panel {
    instance: String,
    world: String,
    dav: bool,
    folder: Option<PathBuf>,
    url: String,
    user: String,
    password: String,
    task: Option<Task<State>>,
    preview: Option<Plan>,
    notice: String,
    visible: bool,
    // 订阅列表只读本机登记，系统凭据不回填界面，也不写入 JSON。
    rules: Option<(usize, automatic::Rules)>,
}
enum State {
    Compared(Plan),
    Complete(String),
}
struct Plan {
    item: Instance,
    name: String,
    // 世界名可以被另一个存档复用。跨帧只保留物理目录身份，不锁住预览中的世界。
    directory: Option<library::DirectoryId>,
    source: Endpoint,
    local: Index,
    remote: Index,
    diff: Vec<(String, u64)>,
    staged: Option<TempDir>,
    tag: Option<String>,
    subscription: Option<automatic::Rule>,
}
// 凭据随本次预览移动。仅明确启用自动同步时才交给系统密钥环，绝不写入日志或界面设置。
enum Endpoint {
    Disk(PathBuf),
    Dav {
        url: Url,
        user: String,
        password: String,
    },
}
/// 一个读取循环同时用于预览和实际压缩，确保上传文件内容与确认时完全相同。
fn index(path: &Path, mut zip: Option<&mut ZipWriter<&mut File>>, job: &Job) -> Result<Index> {
    let mut rows = Index::new();
    let mut bytes = 0u64;
    saves::archive::visit(path, job, |name, reader, len| {
        bytes = bytes.saturating_add(len);
        ensure!(bytes <= MAX, "存档超过 64 GiB。");
        if let Some(out) = zip.as_deref_mut() {
            // 接收端要求归档中只有一个世界入口，发布端必须遵守同一约束。
            ensure!(saves::archive::level_prefix(name).is_none_or(str::is_empty),
                "存档中包含其他世界的 level.dat，不能生成可恢复的同步包。");
            out.start_file(
                name,
                SimpleFileOptions::default().large_file(len >= u32::MAX as u64),
            )?;
        }
        let mut digest = Sha256::new();
        let mut buffer = [0; 65536];
        let mut done = 0;
        loop {
            job.check()?;
            let n = reader.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            done += n as u64;
            ensure!(done <= len, "存档文件已变化。");
            digest.update(&buffer[..n]);
            if let Some(out) = zip.as_deref_mut() {
                out.write_all(&buffer[..n])?;
            }
        }
        ensure!(done == len, "存档文件长度已变化。");
        rows.insert(name.to_owned(), (len, digest.finalize().into()));
        Ok(())
    })?;
    Ok(rows)
}
fn local(item: &Instance, name: &str, job: &Job) -> Result<Index> {
    let path = game::checked_path(&item.game_dir(), &format!("saves/{name}"), true)?;
    if !path.try_exists()? {
        return Ok(Index::new());
    }
    saves::validate_world(&path)?;
    index(&path, None, job)
}
fn world_directory(item: &Instance, name: &str) -> Result<Option<library::DirectoryId>> {
    let path = game::checked_path(&item.game_dir(), &format!("saves/{name}"), true)?;
    if !saves::exists(&path, true)? {
        return Ok(None);
    }
    Ok(Some(identify_directory(&path)?.1))
}

fn compare(item: Instance, name: String, source: Endpoint, job: &Job) -> Result<State> {
    let _guard = saves::guard(&item)?;
    let directory = world_directory(&item, &name)?;
    let here = local(&item, &name, job)?;
    let (staged, tag) = source.fetch(&item, job)?;
    let remote = if let Some(stage) = &staged {
        index(stage.path(), None, job)?
    } else {
        Index::new()
    };
    ensure!(
        !here.is_empty() || !remote.is_empty(),
        "两端都没有找到这个世界。"
    );
    let mut diff = vec![];
    for (path, row) in &here {
        if remote.get(path) != Some(row) {
            let side = if remote.contains_key(path) {
                t("冲突", "Conflict")
            } else {
                t("本机", "Local")
            };
            diff.push((format!("{side}  {path}"), row.0));
        }
    }
    for (path, (len, _)) in &remote {
        if !here.contains_key(path) {
            diff.push((format!("{}  {path}", t("对端", "Remote")), *len));
        }
    }
    // 下载对端世界可能耗时较长。目录换代即丢弃预览，不把新世界绑定到上一个世界的授权。
    ensure!(world_directory(&item, &name)? == directory, "比较期间世界已被替换。");
    Ok(State::Compared(Plan {
        item,
        name,
        directory,
        source,
        local: here,
        remote,
        diff,
        staged,
        tag,
        subscription: None,
    }))
}
fn execute(plan: Plan, push: bool, job: &Job) -> Result<State> {
    let _guard = saves::guard(&plan.item)?;
    ensure!(world_directory(&plan.item, &plan.name)? == plan.directory, "世界目录已变化，请重新对比。");
    let outcome = if push {
        let parent = match &plan.source {
            Endpoint::Disk(path) => path.parent().context("同步目录无效。")?,
            _ => &plan.item.path,
        };
        let _parent = identify_directory(parent)?;
        let world =
            game::checked_path(&plan.item.game_dir(), &format!("saves/{}", plan.name), true)?;
        let (_world, identity) = identify_directory(&world)?;
        ensure!(Some(identity) == plan.directory, "世界目录已变化，请重新对比。");
        let session = saves::ServerSession::open(&world)?;
        ensure!(
            !parent.canonicalize()?.starts_with(world.canonicalize()?),
            "同步目录不能位于世界内部。"
        );
        io::space::require(parent, plan.local.values().map(|v| v.0).sum())?;
        let mut file = NamedTempFile::new_in(parent)?;
        let mut zip = ZipWriter::new(file.as_file_mut());
        ensure!(
            index(&world, Some(&mut zip), job)? == plan.local,
            "本机存档已变化，请重新预览。"
        );
        zip.finish()?;
        // 仅当压缩期间世界未被打开或置换，才将已核对的副本交给本地目录或 WebDAV。
        session.check(&world)?;
        ensure!(identify_directory(&world)?.1 == identity, "打包期间世界已被替换。");
        plan.source.send(file, !plan.remote.is_empty(), job)?
    } else {
        let stage = plan.staged.context("缺少可下载的世界。")?;
        ensure!(
            index(stage.path(), None, job)? == plan.remote
                && local(&plan.item, &plan.name, job)? == plan.local,
            "世界已变化，请重新预览。"
        );
        // 下载发布使用预览时的只读快照。同名存档自动编号，原目录和内部玩家进度保持不变。
        job.commit()?;
        saves::archive::Transfer::Import(stage, plan.name).finish(&plan.item)?
    };
    Ok(State::Complete(outcome))
}

impl Panel {
    pub(super) fn active(&self, id: &str) -> bool {
        self.task.is_some() && self.instance == id
    }
    pub(super) fn job(&self) -> Option<&Job> {
        self.task.as_ref().map(|t| &t.job)
    }
    // 离开同步页时释放草稿和未确认的临时副本。已确认的上传仍由原任务负责收尾。
    pub(super) fn finish_frame(&mut self) {
        if !std::mem::take(&mut self.visible) {
            self.user = String::new();
            self.password = String::new();
            if let Some(plan) = self.preview.take() {
                // 临时世界可能包含数万文件，交给工作线程释放，避免阻塞主窗口。
                std::thread::spawn(move || drop(plan));
            }
        }
    }
    pub(super) fn poll(&mut self) -> Result<()> {
        if let Some(result) = Task::take(&mut self.task) {
            self.rules = None;
            match result? {
                State::Compared(plan) => self.preview = Some(plan),
                State::Complete(msg) => self.notice = msg,
            }
        }
        Ok(())
    }
    fn endpoint(&mut self) -> Result<Endpoint> {
        if !self.dav {
            let folder = self.folder.as_ref().context("请选择同步目录。")?;
            return Ok(Endpoint::Disk(folder.join(format!("{}.zip", self.world))));
        }
        // 用户名和密码必须走单独字段，拒绝 URL 查询、片段或内嵌凭据，错误不附带请求详情。
        let url = automatic::checked_url(&self.url, &self.user, &self.password)?;
        Ok(Endpoint::Dav {
            url,
            user: std::mem::take(&mut self.user),
            password: std::mem::take(&mut self.password),
        })
    }
    pub(super) fn show(&mut self, ui: &mut Ui, lib: &Library, busy: bool) -> Result<()> {
        // 实例在工具台关闭期间可能休眠，旧选择和比较结果不能继续用于同步。
        if lib.instance(&self.instance).is_some_and(Instance::sleeping) {
            self.instance.clear();
            self.world.clear();
            self.preview = None;
        }
        self.visible = true;
        if let Some(task) = &self.task {
            working(ui, task);
            return Ok(());
        }
        if !self.notice.is_empty() {
            clipped(ui, &self.notice);
        }
        if let Some(plan) = &self.preview {
            let mut direction = None;
            let mut enable = false;
            let label = format!("{}   /   {}", plan.item.label(), plan.name);
            let mut cancel = false;
            ui.horizontal(|ui| {
                cancel = icon(ui, "back", t("取消预览", "Cancel preview")).clicked();
                clipped(ui, &label);
            });
            // 明确标出本次操作使用的目录或目的主机，避免切换端点后误传。
            match &plan.source {
                Endpoint::Disk(path) => clipped(ui, &path.display().to_string()),
                Endpoint::Dav { url, .. } => clipped(ui, url.as_str()),
            }
            let describe = |rows: &Index| {
                format!(
                    "{} {} · {}",
                    rows.len(),
                    t("个文件", "files"),
                    size(rows.values().map(|v| v.0).sum())
                )
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(t("本机", "Local"));
                ui.strong(describe(&plan.local));
                ui.label(t("对端", "Remote"));
                ui.strong(describe(&plan.remote));
            });
            if plan.diff.is_empty() {
                ui.colored_label(MINT, t("内容一致", "Already in sync"));
            }
            if matches!(plan.source, Endpoint::Dav { .. }) && !plan.local.is_empty()
                && (plan.remote.is_empty() || plan.local == plan.remote) {
                let eligible = plan.remote.is_empty() || plan.tag.is_some();
                let action = if plan.subscription.is_some() {
                    t("以本次对比重新授权", "Use this sync baseline")
                } else {
                    t("开启自动同步", "Enable auto sync")
                };
                ui.add_enabled_ui(!busy && eligible && lib.instance(&plan.item.id) == Some(&plan.item), |ui| {
                    enable = button(ui, "update", action, false).clicked();
                });
                hint(ui, if eligible {
                    t("仅此世界。启动前检查，正常退出后上传；地址与登录信息保存到系统密钥环。",
                        "Check before play and upload after a normal exit. Store this world's URL and login in the system keyring.")
                } else {
                    t("对端缺少强 ETag 或 ZIP 包含额外文件，仅可手动另存。",
                        "Missing strong ETag or extra files in ZIP. Only manual copies are safe.")
                });
            }
            if !plan.diff.is_empty() {
                let conflict = !plan.local.is_empty() && !plan.remote.is_empty();
                if conflict {
                    ui.colored_label(
                        AMBER,
                        t(
                            "两端内容不同。请选择另存方向，双方原件均保留。",
                            "Worlds differ. Choose where to save a copy. Both originals are kept.",
                        ),
                    );
                }
                ui.add_enabled_ui(
                    !busy && lib.instance(&plan.item.id) == Some(&plan.item),
                    |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if !plan.local.is_empty()
                                && button(
                                    ui,
                                    "upload",
                                    if conflict {
                                        t("在对端另存副本", "Copy to remote")
                                    } else {
                                        t("上传世界", "Upload world")
                                    },
                                    true,
                                )
                                .clicked()
                            {
                                direction = Some(true);
                            }
                            if !plan.remote.is_empty()
                                && button(
                                    ui,
                                    "download",
                                    if conflict {
                                        t("在本机另存副本", "Copy to local")
                                    } else {
                                        t("下载世界", "Download world")
                                    },
                                    !conflict,
                                )
                                .clicked()
                            {
                                direction = Some(false);
                            }
                        });
                    },
                );
                files(ui, &plan.diff);
            }
            if enable && let Some(plan) = self.preview.take() {
                let root = lib.root.clone();
                self.task = Some(Task::start(ui.ctx(), t("登记自动同步", "Setting up auto sync"),
                    move |job| automatic::enable(&root, plan, job)));
                return Ok(());
            }
            if cancel {
                if let Some(plan) = self.preview.take() {
                    std::thread::spawn(move || drop(plan));
                }
            }
            if let Some(push) = direction
                && let Some(plan) = self.preview.take()
            {
                self.task = Some(Task::start(
                    ui.ctx(),
                    t("同步世界", "Syncing world"),
                    move |job| execute(plan, push, job),
                ));
            }
            return Ok(());
        }
        if self.subscriptions(ui, lib, busy)? { return Ok(()); }
        ui.horizontal_wrapped(|ui| {
            crate::design::combo("sync-instance")
                .width(192.)
                .truncate()
                .selected_text(
                    lib.instance(&self.instance)
                        .map(Instance::label)
                        .unwrap_or(t("选择实例", "Select instance")),
                )
                .show_ui(ui, |ui| {
                    for item in lib.instances.iter().filter(|item| !item.sleeping()) {
                        if ui
                            .selectable_value(&mut self.instance, item.id.clone(), item.label())
                            .changed()
                        {
                            self.world.clear();
                        }
                    }
                });
            ui.add(
                TextEdit::singleline(&mut self.world)
                    .hint_text(t("世界目录名", "World folder name"))
                    .desired_width(180.),
            );
            if icon(
                ui,
                "folder",
                t("从实例的 saves 选择世界", "Pick a world from saves"),
            )
            .clicked()
                && let Some(item) = lib.instance(&self.instance)
            {
                let base = item.game_dir().join("saves");
                if let Some(path) = rfd::FileDialog::new().set_directory(&base).pick_folder()
                    && path.parent() == Some(&base)
                {
                    self.world = path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            if widgets::choice(
                ui,
                &mut self.dav,
                false,
                t("同步文件夹", "Sync folder"),
                None,
            )
            .clicked()
            {
                self.password.clear();
                self.user.clear();
            }
            widgets::choice(ui, &mut self.dav, true, "WebDAV", None);
            if !self.dav {
                if icon(ui, "folder", t("选择存放 ZIP 的目录", "Choose ZIP folder")).clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_folder()
                {
                    self.folder = Some(path);
                }
                if let Some(path) = &self.folder {
                    clipped(
                        ui,
                        &path
                            .join(format!("{}.zip", self.world))
                            .display()
                            .to_string(),
                    );
                }
            }
        });
        if self.dav {
            ui.add(
                TextEdit::singleline(&mut self.url)
                    .hint_text("https://…/world.zip")
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal_wrapped(|ui| {
                ui.add(TextEdit::singleline(&mut self.user).hint_text(t("用户名", "Username")));
                ui.add(
                    TextEdit::singleline(&mut self.password)
                        .password(true)
                        .hint_text(t("应用密码", "App password")),
                );
            });
            hint(
                ui,
                t(
                    "预览会从指定的 HTTPS 地址读取 ZIP。上传包含玩家数据，请仅使用可信服务。",
                    "Preview reads the ZIP from this HTTPS address. Uploads include player data. Use a trusted service.",
                ),
            );
        }
        if busy {
            hint(
                ui,
                t(
                    "请先关闭游戏并等待文件操作完成。",
                    "Close the game and wait for file operations.",
                ),
            );
        }
        if ui
            .add_enabled_ui(!busy, |ui| {
                button(ui, "inspect", t("对比存档", "Compare worlds"), true)
            })
            .inner
            .clicked()
        {
            let item = lib
                .instance(&self.instance)
                .context("请选择实例。")?
                .clone();
            ensure!(
                packs::safe_relative(&self.world) && !self.world.contains('/'),
                "请填写单个世界目录名。"
            );
            let source = self.endpoint()?;
            let name = self.world.clone();
            self.notice.clear();
            self.task = Some(Task::start(
                ui.ctx(),
                t("比较世界文件", "Comparing world files"),
                move |job| compare(item, name, source, job),
            ));
        }
        Ok(())
    }
}

#[test]
fn studio_sync_keeps_both_worlds() -> Result<()> {
    // 以本地 ZIP 模拟另一台设备，确认原件不变、并发创建不会抢占，且 session.lock 不会进入副本。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let ctx = Context::default();
    let job = || Job::new(&ctx, "检查同步");
    let instance = root.join("instances/client");
    let world = instance.join(".minecraft/saves/One");
    fs::create_dir_all(&world)?;
    let level = b"\x0a\0\0\x0a\0\x04Data\x08\0\x09LevelName\0\x05Earth\0\0";
    fs::write(world.join("level.dat"), level)?;
    fs::write(world.join("session.lock"), b"lock")?;
    let item = library::stage_mmc(
        &instance,
        "client",
        &library::component_index("1.21.1", "", "")?,
    )?;
    let path = root.join("One.zip");
    let diff = || -> Result<Plan> {
        let State::Compared(plan) = compare(
            item.clone(),
            "One".into(),
            Endpoint::Disk(path.clone()),
            &job(),
        )?
        else {
            unreachable!()
        };
        Ok(plan)
    };
    let old = diff()?;
    // 内容完全相同的另一个世界也不能继承旧预览的上传权。
    let stale = diff()?;
    let original = instance.join(".minecraft/saves/Original");
    fs::rename(&world, &original)?;
    fs::create_dir(&world)?;
    fs::write(world.join("level.dat"), level)?;
    assert!(execute(stale, true, &job()).is_err());
    fs::rename(&world, instance.join(".minecraft/saves/Other"))?;
    fs::rename(&original, &world)?;
    execute(diff()?, true, &job())?;
    assert!(execute(old, true, &job()).is_err());
    assert!(diff()?.diff.is_empty());
    fs::write(world.join("local-only.dat"), b"local")?;
    let plan = diff()?;
    assert_eq!(plan.diff.len(), 1);
    execute(plan, false, &job())?;
    assert!(world.join("local-only.dat").exists());
    let copy = instance.join(".minecraft/saves/One (2)");
    assert_eq!(fs::read(copy.join("level.dat"))?, level);
    assert!(!copy.join("session.lock").exists());
    // 同一个 ZIP 即使能手动提取世界，含有世界目录外的附加文件时也不能授权覆盖。
    let mut extras = NamedTempFile::new_in(root)?;
    let mut zip = ZipWriter::new(extras.as_file_mut());
    zip.start_file("One/level.dat", SimpleFileOptions::default())?;
    zip.write_all(level)?;
    zip.start_file("notes.txt", SimpleFileOptions::default())?;
    zip.write_all(b"private notes")?;
    zip.finish()?;
    let stage = tempfile::tempdir_in(root)?;
    assert!(!saves::archive::extract(extras.path(), stage.path(), &job())?);
    // 禁止发布一个下载端无法辨认的多世界压缩包。
    fs::create_dir(world.join("backup"))?;
    fs::write(world.join("backup/level.dat"), level)?;
    let mut dest = NamedTempFile::new_in(root)?;
    let mut zip = ZipWriter::new(dest.as_file_mut());
    assert!(index(&world, Some(&mut zip), &job()).is_err());
    Ok(())
}
