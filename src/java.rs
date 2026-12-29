//! Java 子系统。界面负责选择作用域、任务互斥与确认；耗时操作均在调用方的工作线程执行。
//! 运行时只保存可展示的属性，下载源、安装凭据和用户填写的 JVM 选项走相互独立的路径。

mod archive;
pub(crate) mod health;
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
pub use discover::{discover, discover_portable};
pub(crate) use discover::select;
pub use install::{Release, install, releases};
pub use inventory::{installation_receipt, trash_installation};
pub use runtime::{managed_path, probe};

/// 官方历史客户端从 Java 8 起运行。下载页以常用主版本为入口，实例的推荐版始终取自清单。
pub const MIN_MAJOR: u32 = 8;
pub const GAME_MAJORS: [u32; 5] = [25, 21, 17, 16, MIN_MAJOR];

/// 游戏清单只提供选版建议，下载包身份和服务端安装器仍须精确校验。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Requirement {
    /// 客户端优先使用玩家指定的运行时。0 表示暂时没有推荐版（全局设置或尚未准备的实例）。
    Game(u32),
    /// 服务端安装器、指定构建等仍要求主版本一致，不能拿另一个版本替代。
    Exact(u32),
}

impl Requirement {
    /// 推荐版本决定自动匹配的第一顺位，也是下载列表的初始选项。
    pub(crate) fn major(self) -> u32 {
        match self {
            Self::Game(major) | Self::Exact(major) => major,
        }
    }

    /// 只过滤启动器本身不支持的版本及不符合精确约束的构建，不用游戏推荐版拦截玩家选择。
    pub(crate) fn accepts_major(self, major: u32) -> bool {
        major >= MIN_MAJOR
            && match self {
                Self::Game(_) => true,
                Self::Exact(expected) => major == expected,
            }
    }

    /// 仅用于自动选版。先匹配推荐版，再按距离尝试更高版本，最后才尝试最接近的低版本。
    fn auto_priority(self, major: u32) -> (bool, u32) {
        let recommended = self.major();
        (major < recommended, major.abs_diff(recommended))
    }

    /// 手动选择、自动查找和启动前复核必须给出相同的结论。便携候选仍须单独执行真实探测。
    pub(crate) fn accepts(self, candidate: &Runtime) -> bool {
        self.accepts_major(candidate.major) && candidate.compatible(0)
    }
}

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

/// 查找结果与本次操作绑定。只有玩家在本窗口亲自补选，任务成功后才允许更新目标实例。
pub(crate) struct Resolved {
    pub runtime: Runtime,
    pub explicit: bool,
}

impl Resolved {
    /// 自动匹配和其他任务刚好下载的同版 Java 仅供临时使用，不改写偏好。
    pub(crate) fn preference(self) -> Option<PathBuf> {
        self.explicit.then_some(self.runtime.path)
    }
}

impl Runtime {
    /// 0 仅检查运行时基础条件；非零用于精确构建校验，不接受其他主版本。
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

/// 整个启动流程只维护一个堆大小。沿用配置中的容量键，0 表示由 JVM 自动分配。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    #[serde(rename = "maximumMiB")]
    pub mib: u32,
}

impl Memory {
    pub fn validate(&self) -> Result<()> {
        // 编辑器和磁盘配置都以非负的有符号 32 位整数为边界，防止手改配置绕过输入检查。
        ensure!(self.mib <= i32::MAX as u32, "内存数值超出支持范围。");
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
        // 固定分配时两项 JVM 参数使用同一个值，自动分配时两项都省略。
        if memory.mib > 0 {
            args.push(format!("-Xms{}M", memory.mib));
            args.push(format!("-Xmx{}M", memory.mib));
        }
        args.extend(parse_arguments(
            self.arguments.as_deref().unwrap_or_default(),
        )?);
        Ok(args)
    }
}

/// 覆盖客户端跨版本选择与精确校验的边界，不读取本机配置或执行 JVM。
#[cfg(test)]
#[test]
fn java_selection_version_and_architecture() {
    let mut runtime = Runtime {
        path: PathBuf::from(runtime::JAVA),
        major: 21,
        version: "21".to_owned(),
        vendor: String::new(),
        arch: runtime::architecture(std::env::consts::ARCH),
        portable: false,
    };
    // 允许用 21 启动推荐 17 的客户端，但不能用它冒充下载的 17 或服务端指定的 17。
    assert!(Requirement::Game(17).accepts(&runtime));
    assert!(Requirement::Game(21).accepts(&runtime));
    assert!(!Requirement::Exact(17).accepts(&runtime));
    assert!(!runtime.compatible(17));
    assert!(Requirement::Exact(21).accepts(&runtime));
    // 明确指定的低版本同样可以尝试。自动选择不能因为放开限制而优先挑中它。
    assert!(Requirement::Game(25).accepts(&runtime));
    let mut majors = [8, 25, 16, 21, 17];
    majors.sort_by_key(|major| Requirement::Game(17).auto_priority(*major));
    assert_eq!(majors, [17, 21, 25, 16, 8]);
    // 架构不符或不满足启动器自身最低版本要求时仍然拒绝。
    runtime.arch.clear();
    assert!(!Requirement::Game(17).accepts(&runtime));
    assert!(Requirement::Game(0).accepts_major(8));
    assert!(!Requirement::Game(0).accepts_major(7));
}

/// 只使用内存中的配置和参数，不读取玩家数据、不探测或启动实际 JVM。
#[cfg(test)]
#[test]
fn jvm_inherits_memory_and_preserves_explicit_arguments() -> Result<()> {
    // 内存继承全局，实例参数独立。路径引号用于分词，反斜线和空格仍应原样交给 JVM。
    let global: Jvm =
        serde_json::from_str(r#"{"memory":{"maximumMiB":4096},"arguments":"-XX:+UseG1GC"}"#)?;
    let custom = Jvm {
        arguments: Some(
            r#"-Dpack.path="D:\My Pack\mods" --add-opens java.base/java.util=ALL-UNNAMED"#.into(),
        ),
        ..Jvm::default()
    };
    assert_eq!(
        custom.effective(&global).build()?,
        [
            "-Xms4096M",
            "-Xmx4096M",
            r"-Dpack.path=D:\My Pack\mods",
            "--add-opens",
            "java.base/java.util=ALL-UNNAMED"
        ]
    );
    // 空串表示明确禁用全局参数，缺省才是继承，null 则属于损坏的配置。
    let empty: Jvm = serde_json::from_str(r#"{"arguments":""}"#)?;
    assert_eq!(
        empty.effective(&global).build()?,
        ["-Xms4096M", "-Xmx4096M"]
    );
    // 实例显式选择自动时，不应继续套用全局的固定内存。
    let automatic: Jvm = serde_json::from_str(r#"{"memory":{"maximumMiB":0}}"#)?;
    assert_eq!(automatic.effective(&global).build()?, ["-XX:+UseG1GC"]);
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
