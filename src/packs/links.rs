//! 资源链接只提供项目和发布的定位信息。原始地址、查询参数及片段都不交给网络层。
use super::{
    Kind, Project, Query, Release, Source, curse, minecraft_version, modrinth, modrinth_mod,
    network, numeric_id, rows, supported_loader, text, valid_text,
};
use crate::job::Job;
use anyhow::{Context, Result, bail, ensure};
use percent_encoding::percent_decode_str;
use serde_json::json;
use url::Url;

/// 数字项目号与纯数字短名不是同一种寻址方式，必须由路径区分，不能按搜索排名猜测。
enum Link<'a> {
    Modrinth(&'a str, Option<String>),
    CurseSlug(&'a str, Option<u64>),
    CurseId(u64, Option<u64>),
}

impl Query {
    /// 先截住疑似地址。即使域名伪造或路径有错，也不能回退为站内关键词搜索。
    pub(crate) fn looks_like_link(input: &str) -> bool {
        let input = input.trim();
        let head = input
            .split(['/', '?', '#', '\\'])
            .next()
            .unwrap_or_default();
        input.contains("://")
            || input.starts_with("//")
            || input.contains('\\')
            || input
                .get(..6)
                .is_some_and(|s| s.eq_ignore_ascii_case("https:"))
            || input
                .get(..5)
                .is_some_and(|s| s.eq_ignore_ascii_case("http:"))
            || (head.contains('.') && input.contains('/'))
            || head.eq_ignore_ascii_case("modrinth.com")
            || head.eq_ignore_ascii_case("curseforge.com")
    }

    /// 链接详情使用独立的查询快照。目录排序、关键词和高级搜索条件不参与精确寻址。
    pub(crate) fn resolve_link(&self, job: &Job) -> Result<(Query, Project, Option<Release>)> {
        job.check()?;
        let (mut kind, link) = parse(&self.term, self.kind)?;
        // 数字短链不带类型。只请求一次项目元数据，用返回的正式分类决定应当套用的实例限制。
        let numeric = if let Link::CurseId(id, _) = &link {
            let url = Url::parse(&format!("https://api.curseforge.com/v1/mods/{id}"))?;
            let mut reply =
                network::curse_api(&url, None, job).context("无法读取 CurseForge 项目。")?;
            let row = reply["data"].take();
            ensure!(
                row["id"] == *id && row["gameId"] == 432,
                "CurseForge 项目编号或游戏不符。"
            );
            kind = match row["classId"].as_u64() {
                Some(4471) => Kind::Pack,
                Some(6) => Kind::Mod,
                Some(12) => Kind::Resource,
                Some(6552) => Kind::Shader,
                _ => bail!("不支持此 CurseForge 资源类型。"),
            };
            Some(curse::from_project(row, kind)?)
        } else {
            None
        };
        // 新建整合包和操作现有实例不能互相切换；实例内可临时查看另一类资源。
        ensure!(
            (kind == Kind::Pack) == (self.kind == Kind::Pack),
            "请在添加实例中打开整合包链接，在目标实例的下载页打开其他资源。"
        );
        let source = match &link {
            Link::Modrinth(..) => Source::Modrinth,
            Link::CurseSlug(..) | Link::CurseId(..) => Source::CurseForge,
        };
        // 两个来源各自使用默认的有效分页长度。绝不把剪贴板中的链接传给通用查询校验或缓存。
        let mut query = Query::packs(source);
        query.kind = kind;
        query.mc.clone_from(&self.mc);
        // 资源包和光影仅绑定 Minecraft 版本。模组必须有实例实际使用或已明确选择的加载器。
        if matches!(kind, Kind::Pack | Kind::Mod) {
            query.loader.clone_from(&self.loader);
        }
        ensure!(
            kind == Kind::Pack || minecraft_version(&query.mc),
            "请先选择有效的游戏版本。"
        );
        ensure!(
            kind != Kind::Mod || supported_loader(&query.loader),
            "请先在模组页为目标实例选择加载器。"
        );
        query.validate()?;

        // 两站仅访问各自内置目录接口。先取得不可变项目号，再核对指定发布的归属与兼容范围。
        let (project, release) = match link {
            Link::Modrinth(key, version) => {
                let project = modrinth_project(kind, key, job)?;
                let release = version
                    .as_deref()
                    .map(|v| modrinth_release(&query, &project, v, job))
                    .transpose()?;
                (project, release)
            }
            Link::CurseSlug(slug, file) => {
                let project = curse_project(kind, slug, job)?;
                let release = file
                    .map(|id| curse_release(&query, &project, id, job))
                    .transpose()?;
                (project, release)
            }
            Link::CurseId(_, file) => {
                // 复用已通过项目编号、游戏和类别核验的快照，不再按名称发起第二次搜索。
                let project = numeric.context("缺少已核验的 CurseForge 项目。")?;
                let release = file
                    .map(|id| curse_release(&query, &project, id, job))
                    .transpose()?;
                (project, release)
            }
        };
        job.check()?;
        if let Some(item) = &release {
            // 复用手选版本的附件、摘要、分类和授权核验。刷新只按已核对的不可变编号重新定位。
            item.validate_file(&project)?;
            query.term = match source {
                Source::Modrinth => format!(
                    "https://modrinth.com/{}/{}/version/{}",
                    modrinth::category(kind),
                    project.id,
                    item.id
                ),
                Source::CurseForge => format!(
                    "https://www.curseforge.com/projects/{}/files/{}",
                    project.id, item.id
                ),
                Source::Ftb => unreachable!("链接只支持两个资源平台"),
            };
        }
        Ok((query, project, release))
    }
}

/// 原文逐段匹配，避免 URL 规范化提前吞掉点段、反斜线或空的用户信息。
fn parse(input: &str, current: Kind) -> Result<(Kind, Link<'_>)> {
    let raw = input.trim();
    ensure!(
        raw.len() <= 8192
            && !raw.contains('\\')
            && !raw.contains(char::is_control)
            && !raw.contains(char::is_whitespace),
        "资源链接过长或包含非法字符。"
    );
    // 官网分享参数和页内锚点只影响网页展示，既不传给接口，也不能覆盖实例版本或加载器。
    let base = raw.split(['?', '#']).next().unwrap_or_default();
    let address = match base.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => rest,
        Some(_) => bail!("请使用 HTTPS 官方资源链接。"),
        None => base,
    };
    let (host, path) = address.split_once('/').context("链接缺少项目路径。")?;
    let path = path.strip_suffix('/').unwrap_or(path);
    let parts: Vec<_> = path.split('/').collect();
    ensure!(
        parts.iter().all(|s| !s.is_empty()),
        "项目路径不能包含空段。"
    );
    match host.to_ascii_lowercase().as_str() {
        "modrinth.com" | "www.modrinth.com" => {
            let (category, key, version) = match parts.as_slice() {
                [category, key] | [category, key, "versions"] => (*category, *key, None),
                [category, key, "version", value] => (*category, *key, Some(*value)),
                _ => bail!("请粘贴 Modrinth 项目页或单个版本页链接。"),
            };
            let kind = match category {
                "modpack" => Kind::Pack,
                "mod" => Kind::Mod,
                "resourcepack" => Kind::Resource,
                "shader" => Kind::Shader,
                _ => bail!("不支持此 Modrinth 资源类型。"),
            };
            ensure!(
                key.len() <= 64
                    && !key.starts_with(['.', '+'])
                    && key
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-.+".contains(&c)),
                "Modrinth 项目短名或编号无效。"
            );
            // 作者版本号可能包含加号和编码后的空格。只解码一次，解码结果只做本地精确比较。
            let version = version
                .map(|value| -> Result<String> {
                    let decoded = percent_decode_str(value)
                        .decode_utf8()
                        .context("版本号编码无效。")?;
                    ensure!(
                        valid_text(&decoded, 128)
                            && decoded.trim() == decoded.as_ref()
                            && !matches!(decoded.as_ref(), "." | "..")
                            && !decoded.contains(['/', '\\', '%', '?', '#']),
                        "Modrinth 版本号无效。"
                    );
                    Ok(decoded.into_owned())
                })
                .transpose()?;
            Ok((kind, Link::Modrinth(key, version)))
        }
        "curseforge.com" | "www.curseforge.com" => {
            // 仅允许规范的正十进制编号，过滤负数、前导零、越界值和额外路径。
            let number = |s: &str| -> Result<u64> {
                s.parse::<i32>()
                    .ok()
                    .filter(|n| *n > 0 && n.to_string() == s)
                    .map(|n| n as u64)
                    .context("CurseForge 项目或文件编号无效。")
            };
            let file = |suffix: &[&str]| -> Result<Option<u64>> {
                match suffix {
                    [] | ["files"] | ["files", "all"] => Ok(None),
                    ["files" | "download", id] => Ok(Some(number(id)?)),
                    _ => bail!("请粘贴 CurseForge 项目页或单个文件页链接。"),
                }
            };
            match parts.as_slice() {
                ["projects", id, rest @ ..] => {
                    Ok((current, Link::CurseId(number(id)?, file(rest)?)))
                }
                ["minecraft", category, slug, rest @ ..] => {
                    let kind = match *category {
                        "modpacks" => Kind::Pack,
                        "mc-mods" => Kind::Mod,
                        "texture-packs" => Kind::Resource,
                        "shaders" => Kind::Shader,
                        _ => bail!("不支持此 CurseForge 资源类型。"),
                    };
                    ensure!(
                        slug.len() <= 128
                            && slug
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)),
                        "CurseForge 项目短名无效。"
                    );
                    Ok((kind, Link::CurseSlug(*slug, file(rest)?)))
                }
                _ => bail!("请使用 CurseForge 的 Minecraft 项目或文件链接。"),
            }
        }
        _ => bail!("仅支持 Modrinth 和 CurseForge 官方网站的资源链接。"),
    }
}

