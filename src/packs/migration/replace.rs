//! 替代选择只作用于检查时确实没有适配发布的原文件。更改时从所有根项目重新展开，不能沿用上轮前置。
use super::*;

impl Row {
    pub(crate) fn replaceable(&self) -> bool {
        // 查询失败、本地未知、重复、已锁定和自动补齐的依赖都不能通过“替代”绕过核验。
        !self.current.is_empty()
            && self.project.is_some()
            && (self.replacement.is_some() || matches!(self.status, Status::Unavailable))
    }

    pub(crate) fn matches_query(&self, needle: &str) -> bool {
        // 始终保留原本的中文、拼音和个人标签索引，另查当前替代品，不累计已撤销项目的关键词。
        needle.is_empty()
            || self.search.contains(needle)
            || self.filename().to_lowercase().contains(needle)
            || self.replacement.as_ref().is_some_and(|choice| {
                choice.name.to_lowercase().contains(needle)
                    || choice.id.to_lowercase().contains(needle)
            })
    }
}

impl Plan {
    pub(crate) fn replace(
        &self,
        root: &Path,
        instance: &Instance,
        index: usize,
        choice: Option<Choice>,
        dependencies: bool,
        job: &Job,
    ) -> Result<Plan> {
        job.check()?;
        ensure!(
            self.source.as_ref() == Some(instance) && dependencies == self.dependencies,
            "{}",
            wording(
                "实例或前置偏好变化，请重新检查。",
                "Instance or preferences changed. Recheck."
            )
        );
        ensure!(
            index < self.roots && self.rows[index].replaceable() && !self.original[index].locked,
            "此模组不允许指定替代项目。"
        );
        {
            // 用已有文件快照增量复核原件和锁；网络检索期间不独占原实例。
            let _guard = instance.cover_guard()?;
            self.verify_source(root, job)?;
        }
        let profile = Profile {
            mc: self.mc.clone(),
            loader: self.loader.kind.id().into(),
            loader_version: self.loader.version.clone(),
        };
        let mut next = Plan {
            source: self.source.clone(),
            original: self.original.clone(),
            mc: self.mc.clone(),
            loader: self.loader.clone(),
            roots: self.roots,
            dependencies,
            rows: self.rows[..self.roots].to_vec(),
        };
        // 先释放被编辑行的旧替代身份，否则撤销后它仍可能阻止其他项目安装自己的必需前置。
        next.rows[index].replacement = None;
        next.rows[index].candidate = None;
        next.rows[index].preferred = None;
        next.rows[index].status = Status::Unavailable;
        let mut positions = HashMap::new();
        for (position, row) in next.rows.iter().enumerate() {
            job.check()?;
            if let Some(key) = &row.project {
                positions.insert(key.clone(), position);
            }
            // 原项目身份与替代身份分别占位，是否复用原件交给最终候选与原件摘要决定。
            if let Some(choice) = &row.replacement {
                positions.insert(choice.key(), position);
            }
        }
        if let Some(choice) = choice {
            choice.validate()?;
            let key = choice.key();
            // 包括旧项目自身、其他已选替代品、禁用项和锁定项；未识别的跨站重复另在暂存阶段按模组 ID 检查。
            ensure!(
                !positions.contains_key(&key),
                "{}",
                wording(
                    "此项目已在原实例或替代计划中。",
                    "Project already present or selected."
                )
            );
            job.progress(&choice.name, 0, 0);
            let file = catalog::latest(&profile, &key, None, job)
                .context(wording("无法核对替代项目。", "Cannot verify replacement."))?
                .context(wording(
                    "替代项目没有适配的正式版。",
                    "No compatible release for this project.",
                ))?;
            ensure!(file.key == key, "替代发布不属于所选项目。");
            let row = &mut next.rows[index];
            row.candidate = Some(Arc::new(file));
            row.replacement = Some(choice);
            row.status = Status::Download;
            positions.insert(key, index);
        }
        // 所有旧图边与新增行都已丢弃。新依赖仍对照原身份，替代不改变原文件的启用状态。
        next.expand(&profile, &positions, HashSet::new(), job)?;
        next.reconcile(job)?;
        job.check()?;
        Ok(next)
    }
}

#[cfg(test)]
#[test]
fn replacement_cannot_impersonate_a_dependency_or_hide_conflicts() -> Result<()> {
    // 直接构造已取得的计划快照，只检查图关系；不读用户目录，也不允许测试补查任何网络前置。
    let job = Job::new(&egui::Context::default(), "替代");
    let profile = Profile {
        mc: "1.21.1".into(),
        loader: "fabric".into(),
        loader_version: "0.16.10".into(),
    };
    let key = |id: &str| (Source::Modrinth, id.to_owned());
    let edge = |id: &str| Edge {
        project: id.into(),
        version: String::new(),
    };
    let row = |id: &str| Row {
        name: id.into(),
        current: format!("{id}.jar"),
        enabled: true,
        status: Status::Download,
        project: Some(key(id)),
        search: String::new(),
        replacement: None,
        required_indices: Vec::new(),
        preferred: None,
        candidate: Some(Arc::new(Candidate {
            key: key(id),
            version: id.into(),
            sha1: None,
            environment: None,
            needs: Vec::new(),
            excludes: Vec::new(),
            file: Artifact {
                path: format!("mods/{id}.jar"),
                size: 123,
                hash: id.repeat(5),
                origin: Origin::Remote(Vec::new()),
            },
        })),
    };
    let mut plan = Plan {
        source: None,
        original: Arc::from([]),
        mc: profile.mc.clone(),
        dependencies: false,
        roots: 4,
        loader: LoaderSelection {
            kind: game::ModLoader::Fabric,
            version: profile.loader_version.clone(),
            optifine: None,
        },
        rows: vec![
            row("11111111"),
            row("22222222"),
            row("33333333"),
            row("44444444"),
        ],
    };
    plan.rows[0].project = Some(key("00000000"));
    plan.rows[0].replacement = Some(Choice {
        source: Source::Modrinth,
        id: "11111111".into(),
        name: "替代".into(),
    });
    Arc::make_mut(plan.rows[0].candidate.as_mut().unwrap())
        .excludes
        .push(edge("33333333"));
    Arc::make_mut(plan.rows[1].candidate.as_mut().unwrap())
        .needs
        .push(edge("00000000"));
    let positions = HashMap::from([
        (key("00000000"), 0),
        (key("11111111"), 0),
        (key("22222222"), 1),
        (key("33333333"), 2),
    ]);
    plan.expand(&profile, &positions, HashSet::new(), &job)?;
    assert!(matches!(plan.rows[1].status, Status::Blocked(_)));
    assert!(plan.rows[1].required_indices.is_empty());
    // 第二行已被阻止，它先前引入的孤立前置即使与第四行互斥，也不会实际安装，不能误伤第四行。
    let mut orphan = row("55555555");
    orphan.current.clear();
    orphan.status = Status::Dependency;
    Arc::make_mut(orphan.candidate.as_mut().unwrap())
        .excludes
        .push(edge("44444444"));
    plan.rows.push(orphan);
    plan.rows[1].required_indices.push(4);
    // 新项目的冲突要双向阻止，失败的替代行必须仍可撤销，但不能按“已成功”进入发布。
    plan.reconcile(&job)?;
    assert!(plan.rows[0].replaceable() && !plan.ready());
    assert!(matches!(plan.rows[0].status, Status::Blocked(_)));
    assert!(matches!(plan.rows[2].status, Status::Blocked(_)));
    assert!(plan.rows[3].status.included() && !plan.rows[4].status.included());
    Ok(())
}
