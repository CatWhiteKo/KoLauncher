//! 模组排错。只从已核验的发布关系发现远端项目，候选 JAR 在缓存中读取，不直接写入实例。
use super::{
    Kind, Project, Query, Release, Source, Target,
    jarinfo::{self, Declarations},
    managed::{self, Item},
    modrinth, modrinth_mod, network, rows, text, updates,
};
use crate::job::Job;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::Path,
    sync::Arc,
};
use url::Url;

#[derive(Default)]
pub(crate) struct Plan {
    pub enable: Vec<Item>,
    pub install: Vec<(Project, Release)>,
    pub unresolved: BTreeSet<String>,
    pub verified: Vec<String>,
}

// 这些组件由运行时提供，不能通过安装同名模组来补齐。
fn builtin(id: &str) -> bool {
    matches!(
        id,
        "minecraft"
            | "java"
            | "fabricloader"
            | "quilt_loader"
            | "forge"
            | "neoforge"
            | "fml"
            | "javafml"
    )
}

// 同时检查两个方向的硬冲突、同名主组件和所有必需版本范围。遇到未知范围时停止推荐。
fn compatible(a: &Declarations, b: &Declarations) -> bool {
    a.providers.iter().all(|(id, v, alias)| {
        (*alias
            || !b
                .providers
                .iter()
                .any(|(other, _, alt)| other == id && !alt))
            && b.rules
                .iter()
                .filter(|r| !r.optional && r.id == *id)
                .all(|r| r.matches(v) == Some(!r.conflict))
    })
}
fn accepts(candidate: &Declarations, active: &[Arc<Declarations>], target: &Target) -> bool {
    let loader = match target.loader.as_str() {
        "fabric" => "fabricloader",
        "quilt" => "quilt_loader",
        other => other,
    };
    !candidate.server
        && candidate.rules.iter().filter(|r| !r.optional).all(|r| {
            let version = if r.id == "minecraft" {
                &target.mc
            } else if r.id == loader {
                &target.loader_version
            } else {
                return true;
            };
            r.matches(version) == Some(!r.conflict)
        })
        && active
            .iter()
            .all(|data| compatible(candidate, data) && compatible(data, candidate))
}

// 从已安装模组的文件摘要查询原发布，只有平台明确标为 required 的项目才能进入候选集合。
fn projects(
    items: &[&Item],
    job: &Job,
) -> Result<BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>> {
    let mut result = BTreeMap::new();
    for chunk in items.chunks(64) {
        job.check()?;
        let hashes: Vec<_> = chunk.iter().map(|item| &item.sha1).collect();
        let response = network::post(
            Url::parse("https://api.modrinth.com/v2/version_files")?,
            &json!({"algorithm":"sha1","hashes":hashes}),
            20,
            job,
        )?;
        ensure!(response.is_object(), "Modrinth 文件识别结果无效。");
        for item in chunk {
            let Some(row) = response.get(&item.sha1) else {
                continue;
            };
            updates::identity(row, item)?;
            for dep in rows(&row["dependencies"])
                .iter()
                .filter(|d| d["dependency_type"] == "required")
            {
                let id = text(&dep["project_id"]);
                if !modrinth::id(id) {
                    continue;
                }
                let (pins, needed) = result
                    .entry(id.to_owned())
                    .or_insert_with(|| (BTreeSet::new(), BTreeSet::new()));
                if !dep["version_id"].is_null() {
                    let pin = text(&dep["version_id"]);
                    ensure!(modrinth::id(pin), "依赖发布编号无效。");
                    pins.insert(pin.to_owned());
                }
                // 每个项目只允许补齐声明它的父项实际需要的 ID，避免无关同名组件进入安装队列。
                needed.extend(
                    item.declarations
                        .rules
                        .iter()
                        .filter(|r| !r.optional && !r.conflict)
                        .map(|r| r.id.clone()),
                );
            }
        }
    }
    Ok(result)
}

