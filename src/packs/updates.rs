//! 已安装模组只按平台项目和文件摘要识别。文件名、显示名和模组声明的版本号都不能作为替换依据。
use super::preferences::Channel;
use super::{
    Kind, Project, Query, Release, Source, Target, curse, files, managed::Item, modrinth,
    modrinth_mod, network, rows, supported_loader, text,
};
use crate::job::Job;
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use serde_json::Value;
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};
use url::Url;

/// 用户主动为未登记的模组检查更新时，只提交 SHA-1。响应中的附件必须同时匹配文件长度与摘要。
pub(super) fn identify(item: &Item, job: &Job) -> Result<(String, String)> {
    let sha = files::hash(&item.sha1, 40)?;
    let url = Url::parse(&format!(
        "https://api.modrinth.com/v2/version_file/{sha}?algorithm=sha1"
    ))?;
    let row = network::catalog(Source::Modrinth, url, job)
        .context("无法通过文件摘要在 Modrinth 上识别该模组。")?;
    identity(&row, item)
}

pub(super) fn identity(row: &Value, item: &Item) -> Result<(String, String)> {
    let project = text(&row["project_id"]);
    let release = text(&row["id"]);
    ensure!(
        modrinth::id(project) && modrinth::id(release) && same_jar(row, item.size, &item.sha1),
        "Modrinth 返回的版本与本地文件不一致。"
    );
    Ok((project.to_owned(), release.to_owned()))
}

fn same_jar(row: &Value, size: u64, sha1: &str) -> bool {
    rows(&row["files"]).iter().any(|file| {
        file["size"] == size
            && text(&file["hashes"]["sha1"]).eq_ignore_ascii_case(sha1)
            && text(&file["filename"])
                .to_ascii_lowercase()
                .ends_with(".jar")
    })
}

/// 在选择新版本前保存来源快照。实际提交还会独立核对目标文件，防止用户查看清单时外部替换。
pub struct Available {
    pub project: Project,
    pub releases: Vec<Release>,
    // 只有单项选择器保留旧版与隐藏版本。自动检查永远只接收未忽略的新版。
    pub history: Vec<Release>,
    pub ignored: HashSet<String>,
    current: Installed,
}

impl Available {
    // 只展示相对当前版本改变的必需依赖，提交时仍然用完整发布信息重新校验。
    pub fn dependency_changes(&self, row: &Release) -> (Vec<String>, Vec<String>) {
        review::changes(&self.current.required, row)
    }

    pub fn has_update(&self) -> bool {
        self.releases.iter().any(|row| !self.ignored.contains(&row.id))
    }
}

mod downgrade;
pub(super) use downgrade::{CheckedPins, check_replacements};
mod ignored;
pub(crate) use ignored::{ignore_revision, set_ignored};
use ignored::Ignored;
mod locked;
mod solve;

/// 批量选择只需要旧发布的身份、时间、渠道及必须保留的精确依赖，避免把整份旧清单带出查询。
struct Installed {
    id: String,
    date: Timestamp,
    channel: Option<u64>,
    pinned: Vec<String>,
    // 不可自动选择的发布仍可用于判断仅含 version_id 的依赖究竟属于哪个已装项目。
    versions: Vec<String>,
    required: HashSet<String>,
}

/// Modrinth 的版本编号全局唯一。只锁定明确要求的版本，不把可选、内嵌和不兼容关系当作必需项。
fn pins(row: &Value) -> Vec<String> {
    rows(&row["dependencies"])
        .iter()
        .filter(|edge| edge["dependency_type"] == "required")
        .map(|edge| text(&edge["version_id"]))
        .filter(|id| modrinth::id(id))
        .map(str::to_owned)
        .collect()
}

fn timestamp(value: &Value) -> Result<Timestamp> {
    text(value)
        .parse()
        .context("平台未提供有效的发布时间，无法判断新旧版本。")
}

fn modrinth_versions(
    query: &Query,
    project: &Project,
    current: &str,
    item: &Item,
    job: &Job,
) -> Result<(Installed, Vec<Release>)> {
    let data = modrinth::project_data(project, true, job)?;
    let row = rows(&data)
        .iter()
        .find(|v| v["id"] == current && v["project_id"] == project.id)
        .context("已安装版本不在 Modrinth 发布列表中，无法安全比较。")?;
    ensure!(
        same_jar(row, item.size, &item.sha1),
        "当前模组与 Modrinth 发布文件不符。"
    );
    // 两个平台统一按正式、测试、预览依次编码。无法确认的渠道仍允许手动逐项挑选。
    modrinth_mod::Mod::checked_dependencies(row)?;
    let installed = Installed {
        id: current.to_owned(),
        date: timestamp(&row["date_published"])?,
        channel: match text(&row["version_type"]) {
            "release" => Some(1),
            "beta" => Some(2),
            "alpha" => Some(3),
            _ => None,
        },
        required: review::required(row),
        pinned: pins(row),
        versions: rows(&data).iter().map(|entry| text(&entry["id"]).to_owned()).collect(),
    };
    let releases = modrinth_mod::releases(query, project, &data, job)?;
    Ok((installed, releases))
}

