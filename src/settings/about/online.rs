//! 只检查仓库正式版，用户选择下载并确认后才交接。所有信任决定来自程序内置公钥。
use super::{entry, verify, widgets};
use crate::{
    design::*,
    io,
    job::{Job, Task},
    library::Library,
    locale::english,
};
use anyhow::{Context as _, Result, ensure};
use egui::{Context, Ui, ViewportCommand};
use reqwest::blocking::Response;
use semver::Version;
use std::{
    fs::File,
    io::{Read, Write},
    sync::Mutex,
    time::Duration,
};
use tempfile::TempDir;
use url::Url;
mod install;
pub(crate) use install::{handoff, ready, restarting, run_helper};

const MAX: u64 = 256 * 1024 * 1024;
const CURRENT: &str = env!("CARGO_PKG_VERSION");
// 交接只在本进程内保存一次，不接受磁盘上遗留的安装指令。
static PENDING: Mutex<Option<Package>> = Mutex::new(None);
struct Package {
    folder: TempDir,
    version: Version,
}
struct Release {
    version: Version,
    notes: String,
    sums: Vec<u8>,
    sig: Vec<u8>,
    size: u64,
}
enum Outcome {
    Checked(Option<Release>),
    Downloaded(Package),
}

fn t(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}
fn filename(version: &Version) -> Result<String> {
    Ok(format!("KoLauncher-{version}{}", verify::target()?))
}
fn newer(version: &Version) -> Result<bool> {
    ensure!(
        version.pre.is_empty() && version.build.is_empty(),
        "只接受正式版发布。"
    );
    Ok(*version > Version::parse(CURRENT)?)
}

/// 不使用发布说明或上游返回的任意链接。仅允许 GitHub 自身及固定的发行资产域名跳转。
fn fetch(address: &str, job: &Job) -> Result<Response> {
    let client = io::client()?;
    let mut url = Url::parse(address)?;
    for _ in 0..5 {
        job.check()?;
        ensure!(
            url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && matches!(
                    url.host_str(),
                    Some(
                        "api.github.com"
                            | "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                    )
                ),
            "发布下载地址无效。"
        );
        let response = client
            .get(url.clone())
            .timeout(Duration::from_secs(300))
            .send()
            .map_err(|err| err.without_url())?;
        if response.status().is_redirection() {
            url = url.join(
                response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .context("缺少跳转地址。")?
                    .to_str()?,
            )?;
            continue;
        }
        ensure!(
            response.status().as_u16() == 200,
            "GitHub HTTP {}",
            response.status().as_u16()
        );
        return Ok(response);
    }
    anyhow::bail!("发布地址跳转次数过多。")
}
fn asset(version: &Version, name: &str) -> String {
    format!("https://github.com/CatWhiteKo/KoLauncher/releases/download/v{version}/{name}")
}
fn small(address: &str, limit: u64, job: &Job) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    fetch(address, job)?
        .take(limit + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= limit, "发布元数据过大。");
    Ok(data)
}
fn check(job: &Job) -> Result<Outcome> {
    // 元数据仅用于选择目标，必须随后通过独立签名检查才能展示更新操作。
    let data = small(
        "https://api.github.com/repos/CatWhiteKo/KoLauncher/releases/latest",
        1024 * 1024,
        job,
    )?;
    let doc: serde_json::Value = serde_json::from_slice(&data)?;
    ensure!(
        doc["draft"] == false && doc["prerelease"] == false,
        "此版本尚未正式发布。"
    );
    let tag = doc["tag_name"]
        .as_str()
        .and_then(|v| v.strip_prefix('v'))
        .context("缺少正式版本号。")?;
    let version = Version::parse(tag)?;
    if !newer(&version)? {
        return Ok(Outcome::Checked(None));
    }
    let name = filename(&version)?;
    let size = doc["assets"]
        .as_array()
        .and_then(|rows| rows.iter().find(|a| a["name"] == name))
        .and_then(|a| a["size"].as_u64())
        .context("未找到当前平台发布包。")?;
    ensure!((1..=MAX).contains(&size), "发布包大小无效。");
    let sums = small(&asset(&version, "SHA256SUMS"), 16384, job)?;
    let sig = small(&asset(&version, "SHA256SUMS.sig"), 64, job)?;
    verify::expected(
        &hex::decode(verify::PUBLIC_KEY)?,
        &sums,
        &sig,
        &name,
        verify::target()?,
    )?;
    // 说明按纯文本显示，不将网页内容解释成操作、路径或可执行命令。
    let notes = doc["body"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(8192)
        .collect();
    Ok(Outcome::Checked(Some(Release {
        version,
        notes,
        sums,
        sig,
        size,
    })))
}
fn download(release: Release, job: &Job) -> Result<Outcome> {
    let base = io::launcher_dir()?;
    install::layout(&base)?;
    io::space::require(&base, release.size)?;
    let folder = tempfile::Builder::new()
        .prefix(".ko-update-")
        .tempdir_in(&base)?;
    // 签名清单、原始签名与发布包同目录，先逐块写入再调用离线验签共用的检查器。
    let name = filename(&release.version)?;
    let path = folder.path().join(&name);
    std::fs::write(folder.path().join("SHA256SUMS"), release.sums)?;
    std::fs::write(folder.path().join("SHA256SUMS.sig"), release.sig)?;
    let mut response = fetch(&asset(&release.version, &name), job)?;
    let mut file = File::create_new(&path)?;
    let mut buf = [0; 65536];
    let mut total = 0u64;
    loop {
        job.check()?;
        let n = response.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= release.size, "发布包超过声明大小。");
        file.write_all(&buf[..n])?;
        job.download_progress(&name, total, release.size);
    }
    ensure!(total == release.size, "发布包下载不完整。");
    file.sync_all()?;
    drop(file);
    verify::check(&path, job)?;
    Ok(Outcome::Downloaded(Package {
        folder,
        version: release.version,
    }))
}

