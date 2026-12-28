//! 选择单个世界同步。两端都以内容摘要预览，冲突只能另存副本，绝不覆盖已有世界。
use super::*;
use reqwest::{StatusCode, blocking::RequestBuilder, header::IF_NONE_MATCH};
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
}
enum State {
    Compared(Plan),
    Complete(String),
}
struct Plan {
    item: Instance,
    name: String,
    source: Endpoint,
    local: Index,
    remote: Index,
    diff: Vec<(String, u64)>,
    staged: Option<TempDir>,
}
// 凭据只随本次预览移动。没有 Debug、序列化或日志输出，提交后即释放。
enum Endpoint {
    Disk(PathBuf),
    Dav {
        url: Url,
        user: String,
        password: String,
    },
}
impl Endpoint {
    fn request(&self, put: bool, suffix: &str) -> Result<RequestBuilder> {
        let Self::Dav {
            url,
            user,
            password,
        } = self
        else {
            anyhow::bail!("未指定 WebDAV 文件。")
        };
        let mut url = url.clone();
        if !suffix.is_empty() {
            let file = url
                .path()
                .strip_suffix(".zip")
                .context("需要 .zip 地址。")?;
            url.set_path(&format!("{file}{suffix}.zip"));
        }
        // 沿用无重定向策略，凭据只发给明确选择的 HTTPS 主机。
        let client = io::client()?;
        let req = if put {
            client.put(url)
        } else {
            client.get(url)
        }
        .timeout(crate::library::network::bounded(Duration::from_secs(900)));
        Ok(if user.is_empty() {
            req
        } else {
            req.basic_auth(user, Some(password))
        })
    }
    fn fetch(&self, item: &Instance, job: &Job) -> Result<Option<TempDir>> {
        let stage = tempfile::tempdir_in(&item.path)?;
        match self {
            Self::Disk(path) => {
                let _guard = identify_directory(path.parent().context("无效目录。")?)?;
                if !saves::exists(path, false)? {
                    return Ok(None);
                }
                ensure!(path.metadata()?.len() <= MAX, "压缩文件过大。");
                saves::archive::unzip(path, stage.path(), job)?;
            }
            Self::Dav { .. } => {
                let Some(zip) = crate::io::run(job, async {
                    let Self::Dav {
                        url,
                        user,
                        password,
                    } = self
                    else {
                        anyhow::bail!("未指定 WebDAV 文件。")
                    };
                    let client = io::async_client()?;
                    let request = client
                        .get(url.clone())
                        .timeout(crate::library::network::bounded(Duration::from_secs(900)));
                    let request = if user.is_empty() {
                        request
                    } else {
                        request.basic_auth(user, Some(password))
                    };
                    let _slot = crate::packs::game_slot(job).await?;
                    let mut response = request
                        .send()
                        .await
                        .map_err(|_| anyhow::anyhow!("WebDAV 连接失败。"))?;
                    if response.status() == StatusCode::NOT_FOUND {
                        return Ok(None);
                    }
                    ensure!(
                        response.status() == StatusCode::OK
                            && !response
                                .headers()
                                .contains_key(reqwest::header::CONTENT_RANGE),
                        "WebDAV HTTP {}",
                        response.status().as_u16()
                    );
                    let size = response.content_length().filter(|size| *size <= MAX);
                    let mut zip = NamedTempFile::new_in(&item.path)?;
                    let mut received = 0u64;
                    if let Some(size) = size
                        && let Some(parts) = crate::packs::segments::prepare(
                            &client,
                            &response,
                            size,
                            zip.path(),
                            job,
                        )
                        .await?
                    {
                        parts
                            .write(response, &mut zip, size, job, |count| {
                                received += count as u64;
                                job.download_progress("WebDAV", received, size);
                            })
                            .await?;
                        ensure!(
                            received == size && zip.as_file().metadata()?.len() == size,
                            "WebDAV 文件长度不完整。"
                        );
                        return Ok(Some(zip));
                    }
                    ensure!(
                        response.content_length().is_none_or(|length| length <= MAX),
                        "WebDAV 文件过大。"
                    );
                    let total = response.content_length().unwrap_or(0);
                    while let Some(chunk) = response.chunk().await? {
                        job.check()?;
                        received += chunk.len() as u64;
                        ensure!(
                            received <= MAX && (total == 0 || received <= total),
                            "WebDAV 文件过大。"
                        );
                        job.received(chunk.len() as u64)?;
                        zip.write_all(&chunk)?;
                        job.download_progress("WebDAV", received, total);
                    }
                    ensure!(total == 0 || received == total, "WebDAV 下载不完整。");
                    Ok(Some(zip))
                })?
                else {
                    return Ok(None);
                };
                saves::archive::unzip(zip.path(), stage.path(), job)?;
            }
        }
        saves::validate_world(stage.path())?;
        Ok(Some(stage))
    }
    fn send(&self, mut file: NamedTempFile, duplicate: bool, job: &Job) -> Result<String> {
        let suffix = if duplicate {
            format!("-{}", uuid::Uuid::new_v4().simple())
        } else {
            String::new()
        };
        file.as_file_mut().sync_all()?;
        match self {
            Self::Disk(path) => {
                let stem = path
                    .file_stem()
                    .context("目标文件名无效。")?
                    .to_string_lossy();
                let dest = path.with_file_name(format!("{stem}{suffix}.zip"));
                job.commit()?;
                file.persist_noclobber(&dest)
                    .context("目标已存在，请重新预览。")?;
                Ok(dest.display().to_string())
            }
            Self::Dav { .. } => {
                let mut data = file.reopen()?;
                std::io::Seek::rewind(&mut data)?;
                let request = self
                    .request(true, &suffix)?
                    .header(IF_NONE_MATCH, "*")
                    .header("Content-Type", "application/zip")
                    .body(data);
                job.commit()?;
                let status = request
                    .send()
                    .map_err(|_| anyhow::anyhow!("WebDAV 上传失败，请重新预览。"))?
                    .status();
                ensure!(
                    status.is_success(),
                    "WebDAV HTTP {}，请重新预览。",
                    status.as_u16()
                );
                Ok(format!("WebDAV {} {suffix}.zip", t("已上传", "uploaded")))
            }
        }
    }
}
/// 一个读取循环同时用于预览和实际压缩，确保上传文件内容与确认时完全相同。
fn index(path: &Path, mut zip: Option<&mut ZipWriter<&mut File>>, job: &Job) -> Result<Index> {
    let mut rows = Index::new();
    let mut bytes = 0u64;
    saves::archive::visit(path, job, |name, reader, len| {
        bytes = bytes.saturating_add(len);
        ensure!(bytes <= MAX, "存档超过 64 GiB。");
        if let Some(out) = zip.as_deref_mut() {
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
fn compare(item: Instance, name: String, source: Endpoint, job: &Job) -> Result<State> {
    let _guard = saves::guard(&item)?;
    let here = local(&item, &name, job)?;
    let staged = source.fetch(&item, job)?;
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
    Ok(State::Compared(Plan {
        item,
        name,
        source,
        local: here,
        remote,
        diff,
        staged,
    }))
}
fn execute(plan: Plan, push: bool, job: &Job) -> Result<State> {
    let _guard = saves::guard(&plan.item)?;
    let outcome = if push {
        let parent = match &plan.source {
            Endpoint::Disk(path) => path.parent().context("同步目录无效。")?,
            _ => &plan.item.path,
        };
        let _parent = identify_directory(parent)?;
        let world =
            game::checked_path(&plan.item.game_dir(), &format!("saves/{}", plan.name), true)?;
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
        let url = Url::parse(self.url.trim())
            .map_err(|_| anyhow::anyhow!("请填写有效的 HTTPS WebDAV 地址。"))?;
        ensure!(
            url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
                && url.query().is_none()
                && url.path().ends_with(".zip"),
            "请填写无账号或查询参数的 HTTPS .zip 地址。"
        );
        ensure!(
            !self.user.contains(':') && (!self.user.is_empty() || self.password.is_empty()),
            "请检查 WebDAV 用户名。"
        );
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
            } else {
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
                        .hint_text(t("应用密码（仅限本次）", "App password (one use)")),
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
    Ok(())
}
