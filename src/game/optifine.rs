//! OptiFine 作为可选的 Forge 模组安装。队列只保存官网文件名，不保存临时下载链接。
use super::{LoaderSelection, ModLoader, valid_id};
use crate::{io, job::Job, library::identify_directory, packs::LocalJar};
use anyhow::{Context, Result, ensure};
use scraper::{Html, Selector};
use std::{
    fs,
    path::{Path, PathBuf},
};

const SITE: &str = "https://optifine.net/";
const PAGE_LIMIT: usize = 2 * 1024 * 1024;
const JAR_LIMIT: usize = 32 * 1024 * 1024;

pub(crate) struct Build {
    pub file: String,
    pub label: String,
    pub forge: String,
}

impl Build {
    pub fn matches(&self, version: &str) -> bool {
        self.forge == version
            || (!self.forge.contains('.') && version.rsplit('.').next() == Some(&self.forge))
    }

    pub fn preview(&self) -> bool {
        self.file.starts_with("preview_")
    }
}

// 网页仅提供版本、文件名和短期令牌，地址始终由固定 HTTPS 来源构建，客户端不跟随重定向。
fn fetch(path: &str, jar: Option<&str>, job: &Job) -> Result<Vec<u8>> {
    let limit = if jar.is_some() { JAR_LIMIT } else { PAGE_LIMIT };
    io::run(job, async {
        let mut response = io::async_client()?
            .get(format!("{SITE}{path}"))
            .send()
            .await
            .map_err(|err| err.without_url())?;
        ensure!(
            response.status() == reqwest::StatusCode::OK,
            "OptiFine 官网返回 {}。",
            response.status()
        );
        if let Some(file) = jar {
            let disposition = response
                .headers()
                .get(reqwest::header::CONTENT_DISPOSITION)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default();
            let name = disposition
                .split(';')
                .find_map(|part| part.trim().strip_prefix("filename="))
                .map(|name| name.trim_matches('"'));
            // 官网在预览版响应头中使用 preview/，落盘仍只使用目录中的单个文件名。
            ensure!(
                name == Some(file)
                    || file.strip_prefix("preview_").is_some_and(|base| {
                        name.and_then(|n| n.strip_prefix("preview/")) == Some(base)
                    }),
                "OptiFine 官网返回的文件名与选择不符。"
            );
        }
        let total = response.content_length().unwrap_or(0);
        ensure!(total <= limit as u64, "OptiFine 响应过大。");
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|err| err.without_url())? {
            job.received(chunk.len() as u64)?;
            ensure!(bytes.len() + chunk.len() <= limit, "OptiFine 响应过大。");
            bytes.extend_from_slice(&chunk);
            if jar.is_some() {
                job.download_progress("下载 OptiFine", bytes.len() as u64, total);
            }
        }
        ensure!(!bytes.is_empty(), "OptiFine 官网返回空文件。");
        Ok(bytes)
    })
}

fn parse_catalog(html: &str, mc: &str) -> Result<Vec<Build>> {
    let document = Html::parse_document(html);
    let rows = Selector::parse("tr.downloadLine").unwrap();
    let mirror = Selector::parse(".colMirror a[href]").unwrap();
    let forge = Selector::parse(".colForge").unwrap();
    ensure!(
        document.select(&rows).next().is_some(),
        "无法解析 OptiFine 版本目录。"
    );
    let mc = match mc {
        "1.8" => "1.8.0",
        "1.9" => "1.9.0",
        _ => mc,
    };
    let prefix = format!("OptiFine_{mc}_");
    Ok(document
        .select(&rows)
        .filter_map(|row| {
            let href = row.select(&mirror).next()?.attr("href")?;
            let file = href.split_once("adloadx?f=")?.1;
            let name = file.strip_prefix("preview_").unwrap_or(file);
            let label = name.strip_prefix(&prefix)?.strip_suffix(".jar")?;
            let text = row.select(&forge).next()?.text().collect::<String>();
            let version = text.trim().strip_prefix("Forge ")?.trim_start_matches('#');
            // 排除 Forge N/A、NeoForge 和其他游戏版本，不把 1.21.1 匹配成 1.21。
            if !valid_id(file)
                || !valid_id(label)
                || !version.split('.').all(|s| s.parse::<u32>().is_ok())
            {
                return None;
            }
            Some(Build {
                file: file.into(),
                label: label.replace('_', " "),
                forge: version.into(),
            })
        })
        .collect())
}

pub(crate) fn versions(mc: &str, job: &Job) -> Result<Vec<Build>> {
    let bytes = fetch("downloads", None, job)?;
    parse_catalog(std::str::from_utf8(&bytes)?, mc)
}

