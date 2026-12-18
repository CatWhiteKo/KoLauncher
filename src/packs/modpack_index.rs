//! Modpack Index 仅用于查找整合包。目录中的站内编号、文件链接和版本信息不参与安装。

use super::{
    Kind, Page, Project, Query, Source, minecraft_version, modrinth, network, numeric_id, rows,
    supported_loader, text, valid_text,
};
use crate::job::Job;
use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::LazyLock};
use url::Url;

/// 启动器的条件必须能逐项传给索引。总下载量和最近更新会合并同一项目的多个平台，
/// 无法还原站内排序。分类、关注数、热度、创建时间和高级筛选也保留在各自平台。
fn options(query: &Query) -> Option<(&'static str, &'static str)> {
    if query.kind != Kind::Pack
        || query.filters != Default::default()
        || !(1..=100).contains(&query.limit)
        || !query.offset.is_multiple_of(query.limit)
        || (!query.mc.is_empty() && !minecraft_version(&query.mc))
        || (!query.loader.is_empty() && !supported_loader(&query.loader))
    {
        return None;
    }
    // 索引会把 q 中的 version:、launcher: 等当作筛选指令。原站的普通搜索框
    // 没有启用该语法，含此类前缀的搜索仍交给原站，防止改变用户选择的平台或版本。
    if query.term.split_whitespace().any(|word| {
        word.split_once(':').is_some_and(|(prefix, _)| {
            matches!(
                prefix.to_ascii_lowercase().as_str(),
                "version"
                    | "category"
                    | "cat"
                    | "xcat"
                    | "launcher"
                    | "loader"
                    | "author"
                    | "downloads"
                    | "updated"
                    | "mod"
                    | "xmod"
                    | "mods"
            )
        })
    }) {
        return None;
    }
    // 没有关键词时，索引的 relevance 实际混排刚更新过的条目。默认推荐先展示广泛使用的
    // 整合包；一旦输入关键词，恢复按名称相关性检索。用户明确指定的平台下载榜仍走原站。
    let suggested = if query.term.trim().is_empty() {
        "downloads"
    } else {
        "relevance"
    };
    match (query.source, query.sort) {
        (Source::CurseForge, 0) => Some(("curseforge", suggested)),
        (Source::CurseForge, 4) => Some(("curseforge", "name")),
        // Modrinth 官方使用站内相关性。索引合并下载榜实测存在仅有 CurseForge 详情的条目，
        // 作为备用来源时仍按相关性查询，并在下方核对整页项目身份。
        (Source::Modrinth, 0) => Some(("modrinth", "relevance")),
        // FTB 没有独立的排序菜单，2 是目录初始值，清空筛选后为 0。
        (Source::Ftb, 0 | 2) => Some(("feed-the-beast", "relevance")),
        _ => None,
    }
}

pub(super) fn eligible(query: &Query) -> bool {
    options(query).is_some()
}

/// 仅使用各平台已获准的静态封面。合并条目的通用封面可能来自另一平台，
/// Modrinth 必须取自身记录内绑定该项目编号的图标；FTB 也可以使用 ForgeCDN 封面。
fn icon(source: Source, id: &str, raw: &str) -> String {
    network::address(raw)
        .filter(|url| {
            let host = url.host_str().unwrap_or_default();
            match source {
                Source::CurseForge => host.ends_with(".forgecdn.net"),
                Source::Modrinth => {
                    host == "cdn.modrinth.com" && url.path().starts_with(&format!("/data/{id}/"))
                }
                Source::Ftb => host == "cdn.feed-the-beast.com" || host.ends_with(".forgecdn.net"),
            }
        })
        .map(String::from)
        .unwrap_or_default()
}

