//! 自动诊断只分析本轮脱敏证据。本地历史仅存受限摘要，导出必须经用户预览和选址。
mod bundle;
#[cfg(any(windows, test))]
mod hang;
mod documents;
mod inventory;
mod ledger;
mod panel;
mod run;
mod signature;
use super::*;
use crate::{
    locale::{english, tr},
    settings::Page as SettingsPage,
};
pub(super) use inventory::Inventory;
pub(super) use run::{Findings, Run};
pub(super) use signature::Signature;
pub(super) use panel::Panel;

// 只保留规则类型、实例身份、退出状态和一条脱敏证据，原始日志始终留在游戏目录。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    Heap,
    Reservation,
    NativeMemory,
    Native,
    #[cfg(unix)]
    Terminated,
    Java,
    Jvm,
    Dependency,
    Conflict,
    Mixin,
    Driver,
    Glfw,
    Files,
    Disk,
    Unknown,
}

pub(super) struct Report {
    pub(super) item: Instance,
    // 指纹与本轮实例一起保留，不能从之后启动的控制台重新推导旧报告。
    incident: ledger::Incident,
    sources: documents::Sources,
    status: String,
    cause: Cause,
    evidence: Option<(String, String)>,
    comparison: inventory::Comparison,
    java_hint: Option<String>,
    // 只在确实使用了外部库时记住当时的选项，应用修复前与当前值再次核对。
    custom_glfw: Option<crate::global::NativeLib>,
}

impl Report {
    pub(super) fn signature(&self) -> Option<Signature> {
        self.incident.event.signature.clone()
    }
}

/// 仅在创建隔离副本的后台任务中按需查询。最新一次没有指纹时不能偷用更早的另一种崩溃。
pub(super) fn last_signature(item: &Instance) -> Option<Signature> {
    match ledger::read(item) {
        Ok(mut events) => events.pop().and_then(|event| event.signature),
        Err(error) => {
            eprintln!("跳过无法核对的原实例崩溃索引，{error:#}");
            None
        }
    }
}

/// 版本差异本身不能证明崩溃原因。只说明本轮所选版本和游戏推荐版，不自动切换或下载。
fn java_hint(selected: u32, recommended: u32) -> Option<String> {
    (selected != recommended).then(|| {
        if english() {
            format!(
                "Java {selected} was selected. The game recommends Java {recommended}. Check the version in Instance Settings → Java."
            )
        } else {
            format!(
                "本次选用 Java {selected}，游戏推荐 Java {recommended}。请在「实例设置 → Java」中核对版本。"
            )
        }
    })
}

