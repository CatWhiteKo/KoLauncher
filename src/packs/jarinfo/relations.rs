//! 本地声明用于诊断及核对下载候选的 ID 与版本，不能直接决定远端项目、URL 或安装路径。
use super::label;
use crate::{
    job::Job,
    packs::{Target, fabric_range, managed::Item},
};
use anyhow::Result;
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(in crate::packs) struct Declarations {
    // 同一个 Forge 归档可包含多个模组，Fabric / Quilt 还可声明替代其他组件的别名。
    pub(in crate::packs) providers: Vec<(String, String, bool)>,
    pub(in crate::packs) rules: Vec<Rule>,
    pub(in crate::packs) server: bool,
}

pub(in crate::packs) struct Rule {
    pub(in crate::packs) id: String,
    pub(in crate::packs) range: Value,
    pub(in crate::packs) conflict: bool,
    pub(in crate::packs) optional: bool,
    // 适用侧属于单条依赖而非模组本身；同一 ID 在两侧可以各有独立的版本范围。
    pub(in crate::packs) sides: [bool; 2],
    maven: bool,
}

// 只显示有限的可读范围，防止把不受信任的多行元数据带到列表中。
fn ranges(value: &Value) -> Option<Value> {
    if let Some(raw) = value.as_str() {
        return Some(Value::String(label(raw)?));
    }
    let entries = value.as_array()?;
    if entries.is_empty() || entries.len() > 16 {
        return None;
    }
    let choices = entries
        .iter()
        .map(|v| Some(Value::String(label(v.as_str()?)?)))
        .collect::<Option<Vec<_>>>()?;
    Some(Value::Array(choices))
}

impl Declarations {
    pub(in crate::packs) fn json(root: &Value, quilt: bool, version: &str) -> Self {
        // 运行侧由持有完整根对象的解析器统一判定，Quilt 的环境并不在组件对象中。
        let mut data = Self::default();
        if let Some(id) = root["id"].as_str().and_then(label) {
            data.providers.push((id, version.into(), false));
        }
        for alias in root["provides"].as_array().into_iter().flatten().take(128) {
            if let Some(id) = alias
                .as_str()
                .or_else(|| alias["id"].as_str())
                .and_then(label)
            {
                data.providers.push((
                    id,
                    alias["version"]
                        .as_str()
                        .and_then(label)
                        .unwrap_or_else(|| version.to_owned()),
                    true,
                ));
            }
        }
        for key in ["depends", "breaks", "conflicts"] {
            let mut add = |id: &str, rule: Value| {
                if let Some(id) = label(id) {
                    data.rules.push(Rule {
                        id,
                        range: rule,
                        conflict: key != "depends",
                        optional: key == "conflicts",
                        sides: [true; 2],
                        maven: false,
                    });
                }
            };
            if quilt {
                // 条件依赖和嵌套任选组合由加载器求解，不能误判为全部必需。
                for dep in root[key].as_array().into_iter().flatten().take(256) {
                    if dep["optional"] == true || dep.get("unless").is_some() {
                        continue;
                    }
                    if let Some(id) = dep.as_str().or_else(|| dep["id"].as_str()) {
                        let range = match dep.get("versions") {
                            Some(v) => ranges(v).unwrap_or(Value::Null),
                            None => Value::String("*".into()),
                        };
                        add(id, range);
                    }
                }
            } else if let Some(deps) = root[key].as_object() {
                for (id, rule) in deps.iter().take(256) {
                    add(id, ranges(rule).unwrap_or(Value::Null));
                }
            }
        }
        data
    }

    /// 诊断和导出共用同一条 Forge / NeoForge 解析规则，调用方再决定检查哪些运行侧。
    pub(in crate::packs) fn forge_rule(dep: &toml::Value) -> Option<Rule> {
        let field = |key: &str| dep.get(key).and_then(toml::Value::as_str);
        let id = label(field("modId")?)?;
        // NeoForge 用类型区分必需、选装和冲突；Forge 的 mandatory 只控制是否必需。
        let (conflict, optional) = match field("type") {
            Some("incompatible") => (true, false),
            Some("discouraged") => (true, true),
            Some("optional") => (false, true),
            Some("required") => (false, false),
            None => (false, dep.get("mandatory").and_then(toml::Value::as_bool) == Some(false)),
            _ => return None,
        };
        // 缺省声明适用于双端；保留原始 Maven 范围，不能按组件编号把多条声明合并。
        let side = field("side").unwrap_or("BOTH").trim();
        let range = field("versionRange").and_then(label).unwrap_or_else(|| "*".into());
        Some(Rule {
            id,
            range: Value::String(range),
            conflict,
            optional,
            sides: [!side.eq_ignore_ascii_case("SERVER"), !side.eq_ignore_ascii_case("CLIENT")],
            maven: true,
        })
    }

