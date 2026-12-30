//! 迁移只比较目标平台提供的候选。旧版的发布日期不参与排序，降级同样可以选中较早的发布。
use super::*;
use crate::packs::{
    Project, Query, Release, modrinth, modrinth_mod, numeric_id, rows, text, updates,
};
use std::sync::Arc;
use url::Url;

/// 未登记文件仅发送摘要。成功响应中缺少摘要才算未收录，服务错误不能变成「无适配」。
pub(super) fn identify(
    items: &[Item],
    stopped: &mut HashSet<Source>,
    job: &Job,
) -> Result<Vec<Result<Option<Key>>>> {
    let mut found = Vec::with_capacity(items.len());
    let mut limited = false;
    for group in items.chunks(40) {
        job.check()?;
        let hashes: Vec<_> = group
            .iter()
            .filter(|i| !i.locked && i.source.is_none())
            .map(|i| &i.sha1)
            .collect();
        let response = if hashes.is_empty() || limited {
            None
        } else {
            let reply = network::post(
                Url::parse("https://api.modrinth.com/v2/version_files")?,
                &json!({"algorithm":"sha1","hashes":hashes}),
                20,
                job,
            );
            job.check()?;
            if let Err(error) = &reply {
                limited = throttled(error);
            }
            Some(reply)
        };
        for item in group {
            // 已锁定的文件不发起识别请求。保留已有项目号，后续解析前置时也不能借道重装它。
            if let Some(source) = item.source {
                found.push(Ok(Some((source, item.project.clone()))));
            } else if item.locked {
                found.push(Ok(None));
            } else {
                let identity = match &response {
                    Some(Ok(data)) if data.is_object() => data
                        .get(&item.sha1)
                        .map(|row| {
                            updates::identity(row, item)
                                .map(|(project, _)| (Source::Modrinth, project))
                        })
                        .transpose(),
                    Some(Ok(_)) => Err(anyhow::anyhow!("Modrinth 返回的文件识别结果无效。")),
                    Some(Err(error)) => Err(anyhow::anyhow!("摘要识别失败，{error:#}")),
                    None => Err(anyhow::anyhow!("Modrinth 限流，请稍后重试。")),
                };
                found.push(identity);
            }
        }
    }
    if limited {
        stopped.insert(Source::Modrinth);
    }
    Ok(found)
}

pub(super) fn throttled(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<network::Failure>()
        .is_some_and(|e| e.status == 429)
}

