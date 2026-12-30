//! 底栏一次只显示一个任务。切换查看对象不改变下载顺序，等待中的项目可以直接继续或取消。
use super::*;
use crate::locale::tr;

fn t(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

/// 条目在等待、解析、前台和后台之间移动时沿用同一个 owner。非队列任务则认本次工作线程。
#[derive(Default)]
pub(super) struct Selection {
    owner: Option<Arc<()>>,
    standalone: Option<Job>,
    // 仅当原条目已经结束时，才回退到原位置的下一项；末项结束则退到上一项。
    previous: usize,
    // 切换对象才更换控件标识，防止同名条目或已回收的地址接到上次按下的松开事件。
    generation: u64,
}

impl Selection {
    fn row_id(&self, waiting: bool) -> Id {
        // Arc<()> 按内容哈希会让所有条目相同，因此取与 ptr_eq 一致的分配身份。
        // 额外区分等待与运行按钮，避免用户按住“继续”时调度器恰好把它换成“暂停”。
        Id::new((
            "download-row",
            self.owner.as_ref().map(Arc::as_ptr),
            self.generation,
            waiting,
        ))
    }

    fn index<'a>(
        &self,
        mut entries: impl Iterator<Item = &'a Entry>,
        offset: usize,
        total: usize,
    ) -> usize {
        self.owner
            .as_ref()
            .and_then(|owner| entries.position(|entry| Arc::ptr_eq(owner, &entry.owner)))
            .map_or(self.previous, |position| position + offset)
            .min(total.saturating_sub(1))
    }

    fn bind(&mut self, index: usize, owner: Option<Arc<()>>, standalone: Option<Job>) -> bool {
        // 排序和解析阶段变化只更新回退位置。独立任务即使标题相同，也必须重新分配交互标识。
        self.previous = index;
        let same = match (&self.owner, &owner) {
            (Some(before), Some(after)) => Arc::ptr_eq(before, after),
            (None, None) => match (&self.standalone, &standalone) {
                (Some(before), Some(after)) => before.same_task(after),
                (None, None) => true,
                _ => false,
            },
            _ => false,
        };
        if !same {
            self.owner = owner;
            self.standalone = standalone;
            self.generation += 1;
        }
        !same
    }
}

impl Queue {
    fn selected_active(&self) -> bool {
        self.selected
            .owner
            .as_ref()
            .zip(self.log.active.as_ref())
            .is_some_and(|(owner, entry)| Arc::ptr_eq(owner, &entry.owner))
    }

    pub(in crate::app) fn close_foreground_details(&self, ctx: &Context) {
        // 前台结算前仍能核对条目身份；其他任务结束不能收起玩家正在检查的后台文件明细。
        if self.selected.owner.is_none() || self.selected_active() {
            progress::close(ctx);
        }
    }

    pub(in crate::app) fn clear_bar_selection(&mut self, ctx: &Context) {
        // 末项结束且没有收起动画时也要关闭原任务明细；正在等待确认的条目仍保留身份。
        if !self.active() && self.selected.bind(0, None, None) {
            progress::close(ctx);
        }
    }
}

/// 等待中与传输中的操作保持相同位置，取消始终在最右侧。
fn toggle(ui: &Ui, right: Pos2, paused: bool) -> bool {
    let (key, tip) = if paused {
        ("play", t("继续", "Resume"))
    } else {
        ("pause", t("暂停", "Pause"))
    };
    btn(
        ui,
        centered(right - vec2(58., 0.), 36.),
        key,
        "",
        tip,
        Tone::Tab,
    )
    .clicked()
}

fn cancel(ui: &Ui, right: Pos2) -> bool {
    btn(
        ui,
        centered(right - vec2(18., 0.), 36.),
        "close",
        "",
        tr("取消当前任务"),
        Tone::Tab,
    )
    .clicked()
}

