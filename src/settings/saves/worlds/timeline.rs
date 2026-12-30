//! 世界时间线只操作所选世界。全部备份视图也能找到已经从 saves 移走的世界。
//! 后台读取历史和压缩包元数据，恢复沿用原有世界导入的无覆盖发布流程。
use super::*;
use crate::settings::saves::datapacks;
use std::sync::Arc;
use store::{Key, Limits, Policy, Vault};

mod store;
mod zips;
pub(crate) use store::continuity;
pub(super) use store::maps::{Pair, Reader, Snapshots, location_file};

pub(in crate::settings::saves) fn auto_backup(game: &Path, job: &Job) -> Result<Vec<String>> {
    store::auto_backup(game, job)
}

/// 自动上传只授权已核对的那个世界，不按显示名或文件夹名称继承权限。
pub(in crate::settings) fn sync_identity(game: &Path, world: &Path, directory: &fs::File) -> Result<String> {
    let mut key = Key {
        folder: world.file_name().and_then(|name| name.to_str()).context("世界目录名无效。")?.to_owned(),
        seed: metadata(world)?.seed,
        generation: Some(Key::generation(world, directory)?),
    };
    // 已有受管备份批次可在升级后继续识别。无凭据时保守按实际目录批次处理。
    if let Some(vault) = Vault::open(game, false)? {
        vault.bind(&mut key)?;
    }
    key.id()
}

/// 备份完成后把同一组句柄交给写入方，原文复核、区块提交及失败回退期间都不能提前释放。
/// 只持有可跨线程移动的所有权对象，不借用页面、任务或调用方传入的路径。
#[must_use = "请持有世界锁和备份库锁，直到区块写入或回退完成"]
pub(super) struct EditGuard {
    // 旧记录轮换失败不撤销新清单，编辑任务完成后将警告与写入结果一起交给窗口。
    pub(super) rotation_warning: Option<String>,
    session: datapacks::Session,
    vault: Vault,
    world_handle: fs::File,
    _saves: fs::File,
    _game: fs::File,
    _instance: (fs::File, fs::File),
}

/// 编辑前强制创建完整的增量备份，不依赖退出时的自动备份开关。
pub(super) fn before_edit(
    item: &Instance,
    world: &Path,
    identity: crate::library::DirectoryId,
    job: &Job,
) -> Result<EditGuard> {
    job.check()?;
    // 先确认路径是所选实例 saves 的直接子目录，拒绝有损转换文件夹名或接受外部路径。
    let game = item.game_dir();
    let saves = game.join("saves");
    let folder = world
        .file_name()
        .and_then(|name| name.to_str())
        .context("世界目录名称无效。")?;
    ensure!(
        world.parent() == Some(saves.as_path()) && crate::packs::safe_relative(folder),
        "世界不属于当前实例的存档目录。"
    );

    // 实例库可能使用带命名空间的实例标识。以物理目录和 UUID 复核，避免按显示名称匹配。
    let check_instance = || -> Result<_> {
        let handles = item.cover_guard()?;
        ensure!(
            item.path.join(crate::mmc::pack::game_folder(&item.path)?) == game,
            "实例游戏目录已变化，请重新打开。"
        );
        Ok(handles)
    };
    let instance = check_instance()?;
    let (game_handle, game_id) = identify_directory(&game)?;
    let (saves_handle, saves_id) = identify_directory(&saves)?;
    let (world_handle, actual) = identify_directory(world)?;
    ensure!(
        actual == identity && exists(&world.join("level.dat"), false)?,
        "世界已移动或被替换，请重新打开。"
    );
    // 在创建锁文件或备份目录前验证种子。零和负数均合法，缺失时不能猜测时间线归属。
    // 取得会话后，分块备份还会从实际归档的 level.dat 复核本次选择的种子。
    let seed = metadata(world)?
        .seed
        .context("缺少有效的世界种子，无法建立编辑前备份。")?;
    let physical = Key::generation(world, &world_handle)?;
    let mut key = Key {
        folder: folder.to_owned(),
        seed: Some(seed),
        generation: Some(physical.clone()),
    };

    // 与手动和退出备份保持相同的加锁顺序。备份过程借用此会话，绝不再次打开锁文件。
    job.check()?;
    let vault = Vault::open(&game, true)?.context("无法打开世界备份库。")?;
    // 经校验重建的世界沿用原时间线；交接给编辑器前仍检查本轮实际选中的物理目录。
    vault.bind(&mut key)?;
    let mut guard = EditGuard {
        rotation_warning: None,
        session: datapacks::session(world)?,
        vault,
        world_handle,
        _saves: saves_handle,
        _game: game_handle,
        _instance: instance,
    };
    // 只提交备份子项，父任务仍可在主线程复核区块后取消或进入自己的提交阶段。
    let backup = job.batch_item(1, 1, tr("编辑前备份"));
    guard.rotation_warning = guard
        .vault
        .capture_edit(item, &key, identity, &guard.session, &backup)
        .context("编辑前世界备份失败，已阻止写入。")?;

    // 备份耗时较长，交接前还要确认原世界根下的主世界地形没有换批。
    let _instance = check_instance()?;
    ensure!(
        identify_directory(&game)?.1 == game_id
            && identify_directory(&saves)?.1 == saves_id
            && identify_directory(world)?.1 == identity
            && physical == Key::generation(world, &guard.world_handle)?,
        "备份期间实例或世界目录发生变化，请重新打开。"
    );
    guard.session.check(world)?;
    job.check()?;
    Ok(guard)
}

