//! 全局设置中的便携工具。任务完成后只展示差异，用户核对并明确确认后才会提交导入。
use super::{about::entry, widgets};
use crate::{
    app::Launcher,
    design::*,
    job::Task,
    library::portable::{Preferences, Report},
    locale::{Language, english, tr},
};
use anyhow::Result;
use egui::*;

#[derive(Default)]
pub(super) struct Portable {
    task: Option<Task<Outcome>>,
    outcome: Outcome,
    applied: bool,
    error: String,
}

#[derive(Default)]
enum Outcome {
    #[default]
    Idle,
    Preview(Preferences, Preferences),
    Checked(Report),
}

impl Portable {
    /// 在外层窗口销毁全局草稿，防止切换标签时将旧设置写回刚导入的偏好。
    pub(super) fn take_applied(&mut self) -> bool {
        std::mem::take(&mut self.applied)
    }

    pub(super) fn show(&mut self, ui: &mut Ui, app: &mut Launcher) {
        if let Err(err) = self.draw(ui, app) {
            self.error = format!("{err:#}");
            eprintln!("便携设置操作失败，{}", self.error);
        }
        if !self.error.is_empty() {
            ui.add(Label::new(RichText::new(&self.error).color(ERROR)).wrap());
        }
    }

    fn draw(&mut self, ui: &mut Ui, app: &mut Launcher) -> Result<()> {
        // 选择器与磁盘扫描共享一个任务槽。取消或关窗将丢弃结果，绝不会在后台修改启动器配置。
        if let Some(result) = Task::take(&mut self.task) {
            self.outcome = result?;
        }
        if let Some(task) = &self.task {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(task.job.snapshot().phase);
            });
            return Ok(());
        }
        if let Outcome::Preview(old, next) = &self.outcome {
            let same = old == next;
            let mut cancel = false;
            ui.horizontal(|ui| {
                cancel = icon(ui, "back", tr("取消")).clicked();
                ui.label(
                    RichText::new(if same {
                        tr("设置相同，无需导入")
                    } else {
                        tr("导入设置")
                    })
                    .font(face(16., true))
                    .color(TEXT),
                );
            });
            if cancel
                || (accepts_shortcuts(ui)
                    && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)))
            {
                self.outcome = Outcome::Idle;
                self.error.clear();
                ui.ctx().request_repaint();
            } else if !same {
                differences(ui, old, next);
                ui.add_space(8.);
                if button(ui, "check", tr("确认导入"), true).clicked() {
                    app.lib.apply_preferences(old, next)?;
                    self.applied = true;
                    self.error.clear();
                    self.outcome = Outcome::Idle;
                    ui.ctx().request_repaint();
                }
            }
            return Ok(());
        }
        let import = entry(
            ui,
            "download",
            tr("导入设置"),
            tr("预览差异后再导入"),
            "folder",
            true,
        );
        let export = entry(
            ui,
            "upload",
            tr("导出设置"),
            tr("语言、窗口、控制台、时长显示、内存和下载偏好"),
            "folder",
            true,
        );
        let inspect = entry(
            ui,
            "inspect",
            tr("便携目录检查"),
            tr("检查目录、实例和依赖路径"),
            "forward",
            true,
        );
        if import || export || inspect {
            self.error.clear();
            self.outcome = Outcome::Idle;
            if inspect {
                let plan = app.lib.migration_plan();
                self.task = Some(Task::start(
                    ui.ctx(),
                    tr("正在检查便携目录…"),
                    move |job| Ok(Outcome::Checked(plan.inspect(job)?)),
                ));
            } else {
                let old = app.lib.preferences()?;
                self.task = Some(Task::start(
                    ui.ctx(),
                    tr("正在等待选择文件…"),
                    move |job| {
                        let chooser = rfd::FileDialog::new().add_filter("KoLauncher", &["json"]);
                        if import {
                            if let Some(path) = chooser.set_title(tr("导入设置")).pick_file() {
                                job.check()?;
                                return Ok(Outcome::Preview(old, Preferences::load(&path)?));
                            }
                        } else if let Some(path) = chooser
                            .set_title(tr("导出设置"))
                            .set_file_name("KoLauncher-settings.json")
                            .save_file()
                        {
                            job.check()?;
                            old.export(&path, job)?;
                        }
                        Ok(Outcome::Idle)
                    },
                ));
            }
            ui.ctx().request_repaint();
        }
        if let Outcome::Checked(report) = &self.outcome {
            ui.separator();
            let folders = if report.java {
                "data/ · config/ · java/"
            } else {
                "data/ · config/"
            };
            let count = report.instances;
            let hint = if english() {
                format!("{count} instances · Close games and launcher before copying {folders}")
            } else {
                format!("已识别 {count} 个实例 · 退出游戏和启动器后一起复制 {folders}")
            };
            ui.add(Label::new(RichText::new(hint).color(MINT)).wrap());
            for warning in &report.warnings {
                ui.add(Label::new(RichText::new(warning).color(AMBER)).wrap());
            }
        }
        Ok(())
    }
}

