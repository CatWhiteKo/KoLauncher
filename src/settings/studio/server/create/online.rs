//! 官方来源只走项目的 HTTPS 客户端。原版从官方清单逐层核验摘要，Fabric 使用官方服务端引导包。
use super::*;
use reqwest::Client;
use serde_json::Value;
use sha1::{Digest, Sha1};
use sha2::Sha256;
use tempfile::NamedTempFile;
use url::Url;
use zip::{ZipWriter, write::SimpleFileOptions};

/// 网络响应按块限长，统一处理取消、进度和传输截断；只有声明准确长度的核心显示字节进度。
async fn fetch(
    client: &Client,
    url: &str,
    limit: u64,
    exact: bool,
    mut out: impl Write,
    job: &Job,
) -> Result<String> {
    job.check()?;
    let mut response = client.get(url).send().await?.error_for_status()?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "服务端下载响应异常。"
    );
    let length = response.content_length();
    ensure!(
        length.is_none_or(|n| n <= limit),
        "服务端下载超过大小限制。"
    );
    let mut hash = Sha1::new();
    let mut done = 0u64;
    while let Some(chunk) = response.chunk().await? {
        job.check()?;
        done += chunk.len() as u64;
        ensure!(done <= limit, "官方文件超过声明大小。");
        out.write_all(&chunk)?;
        hash.update(&chunk);
        if exact {
            job.download_progress(
                t("下载原版服务端", "Downloading vanilla server"),
                done,
                limit,
            );
        }
    }
    ensure!(
        done > 0 && length.is_none_or(|n| done == n) && (!exact || done == limit),
        "官方文件下载不完整。"
    );
    Ok(hex::encode(hash.finalize()))
}

async fn json(client: &Client, url: &str, sha1: Option<&str>, job: &Job) -> Result<Value> {
    let mut bytes = Vec::new();
    let hash = fetch(client, url, io::MAX_CONFIG, false, &mut bytes, job).await?;
    ensure!(
        sha1.is_none_or(|value| value == hash),
        "版本描述 SHA-1 不匹配。"
    );
    Ok(serde_json::from_slice(&bytes)?)
}

/// 元数据里的 URL 不能跳转到任意来源，路径还必须与同条记录的摘要一致。
fn source(record: &Value, host: &str, prefix: &str) -> Result<(Url, String)> {
    let url = Url::parse(
        record["url"]
            .as_str()
            .context("官方清单中没有服务端下载地址。")?,
    )?;
    let hash = record["sha1"].as_str().context("官方清单缺少 SHA-1。")?;
    ensure!(
        hash.len() == 40
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && url.scheme() == "https"
            && url.host_str() == Some(host)
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path().starts_with(&format!("{prefix}/{hash}/")),
        "官方服务端地址或校验信息异常。"
    );
    Ok((url, hash.to_owned()))
}

async fn vanilla(client: &Client, item: &Instance, stage: &Path, job: &Job) -> Result<String> {
    // 严格匹配实例的游戏 ID，没有服务端的快照直接报错，绝不退回其他版本。
    let list = json(
        client,
        "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json",
        None,
        job,
    )
    .await?;
    let mut matches = list["versions"]
        .as_array()
        .context("官方版本目录无效。")?
        .iter()
        .filter(|row| row["id"] == item.version);
    let version = matches
        .next()
        .context("官方清单中没有该游戏版本，请选择可信的本地核心。")?;
    ensure!(matches.next().is_none(), "官方清单中的版本不唯一。");
    let (url, hash) = source(version, "piston-meta.mojang.com", "/v1/packages")?;
    let metadata = json(client, url.as_str(), Some(&hash), job).await?;
    ensure!(metadata["id"] == item.version, "原版服务端版本不符。");
    let server = &metadata["downloads"]["server"];
    let (url, hash) = source(server, "piston-data.mojang.com", "/v1/objects")?;
    let bytes = server["size"]
        .as_u64()
        .filter(|n| *n > 0)
        .context("没有有效的服务端大小。")?;
    io::space::require(stage, bytes)?;
    let mut file = NamedTempFile::new_in(stage)?;
    let _slot = crate::packs::game_slot(job).await?;
    let mut response = client.get(url.as_str()).send().await?.error_for_status()?;
    ensure!(
        response.status() == reqwest::StatusCode::OK
            && response
                .content_length()
                .is_none_or(|length| length == bytes),
        "服务端下载响应异常。"
    );
    let mut done = 0u64;
    if let Some(parts) =
        crate::packs::segments::prepare(client, &response, bytes, file.path(), job).await?
    {
        parts
            .write(response, &mut file, bytes, job, |count| {
                done += count as u64;
                job.download_progress(
                    t("下载原版服务端", "Downloading vanilla server"),
                    done,
                    bytes,
                );
            })
            .await?;
    } else {
        let mut hash_state = Sha1::new();
        while let Some(chunk) = response.chunk().await? {
            job.check()?;
            done += chunk.len() as u64;
            ensure!(done <= bytes, "官方文件超过声明大小。");
            job.received(chunk.len() as u64)?;
            file.write_all(&chunk)?;
            hash_state.update(&chunk);
            job.download_progress(
                t("下载原版服务端", "Downloading vanilla server"),
                done,
                bytes,
            );
        }
        ensure!(
            done == bytes && hex::encode(hash_state.finalize()) == hash,
            "原版服务端 SHA-1 校验失败。"
        );
    }
    job.check()?;
    ensure!(
        done == bytes && file.as_file().metadata()?.len() == bytes,
        "服务端下载不完整。"
    );
    file.as_file().sync_all()?;
    drop(file.persist_noclobber(stage.join("server.jar"))?);
    Ok("server.jar".into())
}

