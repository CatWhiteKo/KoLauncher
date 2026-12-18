//! 资源包和光影包只允许沿已验证的同一项目、同一规格向前更新。
use super::{
    Kind, Project, Query, Release, Source, curse, files, minecraft_version, modrinth,
    modrinth_media, network, rows, text, valid_text,
};
use crate::job::Job;
use anyhow::{Context, Result, bail, ensure};
use jiff::Timestamp;
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use url::Url;

/// 只有未登记来源的 ZIP 才向 Modrinth 提交摘要。未收录属于正常跳过，网络故障则保留原因。
fn identify(sha: &str, job: &Job) -> Result<Option<Value>> {
    let url = Url::parse(&format!(
        "https://api.modrinth.com/v2/version_file/{sha}?algorithm=sha1"
    ))?;
    match network::catalog(Source::Modrinth, url, job) {
        Ok(row) => Ok(Some(row)),
        Err(e)
            if e.downcast_ref::<network::Failure>()
                .is_some_and(|v| v.status == 404) =>
        {
            Ok(None)
        }
        Err(e) => Err(e).context("无法在 Modrinth 上识别此资源，请稍后重试。"),
    }
}

/// 仅从平台读取项目身份和类别。安装记录只负责定位项目，不能替代官方分类。
fn project(kind: Kind, source: Source, id: &str, current: &str, job: &Job) -> Result<Project> {
    let data = match source {
        Source::Modrinth => {
            ensure!(
                modrinth::id(id) && modrinth::id(current),
                "Modrinth 资源来源记录无效。"
            );
            Value::Null
        }
        Source::CurseForge => {
            let number = |s: &str| {
                s.parse::<i32>()
                    .ok()
                    .filter(|n| *n > 0 && n.to_string() == s)
            };
            let id = number(id).context("CurseForge 项目编号无效。")?;
            ensure!(number(current).is_some(), "CurseForge 文件编号无效。");
            json!({"id":id})
        }
        _ => bail!("此来源不支持资源包和光影包更新。"),
    };
    let mut project = Project {
        source,
        kind,
        id: id.to_owned(),
        name: String::new(),
        author: String::new(),
        description: String::new(),
        website: String::new(),
        icon: String::new(),
        data: Arc::new(data),
    };
    if source == Source::CurseForge {
        let data = curse::details(&project, job).context("无法核对 CurseForge 资源项目和类别。")?;
        return curse::from_project(Arc::unwrap_or_clone(data), kind);
    }
    let data = modrinth::details(&project, job).context("无法核对 Modrinth 资源项目和类别。")?;
    let title = text(&data["title"]).trim();
    ensure!(valid_text(title, 256), "Modrinth 资源项目名称无效。");
    project.name = title.to_owned();
    project.website = format!("https://modrinth.com/{}/{id}", modrinth::category(kind));
    Ok(project)
}

/// 复用安装时的 ZIP 归属和下载信息检查，分别读取两个平台实际主文件的摘要及长度。
fn identity(project: &Project, row: &Release) -> Result<(String, u64)> {
    if project.source == Source::CurseForge {
        let file = curse::File::from_release(project, row)?;
        return Ok((file.sha1, file.size));
    }
    row.validate_file(project)?;
    let sha = files::hash(text(&row.data["file"]["hashes"]["sha1"]), 40)?;
    Ok((sha, row.size().context("Modrinth 未提供资源主文件大小。")?))
}