/// 只把验证过的项目键作为单独路径段添加到固定 API。响应必须同时匹配键、类别和永久编号。
fn modrinth_project(kind: Kind, key: &str, job: &Job) -> Result<Project> {
    let mut url = Url::parse("https://api.modrinth.com/v2/project")?;
    url.path_segments_mut().expect("固定目录端点").push(key);
    let data = network::catalog(Source::Modrinth, url, job)
        .context("无法读取 Modrinth 项目，请检查链接或网络。")?;
    let id = text(&data["id"]);
    let slug = text(&data["slug"]);
    let category = modrinth::category(kind);
    let name = text(&data["title"]).trim();
    ensure!(
        modrinth::id(id)
            && (key == id || key == slug)
            && data["project_type"] == category
            && valid_text(name, 256),
        "Modrinth 返回的项目编号、短名或类型与链接不符。"
    );
    // 详情接口不保证返回作者名，缺失时留空。官网和备用查询均使用已确认的永久编号。
    let icon = network::address(text(&data["icon_url"]))
        .filter(|u| u.host_str() == Some("cdn.modrinth.com"))
        .map(String::from)
        .unwrap_or_default();
    Ok(Project {
        source: Source::Modrinth,
        kind,
        id: id.to_owned(),
        name: name.to_owned(),
        author: text(&data["author"]).chars().take(128).collect(),
        description: text(&data["description"]).chars().take(2048).collect(),
        website: format!("https://modrinth.com/{category}/{id}"),
        icon,
        data: json!({"slug": id, "downloadCount": data["downloads"],
            "environment":super::jarinfo::Environment::modrinth(&data).record()})
        .into(),
    })
}

