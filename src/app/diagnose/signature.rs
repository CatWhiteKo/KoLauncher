//! 指纹只对结构化故障特征做摘要，不保存自由文本、文件路径、行号、线程编号或内存地址。
use super::Cause;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

/// 类名、方法和模组标识也可能内嵌玩家 UUID。不能只依赖字段名、分词边界或连字符格式。
pub(super) fn private_id(value: &str) -> bool {
    static IDENTIFIER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)[0-9a-f]{32}|[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}")
            .expect("固定的诊断标识过滤规则")
    });
    value.len() >= 32 && IDENTIFIER.is_match(value)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::app) struct Signature {
    pub(super) key: String,
    pub(super) label: String,
}

impl Signature {
    pub(in crate::app) fn short(&self) -> &str {
        self.key.get(..12).unwrap_or("—")
    }

    pub(super) fn valid(&self) -> bool {
        self.key.len() == 64
            && self.key.bytes().all(|byte| byte.is_ascii_hexdigit())
            && !self.label.is_empty()
            && self.label.len() <= 96
            && !private_id(&self.label)
            && self
                .label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'$'))
    }
}

/// Java 9 起可在类名前附带模块和版本；仅接受框架输出的栈行，不能把普通路径当作帧。
pub(super) fn frame(line: &str) -> Option<&str> {
    let line = line.trim().strip_prefix("at ")?;
    let (method, location) = line.split_once('(')?;
    if !location.contains(')') || method.len() > 480 || method.contains([' ', '\\', ':']) {
        return None;
    }
    let name = method.rsplit('/').next()?;
    if name.len() > 240
        || !name.contains('.')
        || name.starts_with('.')
        || name.ends_with('.')
        || private_id(name)
    {
        return None;
    }
    name.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"_.$<>".contains(&byte))
        .then_some(name)
}

/// 仅提取异常类型，不解析异常消息中的用户名、服务器、坐标或访问凭据。
pub(super) fn exception(line: &str) -> Option<&str> {
    static ERROR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"^(?:Caused by: |Exception in thread "[^"]{1,120}" )?([a-zA-Z_$][a-zA-Z0-9_.$]{0,188}(?:Exception|Error|Throwable))(?::|\s|$)"#
    ).expect("固定异常类格式")
    });
    let line = line.trim();
    let body = line.rsplit_once("]: ").map_or(line, |(_, body)| body);
    let kind = ERROR.captures(body)?.get(1)?.as_str();
    (kind.contains('.') && !private_id(kind)).then_some(kind)
}

/// 同一个加载器调用点可能缺失不同的类。只把受限的缺失类标识放入摘要，不保存异常消息。
fn missing_class<'a>(line: &'a str, error: &str) -> Option<&'a str> {
    if !error.ends_with("NoClassDefFoundError") && !error.ends_with("ClassNotFoundException") {
        return None;
    }
    let class = line
        .split_once(error)?
        .1
        .strip_prefix(':')?
        .split_whitespace()
        .next()?;
    (class.len() <= 240
        && class.contains(['.', '/'])
        && class
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._$/".contains(&byte)))
    .then_some(class)
}

/// 捕获加载器的确切 Mixin 配置和注入类。只知道 Mixin 失败时，不能把不同模组归到同一组。
fn mixin(line: &str) -> Option<&str> {
    static MIXIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b([a-z0-9_.-]{1,128}\.json:[a-z_$][a-z0-9_.$]{0,140})\b")
            .expect("固定 Mixin 标识格式")
    });
    if !line.to_ascii_lowercase().contains("mixin") {
        return None;
    }
    Some(MIXIN.captures(line)?.get(1)?.as_str())
}

/// 只对确有证据的异常归组。数字退出码、普通警告或没有调用栈的泛化错误不能充当共同指纹。
pub(super) fn detect<'a>(lines: impl Iterator<Item = &'a str>, cause: Cause) -> Option<Signature> {
    let mut kind = None;
    let mut missing = None;
    let mut frames = Vec::new();
    let mut injection = None;
    let mut native = None;
    let mut native_next = false;
    for raw in lines {
        if raw.len() > 4096 {
            continue;
        }
        let line = raw.trim();
        if line.is_empty() || line.contains("[CHAT]") || line.starts_with("Suppressed:") {
            continue;
        }
        // 本机崩溃仅采信 JVM 指定的问题帧，丢弃每轮都变化的地址和线程信息。
        if native_next {
            static MODULE: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r"^#\s+[CVv]\s+\[([a-zA-Z0-9_.-]{1,96}\+(?:0x)?[a-fA-F0-9]{1,16})\]")
                    .expect("固定本机崩溃帧格式")
            });
            native = MODULE
                .captures(line)
                .and_then(|found| found.get(1))
                .map(|part| part.as_str());
        }
        native_next = line == "# Problematic frame:";
        if let Some(target) = mixin(line) {
            injection = Some(target);
        }
        // 沿异常链推进到最内层，忽略包装器的行号和调用深度；每层只取前三个有效方法。
        if let Some(error) = exception(line) {
            kind = Some(error);
            missing = missing_class(line, error);
            frames.clear();
        } else if kind.is_some()
            && frames.len() < 3
            && let Some(method) = frame(line)
        {
            frames.push(method);
        }
    }
    let mut digest = Sha256::new();
    let label = if let Some(module) = native {
        digest.update(format!("native:{module}"));
        "JVM.Native"
    } else if let Some(target) = injection
        .filter(|_| cause == Cause::Mixin || kind.is_some_and(|value| value.contains("Mixin")))
    {
        digest.update(format!("mixin:{target}:{}", kind.unwrap_or_default()));
        "Mixin"
    } else if let Some(error) = kind
        && (!frames.is_empty() || missing.is_some())
    {
        digest.update(format!(
            "java:{error}:{}:{}",
            missing.unwrap_or_default(),
            frames.join("|")
        ));
        error.rsplit('.').next()?
    } else {
        return None;
    };
    let signature = Signature {
        key: hex::encode(digest.finalize()),
        label: label.to_owned(),
    };
    signature.valid().then_some(signature)
}

#[cfg(test)]
#[test]
fn fingerprints_follow_root_frames_not_messages_or_line_numbers() {
    // 包装异常、个人路径和行号改变不应打散同一故障；不同调用点或缺少实证不能合并。
    let make = |method: &str, number| {
        let trace = format!(
            "java.lang.RuntimeException: wrapper\n at app.Start.load(Start.java:1)\nCaused by: java.lang.IllegalStateException: private-{number}\n at mod.Engine.{method}(Engine.java:{number})"
        );
        detect(trace.lines(), Cause::Unknown)
    };
    assert!(make("tick", 1).is_some());
    assert!(frame("at mod.Player$0123456789abCDEF0123456789ABCDEF.update(Game.java:1)").is_none());
    assert!(exception("player.0123456789abcdef0123456789abcdefFaultException: detail").is_none());
    assert_eq!(make("tick", 1), make("tick", 987));
    assert_ne!(make("tick", 1), make("render", 1));
    assert!(
        detect(
            "java.lang.RuntimeException: unknown".lines(),
            Cause::Unknown
        )
        .is_none()
    );
    assert!(detect("exit code: 1".lines(), Cause::Unknown).is_none());
    let missing = |name: &str| detect(name.lines(), Cause::Unknown);
    assert_ne!(
        missing("java.lang.NoClassDefFoundError: example/First"),
        missing("java.lang.NoClassDefFoundError: example/Second")
    );
}
