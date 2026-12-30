//! 版本锁、游戏启用状态和配置隐私边界。仅保留分类结果，不向界面或日志返回原文。
use super::*;
use regex::Regex;
use std::sync::LazyLock;

// 关键策略文件可以不存在，损坏、读取失败和链接绝不等同于空策略。
fn optional(base: &Path, relative: &str) -> Result<Option<String>> {
    let path = game::checked_path(base, relative, false)?;
    if !saves::exists(&path, false)? {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    packs::open_local(&path)?
        .take(io::MAX_CONFIG + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= io::MAX_CONFIG,
        "{}",
        t("策略文件过大。", "Policy file too large.")
    );
    let text = String::from_utf8(bytes).map_err(|_| {
        anyhow::anyhow!(
            "{}",
            t("无法识别策略文件的编码。", "Unsupported policy encoding.")
        )
    })?;
    Ok(Some(text))
}

fn locks(item: &Instance) -> Result<BTreeSet<String>> {
    let mut keys = BTreeSet::new();
    let Some(raw) = optional(&item.path, "mod-locks.json")? else {
        return Ok(keys);
    };
    // 管理页按 JAR 基名保存锁。即使对应文件暂时缺失，也不允许新文件占用其名字。
    let invalid = t(
        "模组锁表无效，请先检查版本锁。",
        "Check the mod lock file first.",
    );
    let values: BTreeMap<String, String> =
        serde_json::from_str(&raw).map_err(|_| anyhow::anyhow!("{invalid}"))?;
    ensure!(values.len() <= MAX_ROWS, "{invalid}");
    for (name, hash) in values {
        ensure!(
            managed::jar_name(&name).is_some_and(|(_, enabled)| enabled)
                && hash.len() == 40
                && hash
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                && keys.insert(packs::local_file_key(&format!("mods/{name}"))),
            "{invalid}"
        );
    }
    Ok(keys)
}

// 用 Java 的 UTF-16 码元处理代理对，不能把包含中文、空格的光影名误当成未启用。
fn decode(value: &str) -> Option<String> {
    let mut chars = value.chars();
    let mut units = Vec::new();
    while let Some(current) = chars.next() {
        let decoded = if current == '\\' {
            match chars.next()? {
                'u' => {
                    let mut unit = 0u16;
                    for _ in 0..4 {
                        unit = unit * 16 + chars.next()?.to_digit(16)? as u16;
                    }
                    units.push(unit);
                    continue;
                }
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'f' => '\u{c}',
                literal => literal,
            }
        } else {
            current
        };
        units.extend_from_slice(decoded.encode_utf16(&mut [0; 2]));
    }
    String::from_utf16(&units).ok()
}

fn properties(body: &str) -> Option<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    for line in body.trim_start_matches('\u{feff}').lines() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with(['#', '!']) {
            continue;
        }
        // 暂不接管续行、重复键和无分隔符的条目；保护整个文件，而非跳过一个可疑的键。
        if line.contains('\r') || values.len() >= 8192 {
            return None;
        }
        let mut escaped = false;
        let boundary = line.find(|letter: char| {
            if escaped {
                escaped = false;
                return false;
            }
            escaped = letter == '\\';
            matches!(letter, '=' | ':' | ' ' | '\t' | '\u{c}')
        })?;
        let key = decode(&line[..boundary])?;
        let rest = line[boundary..].trim_start();
        let value = rest.strip_prefix(['=', ':']).unwrap_or(rest).trim_start();
        if key.is_empty() || values.insert(key, decode(value)?).is_some() {
            return None;
        }
    }
    Some(values)
}

fn resources(game: &Path) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    if let Some(text) = optional(game, "options.txt")? {
        for line in text.trim_start_matches('\u{feff}').lines() {
            let Some((key, value)) = line.trim_start().split_once(':') else {
                continue;
            };
            if key.trim_end() == "resourcePacks" {
                // 带 file/ 的现代标识和不带前缀的真实文件名都加入保护集合。
                let selected: Vec<String> = serde_json::from_str(value)?;
                ensure!(selected.len() <= MAX_ROWS, "资源包选择过多。");
                for name in selected {
                    names.insert(packs::local_file_key(
                        name.strip_prefix("file/").unwrap_or(&name),
                    ));
                }
            } else if key.trim_end() == "skin" {
                names.insert(packs::local_file_key(value.trim()));
            }
        }
    }
    Ok(names)
}

fn shaders(game: &Path) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for relative in [
        "config/iris.properties",
        "config/oculus.properties",
        "optionsshaders.txt",
    ] {
        let Some(text) = optional(game, relative)? else {
            continue;
        };
        let values = properties(&text).context("光影选择无法解析。")?;
        // 任一引擎仍引用该包就保护，包括暂时关闭渲染但保留了选中项的情况。
        if let Some(name) = values.get("shaderPack") {
            names.insert(packs::local_file_key(name.trim()));
            names.insert(packs::local_file_key(name));
        }
    }
    Ok(names)
}

#[derive(PartialEq, Eq)]
pub(super) struct Policy {
    pub(super) locked: BTreeSet<String>,
    resources: Option<BTreeSet<String>>,
    shaders: Option<BTreeSet<String>>,
}

impl Policy {
    pub(super) fn read(item: &Instance) -> Result<Self> {
        let game = item.game_dir();
        // 无法确认某种媒体的启用状态时，只禁止该类写入，不把解析错误中的原文交给通知。
        Ok(Self {
            locked: locks(item)?,
            resources: resources(&game).ok(),
            shaders: shaders(&game).ok(),
        })
    }