#[derive(Default)]
pub(crate) struct Updater {
    task: Option<Task<Outcome>>,
    release: Option<Release>,
    package: Option<Package>,
    automatic: bool,
    status: String,
    confirmed: bool,
}
impl Updater {
    pub(crate) fn new(ctx: &Context, lib: &Library) -> Self {
        let mut update = Self::default();
        if !cfg!(test)
            && lib.auto_updates()
            && !verify::PUBLIC_KEY.is_empty()
            && verify::target().is_ok()
        {
            update.automatic = true;
            update.task = Some(Task::start(ctx, "检查启动器更新", check));
        }
        update
    }
    pub(crate) fn poll(&mut self) -> Option<String> {
        let result = Task::take(&mut self.task)?;
        let automatic = std::mem::take(&mut self.automatic);
        match result {
            Ok(Outcome::Checked(None)) => self.status = t("已是最新版", "Up to date").into(),
            Ok(Outcome::Checked(Some(release))) => {
                self.release = Some(release);
                if automatic {
                    return Some(
                        t(
                            "发现新版 KoLauncher，请前往全局设置 → 关于",
                            "KoLauncher update available in Settings → About",
                        )
                        .into(),
                    );
                }
            }
            Ok(Outcome::Downloaded(package)) => self.package = Some(package),
            Err(error) => {
                eprintln!("启动器更新，{error:#}");
                self.status = error.to_string();
            }
        }
        None
    }
    pub(crate) fn take_confirmation(&mut self) -> bool {
        std::mem::take(&mut self.confirmed)
    }
    pub(crate) fn arm(&mut self) {
        if self.package.is_some() {
            *PENDING.lock().expect("更新交接锁异常") = self.package.take();
        }
    }
    pub(super) fn show(&mut self, ui: &mut Ui, lib: &mut Library, busy: bool) -> Result<()> {
        if verify::PUBLIC_KEY.is_empty() || verify::target().is_err() {
            ui.colored_label(
                AMBER,
                t(
                    "未配置发布公钥或平台不受支持，在线更新已停用。",
                    "Online updates require a release key and a supported platform.",
                ),
            );
            return Ok(());
        }
        let auto = lib.auto_updates();
        let row = widgets::slot(ui, 58.);
        if widgets::setting_row(
            ui,
            row,
            "update",
            t("启动时检查更新", "Check at startup"),
            t(
                "仅检查 GitHub 正式版，下载和重启需要确认。",
                "Stable GitHub releases only. Confirm downloads and restarts.",
            ),
            Some(auto),
            true,
        ) {
            lib.set_auto_updates(!auto)?;
        }
        if let Some(task) = &self.task {
            let p = task.job.snapshot();
            if entry(
                ui,
                "download",
                &p.phase,
                t("点击取消", "Click to cancel"),
                "close",
                true,
            ) {
                task.job.cancel();
            }
            let area = widgets::slot(ui, 4.);
            widgets::progress(
                ui,
                "self-update",
                area,
                p.bytes
                    .and_then(|(done, total)| (total > 0).then(|| done as f32 / total as f32)),
            );
        } else if let Some(package) = &self.package {
            let title = format!(
                "KoLauncher {} · {}",
                package.version,
                t("已验证签名和摘要", "Signature and digest verified")
            );
            let detail = if busy {
                t(
                    "请先结束游戏、服务端和文件任务。",
                    "Finish games, servers and file operations first.",
                )
            } else {
                t(
                    "确认后备份旧版并自动重启，保留游戏与配置。",
                    "Back up and restart. Games and settings are kept.",
                )
            };
            ui.colored_label(MINT, title);
            ui.label(detail);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled_ui(!busy, |ui| {
                        button(ui, "update", t("安装并重启", "Install and restart"), true)
                    })
                    .inner
                    .clicked()
                {
                    self.confirmed = true;
                    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                }
                if button(ui, "close", t("放弃更新", "Discard"), false).clicked() {
                    self.package = None;
                    self.confirmed = false;
                }
            });
        } else if let Some(release) = &self.release {
            let title = format!(
                "KoLauncher {CURRENT} → {}   ·   {:.1} MiB",
                release.version,
                release.size as f64 / 1048576.
            );
            let clicked = entry(
                ui,
                "download",
                &title,
                t("下载并验证发布包", "Download and verify"),
                "forward",
                true,
            );
            if !release.notes.is_empty() {
                ui.add(egui::Label::new(&release.notes).wrap().selectable(true));
            }
            if clicked && let Some(item) = self.release.take() {
                self.task = Some(Task::start(ui.ctx(), "下载启动器更新", move |job| {
                    download(item, job)
                }));
            }
        } else if entry(
            ui,
            "inspect",
            t("检查启动器更新", "Check for updates"),
            if self.status.is_empty() {
                CURRENT
            } else {
                &self.status
            },
            "forward",
            true,
        ) {
            self.status.clear();
            self.task = Some(Task::start(ui.ctx(), "检查启动器更新", check));
        }
        Ok(())
    }
}
