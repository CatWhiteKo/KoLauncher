//! 本地 ZIP、其他世界和 Modrinth 共用同一条暂存与检查流程，后台线程不改写世界。
use super::*;
use crate::packs::{check_local, open_local, safe_relative};
use inspect::{MAX_EXPANDED, MAX_FILES, MAX_ZIP};
use reqwest::{StatusCode, header};
use serde::Deserialize;
use sha2::{Digest, Sha512};
use std::io::{Read, Seek, Write};
use tempfile::NamedTempFile;
use url::Url;

/// 分页条件与版本绑定。翻页时只使用已提交的搜索词，不误用正在输入的新内容。
#[derive(Deserialize)]
pub(super) struct Project {
    pub project_id: String,
    pub title: String,
    pub description: String,
    pub author: String,
}

#[derive(Deserialize)]
pub(super) struct Page {
    pub hits: Vec<Project>,
    pub total_hits: usize,
    pub offset: usize,
    #[serde(skip)]
    pub term: String,
}

#[derive(Clone, Deserialize)]
pub(super) struct File {
    pub filename: String,
    pub size: u64,
    url: String,
    hashes: Hashes,
}

#[derive(Clone, Deserialize)]
struct Hashes {
    sha512: String,
}

#[derive(Deserialize)]
struct Version {
    project_id: String,
    version_number: String,
    version_type: String,
    game_versions: Vec<String>,
    loaders: Vec<String>,
    files: Vec<File>,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    dependency_type: String,
}

#[derive(Clone)]
pub(super) struct Release {
    pub title: String,
    pub file: File,
    pub required: usize,
}

/// 公共网络配置禁用自动跳转并携带启动器标识。目录只读取固定官方接口的有界 JSON。
fn request<T: serde::de::DeserializeOwned>(url: Url, job: &Job) -> Result<T> {
    job.check()?;
    let response = io::client()?.get(url).send()?.error_for_status()?;
    ensure!(response.status().is_success(), "Modrinth 返回了重定向。");
    let mut bytes = Vec::new();
    response.take(io::MAX_CONFIG + 1).read_to_end(&mut bytes)?;
    job.check()?;
    ensure!(
        bytes.len() as u64 <= io::MAX_CONFIG,
        "Modrinth 返回的目录过大。"
    );
    Ok(serde_json::from_slice(&bytes)?)
}

pub(super) const PAGE: usize = 20;
pub(super) fn search(mc: &str, term: String, offset: usize, job: &Job) -> Result<Page> {
    let mut url = Url::parse("https://api.modrinth.com/v2/search")?;
    // v2 的主类型可以是 mod，按所有版本包含的 datapack 类型筛选双端发布项目。
    let filters = serde_json::json!([
        ["all_project_types:datapack", "categories:datapack"],
        [format!("versions:{mc}")]
    ]);
    url.query_pairs_mut()
        .append_pair("facets", &filters.to_string())
        .append_pair("query", term.trim())
        .append_pair("limit", &PAGE.to_string())
        .append_pair("offset", &offset.to_string());
    let mut page: Page = request(url, job)?;
    page.hits.retain(|p| {
        p.project_id.len() == 8 && p.project_id.bytes().all(|c| c.is_ascii_alphanumeric())
    });
    page.term = term;
    Ok(page)
}

pub(super) fn releases(mc: &str, project: &str, job: &Job) -> Result<Vec<Release>> {
    ensure!(
        project.len() == 8 && project.bytes().all(|c| c.is_ascii_alphanumeric()),
        "项目标识异常。"
    );
    let mut url = Url::parse(&format!(
        "https://api.modrinth.com/v2/project/{project}/version"
    ))?;
    url.query_pairs_mut()
        .append_pair("loaders", r#"["datapack"]"#)
        .append_pair("game_versions", &serde_json::to_string(&[mc])?);
    let versions: Vec<Version> = request(url, job)?;
    let mut choices = Vec::new();
    for version in versions {
        // 项目级匹配不能证明某个具体版本发布了数据包。禁止将同项目的模组 JAR 当作 ZIP。
        if version.project_id != project
            || !version.game_versions.iter().any(|s| s == mc)
            || !version.loaders.iter().any(|s| s == "datapack")
        {
            continue;
        }
        let required = version
            .dependencies
            .iter()
            .filter(|d| d.dependency_type == "required")
            .count();
        for file in version.files {
            if !valid_name(&file.filename) || !(1..=MAX_ZIP).contains(&file.size) {
                continue;
            }
            choices.push(Release {
                title: format!("{}   ·   {}", version.version_number, version.version_type),
                file,
                required,
            });
        }
    }
    ensure!(
        !choices.is_empty(),
        "该项目没有适用于 Minecraft {mc} 的数据包 ZIP。"
    );
    Ok(choices)
}

fn valid_name(name: &str) -> bool {
    safe_relative(name) && !name.contains('/') && !name.starts_with('.') && name.ends_with(".zip")
}

pub(super) struct Ready {
    pub name: String,
    pub info: Info,
    pub warnings: Vec<String>,
    pub file: NamedTempFile,
    pub required: usize,
    digest: Vec<u8>,
}

impl Ready {
    /// 预览可能停留很久，提交前从原临时文件重新读取，防止内容在确认期间变化。
    pub fn check(&self, job: &Job) -> Result<()> {
        let file = self.file.reopen()?;
        ensure!(
            copy(
                file,
                std::io::sink(),
                self.file.as_file().metadata()?.len(),
                job
            )? == self.digest,
            "暂存数据包已变化，请重新选择。"
        );
        Ok(())
    }
}

fn copy(mut input: impl Read, mut output: impl Write, size: u64, job: &Job) -> Result<Vec<u8>> {
    ensure!(
        (1..=MAX_ZIP).contains(&size),
        "数据包 ZIP 为空或超过 256 MiB。"
    );
    let mut hash = Sha512::new();
    let mut done = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        job.check()?;
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        done += n as u64;
        ensure!(done <= size, "数据包超过声明长度。");
        hash.update(&buffer[..n]);
        output.write_all(&buffer[..n])?;
        job.download_progress(tr("传输与校验数据包"), done, size);
    }
    ensure!(done == size, "数据包传输不完整。");
    Ok(hash.finalize().to_vec())
}