fn download_path(html: &str, file: &str) -> Result<String> {
    let prefix = format!("downloadx?f={file}&x=");
    let doc = Html::parse_document(html);
    let links = Selector::parse("a[href]").unwrap();
    let token = doc
        .select(&links)
        .find_map(|link| {
            let token = link.attr("href")?.strip_prefix(&prefix)?;
            (token.len() == 32 && token.bytes().all(|c| c.is_ascii_hexdigit())).then_some(token)
        })
        .context("未找到对应的 OptiFine 官方下载链接。")?;
    Ok(format!("{prefix}{token}"))
}

pub(crate) struct Staged {
    path: PathBuf,
    jar: LocalJar,
}

/// 新建、延迟准备和原地切换都在暂存区完成下载。恢复队列时重新核对官网目录。
pub(crate) fn prepare(
    stage: &Path,
    mc: &str,
    loader: Option<&LoaderSelection>,
    job: &Job,
) -> Result<Option<Staged>> {
    let Some(LoaderSelection {
        kind,
        optifine: Some(file),
        ..
    }) = loader
    else {
        return Ok(None);
    };
    ensure!(
        *kind == ModLoader::Forge && valid_id(file),
        "OptiFine 安装选项无效。"
    );
    job.progress("核对 OptiFine 版本", 0, 0);
    ensure!(
        versions(mc, job)?.iter().any(|build| build.file == *file),
        "所选 OptiFine 不适用于此游戏版本或已下架，请重新选择。"
    );
    let page = fetch(&format!("adloadx?f={file}"), None, job)?;
    let link = download_path(std::str::from_utf8(&page)?, file)?;
    let data = fetch(&link, Some(file), job)?;
    job.check()?;
    let path = stage.join(file);
    io::write_atomic(&path, &data)?;
    let jar = LocalJar::checked(&path)?;
    let mut archive = zip::ZipArchive::new(crate::packs::open_local(&path)?)?;
    ensure!(
        archive.by_name("META-INF/MANIFEST.MF").is_ok()
            && archive.by_name("optifine/Installer.class").is_ok(),
        "下载的文件不是有效的 OptiFine 模组。"
    );
    Ok(Some(Staged { path, jar }))
}