pub(crate) fn plan(root: &Path, target: &Target, job: &Job) -> Result<Plan> {
    let items = managed::scan(root, target, job)?;
    let mut active: Vec<_> = items
        .iter()
        .filter(|i| i.enabled && !i.declarations.server)
        .map(|i| i.declarations.clone())
        .collect();
    let mut plan = Plan::default();
    let mut present: HashSet<_> = active
        .iter()
        .flat_map(|d| d.providers.iter().map(|(id, _, _)| id.clone()))
        .collect();
    // 已启用的容器声明了内嵌前置时，不再自动补装同 ID 的独立文件。版本是否合适
    // 由关系页单独核对。禁用文件不能凭内嵌 ID 自动启用，远端候选也必须直接提供目标。
    for item in items.iter().filter(|item| item.enabled && !item.declarations.server) {
        present.extend(item.embedded_providers().map(|entry| entry.id.clone()));
    }
    for data in &active {
        plan.unresolved.extend(
            data.rules
                .iter()
                .filter(|r| {
                    !r.optional && !r.conflict && !builtin(&r.id) && !present.contains(&r.id)
                })
                .map(|r| r.id.clone()),
        );
    }
    // 同一 ID 已有禁用项时绝不再下载第二份。优先给出可以离线执行的启用批次。
    let mut local = HashSet::new();
    for id in plan.unresolved.clone() {
        if !plan.unresolved.contains(&id) {
            continue;
        }
        let mut matches = items.iter().filter(|m| {
            !m.enabled
                && m.declarations
                    .providers
                    .iter()
                    .any(|(key, _, _)| key == &id)
        });
        let Some(item) = matches.next() else { continue };
        local.insert(id.clone());
        if matches.next().is_some() || !accepts(&item.declarations, &active, target) {
            continue;
        }
        for (key, version, _) in &item.declarations.providers {
            if plan.unresolved.remove(key) {
                plan.verified
                    .push(format!("{key}  {version}  ·  {}", item.file));
            }
        }
        active.push(item.declarations.clone());
        plan.enable.push(item.clone());
    }
    if !plan.enable.is_empty() {
        return Ok(plan);
    }
    let parents: Vec<_> = items
        .iter()
        .filter(|item| {
            item.enabled
                && !item.declarations.server
                && item.declarations.rules.iter().any(|r| {
                    !r.optional
                        && !r.conflict
                        && plan.unresolved.contains(&r.id)
                        && !local.contains(&r.id)
                })
        })
        .collect();
    if parents.is_empty() {
        return Ok(plan);
    }
    let query = Query {
        source: Source::Modrinth,
        kind: Kind::Mod,
        mc: target.mc.clone(),
        loader: target.loader.clone(),
        limit: 30,
        ..Default::default()
    };
    query.validate()?;
    let sources = projects(&parents, job)?;
    // 限制单次联网检查规模，避免一份畸形清单触发无界请求或占满缓存。
    let mut remaining = 512 * 1024 * 1024_u64;
    for (index, (id, (pins, needed))) in sources.into_iter().take(48).enumerate() {
        job.check()?;
        if pins.len() > 1
            || needed.is_disjoint(&plan.unresolved)
            || items
                .iter()
                .any(|i| i.source == Some(Source::Modrinth) && i.project == id)
        {
            continue;
        }
        job.progress(crate::locale::tr("核对依赖发布"), index, 0);
        let mut project = Project {
            source: Source::Modrinth,
            kind: Kind::Mod,
            name: id.clone(),
            website: format!("https://modrinth.com/mod/{id}"),
            id,
            description: String::new(),
            author: String::new(),
            icon: String::new(),
            data: Arc::new(Value::Null),
        };
        let info = modrinth::details(&project, job)?;
        project.name = text(&info["title"]).to_owned();
        let mut versions = modrinth_mod::versions(&query, &project, job)?;
        versions.sort_by(|a, b| text(&b.data["fileDate"]).cmp(text(&a.data["fileDate"])));
        // 用户没有手选预览版本，故仅核对正式版。平台固定的构建号不能擅自替换。
        for release in versions
            .into_iter()
            .filter(|r| r.data["releaseType"] == 1 && (pins.is_empty() || pins.contains(&r.id)))
            .take(4)
        {
            job.check()?;
            let Ok(candidate) = modrinth_mod::Mod::parse(&release.data, &target.mc, &target.loader)
            else {
                continue;
            };
            if candidate.file.size > remaining {
                continue;
            }
            remaining -= candidate.file.size;
            let path = network::download(root, Source::Modrinth, &candidate.file, job)?;
            // 下载候选只读顶层声明，不能把携带目标库的任意外层模组推荐给用户。
            let Some(desc) = jarinfo::title(&path, &target.loader) else {
                continue;
            };
            let data = desc.declarations;
            if !data
                .providers
                .iter()
                .any(|(key, _, _)| needed.contains(key) && plan.unresolved.contains(key))
                || data.providers.iter().any(|(key, _, _)| local.contains(key))
                || !accepts(&data, &active, target)
            {
                continue;
            }
            for (key, v, _) in &data.providers {
                if plan.unresolved.remove(key) {
                    plan.verified.push(format!(
                        "{key}  {v}  ·  {}  ·  {}",
                        project.name, candidate.file.path
                    ));
                }
            }
            active.push(Arc::new(data));
            plan.install.push((project, release));
            break;
        }
    }
    Ok(plan)
}