/// 从其他世界复制目录包时打成独立 ZIP。拒绝目录联接，绝不共享可写文件。
fn compress(path: &Path, file: &mut NamedTempFile, job: &Job) -> Result<Vec<u8>> {
    check_local(path)?;
    let _folder = identify_directory(path)?;
    ensure!(
        exists(&path.join("pack.mcmeta"), false)?,
        "请选择含 pack.mcmeta 的数据包目录。"
    );
    let mut zip = zip::ZipWriter::new(file.as_file_mut());
    let mut remaining = MAX_EXPANDED;
    let mut count = 0;
    for entry in walkdir::WalkDir::new(path).follow_links(false).min_depth(1) {
        job.check()?;
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        ensure!(
            io::regular(&meta) && (meta.is_dir() || meta.is_file()),
            "数据包内含链接或特殊文件。"
        );
        if meta.is_dir() {
            continue;
        }
        let name = entry
            .path()
            .strip_prefix(path)?
            .to_str()
            .context("数据包文件名无效。")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        count += 1;
        ensure!(
            safe_relative(&name) && count <= MAX_FILES,
            "数据包路径无效或文件过多。"
        );
        remaining = remaining
            .checked_sub(meta.len())
            .context("数据包超过 1 GiB。")?;
        zip.start_file(name, zip::write::SimpleFileOptions::default())?;
        let mut source = open_local(entry.path())?.take(meta.len() + 1);
        let mut buffer = [0u8; 64 * 1024];
        let mut bytes = 0;
        loop {
            job.check()?;
            let n = source.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            bytes += n as u64;
            zip.write_all(&buffer[..n])?;
        }
        ensure!(bytes == meta.len(), "数据包内容已变化。");
    }
    zip.finish()?;
    copy(
        file.reopen()?,
        std::io::sink(),
        file.as_file().metadata()?.len(),
        job,
    )
}

pub(super) enum Source {
    Local(PathBuf),
    Remote(Release),
}

/// 只接收已经核对过来源的 Modrinth 附件。分段和单路回退共用一个客户端及同一暂存文件。
async fn download(
    url: Url,
    size: u64,
    expected: &[u8],
    file: &mut NamedTempFile,
    job: &Job,
) -> Result<()> {
    // 在发请求和计算区间之前检查声明大小，无 Content-Length 时也必须遵守此上限。
    ensure!(
        (1..=MAX_ZIP).contains(&size),
        "数据包 ZIP 为空或超过 256 MiB。"
    );
    let client = io::async_client()?;
    let mut allow_segments = true;
    loop {
        // 每次请求单独获取名额，直到响应处理完毕才释放。客户端禁用跳转，始终请求同一地址。
        let _slot = crate::packs::game_slot(job).await?;
        let mut response = client
            .get(url.clone())
            .header(header::ACCEPT_ENCODING, "identity")
            .send()
            .await?
            .error_for_status()?;
        ensure!(
            response.status() == StatusCode::OK
                && !response.headers().contains_key(header::CONTENT_RANGE)
                && response.content_length().is_none_or(|len| len == size),
            "Modrinth 附件响应、区间或长度无效。"
        );
        let mut done = 0u64;
        if allow_segments
            && let Some(parts) =
                crate::packs::segments::prepare(&client, &response, size, file.path(), job).await?
        {
            // 公共接收器负责计量实际流量。各段可能乱序到达，合并后复用本地 ZIP 的有界校验。
            let result = parts
                .write(response, file, size, job, |count| {
                    done += count as u64;
                    job.download_progress(tr("正在下载数据包"), done, size);
                })
                .await;
            match result {
                Ok(())
                    if done == size
                        && file.as_file().metadata()?.len() == size
                        && copy(file.reopen()?, std::io::sink(), size, job)? == expected =>
                {
                    return Ok(());
                }
                Ok(()) => eprintln!("数据包分段长度或 SHA-512 不符，改用单路下载。"),
                Err(error) => {
                    job.check()?;
                    eprintln!("数据包分段下载失败，改用单路下载，{error:#}");
                }
            }
            // 首个响应已被消费，截断并归零后只允许再发一次完整请求，避免混入旧区间。
            file.as_file().set_len(0)?;
            file.rewind()?;
            allow_segments = false;
            continue;
        }

        // 未启用分段或探测不支持时直接读取原响应，按接收顺序写盘并计算摘要，无需再回读。
        let mut hash = Sha512::new();
        while let Some(chunk) = response.chunk().await? {
            job.received(chunk.len() as u64)?;
            ensure!(chunk.len() as u64 <= size - done, "数据包超过声明长度。");
            file.write_all(&chunk)?;
            hash.update(&chunk);
            done += chunk.len() as u64;
            job.download_progress(tr("传输与校验数据包"), done, size);
        }
        ensure!(done == size, "数据包传输不完整。");
        ensure!(
            &hash.finalize()[..] == expected,
            "数据包 SHA-512 与 Modrinth 声明不一致。"
        );
        return Ok(());
    }
}

