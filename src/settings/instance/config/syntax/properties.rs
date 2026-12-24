//! Java Properties 的分隔符、注释与反斜杠语义不同于 INI。编辑只覆盖右侧值区间。
use super::{Field, Kind, check_size};
use anyhow::{Context, Result, ensure};
use std::collections::HashSet;

const SPACE: [char; 3] = [' ', '\t', '\u{000c}'];

/// 用 UTF-16 单元合并相邻的 Unicode 转义，包括代理对。非法转义不允许提交。
fn decode(text: &str) -> Result<String> {
    let mut chars = text.chars();
    let mut units = Vec::new();
    while let Some(c) = chars.next() {
        let c = if c == '\\' {
            match chars.next().context("末尾存在未完成的转义。")? {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'f' => '\u{000c}',
                'u' => {
                    let mut code = 0;
                    for _ in 0..4 {
                        let digit = chars
                            .next()
                            .and_then(|c| c.to_digit(16))
                            .context("Unicode 转义需要四位十六进制数字。")?;
                        code = code * 16 + digit;
                    }
                    units.push(code as u16);
                    continue;
                }
                other => other,
            }
        } else {
            c
        };
        units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
    }
    Ok(String::from_utf16(&units)?)
}

/// 将新输入的非 ASCII 字符编码成 Java 规定的转义，避免不同读取器的默认编码差异。
pub(super) fn encode(text: &str) -> String {
    let mut output = String::new();
    for unit in text.encode_utf16() {
        match unit {
            92 => output.push_str("\\\\"),
            // 仅以空白分隔键值的文件中，值首位的冒号或等号可能被当作第二个分隔符。
            58 if output.is_empty() => output.push_str("\\:"),
            61 if output.is_empty() => output.push_str("\\="),
            32 if output.is_empty() => output.push_str("\\ "),
            32..=126 => output.push(unit as u8 as char),
            _ => output.push_str(&format!("\\u{unit:04x}")),
        }
    }
    output
}

fn continued(line: &str) -> bool {
    line.bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1
}

pub(super) fn validate(body: &str) -> Result<()> {
    let mut logical = String::new();
    let mut pending = false;
    for line in body.lines() {
        let line = line.trim_start_matches(SPACE);
        if !pending && line.starts_with(['#', '!']) {
            continue;
        }
        logical.push_str(line);
        pending = continued(line);
        if pending {
            logical.pop();
        } else {
            decode(&logical)?;
            logical.clear();
        }
    }
    ensure!(!pending, "最后一行的续行尚未完成。");
    Ok(())
}

pub(super) fn collect(body: &str, fields: &mut Vec<Field>) -> Result<()> {
    let mut seen = HashSet::new();
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let text = line.trim_end_matches(['\r', '\n']);
        let entry = text.trim_start_matches(SPACE);
        if entry.is_empty() || entry.starts_with(['#', '!']) {
            continue;
        }
        ensure!(
            !continued(text) && !text.contains('\r'),
            "此配置包含续行，请在原文中编辑。"
        );
        // 仅首个未被转义的 =、: 或空白是分隔符，密码、URL 等值内的分隔符全部保留。
        let mut escape = false;
        let boundary = entry
            .find(|c| {
                if escape {
                    escape = false;
                    return false;
                }
                escape = c == '\\';
                c == '=' || c == ':' || SPACE.contains(&c)
            })
            .context("存在无分隔符的键，请使用原文编辑。")?;
        let key = decode(&entry[..boundary])?;
        check_size(fields, &key)?;
        ensure!(
            !key.is_empty() && seen.insert(key.clone()),
            "配置键为空或重复，请在原文中处理。"
        );
        let rest = entry[boundary..].trim_start_matches(SPACE);
        let value = rest
            .strip_prefix([':', '='])
            .unwrap_or(rest)
            .trim_start_matches(SPACE);
        let decoded = decode(value)?;
        if decoded.contains(['\r', '\n']) {
            continue;
        }
        // Properties 没有显式数值类型，不把端口、编号、颜色和前导零当成数字重排。
        let (kind, display) =
            if decoded.eq_ignore_ascii_case("true") || decoded.eq_ignore_ascii_case("false") {
                (Kind::Flag, decoded.to_ascii_lowercase())
            } else if decoded
                .parse::<i64>()
                .is_ok_and(|v| v.to_string() == decoded)
            {
                (Kind::Integer, decoded)
            } else if decoded.contains('.') && decoded.parse::<f64>().is_ok_and(f64::is_finite) {
                (Kind::Float, decoded)
            } else {
                (Kind::Text, decoded)
            };
        let end = start + text.len();
        fields.push(Field::new(key, end - value.len()..end, display, kind));
    }
    Ok(())
}
