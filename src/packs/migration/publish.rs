//! 仅向同盘独占暂存目录写入，原实例不参与改名、替换或清理。成功时使用实例库的独占发布接口。
use super::*;
use crate::{
    io, library,
    packs::{Manual, Options, install, jarinfo, transfer},
};
use std::{fs, path::PathBuf};

// 统一校验平台模组与额外选择的官网组件，不为 OptiFine 伪造平台项目或原文件下标。
struct StagedMod<'a> {
    name: &'a str,
    enabled: bool,
    path: PathBuf,
    identity: files::Identity,
}

impl Plan {
    /// 用户在检查后仍可从外部添加、删除、停用或锁定模组。必须连同被跳过的项目重新比较。
    fn verify_source(&self, root: &Path, job: &Job) -> Result<()> {
        ensure!(
            self.source.read_target(root)? == self.source,
            "原实例已变化，请重新检查迁移计划。"
        );
        let current = managed::rescan(root, &self.source.target(), &self.original, false, job)?;
        ensure!(
            current.len() == self.original.len()
                && current
                    .iter()
                    .zip(&self.original)
                    .all(|(a, b)| a.file == b.file
                        && a.sha1 == b.sha1
                        && a.size == b.size
                        && a.enabled == b.enabled
                        && a.locked == b.locked
                        && a.automatic() == b.automatic()
                        && a.source == b.source
                        && a.project == b.project
                        && a.release == b.release),
            "原模组、来源或锁定状态已变化，请重新检查迁移计划。"
        );
        Ok(())
    }

    /// 只下载确认时选择的文件。重新查询分发许可时若身份或摘要有变则中止，不另选其它候选。
    fn obtain_curse(
        &self,
        root: &Path,
        options: &Options,
        prompt: &dyn Fn(Manual),
        job: &Job,
    ) -> Result<()> {
        let requested: Vec<_> = self
            .rows
            .iter()
            .filter(|row| matches!(row.status, Status::Download | Status::Dependency))
            .filter_map(|row| match &row.candidate.as_ref()?.file.origin {
                Origin::Curse(file) => Some(file),
                _ => None,
            })
            .collect();
        if requested.is_empty() {
            return Ok(());
        }
        let references: Vec<_> = requested
            .iter()
            .map(|c| curse::Reference {
                project: c.project,
                id: c.id,
                required: true,
            })
            .collect();
        let mut current = curse::bind(&references, Source::CurseForge, job)?;
        let mut files = Vec::new();
        for expected in requested {
            let file = current
                .remove(&expected.id)
                .context("CurseForge 缺少所选发布。")?;
            ensure!(
                file.kind == Some(Kind::Mod)
                    && file.project == expected.project
                    && file.name == expected.name
                    && file.sha1 == expected.sha1
                    && file.size == expected.size,
                "CurseForge 发布已变化，请重新检查。"
            );
            files.push(file);
        }
        // 补齐窗口允许用户手选原实例中的文件，因此无条件只复制，不执行“匹配后移动”偏好。
        let mut readonly = options.clone();
        readonly.preferences.move_matched = false;
        transfer::obtain(root, &files, &readonly, prompt, job)
    }

