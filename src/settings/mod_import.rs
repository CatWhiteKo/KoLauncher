//! 本地模组导入。后台只复制到本次专用暂存区，回到原实例且仍允许新增时才发布模组。
use crate::{
    design::{MINT, MUTED, Tone, btn, centered, glyph},
    job::{Job, Task},
    library::{DirectoryId, Instance, identify_directory},
    packs::{LocalJar, local_file_key, safe_relative},
};
use anyhow::{Context as _, Result, ensure};
use egui::{Rect, Sense, Ui};
use std::{collections::HashSet, fs, path::Path};
use tempfile::TempDir;

#[derive(Default)]
pub(crate) struct Import {
    task: Option<Task<Option<Batch>>>,
}

struct Batch {
    game: DirectoryId,
    stage: TempDir,
    staging_id: DirectoryId,
    jars: Vec<(String, LocalJar)>,
    versions: Vec<crate::packs::managed::history::Version>,
}

/// 同时核对启用和停用文件。目录或链接占用了相同名称也视为冲突，不尝试替换。
fn available(mods: &Path, names: &HashSet<String>) -> Result<()> {
    for entry in fs::read_dir(mods)? {
        let name = entry?.file_name();
        let Some(name) = name.to_str() else { continue };
        let key = local_file_key(name);
        let base = key.strip_suffix(".disabled").unwrap_or(&key);
        ensure!(
            !names.contains(base),
            "已存在同名模组 {name}，未覆盖现有文件。"
        );
    }
    Ok(())
}

impl Batch {
    fn select(item: &Instance, start: &Path, job: &Job) -> Result<Option<Self>> {
        // 指定的快速访问目录只改变选择器起点，导入目标始终是打开时的实例。
        let mut picker = rfd::FileDialog::new();
        if start.is_dir() {
            picker = picker.set_directory(start);
        }
        let Some(paths) = picker
            .set_title("导入本地模组")
            .add_filter("Java 模组", &["jar"])
            .pick_files()
        else {
            return Ok(None);
        };
        job.check()?;
        if paths.is_empty() {
            return Ok(None);
        }
        // 保留实例目录和 .minecraft 的真实身份。只有文件选择完成后才持有句柄。
        let _guards = item.cover_guard()?;
        let folder = item.game_dir();
        let (_game, game) = identify_directory(&folder)?;
        let mut names = HashSet::new();
        let mut sources = Vec::new();
        for path in paths {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .context("模组文件名无法识别。")?
                .to_owned();
            let key = local_file_key(&name);
            ensure!(
                name.len() > 4
                    && key.ends_with(".jar")
                    && safe_relative(&name)
                    && safe_relative(&format!("{name}.disabled")),
                "模组文件名无效或过长，{name}"
            );
            ensure!(names.insert(key), "所选模组中有同名文件 {name}。");
            sources.push((name, path));
        }
        let mods = folder.join("mods");
        if fs::symlink_metadata(&mods).is_ok() {
            let _guard = identify_directory(&mods)?;
            available(&mods, &names)?;
        }
        // 不在 mods 内逐个写入，避免游戏启动、目录刷新或中途取消时看到半份 JAR。
        let stage = tempfile::Builder::new()
            .prefix(".ko-import-")
            .tempdir_in(&folder)?;
        let (_stage, staging_id) = identify_directory(stage.path())?;
        let mut jars = Vec::with_capacity(sources.len());
        let mut versions = Vec::new();
        let total = sources.len();
        for (name, source) in sources {
            job.check()?;
            job.progress("校验本地模组", jars.len(), total);
            let jar = LocalJar::stage(&source, &stage.path().join(&name), job)
                .with_context(|| format!("无法导入 {name}。"))?;
            // 摘要在后台读取，主线程仅在整批文件都发布后登记历史。
            versions.push(crate::packs::managed::history::Version::read(
                &name,
                &stage.path().join(&name),
                job,
            )?);
            jars.push((name, jar));
        }
        Ok(Some(Self {
            game,
            stage,
            staging_id,
            versions,
            jars,
        }))
    }