fn curse_versions(
    mut query: Query,
    project: &Project,
    item: &Item,
    job: &Job,
) -> Result<(Installed, Vec<Release>)> {
    let mut releases = Vec::new();
    let mut current = None;
    // 按客户端兼容条件遍历版本目录，使用实际发布日期比较，不用文件编号推断先后。
    let mut seen = HashSet::new();
    loop {
        job.check()?;
        let page = curse::versions(&query, project, job)?;
        for row in page.items {
            if !seen.insert(row.id.clone()) {
                continue;
            }
            if row.id == item.release {
                let old = curse::File::from_release(project, &row)?;
                ensure!(
                    old.sha1.eq_ignore_ascii_case(&item.sha1) && old.size == item.size,
                    "当前模组与 CurseForge 发布文件不符。"
                );
                current = Some(Installed {
                    id: row.id.clone(),
                    date: timestamp(&row.data["fileDate"])?,
                    channel: row.data["releaseType"]
                        .as_u64()
                        .filter(|n| (1..=3).contains(n)),
                    required: review::required(&row.data),
                    pinned: Vec::new(),
                    versions: Vec::new(),
                });
            } else if row.loader == query.loader
                && curse::compatible(&row.data, &query.mc, &query.loader)
            {
                releases.push(row);
            }
        }
        query.offset += query.limit;
        if query.offset >= page.total {
            break;
        }
    }
    Ok((
        current.context("CurseForge 的兼容版本中没有当前文件，无法安全比较。")?,
        releases,
    ))
}

/// 检查和更新使用同一渠道。跟随已装版本时，手动选择仍允许查看所有兼容发布。
pub fn check(item: &Item, target: &Target, channel: Channel, job: &Job) -> Result<Available> {
    ensure!(!item.locked, "此模组已锁定，请先解除版本锁。");
    lookup(item, target, None, channel, job, &Ignored::read(target)?, true)
}

/// 两种批量操作共用分组查询。服务明确限流时停止，网络不支持 POST 时沿用逐个查询。
fn identify_group<'a>(items: impl Iterator<Item = &'a Item>, job: &Job) -> Result<Option<Value>> {
    let hashes: Vec<_> = items
        .filter(|i| !i.locked && i.source.is_none())
        .map(|i| &i.sha1)
        .collect();
    if hashes.len() <= 1 {
        return Ok(None);
    }
    let url = Url::parse("https://api.modrinth.com/v2/version_files")?;
    let result = network::post(
        url,
        &serde_json::json!({"algorithm":"sha1","hashes":hashes}),
        20,
        job,
    );
    job.check()?;
    match result {
        Ok(value) if value.is_object() => Ok(Some(value)),
        Err(error) if limited(&error) => Err(error),
        _ => Ok(None),
    }
}

/// 整合包可能有数百个未登记模组。分组识别 SHA-1，跳过来源没有收录的文件，
/// 不为每个无法识别的 JAR 发起额外的项目查询。限流时立即停止，保留已经完成的结果。
pub fn check_many(
    items: &[Item],
    target: &Target,
    channel: Channel,
    job: &Job,
    mut report: impl FnMut(&Item, Result<bool>),
) -> Result<()> {
    let ignored = Ignored::read(target)?;
    let mut done = 0;
    // 预览和批量写入遵循同一锁定规则，包括不向平台发送同内容副本的摘要。
    let protected = locked::protected(items);
    for chunk in items.chunks(30) {
        job.check()?;
        let group = identify_group(chunk.iter().filter(|item| !protected(item)), job)?;
        for item in chunk {
            job.check()?;
            if protected(item) {
                done += 1;
                job.progress(&item.name, done, items.len());
                continue;
            }
            let result = lookup(item, target, group.as_ref(), channel, job, &ignored, false);
            if let Err(error) = &result
                && limited(error)
            {
                return result.map(|_| ());
            }
            job.check()?;
            report(item, result.map(|v| !v.releases.is_empty()));
            done += 1;
            job.progress(&item.name, done, items.len());
        }
    }
    Ok(())
}

fn limited(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<network::Failure>()
        .is_some_and(|e| e.status == 429)
}

