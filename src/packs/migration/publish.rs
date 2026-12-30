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

impl Candidate {
    /// 保存发布自己声明的关系，不能把本轮解析出的安装版本误写成作者要求的精确版本。
    fn record(&self, enabled: bool, automatic: bool, job: &Job) -> Result<Value> {
        let relations = |edges: &[Edge]| -> Result<Value> {
            let mut records = Vec::with_capacity(edges.len());
            for edge in edges {
                job.check()?;
                // 与普通安装的 Modrinth 记录一致：仅版本、仅项目和双编号均可无损回读。
                records.push(json!({
                    "project_id": (!edge.project.is_empty()).then_some(&edge.project),
                    "version_id": (!edge.version.is_empty()).then_some(&edge.version),
                }));
            }
            Ok(Value::Array(records))
        };
        let name = self.file.path.strip_prefix("mods/").context("模组目标目录无效。")?;
        let mut record = match &self.file.origin {
            Origin::Curse(file) => {
                // 目录查询与下载核验都已检查 Minecraft 模组分类；再与本次选定的项目、发布和附件绑定。
                ensure!(self.key.0 == Source::CurseForge && file.kind == Some(Kind::Mod)
                    && file.project.to_string() == self.key.1 && file.id.to_string() == self.version
                    && file.name == name && file.size == self.file.size && file.sha1 == self.file.hash,
                    "CurseForge 来源与已核验的模组不符。");
                // 与单模组安装共用项目分类、文件名和摘要的写入约定，避免导出端出现两套回读规则。
                file.installed_record(name)?
            }
            Origin::Remote(_) => {
                ensure!(self.key.0 == Source::Modrinth, "远程模组来源不符。");
                let mut row = json!({
                    "file":name, "versionId":self.version, "hash":self.file.hash, "size":self.file.size
                });
                if let Some(side) = self.environment {
                    row["environment"] = json!(side);
                }
                row
            }
            Origin::Local(_) => anyhow::bail!("迁移计划中存在未核验的本地来源。"),
        };
        // 两个平台的项目号各自独立。CurseForge 的必需关系只给出项目号，不能填入本次下载的文件号。
        record["required"] = relations(&self.needs)?;
        record["incompatible"] = relations(&self.excludes)?;
        record["disabled"] = json!(!enabled);
        record["autoDependency"] = json!(automatic);
        Ok(record)
    }
}

#[cfg(test)]
#[test]
fn records_preserve_declared_dependencies_on_both_platforms() -> Result<()> {
    let job = Job::new(&egui::Context::default(), "模组来源记录");
    let edge = |project: &str, version: &str| Edge { project: project.into(), version: version.into() };
    // 仅声明版本的前置不补猜项目，宽松前置不绑定本次安装版本，冲突也不能混入必需列表。
    let mut candidate = Candidate {
        key: (Source::Modrinth, "Project1".into()), version: "Version1".into(),
        file: Artifact {
            path: "mods/mod.jar".into(), hash: "1".repeat(40), size: 123, origin: Origin::Remote(Vec::new()),
        },
        sha1: Some("1".repeat(40)), environment: Some("client_only"),
        needs: vec![edge("Project2", ""), edge("", "Version3"), edge("Project4", "Version4")],
        excludes: vec![edge("Project5", "")],
    };
    let record = candidate.record(true, false, &job)?;
    assert_eq!(record["required"], json!([
        {"project_id":"Project2","version_id":null}, {"project_id":null,"version_id":"Version3"},
        {"project_id":"Project4","version_id":"Version4"}
    ]));
    assert_eq!(record["incompatible"], json!([{"project_id":"Project5","version_id":null}]));
    assert_eq!(record["environment"], "client_only");
    // CurseForge 只给出所需项目号；分类、文件号和自动前置标记必须和同一份附件绑定。
    candidate.key = (Source::CurseForge, "123".into());
    candidate.version = "456".into();
    candidate.environment = None;
    candidate.needs = vec![edge("789", "")];
    candidate.excludes.clear();
    candidate.file.origin = Origin::Curse(curse::File {
        project: 123, id: 456, size: 123, name: "mod.jar".into(), sha1: "1".repeat(40),
        download: None, website: String::new(), kind: Some(Kind::Mod),
    });
    let record = candidate.record(true, true, &job)?;
    assert_eq!(record["required"], json!([{"project_id":"789","version_id":null}]));
    assert_eq!(record["classId"], 6);
    assert_eq!(record["fileId"], 456);
    assert_eq!(record["autoDependency"], true);
    candidate.key.1 = "999".into();
    assert!(candidate.record(true, true, &job).is_err());
    Ok(())
}

