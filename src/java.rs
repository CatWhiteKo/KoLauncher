//! Java 子系统。界面负责选择作用域、任务互斥与确认；耗时操作均在调用方的工作线程执行。
//! 运行时只保存可展示的属性，下载源、安装凭据和用户填写的 JVM 选项走相互独立的路径。

mod archive;
mod arguments;
mod discover;
mod install;
mod inventory;
mod portable;
mod runtime;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub use arguments::{parse_arguments, physical_mib};
pub use discover::{discover, discover_portable, select};
pub use install::{Release, install, releases};
pub use inventory::{installation_receipt, trash_installation};
pub use runtime::{managed_path, probe};

/// 官方历史客户端从 Java 8 起运行。全局下载页列出各代游戏用过的主版本，
/// 实例则始终以版本清单为准，后续更高版本不必先等全局页增加标签才能安装。
pub const MIN_MAJOR: u32 = 8;
pub const GAME_MAJORS: [u32; 5] = [25, 21, 17, 16, MIN_MAJOR];

/// 本地候选的快照。磁盘扫描只读 release，便携候选需在用户明确选择后执行 probe。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Runtime {
    pub path: PathBuf,
    pub major: u32,
    pub version: String,
    pub vendor: String,
    pub arch: String,
    pub portable: bool,
}

impl Runtime {
    /// 0 仅用于全局设置页。本机架构必须匹配，指定实例时严格遵守清单，不能用高版本替代 Java 8。
    pub fn compatible(&self, required: u32) -> bool {
        !self.path.as_os_str().is_empty()
            && self.major >= MIN_MAJOR
            && (required == 0 || self.major == required)
            && self.arch == runtime::architecture(std::env::consts::ARCH)
    }

    /// 这里只判断固定路径是否属于启动器。允许移除还必须独立核对完整安装凭据。
    pub fn managed_id(&self) -> Option<String> {
        let managed = runtime::managed_entry(&self.path)?;
        (self.major == managed.parts[0]).then_some(managed.id)
    }
}

/// 以操作系统的路径语义去重。Windows 规范化分隔符和大小写，保留文件系统原始拼写供实际读写。
pub fn path_key(path: &Path) -> String {
    #[cfg(windows)]
    {
        let path = path.to_string_lossy().replace('\\', "/").to_lowercase();
        if let Some(tail) = path.strip_prefix("//?/unc/") {
            return format!("//{tail}");
        }
        path.strip_prefix("//?/").unwrap_or(&path).to_owned()
    }
    #[cfg(not(windows))]
    path.to_string_lossy().into_owned()
}

/// 确认移除前与完成后均使用同一精确匹配。只有安装目录、bin 目录或这一份程序算作引用。
pub fn references(location: &Path, entry: &Path) -> bool {
    let Some(bin) = entry.parent() else {
        return false;
    };
    let Some(location) = runtime::input_path(location) else {
        return false;
    };
    let key = path_key(&location);
    key == path_key(entry)
        || key == path_key(bin)
        || bin.parent().is_some_and(|home| key == path_key(home))
        || (cfg!(windows) && key == path_key(&bin.join("javaw.exe")))
}

/// MiB 是唯一存储单位。0 表示交给虚拟机决定，不能据此推断另一端边界。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    #[serde(rename = "initialMiB")]
    pub initial_mib: u32,
    #[serde(rename = "maximumMiB")]
    pub maximum_mib: u32,
}

impl Memory {
    pub fn validate(&self) -> Result<()> {
        // 编辑器和磁盘配置都以非负的有符号 32 位整数为边界，防止手改配置绕过输入检查。
        ensure!(
            self.initial_mib.max(self.maximum_mib) <= i32::MAX as u32,
            "内存数值超出支持范围。"
        );
        ensure!(
            self.maximum_mib == 0 || self.initial_mib <= self.maximum_mib,
            "初始内存不能超过最大内存。"
        );
        Ok(())
    }
}

/// 缺字段为跟随全局，显式空内存或空串为独立配置，两者不可混淆。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Jvm {
    #[serde(
        default,
        deserialize_with = "explicit",
        skip_serializing_if = "Option::is_none"
    )]
    pub memory: Option<Memory>,
    #[serde(
        default,
        deserialize_with = "explicit",
        skip_serializing_if = "Option::is_none"
    )]
    pub arguments: Option<String>,
}

/// 缺省走 serde 的 default。若字段出现，必须是真实的内存对象或参数字符串，不能把 null 误读成继承。
fn explicit<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    input: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(input).map(Some)
}

impl Jvm {
    /// 在启动或打开实例设置时分别解析内存和参数，后续编辑不更改这份快照。
    pub fn effective(&self, global: &Self) -> Self {
        Self {
            memory: Some(self.memory.or(global.memory).unwrap_or_default()),
            arguments: Some(
                self.arguments
                    .as_ref()
                    .or(global.arguments.as_ref())
                    .cloned()
                    .unwrap_or_default(),
            ),
        }
    }

    /// 对两组配置执行最终校验，只向 Command 交付独立参数，不经 shell 重新解释。
    pub fn build(&self) -> Result<Vec<String>> {
        let memory = self.memory.unwrap_or_default();
        memory.validate()?;
        let mut args = Vec::new();
        if memory.initial_mib > 0 {
            args.push(format!("-Xms{}M", memory.initial_mib));
        }
        if memory.maximum_mib > 0 {
            args.push(format!("-Xmx{}M", memory.maximum_mib));
        }
        args.extend(parse_arguments(
            self.arguments.as_deref().unwrap_or_default(),
        )?);
        Ok(args)
    }
}

/// 只使用内存中的配置和参数，不读取玩家数据、不探测或启动实际 JVM。
#[cfg(test)]
#[test]
fn jvm_inherits_memory_and_preserves_explicit_arguments() -> Result<()> {
    // 内存继承全局，实例参数独立。路径引号用于分词，反斜线和空格仍应原样交给 JVM。
    let global: Jvm = serde_json::from_str(
        r#"{"memory":{"initialMiB":512,"maximumMiB":4096},"arguments":"-XX:+UseG1GC"}"#,
    )?;
    let custom = Jvm {
        arguments: Some(
            r#"-Dpack.path="D:\My Pack\mods" --add-opens java.base/java.util=ALL-UNNAMED"#.into(),
        ),
        ..Jvm::default()
    };
    assert_eq!(
        custom.effective(&global).build()?,
        [
            "-Xms512M",
            "-Xmx4096M",
            r"-Dpack.path=D:\My Pack\mods",
            "--add-opens",
            "java.base/java.util=ALL-UNNAMED"
        ]
    );
    // 空串表示明确禁用全局参数，缺省才是继承，null 则属于损坏的配置。
    let empty: Jvm = serde_json::from_str(r#"{"arguments":""}"#)?;
    assert_eq!(empty.effective(&global).build()?, ["-Xms512M", "-Xmx4096M"]);
    assert!(serde_json::from_str::<Jvm>(r#"{"arguments":null}"#).is_err());
    // 不能借自定义选项覆盖内存、装入外部参数文件或消耗下一项的程序入口。
    for invalid in [
        "-Xm",
        "-Xmx4096M",
        "-XX:MaxHeapSize=4G",
        "@options.txt",
        "--add-opens -ea",
    ] {
        assert!(parse_arguments(invalid).is_err());
    }
    Ok(())
}