fn check_fabric(item: &Instance, job: &Job) -> Result<()> {
    // 与启动器安装模块共用匹配规则。官方无头服务端需要 0.12 起的 Loader。
    let version = semver::Version::parse(&item.loader_version)?;
    ensure!(
        (version.major > 0 || version.minor >= 12)
            && game::loader_versions(&item.version, game::ModLoader::Fabric, job)?
                .iter()
                .any(|build| build.version == item.loader_version),
        "Fabric 没有对应的自动服务端，请选择匹配的本地核心。"
    );
    Ok(())
}

async fn fabric(client: &Client, item: &Instance, stage: &Path, job: &Job) -> Result<String> {
    // 只让官方指定引导程序的稳定构建，Loader 和游戏版本始终来自实例本身。
    let versions = json(
        client,
        "https://meta.fabricmc.net/v2/versions/installer",
        None,
        job,
    )
    .await?;
    let installer = versions
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["stable"] == true))
        .and_then(|row| row["version"].as_str())
        .context("Fabric 未提供稳定的服务端引导程序。")?;
    semver::Version::parse(installer)?;
    let url = format!(
        "https://maven.fabricmc.net/net/fabricmc/fabric-installer/{installer}/fabric-installer-{installer}-server.jar"
    );
    let mut checksum = Vec::new();
    fetch(
        client,
        &format!("{url}.sha256"),
        256,
        false,
        &mut checksum,
        job,
    )
    .await?;
    let mut bytes = Vec::new();
    fetch(client, &url, io::MAX_CONFIG, false, &mut bytes, job).await?;
    ensure!(
        hex::encode(Sha256::digest(&bytes))
            .eq_ignore_ascii_case(std::str::from_utf8(&checksum)?.trim()),
        "Fabric 服务端引导程序 SHA-256 校验失败。"
    );

    // 按 Fabric Meta 的 ServerBootstrap 约定只追加版本属性，无需在创建阶段执行安装器。
    let name = "fabric-server.jar";
    let mut file = File::options()
        .create_new(true)
        .write(true)
        .read(true)
        .open(stage.join(name))?;
    file.write_all(&bytes)?;
    let mut jar = ZipWriter::new_append(file)?;
    jar.start_file("install.properties", SimpleFileOptions::default())?;
    write!(
        jar,
        "fabric-loader-version={}\ngame-version={}",
        item.loader_version, item.version
    )?;
    jar.finish()?.sync_all()?;
    Ok(name.into())
}

pub(super) fn download(item: &Instance, stage: &Path, job: &Job) -> Result<String> {
    job.progress(
        t("核对官方服务端版本", "Checking official server versions"),
        0,
        0,
    );
    // 查询加载器本身使用独立的异步运行时；查询完成后再进入下载，避免嵌套阻塞。
    if item.loader == "fabric" {
        check_fabric(item, job)?;
    }
    io::run(job, async {
        let client = io::async_client()?;
        match item.loader.as_str() {
            "" => vanilla(&client, item, stage, job).await,
            "fabric" => fabric(&client, item, stage, job).await,
            _ => anyhow::bail!("该加载器需要本地服务端核心或模板。"),
        }
    })
}
