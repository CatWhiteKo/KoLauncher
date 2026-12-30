//! 手动试跑是独立的一次启动意图，未提交的 JVM 文本与 Java 路径都不进入设置或下载队列。
use super::*;
use crate::locale::tr;

fn text(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

pub(super) fn title() -> &'static str {
    text("临时启动…", "Launch once…")
}

/// 不在运行列表中保留原始 JVM 参数。仅用实测的 Java 和堆大小说明本局采用了什么。
#[derive(Clone)]
pub(super) struct Override {
    pub runtime: Option<java::Runtime>,
    pub memory: java::Memory,
}

struct Candidates {
    entries: Vec<java::Runtime>,
    recommended: Option<u32>,
}

pub(super) struct Draft {
    pub item: Instance,
    jvm: java::Jvm,
    selected: Option<java::Runtime>,
    candidates: Vec<java::Runtime>,
    recommended: Option<u32>,
    scan: Option<Task<Candidates>>,
    custom: Option<Task<Option<java::Runtime>>>,
    retry: bool,
    error: Option<String>,
}

impl Draft {
    /// 只枚举正常的系统候选、受管安装和玩家在此范围内指定的路径，不遍历其他实例。
    fn load(app: &mut Launcher, item: Instance, retry: bool) -> Result<Self> {
        ensure!(
            app.lib.instance(&item.id) == Some(&item)
                && !item.sleeping()
                && app.can_launch(&item)
                && app.login.is_none(),
            "目标实例暂不可用。"
        );
        // 先让用户已经编辑的普通设置正常落盘。此处之后的临时输入始终只编辑副本。
        app.settings.flush_for_launch(&mut app.lib, &item.id)?;
        let jvm = app.lib.jvm(&item.id)?.effective(&app.lib.jvm("")?);
        let paths: Vec<_> = app
            .lib
            .java_preferences(&item.id)
            .map(Path::to_owned)
            .collect();
        let root = app.lib.root.clone();
        let source = item.clone();
        let scan = Task::start(&app.ctx, "查找本机 Java", move |job| {
            let recommended = source
                .content_metadata(&root)?
                .as_ref()
                .map(game::required_java)
                .transpose()?;
            let entries = std::sync::Mutex::new(Vec::new());
            java::discover(&paths, job, |runtime| {
                if runtime.compatible(0) {
                    entries.lock().expect("本机 Java 列表锁异常").push(runtime);
                }
            })?;
            let mut entries = entries.into_inner().expect("本机 Java 列表锁异常");
            // 推荐版优先展示，其余按实测版本和路径稳定排序，不以发现先后改变选中状态。
            entries.sort_by_key(|runtime| {
                (
                    Some(runtime.major) != recommended,
                    std::cmp::Reverse(runtime.major),
                    java::path_key(&runtime.path),
                )
            });
            Ok(Candidates {
                entries,
                recommended,
            })
        });
        Ok(Self {
            item,
            jvm,
            retry,
            scan: Some(scan),
            custom: None,
            error: None,
            candidates: Vec::new(),
            recommended: None,
            selected: None,
        })
    }