impl Launcher {
    // 解析、传输和首启补全只有一个前台位置。选择定位与实际绘制共用这里的归属判断。
    fn foreground_row(&self) -> Option<(&Job, &str, Option<&Entry>)> {
        // 解析尚未交接时 active 只属于解析线程，不能把同帧其他文件操作认作它的下一阶段。
        if let Some(job) = self.downloads.resolver() {
            let entry = self.downloads.log.active.as_ref()?;
            return Some((job, &entry.title, Some(entry)));
        }
        if let Some(task) = &self.transfer {
            let entry = self
                .downloads
                .log
                .active
                .as_ref()
                .filter(|_| self.preview.is_none() && self.upgrade.is_none());
            return Some((task.job(), &task.title, entry));
        }
        self.preparing_game().map(|(job, title)| (job, title, None))
    }

    // 重启后队列处于暂停状态。只有用户明确点击继续才允许重新核对并派发该项。
    fn waiting_bar(&mut self, ui: &mut Ui, area: Rect, index: usize) {
        let item = &mut self.downloads.log.waiting[index];
        let phase = if item.held {
            t("已暂停", "Paused")
        } else {
            t("排队中", "Queued")
        };
        let right = area.right_center() - vec2(20., 0.);
        let label = area.shrink2(vec2(64., 0.)).with_max_x(right.x - 90.);
        glyph(
            ui,
            "download",
            centered(area.left_center() + vec2(40., 0.), 21.),
            AMBER,
        );
        let text = format!("{phase}   ·   {}", item.title);
        line(ui, label, &text, 14., true, TEXT, Align::Min);
        ui.interact(label, ui.id().with("title"), Sense::hover())
            .on_hover_text(text);

        // 不移动暂停项。调度器会自动跳过它，并优先处理后面的可运行任务。
        if toggle(ui, right, item.held) {
            item.held = !item.held;
        } else if cancel(ui, right) {
            let entry = self.downloads.log.waiting.remove(index);
            self.downloads.completed(entry, Outcome::Cancelled, 0);
        } else {
            return;
        }
        self.save_downloads();
        ui.ctx().request_repaint();
    }