    pub(super) fn forge(table: &toml::Table, manifest_version: Option<&str>) -> Self {
        let mut data = Self::default();
        let mods = table.get("mods").and_then(toml::Value::as_array);
        for entry in mods.into_iter().flatten().take(128) {
            let Some(id) = entry
                .get("modId")
                .and_then(toml::Value::as_str)
                .and_then(label)
            else {
                continue;
            };
            // 每个实际引用主清单的组件独立展开版本，缺失时不能借用同包其他组件的版本。
            let version = match entry.get("version").and_then(toml::Value::as_str).map(str::trim) {
                Some("${file.jarVersion}") => manifest_version.unwrap_or_default().to_owned(),
                Some(raw) => label(raw).unwrap_or_default(),
                None => String::new(),
            };
            let deps = table
                .get("dependencies")
                .and_then(|v| v.get(id.as_str()))
                .and_then(toml::Value::as_array);
            data.providers.push((id, version, false));
            for dep in deps.into_iter().flatten().take(256) {
                // 普通诊断、更新和前置补齐只检查客户端，避免把服务端专属要求带进启动流程。
                if let Some(rule) = Self::forge_rule(dep) && rule.sides[0] {
                    data.rules.push(rule);
                }
            }
        }
        data
    }
}

// Maven 常用单一区间只比较纯数字分段。联合范围、构建限定符和扩展语法留给实际加载器判断。
fn maven_matches(range: &str, actual: &str) -> Option<bool> {
    if range == "*" {
        return Some(true);
    }
    if !range.starts_with(['[', '(']) || !range.ends_with([']', ')']) {
        return None;
    }
    let parts = |s: &str| {
        let mut n = s
            .trim()
            .split('.')
            .map(|v| v.parse::<u64>().ok())
            .collect::<Option<Vec<_>>>()?;
        while n.last() == Some(&0) {
            n.pop();
        }
        Some(n)
    };
    let inner = &range[1..range.len() - 1];
    let value = parts(actual)?;
    let Some((lo, hi)) = inner.split_once(',') else {
        return if range.starts_with('[') && range.ends_with(']') {
            Some(value == parts(inner)?)
        } else {
            None
        };
    };
    let lower = lo.trim().is_empty()
        || if range.starts_with('[') {
            value >= parts(lo)?
        } else {
            value > parts(lo)?
        };
    let upper = hi.trim().is_empty()
        || if range.ends_with(']') {
            value <= parts(hi)?
        } else {
            value < parts(hi)?
        };
    Some(lower && upper)
}

#[derive(Default)]
struct Provider {
    active: Option<(String, String)>,
    // 内嵌候选与顶层主组件分开索引。多个内嵌版本由加载器选取，不以磁盘顺序定胜负。
    embedded: Option<(String, String)>,
    ambiguous: bool,
    disabled: Option<String>,
    primary: usize,
}

impl Rule {
    // 诊断、依赖补齐共用版本比较。未知结果不能用来批准安装。
    pub(in crate::packs) fn matches(&self, version: &str) -> Option<bool> {
        if self.maven {
            self.range.as_str().and_then(|r| maven_matches(r, version))
        } else {
            fabric_range::matches(&self.range, version)
        }
    }

    fn inspect(&self, provider: Option<&Provider>, enabled: bool) -> (bool, String) {
        let range = match &self.range {
            Value::String(v) => v.clone(),
            Value::Array(a) => a
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" / "),
            _ => "范围未知".into(),
        };
        let name = if self.conflict {
            if self.optional {
                "建议避开"
            } else {
                "冲突"
            }
        } else if self.optional {
            "可选"
        } else {
            "需要"
        };
        let title = format!("{name}  {}  {range}", self.id);
        // 仅在缺少顶层提供者时参考内嵌候选。它可能按需加载，不能据此断言已经发生冲突。
        if let Some(p) = provider
            && p.active.is_none()
            && let Some((path, version)) = &p.embedded
        {
            if p.ambiguous {
                return (false, format!("{title}   ·   多个内嵌版本，待加载器选取"));
            }
            let matched = self.matches(version);
            let note = match (self.conflict, matched) {
                (false, Some(true)) => "内嵌版本符合",
                (false, Some(false)) => "内嵌版本不符",
                (true, Some(false)) => "内嵌版本未命中",
                (true, Some(true)) => "内嵌冲突待核实",
                _ => "内嵌版本待核实",
            };
            return (
                enabled && !self.conflict && !self.optional && matched == Some(false),
                format!("{title}   ·   {note}   ·   {path} {version}"),
            );
        }
        let Some((file, version)) = provider.and_then(|p| p.active.as_ref()) else {
            let detail = if let Some(disabled) = provider.and_then(|p| p.disabled.as_ref()) {
                format!("已禁用 · {disabled}")
            } else if self.id == "java" {
                "启动时检查".into()
            } else {
                "未找到可确认的提供者".into()
            };
            return (
                enabled && !self.conflict && !self.optional && self.id != "java",
                format!("{title}   ·   {detail}"),
            );
        };
        let matched = self.matches(version);
        let issue = matched == Some(self.conflict);
        let note = match matched {
            None => "范围待核实",
            Some(_) if issue && self.conflict => "命中冲突",
            Some(_) if issue => "版本不符",
            Some(_) if self.conflict => "未命中",
            Some(_) => "已满足",
        };
        (
            enabled && issue,
            format!("{title}   ·   {note}   ·   {file} {version}"),
        )
    }
}