fn lookup(
    item: &Item,
    target: &Target,
    group: Option<&Value>,
    channel: Channel,
    job: &Job,
    skip: &Ignored,
    manual: bool,
) -> Result<Available> {
    ensure!(
        supported_loader(&target.loader),
        "请先为实例安装模组加载器。"
    );
    job.check()?;
    let source = item.source.unwrap_or(Source::Modrinth);
    let (id, current) = if item.source.is_none() {
        if let Some(values) = group {
            let version = values
                .get(&item.sha1)
                .context("Modrinth 未收录此文件，无法确认更新来源。")?;
            identity(version, item)?
        } else {
            identify(item, job)?
        }
    } else {
        (item.project.clone(), item.release.clone())
    };
    let data = match source {
        Source::Modrinth => {
            ensure!(
                modrinth::id(&id) && modrinth::id(&current),
                "Modrinth 安装记录无效。"
            );
            Value::Null
        }
        Source::CurseForge => {
            let numeric = id.parse::<u64>().context("CurseForge 项目编号无效。")?;
            let project = curse::project_batch(&[numeric], job)?
                .remove(&numeric)
                .context("找不到已安装的 CurseForge 模组。")?;
            ensure!(
                project["gameId"] == 432 && project["classId"] == 6,
                "CurseForge 项目并非 Minecraft 模组。"
            );
            project
        }
        _ => anyhow::bail!("该来源不支持单模组更新。"),
    };
    let project = Project {
        source,
        kind: Kind::Mod,
        id,
        name: item.name.clone(),
        author: String::new(),
        description: String::new(),
        website: String::new(),
        icon: String::new(),
        data: Arc::new(data),
    };
    let query = Query {
        source,
        kind: Kind::Mod,
        mc: target.mc.clone(),
        loader: target.loader.clone(),
        limit: 30,
        ..Default::default()
    };
    query.validate()?;
    let (installed, releases) = if source == Source::Modrinth {
        modrinth_versions(&query, &project, &current, item, job)?
    } else {
        curse_versions(query, &project, item, job)?
    };
    let mut newer = Vec::new();
    let mut history = Vec::new();
    let mut ignored = HashSet::new();
    for row in releases {
        job.check()?;
        // 平台返回的渠道编码统一为 1 正式、2 Beta、3 Alpha，未知渠道不作稳定版处理。
        let allowed = match channel {
            Channel::Installed => true,
            Channel::Release => row.data["releaseType"] == 1,
            Channel::Beta => matches!(row.data["releaseType"].as_u64(), Some(1..=2)),
            Channel::Alpha => matches!(row.data["releaseType"].as_u64(), Some(1..=3)),
        };
        if !allowed || row.id == current {
            continue;
        }
        let Ok(published) = timestamp(&row.data["fileDate"]) else {
            continue;
        };
        // 同时发布的不同附件没有可靠先后顺序，不作为升级或降级候选。
        let older = published < installed.date;
        if published == installed.date || (older && !manual) || row.validate_file(&project).is_err() {
            continue;
        }
        // 相同文件重新发布不需要改写实例；同名但内容不同的版本仍可由用户选择。
        let identical = if source == Source::Modrinth {
            same_jar(&row.data, item.size, &item.sha1)
        } else {
            curse::File::from_release(&project, &row)?
                .sha1
                .eq_ignore_ascii_case(&item.sha1)
        };
        if identical {
            continue;
        }
        // 忽略仅控制更新提示。手动浏览仍能恢复提醒，历史版本也不受影响。
        if older {
            history.push((published, row));
        } else {
            if skip.contains(&row) {
                if !manual {
                    continue;
                }
                ignored.insert(row.id.clone());
            }
            newer.push((published, row));
        }
    }
    newer.sort_by_key(|(date, _)| Reverse(*date));
    history.sort_by_key(|(date, _)| Reverse(*date));
    Ok(Available {
        history: history.into_iter().map(|(_, r)| r).collect(),
        ignored,
        project,
        releases: newer.into_iter().map(|(_, r)| r).collect(),
        current: installed,
    })
}

/// 每个原始扫描项只统计一次。失败保留文件名和平台给出的原因，方便用户单独处理。
#[derive(Default)]
pub struct Summary {
    pub updated: usize,
    pub skipped: usize,
    pub failed: Vec<String>,
}

impl Summary {
    fn fail(&mut self, item: &Item, error: &anyhow::Error) {
        self.failed.push(format!("{} · {error:#}", item.file));
    }
}

/// 目录按发布时间倒序保存可选发布。联合选版后只保留实际将展示、下载的那份快照。
struct Pending<'a> {
    item: &'a Item,
    project: Project,
    release: Release,
    alternatives: Vec<Release>,
    installed: Installed,
    // 预览前统一解析，索引只指向同一批最终可选的旧文件，UI 不需要重复扫描 JAR。
    // 保留本行旧版时必须一并保留的行：旧版依赖的前置，以及要求本行新版的主项。
    holds: Vec<usize>,
}

fn automatic(channel: Option<u64>, row: &Value) -> bool {
    // 正式版始终可选。测试和预览仅在能确认当前渠道且新渠道不更激进时才自动安装。
    match row["releaseType"].as_u64() {
        Some(1) => true,
        Some(next @ 2..=3) => channel.is_some_and(|current| next <= current),
        _ => false,
    }
}