    pub(in crate::app) fn status_bar(&mut self, ui: &mut Ui, mut area: Rect) {
        ui.painter().rect_filled(area, 0, SURFACE);
        ui.painter()
            .hline(area.x_range(), area.top(), Stroke::new(1.0_f32, OUTLINE));
        // 展开的文件明细沿用整个窗口宽度，序号按钮只占用底栏这一行。
        let full_area = area;
        let point = area.left_center();

        // 前台优先展示传输或解析，其次才是首启补全。预览和差异确认仍持有条目，但不占下载行。
        let log = &self.downloads.log;
        let foreground = self.foreground_row();
        let active = foreground.and_then(|(_, _, entry)| entry);
        // 独立前台没有队列条目；余下顺序与下方绘制和操作完全一致。
        let offset = usize::from(foreground.is_some() && active.is_none());
        let mut entries = active.into_iter().chain(&log.parallel).chain(&log.waiting);
        let live = usize::from(foreground.is_some()) + log.parallel.len();
        let total = live + log.waiting.len();
        let mut index = self
            .downloads
            .selected
            .index(entries.clone(), offset, total);
        let mut switched = false;
        // 多任务时通过序号切换，不打开额外的窗口。单个任务保留完整进度宽度。
        if total > 1 {
            let switch =
                Rect::from_center_size(area.right_center() - vec2(54., 0.), vec2(92., 36.));
            if btn(
                ui,
                switch,
                "",
                &format!("{} / {total}", index + 1),
                t("切换到下一个任务", "Show next task"),
                Tone::Tab,
            )
            .clicked()
            {
                index = (index + 1) % total;
                switched = true;
                ui.ctx().request_repaint();
            }
            area.max.x = switch.left();
        }
        // 同一在线请求等待确认时临时没有工作线程，不让其他可见行覆盖原选择。主动切换仍优先。
        let confirming = !switched && active.is_none() && self.downloads.selected_active();
        let owner = index
            .checked_sub(offset)
            .and_then(|position| entries.nth(position))
            .map(|entry| entry.owner.clone());
        let local = foreground
            .filter(|_| index < offset)
            .map(|(job, _, _)| job.clone());
        if confirming || self.downloads.selected.bind(index, owner, local) {
            progress::close(ui.ctx());
        }
        // 控件随条目而不是序号移动，同一条目转入后台时保留焦点和进度动效。
        let waiting = index >= live && index < total;
        let mut content = ui.new_child(
            UiBuilder::new()
                .id_salt(self.downloads.selected.row_id(waiting))
                .max_rect(area),
        );
        if confirming {
            // 弹窗背后的占位行只读，不能把原任务的取消或继续动作交给别的条目。
            content.disable();
        }
        let ui = &mut content;
        if waiting {
            progress::close(ui.ctx());
            self.waiting_bar(ui, area, index - live);
            return;
        }
        let foreground = self
            .foreground_row()
            .map(|(job, title, entry)| (job, title, entry.is_some()));
        let background = self
            .downloads
            .running()
            .map(|task| (task.job(), task.title.as_str(), true));
        let current = foreground.into_iter().chain(background).nth(index);
        if let Some((job, task_title, pausable)) = current {
            let progress = job.snapshot();
            // 排队恢复和主动暂停是两个状态：前者会自动继续，点击暂停可撤回恢复请求。
            let resuming = self.downloads.resumes.iter().any(|queued| queued.same_task(job));
            let phase = if job.cancelled() {
                tr("正在取消")
            } else if resuming {
                t("排队中", "Queued")
            } else if job.paused() {
                t("已暂停", "Paused")
            } else {
                &progress.phase
            };
            let text = format!("{task_title}   ·   {phase}");
            let controls = area.right_center() - vec2(20., 0.);
            let right = controls.x - if pausable { 40. } else { 0. };
            // 整合包直接点底栏展开。右边单独给取消按钮留出间距，收起时也不移动它。
            let expandable = job.tracks_install();
            let (expanded, parallelism) = if expandable {
                progress::show(
                    ui,
                    full_area,
                    right - 44.,
                    job,
                    &text,
                    self.lib.download_parallelism(),
                )
            } else {
                (false, None)
            };
            let key = match (expandable, expanded) {
                (false, _) => "download",
                (true, false) => "up",
                (true, true) => "down",
            };
            glyph(ui, key, centered(point + vec2(40., 0.), 21.), AMBER);
            // 窄窗口先收缩任务标题，给字节读数和进度条各自保留足够空间。
            let span = (area.width() * 0.51).min(right - point.x - 270.).max(96.);
            let label = rect(point.x + 64., area.top(), span - 76., area.height());
            // 展开后当前阶段已在步骤列表置顶，底栏让出空间显示完整的实例名。
            let title = if expanded && !job.cancelled() {
                task_title
            } else {
                &text
            };
            line(ui, label, title, 14., true, TEXT, Align::Min);
            if !expandable {
                ui.interact(label, ui.id().with("transfer"), Sense::hover())
                    .on_hover_text(text);
            }
            if job.can_cancel() {
                let toggled = pausable && toggle(ui, controls, job.paused() && !resuming);
                if cancel(ui, controls) {
                    job.cancel();
                } else if toggled {
                    // 等所有只读 UI 引用使用完再更改队列，避免底栏切换时误操作另一任务。
                    let selected = job.clone();
                    if self.downloads.toggle(selected) {
                        self.save_downloads();
                    }
                    ui.ctx().request_repaint();
                }
            }
            // 按字节传输的阶段单独显示大小，避免把 KiB 当作件数。分母未知时沿用等待动效。
            let (value, count, width) = match progress.bytes {
                Some((done, total)) if total > 0 && expandable => (
                    Some(done as f32 / total as f32),
                    format!("{} / {}", progress::size(done), progress::size(total)),
                    158.,
                ),
                _ if progress.total > 0 => {
                    let ratio = (progress.done as f32 / progress.total as f32).clamp(0., 1.);
                    let count = if progress.total > 100_000 {
                        format!("{:.0}%", 100. * ratio)
                    } else {
                        format!("{} / {}", progress.done, progress.total)
                    };
                    (Some(ratio), count, 92.)
                }
                _ => (None, String::new(), 92.),
            };
            let bar = rect(
                point.x + span,
                point.y - 3.,
                right - point.x - span - width - 48.,
                6.,
            );
            ui.painter().rect_filled(bar, CORNER_RADIUS, OUTLINE);
            liquid::progress(ui, ui.id().with("transfer-progress"), bar, value, AMBER);
            if value.is_some() {
                line(
                    ui,
                    rect(bar.right() + 5., area.top(), width, area.height()),
                    &count,
                    13.,
                    false,
                    MUTED,
                    Align::Center,
                );
            }
            // 等底栏读完本帧的任务状态再保存。失败时统一提示，下一帧重新显示已生效的数值。
            if let Some(value) = parallelism {
                let result = self.lib.set_download_parallelism(value);
                self.report(result);
                ui.ctx().request_repaint();
            }
        }
    }
}