/// 先索引所有启用项，再逐个核对依赖。禁用项仅用于定位可重新启用的 JAR，不会参与满足版本或触发冲突。
pub(in crate::packs) fn analyse(
    items: &mut [Item],
    target: &Target,
    detect_conflicts: bool,
    job: &Job,
) -> Result<()> {
    let mut index = HashMap::<String, Provider>::new();
    let mut reverse = HashMap::<String, Vec<String>>::new();
    let loader = match target.loader.as_str() {
        "fabric" => "fabricloader",
        "quilt" => "quilt_loader",
        other => other,
    };
    for (id, version) in [("minecraft", &target.mc), (loader, &target.loader_version)] {
        if !id.is_empty() {
            index.entry(id.into()).or_default().active = Some((id.into(), version.clone()));
        }
    }
    for item in items.iter() {
        job.check()?;
        let data = &item.declarations;
        if data.server {
            continue;
        }
        for (id, version, alias) in &data.providers {
            let p = index.entry(id.clone()).or_default();
            if item.enabled {
                if !alias {
                    p.primary += 1;
                }
                if !alias || p.active.is_none() {
                    p.active = Some((item.file.clone(), version.clone()));
                }
            } else {
                p.disabled = Some(item.file.clone());
            }
        }
        // 禁用外层时整条内嵌链都不可用。只记录定位信息，不增加主组件数量或冒充别名。
        for entry in item.embedded_providers() {
            let p = index.entry(entry.id.clone()).or_default();
            if !item.enabled {
                p.disabled.get_or_insert_with(|| format!("{}!/{}", item.file, entry.path));
            } else if let Some((_, version)) = &p.embedded {
                p.ambiguous |= version != &entry.version;
            } else {
                p.embedded = Some((format!("{}!/{}", item.file, entry.path), entry.version.clone()));
            }
        }
        if item.enabled {
            for rule in data.rules.iter().filter(|r| !r.conflict && !r.optional) {
                let names = reverse.entry(rule.id.clone()).or_default();
                if names.len() < 128 {
                    names.push(item.file.clone());
                }
            }
        }
    }
    for item in items {
        job.check()?;
        let mut rows = Vec::new();
        let data = &item.declarations;
        let active = item.enabled && !data.server;
        if data.server {
            rows.push((false, "仅在服务端加载".into()));
        }
        for (id, version, alias) in &data.providers {
            let duplicate = active && !alias && index.get(id).is_some_and(|p| p.primary > 1);
            let title = if duplicate {
                "重复的模组 ID"
            } else if *alias {
                "别名"
            } else {
                "提供"
            };
            rows.push((duplicate, format!("{title}  {id} {version}")));
            if let Some(users) = reverse.get(id) {
                for user in users.iter().filter(|file| *file != &item.file).take(128) {
                    rows.push((false, format!("被依赖  {user}")));
                }
            }
        }
        // 只过滤不兼容声明，缺少前置、重复 ID、锁定版本变化均继续提示。
        for rule in data.rules.iter().filter(|rule| detect_conflicts || !rule.conflict) {
            rows.push(rule.inspect(index.get(&rule.id), active));
        }
        rows.sort_by_key(|(issue, _)| !issue);
        item.issues = rows.iter().filter(|r| r.0).count();
        item.relations = Arc::new(rows);
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn mod_dependency_diagnostics() {
    // 从真实描述结构读取规则，分别核对缺失、版本边界和显式冲突。
    let desc = Declarations::json(
        &serde_json::json!({"id":"test","depends":{"api":">=1.2"},"breaks":{"other":"<2"}}),
        false,
        "1",
    );
    let api = Provider {
        active: Some(("api.jar".into(), "1.2.0".into())),
        ..Default::default()
    };
    assert!(desc.rules[0].inspect(None, true).0);
    assert!(!desc.rules[0].inspect(Some(&api), true).0);
    assert!(desc.rules[1].inspect(Some(&api), true).0);
    assert!(!desc.rules[1].inspect(Some(&api), false).0);
    assert_eq!(maven_matches("[1.2,2)", "2.0"), Some(false));
    assert_eq!(maven_matches("[1.2,2)", "1.2"), Some(true));
}