fn collect_updates<'a>(
    items: &'a [Item],
    target: &Target,
    job: &Job,
    summary: &mut Summary,
    channel: Channel,
    checked_pins: &mut CheckedPins,
) -> Result<Vec<Pending<'a>>> {
    let ignored = Ignored::read(target)?;
    let mut pending = Vec::new();
    let mut pins_in_use = HashSet::new();
    let mut catalog = solve::Catalog::new(items);
    let protected = locked::protected(items);
    // 锁定项目仍占用原安装记录，不能由另一份未锁定的同项目文件接管。
    let mut seen: HashSet<_> = items.iter()
        .filter(|item| item.locked)
        .filter_map(|item| Some((item.source?, item.project.clone())))
        .collect();
    let mut duplicates = HashSet::new();
    let mut checked = 0;
    for chunk in items.chunks(30) {
        job.check()?;
        let group = identify_group(chunk.iter().filter(|item| !protected(item)), job)?;
        for item in chunk {
            job.check()?;
            job.progress(&format!("检查更新 · {}", item.name), checked, items.len());
            checked += 1;
            // 锁定项不发送摘要、不进入候选队列；待所有分组收齐后，再核对它对其他候选的约束。
            if protected(item) {
                summary.skipped += 1;
                continue;
            }
            // 分组没有命中或单文件查询明确未收录时正常跳过。网络错误、校验不符仍然要告知用户。
            if item.source.is_none() && group.as_ref().is_some_and(|g| g.get(&item.sha1).is_none())
            {
                summary.skipped += 1;
                continue;
            }
            let result = lookup(item, target, group.as_ref(), channel, job, &ignored, false);
            job.check()?;
            let available = match result {
                Ok(available) => available,
                Err(error) if limited(&error) => return Err(error),
                Err(error)
                    if item.source.is_none()
                        && error
                            .downcast_ref::<network::Failure>()
                            .is_some_and(|e| e.status == 404) =>
                {
                    summary.skipped += 1;
                    continue;
                }
                Err(error) => {
                    summary.fail(item, &error);
                    continue;
                }
            };
            let Available {
                project,
                releases,
                mut current,
                ..
            } = available;
            let key = (project.source, project.id.clone());
            if !seen.insert(key.clone()) {
                duplicates.insert(key);
            }
            // 先登记全部发布的归属，再应用渠道和忽略规则。被过滤的精确版本不能作为缺失前置另装。
            if project.source == Source::Modrinth {
                catalog.register(&project.id, &mut current)?;
                checked_pins.remember(item, &project.id, &current.id, &current.pinned);
            }
            let mut choices = releases.into_iter().filter(|row| {
                (channel != Channel::Installed || automatic(current.channel, &row.data))
                    && (project.source != Source::Modrinth || row.data["status"] == "listed")
            });
            if let Some(release) = choices.next() {
                // CurseForge 只声明项目关系；Modrinth 的次新版本可能恰好是别的项目指定的发布。
                let alternatives = if project.source == Source::Modrinth {
                    choices.collect()
                } else {
                    Vec::new()
                };
                pending.push(Pending {
                    item,
                    project,
                    release,
                    alternatives,
                    installed: current,
                    holds: Vec::new(),
                });
            } else {
                // 已经是最新的模组也可能锁定着旧版依赖，不能只看待升级的项目。
                pins_in_use.extend(current.pinned);
                summary.skipped += 1;
            }
        }
    }
    pending.retain(|candidate| {
        let key = (candidate.project.source, candidate.project.id.clone());
        if duplicates.contains(&key) {
            summary.failed.push(format!(
                "{} · 实例包含同一项目的多份文件，请先确认要保留的版本。",
                candidate.item.file
            ));
            pins_in_use.extend(candidate.installed.pinned.iter().cloned());
            return false;
        }
        true
    });
    // 全部分组收齐后，未进入候选的旧文件也必须保护其精确前置，不能仅处理手动锁定项。
    let count = pending.len();
    locked::protect(items, &mut pending, &pins_in_use, checked_pins, job)?;
    summary.skipped += count - pending.len();
    catalog.choose(&mut pending, summary, target, job)?;
    job.progress("检查更新", checked, items.len());
    Ok(pending)
}

/// 模组编号只在各自平台内有意义。Modrinth 的必需关系也可以只写具体版本编号。
fn dependencies(pending: &[Pending<'_>]) -> Vec<Vec<usize>> {
    let projects: HashMap<_, _> = pending
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            (
                (candidate.project.source, candidate.project.id.as_str()),
                index,
            )
        })
        .collect();
    let versions: HashMap<_, _> = pending
        .iter()
        .enumerate()
        .filter(|(_, candidate)| candidate.project.source == Source::Modrinth)
        .map(|(index, candidate)| (candidate.release.id.as_str(), index))
        .collect();
    pending
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            let source = candidate.project.source;
            let mut needs = Vec::new();
            for edge in rows(&candidate.release.data["dependencies"]) {
                let dependency = match source {
                    Source::Modrinth if edge["dependency_type"] == "required" => projects
                        .get(&(source, text(&edge["project_id"])))
                        .or_else(|| versions.get(text(&edge["version_id"])))
                        .copied(),
                    // 在临时编号字符串释放前复制索引，避免把借用带出查询闭包。
                    Source::CurseForge if edge["relationType"] == 3 => edge["modId"]
                        .as_u64()
                        .and_then(|id| projects.get(&(source, id.to_string().as_str())).copied()),
                    _ => None,
                };
                if let Some(needed) = dependency
                    && index != needed
                {
                    needs.push(needed);
                }
            }
            needs.sort_unstable();
            needs.dedup();
            needs
        })
        .collect()
}