#[test]
fn selection_tracks_owner_through_dispatch_and_reorder() {
    // 同名条目只能用 owner 区分。恢复第二项后它成为前台，随后被另一个任务挤回后台。
    let task = |mc: &str| {
        Entry::new(
            "同名".into(),
            Request::Game {
                mc: mc.into(),
                name: String::new(),
                loader: None,
            },
            true,
        )
    };
    let mut waiting = vec![task("1.21.1"), task("1.21.2")];
    let mut selection = Selection::default();
    selection.bind(1, Some(waiting[1].owner.clone()), None);
    let waiting_id = selection.row_id(true);
    let active = waiting.remove(1);
    let rows = std::iter::once(&active).chain(&waiting);
    assert_eq!(selection.index(rows, 0, 2), 0);
    assert!(!selection.bind(0, Some(active.owner.clone()), None));
    let running_id = selection.row_id(false);
    assert_ne!(running_id, waiting_id);
    assert_eq!(selection.index(std::iter::once(&active), 1, 2), 1);
    assert!(!selection.bind(1, Some(active.owner.clone()), None));
    assert_eq!(selection.row_id(false), running_id);

    // 原目标完成时退到末项；同一位置出现同名替代项，也不能沿用按下时的取消控件。
    assert_eq!(selection.index(waiting.iter(), 0, 1), 0);
    selection.bind(0, Some(waiting[0].owner.clone()), None);
    assert_ne!(selection.row_id(false), running_id);
    let previous = selection.row_id(true);
    selection.bind(0, Some(task("1.21.3").owner), None);
    assert_ne!(selection.row_id(true), previous);
}

#[test]
fn waiting_bar_resumes_selected_task() -> Result<()> {
    // 只绘制重启后的底栏，不启动调度器或进行网络请求。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let mut queue = Queue::open(root);
    for mc in ["1.21.1", "1.21.2"] {
        queue.enqueue(
            root,
            mc.into(),
            Request::Game {
                mc: mc.into(),
                name: String::new(),
                loader: None,
            },
        )?;
    }
    let ctx = Context::default();
    crate::design::configure(&ctx);
    let mut app = Launcher::new(ctx.clone(), Library::open(root.to_owned())?, None);
    assert!(app.has_status_bar());
    let mut frame = |events| {
        let _ = ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    app.status_bar(ui, rect(10., 10., 640., 56.));
                });
            },
        );
    };
    // 先切换到第二项再点击继续，第一项必须保留原顺序和暂停状态。
    frame(vec![]);
    for x in [596., 472.] {
        frame(vec![]);
        let pos = pos2(x, 38.);
        for pressed in [true, false] {
            frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
    }
    let waiting = &app.downloads.log.waiting;
    assert_eq!(waiting[0].title, "1.21.1");
    assert!(waiting[0].held && !waiting[1].held);
    Ok(())
}
