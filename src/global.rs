//! 游戏的全局设置与实例覆盖都只保存在本机启动器配置中，实例元数据和导入的整合包不能提供命令或环境变量。

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

/// 开关和路径分别保留。暂时改回游戏内置库时，下次打开仍能找到上次选中的文件。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NativeLib {
    pub enabled: bool,
    pub path: String,
}

/// 库的开关和路径独立继承。只改路径不固定是否启用，明确留空则恢复从系统查找。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NativeOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl NativeOverride {
    fn is_empty(&self) -> bool {
        self.enabled.is_none() && self.path.is_none()
    }

    fn effective(&self, global: &NativeLib) -> NativeLib {
        NativeLib {
            enabled: self.enabled.unwrap_or(global.enabled),
            path: self.path.as_ref().unwrap_or(&global.path).clone(),
        }
    }
}

/// 用有序行保留玩家的编辑顺序，停用的变量不覆盖系统已有的同名值。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub enabled: bool,
}

/// 变量名只允许 ASCII。Unix 保留原文并借用已有名称，Windows 在建立索引时统一大写。
fn variable_key(name: &str) -> Cow<'_, str> {
    if cfg!(windows) {
        Cow::Owned(name.to_ascii_uppercase())
    } else {
        Cow::Borrowed(name)
    }
}

/// 这里只保存玩家的启动意图。系统现有的 Java 图形设置和游戏实际选中的设备都不写入此字段。
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GpuPreference {
    // 未作选择时不访问 Windows 图形偏好，也允许实例显式绕过全局的节能或高性能偏好。
    #[default]
    System,
    PowerSaving,
    HighPerformance,
}

/// 开始启动时复制一次。多个实例同时运行时，各自遵守点击启动那一刻的进程及窗口策略。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Global {
    pub gpu_preference: GpuPreference,
    pub maximize: bool,
    pub width: u16,
    pub height: u16,
    pub hide_launcher: bool,
    pub quit_launcher: bool,
    pub show_console: bool,
    pub crash_console: bool,
    pub hide_console: bool,
    pub show_time: bool,
    pub record_time: bool,
    pub show_total: bool,
    pub hours_only: bool,
    pub legacy_online: bool,
    pub glfw: NativeLib,
    pub openal: NativeLib,
    pub sdl: NativeLib,
    pub pre_load: String,
    pub pre_launch: String,
    pub wrapper: String,
    // 只在合并启动快照时标记来源，不把派生状态写进全局配置，也不按命令内容推断继承。
    #[serde(skip)]
    wrapper_is_local: bool,
    pub post_exit: String,
    pub environment: Vec<Variable>,
}

impl Default for Global {
    fn default() -> Self {
        // 采用常规页给出的初始状态。首次使用不执行命令，不更换游戏附带的原生库。
        Self {
            gpu_preference: GpuPreference::System,
            maximize: false,
            width: 854,
            height: 480,
            hide_launcher: false,
            quit_launcher: false,
            show_console: false,
            crash_console: true,
            hide_console: false,
            show_time: true,
            record_time: true,
            show_total: true,
            hours_only: false,
            legacy_online: false,
            glfw: NativeLib::default(),
            openal: NativeLib::default(),
            sdl: NativeLib::default(),
            pre_load: String::new(),
            pre_launch: String::new(),
            wrapper: String::new(),
            wrapper_is_local: false,
            post_exit: String::new(),
            environment: Vec::new(),
        }
    }
}

/// 只把实例明确修改的字段写入配置。None 表示继续跟随全局，哪怕手动设定的值恰好和
/// 全局相同也不能合并掉。尤其要保留 false 和空命令，后者允许仅为此实例停用全局脚本。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Overrides {
    // 缺少字段才表示继承，显式选择“沿用系统”也要独立保存。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_preference: Option<GpuPreference>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximize: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hide_launcher: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quit_launcher: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_console: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crash_console: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hide_console: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_time: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_time: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_total: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hours_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_online: Option<bool>,
    #[serde(skip_serializing_if = "NativeOverride::is_empty")]
    pub glfw: NativeOverride,
    #[serde(skip_serializing_if = "NativeOverride::is_empty")]
    pub openal: NativeOverride,
    #[serde(skip_serializing_if = "NativeOverride::is_empty")]
    pub sdl: NativeOverride,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pre_load: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pre_launch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrapper: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post_exit: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub environment: Vec<Variable>,
}

/// 合并环境变量时保留每一行的来源。界面用原索引回写本地草稿，不依赖排序后的行号或变量值。
#[derive(Clone, Copy)]
pub(crate) enum VariableSource {
    Inherited(usize),
    Replaced(usize, usize),
    Added(usize),
}