/// 先用正常目录的附件、平台和客户端规则取得所有兼容候选，不能只在第一页找同名项。
fn modrinth_release(query: &Query, project: &Project, key: &str, job: &Job) -> Result<Release> {
    let mut items = if query.kind == Kind::Mod {
        modrinth_mod::versions(query, project, job)
    } else {
        modrinth::versions(query, project, job)
    }
    .context("无法核对 Modrinth 的客户端发布，请检查项目或网络。")?;
    // 整合包的原始版本解析尚未套用游戏与加载器筛选，必须在精确匹配前补齐。
    if query.kind == Kind::Pack {
        items.retain(|item| {
            (query.mc.is_empty()
                || rows(&item.data["game_versions"])
                    .iter()
                    .any(|g| g == &query.mc))
                && (query.loader.is_empty()
                    || rows(&item.data["loaders"])
                        .iter()
                        .any(|l| l == &query.loader))
        });
    }
    if let Some(i) = items.iter().position(|r| r.id == key) {
        return Ok(items.swap_remove(i));
    }
    // 八位字母数字是平台永久编号的格式，未命中时禁止降级为同名版本号，尤其是刷新已下架发布时。
    ensure!(
        !modrinth::id(key),
        "指定发布不存在或不兼容当前游戏和加载器。"
    );
    // 官网也会以作者版本号寻址。媒体和整合包的展示快照没有版本号，从同一目录缓存取回原字段。
    // 不按标题、文件名或部分字符串猜测。出现同号的多个兼容发布时要求提供永久编号。
    if query.kind == Kind::Mod {
        // 模组保留了完整发布快照，直接按作者版本号匹配，避免重新读取大型项目的版本列表。
        items.retain(|item| item.data["version_number"] == key);
    } else {
        let mc = (query.kind != Kind::Pack).then_some(query.mc.as_str());
        let data = modrinth::fetch_project(project, true, mc, job)
            .context("无法核对 Modrinth 版本号。")?;
        let entries = data
            .as_array()
            .filter(|list| list.len() <= 4096)
            .context("Modrinth 版本列表无效。")?;
        let mut ids = std::collections::HashSet::new();
        for entry in entries {
            job.check()?;
            ensure!(
                entry["project_id"] == project.id,
                "Modrinth 版本不属于此项目。"
            );
            ensure!(modrinth::id(text(&entry["id"])), "Modrinth 发布编号无效。");
            if entry["version_number"] == key {
                ids.insert(text(&entry["id"]));
            }
        }
        items.retain(|r| ids.contains(r.id.as_str()));
    }
    let mut matches = items.into_iter();
    let release = matches
        .next()
        .context("找不到该版本，或它不兼容当前游戏和加载器。")?;
    ensure!(
        matches.next().is_none(),
        "有多个兼容发布使用此版本号，请粘贴含版本编号的链接。"
    );
    Ok(release)
}

