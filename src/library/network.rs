//! 启动器网络参数仅由用户的全局配置提供，安装包和实例配置不能改写代理。
use super::Library;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    sync::{LazyLock, RwLock},
    time::Duration,
};

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Mode {
    #[default]
    System,
    Direct,
    Manual,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Network {
    pub tasks: usize,
    pub retries: u64,
    pub timeout_seconds: u64,
    pub mode: Mode,
    pub endpoint: String,
}

impl Default for Network {
    fn default() -> Self {
        // 默认沿用单任务调度、系统代理和一分钟读取超时。
        Self {
            tasks: 1,
            retries: 2,
            timeout_seconds: 60,
            mode: Mode::System,
            endpoint: String::new(),
        }
    }
}

// 后台线程只读最后一次成功提交的配置，不持有实例库或 UI 的引用。
static CURRENT: LazyLock<RwLock<Network>> = LazyLock::new(|| RwLock::new(Network::default()));

impl Network {
    pub(crate) fn current() -> Self {
        CURRENT.read().expect("网络配置读锁异常").clone()
    }

    pub(crate) fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_seconds)
    }

    pub(crate) fn proxy(&self) -> Result<Option<reqwest::Proxy>> {
        if self.mode != Mode::Manual {
            return Ok(None);
        }
        // 只接受代理服务地址。禁止凭据、查询参数和路径进入持久化配置或错误日志。
        let error = || anyhow::anyhow!("请输入不含账号、密码和路径的 HTTP 或 HTTPS 代理地址。");
        // 先检查原文再解析，避免地址中的路径或转义凭据在 URL 规范化后消失。
        let (_, authority) = self.endpoint.split_once("://").ok_or_else(error)?;
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        if authority.is_empty() || authority.contains(['/', '\\', '@', '%', '?', '#']) {
            return Err(error());
        }
        let url = url::Url::parse(&self.endpoint).map_err(|_| error())?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port() == Some(0)
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || self
                .endpoint
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control())
        {
            return Err(error());
        }
        Ok(Some(reqwest::Proxy::all(url).map_err(|_| error())?))
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            (1..=16).contains(&self.tasks)
                && self.retries <= 10
                && (1..=900).contains(&self.timeout_seconds),
            "网络参数超出有效范围。"
        );
        if self.mode != Mode::Manual {
            ensure!(self.endpoint.is_empty(), "非手动代理不能携带地址。");
        }
        self.proxy()?;
        Ok(())
    }

    pub(crate) fn activate(&self) -> Result<()> {
        self.validate()?;
        *CURRENT.write().expect("网络配置写锁异常") = self.clone();
        Ok(())
    }
}

pub(crate) fn retries() -> u64 {
    CURRENT.read().expect("网络配置读锁异常").retries
}

/// 认证、图片等协议有更短的业务时限。请求级别的超时也不得超过用户所设的上限。
pub(crate) fn bounded(duration: Duration) -> Duration {
    duration.min(CURRENT.read().expect("网络配置读锁异常").timeout())
}

impl Library {
    pub(crate) fn network(&self) -> &Network {
        &self.config.network
    }

    pub(crate) fn set_network(&mut self, next: Network) -> Result<()> {
        // 校验和写盘都成功后才通知后续请求，失败不切换已有代理。
        next.validate()?;
        self.edit(|config| config.network = next)?;
        self.config.network.activate()
    }
}