/// 仅新增文件，不替换模板或已有实例中的 OptiFine。组件提交失败时按文件身份撤回本次新增。
pub(crate) fn publish(
    staged: Option<Staged>,
    game: &Path,
    commit: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let Some(staged) = staged else {
        return commit();
    };
    let _game = identify_directory(game)?;
    let mods = game.join("mods");
    if let Err(error) = fs::create_dir(&mods)
        && error.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(error.into());
    }
    let _mods = identify_directory(&mods)?;
    for entry in fs::read_dir(&mods)? {
        let name = entry?.file_name().to_string_lossy().to_ascii_lowercase();
        let name = name.strip_prefix("preview_").unwrap_or(&name);
        ensure!(
            !(name.starts_with("optifine")
                && (name.ends_with(".jar") || name.ends_with(".jar.disabled"))),
            "实例或模板中已有 OptiFine，请先移除旧版或取消勾选。"
        );
    }
    let destination = mods.join(staged.path.file_name().context("缺少 OptiFine 文件名。")?);
    staged.jar.move_new(&staged.path, &destination)?;
    if let Err(err) = commit() {
        staged
            .jar
            .move_new(&destination, &staged.path)
            .context("组件切换失败，无法撤回 OptiFine，请检查 mods 目录。")?;
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "OptiFine_1.20.1_HD_U_I6.jar";

    #[test]
    fn catalog_filters_game_and_loader() -> Result<()> {
        let mut html = String::from("<table>");
        for (file, loader) in [
            (FILE, "Forge 47.2.18"),
            ("preview_OptiFine_1.20.1_HD_U_I6_pre1.jar", "Forge #1234"),
            ("OptiFine_1.20_HD_U_I5.jar", "Forge 46.0.14"),
            ("OptiFine_1.20.1_HD_U_I7.jar", "Forge N/A"),
            ("OptiFine_1.20.1_HD_U_I8.jar", "NeoForge #119"),
            ("OptiFine_1.20.1_../wrong.jar", "Forge 47.2.18"),
        ] {
            html.push_str(&format!("<tr class='downloadLine'><td class='colMirror'><a href='http://optifine.net/adloadx?f={file}'></a></td><td class='colForge'>{loader}</td></tr>"));
        }
        html.push_str("</table>");
        let builds = parse_catalog(&html, "1.20.1")?;
        assert_eq!(builds.len(), 2);
        assert_eq!(builds[0].label, "HD U I6");
        assert!(builds[0].matches("47.2.18") && !builds[0].matches("47.2.1"));
        assert!(builds[1].preview() && builds[1].matches("1.2.3.1234"));
        assert_eq!(parse_catalog(&html, "1.20")?.len(), 1);
        let link = format!("downloadx?f={FILE}&x={:032x}", 12);
        assert_eq!(
            download_path(&format!("<a href='{link}'>Download</a>"), FILE)?,
            link
        );
        assert!(download_path(&format!("<a href='https://example.org/{link}'>"), FILE).is_err());
        assert!(download_path(&format!("<a href='{link}'>"), "wrong.jar").is_err());
        Ok(())
    }

    #[test]
    fn optifine_queue_and_rollback() -> Result<()> {
        use std::io::Write;
        let old = serde_json::json!({"kind":"Forge","version":"47.2.18"});
        let mut loader: LoaderSelection = serde_json::from_value(old.clone())?;
        assert_eq!(serde_json::to_value(&loader)?, old);
        let root = tempfile::tempdir()?;
        let job = Job::new(&egui::Context::default(), "测试");
        assert!(prepare(root.path(), "1.20.1", Some(&loader), &job)?.is_none());
        loader.optifine = Some(FILE.into());
        let saved = serde_json::to_vec(&loader)?;
        assert!(serde_json::from_slice::<LoaderSelection>(&saved)? == loader);
        loader.kind = ModLoader::NeoForge;
        assert!(prepare(root.path(), "1.20.1", Some(&loader), &job).is_err());

        let path = root.path().join(FILE);
        let mut zip = zip::ZipWriter::new(fs::File::create(&path)?);
        zip.start_file("sample", zip::write::SimpleFileOptions::default())?;
        zip.write_all(b"test")?;
        drop(zip.finish()?);
        let game = root.path().join(".minecraft");
        fs::create_dir(&game)?;
        let stage = || -> Result<_> {
            Ok(Some(Staged {
                path: path.clone(),
                jar: LocalJar::checked(&path)?,
            }))
        };
        let dest = game.join("mods").join(FILE);
        assert!(publish(stage()?, &game, || anyhow::bail!("模拟组件切换失败")).is_err());
        assert!(path.is_file() && !dest.exists());
        let old = game.join("mods/OptiFine_old.jar.disabled");
        fs::write(&old, b"original")?;
        assert!(publish(stage()?, &game, || Ok(())).is_err());
        assert_eq!(fs::read(&old)?, b"original");
        fs::remove_file(old)?;
        publish(stage()?, &game, || Ok(()))?;
        assert!(dest.is_file() && !path.exists());
        Ok(())
    }

    #[test]
    #[ignore = "联网下载旧版 Forge 和 OptiFine，不启动游戏"]
    fn live_optifine_forge() -> Result<()> {
        use crate::library::{self, Library};
        let tmp = tempfile::tempdir()?;
        let mut lib = Library::open_portable(tmp.path())?;
        let file = "preview_OptiFine_1.8.9_HD_U_M6_pre2.jar";
        let loader = LoaderSelection {
            kind: ModLoader::Forge,
            version: "11.15.1.1902".into(),
            optifine: Some(file.into()),
        };
        let job = Job::with_download_limit(&egui::Context::default(), "Forge + OptiFine", 1);
        let id = library::publish_game(
            &lib.root,
            &serde_json::json!({"id":"1.8.9"}),
            "Forge",
            Some(&loader),
            None,
            &job,
        )?;
        lib.scan()?;
        let item = lib.instance(&id).unwrap();
        assert!(!item.needs_preparation()? && item.game_dir().join("mods").join(file).is_file());
        assert_eq!(item.loader_version, loader.version);
        Ok(())
    }

    #[test]
    #[ignore = "联网核对 OptiFine 官网及延迟创建流程，不执行下载的 JAR"]
    fn live_optifine_deferred() -> Result<()> {
        use crate::library::{self, Library};
        let tmp = tempfile::tempdir()?;
        let mut lib = Library::open_portable(tmp.path())?;
        let loader = LoaderSelection {
            kind: ModLoader::Forge,
            version: "47.2.18".into(),
            optifine: Some(FILE.into()),
        };
        let job = Job::new(&egui::Context::default(), "OptiFine");
        let id = library::preferences::publish_deferred(
            &lib.root,
            "1.20.1",
            "Forge",
            Some(&loader),
            &job,
        )?;
        lib.scan()?;
        let item = lib.instance(&id).unwrap();
        assert!(item.needs_preparation()? && item.game_dir().join("mods").join(FILE).is_file());
        assert_eq!(item.loader_version, loader.version);
        Ok(())
    }
}