/// 使用官方 slug 参数和游戏分类定位项目，镜像忽略过滤条件时也只接收唯一的精确匹配。
fn curse_project(kind: Kind, slug: &str, job: &Job) -> Result<Project> {
    let class = match kind {
        Kind::Pack => "4471",
        Kind::Mod => "6",
        Kind::Resource => "12",
        Kind::Shader => "6552",
    };
    let mut url = Url::parse("https://api.curseforge.com/v1/mods/search")?;
    url.query_pairs_mut()
        .append_pair("gameId", "432")
        .append_pair("classId", class)
        .append_pair("slug", slug)
        .append_pair("pageSize", "30");
    let reply = network::curse_api(&url, None, job)
        .context("无法读取 CurseForge 项目，请检查链接或网络。")?;
    let list = reply["data"]
        .as_array()
        .filter(|list| list.len() <= 30)
        .context("CurseForge 项目列表无效。")?;
    let mut exact = list.iter().filter(|row| row["slug"] == slug);
    let row = exact
        .next()
        .context("未找到短名完全匹配的 CurseForge 项目。")?;
    ensure!(exact.next().is_none(), "CurseForge 返回了多个同名项目。");
    // 平台适配器再核对 Minecraft、分类编号、名称与项目号，并裁掉 latestFiles。
    curse::from_project(row.clone(), kind)
}

/// 通过单文件接口直达旧版本。此接口没有列表查询的加载器过滤，因此不能把缺失标签视为已匹配。
fn curse_release(query: &Query, project: &Project, id: u64, job: &Job) -> Result<Release> {
    job.check()?;
    let owner = numeric_id(&project.data["id"])?;
    let url = Url::parse(&format!(
        "https://api.curseforge.com/v1/mods/{owner}/files/{id}"
    ))?;
    let mut reply = network::curse_api(&url, None, job)
        .context("无法读取指定的 CurseForge 文件，请检查文件编号或网络。")?;
    let row = reply["data"].take();
    ensure!(
        row["gameId"] == 432 && row["modId"] == owner && row["id"] == id,
        "此文件与链接指定的 Minecraft 项目或文件编号不符。"
    );
    // 同时校验显式版本和加载器，不能用文件名推断，也不放宽用户在整合包目录指定的条件。
    let tags = rows(&row["gameVersions"]);
    ensure!(
        (query.mc.is_empty() || tags.iter().any(|v| v == &query.mc))
            && (query.loader.is_empty()
                || tags
                    .iter()
                    .any(|v| text(v).eq_ignore_ascii_case(&query.loader))),
        "文件未声明支持当前游戏版本或加载器。"
    );
    let games: Vec<_> = tags
        .iter()
        .map(text)
        .filter(|s| minecraft_version(s))
        .collect();
    let loaders: Vec<_> = tags
        .iter()
        .map(|v| text(v).to_ascii_lowercase())
        .filter(|s| supported_loader(s))
        .collect();
    // 官网入口只从核验后的项目元数据重建。文件名和客户端可用性随后统一交给 validate_file 检查。
    let name = [text(&row["displayName"]), text(&row["fileName"])]
        .into_iter()
        .find(|s| valid_text(s, 512))
        .context("文件名称无效。")?;
    Ok(Release {
        id: id.to_string(),
        name: name.to_owned(),
        mc: match games.as_slice() {
            [only] => (*only).to_owned(),
            _ => query.mc.clone(),
        },
        loader: match loaders.as_slice() {
            [only] => only.clone(),
            _ => query.loader.clone(),
        },
        website: format!("{}/files/{id}", project.website.trim_end_matches('/')),
        source: Source::CurseForge,
        project: project.id.clone(),
        data: row.into(),
    })
}

#[cfg(test)]
#[test]
fn official_project_links_only() -> Result<()> {
    // 分享参数不能改变指定版本，也不能接受同名前缀的第三方站点。
    assert!(
        matches!(parse("https://modrinth.com/mod/sodium/version/v1%2Bbuild?x=1",Kind::Mod)?,
        (Kind::Mod, Link::Modrinth("sodium", Some(v))) if v == "v1+build")
    );
    assert!(matches!(
        parse(
            "https://www.curseforge.com/minecraft/mc-mods/jei/files/123",
            Kind::Mod
        )?,
        (Kind::Mod, Link::CurseSlug("jei", Some(123)))
    ));
    for address in [
        "https://modrinth.com.example.org/mod/x",
        "https://modrinth.com/mod/x/version/a%2Fb",
        "https://www.curseforge.com@other.test/minecraft/mc-mods/jei",
    ] {
        assert!(parse(address, Kind::Mod).is_err());
    }
    Ok(())
}