// 由具体错误签名判断问题，不能把普通的 Java 版本信息、模组清单或 GLFW 文件名误判为异常。
// 最近的明确错误优先。通用加载失败和类缺失只在缺少更具体线索时才使用。
fn classify(
    lines: impl Iterator<Item = (u64, bool, std::sync::Arc<str>)> + DoubleEndedIterator,
) -> (Cause, Option<u64>) {
    let mut secondary = None;
    for (number, _, text) in lines.rev() {
        let line = text.to_ascii_lowercase();
        let has = |terms: &[&str]| terms.iter().any(|s| line.contains(s));
        let cause = if has(&[
            "java.lang.outofmemoryerror: java heap space",
            "outofmemoryerror: gc overhead limit exceeded",
            "outofmemoryerror: requested array size exceeds vm limit",
        ]) {
            Cause::Heap
        } else if has(&[
            "could not reserve enough space for",
            "invalid maximum heap size",
            "invalid initial heap size",
        ]) {
            Cause::Reservation
        } else if has(&[
            "native memory allocation (malloc) failed",
            "native memory allocation (mmap) failed",
            "insufficient memory for the java runtime environment to continue",
            "unable to create native thread",
            "outofmemoryerror: direct buffer memory",
            "outofmemoryerror: metaspace",
        ]) {
            Cause::NativeMemory
        } else if has(&[
            "unsupportedclassversionerror",
            "compiled by a more recent version of the java runtime",
            "unsupported major.minor version",
        ]) {
            Cause::Java
        } else if has(&[
            "unrecognized vm option",
            "unrecognized option:",
            "improperly specified vm option",
        ]) {
            Cause::Jvm
        } else if has(&[
            "duplicate mods found",
            "duplicatemodsexception",
            "duplicate mod id",
            "found duplicate mods",
            "incompatible mod set!",
            "incompatible mods found!",
        ]) {
            Cause::Conflict
        } else if has(&[
            "missing mandatory dependencies",
            "missing or unsupported mandatory dependencies",
            "requires a version of",
            "missing dependency:",
            "missing required mod",
        ]) || (line.contains("requires") && line.contains("which is missing"))
        {
            Cause::Dependency
        } else if has(&[
            "glfw error 65542",
            "glfw error 65543",
            "driver does not appear to support opengl",
            "pixel format not accelerated",
        ]) {
            Cause::Driver
        } else if has(&[
            "failed to load library: glfw",
            "failed to load library: libglfw",
            "could not load glfw",
            "指定的 glfw 库文件无效",
        ]) || (line.contains("unsatisfiedlinkerror") && line.contains("glfw"))
        {
            Cause::Glfw
        } else if has(&[
            "no space left on device",
            "there is not enough space on the disk",
            "磁盘空间不足",
        ]) {
            Cause::Disk
        } else if has(&[
            "could not find or load main class net.minecraft.client.main.main",
            "classnotfoundexception: net.minecraft.client.main.main",
            "invalid or corrupt jarfile",
        ]) {
            Cause::Files
        } else {
            if has(&[
                "exception_access_violation (0xc0000005)",
                "a fatal error has been detected by the java runtime environment",
                "sigsegv (0xb)",
                "sigbus (0x",
            ]) {
                secondary.get_or_insert((Cause::Native, Some(number)));
            } else if has(&[
                "mixin apply failed",
                "mixintransformererror",
                "mixin injection failed",
                "invalidmixinexception",
            ]) {
                secondary.get_or_insert((Cause::Mixin, Some(number)));
            }
            continue;
        };
        return (cause, Some(number));
    }
    secondary.unwrap_or((Cause::Unknown, None))
}