/// 只画变化行。值列共用固定比例，窄窗口截短项名，完整内容可悬停查看。
fn differences(ui: &mut Ui, old: &Preferences, next: &Preferences) {
    let mut row = |title: &str, before: String, after: String| {
        if before == after {
            return;
        }
        let area = widgets::slot(ui, 26.);
        let col = (area.width() * 0.28).min(150.);
        let x = area.right() - col * 2.;
        line(
            ui,
            rect(area.left(), area.top(), x - area.left() - 4., 26.),
            title,
            14.,
            false,
            TEXT,
            Align::Min,
        );
        line(
            ui,
            rect(x, area.top(), col - 4., 26.),
            &before,
            14.,
            false,
            MUTED,
            Align::Center,
        );
        line(
            ui,
            rect(x + col, area.top(), col - 4., 26.),
            &after,
            14.,
            false,
            MINT,
            Align::Center,
        );
        ui.interact(area, ui.id().with(title), Sense::hover())
            .on_hover_text(format!("{title} · {before} → {after}"));
    };
    row("", tr("当前值").into(), tr("导入值").into());
    let language = |lang| match lang {
        Language::En => "English".into(),
        Language::ZhCn => "简体中文".into(),
    };
    row(
        tr("界面语言"),
        language(old.language),
        language(next.language),
    );
    let window = |v: &Preferences| format!("{} × {}", v.width, v.height);
    row(tr("游戏窗口"), window(old), window(next));
    let memory = |mib| {
        if mib == 0 {
            tr("自动分配").to_owned()
        } else {
            format!("{mib} MiB")
        }
    };
    row(
        tr("内存分配"),
        memory(old.memory_mib),
        memory(next.memory_mib),
    );
    row(
        tr("下载并发数"),
        old.parallelism.to_string(),
        next.parallelism.to_string(),
    );
    // 对比每类实际偏好，能看到都是分类模式时具体改变了哪一项。
    for kind in crate::game::DownloadKind::ALL {
        let source = |prefs: &Preferences| if prefs.mirror.mirror(kind) { "BMCLAPI" } else { tr("官方源") }.to_owned();
        row(kind.label(), source(old), source(next));
    }
    for (title, before, after) in [
        ("启动时最大化游戏窗口", old.maximize, next.maximize),
        (
            "游戏窗口出现时隐藏启动器",
            old.hide_launcher,
            next.hide_launcher,
        ),
        (
            "游戏关闭时退出启动器",
            old.quit_launcher,
            next.quit_launcher,
        ),
        ("游戏启动时显示控制台", old.show_console, next.show_console),
        (
            "游戏崩溃时显示控制台",
            old.crash_console,
            next.crash_console,
        ),
        ("游戏退出时隐藏控制台", old.hide_console, next.hide_console),
        ("显示单个实例的游戏时长", old.show_time, next.show_time),
        ("记录每个实例的游戏时长", old.record_time, next.record_time),
        ("显示所有实例的总时长", old.show_total, next.show_total),
        ("始终以小时为单位显示", old.hours_only, next.hours_only),
    ] {
        let state = |on| tr(if on { "已开启" } else { "已关闭" }).to_owned();
        row(tr(title), state(before), state(after));
    }
}