    fn publish(self, root: &Path, item: &Instance) -> Result<()> {
        let _guard = item.cover_guard()?;
        let folder = item.game_dir();
        let (_game, current) = identify_directory(&folder)?;
        ensure!(
            current == self.game && self.stage.path().parent() == Some(folder.as_path()),
            "实例目录已变化，已取消导入。"
        );
        let (_stage, staging_id) = identify_directory(self.stage.path())?;
        ensure!(staging_id == self.staging_id, "模组暂存区已变化。");
        let mods = folder.join("mods");
        if let Err(e) = fs::create_dir(&mods)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
        let (_mods, _) = identify_directory(&mods)?;
        // 所有源文件都校验完成后，再检查选择期间刚出现的同名项。
        let names = self
            .jars
            .iter()
            .map(|(name, _)| local_file_key(name))
            .collect();
        available(&mods, &names)?;
        for (i, (name, jar)) in self.jars.iter().enumerate() {
            if let Err(error) = jar.move_new(&self.stage.path().join(name), &mods.join(name)) {
                // 独占发布在最后一刻遇到占用时，按逆序收回本批原件。外部换入的同名文件绝不移动。
                for (previous, checked) in self.jars[..i].iter().rev() {
                    checked
                        .move_new(&mods.join(previous), &self.stage.path().join(previous))
                        .with_context(|| {
                            format!("导入 {name} 失败，{previous} 已被占用或改变，请刷新模组列表。")
                        })?;
                }
                return Err(error).with_context(|| format!("无法导入 {name}，未覆盖现有模组。"));
            }
        }
        // 附加库只决定模组的落盘位置。变更历史始终使用打开此实例的启动器数据根目录。
        for version in self.versions {
            crate::packs::managed::history::imported(root, item, version);
        }
        Ok(())
    }
}

impl Import {
    /// 本地选择和发布在同一栏目完成，等待期间不能用在线目录替换导入控件。
    pub(crate) fn pending(&self) -> bool {
        self.task.is_some()
    }

    /// 只在提交成功时请求外层列表刷新。窗口关闭时丢弃后台任务和未发布的临时副本。
    pub(crate) fn show(
        &mut self,
        ui: &Ui,
        area: Rect,
        item: &Instance,
        root: &Path,
        can_add: bool,
    ) -> Result<bool> {
        if let Some(result) = Task::take(&mut self.task)
            && let Some(batch) = result?
        {
            ensure!(can_add, "实例文件正在处理，已取消本地模组导入。");
            batch.publish(root, item)?;
            ui.ctx().request_repaint();
            return Ok(true);
        }
        if let Some(task) = &self.task {
            let info = task.job.snapshot();
            let hint = if info.total > 0 {
                format!("{}   {}/{}", info.phase, info.done + 1, info.total)
            } else {
                info.phase
            };
            glyph(ui, "clock", centered(area.center(), 18.), MINT);
            ui.interact(area, ui.id().with("import-progress"), Sense::hover())
                .on_hover_text(hint);
        } else if !can_add {
            glyph(
                ui,
                "add",
                centered(area.center(), 18.),
                MUTED.gamma_multiply(0.5),
            );
            ui.interact(area, ui.id().with("import-busy"), Sense::hover())
                .on_hover_text("当前文件操作完成后可导入本地模组");
        } else if btn(ui, area, "add", "", "导入本地 JAR，可多选", Tone::Tab).clicked() {
            let item = item.clone();
            let mut start = crate::library::folders::active(root).mods;
            if start.as_os_str().is_empty() {
                start = root.join("mods");
            }
            self.task = Some(Task::start(ui.ctx(), "选择本地模组", move |job| {
                Batch::select(&item, &start, job)
            }));
        }
        Ok(false)
    }
}
