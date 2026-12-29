//! 连带更新只扩展替换许可和暂存清单。所有旧件、依赖和来源记录仍由同一个 Changes 负责提交与回退。
use super::*;
use crate::packs::{Preview, numeric_id, rows, text, updates};

/// 原始记录留在内存供提交前比对，磁盘备份只在确实需要替换旧记录时生成。
pub(super) struct Record {
    destination: PathBuf,
    original: Option<Vec<u8>>,
    staged: Option<PathBuf>,
    backup: Option<PathBuf>,
}

impl Record {
    pub(super) fn prepare(
        stage: &Path,
        name: &str,
        destination: PathBuf,
        original: Option<Vec<u8>>,
        publish: bool,
    ) -> Result<Self> {
        let mut backup = None;
        if publish && let Some(bytes) = &original {
            let path = stage.join(format!("previous-{name}"));
            io::write_atomic(&path, bytes)?;
            backup = Some(path);
        }
        Ok(Self { destination, original, staged: publish.then(|| stage.join(name)), backup })
    }

    pub(super) fn verify(&self, job: &Job) -> Result<()> {
        ensure!(
            record(&self.destination, job)? == self.original,
            "安装记录 {} 在操作期间已改变。", self.destination.display()
        );
        Ok(())
    }

    pub(super) fn publish(self, changes: &mut Changes, job: &Job) -> Result<()> {
        // 即使关闭了跟踪，复用和冲突检查也依赖原始记录，仍需验证它没有改变。
        self.verify(job)?;
        if let Some(staged) = self.staged {
            changes.publish(staged, self.destination, self.backup)?;
        }
        Ok(())
    }
}

/// 将同组主项的必需和互斥声明交给同一次 CurseForge 依赖遍历，避免各支路只能看见自己的前置。
fn curse_group_edges(roots: &[(&Value, bool)], dependencies: bool) -> Result<Vec<Value>> {
    // 平台只声明项目编号。先登记所有快照的实际启停状态，后面的判断不依赖主项排列顺序。
    let mut projects = HashMap::new();
    for &(file, enabled) in roots {
        projects.insert(numeric_id(&file["modId"])?, enabled);
    }
    let mut relations = HashMap::new();
    let mut edges = Vec::new();
    for &(file, enabled) in roots {
        // 合并前执行与单项解析相同的格式校验，不能把损坏的依赖列表折叠成空列表。
        ensure!(file.get("dependencies").is_none_or(Value::is_array), "模组依赖列表格式无效。");
        for edge in rows(&file["dependencies"]) {
            let project = numeric_id(&edge["modId"])?;
            let relation = numeric_id(&edge["relationType"])?;
            if let Some(&active) = projects.get(&project) {
                // 组内目标由自己的快照提供，不再查找旧件；停用的目标不能满足启用主项的要求。
                ensure!(relation != 5, "同组 CurseForge 发布与项目 {project} 互斥。");
                ensure!(
                    relation != 3 || !enabled || active,
                    "CurseForge 必需前置 {project} 已停用，请先启用该前置。"
                );
                continue;
            }
            // 关闭自动补齐时不引入外部必需项；互斥声明仍要参与已装项目检查。
            if relation != 5 && !(dependencies && relation == 3) {
                continue;
            }
            // 同一外部项目只展开一次。一个主项要求、另一个主项禁止时，在查询附件前拒绝整组。
            if let Some(previous) = relations.insert(project, relation) {
                ensure!(previous == relation, "同组 CurseForge 发布同时要求并排斥项目 {project}。");
            } else {
                edges.push(edge.clone());
            }
        }
    }
    Ok(edges)
}