    /// 最后读取的是已通过摘要校验的实际目标 JAR。跨平台重复文件、绕过锁定的前置及
    /// 平台漏标的明确版本冲突都在提交前阻止。内嵌库无法在顶层穷举，不据此推断缺失。
    fn verify_staged(
        &self,
        mods: &Path,
        staged: &[StagedMod<'_>],
        job: &Job,
    ) -> Result<()> {
        let locked: HashSet<_> = self
            .original
            .iter()
            .filter(|old| old.locked)
            .flat_map(|old| {
                old.declarations
                    .providers
                    .iter()
                    .filter(|(_, _, alias)| !*alias)
                    .map(|(id, _, _)| id.as_str())
            })
            .collect();
        let mut active = HashMap::new();
        let mut declarations = Vec::new();
        let loader = match self.loader.kind.id() {
            "fabric" => "fabricloader",
            "quilt" => "quilt_loader",
            id => id,
        };
        active.insert(String::from("minecraft"), self.mc.clone());
        active.insert(loader.to_owned(), self.loader.version.clone());
        for file in staged {
            job.check()?;
            ensure!(
                files::identity(&file.path)? == file.identity,
                "暂存文件 {} 已变化。",
                file.name
            );
            let Some(desc) = jarinfo::title(&file.path, self.loader.kind.id()) else {
                continue;
            };
            for (id, version, alias) in &desc.declarations.providers {
                if *alias {
                    continue;
                }
                ensure!(
                    !locked.contains(id.as_str()),
                    "目标文件 {} 与已锁定的模组 {id} 重复，已停止迁移。",
                    file.name
                );
                if file.enabled {
                    ensure!(
                        active.insert(id.clone(), version.clone()).is_none(),
                        "文件 {} 与其他组件重复提供模组 {id}，已停止迁移。",
                        file.name
                    );
                }
            }
            if file.enabled {
                declarations.push((file.name, desc.declarations));
            }
        }
        // 使用与现有诊断一致的版本范围算法。只在明确不兼容时中止，不猜测未知版本。
        for (name, desc) in declarations {
            job.check()?;
            for rule in desc.rules.iter().filter(|r| !r.optional) {
                if let Some(version) = active.get(&rule.id).filter(|v| !v.is_empty()) {
                    ensure!(
                        rule.matches(version) != Some(rule.conflict),
                        "模组 {name} 与 {} {version} 的版本要求冲突。",
                        rule.id
                    );
                }
            }
        }
        let mut count = 0;
        for entry in fs::read_dir(mods)? {
            job.check()?;
            ensure!(entry?.file_type()?.is_file(), "暂存模组目录出现意外条目。");
            count += 1;
        }
        ensure!(count == staged.len(), "暂存目录中的文件数与计划不符。");
        Ok(())
    }

    /// 将来源记录绑定到实际目标文件。只在启用了来源追踪时创建新记录，不复制原实例的其它设置。
    fn write_records(&self, stage: &Path, job: &Job) -> Result<()> {
        let mut mr = json!({});
        let mut cf = json!({});
        for (i, row) in self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.status.included())
        {
            // 继承原项目的前置来源标记，本次额外引入的依赖同样交由多余前置检查识别。
            let automatic = self.original.get(i).is_none_or(Item::automatic);
            job.check()?;
            let item = row.candidate.as_ref().context("缺少迁移文件。")?;
            let name = row.filename();
            match &item.file.origin {
                Origin::Curse(file) => {
                    cf[&item.key.1] = json!({"file":name,"fileId":file.id,"sha1":file.sha1,"disabled":!row.enabled,"autoDependency":automatic});
                }
                Origin::Remote(_) => {
                    let incompatible: Vec<_> = item
                        .excludes
                        .iter()
                        .map(|edge| {
                            json!({
                                "project_id":(!edge.project.is_empty()).then_some(&edge.project),
                                "version_id":(!edge.version.is_empty()).then_some(&edge.version),
                            })
                        })
                        .collect();
                    mr[&item.key.1] = json!({"file":name,"versionId":item.version,"hash":item.file.hash,
                        "size":item.file.size,"incompatible":incompatible,"disabled":!row.enabled,"autoDependency":automatic});
                }
                Origin::Local(_) => anyhow::bail!("迁移计划中存在未核验的本地来源。"),
            }
        }
        for (name, data) in [("modrinth.json", mr), ("curseforge.json", cf)] {
            if data.as_object().is_some_and(|map| !map.is_empty()) {
                let bytes = serde_json::to_vec(&data)?;
                ensure!(
                    (bytes.len() as u64) <= io::MAX_CONFIG,
                    "迁移后的模组来源记录过大。"
                );
                io::write_atomic(&stage.join(name), &bytes)?;
            }
        }
        Ok(())
    }
}

impl Request {
    /// 主窗口传入当前实例和实时下载设置。返回新实例 ID，沿用普通新建后的刷新与选中逻辑。
    pub(crate) fn publish(
        &self,
        root: &Path,
        source: &Instance,
        options: &Options,
        prompt: &dyn Fn(Manual),
        job: &Job,
    ) -> Result<String> {
        job.check()?;
        let plan = &self.plan;
        ensure!(source == &plan.source, "迁移计划不属于当前实例。");
        ensure!(
            plan.dependencies == options.preferences.dependencies,
            "自动安装前置的偏好已改变，请重新检查。"
        );
        Instance::validate_name(&self.name)?;
        let _guard = source.cover_guard()?;
        plan.verify_source(root, job)?;
        let index = library::component_index(&plan.mc, plan.loader.kind.id(), &plan.loader.version)?;
        // 复用整合包的路径、文件数量、单件与总大小上限，禁止空计划、路径穿越和重复目标。
        let mut content = crate::packs::Content::default();
        let mut queue = Vec::new();
        for (i, row) in plan
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.status.included())
        {
            let item = row.candidate.as_ref().context("计划缺少文件信息。")?;
            let mut file = item.file.clone();
            if !row.enabled {
                file.path.push_str(".disabled");
            }
            queue.push((i, row, item, file.path.clone()));
            content.files.push(file);
        }
        ensure!(
            queue.iter().any(|(i, ..)| *i < plan.original.len()),
            "没有可迁移的原模组。"
        );
        install::validate(&content)?;
        let folder = library::folders::ensure_instances(root)?;
        let (_parent, folder_id) = library::identify_directory(&folder)?;
        let staging = tempfile::Builder::new()
            .prefix(".ko-migration-")
            .tempdir_in(&folder)?;
        let stage = files::directory(staging.path(), "instance")?;
        let game = files::directory(&stage, ".minecraft")?;
        let mods = files::directory(&game, "mods")?;
        // 手动补齐期间可能长时间等待。Windows 上保持目录句柄，避免被改名或重定向。
        let _staging_guard = library::identify_directory(staging.path())?;
        let stage_guard = library::identify_directory(&stage)?;
        let game_guard = library::identify_directory(&game)?;
        let mods_guard = library::identify_directory(&mods)?;
        io::space::require(&game, content.files.iter().map(|f| f.size).sum())?;
        plan.obtain_curse(root, options, prompt, job)?;