#[derive(Clone)]
struct Selected {
    key: Key,
    title: String,
    identity: crate::library::DirectoryId,
    valid: bool,
}

#[derive(Clone)]
enum Source {
    Local {
        policy: Arc<Policy>,
        id: String,
        before_edit: bool,
    },
    Zip(zips::External),
}

struct Row {
    source: Source,
    title: String,
    folder: String,
    version: String,
    created: i64,
    played: Option<i64>,
    ticks: Option<i64>,
    bytes: u64,
    added: Option<u64>,
    automatic: bool,
    pinned: bool,
    pinnable: bool,
    comparable: bool,
    picture: Picture,
    icon: Option<PathBuf>,
}

#[derive(Default)]
struct View {
    rows: Vec<Row>,
    policy: Option<Policy>,
    used: u64,
    warnings: usize,
    warning: String,
    // 轮换不影响新清单的展示，不能算进“未能读取”的记录数。
    rotation_warning: Option<String>,
}

impl View {
    // 损坏的外部 ZIP 只影响自身。记录错误明细，界面仅显示一次汇总和首条原因。
    fn warn(&mut self, error: anyhow::Error) {
        eprintln!("无法读取世界备份，{error:#}");
        if self.warnings == 0 {
            self.warning = format!("{error:#}");
        }
        self.warnings += 1;
    }
}

enum Action {
    Load,
    Capture,
    Automatic(bool),
    Retention(Limits),
    Pin(String),
}

fn work(
    item: &Instance,
    mut selected: Option<Selected>,
    action: &Action,
    expected: Option<&Policy>,
    job: &Job,
) -> Result<View> {
    let _guard = guard(item)?;
    let game = item.game_dir();
    let mut view = View::default();
    let write = !matches!(action, Action::Load);
    if let Some(target) = selected.as_mut().filter(|target| target.valid) {
        target.key.id()?;
        // 列表只保存进程内的目录身份。后台从同一目录计算持久批次，先隔离历史再读取或更改授权。
        let saves = game.join("saves");
        let _saves = identify_directory(&saves)?;
        let world = saves.join(&target.key.folder);
        let (directory, actual) = identify_directory(&world)?;
        ensure!(actual == target.identity, "世界已变化，请重新打开。");
        target.key.generation = Some(Key::generation(&world, &directory)?);
        if write && !matches!(action, Action::Pin(_)) {
            ensure!(
                metadata(&world)?.seed == target.key.seed,
                "世界已变化，请重新打开。"
            );
        }
        view.policy = Some(Policy::new(target.key.clone()));
    }
    // 外部 ZIP 查询无需持有库锁。打开库失败也不影响独立外部备份的发现。
    match Vault::open(&game, write) {
        Ok(Some(vault)) => {
            // 先解析该库核验过的目录衔接，再让查看、手动和自动操作选择同一份策略。
            if let Some(target) = selected.as_mut().filter(|target| target.valid) {
                vault.bind(&mut target.key)?;
                view.policy = Some(Policy::new(target.key.clone()));
            }
            let selected = selected.as_ref();
            if write {
                view.rotation_warning = vault.change(
                    expected.context("缺少世界备份策略。")?,
                    action,
                    selected,
                    &game,
                    job,
                )?;
            }
            for home in vault.worlds(job)? {
                job.check()?;
                if let Err(e) = vault.list(&home, selected, &mut view, job) {
                    view.warn(e);
                }
            }
        }
        Ok(None) => (),
        Err(e) if !write => {
            view.policy = None;
            view.warn(e);
        }
        Err(e) => return Err(e),
    }
    if !write {
        // 策略修改、固定与备份都不会改变外部 ZIP，只在打开和手动刷新时重新发现。
        zips::scan(&game, selected.as_ref(), &mut view, job)?;
    }
    view.rows.sort_by_key(|r| std::cmp::Reverse(r.created));
    Ok(view)
}