/// 大型整合包按批次核对 CurseForge 已装文件，避免每个模组都重复请求项目和原发布。
/// 一批中有已下架的文件时保留逐个复查的机会，服务明确限流时停止该来源的后续请求。
#[derive(Default)]
pub(super) struct Registry {
    files: HashMap<u64, curse::File>,
    projects: HashMap<u64, Value>,
}
impl Registry {
    pub(super) fn read(items: &[Item], stopped: &mut HashSet<Source>, job: &Job) -> Result<Self> {
        let mut result = Self::default();
        let refs = items
            .iter()
            .filter(|item| !item.locked && item.source == Some(Source::CurseForge))
            .map(|item| {
                Ok(curse::Reference {
                    project: item.project.parse()?,
                    id: item.release.parse()?,
                    required: true,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        for group in refs.chunks(50) {
            job.check()?;
            let projects: Vec<_> = group.iter().map(|r| r.project).collect();
            let batch = curse::bind(group, Source::CurseForge, job).and_then(|files| {
                result.files.extend(files);
                result
                    .projects
                    .extend(curse::project_batch(&projects, job)?);
                Ok(())
            });
            if let Err(error) = batch {
                job.check()?;
                if throttled(&error) {
                    stopped.insert(Source::CurseForge);
                    break;
                }
                eprintln!("批量核对原模组失败，改为逐项检查，{error:#}");
            }
        }
        Ok(result)
    }
}

/// 原安装记录只能提示平台项目号。跨版本前仍需向原站核对项目、文件编号、长度和摘要。
fn project(key: &Key, original: Option<(&Item, &Registry)>, job: &Job) -> Result<Project> {
    let mut owner = Project {
        source: key.0,
        kind: Kind::Mod,
        id: key.1.clone(),
        name: String::new(),
        author: String::new(),
        description: String::new(),
        website: String::new(),
        icon: String::new(),
        data: Arc::new(Value::Null),
    };
    match key.0 {
        Source::Modrinth => ensure!(modrinth::id(&owner.id), "Modrinth 项目编号无效。"),
        Source::CurseForge => {
            let project = key.1.parse::<u64>()?;
            if let Some((item, registry)) = original {
                let id = item.release.parse::<u64>()?;
                let fallback;
                let old = if let Some(file) = registry.files.get(&id) {
                    file
                } else {
                    let reference = curse::Reference {
                        project,
                        id,
                        required: true,
                    };
                    fallback = curse::bind(&[reference], Source::CurseForge, job)?;
                    fallback
                        .get(&id)
                        .context("未找到原模组的 CurseForge 发布。")?
                };
                ensure!(
                    old.project == project
                        && old.kind == Some(Kind::Mod)
                        && old.size == item.size
                        && old.sha1 == item.sha1,
                    "原文件与 CurseForge 发布不符。"
                );
            }
            // 目录详情从私有快照提取数字 ID。已批量取回的元数据同样需要核对游戏和分类。
            let data = original
                .and_then(|(_, registry)| registry.projects.get(&project))
                .cloned()
                .unwrap_or_else(|| json!({"id":project}));
            owner.data = Arc::new(data);
            owner.data = curse::details(&owner, job)?;
        }
        Source::Ftb => anyhow::bail!("不支持迁移此来源的独立模组。"),
    }
    Ok(owner)
}

/// 收藏、替代品和自动前置都可能只剩项目号。先向原平台确认分类及归属，不能把资源包当模组。
pub(super) fn confirmed(key: &Key, job: &Job) -> Result<Project> {
    job.check()?;
    let mut owner = project(key, None, job)?;
    if key.0 == Source::Modrinth {
        let detail = modrinth::details(&owner, job)?;
        ensure!(
            detail["environment"] != "dedicated_server_only",
            "此项目仅适用于独立服务端。"
        );
        // 兼顾项目级客户端/服务端字段；不让详情正文和展示附件随计划常驻。
        let side = crate::packs::jarinfo::Environment::modrinth(&detail).record();
        owner.data = Arc::new(json!({"environment":side}));
    }
    Ok(owner)
}

/// 仅在已校验的目标发布中挑选最新正式版。查询成功但没有这种发布时返回空值，保留独立状态。
pub(super) fn latest(
    profile: &Profile,
    key: &Key,
    original: Option<(&Item, &Registry)>,
    job: &Job,
) -> Result<Option<Candidate>> {
    job.check()?;
    let project = if original.is_some() {
        project(key, original, job)?
    } else {
        confirmed(key, job)?
    };
    let mut query = Query {
        source: key.0,
        kind: Kind::Mod,
        mc: profile.mc.clone(),
        loader: profile.loader.clone(),
        limit: 30,
        ..Default::default()
    };
    let mut best: Option<(jiff::Timestamp, Release)> = None;
    let mut invalid = None;
    loop {
        job.check()?;
        query.validate()?;
        let (releases, total) = match key.0 {
            Source::Modrinth => {
                let releases = if let Some((item, _)) = original.filter(|(i, _)| i.source.is_some())
                {
                    // 已登记的发布用版本号定位，再核验本地摘要。未登记文件在批量识别时已做相同核验。
                    let data = modrinth::project_data(&project, true, job)?;
                    let old = rows(&data)
                        .iter()
                        .find(|r| r["id"] == item.release)
                        .context("Modrinth 未返回原发布。")?;
                    ensure!(
                        updates::identity(old, item)?.0 == project.id,
                        "原模组与 Modrinth 项目不符。"
                    );
                    modrinth_mod::releases(&query, &project, &data, job)?
                } else {
                    modrinth_mod::versions(&query, &project, job)?
                };
                (releases, None)
            }
            Source::CurseForge => {
                let page = curse::versions(&query, &project, job)?;
                ensure!(page.total <= 4096, "CurseForge 目标版本发布过多。");
                (page.items, Some(page.total))
            }
            Source::Ftb => anyhow::bail!("不支持该模组来源。"),
        };
        for release in releases {
            job.check()?;
            if release.mc != profile.mc
                || release.loader != profile.loader
                || release.data["releaseType"] != 1
                || (key.0 == Source::Modrinth && release.data["status"] != "listed")
                || (key.0 == Source::CurseForge
                    && !curse::compatible(&release.data, &profile.mc, &profile.loader))
            {
                continue;
            }
            // 不能让一条损坏或撤下的发布遮住其它可核验的正式版。全部校验失败时保留具体原因。
            let date = match text(&release.data["fileDate"]).parse::<jiff::Timestamp>() {
                Ok(date) => date,
                Err(error) => {
                    invalid = Some(anyhow::Error::from(error).context("平台发布日期无效。"));
                    continue;
                }
            };
            if best.as_ref().is_none_or(|(prior, other)| {
                date > *prior || (date == *prior && release.id > other.id)
            }) {
                if let Err(error) = release.validate_file(&project) {
                    invalid = Some(error);
                    continue;
                }
                best = Some((date, release));
            }
        }
        query.offset += query.limit;
        if total.is_none_or(|n| query.offset >= n) {
            break;
        }
    }
    let Some((_, release)) = best else {
        if let Some(error) = invalid {
            return Err(error);
        }
        return Ok(None);
    };
    if key.0 == Source::Modrinth {
        return mod_candidate(&release.data, profile).map(Some);
    }
    curse_candidate(&project, &release).map(Some)
}

/// 目录求交与精确迁移必须使用完全相同的附件、许可、依赖与冲突校验。
pub(super) fn curse_candidate(project: &Project, release: &Release) -> Result<Candidate> {
    let file = curse::File::from_release(project, release)?;
    let mut needs = Vec::new();
    let mut excludes = Vec::new();
    // CurseForge 关系 3 是必需项，5 为硬冲突。平台的推荐项或已内嵌项目不能自动加入。
    ensure!(
        release.data.get("dependencies")
            .is_none_or(|value| value.as_array().is_some_and(|list| list.len() <= 2048)),
        "CurseForge 依赖格式无效。"
    );
    for edge in rows(&release.data["dependencies"]) {
        let out = match numeric_id(&edge["relationType"])? {
            3 => &mut needs,
            5 => &mut excludes,
            _ => continue,
        };
        out.push(Edge {
            project: numeric_id(&edge["modId"])?.to_string(),
            version: String::new(),
        });
    }
    Ok(Candidate {
        key: (Source::CurseForge, project.id.clone()),
        version: release.id.clone(),
        sha1: Some(file.sha1.clone()),
        environment: None,
        needs,
        excludes,
        file: Artifact {
            path: format!("mods/{}", file.name),
            size: file.size,
            hash: file.sha1.clone(),
            origin: Origin::Curse(file),
        },
    })
}

/// 必需依赖可以只指明精确版本号。先向平台核实所属项目，不能将另一个项目的版本套进当前计划。
pub(super) fn exact(profile: &Profile, edge: &Edge, job: &Job) -> Result<Candidate> {
    ensure!(modrinth::id(&edge.version), "指定的前置版本编号无效。");
    let url = Url::parse(&format!(
        "https://api.modrinth.com/v2/version/{}",
        edge.version
    ))?;
    let row = network::catalog(Source::Modrinth, url, job)?;
    ensure!(
        row["id"] == edge.version && (edge.project.is_empty() || row["project_id"] == edge.project),
        "指定的前置版本与 Modrinth 记录不符。"
    );
    ensure!(
        row["version_type"] == "release" && row["status"] == "listed",
        "前置要求未公开的版本或非正式版，不能自动安装。"
    );
    let mut candidate = mod_candidate(&row, profile)?;
    let owner = confirmed(&candidate.key, job)?;
    candidate.environment = candidate.environment.or_else(|| {
        crate::packs::jarinfo::Environment::modrinth(&owner.data).record()
    });
    Ok(candidate)
}

pub(super) fn mod_candidate(row: &Value, profile: &Profile) -> Result<Candidate> {
    // 复用单模组安装器的主附件选择、CDN 域名、项目路径、摘要与依赖合法性检查。
    let item = modrinth_mod::Mod::parse(row, &profile.mc, &profile.loader)?;
    // 复用解析器已核对并按指定版本优先排序的必需关系，不能再次从原始数组打乱顺序。
    let edge = |relation: &Value| Edge {
        project: text(&relation["project_id"]).into(),
        version: text(&relation["version_id"]).into(),
    };
    Ok(Candidate {
        key: (Source::Modrinth, item.project),
        version: item.version,
        file: item.file,
        sha1: item.sha1,
        environment: item.environment,
        needs: item.required.iter().map(edge).collect(),
        excludes: item.incompatible.iter().map(edge).collect(),
    })
}
