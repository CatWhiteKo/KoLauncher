//! 实验性的旧版在线服务。仅在用户开启后，为仍依赖旧接口的客户端加载固定版本的 LegacyFix。
//! 代理在游戏进程内处理旧协议。启动器不设置全局 HTTP 代理，也不向下载服务器提供账号信息。

use super::{
    checked_path, field,
    launch::{classpath, native},
    plan::{CLIENT_MAIN, secure},
};
use crate::{io, job::Job};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{StatusCode, header};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use url::Url;

// 摘要与文件长度来自上游固定发行版，并已逐字节核对。升级时应一并审查网络请求和写盘选项。
// https://github.com/betacraftuk/legacyfix/releases/tag/26.11.2
const URL: &str =
    "https://github.com/betacraftuk/legacyfix/releases/download/26.11.2/legacyfix-26.11.2.jar";
const CACHE: &str = "legacyfix/legacyfix-26.11.2.jar";
const SHA256: &str = "99a043abbb0c8d121ba467af059e6ceca3c5cc630633245a9a283782e14f8b7f";
const SIZE: usize = 1_084_666;

/// 以真实的启动入口、旧版会话模板和认证库代际判断。RubyDung 没有在线服务，
/// 现代认证库使用新的服务，均不加载代理。此判断也供启动参数绑定时使用。
pub(super) fn supported(metadata: &Value) -> bool {
    let Some(template) = metadata["minecraftArguments"].as_str() else {
        return false;
    };
    if !matches!(
        metadata["mainClass"].as_str(),
        Some(CLIENT_MAIN | "net.minecraft.launchwrapper.Launch")
    ) {
        return false;
    }
    // Classic、Alpha、Beta 和 1.6 前后的原版与快照使用位置参数或 --session。
    if template
        .split_ascii_whitespace()
        .any(|arg| arg == "${auth_session}")
    {
        return true;
    }
    // 1.7 早期已改用 --accessToken，但仍按用户名请求皮肤和披风。
    // 只对使用这些旧接口的 Authlib 版本启用，不改写后来的签名材质协议。
    metadata["libraries"].as_array().is_some_and(|libs| {
        libs.iter().any(|lib| {
            matches!(
                lib["name"].as_str(),
                Some(
                    "com.mojang:authlib:1.2"
                        | "com.mojang:authlib:1.3"
                        | "com.mojang:authlib:1.3.1"
                )
            )
        })
    })
}

fn verified(bytes: &[u8]) -> bool {
    bytes.len() == SIZE && hex::encode(Sha256::digest(bytes)) == SHA256
}

/// 只认固定 GitHub 发布地址与官方资产节点。签名跳转 URL 不出现在日志或错误提示中。
async fn download(job: &Job) -> Result<Vec<u8>> {
    let client = io::async_client()?;
    let mut url = Url::parse(URL)?;
    for _ in 0..=3 {
        let mut response = client
            .get(url.clone())
            .header(header::ACCEPT_ENCODING, "identity")
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get(header::LOCATION)
                .context("LegacyFix 分发节点未提供下载地址。")?
                .to_str()?;
            url = url.join(location)?;
            ensure!(
                secure(&url)
                    && matches!(
                        url.host_str(),
                        Some(
                            "release-assets.githubusercontent.com"
                                | "objects.githubusercontent.com"
                        )
                    ),
                "LegacyFix 下载地址不属于 GitHub 发布节点。"
            );
            continue;
        }
        ensure!(
            response.status() == StatusCode::OK,
            "无法下载 LegacyFix（HTTP {}）。",
            response.status()
        );
        ensure!(
            response
                .content_length()
                .is_none_or(|length| length == SIZE as u64),
            "LegacyFix 文件长度与发布记录不符。"
        );
        // 分块读取也限制总长度。未通过校验的数据只存在于内存中，绝不写入运行目录。
        let mut data = Vec::with_capacity(SIZE);
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            ensure!(
                chunk.len() <= SIZE - data.len(),
                "LegacyFix 下载内容超过发布大小。"
            );
            data.extend_from_slice(&chunk);
            job.progress("下载 LegacyFix", data.len(), SIZE);
        }
        ensure!(
            verified(&data),
            "LegacyFix 的 SHA-256 校验失败，已停止启动。"
        );
        return Ok(data);
    }
    bail!("LegacyFix 下载跳转次数过多。")
}

/// 已安装时不联网。首次获取或本地缓存损坏时先在内存中验证，再原子替换缓存。
fn agent(root: &Path, job: &Job) -> Result<PathBuf> {
    job.check()?;
    let path = checked_path(root, CACHE, false)?;
    if path.try_exists()?
        && path.metadata()?.len() == SIZE as u64
        && verified(&io::read_limited(&path, SIZE as u64)?)
    {
        return Ok(path);
    }
    job.progress("下载 LegacyFix", 0, SIZE);
    let data = io::run(job, download(job))?;
    job.check()?;
    io::write_atomic(&checked_path(root, CACHE, false)?, &data)?;
    Ok(path)
}

/// 保留 Mojang 选择的主类。旧 LaunchWrapper 需要从自己的 URL 类加载器访问 LFTweaker，
/// 因此同时将同一份已核验的 JAR 加入类路径，避免把位置参数改写成现代游戏参数。
pub(super) fn apply(
    root: &Path,
    metadata: &Value,
    args: &mut Vec<String>,
    job: &Job,
) -> Result<()> {
    if !supported(metadata) {
        return Ok(());
    }
    // 代理的协议开关及目标地址由本模块管理。若用户已有冲突配置，不能携带凭据继续启动。
    ensure!(
        !args.iter().any(|arg| arg.starts_with("-Dlf.")),
        "模拟旧版在线服务时，请移除自定义 JVM 参数中的 LegacyFix 属性。"
    );
    let jar = agent(root, job)?;
    let path = classpath(&[jar])?;
    ensure!(!path.contains('='), "LegacyFix 所在路径不能包含等号。");
    let index = args
        .iter()
        .position(|arg| arg == "-cp")
        .context("缺少原版类路径。")?;
    let libraries = args.get_mut(index + 1).context("原版类路径不完整。")?;
    libraries.push(if cfg!(windows) { ';' } else { ':' });
    libraries.push_str(&path);

    // LegacyFix 的版本索引与 Mojang 的索引不完全相同。把补充资源放入独立目录，
    // 避免替换实例原有的资源、音效、共享索引或启动器配置。
    let assets = checked_path(root, "legacyfix/assets", true)?;
    args.extend([
        format!("-javaagent:{path}"),
        format!("-Dlf.version={}", field(metadata, "id")?),
        format!("-Dlf.assetsDir={}", native(&assets)?),
    ]);
    // 只使用 Mojang 的皮肤、披风和会话服务。关闭第三方外观、在线存档和额外服务端下载，
    // 不让在线服务选项改变玩家的自动存档间隔或放宽 Authlib 的签名校验。
    args.extend(
        [
            "-Dlf.proxy.overrides.disable",
            "-Dlf.proxy.levelServer=local",
            "-Dlf.server-fetch.disable",
            "-Dlf.authlib-patch.disable",
            "-Dlf.autosave.disable",
            "-Dlf.keep-resources",
            "-Dlf.keep-assets",
            "-Dlf.keep-net.minecraft.json",
            "-Dlf.keep-org.lwjgl.json",
        ]
        .map(str::to_owned),
    );
    Ok(())
}