fn restore(item: &Instance, source: Source, job: &Job) -> Result<Option<archive::Transfer>> {
    let _guard = guard(item)?;
    let game = item.game_dir();
    let stage = tempfile::Builder::new()
        .prefix(".ko-world-")
        .tempdir_in(&item.path)?;
    // 数据先写到游戏存档列表以外。所有来源都必须通过同一个 NBT 验证。
    let folder = match source {
        Source::Local { policy, id, .. } => {
            let vault = Vault::open(&game, false)?.context("备份库已移走。")?;
            vault.restore(&policy.key, &id, stage.path(), job)?;
            policy.key.folder.clone()
        }
        Source::Zip(zip) => {
            zip.check(&game)?;
            archive::unzip(&zip.path, stage.path(), job)?;
            zip.check(&game)?;
            zip.path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        }
    };
    job.check()?;
    let info = metadata(stage.path()).context(tr("无法识别备份中的世界。"))?;
    let title = if info.name.is_empty() {
        folder
    } else {
        info.name
    };
    // 原始 LevelName 和模组字段保持不变，只为新目录添加标识，重名编号由 finish 生成。
    let stem = crate::packs::instance_stem(&format!("{title} - 恢复"));
    Ok(Some(archive::Transfer::Import(stage, stem)))
}

fn size(n: u64) -> String {
    for (divisor, unit) in [(1 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")] {
        if n >= divisor {
            return format!("{:.1} {unit}", n as f64 / divisor as f64);
        }
    }
    format!("{n} B")
}

/// 摘要和数量输入框共用同一单位，单复数只影响界面，不写入保留策略。
fn backup_suffix(count: u32) -> &'static str {
    if !crate::locale::english() {
        " 份"
    } else if count == 1 {
        " backup"
    } else {
        " backups"
    }
}