// 与日志内容分离，按钮和提示由启动器提供，模组打印的文本不能构造网址、命令或路径。
fn text(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}
impl Cause {
    fn explanation(self) -> (&'static str, &'static str) {
        match self {
            Self::Heap => (
                text("Java 堆内存不足", "Java heap exhausted"),
                text(
                    "检查系统可用内存，适当调高此实例的内存分配。若同一场景反复出现，请检查最近添加的模组和资源包。",
                    "Check available RAM and increase this instance’s allocation if possible. If it keeps happening, review recent mods and resource packs.",
                ),
            ),
            Self::Reservation => (
                text("Java 无法预留内存", "Java could not reserve memory"),
                text(
                    "调低此实例的内存分配或切回自动，并检查 Java 架构是否与系统匹配。",
                    "Lower this instance’s allocation or switch to automatic. Check the Java architecture.",
                ),
            ),
            Self::NativeMemory => (
                text("Java 堆外资源不足", "JVM resource limit reached"),
                text(
                    "关闭占用内存较大的程序，为系统和本机库留出空间。检查线程、元空间或直接内存限制。",
                    "Free up system memory and check thread, metaspace and direct memory limits.",
                ),
            ),
            Self::Native => (
                text("JVM 或本机库异常", "JVM or native library crash"),
                text(
                    "在其他日志中检查 hs_err_pid 的 Problematic frame。若指向显卡驱动，请更新驱动。若指向 Java，请换用匹配的运行时，避免从不明来源下载单独的动态库。",
                    "Check the Problematic frame in hs_err_pid under Other logs. Update the graphics driver or switch to a compatible Java runtime as indicated. Avoid untrusted libraries.",
                ),
            ),
            #[cfg(unix)]
            Self::Terminated => (
                text("游戏进程被终止", "Game process terminated"),
                text(
                    "检查系统日志、资源限制和外部进程管理工具。仅凭终止信号无法确认是否内存不足。",
                    "Check system logs, resource limits and external process managers. The signal alone does not confirm a memory shortage.",
                ),
            ),
            Self::Java => (
                text(
                    "Java 无法加载此字节码版本",
                    "Unsupported Java class version",
                ),
                text(
                    "核对实例要求的 Java 主版本。若已匹配，请检查模组是否需要更高的 Java 版本。",
                    "Check the required Java version. A mod may have been built for a newer runtime.",
                ),
            ),
            Self::Jvm => (
                text("JVM 参数不受支持", "Unsupported JVM option"),
                text(
                    "核对当前 Java 支持的参数，移除最近添加的不兼容参数。",
                    "Review custom JVM arguments and remove options unsupported by this Java runtime.",
                ),
            ),
            Self::Conflict => (
                text("模组不兼容或重复", "Incompatible or duplicate mods"),
                text(
                    "核对冲突和模组编号，停用重复版本。修改前请备份存档。",
                    "Check conflicts and mod IDs, then disable duplicates. Back up your worlds before making changes.",
                ),
            ),
            Self::Dependency => (
                text("模组依赖不满足", "Unsatisfied mod dependency"),
                text(
                    "核对 Minecraft 和加载器版本，在模组管理中用扳手工具检查缺失的依赖。安装前请核对来源和版本。",
                    "Check Minecraft and loader versions. Use the wrench in Mods to check missing dependencies and verify their source and version before installing.",
                ),
            ),
            Self::Mixin => (
                text("模组注入失败", "Mixin application failed"),
                text(
                    "核对日志中 Mixin 所属模组和加载器的版本。可在模组管理中用扳手工具创建副本，二分排查冲突。",
                    "Check the mod providing this mixin and the loader version. Use the wrench in Mods to isolate conflicts on a separate copy.",
                ),
            ),
            Self::Driver => (
                text("无法创建 OpenGL 上下文", "OpenGL context unavailable"),
                text(
                    "检查显卡是否支持游戏所需的 OpenGL 版本，更新显卡驱动。使用远程桌面时请在本机重试。",
                    "Check GPU OpenGL support and update your graphics driver. If connected remotely, try a local session.",
                ),
            ),
            Self::Glfw => (
                text("GLFW 加载失败", "Could not load GLFW"),
                text(
                    "在游戏设置的「微调」中检查系统 GLFW 路径和库架构，或使用游戏附带的库。",
                    "Check the system GLFW path and architecture under Game → Tweaks, or use the bundled library.",
                ),
            ),
            Self::Files => (
                text(
                    "游戏主类或程序包加载失败",
                    "Game class or archive unavailable",
                ),
                text(
                    "校验并修复会重新检查此版本的游戏文件。若异常来自模组，请核对它对应的版本。",
                    "Verify and repair the game files. If the error refers to a mod, check its version.",
                ),
            ),
            Self::Disk => (
                text("可用磁盘空间不足", "Not enough disk space"),
                text(
                    "检查游戏目录和临时目录所在磁盘的剩余空间，腾出空间后再启动。",
                    "Check free space on the game and temporary drives before trying again.",
                ),
            ),
            Self::Unknown => (
                text("游戏异常退出", "Game exited unexpectedly"),
                text(
                    "本次输出没有明确的故障特征。查看实时日志，或在实例设置的其他日志中打开崩溃报告。",
                    "No specific cause was identified. Check the live log or open the crash report in the instance logs.",
                ),
            ),
        }
    }
}

impl Launcher {
    pub(super) fn diagnose_game(
        &mut self,
        item: &Instance,
        status: std::process::ExitStatus,
        options: &crate::global::Global,
        findings: Findings,
    ) {
        let Findings {
            incident,
            sources,
            cause,
            evidence,
            comparison,
            java_hint,
        } = findings;
        // 二分排错仅取本轮副本确实产生的指纹作为旁证，绝不代替用户提交复现结论。
        self.doctor_crash(item, incident.event.signature.clone());
        let status = match status.code() {
            #[cfg(windows)]
            Some(code) if code < -1 => format!(
                "{} {code} (0x{:08X})",
                text("退出码", "Exit code"),
                code as u32
            ),
            Some(code) => format!("{} {code}", text("退出码", "Exit code")),
            None => status.to_string(),
        };
        self.diagnoses.push_back(Report {
            item: item.clone(),
            incident,
            sources,
            status,
            cause,
            evidence,
            comparison,
            java_hint,
            custom_glfw: (cause == Cause::Glfw && options.glfw.enabled)
                .then(|| options.glfw.clone()),
        });
        self.ctx.request_repaint();
    }