// 测试副本用原始 JAR 名称和 SHA-1 绑定每个节点。每轮仅对该副本内的文件启停。
#[derive(Clone)]
pub(crate) struct Trial {
    pub files: Vec<(String, String)>,
    edges: Vec<Vec<usize>>,
    pub group: Vec<usize>,
    pub test: Vec<usize>,
    alternate: Option<Vec<usize>>,
    pub round: usize,
    pub result: Option<&'static str>,
}
impl Trial {
    pub fn new(items: &[Item]) -> Self {
        let active: Vec<_> = items.iter().filter(|i| i.enabled).collect();
        let mut providers: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, item) in active.iter().enumerate() {
            // 客户端排错只保留可在客户端提供依赖的文件，内嵌前置随所属容器一起启停。
            if item.declarations.server {
                continue;
            }
            for (id, _, _) in &item.declarations.providers {
                providers.entry(id).or_default().push(i);
            }
            for entry in item.embedded_providers() {
                let owners = providers.entry(entry.id.as_str()).or_default();
                if owners.last() != Some(&i) {
                    owners.push(i);
                }
            }
        }
        let edges = active
            .iter()
            .map(|item| {
                item.declarations
                    .rules
                    .iter()
                    .filter(|r| !r.optional && !r.conflict)
                    .flat_map(|r| providers.get(r.id.as_str()).into_iter().flatten().copied())
                    .collect()
            })
            .collect();
        let group: Vec<_> = (0..active.len()).collect();
        Self {
            files: active
                .iter()
                .map(|i| (i.file.clone(), i.sha1.clone()))
                .collect(),
            edges,
            test: group.clone(),
            group,
            alternate: None,
            round: 1,
            result: None,
        }
    }
    // 迭代遍历，环形依赖只访问一次。别名和多个提供者均保留，避免测试人为造成缺失依赖。
    fn closure(&self, seeds: &[usize]) -> Vec<usize> {
        let mut seen = BTreeSet::new();
        let mut stack = seeds.to_vec();
        while let Some(id) = stack.pop() {
            if seen.insert(id) {
                stack.extend(&self.edges[id]);
            }
        }
        seen.into_iter().collect()
    }
    pub fn answer(&mut self, reproduced: bool) {
        if !reproduced {
            if let Some(other) = self.alternate.take() {
                self.test = other;
                self.round += 1;
                return;
            }
            self.result = Some(if self.round == 1 {
                "全量副本未复现，请检查原实例的配置、存档或间歇性问题。"
            } else {
                "子集未能独立复现，可能存在组合冲突。请检查以下最后复现的模组。"
            });
            return;
        }
        self.group = self.test.clone();
        self.alternate = None;
        if self.group.len() == 1 {
            self.result = Some("以下模组单独启用时仍能复现，请核对版本或联系作者。");
            return;
        }
        // 两半分别补全其必需依赖。若补全后仍是整个集合，跳过已知会复现的重复测试。
        let (left, right) = self.group.split_at(self.group.len() / 2);
        let mut parts = [self.closure(left), self.closure(right)];
        parts.sort_by_key(Vec::len);
        if parts[0].len() == self.group.len() {
            self.result = Some("依赖相互关联，无法再安全拆分。请检查以下模组组合。");
            return;
        }
        if parts[1] != self.group && parts[1] != parts[0] {
            self.alternate = Some(parts[1].clone());
        }
        self.test = parts[0].clone();
        self.round += 1;
    }
    pub fn prepare(&self, root: &Path, target: &Target, job: &Job) -> Result<()> {
        let items = managed::scan(root, target, job)?;
        let expected: HashMap<_, _> = self
            .files
            .iter()
            .enumerate()
            .map(|(i, (file, hash))| ((file.as_str(), hash.as_str()), i))
            .collect();
        let mut found = HashSet::new();
        let mut changes = Vec::new();
        for item in &items {
            let name = if item.enabled {
                item.file.as_str()
            } else {
                &item.file[..item.file.len() - ".disabled".len()]
            };
            let key = (name, item.sha1.as_str());
            ensure!(
                found.insert(key) && expected.contains_key(&key),
                "副本中的模组已改变，请重新排错。"
            );
            if item.enabled != self.test.binary_search(&expected[&key]).is_ok() {
                changes.push(item);
            }
        }
        ensure!(found.len() == expected.len(), "副本缺少模组，请重新排错。");
        for (i, item) in changes.iter().enumerate() {
            job.check()?;
            managed::toggle(
                root,
                target,
                item,
                &job.batch_item(i + 1, changes.len(), &item.file),
            )?;
        }
        Ok(())
    }
}

