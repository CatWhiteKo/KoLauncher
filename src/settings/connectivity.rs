//! 只接触启动器已使用的固定 HTTPS 服务，不接受自定义地址，不附账号或 API 密钥，不跟随重定向。
use crate::{io, job::Job};
use anyhow::Result;
use futures_util::future::join_all;
use std::time::{Duration, Instant};

const SERVICES: [(&str, &str); 5] = [
    (
        "Mojang",
        "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json",
    ),
    (
        "BMCLAPI",
        "https://bmclapi2.bangbang93.com/mc/game/version_manifest_v2.json",
    ),
    ("Modrinth", "https://api.modrinth.com/v2/tag/category"),
    ("CurseForge", "https://api.curseforge.com/v1/games/432"),
    ("Azul", "https://api.azul.com/metadata/v1/zulu/packages/"),
];
pub(super) struct Service {
    pub name: &'static str,
    pub host: String,
    pub dns: Option<u128>,
    pub status: Option<u16>,
    pub elapsed: u128,
    pub timeout: bool,
}
pub(super) struct Report {
    pub env: bool,
    pub bypass: bool,
    pub system: Option<bool>,
    pub services: Vec<Service>,
}

pub(super) fn check(job: &Job) -> Result<Report> {
    // 不读取并保存代理字符串，不把代理服务器地址或认证信息拼接到错误详情里。
    let configured = |names: &[&str]| {
        names
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|s| !s.is_empty()))
    };
    let env = configured(&[
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ]);
    let bypass = configured(&["NO_PROXY", "no_proxy"]);
    #[cfg(windows)]
    let system = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
        .ok()
        .map(|key| {
            key.get_value::<u32, _>("ProxyEnable").ok() == Some(1)
                || key.get_raw_value("AutoConfigURL").is_ok()
        });
    #[cfg(not(windows))]
    let system = None;
    // DNS 与 HTTPS 独立计时，代理代解析时可以识别本机 DNS 失败但服务仍有响应的情形。
    let services = io::run(job, async {
        let client = io::async_client()?;
        let results = join_all(SERVICES.map(|(name, address)| {
            let client = client.clone();
            async move {
                let host = url::Url::parse(address)
                    .expect("固定服务地址")
                    .host_str()
                    .expect("固定服务域名")
                    .to_owned();
                let start = Instant::now();
                let resolve = async {
                    let mut ips = tokio::time::timeout(
                        Duration::from_secs(5),
                        tokio::net::lookup_host((host.as_str(), 443)),
                    )
                    .await
                    .ok()?
                    .ok()?;
                    ips.next().map(|_| start.elapsed().as_millis())
                };
                let request = async {
                    let result = client
                        .head(address)
                        .timeout(crate::library::network::bounded(Duration::from_secs(8)))
                        .send()
                        .await;
                    let elapsed = start.elapsed().as_millis();
                    (
                        result.as_ref().ok().map(|r| r.status().as_u16()),
                        elapsed,
                        result.is_err_and(|e| e.is_timeout()),
                    )
                };
                let (dns, (status, elapsed, timeout)) = tokio::join!(resolve, request);
                Service {
                    name,
                    host,
                    dns,
                    status,
                    elapsed,
                    timeout,
                }
            }
        }))
        .await;
        Ok(results)
    })?;
    Ok(Report {
        env,
        bypass,
        system,
        services,
    })
}