    pub(super) fn show_diagnosis(&mut self, ctx: &Context) {
        let Some(report) = self.diagnoses.front() else {
            return;
        };
        let item = &report.item;
        let current = self.lib.instance(&item.id) == Some(item);
        let (title, advice) = report.cause.explanation();
        // 修复只作用于发生故障的那个实例，退出后命令结束前仍按占用处理。
        let can_restore = report
            .custom_glfw
            .as_ref()
            .is_some_and(|saved| self.lib.game_options(&item.id).glfw == *saved)
            && !self.settings.uses_instance(&item.id);
        let mut close = false;
        let mut log = false;
        let mut fix = false;
        let mut recover = false;
        let mut test = false;
        // 临时重试和恢复副本是两条独立路径；运行中的实例或已被替换的同名目录都不能重试。
        let can_retry = current && self.can_launch(item);
        let mut retry = false;
        let mut show_history = false;
        let mut bundle = false;
        let comparison = &report.comparison;
        // 与实例历史入口保持相同的互斥规则，避免覆盖尚未处理的另一个弹窗。
        let can_recover = current
            && self.history.is_none()
            && self.history_change.is_none()
            && self.transfer.is_none()
            && self.can_move_after_settings(item);
        let action = match report.cause {
            Cause::Heap | Cause::Reservation | Cause::NativeMemory | Cause::Jvm => {
                Some(("memory", tr("内存与 JVM"), Some(SettingsPage::Jvm)))
            }
            Cause::Java => Some(("java", tr("选择 Java"), Some(SettingsPage::Java))),
            Cause::Conflict | Cause::Dependency | Cause::Mixin => {
                Some(("mods", tr("模组管理"), Some(SettingsPage::Mods)))
            }
            Cause::Glfw if can_restore => {
                Some(("reset", text("改用游戏自带 GLFW", "Use bundled GLFW"), None))
            }
            Cause::Glfw => Some(("gear", tr("游戏"), Some(SettingsPage::Game))),
            Cause::Files => Some(("repair", tr("校验并修复"), None)),
            Cause::Unknown if comparison.mods_changed => {
                Some(("mods", tr("模组管理"), Some(SettingsPage::Mods)))
            }
            // 没有更具体的故障线索时，沿用诊断窗口的主操作，直接进入出错实例的 Java 设置。
            Cause::Unknown if report.java_hint.is_some() => {
                Some(("java", tr("选择 Java"), Some(SettingsPage::Java)))
            }
            Cause::Unknown | Cause::Native => {
                Some(("log", tr("其他日志"), Some(SettingsPage::Logs)))
            }
            _ => None,
        };
        let dialog = dialogs::modal("game-diagnosis").show(ctx, |ui| {
            let width = 635f32.min((ctx.content_rect().width() - 60.).max(250.));
            ui.set_width(width);
            dialogs::heading(ui, "notice", title, AMBER);
            let info = format!("{}   ·   {}", item.label(), report.status);
            // 低频导出与历史留在信息行左侧，实例长名称在剩余空间截断，不挤占修复和试跑按钮。
            ui.horizontal(|ui| {
                if current {
                    show_history = icon(ui, "show-versions", text("崩溃历史", "Crash history")).clicked();
                    bundle = icon(ui, "package", text("生成脱敏诊断包预览", "Preview redacted diagnostics")).clicked();
                }
                ui.add(Label::new(RichText::new(&info).color(MUTED)).truncate()).on_hover_text(info);
            });
            ui.add_space(6.);
            // 建议、取证及副本说明共享可滚动正文；矮窗仍保留底部操作区和两行换行空间。
            let reserve = if width < 420. { 271. } else { 233. };
            ScrollArea::vertical()
                .id_salt(("diagnosis-body", &item.uuid, report.incident.event.at))
                .max_height((ctx.content_rect().height() - reserve).clamp(64., 382.))
                .show(ui, |ui| {
                    if let Some(signature) = &report.incident.event.signature {
                        ui.horizontal_wrapped(|ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(format!("{}  ·  {}", signature.label, signature.short()))
                                        .strong(),
                                )
                                .selectable(true),
                            );
                            if report.incident.count > 1 {
                                let count = report.incident.count;
                                let badge = if english() {
                                    format!("{count} matching crashes")
                                } else {
                                    format!("同类故障 {count} 次")
                                };
                                let response = ui.colored_label(AMBER, badge);
                                if let Some(first) = report
                                    .incident
                                    .first
                                    .and_then(|at| jiff::Timestamp::from_millisecond(at).ok())
                                {
                                    response.on_hover_text(format!(
                                        "{}  {}",
                                        text("记录内首次出现", "First recorded"),
                                        first.strftime("%Y-%m-%d %H:%M UTC")
                                    ));
                                }
                            }
                        });
                    }
                    if !report.incident.saved {
                        ui.colored_label(
                            AMBER,
                            text(
                                "未能保存本次崩溃摘要。",
                                "Could not save this crash summary.",
                            ),
                        );
                    }
                    if !report.incident.changes.is_empty() {
                        ui.strong(text(
                            "与上次同类故障相比",
                            "Since the previous matching crash",
                        ));
                        for change in &report.incident.changes {
                            ui.add(Label::new(RichText::new(change).color(AMBER)).wrap());
                        }
                    }
                    // 字节码错误的通用建议已经要求核对版本，有本次具体版本时只显示一次。
                    if report.cause != Cause::Java || report.java_hint.is_none() {
                        ui.add(Label::new(advice).wrap());
                    }
                    if let Some(hint) = &report.java_hint {
                        ui.add(Label::new(hint).wrap());
                    }
                    // 只展示本次命中的脱敏输出，不按行号查询之后可能已替换的控制台。
                    if report.evidence.is_some()
                        || !comparison.changes.is_empty()
                        || comparison.stable.is_some()
                    {
                        ui.add_space(4.);
                        ui.scope(|ui| {
                            if let Some((source, line)) = &report.evidence {
                                ui.label(RichText::new(source).strong());
                                ui.add(
                                    Label::new(RichText::new(line).color(MUTED))
                                        .wrap()
                                        .selectable(true),
                                );
                            }
                            if !comparison.changes.is_empty() || comparison.stable.is_some() {
                                ui.add_space(4.);
                                let heading = if comparison.stable.is_some() {
                                    text("与上次正常退出时相比", "Since last successful exit")
                                } else {
                                    text(
                                        "与上次启动相比 · 仅供排查",
                                        "Changes since last launch · possible leads",
                                    )
                                };
                                ui.label(RichText::new(heading).strong());
                                if comparison.changes.is_empty() {
                                    ui.colored_label(
                                        MUTED,
                                        text(
                                            "未检测到运行版本、堆上限或启用模组变化。",
                                            "No version, heap limit or active mod changes detected.",
                                        ),
                                    );
                                }
                                for change in &comparison.changes {
                                    ui.add(Label::new(RichText::new(change).color(MUTED)).truncate())
                                        .on_hover_text(change);
                                }
                            }
                        });
                    }
                    ui.add_space(10.);
                    // 单独说明副本范围。这里只发布精简副本，玩家仍需自己选择账号并启动。
                    if let Some(plan) = &comparison.test
                        && current
                    {
                        let n = plan.excluded();
                        let summary = if english() {
                            format!("A test copy skips {n} added mods and omits worlds and settings.")
                        } else {
                            format!("测试副本将排除新增的 {n} 个模组，不复制存档和设置。")
                        };
                        ui.horizontal_wrapped(|ui| {
                            test = ui
                                .add_enabled_ui(can_recover, |ui| {
                                    button(ui, "copy", text("创建测试副本", "Create test copy"), false)
                                })
                                .inner
                                .on_disabled_hover_text(text(
                                    "请等待相关任务结束，可从实时日志重新打开本次诊断。",
                                    "Wait for pending tasks. Reopen this report from the live log.",
                                ))
                                .clicked();
                            ui.add(Label::new(RichText::new(summary).color(MUTED)).wrap());
                        });
                        ui.add_space(6.);
                    }
                });
            ui.add_space(5.);
            ui.with_layout(
                Layout::right_to_left(Align::Center).with_main_wrap(true),
                |ui| {
                    if let Some((icon, label, page)) = action {
                        let enabled = current
                            && (page.is_some()
                                || (!self.instance_busy(item)
                                    && (report.cause != Cause::Files || self.can_repair(item))));
                        ui.add_enabled_ui(enabled, |ui| {
                            fix = button(ui, icon, label, true).clicked()
                        });
                    }
                    // 沿用可换行的操作区，低分辨率下也不让重试按钮挤占日志和关闭入口。
                    if can_retry {
                        retry = button(ui, "play", text("临时重试…", "Retry once…"), false).clicked();
                    }
                    if current {
                        ui.add_enabled_ui(can_recover, |ui| {
                            recover = button(
                                ui,
                                "history",
                                text("恢复快照…", "Restore snapshot…"),
                                false,
                            )
                            .on_hover_text(text(
                                "核对快照和存档后再确认恢复",
                                "Review the snapshot and worlds before restoring",
                            ))
                            .clicked();
                        })
                        .response
                        .on_disabled_hover_text(text(
                            "请等待相关任务结束，可从实时日志重新打开本次诊断。",
                            "Wait for pending tasks. Reopen this report from the live log.",
                        ));
                    }
                    if current && self.consoles.contains_key(&item.id) {
                        log = icon(ui, "terminal", tr("实时日志")).clicked();
                    }
                    close = icon(ui, "close", tr("关闭")).clicked();
                },
            );
        });
        if close || dialog.should_close() || log || fix || recover || test || retry || show_history || bundle {
            let Some(report) = self.diagnoses.pop_front() else {
                return;
            };
            let item = report.item.clone();
            // 仅向下一帧交接发起请求的实例。原报告先保留，查看历史或取消导出后仍能重新打开。
            if current && show_history {
                Self::request_crash_history(ctx, &item);
            }
            if current && bundle {
                Self::request_live_bundle(ctx, &item);
            }
            // 先移出诊断队列再交给单次启动窗口；关闭试跑仍能从本轮日志找回原报告。
            if retry && can_retry {
                self.open_trial(item.clone(), true);
            }
            if can_recover && (recover || test) {
                // 只退出目标实例的普通设置，走与用户返回相同的草稿校验；失败时回到编辑器，
                // 报告和测试计划仍能从本轮日志找回。独立 Java 补选不会被强制关闭。
                if self.settings.page_scope() == Some(item.id.as_str())
                    && let Err(error) = self.settings.leave_page(&mut self.lib)
                {
                    self.saved_reports.insert(item.id.clone(), report);
                    self.warn(error);
                    return;
                }
                if !self.can_move_instance(&item) || self.lib.instance(&item.id) != Some(&item) {
                    self.saved_reports.insert(item.id.clone(), report);
                    self.warn("实例状态已变化，请从实时日志重新打开诊断。");
                    return;
                }
                self.leave_transfer();
                if recover {
                    self.open_recovery(&item, report.comparison.stable.clone());
                } else if let Some(plan) = report.comparison.test.clone() {
                    let result =
                        self.start_history(item.clone(), history::Operation::StableTest(plan));
                    self.report(result);
                }
            }
            if log && current {
                self.open_console(&item.id);
            }
            if fix && current {
                self.leave_transfer();
                if let Some((_, _, Some(page))) = action {
                    self.open_settings(&item.id, Some(page));
                } else if report.cause == Cause::Files && self.can_repair(&item) {
                    self.download(GameRequest::Repair(item.clone()));
                } else if report.cause == Cause::Glfw && can_restore && !self.instance_busy(&item) {
                    // 保留原始路径，用户可以随时在「微调」里重新启用。全局和其他实例不受影响。
                    let mut local = self
                        .lib
                        .game_overrides(&item.id)
                        .cloned()
                        .unwrap_or_default();
                    local.glfw.enabled = Some(false);
                    let result = self.lib.set_game_overrides(&item.id, &local);
                    self.report(result);
                }
            }
            // 保留最近一轮脱敏报告，不额外落盘，也不允许同名替换的实例接管该计划。
            if current {
                self.saved_reports.insert(item.id, report);
            }
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
#[test]
fn distinguishes_game_crash_causes() {
    // 高于或低于推荐版都只补充排查信息，版本相同时不重复提示，也不能据此认定故障原因。
    assert!(java_hint(17, 17).is_none());
    for (selected, recommended) in [(21, 17), (17, 21)] {
        let hint = java_hint(selected, recommended).expect("跨版本异常退出应提示核对 Java");
        assert!(hint.contains("Java 21") && hint.contains("Java 17"));
    }
    let console = game::Console::default();
    console.push("Java version 21; GLFW library glfw.dll loaded", false);
    assert_eq!(
        classify(console.lines().into_iter()),
        (Cause::Unknown, None)
    );
    console.push("java.lang.OutOfMemoryError: Java heap space", true);
    assert_eq!(
        classify(console.lines().into_iter()),
        (Cause::Heap, Some(2))
    );
    console.push("Could not reserve enough space for object heap", true);
    assert_eq!(
        classify(console.lines().into_iter()),
        (Cause::Reservation, Some(3))
    );
    console.push("GLFW error 65542: WGL", true);
    assert_eq!(
        classify(console.lines().into_iter()),
        (Cause::Driver, Some(4))
    );
}
