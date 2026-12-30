//! 本地目录和 WebDAV 的单次传输。预览不产生远端写入，只有调用方完成复核后才能提交。
use super::*;
use reqwest::blocking::RequestBuilder;

/// 不把整份存档载入内存。开始发送后由本项独占提交阶段，取消只会跳过尚未提交的后续世界。
struct Upload {
    file: File,
    job: Job,
    sent: u64,
    size: u64,
}

impl Read for Upload {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.file.read(buffer)?;
        self.sent += count as u64;
        self.job
            .download_progress(t("上传世界", "Uploading world"), self.sent, self.size);
        Ok(count)
    }
}

impl Endpoint {
    // 手动另存和自动同步共享同一上传进度与大小上限，版本条件由调用方按预览结果附加。
    pub(super) fn upload_request(
        &self,
        suffix: &str,
        file: &NamedTempFile,
        job: &Job,
    ) -> Result<RequestBuilder> {
        let Self::Dav {
            url,
            user,
            password,
        } = self
        else {
            anyhow::bail!("未指定 WebDAV 文件。")
        };
        let mut url = url.clone();
        if !suffix.is_empty() {
            let file = url
                .path()
                .strip_suffix(".zip")
                .context("需要 .zip 地址。")?;
            url.set_path(&format!("{file}{suffix}.zip"));
        }
        // 沿用无重定向策略，凭据只发给明确选择的 HTTPS 主机。
        let client = io::client()?;
        let size = file.as_file().metadata()?.len();
        ensure!(size > 0 && size <= MAX, "压缩文件大小不受支持。");
        let mut data = file.reopen()?;
        std::io::Seek::rewind(&mut data)?;
        let upload = Upload {
            file: data,
            job: job.clone(),
            sent: 0,
            size,
        };
        let req = client
            .put(url)
            .timeout(crate::library::network::bounded(Duration::from_secs(900)))
            .header(reqwest::header::CONTENT_TYPE, "application/zip")
            .body(reqwest::blocking::Body::sized(upload, size));
        Ok(if user.is_empty() {
            req
        } else {
            req.basic_auth(user, Some(password))
        })
    }
    pub(super) fn fetch(
        &self,
        item: &Instance,
        job: &Job,
    ) -> Result<(Option<TempDir>, Option<String>)> {
        let stage = tempfile::tempdir_in(&item.path)?;
        let mut tag = None;
        match self {
            Self::Disk(path) => {
                let _guard = identify_directory(path.parent().context("无效目录。")?)?;
                if !saves::exists(path, false)? {
                    return Ok((None, None));
                }
                ensure!(path.metadata()?.len() <= MAX, "压缩文件过大。");
                saves::archive::unzip(path, stage.path(), job)?;
            }
            Self::Dav { .. } => {
                let Some(zip) = crate::io::run(job, async {
                    let Self::Dav {
                        url,
                        user,
                        password,
                    } = self
                    else {
                        anyhow::bail!("未指定 WebDAV 文件。")
                    };
                    let client = io::async_client()?;
                    let request = client
                        .get(url.clone())
                        .header(reqwest::header::CACHE_CONTROL, "no-cache")
                        .header(reqwest::header::ACCEPT_ENCODING, "identity")
                        .timeout(crate::library::network::bounded(Duration::from_secs(900)));
                    let request = if user.is_empty() {
                        request
                    } else {
                        request.basic_auth(user, Some(password))
                    };
                    let _slot = crate::packs::game_slot(job).await?;
                    let mut response = request
                        .send()
                        .await
                        .map_err(|_| anyhow::anyhow!("WebDAV 连接失败。"))?;
                    if response.status() == StatusCode::NOT_FOUND {
                        return Ok(None);
                    }
                    ensure!(
                        response.status() == StatusCode::OK
                            && !response
                                .headers()
                                .contains_key(reqwest::header::CONTENT_RANGE),
                        "WebDAV HTTP {}",
                        response.status().as_u16()
                    );
                    tag = automatic::strong_tag(response.headers());
                    // 同一份预览只接受一个响应。无强版本时分段会混入不同快照，带认证时也不能另发匿名请求。
                    let mut zip = NamedTempFile::new_in(&item.path)?;
                    let mut received = 0u64;
                    ensure!(
                        response.content_length().is_none_or(|length| length <= MAX),
                        "WebDAV 文件过大。"
                    );
                    let total = response.content_length().unwrap_or(0);
                    while let Some(chunk) = response
                        .chunk()
                        .await
                        .map_err(|_| anyhow::anyhow!("WebDAV 下载中断。"))?
                    {
                        job.check()?;
                        received += chunk.len() as u64;
                        ensure!(
                            received <= MAX && (total == 0 || received <= total),
                            "WebDAV 文件过大。"
                        );
                        job.received(chunk.len() as u64)?;
                        zip.write_all(&chunk)?;
                        job.download_progress("WebDAV", received, total);
                    }
                    ensure!(total == 0 || received == total, "WebDAV 下载不完整。");
                    Ok(Some(zip))
                })?
                else {
                    return Ok((None, None));
                };
                if !saves::archive::extract(zip.path(), stage.path(), job)? {
                    // 没有参与预览的附加文件不在本地内容摘要中，不能授权后续整包覆盖。
                    tag = None;
                }
            }
        }
        saves::validate_world(stage.path())?;
        Ok((Some(stage), tag))
    }
    pub(super) fn send(
        &self,
        mut file: NamedTempFile,
        duplicate: bool,
        job: &Job,
    ) -> Result<String> {
        let suffix = if duplicate {
            format!("-{}", uuid::Uuid::new_v4().simple())
        } else {
            String::new()
        };
        file.as_file_mut().sync_all()?;
        match self {
            Self::Disk(path) => {
                let stem = path
                    .file_stem()
                    .context("目标文件名无效。")?
                    .to_string_lossy();
                let dest = path.with_file_name(format!("{stem}{suffix}.zip"));
                job.commit()?;
                file.persist_noclobber(&dest)
                    .context("目标已存在，请重新预览。")?;
                Ok(dest.display().to_string())
            }
            Self::Dav { .. } => {
                let request = self
                    .upload_request(&suffix, &file, job)?
                    .header(IF_NONE_MATCH, "*");
                let _connection = io::run(job, packs::game_slot(job))?;
                job.commit()?;
                let status = request
                    .send()
                    .map_err(|_| anyhow::anyhow!("WebDAV 上传失败，请重新预览。"))?
                    .status();
                ensure!(
                    matches!(
                        status,
                        StatusCode::OK | StatusCode::CREATED | StatusCode::NO_CONTENT
                    ),
                    "WebDAV HTTP {}，请重新预览。",
                    status.as_u16()
                );
                Ok(format!("WebDAV {} {suffix}.zip", t("已上传", "uploaded")))
            }
        }
    }
}