        // 本地复用只复制经过原快照验证的 JAR；下载和复制均复核目标摘要，绝不与原目录建立硬链接。
        let target = source.target();
        let total = queue.len();
        let done = Mutex::new(0usize);
        let phase = "校验并迁移模组";
        job.progress(phase, 0, total);
        let mut staged = network::download_batch(queue, job, |(i, row, item, relative)| {
            job.check()?;
            let dest = files::target(&game, &relative, false)?;
            let copy = |path: &Path| {
                files::copy_checked(
                    path,
                    &dest,
                    item.file.size,
                    &item.file.hash,
                    item.sha1.as_deref(),
                    false,
                    job,
                )
            };
            if matches!(row.status, Status::Copy) {
                let path = managed::verify(root, &target, &plan.original[i], job)?;
                copy(&path)?;
            } else {
                match &item.file.origin {
                    Origin::Remote(_) => {
                        network::download_verified(root, Source::Modrinth, &item.file, job, copy)?
                    }
                    Origin::Curse(file) => copy(&files::cached(root, &file.sha1)?)?,
                    Origin::Local(_) => anyhow::bail!("未核验的模组来源。"),
                }
            }
            ensure!(
                jarinfo::valid(&dest),
                "迁移文件 {relative} 不是有效的 JAR。"
            );
            let identity = files::identity(&dest)?;
            let mut count = done.lock().expect("迁移写入进度锁异常");
            *count += 1;
            job.progress(phase, *count, total);
            Ok(StagedMod {
                name: row.filename(),
                enabled: row.enabled,
                path: dest,
                identity,
            })
        })?;
        if let Some(name) = plan.loader.optifine.as_deref() {
            // 只在确认创建后访问官网，重新核对所选游戏、文件名和 JAR。原件暂存在待发布实例之外。
            job.check()?;
            let extra = game::optifine::prepare(staging.path(), &plan.mc, Some(&plan.loader), job)?
                .context("迁移计划缺少选中的 OptiFine 文件。")?;
            // 复用 Forge 安装的防重名和独占移动，目标仅是新实例暂存目录，失败时整份实例都不会发布。
            game::optifine::publish(Some(extra), &game, || Ok(()))?;
            let path = mods.join(name);
            let identity = files::identity(&path)?;
            staged.push(StagedMod {
                name,
                enabled: true,
                path,
                identity,
            });
        }
        plan.verify_staged(&mods, &staged, job)?;
        if options.preferences.track_metadata {
            plan.write_records(&stage, job)?;
        }
        // 新实例只带目标组件和计划内模组。游戏文件与 Java 在首次启动时沿用现有准备流程。
        let ready = library::stage_mmc(&stage, &self.name, &index)?;
        ensure!(
            ready.version == plan.mc
                && ready.loader == plan.loader.kind.id()
                && ready.loader_version == plan.loader.version,
            "目标组件与迁移计划不符。"
        );
        plan.verify_source(root, job)?;
        ensure!(
            library::folders::instances(root) == folder
                && library::identify_directory(&folder)?.1 == folder_id,
            "迁移期间实例库目录已改变。"
        );
        // 目录校验完成后释放 Windows 的防改名句柄，否则本次原子发布也会被阻止。
        for (path, expected) in [
            (&stage, stage_guard.1),
            (&game, game_guard.1),
            (&mods, mods_guard.1),
        ] {
            ensure!(
                library::identify_directory(path)?.1 == expected,
                "迁移暂存目录已改变。"
            );
        }
        drop((mods_guard, game_guard, stage_guard));
        job.progress("发布迁移实例", 0, 0);
        library::publish_directory(&folder, &stage, &self.name, job)
    }
}