impl Overrides {
    /// 先按全局定义的顺序建立行号。全局可以保存已停用的同名候选，继承时只展示
    /// 正在使用的那一行。若全部停用，展示第一行以便玩家在实例内单独启用。
    pub(crate) fn variable_sources(&self, global: &Global) -> Vec<VariableSource> {
        let mut rows = Vec::with_capacity(global.environment.len() + self.environment.len());
        let mut inherited = HashMap::with_capacity(global.environment.len());
        for (source, row) in global.environment.iter().enumerate() {
            let index = *inherited
                .entry(variable_key(&row.name))
                .or_insert(rows.len());
            if index == rows.len() {
                rows.push(VariableSource::Inherited(source));
            } else if row.enabled {
                rows[index] = VariableSource::Inherited(source);
            }
        }

        // 同名实例行原位覆盖，停用也能阻止全局值传给进程。每个全局名称只匹配一次，
        // 所以编辑中暂时重名的行原样追加，不能被合并吞掉，保存时再提示用户更正。
        for (source, row) in self.environment.iter().enumerate() {
            if let Some(index) = inherited.remove(&variable_key(&row.name))
                && let VariableSource::Inherited(parent) = rows[index]
            {
                rows[index] = VariableSource::Replaced(parent, source);
            } else {
                rows.push(VariableSource::Added(source));
            }
        }
        rows
    }

    /// 界面、校验和实际传给进程的环境变量严格遵循同一种覆盖顺序。
    fn merged_environment(&self, global: &Global) -> Vec<Variable> {
        self.variable_sources(global)
            .into_iter()
            .map(|source| match source {
                VariableSource::Inherited(i) => global.environment[i].clone(),
                VariableSource::Replaced(_, i) | VariableSource::Added(i) => {
                    self.environment[i].clone()
                }
            })
            .collect()
    }

    /// 实例编辑器和启动时都从当前全局值解析，不将合并结果写回，避免后续全局修改失效。
    pub fn effective(&self, global: &Global) -> Global {
        Global {
            // 在启动快照和设置页采用相同的继承顺序，避免全局修改覆盖实例的明确选择。
            gpu_preference: self.gpu_preference.unwrap_or(global.gpu_preference),
            maximize: self.maximize.unwrap_or(global.maximize),
            width: self.width.unwrap_or(global.width),
            height: self.height.unwrap_or(global.height),
            hide_launcher: self.hide_launcher.unwrap_or(global.hide_launcher),
            quit_launcher: self.quit_launcher.unwrap_or(global.quit_launcher),
            show_console: self.show_console.unwrap_or(global.show_console),
            crash_console: self.crash_console.unwrap_or(global.crash_console),
            hide_console: self.hide_console.unwrap_or(global.hide_console),
            show_time: self.show_time.unwrap_or(global.show_time),
            record_time: self.record_time.unwrap_or(global.record_time),
            show_total: self.show_total.unwrap_or(global.show_total),
            hours_only: self.hours_only.unwrap_or(global.hours_only),
            legacy_online: self.legacy_online.unwrap_or(global.legacy_online),
            glfw: self.glfw.effective(&global.glfw),
            openal: self.openal.effective(&global.openal),
            sdl: self.sdl.effective(&global.sdl),
            pre_load: self.pre_load.as_ref().unwrap_or(&global.pre_load).clone(),
            pre_launch: self
                .pre_launch
                .as_ref()
                .unwrap_or(&global.pre_launch)
                .clone(),
            wrapper: self.wrapper.as_ref().unwrap_or(&global.wrapper).clone(),
            // 显式固定与全局相同的命令依然属于实例；显式空串则根本不会执行包装器。
            wrapper_is_local: self.wrapper.is_some(),
            post_exit: self.post_exit.as_ref().unwrap_or(&global.post_exit).clone(),
            environment: self.merged_environment(global),
        }
    }

    /// 实例以变量名为继承单位，停用行也占据这个名称。校验合并后的顺序，使错误行号对应界面。
    pub(crate) fn validate(&self, global: &Global) -> Result<()> {
        ensure!(
            self.width != Some(0) && self.height != Some(0),
            "游戏窗口的宽度和高度必须大于零。"
        );
        let local: HashSet<_> = self
            .environment
            .iter()
            .map(|row| row.name.as_str())
            .collect();
        let mut seen = HashSet::new();
        let rows = self.merged_environment(global);
        for (index, entry) in rows.iter().enumerate() {
            // 全局已停用的候选不参与本次配置校验；实例自己的行必须能明确标识要覆盖的变量。
            if entry.enabled || local.contains(entry.name.as_str()) {
                entry.validate(index + 1)?;
            }
            ensure!(
                seen.insert(variable_key(&entry.name)),
                "第 {} 行变量名重复，请修改名称或移除多余的行。",
                index + 1
            );
        }
        Ok(())
    }
}

