//! 下载中心在主线程串行派发写入。持久化仅使用稳定标识，重启后等待用户确认，不执行队列内的命令。
use super::*;
use crate::{io, packs::Ticket};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
mod panel;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Target {
    uuid: String,
    mc: String,
}
impl Target {
    fn from(item: &Instance) -> Self {
        Self {
            uuid: item.uuid.clone(),
            mc: item.version.clone(),
        }
    }
    fn lookup(&self, lib: &Library) -> Result<Instance> {
        let item = lib
            .instances
            .iter()
            .find(|i| i.uuid == self.uuid && i.version == self.mc)
            .context("目标实例已移除或版本已变化，请重新选择。")?;
        let _guard = item.cover_guard()?;
        Ok(item.clone())
    }
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
enum Request {
    Game {
        mc: String,
        name: String,
        loader: Option<game::LoaderSelection>,
    },
    Online {
        target: Option<Target>,
        loader: String,
        file: Ticket,
        name: String,
        chosen: Vec<u64>,
    },
    Batch {
        target: Target,
        loader: String,
        files: Vec<Ticket>,
    },
}
#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    title: String,
    request: Request,
    held: bool,
    // 仅保留当前会话中的选中项身份，关闭程序后从平台编号重新查询。
    #[serde(skip)]
    picks: Vec<Arc<install_cart::Pick>>,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Outcome {
    Success,
    Cancelled,
    Failed,
}
#[derive(Serialize, Deserialize)]
struct Past {
    title: String,
    result: Outcome,
    when: String,
    received: u64,
    retry: Option<Request>,
}
#[derive(Default, Serialize, Deserialize)]
struct Log {
    active: Option<Entry>,
    waiting: Vec<Entry>,
    history: VecDeque<Past>,
    rate: u32,
}

enum Resolved {
    Online(packs::Project, packs::Release),
    Batch(Vec<Arc<install_cart::Pick>>),
}
pub(super) struct Center {
    pub(super) open: bool,
    pub(super) rate: u32,
    log: Log,
    fault: Option<String>,
    resolving: Option<Task<Resolved>>,
    total: u64,
}
impl Center {
    pub(super) fn open(root: &Path) -> Self {
        let path = root.join("downloads.json");
        let result = (|| -> Result<Log> {
            if !path.try_exists()? {
                return Ok(Log::default());
            }
            let mut log: Log = serde_json::from_value(io::read_json(&path)?)?;
            if let Some(active) = log.active.take() {
                log.waiting.insert(0, active);
            }
            ensure!(
                log.waiting.len() <= 128 && log.history.len() <= 100 && log.rate <= 1048576,
                "下载记录超出限制。"
            );
            // 上次退出可能发生在提交成功与写日志之间。不可静默再次创建同名实例。
            for item in &mut log.waiting {
                item.held = true;
            }
            Ok(log)
        })();
        let (log, fault) = match result {
            Ok(log) => (log, None),
            Err(err) => (
                Log::default(),
                Some(format!("无法读取 downloads.json，已保留原件。{err:#}")),
            ),
        };
        Self {
            open: false,
            rate: log.rate,
            log,
            fault,
            resolving: None,
            total: 0,
        }
    }
    fn save(&mut self, root: &Path) -> Result<()> {
        if let Some(msg) = &self.fault {
            anyhow::bail!("{msg}");
        }
        self.log.rate = self.rate;
        io::write_json(
            &root.join("downloads.json"),
            &serde_json::to_value(&self.log)?,
        )
    }
    pub(super) fn pending(&self) -> bool {
        self.log.active.is_some() || !self.log.waiting.is_empty() || self.fault.is_some()
    }
    pub(super) fn active(&self) -> bool {
        self.log.active.is_some()
    }
    pub(super) fn resolver(&self) -> Option<&Job> {
        self.resolving.as_ref().map(|t| &t.job)
    }
    fn enqueue(&mut self, root: &Path, title: String, request: Request) -> Result<()> {
        ensure!(
            self.log.waiting.len() + usize::from(self.active()) < 128,
            "下载队列已满。"
        );
        ensure!(
            !self
                .log
                .waiting
                .iter()
                .chain(self.log.active.iter())
                .any(|v| v.request == request),
            "相同的任务已经在下载队列中。"
        );
        self.log.waiting.push(Entry {
            title,
            request,
            held: false,
            picks: vec![],
        });
        if let Err(e) = self.save(root) {
            self.log.waiting.pop();
            return Err(e);
        }
        Ok(())
    }
    fn completed(&mut self, entry: Entry, outcome: Outcome, received: u64) {
        self.log.history.push_front(Past {
            title: entry.title,
            result: outcome,
            when: jiff::Timestamp::now().to_string(),
            received,
            retry: (outcome == Outcome::Failed).then_some(entry.request),
        });
        self.log.history.truncate(100);
    }
}
impl Launcher {
    pub(crate) fn downloads_busy(&self) -> bool {
        self.transfer.is_some()
            || self.preview.is_some()
            || self.upgrade.is_some()
            || self.downloads.active()
            || self.downloads.log.waiting.iter().any(|e| !e.held)
    }
    fn save_downloads(&mut self) {
        if let Err(e) = self.downloads.save(&self.lib.root) {
            self.warn(format!("保存下载记录失败，{e:#}"));
        }
    }
    // 直接选定的内容沿用当前预览。排队后重新核对来源，防止临时下载地址过期。
    fn submit(&mut self, title: String, request: Request) -> Result<bool> {
        let later = self.downloads_busy();
        self.downloads.enqueue(&self.lib.root, title, request)?;
        if later {
            self.downloads.open = true;
        } else {
            self.downloads.log.active = self.downloads.log.waiting.pop();
            self.save_downloads();
        }
        self.ctx.request_repaint();
        Ok(!later)
    }
    pub(super) fn queue_game(&mut self, request: GameRequest) -> Result<()> {
        let GameRequest::Install { mc, name, loader } = &request else {
            return Ok(());
        };
        let title = Instance::creation_name(name, &format!("Minecraft {mc}"))?.to_owned();
        if self.submit(
            title,
            Request::Game {
                mc: mc.clone(),
                name: name.clone(),
                loader: loader.clone(),
            },
        )? {
            self.start_game_download(request);
            if self.transfer.is_none() {
                self.end_download(Outcome::Failed);
            }
        }
        Ok(())
    }
    pub(super) fn queue_online(
        &mut self,
        p: packs::Project,
        r: packs::Release,
        target: Option<Instance>,
        loader: String,
    ) -> Result<()> {
        let request = Request::Online {
            target: target.as_ref().map(Target::from),
            loader: loader.clone(),
            file: Ticket::new(&p, Some(&r)),
            name: String::new(),
            chosen: vec![],
        };
        if self.submit(format!("{} · {}", p.name, r.name), request)? {
            self.start_online(p, r, target, loader);
            if self.transfer.is_none() {
                self.end_download(Outcome::Failed);
            }
        }
        Ok(())
    }
    pub(super) fn queue_batch(
        &mut self,
        item: Instance,
        loader: String,
        picks: Vec<Arc<install_cart::Pick>>,
    ) -> Result<()> {
        ensure!(!picks.is_empty(), "未选择待安装项目。");
        let request = Request::Batch {
            target: Target::from(&item),
            loader: loader.clone(),
            files: picks
                .iter()
                .map(|p| Ticket::new(&p.project, p.release.as_ref()))
                .collect(),
        };
        let title = if picks.len() == 1 {
            format!("{} · {}", item.label(), picks[0].project.name)
        } else {
            format!(
                "{} · {} (+{})",
                item.label(),
                picks[0].project.name,
                picks.len() - 1
            )
        };
        if self.submit(title, request)? {
            if let Err(e) = self.start_batch(item, loader, picks) {
                self.end_download(Outcome::Failed);
                return Err(e);
            }
        } else {
            if let Some(entry) = self.downloads.log.waiting.last_mut() {
                entry.picks = picks;
            }
        }
        Ok(())
    }
    pub(super) fn save_preview(&mut self, dialog: &Confirmation) {
        if let Some(Entry {
            request:
                Request::Online {
                    target,
                    name,
                    chosen,
                    ..
                },
            ..
        }) = &mut self.downloads.log.active
        {
            *target = dialog.target.as_ref().map(Target::from);
            *name = dialog.pack.instance_name.clone();
            *chosen = dialog.chosen.iter().copied().collect();
            self.save_downloads();
        }
    }
    pub(super) fn restore_preview(&self, dialog: &mut Confirmation) {
        if let Some(Entry {
            request: Request::Online { name, chosen, .. },
            ..
        }) = &self.downloads.log.active
        {
            if !name.is_empty() {
                dialog.pack.instance_name = name.clone();
            }
            // 重新获取可选文件，过滤已下架的项目后才允许确认。
            if !chosen.is_empty()
                && dialog.pack.source == Some(Source::CurseForge)
                && dialog.pack.optional > 0
            {
                dialog.chosen.extend(chosen.iter().copied());
                dialog.expanded = true;
                let pack = dialog.pack.clone();
                dialog.loading = Some(Task::start(&self.ctx, "核对可选文件", move |job| {
                    packs::choices(&pack, job)
                }));
            }
        }
    }
    // 批量安装每次成功只从重试清单移除已提交的项目，崩溃后不重新安装已完成项。
    pub(super) fn downloaded_pick(&mut self, pick: &install_cart::Pick) {
        if let Some(Entry {
            request: Request::Batch { files, .. },
            ..
        }) = &mut self.downloads.log.active
        {
            files.retain(|file| file.id != pick.project.id || file.source != pick.project.source);
            self.save_downloads();
        }
    }
    pub(super) fn end_download(&mut self, outcome: Outcome) {
        if let Some(mut entry) = self.downloads.log.active.take() {
            let bytes = std::mem::take(&mut self.downloads.total);
            if self.closing && outcome == Outcome::Cancelled {
                entry.held = true;
                self.downloads.log.waiting.insert(0, entry);
            } else {
                self.downloads.completed(entry, outcome, bytes);
            }
            self.save_downloads();
            self.ctx.request_repaint();
        }
    }
    pub(super) fn count_bytes(&mut self, bytes: u64) {
        self.downloads.total = self.downloads.total.saturating_add(bytes);
    }
    pub(super) fn tick_downloads(&mut self) {
        if let Some(job) = self
            .transfer
            .as_ref()
            .map(Transfer::job)
            .or_else(|| self.downloads.resolver())
        {
            job.limit_rate(self.downloads.rate);
            job.traffic();
        }
        if self.closing {
            if let Some(job) = self.downloads.resolver() {
                job.cancel();
            }
        }
        if let Some(result) = Task::take(&mut self.downloads.resolving) {
            let result = result.and_then(|data| self.dispatch_resolved(data));
            if let Err(e) = result {
                self.end_download(if e.to_string() == "任务已取消。" {
                    Outcome::Cancelled
                } else {
                    Outcome::Failed
                });
                self.warn(e);
            }
        }
        if self.closing
            || self.transfer.is_some()
            || self.preview.is_some()
            || self.upgrade.is_some()
            || self.login.is_some()
            || self.downloads.active()
            || self.settings.active()
            || self.loader_picker.is_some()
            || self.before_download.is_some()
            || !self.warnings.is_empty()
        {
            return;
        }
        let Some(i) = self.downloads.log.waiting.iter().position(|v| !v.held) else {
            return;
        };
        let entry = self.downloads.log.waiting.remove(i);
        let request = entry.request.clone();
        self.downloads.log.active = Some(entry);
        let start = self
            .downloads
            .save(&self.lib.root)
            .and_then(|_| self.dispatch(request));
        if let Err(e) = start {
            self.end_download(Outcome::Failed);
            self.warn(e);
        }
    }
    fn dispatch(&mut self, request: Request) -> Result<()> {
        // 重新校验输入。仅已知平台的编号可以触发网络查询。
        if let Request::Game { mc, name, loader } = request {
            ensure!(
                game::valid_version_id(&mc)
                    && loader
                        .as_ref()
                        .is_none_or(|l| game::valid_version_id(&l.version)),
                "无效的游戏或加载器版本。"
            );
            self.start_game_download(GameRequest::Install { mc, name, loader });
            ensure!(self.transfer.is_some(), "无法开始排队安装。");
            return Ok(());
        }
        if let Request::Batch { target, loader, .. } = &request
            && let Some(active) = self.downloads.log.active.as_mut()
            && !active.picks.is_empty()
        {
            let picks = std::mem::take(&mut active.picks);
            return self.start_batch(target.lookup(&self.lib)?, loader.clone(), picks);
        }
        let task = Task::start(&self.ctx, "核对项目版本", move |job| match request {
            Request::Online {
                target,
                loader,
                file,
                ..
            } => {
                let mc = target
                    .as_ref()
                    .filter(|_| file.kind != Kind::Pack)
                    .map_or("", |t| t.mc.as_str());
                let (project, release) = file.resolve(mc, &loader, job)?;
                Ok(Resolved::Online(
                    project,
                    release.context("缺少指定版本。")?,
                ))
            }
            Request::Batch {
                target,
                loader,
                files,
            } => {
                let mut picks = Vec::new();
                for (index, file) in files.iter().enumerate() {
                    job.progress(&file.name, index, files.len());
                    let (project, release) = file.resolve(&target.mc, &loader, job)?;
                    picks.push(Arc::new(install_cart::Pick { project, release }));
                }
                Ok(Resolved::Batch(picks))
            }
            _ => unreachable!(),
        });
        self.downloads.resolving = Some(task);
        Ok(())
    }
    fn dispatch_resolved(&mut self, data: Resolved) -> Result<()> {
        ensure!(
            !self.closing && self.transfer.is_none() && self.preview.is_none(),
            "已有其他文件操作，请稍后重试。"
        );
        let entry = self
            .downloads
            .log
            .active
            .as_ref()
            .context("下载请求已过期。")?;
        match (entry.request.clone(), data) {
            (Request::Online { target, loader, .. }, Resolved::Online(p, r)) => {
                let target = target.map(|t| t.lookup(&self.lib)).transpose()?;
                self.start_online(p, r, target, loader);
                ensure!(self.transfer.is_some(), "无法开始项目下载。");
            }
            (Request::Batch { target, loader, .. }, Resolved::Batch(picks)) => {
                self.start_batch(target.lookup(&self.lib)?, loader, picks)?;
            }
            _ => anyhow::bail!("下载任务已变化。"),
        }
        Ok(())
    }
}

#[test]
fn queue_reopens_in_order_and_requires_confirmation() -> Result<()> {
    // 只写入临时日志，模拟程序中断时有一份在途和两份排队任务。
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let mut queue = Center::open(root);
    let game = |mc: &str| Request::Game {
        mc: mc.into(),
        name: String::new(),
        loader: None,
    };
    for mc in ["1.21.1", "1.21.2", "1.21.3"] {
        queue.enqueue(root, mc.into(), game(mc))?;
    }
    queue.log.active = Some(queue.log.waiting.remove(0));
    queue.log.waiting.swap(0, 1);
    queue.rate = 512;
    queue.save(root)?;
    let mut loaded = Center::open(root);
    assert_eq!(loaded.rate, 512);
    assert!(loaded.log.active.is_none() && loaded.log.waiting.iter().all(|v| v.held));
    assert_eq!(
        loaded
            .log
            .waiting
            .iter()
            .map(|v| v.title.as_str())
            .collect::<Vec<_>>(),
        ["1.21.1", "1.21.3", "1.21.2"]
    );
    assert!(loaded.enqueue(root, "重复".into(), game("1.21.1")).is_err());
    // 失败历史保留重试信息。损坏的文件只读报错，禁止新建任务覆盖原始日志。
    let failed = loaded.log.waiting.remove(0);
    loaded.completed(failed, Outcome::Failed, 2048);
    loaded.save(root)?;
    assert!(Center::open(root).log.history[0].retry.is_some());
    let path = root.join("downloads.json");
    std::fs::write(&path, b"broken")?;
    assert!(Center::open(root).save(root).is_err());
    assert_eq!(std::fs::read(path)?, b"broken");
    Ok(())
}
