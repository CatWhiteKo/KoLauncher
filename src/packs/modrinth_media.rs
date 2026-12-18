//! Modrinth 资源包、旧版材质包和光影包共用的发布快照。
//! ZIP 整体交给游戏，不展开到实例，也不替用户安装渲染器或修改启用顺序。
use super::{
    Artifact, Kind, Origin, Payload, Plan, Preview, Profile, Project, Query, Release, Source,
    Target, archive::Archive, curse, install, modrinth, rows, text,
};
use crate::job::Job;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

/// 主附件必须唯一且为 ZIP。作者未标记主附件时，只允许唯一的候选 ZIP，不擅自决定分辨率。
fn primary(entry: &Value, kind: Kind) -> Option<&Value> {
    let mut marked = None;
    let mut zip = None;
    let mut ambiguous = false;
    for file in rows(&entry["files"]) {
        let selected = match file.get("primary") {
            Some(v) => v.as_bool()?,
            None => false,
        };
        if !curse::safe_name(text(&file["filename"]), kind) {
            if selected {
                return None;
            }
            continue;
        }
        if selected && marked.replace(file).is_some() {
            return None;
        }
        ambiguous |= zip.replace(file).is_some();
    }
    marked.or(if ambiguous { None } else { zip })
}

/// 项目搜索与版本查询都可能返回跨版本项目，需要在绑定确认框前再次核对具体发布支持的游戏版本。
pub(super) fn release(
    query: &Query,
    project: &Project,
    entry: &Value,
    name: String,
) -> Option<Release> {
    if !rows(&entry["game_versions"]).iter().any(|v| v == &query.mc) {
        return None;
    }
    let zip = primary(entry, project.kind)?;
    let category = modrinth::category(project.kind);
    let version = text(&entry["id"]);
    let channel = match text(&entry["version_type"]) {
        "release" => 1,
        "beta" => 2,
        "alpha" => 3,
        _ => 0,
    };
    // 保留公开状态供批量安装排除归档版本。作者正文、其他附件、完整版本数组不随每一行常驻。
    let data = json!({
        "project_id":project.id, "id":version, "category":category, "game":query.mc,
        "fileName":zip["filename"], "fileLength":zip["size"], "fileDate":entry["date_published"],
        "releaseType":channel, "status":entry["status"], "file":zip, "loaders":entry["loaders"]
    });
    Some(Release {
        id: version.to_owned(),
        name,
        mc: query.mc.clone(),
        loader: String::new(),
        website: format!(
            "https://modrinth.com/{category}/{}/version/{version}",
            project.id
        ),
        source: Source::Modrinth,
        project: project.id.clone(),
        data: Arc::new(data),
    })
}

/// 确认前和真正开始下载时均复查项目、版本、类别、游戏版本及附件归属，拒绝跨项目 CDN 地址。
pub(super) fn file(
    kind: Kind,
    project: &str,
    version: &str,
    mc: &str,
    row: &Value,
) -> Result<Artifact> {
    ensure!(
        matches!(kind, Kind::Resource | Kind::Shader)
            && modrinth::id(project)
            && modrinth::id(version)
            && row["project_id"] == project
            && row["id"] == version
            && row["category"] == modrinth::category(kind)
            && row["game"] == mc,
        "Modrinth 资源类别、项目或版本与选择不符。"
    );
    // 使用模组和整合包相同的强摘要、大小及 HTTPS 来源核验。路径固定为本项目的官方 CDN。
    let file = modrinth::attachment(&row["file"])?;
    ensure!(
        row["fileName"] == file.path
            && row["fileLength"] == file.size
            && curse::safe_name(&file.path, kind)
            && matches!(&file.origin, Origin::Remote(urls)
                if urls.len()==1 && urls[0].path().starts_with(&format!("/data/{project}/"))),
        "Modrinth 资源主文件不是当前项目的有效 ZIP。"
    );
    Ok(file)
}

pub(super) fn validate(project: &Project, release: &Release) -> Result<()> {
    ensure!(
        project.source == Source::Modrinth
            && release.source == project.source
            && release.project == project.id
            && release.loader.is_empty(),
        "所选资源与 Modrinth 项目不符。"
    );
    file(
        project.kind,
        &project.id,
        &release.id,
        &release.mc,
        &release.data,
    )?;
    Ok(())
}

pub(super) fn preview(
    root: &Path,
    project: &Project,
    release: &Release,
    target: Option<&Target>,
) -> Result<Preview> {
    validate(project, release)?;
    let target = target.context("请选择接收资源的实例。")?;
    ensure!(
        target.mc == release.mc,
        "所选资源不适用于目标实例的游戏版本。"
    );
    install::verify_target(root, target)?;
    // 保留实例已有的加载器记录。即便原版实例没有加载器，仍可下载 ZIP 后再决定启用方式。
    Plan {
        source: Some(Source::Modrinth),
        kind: project.kind,
        project: project.id.clone(),
        release: release.id.clone(),
        version: release.name.clone(),
        profile: Profile {
            mc: target.mc.clone(),
            loader: target.loader.clone(),
            loader_version: target.loader_version.clone(),
        },
        payload: Payload::Single {
            target: target.clone(),
            file: release.data.clone(),
        },
    }
    .preview(project.name.clone())
}

/// 网络缓存或可复用的现有文件都要检查实际压缩包内容。图库图片和着色器源码不会解压到磁盘。
pub(super) fn check_archive(path: &Path, folder: &str, file: &Artifact, job: &Job) -> Result<()> {
    let mut zip =
        Archive::open(path, Some((&file.hash, file.size)), job).context("无法校验资源 ZIP。")?;
    match folder {
        "resourcepacks" => {
            let bytes = zip
                .member("pack.mcmeta", 512 * 1024, job)
                .context("根目录缺少有效的 pack.mcmeta。")?;
            let value: Value = serde_json::from_slice(&bytes).context("资源包元数据无效。")?;
            ensure!(value["pack"].is_object(), "资源包缺少 pack 元数据。");
        }
        "shaderpacks" => ensure!(
            zip.contains_file(|name| name.starts_with("shaders/")),
            "光影包根目录缺少 shaders 文件。"
        ),
        "texturepacks" => ensure!(
            zip.contains_file(|name| name.ends_with(".png")),
            "旧版材质包缺少 PNG 纹理。"
        ),
        _ => bail!("未知的资源目录。"),
    }
    Ok(())
}