impl Global {
    /// 解析和创建进程共用启动时的配置来源，避免等待期间修改设置后把用户引到另一处。
    pub(crate) fn wrapper_error(&self) -> &'static str {
        if self.wrapper_is_local {
            crate::locale::tr("无法运行包装器，请检查「实例设置 → 游戏 → 自定义命令 → 包装器命令」。")
        } else {
            crate::locale::tr("无法运行包装器，请检查「全局设置 → 游戏 → 自定义命令 → 包装器命令」。")
        }
    }

    /// 输入和启动共用同一套检查。错误只定位到行号，不能把私密变量的值输出到日志。
    pub fn validate_env(&self) -> Result<()> {
        let mut seen = HashSet::new();
        for (index, entry) in self.environment.iter().enumerate() {
            if !entry.enabled {
                continue;
            }
            entry.validate(index + 1)?;
            ensure!(
                seen.insert(variable_key(&entry.name)),
                "第 {} 行变量名重复，请修改或停用其中一项。",
                index + 1
            );
        }
        Ok(())
    }
}

impl Variable {
    /// 全局和实例共用同一套语法与保留名。被覆盖的变量也不得绕过启动时的保护。
    fn validate(&self, row: usize) -> Result<()> {
        ensure!(
            !self.name.is_empty()
                && !self.name.starts_with(|c: char| c.is_ascii_digit())
                && self
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "第 {row} 行变量名只能包含字母、数字和下划线，不能以数字开头。"
        );
        ensure!(!self.value.contains('\0'), "第 {row} 行变量值含有空字符。");
        let key = self.name.to_ascii_uppercase();
        // 保留启动器注入的实例上下文。拒绝会绕开 Java 参数校验或重新传入私有服务密钥的入口。
        ensure!(
            !key.starts_with("INST_"),
            "第 {row} 行使用了启动器保留的 INST_ 前缀。"
        );
        ensure!(
            !matches!(
                key.as_str(),
                "JAVA_TOOL_OPTIONS"
                    | "_JAVA_OPTIONS"
                    | "JDK_JAVA_OPTIONS"
                    | "CLASSPATH"
                    | "CURSEFORGE_API_KEY"
            ),
            "第 {row} 行的变量由启动器管理，请在对应设置中修改。"
        );
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn wrapper_error_uses_effective_scope() -> Result<()> {
    // 两处命令文字相等也不能反推来源；取消独立设置后，才重新指向全局入口。
    let global = Global {
        wrapper: "wrapper".into(),
        ..Global::default()
    };
    let mut local = Overrides::default();
    assert!(local.effective(&global).wrapper_error().contains("全局设置"));
    local.wrapper = Some(global.wrapper.clone());
    let snapshot = local.effective(&global);
    local.wrapper = None;
    assert!(snapshot.wrapper_error().contains("实例设置"));
    assert!(local.effective(&global).wrapper_error().contains("全局设置"));
    // 运行时来源不能成为另一份可编辑的持久配置。
    assert_eq!(serde_json::to_value(&snapshot)?, serde_json::to_value(&global)?);
    Ok(())
}

#[cfg(test)]
#[test]
fn instance_environment_shadows_only_named_variables() -> Result<()> {
    // 停用同名变量只屏蔽该实例的全局值。修改全局的其他变量仍会同步，新增变量位于最后。
    let var = |name: &str, value: &str, enabled| Variable {
        name: name.into(),
        value: value.into(),
        enabled,
    };
    let mut global = Global {
        environment: vec![
            var("A", "1", true),
            var("B", "2", false),
            var("B", "3", true),
        ],
        ..Global::default()
    };
    let mut local = Overrides {
        environment: vec![var("A", "", false), var("C", "", true)],
        ..Overrides::default()
    };
    global.environment[2].value = "4".into();
    local.validate(&global)?;
    let rows = local.effective(&global).environment;
    assert_eq!(rows.len(), 3);
    assert!(!rows[0].enabled && rows[1].value == "4" && rows[2].name == "C");
    assert_eq!(variable_key("A") == variable_key("a"), cfg!(windows));
    // 临时输入的重名行必须留在草稿中，不能直接覆盖上面已停用的定义或无提示丢失。
    local.environment.push(var("A", "5", true));
    assert_eq!(local.merged_environment(&global).len(), 4);
    assert!(local.validate(&global).is_err());
    Ok(())
}