/// 仅在项目和附件已确定后利用上游标签排除明显不同的规格。统一 32x、x32 和 32x32 写法。
fn variants(row: &Release) -> BTreeSet<String> {
    // 同一个项目可能把画质写成 ShaderLite，或把分辨率直接连在名称后面，例如 Pack32x。
    let mut labels = String::new();
    let mut lower = false;
    for ch in format!("{} {}", row.file_name(), row.name).chars() {
        if lower && ch.is_ascii_uppercase() {
            labels.push(' ');
        }
        labels.push(if ch == '×' {
            'x'
        } else {
            ch.to_ascii_lowercase()
        });
        lower = ch.is_ascii_lowercase();
    }
    let mut tags = BTreeSet::new();
    for word in labels.split(|c: char| !c.is_ascii_alphanumeric()) {
        if matches!(
            word,
            "lite"
                | "low"
                | "medium"
                | "high"
                | "ultra"
                | "extreme"
                | "standard"
                | "default"
                | "full"
                | "basic"
                | "classic"
                | "legacy"
                | "cinematic"
                | "balanced"
                | "quality"
                | "vibrant"
                | "reimagined"
                | "unbound"
                | "pbr"
                | "rtx"
                | "vanilla"
                | "performance"
                | "potato"
        ) {
            tags.insert(word.to_owned());
        }
        // 读取紧邻 x 的数字，兼顾 24x 等非二次幂规格。忽略 1.21.x 这类版本通配符。
        for (idx, _) in word.match_indices('x') {
            let left = word[..idx]
                .rsplit(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap_or_default();
            let right = word[idx + 1..]
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap_or_default();
            for n in [left, right] {
                if let Ok(size @ 4..=8192) = n.parse::<u16>() {
                    tags.insert(format!("{size}x"));
                }
            }
        }
    }
    tags
}

/// 无更新、无可验证来源或同内容重新发布时保持原文件。任何替换都要求发布时间严格晚于当前文件。
pub(super) fn newer(
    kind: Kind,
    mc: &str,
    source: Option<(Source, &str, &str)>,
    sha1: &str,
    size: u64,
    job: &Job,
) -> Result<Option<(Project, Release)>> {
    job.check()?;
    ensure!(
        matches!(kind, Kind::Resource | Kind::Shader) && minecraft_version(mc),
        "请选择资源包或光影包及有效的游戏版本。"
    );
    ensure!(
        (1..=files::MAX_FILE).contains(&size),
        "本地资源文件大小无效。"
    );
    let local = (files::hash(sha1, 40)?, size);
    let detected;
    let (platform, id, current) = if let Some(record) = source {
        detected = Value::Null;
        record
    } else {
        let Some(row) = identify(&local.0, job)? else {
            return Ok(None);
        };
        detected = row;
        (
            Source::Modrinth,
            text(&detected["project_id"]),
            text(&detected["id"]),
        )
    };
    let project = project(kind, platform, id, current, job)?;
    let mut query = Query {
        source: platform,
        kind,
        mc: mc.to_owned(),
        limit: 30,
        ..Query::default()
    };
    query.validate()?;
    // 摘要接口也能命中副附件。只接受唯一主 ZIP，且须与后续项目版本列表再次交叉核对。
    if source.is_none() {
        let Some(old) = modrinth_media::release(&query, &project, &detected, String::new()) else {
            return Ok(None);
        };
        if identity(&project, &old)? != local {
            return Ok(None);
        }
    }
    // Modrinth 一次返回所有匹配发布。CurseForge 按接口页长翻页，不能用过滤后的行数推算偏移。
    let releases = if platform == Source::Modrinth {
        modrinth::versions(&query, &project, job)
            .context("无法获取 Modrinth 资源版本，请稍后重试。")?
    } else {
        let mut items = Vec::new();
        loop {
            job.check()?;
            query.validate()?;
            let page = curse::versions(&query, &project, job)
                .context("无法获取 CurseForge 资源版本，请稍后重试。")?;
            items.extend(
                page.items
                    .into_iter()
                    .filter(|r| r.mc == mc && curse::compatible(&r.data, mc, "")),
            );
            query.offset += query.limit;
            if query.offset >= page.total {
                break;
            }
        }
        items
    };
    let old = releases
        .iter()
        .find(|r| r.id == current)
        .context("平台兼容版本中找不到当前资源，请手动选择版本。")?;
    ensure!(
        identity(&project, old)? == local,
        "当前资源与平台主文件不符，已保留本地文件。"
    );
    let mut newest = text(&old.data["fileDate"])
        .parse::<Timestamp>()
        .context("无法确认当前资源的发布时间，请手动选择版本。")?;
    let tags = variants(old);
    let renderers = rows(&old.data["loaders"]);
    let mut selected = None;
    for row in &releases {
        job.check()?;
        if row.id == current
            || row.mc != mc
            || row.data["releaseType"] != 1
            || (platform == Source::Modrinth && row.data["status"] != "listed")
        {
            continue;
        }
        let Ok(date) = text(&row.data["fileDate"]).parse::<Timestamp>() else {
            continue;
        };
        if date <= newest || variants(row) != tags {
            continue;
        }
        // 保留原光影包已声明支持的渲染器，避免从 Iris 专版切到 OptiFine 专版。
        if kind == Kind::Shader
            && !renderers
                .iter()
                .all(|v| rows(&row.data["loaders"]).contains(v))
        {
            continue;
        }
        let Ok(file) = identity(&project, row) else {
            continue;
        };
        // 最新版与本地内容相同时仍推进时间，防止回退到夹在两次发布间的其他文件。
        newest = date;
        selected = (file != local).then_some(row);
    }
    job.check()?;
    Ok(selected.map(|row| (project, row.clone())))
}