    fn poll(&mut self) {
        if let Some(result) = Task::take(&mut self.scan) {
            match result {
                Ok(found) => {
                    self.recommended = found.recommended;
                    self.candidates = found.entries;
                    // 从崩溃报告进入时，只有真正找到本机推荐版本才将它预选出来。
                    if self.retry {
                        self.selected = self
                            .candidates
                            .iter()
                            .find(|runtime| Some(runtime.major) == self.recommended)
                            .cloned();
                    }
                }
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        if let Some(result) = Task::take(&mut self.custom) {
            match result {
                Ok(Some(runtime)) => {
                    self.candidates
                        .retain(|entry| !java::references(&runtime.path, &entry.path));
                    self.candidates.push(runtime.clone());
                    self.selected = Some(runtime);
                    self.error = None;
                }
                Ok(None) => {}
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
    }

    fn java_picker(&mut self, ui: &mut Ui) {
        let follow = text("沿用当前 Java 设置", "Use current Java settings");
        let recommended = self.recommended;
        let caption = |entry: &java::Runtime| {
            let mut label = format!(
                "Java {}  ·  {}  ·  {}",
                entry.version, entry.vendor, entry.arch
            );
            if recommended == Some(entry.major) {
                label.push_str("  ·  ");
                label.push_str(tr("推荐"));
            }
            label
        };
        let busy = self.scan.is_some() || self.custom.is_some();
        ui.horizontal(|ui| {
            let width = ui.available_width() - 46.;
            ui.add_enabled_ui(!busy, |ui| {
                combo("trial-runtime")
                    .width(width)
                    .truncate()
                    .selected_text(if busy {
                        tr("检测中…").to_owned()
                    } else {
                        self.selected
                            .as_ref()
                            .map_or_else(|| follow.to_owned(), caption)
                    })
                    .show_ui(ui, |ui| {
                        // 路径可以远长于当前分屏。只在弹层内裁切，悬停仍可分辨同版本的不同安装目录。
                        ui.set_max_width((width - 16.).max(120.));
                        ui.selectable_value(&mut self.selected, None, follow);
                        for runtime in &self.candidates {
                            // 同一构建可安装到多个位置；第二行展示真实路径，不按主版本合并。
                            let selected = self.selected.as_ref() == Some(runtime);
                            let title = caption(runtime);
                            let path = runtime.path.display().to_string();
                            let label = format!("{title}\n{path}");
                            let row = ui.add_sized(
                                [ui.available_width(), 48.],
                                Button::selectable(selected, ""),
                            );
                            row.widget_info(|| {
                                WidgetInfo::selected(
                                    WidgetType::SelectableLabel,
                                    row.enabled(),
                                    selected,
                                    &label,
                                )
                            });
                            let area = row.rect.shrink2(vec2(9., 3.));
                            let header = rect(area.left(), area.top(), area.width(), 21.);
                            line(ui, header, &title, 14., true, TEXT, Align::Min);
                            middle_line(
                                ui,
                                header.translate(vec2(0., 21.)),
                                &path,
                                13.,
                                false,
                                MUTED,
                            );
                            if row.on_hover_text(label).clicked() {
                                self.selected = Some(runtime.clone());
                            }
                        }
                    });
                if icon(
                    ui,
                    "folder",
                    text("选择本机 Java 程序", "Choose a Java executable"),
                )
                .clicked()
                {
                    self.custom = Some(Task::start(ui.ctx(), "核验本机 Java", |job| {
                        let Some(path) = rfd::FileDialog::new().pick_file() else {
                            return Ok(None);
                        };
                        job.check()?;
                        let runtime = java::probe(&path, job)?;
                        ensure!(runtime.compatible(0), "所选 Java 版本或架构不受支持。");
                        Ok(Some(runtime))
                    }));
                }
            });
        });
        if let Some(runtime) = &self.selected {
            let path = runtime.path.display().to_string();
            let (area, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), 21.), Sense::hover());
            if middle_line(ui, area, &path, 13., false, MUTED) {
                response.on_hover_text(path);
            }
        }
    }
}

impl Launcher {
    pub(super) fn open_trial(&mut self, item: Instance, retry: bool) {
        match Draft::load(self, item, retry) {
            Ok(draft) => self.trial = Some(draft),
            Err(error) => self.warn(error),
        }
    }

    pub(super) fn trial_dialog(&mut self, ctx: &Context) {
        let Some(mut draft) = self.trial.take() else {
            return;
        };
        draft.poll();
        let mut cancel = false;
        let mut run = false;
        let bounds = ctx.content_rect();
        let dialog = dialogs::modal("launch-trial").show(ctx, |ui| {
            ui.set_width((bounds.width() - 76.).clamp(285., 510.));
            dialogs::heading(ui, "java", draft.item.label(), MINT);
            ui.add_space(8.);
            // 矮窗只滚动参数区，取消和启动保持在同一位置，避免长参数把确认入口挤出窗口。
            ScrollArea::vertical()
                .id_salt("trial-options")
                .max_height((bounds.height() - 178.).clamp(112., 330.))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    draft.java_picker(ui);
                    ui.add_space(10.);
                    let memory = draft.jvm.memory.get_or_insert_with(java::Memory::default);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(text("堆内存", "Heap size"));
                        ui.add(
                            DragValue::new(&mut memory.mib)
                                .range(0..=i32::MAX as u32)
                                .speed(32)
                                .suffix(" MiB"),
                        );
                        ui.weak(if memory.mib == 0 {
                            tr("自动分配")
                        } else {
                            text("设为 0 自动分配", "Set to 0 for automatic")
                        });
                    });
                    ui.add_space(8.);
                    ui.label(tr("JVM 参数"));
                    ui.add(
                        TextEdit::multiline(draft.jvm.arguments.get_or_insert_with(String::new))
                            .desired_width(f32::INFINITY)
                            .desired_rows(3)
                            .font(face(14., false))
                            .hint_text(text(
                                "留空不附加自定义参数",
                                "Leave blank to omit custom options",
                            )),
                    );
                    if let Some(error) = &draft.error {
                        ui.colored_label(ERROR, error);
                    }
                });
            ui.add_space(12.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let idle = draft.scan.is_none() && draft.custom.is_none();
                run = ui
                    .add_enabled_ui(idle && self.can_launch(&draft.item), |ui| {
                        button(ui, "play", text("仅本次启动", "Launch once"), true).clicked()
                    })
                    .inner;
                cancel = button(ui, "", tr("取消"), false).clicked();
            });
        });
        if cancel || dialog.should_close() {
            return;
        }
        if run {
            // 与正式启动共用同一个参数解析器，在传给受管任务前就拒绝主类、重复堆参数等输入。
            let result = draft.jvm.build().and_then(|args| {
                let once = Override {
                    runtime: draft.selected.clone(),
                    memory: draft.jvm.memory.unwrap_or_default(),
                };
                self.start_with_options(draft.item.clone(), None, Some((once, args)))
            });
            match result {
                Ok(()) => return,
                Err(error) => draft.error = Some(format!("{error:#}")),
            }
        }
        self.trial = Some(draft);
    }
}