impl Installer<'_> {
    /// 普通安装的主项默认启用，更新则逐项继承已核验原件的启停状态。
    pub(super) fn roots<'a>(&'a self, row: &'a Value) -> Vec<(&'a Value, bool)> {
        if self.replacements.is_empty() {
            vec![(row, true)]
        } else {
            self.replacements.iter().map(|update| (update.file, update.item.enabled)).collect()
        }
    }

    pub(super) fn stage_all(&self, target: &Target, row: &Value) -> Result<(Resources, Vec<Record>)> {
        // 普通下载与单平台更新不需要进行二次合并。
        if self.replacements.iter().all(|update| update.plan.source == self.plan.source) {
            let (resources, document) = self.stage_source(target, row)?;
            return Ok((resources, vec![document]));
        }
        let mut combined = Resources::default();
        let mut documents = Vec::new();
        // 本地组件可跨平台依赖。按来源分别生成两个文档，但不能在此循环中发布任何文件。
        for group in self.replacements.chunk_by(|left, right| left.plan.source == right.plan.source) {
            let installer = Installer { plan: group[0].plan, replacements: group, ..*self };
            let (entries, document) = installer.stage_source(target, group[0].file)?;
            combined.pending.extend(entries.pending);
            combined.reused.extend(entries.reused);
            combined.absent.extend(entries.absent);
            documents.push(document);
        }
        // 复查跨平台同名、启用状态和旧文件占用，防止某个平台复用另一平台即将移走的旧件。
        combined.protect_mods(&target.game_dir(), self.replacements, self.job)?;
        Ok((combined, documents))
    }

    pub(super) fn curse_entries(
        &self,
        game: &Path,
        row: &Value,
        previous: &Value,
    ) -> Result<curse::Selection> {
        let resolve = |file: &Value| curse::single(
            game, &self.plan.profile, self.plan.kind, file, previous,
            self.options.preferences.dependencies, self.job,
        );
        if self.replacements.len() <= 1 {
            return resolve(row);
        }
        // 先合并所有主项的约束，再沿整张图检查新增、复用和间接前置之间的互斥关系。
        let mut edges = curse_group_edges(&self.roots(row), self.options.preferences.dependencies)?;
        let retiring: HashSet<_> = self.replacements.iter().map(|update| update.old.as_str()).collect();
        let mut combined = curse::Selection::default();
        let mut versions = HashMap::new();
        let mut reused = HashSet::new();
        for update in self.replacements {
            // 仅在第一份解析副本中展开合并清单；其余主项仍逐一核对平台分类与作者分发许可。
            // 不修改用户确认过的发布快照，也不让同一批前置在多个独立解析中选到不同版本。
            let mut file = update.file.clone();
            file["dependencies"] = Value::Array(std::mem::take(&mut edges));
            let entries = resolve(&file)?;
            for entry in entries.files {
                if let Some(previous_id) = versions.insert(entry.project, entry.id) {
                    ensure!(previous_id == entry.id, "同一 CurseForge 项目要求多个不同文件。");
                } else {
                    combined.files.push(entry);
                }
            }
            for entry in entries.reused {
                if !retiring.contains(entry.0.as_str()) && reused.insert(entry.clone()) {
                    combined.reused.push(entry);
                }
            }
            combined.absent.extend(entries.absent);
        }
        Ok(combined)
    }
}