/// 用显式栈按依赖优先排序，避免过深依赖链造成栈溢出。遇到环只入栈一次。
fn order(edges: &[Vec<usize>]) -> Vec<usize> {
    let mut result = Vec::with_capacity(edges.len());
    let mut seen = vec![false; edges.len()];
    for start in 0..edges.len() {
        let mut stack = vec![(start, false)];
        while let Some((index, expanded)) = stack.pop() {
            if expanded {
                result.push(index);
            } else if !seen[index] {
                seen[index] = true;
                stack.push((index, true));
                stack.extend(edges[index].iter().rev().map(|&needed| (needed, false)));
            }
        }
    }
    result
}

mod review;
pub(crate) use review::{UpdateRow, changelog};

/// 每次只提交一个连带组。取消或限流不撤回已经成功的独立组，也不留下只替换部分前置的中间态。
pub fn update_all(
    choose: impl FnOnce(Vec<UpdateRow>, usize, &[String]) -> Result<Vec<bool>>,
    before_write: impl FnOnce() -> Result<()>,
    root: &Path,
    target: &Target,
    items: &[Item],
    vanilla: Option<&Value>,
    options: &super::Options,
    prompt: &dyn Fn(super::Manual),
    job: &Job,
) -> Result<Summary> {
    job.check()?;
    ensure!(
        supported_loader(&target.loader)
            && vanilla.is_none_or(|metadata| metadata["id"] == target.mc),
        "请为目标实例安装匹配的模组加载器后再更新。"
    );
    // 先验证整个实例的组件。各文件仍由原有单项事务在下载前、提交前分别复查身份和摘要。
    let initial = super::install::verify_target(root, target)?;
    let mut summary = Summary::default();
    let result = (|| -> Result<()> {
        let mut checked_pins = CheckedPins::default();
        let mut pending = collect_updates(
            items,
            target,
            job,
            &mut summary,
            options.preferences.channel,
            &mut checked_pins,
        )?;
        if !pending.is_empty() {
            // 确认时使用已核验的发布快照，不在点击确认后重新选择另一版。关闭对话框不写文件。
            let rows = pending.iter().map(UpdateRow::from_pending).collect();
            let mut selected = choose(rows, summary.skipped, &summary.failed)?;
            ensure!(selected.len() == pending.len(), "更新选择已失效。");
            job.check()?;
            // 忽略可在预览中直接变更。后台独立复核，并按预览同一张图传播旧版和新版约束。
            let ignored = Ignored::read(target)?;
            for (enabled, candidate) in selected.iter_mut().zip(&pending) {
                *enabled &= !ignored.contains(&candidate.release);
            }
            let keep = locked::effective(&selected, |index| pending[index].holds.as_slice());
            summary.skipped += keep.iter().filter(|&&active| !active).count();
            locked::retain(&mut pending, &keep);
            ensure!(
                super::install::verify_target(root, target)? == initial,
                "预览期间实例组件已变化。"
            );
        }
        // 找到待更新项后只做一次整实例备份，失败时尚未替换任何文件。
        if !pending.is_empty() {
            before_write()?;
        }
        // 联动关系的下标已经随勾选清单收缩。只让实际选中、有关联的项目共用一次提交许可。
        let groups = solve::transactions(&pending);
        let mut completed = 0;
        for group in groups {
            job.check()?;
            let first = pending[group[0]].item;
            let child = job.batch_item(completed + 1, pending.len(), &first.name);
            let apply = (|| -> Result<()> {
                // 逐一绑定已展示的快照；任何一项失效时，整组都还没有开始移动原件。
                let mut previews = Vec::with_capacity(group.len());
                for &index in &group {
                    let candidate = &pending[index];
                    previews.push(super::preview(
                        root, &candidate.project, &candidate.release, Some(target), &target.loader,
                        options, prompt, &child,
                    )?);
                }
                let selected: Vec<_> = group.iter().zip(&previews).map(|(&index, preview)| {
                    let candidate = &pending[index];
                    (candidate.item, preview, Some(candidate.installed.id.as_str()))
                }).collect();
                super::install::update_group(
                    root, &selected, vanilla, options, prompt, &mut checked_pins, &child,
                )?;
                Ok(())
            })();
            completed += group.len();
            match apply {
                Ok(()) => summary.updated += group.len(),
                Err(error) => {
                    // 回退受阻时优先报告恢复目录，不能让同时到达的取消请求覆盖这条错误链。
                    if error.is::<super::install::IncompleteRollback>() {
                        return Err(error);
                    }
                    job.check()?;
                    if limited(&error) {
                        return Err(error);
                    }
                    ensure!(
                        super::install::verify_target(root, target)? == initial,
                        "目标实例的组件发生了变化，请重新检查更新。"
                    );
                    for index in group {
                        summary.fail(pending[index].item, &error);
                    }
                }
            }
        }
        job.check()
    })();
    result.with_context(|| {
        format!(
            "批量更新已停止，已更新 {} 个，跳过 {} 个，失败 {} 个。",
            summary.updated,
            summary.skipped,
            summary.failed.len()
        )
    })?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn batch_exact_preview_and_atomic_replacements() -> Result<()> {
        use crate::{io, library, packs::{self, managed}};
        use sha2::{Digest, Sha512};
        use std::{fs, io::{Cursor, Write}};

        // 仅使用临时实例、真实 Fabric 声明和已核验的附件缓存。第三项没有任何连带关系。
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path().canonicalize()?;
        let instance = root.join("instances/joint");
        let mods = instance.join(".minecraft/mods");
        fs::create_dir_all(&mods)?;
        let target = library::stage_mmc(
            &instance, "joint", &library::component_index("1.21.1", "fabric", "0.16.14")?,
        )?.target();
        let job = || Job::new(&egui::Context::default(), "离线联合更新");
        let archive = |index: usize, version: &str, required: &str| -> Result<Vec<u8>> {
            let mut data = json!({"schemaVersion":1,"id":format!("mod{index}"),"version":version});
            if index == 0 {
                data["depends"] = json!({"mod1":required});
            }
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            zip.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
            zip.write_all(&serde_json::to_vec(&data)?)?;
            Ok(zip.finish()?.into_inner())
        };
        let mut records = json!({});
        for index in 0..3 {
            let bytes = archive(index, "1.0", "=1.0")?;
            let name = format!("test{index}.jar");
            fs::write(mods.join(&name), &bytes)?;
            records[format!("Project{index}")] = json!({
                "file":name, "hash":hex::encode(Sha512::digest(&bytes)),
                "versionId":format!("Current{index}"), "required":[], "autoDependency":index == 1
            });
        }
        let record_path = instance.join("modrinth.json");
        io::write_json(&record_path, &records)?;
        let items = managed::scan(&root, &target, &job())?;
        let mut catalog = solve::Catalog::new(&items);
        let mut pending = Vec::new();
        let cache = |release: &mut Release, bytes: Vec<u8>| -> Result<()> {
            let hash = hex::encode(Sha512::digest(&bytes));
            fs::write(files::cached(&root, &hash)?, &bytes)?;
            let data = Arc::make_mut(&mut release.data);
            data["files"][0]["hashes"]["sha512"] = json!(hash);
            data["files"][0]["size"] = json!(bytes.len());
            data["fileLength"] = json!(bytes.len());
            Ok(())
        };
        for index in 0..3 {
            let (project, mut release) = packs::cached_test_project(&root, index, Kind::Mod)?;
            let item = items.iter().find(|item| item.project == project.id).unwrap();
            cache(&mut release, archive(index, "2.0", "=2.0")?)?;
            let mut installed = Installed {
                id: item.release.clone(), date: Timestamp::now(), channel: Some(1),
                pinned: Vec::new(), required: HashSet::new(), versions: vec![release.id.clone()],
            };
            let mut alternatives = Vec::new();
            if index == 0 {
                // 新版仅给版本号，旧版保留本地精确声明，以便独立检验两个方向的取消传播。
                Arc::make_mut(&mut release.data)["dependencies"] = json!([
                    {"dependency_type":"required","version_id":"Version1"}
                ]);
            } else if index == 1 {
                alternatives.push(release.clone());
                release.id = "Version3".into();
                Arc::make_mut(&mut release.data)["id"] = json!(release.id);
                cache(&mut release, archive(index, "3.0", "")?)?;
                installed.versions.push(release.id.clone());
            }
            catalog.register(&project.id, &mut installed)?;
            pending.push(Pending { item, project, release, installed, alternatives, holds: Vec::new() });
        }
        let mut checked = CheckedPins::default();
        locked::protect(&items, &mut pending, &HashSet::new(), &mut checked, &job())?;
        catalog.choose(&mut pending, &mut Summary::default(), &target, &job())?;
        let rows: Vec<_> = pending.iter().map(UpdateRow::from_pending).collect();
        assert_eq!(rows[1].next.id, "Version1");
        assert_eq!(UpdateRow::effective(&rows, &[false, true, true]), [false, false, true]);
        assert_eq!(UpdateRow::effective(&rows, &[true, false, true]), [false, false, true]);
        assert_eq!(solve::transactions(&pending).len(), 2);

        // 单独升级前置会破坏留在磁盘的旧主项，必须拒绝。换成组内不合规的实际 JAR 也不能部分发布。
        let preview = |index: usize, release: &Release| modrinth_mod::preview(
            &root, &pending[index].project, release, Some(&target), &target.loader,
        );
        let child = preview(1, &rows[1].next)?;
        let options = packs::Options::default();
        let prompt = |_: packs::Manual| -> () { panic!("缓存更新不应要求人工补齐") };
        assert!(packs::update(&root, pending[1].item, &child, None, &options, &prompt, &job()).is_err());
        let apply = |parent: &packs::Preview| packs::install::update_group(
            &root, &[(pending[0].item, parent, None), (pending[1].item, &child, None)],
            None, &options, &prompt, &mut CheckedPins::default(), &job(),
        );
        let mut broken = rows[0].next.clone();
        cache(&mut broken, archive(0, "2.0", "=4.0")?)?;
        assert!(apply(&preview(0, &broken)?).is_err());
        assert_eq!(io::read_json(&record_path)?, records);
        for item in &items {
            assert!(files::matches(&mods.join(&item.file), item.size, &item.sha1, &job())?);
        }
        // 两个目标都满足时同名替换一次成功，原自动前置标记和未选中的第三项保持不变。
        apply(&preview(0, &rows[0].next)?)?;
        let after = io::read_json(&record_path)?;
        assert_eq!(after["Project0"]["versionId"], "Version0");
        assert_eq!(after["Project1"]["versionId"], "Version1");
        assert_eq!(after["Project1"]["autoDependency"], true);
        assert_eq!(after["Project2"], records["Project2"]);
        assert!(managed::scan(&root, &target, &job())?.iter().all(|item| item.issues == 0));
        Ok(())
    }

    #[test]
    fn locked_modrinth_pins_use_installed_release_and_fail_closed() -> Result<()> {
        // 离线替代目录请求，核对 URL 中只有已装版本号，不允许按摘要识别锁定文件。
        let sha1 = "ab".repeat(20);
        let query = |row: &Value| {
            locked::version_pins("Parent01", "Release1", 42, &sha1, |url| {
                assert_eq!(url.as_str(), "https://api.modrinth.com/v2/version/Release1");
                Ok(row.clone())
            })
        };
        let mut row = json!({
            "project_id":"Parent01", "id":"Release1",
            "files":[{"filename":"parent.jar","size":42,"hashes":{"sha1":sha1}}],
            "dependencies":[
                {"dependency_type":"required","version_id":"Pinned01"},
                {"dependency_type":"required","project_id":"Project1"},
                {"dependency_type":"optional","version_id":"Option01"},
                {"dependency_type":"embedded","version_id":"Inside01"},
                {"dependency_type":"incompatible","version_id":"Blocked1"}
            ]
        });
        // 只保留必需的精确发布。空清单合法，错误或缺失的声明不能降级为无约束。
        assert_eq!(query(&row)?, vec!["Pinned01"]);
        row["dependencies"] = json!([]);
        assert!(query(&row)?.is_empty());
        row["dependencies"] = Value::Null;
        assert!(query(&row).is_err());
        row["dependencies"] = json!([{"dependency_type":"required","version_id":"bad"}]);
        assert!(query(&row).is_err());
        // 即使声明合法，版本或附件串换以及网络失败也必须阻止继续更新。
        row["dependencies"] = json!([]);
        row["id"] = json!("Release2");
        assert!(query(&row).is_err());
        row["id"] = json!("Release1");
        row["files"][0]["hashes"]["sha1"] = json!("cd".repeat(20));
        assert!(query(&row).is_err());
        assert!(locked::version_pins("Parent01", "Release1", 42, &sha1, |_| {
            anyhow::bail!("离线模拟查询失败")
        }).is_err());
        Ok(())
    }

    #[test]
    fn locked_local_declarations_only_protect_exact_providers() {
        // 未登记主模组只能用本地声明约束已装提供者，不得扩大到同名的其他版本或宽松依赖。
        let parent = crate::packs::jarinfo::Declarations::json(
            &json!({
                "id":"parent",
                "depends":{"api":"=1.2.3", "lib":["2.0"], "range":">=1", "wild":"1.x"},
                "breaks":{"other":"1.0"}
            }),
            false,
            "1.0",
        );
        let providers = HashMap::from([
            ("api", vec![(0, "1.2.3"), (1, "1.2.4")]),
            ("lib", vec![(2, "2.0")]),
            ("range", vec![(3, "1.0")]),
            ("wild", vec![(4, "1.0")]),
            ("other", vec![(5, "1.0")]),
        ]);
        let mut required = locked::local_requirements(&parent, &providers);
        required.sort_unstable();
        assert_eq!(required, [0, 2]);
    }

    #[test]
    fn retained_parent_protects_embedded_provider_and_its_pins() -> Result<()> {
        use crate::{library, packs::managed};
        use std::{
            fs,
            io::{Cursor, Write},
        };

        // 让真实扫描器读取外层 JAR 和声明过的内嵌前置，避免测试仅通过伪造 provider 标记。
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let instance = root.join("instances/example");
        let mods = instance.join(".minecraft/mods");
        fs::create_dir_all(&mods)?;
        let target = library::stage_mmc(
            &instance,
            "example",
            &library::component_index("1.21.1", "fabric", "0.16.0")?,
        )?
        .target();
        let job = Job::new(&egui::Context::default(), "检查旧版依赖");
        let jar = |manifest: Value, child: Option<Vec<u8>>| -> Result<Vec<u8>> {
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("fabric.mod.json", options)?;
            zip.write_all(&serde_json::to_vec(&manifest)?)?;
            if let Some(bytes) = child {
                zip.start_file("nested.jar", options)?;
                zip.write_all(&bytes)?;
            }
            Ok(zip.finish()?.into_inner())
        };
        let inner = jar(
            json!({"schemaVersion":1,"id":"inner","version":"1.0.0"}),
            None,
        )?;
        let outer = jar(
            json!({"schemaVersion":1,"id":"outer","version":"1.0.0","jars":[{"file":"nested.jar"}]}),
            Some(inner),
        )?;
        let path = mods.join("outer.jar");
        fs::write(&path, &outer)?;
        let sha = files::digest(&path, outer.len() as u64, 160, &job)?;
        crate::io::write_json(
            &instance.join("modrinth.json"),
            &json!({
                "Project1":{"file":"outer.jar","versionId":"Current1","hash":sha,"autoDependency":true}
            }),
        )?;
        let parent = jar(
            json!({"schemaVersion":1,"id":"parent","version":"1.0.0","depends":{"inner":"=1.0.0"}}),
            None,
        )?;
        fs::write(mods.join("parent.jar"), parent)?;
        fs::write(mods.join("base.jar"), b"base")?;
        let items = managed::scan(root, &target, &job)?;
        let mut pending = Vec::new();
        for (index, name) in ["base.jar", "outer.jar", "parent.jar"].into_iter().enumerate() {
            let item = items.iter().find(|item| item.file == name).unwrap();
            let (project, release) = crate::packs::cached_test_project(root, index, Kind::Mod)?;
            pending.push(Pending {
                item,
                project,
                release,
                alternatives: Vec::new(),
                holds: Vec::new(),
                installed: Installed {
                    id: format!("Current{index}"),
                    date: Timestamp::now(),
                    channel: Some(1),
                    required: HashSet::new(),
                    pinned: if index == 1 { vec!["Current0".into()] } else { Vec::new() },
                    versions: Vec::new(),
                },
            });
        }
        // 清理建议仅在主项也移除后才应列出自动引入的容器。
        let parent = pending[2].item;
        assert!(!managed::labels::unused(&items, &[]).contains("outer.jar"));
        assert!(managed::labels::unused(&items, std::slice::from_ref(parent)).contains("outer.jar"));
        // 用户取消主项后，保护链从本地内嵌声明延伸到平台精确发布；重新勾选则不冻结旧约束。
        locked::protect(&items, &mut pending, &HashSet::new(), &mut CheckedPins::default(), &job)?;
        let rows: Vec<_> = pending.iter().map(UpdateRow::from_pending).collect();
        assert_eq!(UpdateRow::effective(&rows, &[true, true, false]), [false; 3]);
        assert_eq!(UpdateRow::effective(&rows, &[true; 3]), [true; 3]);
        // 主项根本没有更新候选时，预览之前就应保留同一条链。
        pending.pop();
        locked::protect(&items, &mut pending, &HashSet::new(), &mut CheckedPins::default(), &job)?;
        assert!(pending.is_empty());
        Ok(())
    }

    /// 用同一批离线发布覆盖正式、测试及预览三种渠道，以及必需依赖的顺序与环路终止。
    #[test]
    fn batch_channel_and_dependency_order() {
        // 列表已经按发布时间从新到旧排列，跳过未知渠道，选取第一个不降低稳定性的版本。
        let releases = json!([
            {"releaseType":0}, {"releaseType":3}, {"releaseType":2},
            {"releaseType":1}, {"releaseType":1}
        ]);
        for (channel, index) in [(Some(1), 3), (Some(2), 2), (Some(3), 1), (None, 3)] {
            assert_eq!(
                rows(&releases)
                    .iter()
                    .position(|row| automatic(channel, row)),
                Some(index)
            );
        }
        // 精确的必需版本必须保留，可选与冲突关系不应锁定其他项目。
        let release = json!({"dependencies":[
            {"dependency_type":"required","version_id":"Pinned01"},
            {"dependency_type":"required","project_id":"Project1"},
            {"dependency_type":"optional","version_id":"Option01"},
            {"dependency_type":"incompatible","version_id":"BadBuild"}
        ]});
        assert_eq!(pins(&release), vec!["Pinned01"]);
        // 主模组 0 的两个依赖共享基础库 2，最后两个项目互相引用，都只允许进入首轮一次。
        let graph = [vec![1, 2], vec![2], vec![], vec![4], vec![3]];
        assert_eq!(order(&graph), vec![2, 1, 0, 4, 3]);
    }
}