#[test]
fn doctor_keeps_shared_dependencies() {
    // A、B 都依赖 API。第一半未复现时才测试另一半，API 不会在两组中被误关。
    let mut trial = Trial {
        files: vec![],
        edges: vec![vec![2], vec![2], vec![]],
        group: vec![0, 1, 2],
        test: vec![0, 1, 2],
        alternate: None,
        round: 1,
        result: None,
    };
    trial.answer(true);
    assert_eq!(trial.test, vec![0, 2]);
    trial.answer(false);
    assert_eq!(trial.test, vec![1, 2]);
    trial.answer(true);
    assert_eq!(trial.test, vec![2]);
    trial.answer(true);
    assert!(trial.result.is_some());
}

#[test]
fn doctor_checks_all_ranges_and_conflicts() {
    // 依赖范围约束叠加。即使两个版本都可下载，越界或明确冲突的版本不能进入确认清单。
    let one = Declarations::json(&json!({"id":"a","depends":{"api":">=2.0"}}), false, "1");
    let two = Declarations::json(
        &json!({"id":"b","depends":{"api":"<3.0"},"breaks":{"api":"2.1"}}),
        false,
        "1",
    );
    let api = |v| Declarations::json(&json!({"id":"api"}), false, v);
    assert!(compatible(&api("2.0"), &one));
    assert!(compatible(&api("2.0"), &two));
    assert!(!compatible(&api("1.9"), &one));
    assert!(!compatible(&api("2.1"), &two));
    assert!(!compatible(&api("3.0"), &two));
    assert!(!compatible(&api("unknown"), &two));
}