/// 每个候选必须属于同一实例、同一组件快照。批量调用携带已由目录和本地摘要共同校验的原发布编号。
pub(in crate::packs) fn update_group(
    root: &Path,
    selected: &[(&managed::Item, &Preview, Option<&str>)],
    vanilla: Option<&Value>,
    options: &Options,
    prompt: &dyn Fn(Manual),
    checked_pins: &mut updates::CheckedPins,
    job: &Job,
) -> Result<PathBuf> {
    job.check()?;
    let first = &selected.first().context("没有选择更新目标。")?.1.plan;
    let Payload::Single { target, .. } = &first.payload else {
        bail!("更新仅支持已安装的模组。");
    };
    ensure!(
        crate::packs::supported_loader(&target.loader)
            && first.profile.mc == target.mc
            && vanilla.is_none_or(|metadata| metadata["id"] == target.mc)
            && first.profile.loader == target.loader
            && first.profile.loader_version == target.loader_version,
        "请先为目标实例安装兼容的模组加载器，再重新检查更新。"
    );
    let mut replacements = Vec::with_capacity(selected.len());
    let mut projects = HashSet::new();
    let mut originals = HashSet::new();
    for &(item, preview, identified) in selected {
        let plan = &preview.plan;
        let Payload::Single { target: destination, file } = &plan.payload else {
            bail!("连带更新只能包含单模组发布。");
        };
        ensure!(
            plan.kind == Kind::Mod && matches!(plan.source, Some(Source::Modrinth | Source::CurseForge))
                && destination.path == target.path && destination.game_folder == target.game_folder
                && destination.mc == target.mc && destination.loader == target.loader
                && destination.loader_version == target.loader_version && plan.profile == first.profile
                && projects.insert((plan.source, &plan.project)) && originals.insert(files::key(&item.file)),
            "更新清单含有重复项目、重复原件或不匹配的目标实例。"
        );
        let name = text(&file["fileName"]);
        ensure!(curse::safe_name(name, Kind::Mod), "更新文件名无效。");
        let suffix = if item.enabled { "" } else { ".disabled" };
        let mut update = Replacement {
            item, plan, file, installed: item.release.clone(),
            old: format!("mods/{}", item.file), next: format!("mods/{name}{suffix}"),
        };
        // 先重验原扫描快照和版本锁，再允许对未登记文件发起单项识别。批量不重复上传摘要。
        update.verify(root, target, job)?;
        let (source, project) = if let Some(source) = item.source {
            (source, item.project.clone())
        } else if let Some(version) = identified {
            ensure!(checked_pins.matches(item, &plan.project, version), "原模组的识别快照已失效。");
            update.installed = version.to_owned();
            (Source::Modrinth, plan.project.clone())
        } else {
            let (project, release) = updates::identify(item, job)?;
            update.installed = release;
            (Source::Modrinth, project)
        };
        ensure!(
            Some(source) == plan.source && project == plan.project && update.installed != plan.release,
            "更新文件不属于原项目，或仍是当前版本。"
        );
        replacements.push(update);
    }
    // 同平台相邻，stage_all 才能保证每份安装记录只合并、备份并发布一次。
    replacements.sort_by_key(|update| update.plan.source == Some(Source::CurseForge));
    let parent = crate::library::folders::parent(root, &target.path)?;
    let staging = Builder::new().prefix(".ko-update-").tempdir_in(parent)?;
    let stage = files::directory(staging.path(), "instance")?;
    let game = files::directory(&stage, ".minecraft")?;
    let primary = &replacements[0];
    Installer {
        root, stage: &stage, game: &game, plan: primary.plan, options, vanilla, java: None,
        prompt, job, replacements: &replacements,
    }.single(target, primary.file, staging, checked_pins)
}

#[cfg(test)]
#[test]
fn grouped_platform_dependency_guards() -> Result<()> {
    // 两个 Modrinth 发布都固定在本地快照中，项目号和仅版本号两种写法均无需请求目录。
    let sandbox = tempfile::tempdir()?;
    let root = sandbox.path();
    let (_, parent) = crate::packs::cached_test_project(root, 0, Kind::Mod)?;
    let (_, child) = crate::packs::cached_test_project(root, 1, Kind::Mod)?;
    let profile = Profile {
        mc: parent.mc.clone(), loader: parent.loader.clone(), loader_version: "0.16.14".into(),
    };
    let job = Job::new(&egui::Context::default(), "离线核对组内平台依赖");
    let resolve = |file: &Value, parent_enabled, child_enabled| {
        modrinth_mod::resolve(
            root, &[(file, parent_enabled), (child.data.as_ref(), child_enabled)],
            &HashSet::new(), &profile, root, &json!({}), true, &job,
        )
    };
    for edge in [
        json!({"dependency_type":"required","project_id":child.project}),
        json!({"dependency_type":"required","version_id":child.id}),
    ] {
        // 启用主项不能借用停用前置；同时启用或同时保持停用均不应误报。
        let mut file = (*parent.data).clone();
        file["dependencies"] = json!([edge]);
        assert!(matches!(resolve(&file, true, false), Err(error) if error.to_string().contains("已停用")));
        resolve(&file, true, true)?;
        resolve(&file, false, false)?;
    }

    // CurseForge 的项目 3 既可作为同组停用项，也可作为另一支路禁止的外部前置。
    let required = json!({"modId":1,"dependencies":[{"modId":3,"relationType":3}]});
    let conflict = json!({"modId":2,"dependencies":[{"modId":3,"relationType":5}]});
    let provider = json!({"modId":3,"dependencies":[]});
    assert!(curse_group_edges(&[(&required, true), (&provider, false)], true).is_err());
    assert!(curse_group_edges(&[(&required, true), (&provider, true)], true)?.is_empty());
    // 交换主项顺序不影响判定；关闭自动补齐后只保留外部互斥检查。
    for group in [[(&required, true), (&conflict, true)], [(&conflict, true), (&required, true)]] {
        assert!(curse_group_edges(&group, true).is_err());
        assert_eq!(curse_group_edges(&group, false)?, vec![conflict["dependencies"][0].clone()]);
    }
    Ok(())
}
