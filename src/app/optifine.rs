//! 新建和切换 Forge 组件共用选择器。只有勾选后才访问 OptiFine 官网。
use super::*;
use crate::{
    game::optifine::{self, Build},
    locale::tr,
};

#[derive(Default)]
pub(crate) struct OptiFinePicker {
    enabled: bool,
    task: Option<Task<Vec<Build>>>,
    builds: Vec<Build>,
    selected: usize,
    failed: bool,
}

impl OptiFinePicker {
    pub fn ready(&self) -> bool {
        !self.enabled || self.builds.get(self.selected).is_some()
    }

    pub fn file(&self) -> Option<String> {
        self.builds
            .get(self.selected)
            .map(|build| build.file.clone())
    }

    fn fetch(&mut self, ctx: &Context, mc: &str) {
        let mc = mc.to_owned();
        self.failed = false;
        self.task = Some(Task::start(ctx, "获取 OptiFine 版本", move |job| {
            optifine::versions(&mc, job)
        }));
    }

    fn update(&mut self, builds: Vec<Build>, forge: &str) {
        // 官网同一类型按新到旧排列，优先已标注的构建，其次偏好正式版。
        self.selected = builds
            .iter()
            .enumerate()
            .min_by_key(|(_, b)| (!b.matches(forge), b.preview()))
            .map_or(0, |(i, _)| i);
        self.builds = builds;
    }

    pub fn show(&mut self, ui: &mut Ui, row: Rect, mc: &str, forge: &str) {
        if let Some(result) = Task::take(&mut self.task) {
            match result {
                Ok(builds) => self.update(builds, forge),
                Err(error) => {
                    eprintln!("获取 OptiFine 版本失败，{error:#}");
                    self.failed = true;
                }
            }
        }
        let mut pane = ui.new_child(
            UiBuilder::new()
                .id_salt(("optifine", mc, forge))
                .max_rect(row.shrink2(vec2(12., 0.)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        let ui = &mut pane;
        if ui
            .add(pixel_check(&mut self.enabled, "OptiFine"))
            .on_hover_text(tr("从 OptiFine 官网下载并作为 Forge 模组安装"))
            .changed()
        {
            if self.enabled {
                self.fetch(ui.ctx(), mc);
            } else {
                *self = Self::default();
            }
        }
        if !self.enabled {
            ui.weak(tr("可选"));
        } else if self.task.is_some() {
            ui.spinner();
        } else if self.failed {
            if ui.button(tr("获取失败，点击重试")).clicked() {
                self.fetch(ui.ctx(), mc);
            }
        } else if self.builds.is_empty() {
            ui.weak(tr("暂无兼容版本"));
        } else {
            let caption = |build: &Build| {
                let text = format!("{} · Forge {}", build.label, build.forge);
                RichText::new(text).color(if build.matches(forge) { TEXT } else { AMBER })
            };
            let tip = tr("显示官网标注的 Forge 版本，橙色表示与所选构建不同，可能不兼容。");
            combo("optifine-version")
                .width(ui.available_width().min(300.))
                .selected_text(caption(&self.builds[self.selected]))
                .show_ui(ui, |ui| {
                    for (index, build) in self.builds.iter().enumerate() {
                        ui.selectable_value(&mut self.selected, index, caption(build))
                            .on_hover_text(tip);
                    }
                })
                .response
                .on_hover_text(tip);
        }
    }
}

#[test]
fn optifine_is_optional_and_prefers_matching_build() {
    let mut picker = OptiFinePicker::default();
    assert!(picker.ready() && picker.file().is_none() && picker.task.is_none());
    picker.enabled = true;
    assert!(!picker.ready());
    let builds = || {
        ["other.jar", "preview_matching.jar", "matching.jar"]
            .into_iter()
            .map(|file| Build {
                file: file.into(),
                label: file.into(),
                forge: if file == "other.jar" {
                    "47.2.0"
                } else {
                    "47.2.18"
                }
                .into(),
            })
    };
    picker.update(builds().take(2).collect(), "47.2.18");
    assert_eq!(picker.file().as_deref(), Some("preview_matching.jar"));
    picker.update(builds().collect(), "47.2.18");
    assert_eq!(picker.file().as_deref(), Some("matching.jar"));
}