    pub(super) fn active(&self, kind: Kind, name: &str) -> bool {
        let selection = match kind {
            Kind::Resource => &self.resources,
            Kind::Shader => &self.shaders,
            _ => return false,
        };
        selection
            .as_ref()
            .is_some_and(|items| items.contains(&packs::local_file_key(name)))
    }

    pub(super) fn known(&self, kind: Kind) -> bool {
        match kind {
            Kind::Resource => self.resources.is_some(),
            Kind::Shader => self.shaders.is_some(),
            _ => true,
        }
    }

    pub(super) fn hold(&self, item: &Instance, kinds: &BTreeSet<Kind>) -> Result<Vec<File>> {
        // Windows 的共享只读句柄在短提交段内禁止替换既有策略。其他系统、原本缺失的策略
        // 以及外部新增的别名仍由发布后的第二次策略和目录比对守护。
        let game = item.game_dir();
        let mut handles = Vec::new();
        for (kind, base, relative) in [
            (Kind::Mod, &item.path, "mod-locks.json"),
            (Kind::Resource, &game, "options.txt"),
            (Kind::Shader, &game, "config/iris.properties"),
            (Kind::Shader, &game, "config/oculus.properties"),
            (Kind::Shader, &game, "optionsshaders.txt"),
        ] {
            if kinds.contains(&kind) {
                let path = game::checked_path(base, relative, false)?;
                if saves::exists(&path, false)? {
                    handles.push(packs::open_local(&path)?);
                }
            }
        }
        ensure!(
            Self::read(item)? == *self,
            "{}",
            t(
                "锁定或启用状态已变化，请重新对比。",
                "Locks or active files changed. Compare again."
            )
        );
        Ok(handles)
    }
}

/// 仅识别实例配置编辑器支持的文本类型。账号、私有联机数据和启动参数不进入比较清单。
pub(super) fn config_name(path: &str) -> bool {
    static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)(?:account|credential|auth|token|secret|passw(?:or)?d|private|session|identity|",
            r"api[-_]?key|profile|launcher|username|uuid|xuid|waypoint|journeymap|xaero|essential|",
            r"friends|chat[-_]?history|server(?:s|[-_]?(?:ip|list|address|history))?\.|",
            r"密码|账号|令牌|密钥|(?:^|/)(?:ias|logs?|saves?|players?|backups?|cache)(?:/|\.))"
        ))
        .expect("配置路径隐私规则")
    });
    let lower = path.to_ascii_lowercase();
    matches!(
        lower.rsplit('.').next(),
        Some("json" | "toml" | "properties" | "yaml" | "yml")
    ) && !path.split('/').any(|part| part.starts_with('.'))
        && !PRIVATE.is_match(&lower)
        && !crate::settings::MediaBatch::is_shader_config(&lower)
        && !matches!(
            lower.as_str(),
            "config/mmc-pack.json" | "config/instance.json" | "config/loader.json"
        )
}

pub(super) fn config_safe(path: &str, bytes: &[u8]) -> bool {
    static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)(?:token|secret|passw(?:or)?d|credential|cookie|session|auth|profile[-_ ]?key|",
            r"account|api[-_ ]?key|private[-_ ]?key|access[-_ ]?key|webhook|bearer |e-?mail|",
            r"user[-_ ]?(?:name|id)|xuid|uuid|server[-_ ]?(?:ip|address)|last[-_ ]?server|",
            r#"\b(?:user|player|email|ip|address|host|login|key)\b["']?\s*[:=]|"#,
            r"prelaunchcommand|postexitcommand|wrappercommand|(?:java|jvm|minecraft)[-_ ]?args|",
            r"java[-_ ]?path|密码|口令|密钥|令牌|账号|邮箱|(?:[0-9]{1,3}\.){3}[0-9]{1,3}\b|",
            r"(?:[a-z]:[\\/]|/home/|/users/)|(?:https?|wss?)://)"
        ))
        .expect("配置内容隐私规则")
    });
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let body = text.trim_start_matches('\u{feff}');
    if body.contains('\0') || body.trim().is_empty() || SENSITIVE.is_match(body) {
        return false;
    }
    // 解析后再查一次，防止 Unicode 转义拆开敏感字段。错误不保留到结果，避免泄漏配置片段。
    let decoded = match path.to_ascii_lowercase().rsplit('.').next() {
        Some("json") => serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|value| serde_json::to_string(&value).ok()),
        Some("toml") => body
            .parse::<toml::Table>()
            .ok()
            .and_then(|value| serde_json::to_string(&value).ok()),
        Some("properties") => properties(body)
            .filter(|values| !values.is_empty())
            .and_then(|value| serde_json::to_string(&value).ok()),
        Some("yml" | "yaml") => {
            // 不展开 YAML 锚点、别名或自定义标签，避免小文件形成巨大的对象图。
            if body.contains(['&', '*', '!']) {
                return false;
            }
            serde_yaml_ng::from_str::<serde_yaml_ng::Value>(body)
                .ok()
                .and_then(|value| serde_json::to_string(&value).ok())
        }
        _ => None,
    };
    decoded.is_some_and(|value| !SENSITIVE.is_match(&value))
}

#[test]
fn comparison_filters_credentials_and_decodes_shader_names() {
    // 路径、转义后的凭据键、无效语法都不能变成“可新增”；普通选项原文无需重排。
    assert!(!config_name("config/auth/accounts.json"));
    assert!(!config_name("config/iris.properties"));
    assert!(!config_safe(
        "config/demo.json",
        br#"{"to\u006ben":"private"}"#
    ));
    assert!(!config_safe("config/demo.toml", b"color = ["));
    assert!(config_safe("config/demo.toml", b"color = 2\n"));
    let selected = properties(r"shaderPack=\u4E91\ Pack.zip").unwrap();
    assert_eq!(selected["shaderPack"], "云 Pack.zip");
}
