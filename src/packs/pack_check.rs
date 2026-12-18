//! 整合包更新只读取平台发行目录，不下载压缩包。当前发行缺失时拒绝按文件名猜测。
use super::*;
use crate::locale::tr;
use serde_json::json;

// FTB 使用 Unix 时间，另两个平台使用带时区的 RFC 3339。只在同一项目内比较。
fn published(row: &Release) -> Result<i64> {
    if row.source == Source::Ftb {
        return row.data["released"]
            .as_i64()
            .filter(|v| *v > 0)
            .context("FTB 未提供有效的发布时间。");
    }
    let t = text(&row.data["fileDate"])
        .parse::<jiff::Timestamp>()
        .context("平台未提供有效的发布时间。")?;
    Ok(t.as_millisecond())
}

pub(crate) fn pack_updates(record: &Value, job: &Job) -> Result<(Project, Vec<Release>)> {
    let invalid = tr("此实例缺少可核验的整合包来源。");
    let id = text(&record["project"]);
    let current = text(&record["release"]);
    let source = match text(&record["source"]) {
        "modrinth" => Source::Modrinth,
        "ftb" => Source::Ftb,
        "curseforge" => Source::CurseForge,
        _ => anyhow::bail!(invalid),
    };
    for key in [id, current] {
        ensure!(
            if source == Source::Modrinth {
                modrinth::id(key)
            } else {
                key.parse::<i32>()
                    .is_ok_and(|n| n > 0 && n.to_string() == key)
            },
            invalid
        );
    }
    // 只将核对通过的编号交给内置平台接口。来源文档不能指定下载网址、标题或执行命令。
    let mut project = Project {
        source,
        kind: Kind::Pack,
        id: id.to_owned(),
        name: String::new(),
        author: String::new(),
        description: String::new(),
        website: String::new(),
        icon: String::new(),
        data: Arc::new(json!({"id":id.parse::<u64>().ok()})),
    };
    job.check()?;
    refresh();
    let mut query = Query::packs(source);
    let mut versions = match source {
        Source::Modrinth => {
            let data = modrinth::details(&project, job)?;
            project.name = text(&data["title"]).to_owned();
            project.website = format!("https://modrinth.com/modpack/{id}");
            modrinth::versions(&query, &project, job)?
        }
        Source::Ftb => {
            let data = ftb::details(&project, job)?;
            project.name = text(&data["name"]).to_owned();
            project.website = format!("https://www.feed-the-beast.com/modpacks/{id}");
            ftb::versions(&project, job)?
        }
        Source::CurseForge => {
            project = project.confirm_source(job)?;
            let mut found = Vec::new();
            // 读取服务器分页，不能只比较第一页，否则较早安装的实例将无法定位当前版本。
            loop {
                job.check()?;
                let page = curse::versions(&query, &project, job)?;
                found.extend(page.items);
                query.offset += query.limit;
                if query.offset >= page.total {
                    break;
                }
            }
            found
        }
    };
    ensure!(valid_text(&project.name, 256), invalid);
    let baseline = versions
        .iter()
        .find(|r| r.id == current)
        .context(tr("平台未列出当前版本，无法安全判断更新。"))?;
    let date = published(baseline)?;
    let mut seen = std::collections::HashSet::new();
    versions.retain(|r| {
        r.id != current && seen.insert(r.id.clone()) && published(r).is_ok_and(|t| t > date)
    });
    versions.sort_by_cached_key(|r| std::cmp::Reverse(published(r).ok()));
    Ok((project, versions))
}