impl Plan {
    /// 用户在检查后仍可从外部添加、删除、停用或锁定模组。必须连同被跳过的项目重新比较。
    pub(super) fn verify_source(&self, root: &Path, job: &Job) -> Result<()> {
        let Some(source) = &self.source else {
            ensure!(self.original.is_empty(), "新建计划意外包含原实例文件。");
            return Ok(());
        };
        ensure!(
            &source.read_target(root)? == source,
            "原实例已变化，请重新检查迁移计划。"
        );
        let current = managed::rescan(root, &source.target(), self.original.as_ref(), false, job)?;
        ensure!(
            current.len() == self.original.len()
                && current
                    .iter()
                    .zip(self.original.iter())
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
    /// 平台漏标的明确版本冲突都在提交前阻止。新建和替代额外核验清单声明的别名及内嵌提供者。
    fn verify_staged(
        &self,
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
        let mut aliases = HashMap::new();
        let mut embedded = HashMap::new();
        let mut declarations = Vec::new();
        let strict = self.source.is_none() || self.rows.iter().any(|row| row.replacement.is_some());
        let mut complete = strict;
        let mut rules = 0_usize;
        let loader = match self.loader.kind.id() {
            "fabric" => "fabricloader",
            "quilt" => "quilt_loader",
            id => id,
        };
        active.insert(String::from("minecraft"), self.mc.clone());
        active.insert(loader.to_owned(), self.loader.version.clone());
        // 多个文件可提供同一别名或携带不同版本的内嵌库。只标记其存在，版本有歧义时不猜选版。
        let offer = |entries: &mut HashMap<String, String>, id: &str, version: &str| {
            let current = entries.entry(id.to_owned()).or_insert_with(|| version.to_owned());
            if current.as_str() != version {
                current.clear();
            }
        };
        for file in staged {
            job.check()?;
            ensure!(
                files::identity(&file.path)? == file.identity,
                "暂存文件 {} 已变化。",
                file.name
            );
            // 仅检查本次独占暂存区，不在普通启动或已有实例上引入全量扫描。
            let descriptor = if strict && file.enabled {
                jarinfo::read(&file.path, self.loader.kind.id(), job)?.map(|(desc, _)| desc)
            } else {
                jarinfo::title(&file.path, self.loader.kind.id())
            };
            let Some(desc) = descriptor else {
                complete &= !file.enabled;
                continue;
            };
            let enabled = file.enabled && !desc.declarations.server;
            if enabled {
                complete &= !desc.embedded_incomplete;
                for entry in desc.embedded.iter().filter(|entry| entry.provider) {
                    offer(&mut embedded, &entry.id, &entry.version);
                }
            }
            for (id, version, alias) in &desc.declarations.providers {
                if *alias {
                    if enabled {
                        offer(&mut aliases, id, version);
                    }
                    continue;
                }
                ensure!(
                    !locked.contains(id.as_str()),
                    "目标文件 {} 与已锁定的模组 {id} 重复，已停止迁移。",
                    file.name
                );
                if enabled {
                    ensure!(
                        active.insert(id.clone(), version.clone()).is_none(),
                        "文件 {} 与其他组件重复提供模组 {id}，已停止迁移。",
                        file.name
                    );
                }
            }
            if enabled {
                rules += desc.declarations.rules.len();
                ensure!(rules <= 131_072 && aliases.len() + embedded.len() + active.len() <= 131_072,
                    "模组声明或内嵌组件过多。");
                declarations.push((file.name, desc.declarations));
            }
        }
        // 使用与现有诊断一致的版本范围算法。只在明确不兼容时中止，不猜测未知版本。
        for (name, desc) in declarations {
            job.check()?;
            for rule in desc.rules.iter().filter(|r| !r.optional) {
                // 与本地诊断一致：顶层模组及别名优先。内嵌库可能按需加载，存在本身不构成硬冲突。
                let version = active.get(&rule.id).or_else(|| aliases.get(&rule.id))
                    .or_else(|| if rule.conflict { None } else { embedded.get(&rule.id) });
                // Java 与加载器自身提供的组件不需要额外的顶层 JAR。解析不完整时只报告能确认的硬冲突。
                let builtin = matches!(rule.id.as_str(), "java" | "fml" | "javafml")
                    || (self.loader.kind == game::ModLoader::Quilt && rule.id == "fabricloader")
                    || (self.loader.kind == game::ModLoader::NeoForge && self.mc == "1.20.1" && rule.id == "forge");
                ensure!(!complete || rule.conflict || builtin || version.is_some(),
                    "{name} · {} {}", wording("缺少必需组件", "Missing required component"), rule.id);
                if let Some(version) = version.filter(|v| !v.is_empty()) {
                    ensure!(
                        rule.matches(version) != Some(rule.conflict),
                        "{name} · {} · {} {version}", wording("版本冲突", "Version conflict"), rule.id
                    );
                }
            }
        }
        Ok(())
    }

    /// 复核原件、写入配置都可能耗时。目录提交前再次比对物理身份，拒绝暂存文件被同名替换。
    fn verify_files(mods: &Path, staged: &[StagedMod<'_>], job: &Job) -> Result<()> {
        for file in staged {
            job.check()?;
            ensure!(files::identity(&file.path)? == file.identity, "暂存文件 {} 已变化。", file.name);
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
            let automatic = i >= self.roots
                || (row.replacement.is_none() && self.original.get(i).is_some_and(Item::automatic));
            job.check()?;
            let item = row.candidate.as_ref().context("缺少迁移文件。")?;
            // 只登记最终纳入计划的真实项目。替代行不能沿用原项目号或已撤销候选的前置关系。
            let records = match item.key.0 {
                Source::CurseForge => &mut cf,
                Source::Modrinth => &mut mr,
                Source::Ftb => anyhow::bail!("不支持该模组来源。"),
            };
            ensure!(records.get(&item.key.1).is_none(), "同一项目不能重复写入迁移记录。");
            records[&item.key.1] = item.record(row.enabled, automatic, job)?;
        }
        for (name, data) in [("modrinth.json", mr), ("curseforge.json", cf)] {
            job.check()?;
            if data.as_object().is_some_and(|map| !map.is_empty()) {
                let bytes = serde_json::to_vec(&data)?;
                ensure!(
                    (bytes.len() as u64) <= io::MAX_CONFIG,
                    "迁移后的模组来源记录过大。"
                );
                job.check()?;
                io::write_atomic(&stage.join(name), &bytes)?;
            }
        }
        Ok(())
    }
}

impl Request {
    /// 调度器只读取冻结的组件与显示名，不能注入文件、下载地址或发布目录。
    pub(crate) fn target(&self) -> (&str, &LoaderSelection, &str) {
        (&self.plan.mc, &self.plan.loader, &self.name)
    }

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
        ensure!(self.plan.source.as_ref() == Some(source), "迁移计划不属于当前实例。");
        let _guard = source.cover_guard()?;
        self.stage(root, options, prompt, None, job)
    }

    /// 先选模组也遵守普通新建的立即准备选项。未要求准备游戏时不生成假的运行记录。
    pub(crate) fn create(
        &self,
        root: &Path,
        options: &Options,
        prompt: &dyn Fn(Manual),
        prepared: Option<(&Value, Option<&crate::java::Runtime>)>,
        job: &Job,
    ) -> Result<String> {
        ensure!(self.plan.source.is_none(), "不能把迁移计划作为无来源的新建计划。");
        self.stage(root, options, prompt, prepared, job)
    }

    /// 两条路径共用同盘暂存、附件核验与最后一次独占改名。发布之前任何失败都不会留下可见实例。
    fn stage(
        &self,
        root: &Path,
        options: &Options,
        prompt: &dyn Fn(Manual),
        prepared: Option<(&Value, Option<&crate::java::Runtime>)>,
        job: &Job,
    ) -> Result<String> {
        job.check()?;
        let plan = &self.plan;
        ensure!(plan.ready(), "{}", wording("存在未解决的模组冲突或依赖。", "Unresolved mod conflicts or dependencies."));
        ensure!(
            plan.dependencies == options.preferences.dependencies,
            "{}", wording("自动安装前置的偏好已改变，请重新检查。", "Dependency settings changed. Recheck.")
        );
        Instance::validate_name(&self.name)?;
        plan.verify_source(root, job)?;
        let index = library::component_index(&plan.mc, plan.loader.kind.id(), &plan.loader.version)?;
        // 复用整合包的路径、文件数量、单件与总大小上限，禁止空计划、路径穿越和重复目标。
        let mut content = crate::packs::Content::default();
        let mut queue = Vec::new();
        // 一次建立原锁定索引，跨平台的相同副本也不能用更换项目号绕过锁定。
        let locked: HashSet<_> = plan.original.iter().filter(|old| old.locked)
            .map(|old| (old.size, old.sha1.as_str())).collect();
        let locked_projects: HashSet<_> = plan.original.iter().filter(|old| old.locked)
            .filter_map(|old| old.source.map(|source| (source, old.project.as_str()))).collect();
        for (i, row) in plan
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.status.included())
        {
            job.check()?;
            let item = row.candidate.as_ref().context("计划缺少文件信息。")?;
            // 所有候选都必须属于本行已确认的真实项目，重名或跨来源伪装不能获取另一行的复制权限。
            let key = row.replacement.as_ref().map(Choice::key).or_else(|| row.project.clone());
            ensure!(key.as_ref() == Some(&item.key), "计划中的模组项目身份已变化。");
            ensure!(!locked_projects.contains(&(item.key.0, item.key.1.as_str()))
                && item.sha1.as_deref().is_none_or(|hash| !locked.contains(&(item.file.size, hash))),
                "{}", wording("目标项目与锁定的原文件重复。", "Project duplicates a locked mod."));
            let mut file = item.file.clone();
            if !row.enabled {
                file.path.push_str(".disabled");
            }
            queue.push((i, row, item, file.path.clone()));
            content.files.push(file);
        }
        ensure!(
            queue.iter().any(|(i, ..)| *i < plan.roots),
            "没有可安装的根模组。"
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
        if plan.source.is_none() {
            // 模板配置仍然生效，但不能让模板额外注入未通过当前依赖图的模组或覆盖同名附件。
            library::folders::apply_template(root, &game, job)?;
            ensure!(fs::read_dir(&mods)?.next().is_none(), "{}",
                wording("实例模板的 mods 目录非空，请先移开模板模组。", "The instance template must have an empty mods folder."));
        }
        io::space::require(&game, content.files.iter().map(|f| f.size).sum())?;
        plan.obtain_curse(root, options, prompt, job)?;

        // 本地复用只复制经过原快照验证的 JAR；下载和复制均复核目标摘要，绝不与原目录建立硬链接。
        let target = plan.source.as_ref().map(Instance::target);
        let total = queue.len();
        let done = Mutex::new(0usize);
        let phase = wording("校验并安装模组", "Verifying and installing mods");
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
                let source = target.as_ref().context("新建实例不能复用未知原件。")?;
                let old = plan.original.get(i).context("未找到迁移原件。")?;
                ensure!(!old.locked && row.replacement.is_none() && item.matches(old), "原件不可复用。");
                let path = managed::verify(root, source, old, job)?;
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
            if item.sha1.is_none() && !locked.is_empty() {
                // 只有强摘要的发布仍需同被锁定的 SHA-1 对照，不为其余文件额外读取内容。
                let sha1 = files::digest(&dest, item.file.size, 160, job)?;
                ensure!(!locked.contains(&(item.file.size, sha1.as_str())), "目标文件与锁定的原件相同。");
            }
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
        // 立即准备模式只接受本次官方清单与精确加载器。Forge 运行目录在实例发布成功前仍由临时对象持有。
        let runtime = if let Some((version, java)) = prepared {
            ensure!(version["id"] == plan.mc, "原版清单与计划不符。");
            io::write_json(&stage.join("version.json"), version)?;
            job.progress(wording("准备模组加载器", "Preparing mod loader"), 0, 0);
            game::prepare_loader(root, &game, &plan.mc, plan.loader.kind.id(),
                &plan.loader.version, java, job)?
        } else {
            None
        };
        plan.verify_staged(&staged, job)?;
        if options.preferences.track_metadata {
            plan.write_records(&stage, job)?;
        }
        // 已准备的实例从真实加载器锁反推 MMC 组件；延迟准备与迁移只写标准声明式索引。
        let ready = if prepared.is_some() {
            library::stage_instance(&stage, &self.name, &plan.mc)?;
            Instance::load(stage.clone())?
        } else {
            library::stage_mmc(&stage, &self.name, &index)?
        };
        ensure!(
            ready.version == plan.mc
                && ready.loader == plan.loader.kind.id()
                && ready.loader_version == plan.loader.version,
            "目标组件与迁移计划不符。"
        );
        plan.verify_source(root, job)?;
        Plan::verify_files(&mods, &staged, job)?;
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
        job.progress(wording("发布新实例", "Publishing instance"), 0, 0);
        let id = library::publish_directory(&folder, &stage, &self.name, job)?;
        if let Some(runtime) = runtime {
            let _path = runtime.keep();
        }
        Ok(id)
    }
}
