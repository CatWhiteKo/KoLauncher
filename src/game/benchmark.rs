//! 主动测速只读取公开样本。两站按相同规则下载同一文件，不回退、不复用本地缓存，也不保存响应。
use super::{
    MAX_JSON, download,
    install::{MANIFEST, parse_list},
};
use crate::{io, job::Job, locale::english};
use anyhow::{Context, Result, ensure};
use reqwest::Client;
use std::time::{Duration, Instant};
use tokio::time::timeout;
use url::Url;

/// 顺序对应下载设置中的版本清单、客户端、Maven 依赖和游戏资源。每行先官方、后 BMCLAPI。
struct Sample {
    label: &'static str,
    label_en: &'static str,
    url: &'static str,
    limit: u64,
    // 清单内容随版本发布而改变，需要解析全部条目。其余三个样本的大小和摘要均由官方元数据固定。
    sha1: Option<&'static str>,
}

const SAMPLES: [Sample; 4] = [
    Sample {
        label: "版本清单",
        label_en: "Version manifest",
        url: MANIFEST,
        limit: MAX_JSON,
        sha1: None,
    },
    // 使用 a1.2.6 的完整小型客户端，在现代客户端使用的 piston-data 主机上按内容摘要取件。
    // 避免节点忽略 Range 时误下载几十 MiB，同时能对完整 JAR 校验 SHA-1。
    Sample {
        label: "客户端",
        label_en: "Client",
        url: "https://piston-data.mojang.com/v1/objects/a68c817afd6c05c253ba5462287c2c19bbb57935/client.jar",
        limit: 1_105_909,
        sha1: Some("a68c817afd6c05c253ba5462287c2c19bbb57935"),
    },
    // Minecraft 1.21.1 的跨平台 Commons IO 库和资源索引 17 中的下界环境音效 debris1.ogg。
    Sample {
        label: "Maven",
        label_en: "Maven libraries",
        url: "https://libraries.minecraft.net/commons-io/commons-io/2.15.1/commons-io-2.15.1.jar",
        limit: 501_218,
        sha1: Some("f11560da189ab563a5c8e351941415430e9304ea"),
    },
    Sample {
        label: "游戏资源",
        label_en: "Game assets",
        url: "https://resources.download.minecraft.net/b8/b868c215fd3292ed66458c5517c18f378590e868",
        limit: 530_915,
        sha1: Some("b868c215fd3292ed66458c5517c18f378590e868"),
    },
];

impl Sample {
    async fn rate(&self, client: &Client, mirror: bool, job: &Job) -> Result<u64> {
        let url = Url::parse(self.url)?;
        let mut bytes = Vec::new();
        // 从发起 GET 开始计时，包含连接和节点跳转。与安装共用地址映射、重定向限制和摘要校验。
        let start = Instant::now();
        let received = timeout(Duration::from_secs(10), async {
            let result = download::mojang(
                client, &url, mirror, self.limit, self.sha1, &mut bytes, None, job, None,
            )
            .await;
            // 镜像的分发节点可能短暂失联。仅对临时故障重问同一镜像入口，计时包含失败请求。
            if mirror && crate::library::network::retries() > 0 && result.as_ref().is_err_and(download::retry_mirror_sample) {
                job.check()?;
                bytes.clear();
                download::mojang(
                    client, &url, mirror, self.limit, self.sha1, &mut bytes, None, job, None,
                )
                .await
            } else {
                result
            }
        })
        .await
        .context("测速请求超时。")??;
        let elapsed = start.elapsed().as_secs_f64();
        // 只有正文完整且可信的传输才参与选源。清单用版本列表的实际解析规则排除错误页。
        if self.sha1.is_some() {
            ensure!(received == self.limit, "测速文件长度不匹配。");
        } else {
            parse_list(&bytes)?;
        }
        Ok((received as f64 / elapsed.max(0.000001)) as u64)
    }
}

/// 返回每秒字节数。缺测项保持 None，由设置页保留该类别的原偏好，不能把失败当成零速。
pub(crate) fn benchmark(job: &Job) -> Result<[[Option<u64>; 2]; 4]> {
    io::run(job, async {
        let client = io::async_client()?;
        let mut rates = [[None; 2]; 4];
        // 每次只对比同一类别的两个来源，避免四类样本同时抢占带宽，影响大文件测速。
        for (index, sample) in SAMPLES.iter().enumerate() {
            job.check()?;
            let label = if english() {
                sample.label_en
            } else {
                sample.label
            };
            job.progress(label, index, SAMPLES.len());
            let (official, mirror) = tokio::join!(
                sample.rate(&client, false, job),
                sample.rate(&client, true, job),
            );
            job.check()?;
            // 日志保留具体失败类别和原因。单站或单类异常不取消其余样本的测试。
            for (source, result) in [official, mirror].into_iter().enumerate() {
                match result {
                    Ok(speed) => rates[index][source] = Some(speed),
                    Err(error) => {
                        let name = ["官方", "BMCLAPI"][source];
                        eprintln!("{name} {}测速失败，{error:#}", sample.label);
                    }
                }
            }
        }
        ensure!(
            rates.iter().flatten().any(Option::is_some),
            "{}",
            if english() {
                "All download tests failed. Check your network or proxy."
            } else {
                "所有下载源测速均失败，请检查网络或代理。"
            }
        );
        Ok(rates)
    })
}

#[test]
#[ignore = "仅手动联网核对各类样本，无需保存测速结果"]
fn live_source_benchmark() -> Result<()> {
    // 直接复用用户点击测速时的代码路径，不启动设置界面，不读写下载偏好。
    let job = Job::new(&egui::Context::default(), "测速");
    let rates = benchmark(&job)?;
    for (sample, [official, mirror]) in SAMPLES.iter().zip(rates) {
        let speed = |rate: Option<u64>| {
            rate.map_or_else(
                || "失败".to_owned(),
                |n| format!("{:.1} KiB/s", n as f64 / 1024.),
            )
        };
        eprintln!(
            "{} 官方 {}，BMCLAPI {}",
            sample.label,
            speed(official),
            speed(mirror)
        );
    }
    ensure!(
        rates.iter().flatten().all(Option::is_some),
        "部分测速样本不可用。"
    );
    Ok(())
}
