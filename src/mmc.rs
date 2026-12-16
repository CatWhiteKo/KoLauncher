//! 直接在 Rust 中处理 MMC 系启动器与游戏共用的配置、清单规则、依赖路径和文件摘要。
//! 运行时只交换磁盘上的实例文件，无需安装其他启动器或加载其库。

mod config;
pub mod pack;
mod rules;

pub use config::{instance_name, instance_value, new_instance_config, save_instance};
pub use rules::rules_allow;

use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use sha1::Sha1;
use sha2::{Sha256, Sha512, digest::DynDigest};
use std::sync::LazyLock;

/// 把 Maven 的组、组件、版本和可选分类器解析为唯一的 JAR 路径。
pub fn gradle(coordinate: &str) -> Result<(String, String)> {
    // 组名按点切分目录，每段都必须非空。其他字段可含点和加号，但不能以它们开头。
    // 只接受完整的 JAR 坐标，拒绝路径分隔符、空分类器及附加的文件扩展名。
    static JAR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\A([a-zA-Z0-9_-]+(?:\.[a-zA-Z0-9_-]+)*)",
            r":([a-zA-Z0-9_-][a-zA-Z0-9_.+-]*)",
            r":([a-zA-Z0-9_-][a-zA-Z0-9_.+-]*)",
            r"(?::([a-zA-Z0-9_-][a-zA-Z0-9_.+-]*))?(?:@jar)?\z"
        ))
        .expect("内置 Maven 坐标模式必须有效")
    });
    let parts = JAR.captures(coordinate).context("无效的 Maven 坐标。")?;
    let group = parts[1].replace('.', "/");
    let (artifact, version) = (&parts[2], &parts[3]);
    let classifier = parts.get(4).map_or("", |item| item.as_str());

    // 原生库的分类器同时用于平台筛选和文件命名，两者共享同一次解析的结果。
    let separator = if classifier.is_empty() { "" } else { "-" };
    let path =
        format!("{group}/{artifact}/{version}/{artifact}-{version}{separator}{classifier}.jar");
    // 还要拒绝 Windows 设备名、末尾的点和超长路径，防止不同坐标写到同一个系统对象。
    ensure!(crate::packs::safe_relative(&path), "Maven 依赖路径无效。");
    Ok((path, classifier.to_owned()))
}

/// 文件提交前的流式校验器。每个下载任务独占自己的状态，支持在线程间移动。
pub struct Digest(Box<dyn DynDigest + Send>);

impl Digest {
    pub fn new(bits: u16) -> Result<Self> {
        // 只接受清单声明的三种散列长度，禁止对未知算法自行降级。
        let state: Box<dyn DynDigest + Send> = match bits {
            160 => Box::<Sha1>::default(),
            256 => Box::<Sha256>::default(),
            512 => Box::<Sha512>::default(),
            _ => bail!("不支持 {bits} 位文件摘要。"),
        };
        Ok(Self(state))
    }

    pub fn update(&mut self, data: &[u8]) {
        // 分块交给同一个状态对象，避免缓存整个游戏文件。
        self.0.update(data);
    }

    pub fn finish(self) -> String {
        // 完成后消耗状态，统一返回清单和缓存路径使用的小写十六进制。
        hex::encode(self.0.finalize())
    }
}

#[test]
fn mmc_jar_coordinate_uses_only_the_maven_tree() -> Result<()> {
    // 保留加载器的构建标记和原生分类器，显式的 @jar 不参与文件名。
    assert_eq!(
        gradle("org.example:lib:1+build.7:natives-linux@jar")?,
        (
            "org/example/lib/1+build.7/lib-1+build.7-natives-linux.jar".into(),
            "natives-linux".into()
        )
    );
    // 这些坐标分别会引入空目录、父目录、外部路径、设备名或非 JAR 文件。
    for bad in ["a..b:c:1", "a:..:1", "a:b:1:/tmp", "a:con:2", "a:b:1@zip"] {
        assert!(gradle(bad).is_err());
    }
    Ok(())
}