/// 合并记录的 url、slug 和 id 都可能属于其他站点，只从 links 中选择当前平台的官网。
/// 官网路径必须完整匹配，不能混入其他类别、额外路径、查询参数或重定向地址。
fn project(query: &Query, launcher: &str, row: &Value) -> Result<Project> {
    let website = text(&row["links"][launcher]);
    let title = text(&row["name"]).trim();
    let thumbnail = text(&row["thumbnail_url"]);
    let (id, name, image, data) = match query.source {
        Source::CurseForge => {
            static PAGE: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(
                    r"\Ahttps://(?:www\.)?curseforge\.com/minecraft/modpacks/[a-zA-Z0-9_-]+/?\z",
                )
                .expect("内置 CurseForge 整合包地址模式应当有效")
            });
            ensure!(
                PAGE.is_match(website),
                "索引缺少有效的 CurseForge 整合包地址。"
            );
            let number = numeric_id(&row["curse_info"]["curse_id"])?;
            // 多平台记录只有聚合下载量。打开详情后由原平台补齐统计、游戏和分类，
            // 此处不填 gameId、classId 或分发许可，确保详情确认流程不会被跳过。
            let downloads = row["links"]
                .as_object()
                .filter(|links| links.len() == 1)
                .and_then(|_| row["download_count"].as_u64());
            let data = json!({
                "id": number,
                "downloadCount": downloads,
                "links": { "websiteUrl": website }
            });
            (number.to_string(), title, thumbnail, data)
        }
        Source::Modrinth => {
            let info = &row["modrinth_info"];
            let id = text(&info["project_id"]);
            let slug = text(&info["slug"]);
            // 短名只用作官网路径段和备用查询。原站返回详情与版本时继续按项目编号核对。
            ensure!(
                modrinth::id(id)
                    && !slug.is_empty()
                    && slug.len() <= 64
                    && !slug.starts_with(['.', '+'])
                    && slug
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-.+".contains(&c))
                    && website == format!("https://modrinth.com/modpack/{slug}")
                    && info["url"] == website
                    && info["client_side"] != "unsupported"
                    && (query.loader.is_empty()
                        || rows(&info["loaders"]).iter().any(|v| v == &query.loader)),
                "索引中的 Modrinth 整合包身份或客户端条件不符。"
            );
            let data = json!({"slug": slug, "downloadCount": info["downloads"].as_u64()});
            (
                id.to_owned(),
                text(&info["title"]).trim(),
                text(&info["icon_url"]),
                data,
            )
        }
        Source::Ftb => {
            // 索引没有独立的 FTB 编号字段。仅解析官方项目页 /modpacks/136_ftb_continuum_2
            // 形式的十进制前缀，绝不采用同条记录上的 CurseForge 或索引编号。
            static PAGE: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r"\Ahttps://www\.feed-the-beast\.com/modpacks/([1-9][0-9]{0,9})(?:[_-][a-zA-Z0-9_-]+)?/?\z")
                    .expect("内置 FTB 整合包地址模式应当有效")
            });
            let captures = PAGE
                .captures(website)
                .context("索引缺少有效的 FTB 整合包地址。")?;
            let number = captures[1].parse::<i32>().context("FTB 整合包编号越界。")?;
            (number.to_string(), title, thumbnail, Value::Null)
        }
    };
    ensure!(valid_text(name, 256), "索引中的整合包名称无效。");
    let author = text(&row["authors"][0]["name"]).trim();
    Ok(Project {
        source: query.source,
        kind: Kind::Pack,
        icon: icon(query.source, &id, image),
        id,
        name: name.to_owned(),
        author: if valid_text(author, 128) {
            author.to_owned()
        } else {
            String::new()
        },
        description: text(&row["summary"])
            .chars()
            .take(2048)
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        website: website.to_owned(),
        data: data.into(),
    })
}

pub(super) fn search(query: &Query, job: &Job) -> Result<Page<Project>> {
    let (launcher, sort) = options(query).context("索引无法完整表达所选整合包条件。")?;
    // 索引从第 1 页开始分页。只在偏移量与页长对齐时使用，避免换页时遗漏或重复项目。
    let page = query.offset / query.limit + 1;
    let mut url = Url::parse("https://www.modpackindex.com/api/v1/modpacks")?;
    {
        let mut params = url.query_pairs_mut();
        params
            .append_pair("launchers", launcher)
            .append_pair("sort", sort)
            .append_pair("page", &page.to_string())
            .append_pair("limit", &query.limit.to_string());
        for (key, value) in [
            ("q", query.term.trim()),
            ("versions", query.mc.as_str()),
            ("loaders", query.loader.as_str()),
        ] {
            if !value.is_empty() {
                params.append_pair(key, value);
            }
        }
    }
    let response = network::listing(query, url, job)?;
    parse_page(query, &response, job)
}

/// 内置推荐页、本地副本和联网结果共用同一套项目归属及分页校验。
pub(super) fn parse_page(query: &Query, response: &Value, job: &Job) -> Result<Page<Project>> {
    let (launcher, _) = options(query).context("该查询不能使用整合包索引。")?;
    let page = query.offset / query.limit + 1;
    let entries = response["data"]
        .as_array()
        .context("整合包索引未返回项目列表。")?;
    let meta = &response["meta"];
    let total = meta["total"]
        .as_u64()
        .filter(|n| *n <= i32::MAX as u64)
        .context("整合包索引的项目总数无效。")? as usize;
    // 接口示例中的 per_page 是十进制字符串，筛选接口实测为整数。两种表示都必须与请求一致。
    ensure!(
        meta["current_page"] == page
            && (meta["per_page"] == query.limit || meta["per_page"] == query.limit.to_string())
            && entries.len() == query.limit.min(total.saturating_sub(query.offset)),
        "整合包索引返回的分页与请求不符。"
    );
    // 任意条目归属不明或重复都交由上层回退整页，不能静默删除后继续使用原总数。
    let mut seen = HashSet::new();
    let mut items = Vec::with_capacity(entries.len());
    for row in entries {
        job.check()?;
        let item = project(query, launcher, row)?;
        ensure!(seen.insert(item.id.clone()), "整合包索引包含重复项目。");
        items.push(item);
    }
    Ok(Page { items, total })
}