pub(super) fn stage(model: &Model, source: Source, job: &Job) -> Result<Ready> {
    let mut file = {
        let _guard = model.target.check()?;
        NamedTempFile::new_in(&model.target.item.path)?
    };
    let (name, digest, required) = match source {
        Source::Local(path) => {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .context("文件名无效。")?;
            if fs::symlink_metadata(&path)?.is_dir() {
                (format!("{name}.zip"), compress(&path, &mut file, job)?, 0)
            } else {
                ensure!(valid_name(name), "请选择扩展名为 .zip 的数据包。");
                check_local(path.parent().context("找不到源目录。")?)?;
                let input = open_local(&path)?;
                let size = input.metadata()?.len();
                (name.to_owned(), copy(input, &mut file, size, job)?, 0)
            }
        }
        Source::Remote(release) => {
            let remote = release.file;
            let url = Url::parse(&remote.url)?;
            ensure!(
                url.scheme() == "https"
                    && url.host_str() == Some("cdn.modrinth.com")
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.port().is_none()
                    && url.path().starts_with("/data/"),
                "Modrinth 附件地址无效。"
            );
            let expected = hex::decode(remote.hashes.sha512)?;
            ensure!(expected.len() == 64, "附件缺少有效 SHA-512。");
            // 暂存任务在同步后台线程中运行，仅为附件创建一次运行时。预览提交前仍复核同一摘要。
            io::run(job, download(url, remote.size, &expected, &mut file, job))?;
            (remote.filename, expected, release.required)
        }
    };
    ensure!(valid_name(&name), "数据包名称不安全。");
    let key = crate::packs::local_file_key(&name);
    ensure!(
        model
            .rows
            .iter()
            .all(|row| crate::packs::local_file_key(&row.name) != key),
        "世界中已有 {name}，未覆盖原文件。"
    );
    job.progress(tr("检查 ZIP 与数据包格式"), 0, 0);
    file.as_file().sync_all()?;
    let info = inspect::archive(file.reopen()?, model.format, true, job)?;
    // 对大包做路径交集可能需要遍历数万项，随校验一起完成，确认页只读取结果。
    let warnings = world::warnings(&info, &model.rows, &name);
    Ok(Ready {
        name,
        file,
        digest,
        info,
        warnings,
        required,
    })
}

/// 共享目录仅作为复制来源。没有加载器提供全局加载时，也不会误报所有世界都已启用。
pub(super) fn sources(model: &Model, job: &Job) -> Result<Vec<(String, PathBuf)>> {
    let _guard = model.target.check()?;
    let game = model.target.item.game_dir();
    let mut roots = vec![(tr("实例共享目录").to_owned(), game.join("datapacks"))];
    for entry in fs::read_dir(game.join("saves"))? {
        job.check()?;
        let path = entry?.path();
        let meta = fs::symlink_metadata(&path)?;
        if !io::regular(&meta) || !meta.is_dir() || path == model.target.world {
            continue;
        }
        if exists(&path.join("level.dat"), false)? {
            roots.push((
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                path.join("datapacks"),
            ));
        }
    }
    let mut rows = Vec::new();
    for (title, dir) in roots {
        if !exists(&dir, true)? {
            continue;
        }
        let _dir = identify_directory(&dir)?;
        for entry in fs::read_dir(&dir)? {
            job.check()?;
            let path = entry?.path();
            let meta = fs::symlink_metadata(&path)?;
            if !io::regular(&meta) {
                continue;
            }
            if (meta.is_file() && path.extension().is_some_and(|s| s == "zip"))
                || (meta.is_dir() && exists(&path.join("pack.mcmeta"), false)?)
            {
                rows.push((title.clone(), path));
                ensure!(rows.len() <= 16_384, "可复制的数据包数量过多。");
            }
        }
    }
    rows.sort();
    Ok(rows)
}