fn date(ms: i64) -> String {
    Timestamp::from_millisecond(ms)
        .map(|t| t.strftime("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_default()
}

impl Row {
    /// 两行必须来自同一实例内的同一批次。ZIP 和只有目录名的旧清单不能凭名称推测归属。
    fn local(&self) -> Option<(&Key, &str)> {
        match &self.source {
            Source::Local { policy, id, .. } if policy.key.generation.is_some() => {
                Some((&policy.key, id))
            }
            _ => None,
        }
    }

    // 第一行显示时间与来源，第二行收纳世界名、版本及增量；完整信息在悬浮时可读。
    fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        idle: bool,
        first: Option<&Key>,
        selected: bool,
    ) -> (bool, bool, bool) {
        let eligible = first.is_none_or(|key| self.local().is_some_and(|(other, _)| key == other));
        let writable = idle && first.is_none();
        let local = matches!(&self.source, Source::Local { .. });
        // 编辑前的快照与普通清单共用恢复和固定操作，仅在原有来源位置区分。
        let label = match &self.source {
            Source::Zip(_) => "ZIP",
            Source::Local { before_edit: true, .. } => tr("编辑前"),
            Source::Local { .. } if self.automatic => tr("自动"),
            Source::Local { .. } => tr("手动"),
        };
        let name = if self.title.is_empty() {
            &self.folder
        } else {
            &self.title
        };
        let mut details = vec![name.clone()];
        if !self.version.is_empty() {
            details.push(self.version.clone());
        }
        if let Some(n) = self.added {
            details.push(format!("{} {}", tr("新增"), size(n)));
        }
        let mut tip = vec![
            date(self.created),
            details.join("  ·  "),
            self.folder.clone(),
        ];
        if let Some(ms) = self.played {
            tip.push(format!("{}  {}", tr("最后游玩"), date(ms)));
        }
        if let Some(ticks) = self.ticks {
            tip.push(format!(
                "{}  {} {} {} {}",
                tr("世界运行时间"),
                ticks / 72000,
                tr("小时"),
                ticks / 1200 % 60,
                tr("分")
            ));
        }
        if let Source::Zip(zip) = &self.source {
            tip.push(zip.path.display().to_string());
            tip.push(tr("时间为 ZIP 修改时间，体积为压缩包大小").into());
        }
        // 只为真实可比较的本机时间线预留第三列，其他来源的标题仍可使用原有宽度。
        let text = rect(
            area.left(),
            area.top(),
            (area.width() - if self.comparable { 124. } else { 84. }).max(1.),
            area.height(),
        );
        let r = if idle && eligible && self.comparable {
            hit(ui, text, "compare-maps", &tip.join("\n"))
        } else {
            ui.interact(text, ui.id().with("metadata"), Sense::hover())
                .on_hover_text(tip.join("\n"))
        };
        row_highlight(ui, r.id, area, selected || r.hovered(), if selected { crate::design::SELECTED } else { HOVER });
        // 缩略图只在可见行首次绘制时读取，并逐级检查父目录，避免时间线被改成链接。
        let icon = self.icon.as_deref();
        self.picture.show(
            ui,
            centered(area.left_center() + vec2(22., 0.), 36.),
            if local { "world" } else { "package" },
            || {
                let path = icon?;
                for parent in path.ancestors().skip(1).take(4) {
                    if !exists(parent, true).ok()? {
                        return None;
                    }
                }
                io::read_limited(path, 512 * 1024).ok()
            },
        );
        let x = area.left() + 51.;
        let w = (text.right() - x).max(1.);
        let reserve = if w >= 320. { 92. } else { 0. };
        if reserve > 0. {
            line(
                ui,
                rect(text.right() - reserve, area.top() + 4., reserve, 24.),
                &size(self.bytes),
                13.,
                false,
                MUTED,
                Align::Max,
            );
        } else {
            details.insert(0, size(self.bytes));
        }
        line(
            ui,
            rect(x, area.top() + 4., w - reserve, 24.),
            &format!("{}   ·   {label}", date(self.created)),
            14.,
            true,
            TEXT,
            Align::Min,
        );
        line(
            ui,
            rect(x, area.top() + 29., w, 22.),
            &details.join("   ·   "),
            13.,
            false,
            MUTED,
            Align::Min,
        );
        let compare = self.comparable && (widgets::tool(
            ui,
            centered(area.right_center() - vec2(97., 0.), 34.),
            "both-sides",
            if selected {
                map_tip("取消地图对比", "Cancel map comparison")
            } else if !eligible {
                map_tip("请选择同一世界的另一个时间点", "Select another snapshot of the same world")
            } else {
                map_tip("对比两个时间点的地图", "Compare snapshot maps")
            },
            if selected { Tone::Active } else { Tone::Tab },
            idle && eligible,
        ) || (idle && eligible && r.clicked()));
        let pin = self.pinnable
            && widgets::tool(
                ui,
                centered(area.right_center() - vec2(57., 0.), 34.),
                "pushpin",
                if self.pinned {
                    tr("取消固定")
                } else {
                    tr("固定，始终保留此备份")
                },
                if self.pinned { Tone::Active } else { Tone::Tab },
                writable,
            );
        let recover = tool(ui, area, 0, "restore", tr("恢复为新世界，保留当前存档"), writable);
        (pin, recover, compare)
    }
}

fn map_tip(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

pub(super) struct Panel {
    item: Instance,
    selected: Option<Selected>,
    view: View,
    task: Option<Task<View>>,
    reuse_external: bool,
    error: Option<String>,
    limits: Option<Limits>,
    // 索引只在一次列表查询内有效。所有刷新、固定或轮换操作都会先清空选择。
    first: Option<usize>,
    comparison: Option<Box<map::Comparison>>,
}

impl Panel {
    pub fn open(ctx: &Context, item: &Instance, world: Option<&World>) -> Self {
        let selected = world.map(|w| Selected {
            key: Key {
                folder: w
                    .dir
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                seed: w.info.seed,
                // 真正访问备份库前由后台复核列表身份后补全，界面线程不读取文件系统。
                generation: None,
            },
            identity: w.identity,
            title: w.title.clone(),
            valid: w.error.is_none(),
        });
        let mut panel = Self {
            item: item.clone(),
            selected,
            view: View::default(),
            task: None,
            reuse_external: false,
            error: None,
            limits: None,
            first: None,
            comparison: None,
        };
        panel.start(ctx, item, Action::Load, None);
        panel
    }

    fn start(&mut self, ctx: &Context, item: &Instance, action: Action, policy: Option<Policy>) {
        self.first = None;
        self.error = None;
        self.limits = None;
        self.reuse_external = !matches!(action, Action::Load);
        let item = item.clone();
        let selected = self.selected.clone();
        self.task = Some(Task::start(ctx, tr("读取世界备份"), move |job| {
            work(&item, selected, &action, policy.as_ref(), job)
        }));
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        item: &Instance,
        available: bool,
        transfer: &mut Option<Task<Option<archive::Transfer>>>,
    ) -> bool {
        // 不能让原实例的列表向后来切换到的实例发出读取或恢复请求。
        if !self.item.same_directory(item) || self.item.game_dir() != item.game_dir() {
            return true;
        }
        if let Some(comparison) = &mut self.comparison {
            if comparison.show(ui.ctx()) {
                self.comparison = None;
                ui.ctx().request_repaint();
            }
            return false;
        }
        if let Some(result) = Task::take(&mut self.task) {
            match result {
                Ok(mut view) => {
                    if self.reuse_external {
                        let previous = std::mem::take(&mut self.view.rows);
                        view.rows.extend(
                            previous
                                .into_iter()
                                .filter(|row| matches!(&row.source, Source::Zip(_))),
                        );
                        view.rows.sort_by_key(|r| std::cmp::Reverse(r.created));
                    }
                    self.view = view;
                }
                Err(e) => {
                    eprintln!("世界备份操作失败，{e:#}");
                    self.error = Some(format!("{e:#}"));
                }
            }
        }
        let mut request = None;
        let mut recovery = None;
        let mut compare = None;
        let first_key = self.first.and_then(|index| self.view.rows.get(index)?.local().map(|(key, _)| key.clone()));
        let idle = available && self.task.is_none();
        let modal = Modal::new(ui.id().with("world-timeline")).show(ui.ctx(), |ui| {
            let screen = ui.ctx().content_rect();
            ui.set_width((screen.width() - 64.).clamp(260., 620.));
            let header = widgets::slot(ui, 38.);
            let title = if first_key.is_some() {
                map_tip("选择同一世界的另一个时间点", "Choose a second snapshot of this world").to_owned()
            } else {
                self.selected.as_ref().map(|world| format!("{}   ·   {}", tr("世界备份"), world.title))
                    .unwrap_or_else(|| tr("全部世界备份").into())
            };
            let can_capture = self.view.policy.is_some() && first_key.is_none();
            line(ui, rect(header.left(), header.top(), (header.width() - if can_capture { 122. } else { 82. }).max(1.), 38.),
                &title, 17., true, TEXT, Align::Min);
            if tool(ui, header, 0, "close", tr("关闭"), true) { ui.close(); }
            // 比较模式只接收选择和返回，避免快照列表滚动后误点恢复、固定或修改备份策略。
            if first_key.is_some() {
                if tool(ui, header, 1, "back", map_tip("取消地图对比", "Cancel map comparison"), true) {
                    self.first = None;
                    ui.ctx().request_repaint();
                }
            } else if tool(ui, header, 1, "refresh", tr("刷新备份"), idle) { request = Some((Action::Load, None)); }
            if let Some(policy) = &self.view.policy {
                if can_capture && tool(ui, header, 2, "add", tr("立即备份当前世界"), idle) {
                    request = Some((Action::Capture, Some(policy.clone())));
                }
                ui.add_enabled_ui(idle && can_capture, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let mut auto = policy.auto;
                        if ui.add(crate::design::pixel_check(&mut auto, tr("正常退出时自动备份"))).changed() {
                            request = Some((Action::Automatic(auto), Some(policy.clone())));
                        }
                        ui.colored_label(MUTED, format!("{} {}", tr("去重后"), size(self.view.used)))
                            .on_hover_text(tr("本世界全部时间点引用的数据块总量，不计清单与外部 ZIP"));
                        let l = policy.limits;
                        let mut rule = Vec::new();
                        if l.count > 0 { rule.push(format!("{}{}", l.count, backup_suffix(l.count))); }
                        if l.mib > 0 { rule.push(format!("{} MiB", l.mib)); }
                        let label = if rule.is_empty() { tr("全部保留").to_owned() } else { rule.join(" / ") };
                        if ui.selectable_label(self.limits.is_some(), label).on_hover_text(tr("设置保留策略")).clicked() {
                            self.limits = if self.limits.is_some() { None } else { Some(l) };
                        }
                    });
                    if let Some(limits) = &mut self.limits {
                        // 只有明确确认才能授权后续轮换。拖动或输入过程中绝不保存临时阈值。
                        ui.horizontal_wrapped(|ui| {
                            ui.label(tr("最多保留"));
                            let suffix = backup_suffix(limits.count);
                            ui.add(DragValue::new(&mut limits.count).suffix(suffix));
                            ui.add(DragValue::new(&mut limits.mib).suffix(" MiB"));
                            ui.label(tr("0 表示不限"));
                        });
                        ui.colored_label(AMBER, tr("下次新增备份时，超限的旧备份从最早开始移到回收站。最新、固定及外部 ZIP 始终保留。"));
                        if ui.add_enabled(*limits != policy.limits, Button::new(if *limits == Limits::default() {
                            tr("停止轮换")
                        } else { tr("授权按此规则轮换") })).clicked() {
                            request = Some((Action::Retention(*limits), Some(policy.clone())));
                        }
                    }
                });
            }
            ui.separator();
            if let Some(task) = &self.task {
                let status = task.job.snapshot();
                let mut bar = ProgressBar::new(if status.total > 0 { status.done as f32 / status.total as f32 } else { 0. });
                bar = bar.animate(true).text(status.phase);
                ui.add(bar);
            }
            if let Some(err) = &self.error {
                ui.add(Label::new(RichText::new(err).color(ERROR)).truncate()).on_hover_text(err);
            }
            if let Some(warning) = &self.view.rotation_warning {
                ui.add(Label::new(RichText::new(warning).color(AMBER)).truncate()).on_hover_text(warning);
            }
            if self.view.warnings > 0 {
                let warning = if crate::locale::english() {
                    format!("Unreadable backups: {}", self.view.warnings)
                } else {
                    format!("{} 项备份未能读取", self.view.warnings)
                };
                ui.colored_label(AMBER, warning).on_hover_text(&self.view.warning);
            }
            let height = (screen.height() - 178. - if self.limits.is_some() { 130. } else { 0. })
                .clamp(82., 420.);
            if self.view.rows.is_empty() {
                let area = widgets::slot(ui, height.min(150.));
                if self.task.is_none() { empty(ui, area, "history", tr("暂无世界备份")); }
            } else {
                ScrollArea::vertical().max_height(height).auto_shrink([false, true])
                    .show_rows(ui, 56., self.view.rows.len(), |ui, range| {
                        for i in range {
                            let entry = &mut self.view.rows[i];
                            let row = widgets::slot(ui, 56.);
                            let mut pane = widgets::pane(ui, row, ("backup", i));
                            let (pin, restore, pick) = entry.show(&mut pane, row, idle, first_key.as_ref(), self.first == Some(i));
                            if pick { compare = Some(i); }
                            if pin && let Source::Local { policy, id, .. } = &entry.source {
                                request = Some((Action::Pin(id.clone()), Some((**policy).clone())));
                            }
                            if restore { recovery = Some(entry.source.clone()); }
                        }
                    });
            }
        });
        if let Some(index) = compare {
            if let Some(first) = self.first.take() {
                // 先点哪一行都按实际创建时间从左到右对照，再次点击原行则退出选择。
                let mut rows = [&self.view.rows[first], &self.view.rows[index]];
                rows.sort_by_key(|row| row.created);
                if let [Some((key, left)), Some((other, right))] = rows.map(Row::local)
                    && key == other && left != right
                {
                    let pair = Pair::new(item, key, [left.to_owned(), right.to_owned()]);
                    let mut dates = rows.map(|row| date(row.created));
                    // 一秒内的连续备份不能显示成两个完全相同的标签。
                    if dates[0] == dates[1] {
                        for (label, row) in dates.iter_mut().zip(rows) {
                            *label = format!("{}.{:03} UTC", label.trim_end_matches(" UTC"), row.created.rem_euclid(1000));
                        }
                    }
                    self.comparison = Some(Box::new(map::Comparison::new(ui.ctx(), pair, dates)));
                }
            } else {
                self.first = Some(index);
            }
            ui.ctx().request_repaint();
        }
        if let Some(source) = recovery {
            let item = item.clone();
            *transfer = Some(Task::start(ui.ctx(), tr("恢复为新世界"), move |job| {
                restore(&item, source, job)
            }));
            return true;
        }
        if let Some((action, policy)) = request {
            self.start(ui.ctx(), item, action, policy);
        }
        modal.should_close()
    }
}
