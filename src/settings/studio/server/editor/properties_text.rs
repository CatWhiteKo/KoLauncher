//! 按 Java Properties 的逻辑行定位值，保留原文偏移。序列化时只生成目标值的字节。
use super::*;
use std::collections::BTreeMap;

pub(super) struct Entry {
    pub(super) value: String,
    start: usize,
    end: usize,
    bare: bool,
}

fn space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{c}')
}

/// 按 UTF-16 码元合并 \u 转义中的代理对，无法无损表示时拒绝写回。
fn decode(text: &str) -> Result<String> {
    if !text.contains('\\') {
        return Ok(text.to_owned());
    }
    let mut chars = text.chars();
    let mut units = Vec::new();
    while let Some(mut ch) = chars.next() {
        if ch == '\\' {
            ch = match chars.next().context("属性转义不完整。")? {
                'u' => {
                    let mut code = 0u16;
                    for _ in 0..4 {
                        let digit = chars
                            .next()
                            .and_then(|c| c.to_digit(16))
                            .context("属性 Unicode 转义无效。")?;
                        code = (code << 4) | digit as u16;
                    }
                    units.push(code);
                    continue;
                }
                't' => '\t',
                'r' => '\r',
                'n' => '\n',
                'f' => '\u{c}',
                other => other,
            }
        }
        units.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
    }
    Ok(String::from_utf16(&units)?)
}

pub(super) fn scan(source: &str) -> Result<BTreeMap<String, Entry>> {
    let mut entries = BTreeMap::new();
    let mut offset = source.len() - source.trim_start_matches('\u{feff}').len();
    while offset < source.len() {
        // 先剥离物理行换行符，独立处理 CR、LF 和 Windows 的 CRLF。
        let mut logical = String::new();
        let mut spans = Vec::new();
        let end = loop {
            let rest = &source[offset..];
            let size = rest.find(['\r', '\n']).unwrap_or(rest.len());
            let end = offset + size;
            let part = rest[..size].trim_start_matches(space);
            offset = end
                + if source[end..].starts_with("\r\n") {
                    2
                } else {
                    usize::from(end < source.len())
                };
            if spans.is_empty() && (part.is_empty() || part.starts_with(['#', '!'])) {
                break end;
            }
            // 只有奇数个尾部反斜杠才续行，续行的缩进不属于值。
            let continued = part.bytes().rev().take_while(|&b| b == b'\\').count() % 2 != 0;
            spans.push((logical.len(), end - part.len()));
            logical.push_str(&part[..part.len() - usize::from(continued)]);
            if !continued {
                break end;
            }
            ensure!(offset < source.len(), "配置末尾存在未完成的续行，未写入。");
        };
        if logical.is_empty() {
            continue;
        }
        // 未被转义的空白、等号或冒号结束键名。保留原分隔符和分隔符两边的空白。
        let mut escaped = false;
        let mut split = logical.len();
        for (i, c) in logical.char_indices() {
            if !escaped && (space(c) || matches!(c, '=' | ':')) {
                split = i;
                break;
            }
            escaped = !escaped && c == '\\';
        }
        let key = decode(&logical[..split])?;
        let suffix = logical[split..].trim_start_matches(space);
        let raw = suffix
            .strip_prefix(['=', ':'])
            .unwrap_or(suffix)
            .trim_start_matches(space);
        let position = logical.len() - raw.len();
        let &(base, physical) = spans
            .iter()
            .rev()
            .find(|(base, _)| *base <= position)
            .context("无法定位配置值。")?;
        let entry = Entry {
            value: decode(raw)?,
            start: physical + (position - base),
            end,
            bare: split == logical.len(),
        };
        ensure!(
            entries.insert(key.clone(), entry).is_none(),
            "存在重复的属性键 {key}，请先消除冲突。"
        );
    }
    Ok(entries)
}

pub(super) fn replace(source: &str, key: &str, old: Option<&Entry>, value: &str) -> String {
    let mut next = source.to_owned();
    let mut encoded = String::new();
    // 前导空格、反斜杠和控制字符不可原样写入，否则重读时会被吞掉或产生新配置项。
    for (i, c) in value.chars().enumerate() {
        match c {
            ' ' if i == 0 => encoded.push_str(r"\ "),
            '\\' => encoded.push_str(r"\\"),
            '\n' => encoded.push_str(r"\n"),
            '\t' => encoded.push_str(r"\t"),
            '\r' => encoded.push_str(r"\r"),
            c if c.is_control() => encoded.push_str(&format!(r"\u{:04X}", c as u32)),
            _ => encoded.push(c),
        }
    }
    if let Some(entry) = old {
        if entry.bare {
            encoded.insert(0, '=');
        }
        next.replace_range(entry.start..entry.end, &encoded);
    } else {
        // 新增字段沿用现有换行风格，已有最后一行不带换行时也保持该习惯。
        let newline = match source.find(['\r', '\n']) {
            Some(i) if source[i..].starts_with("\r\n") => "\r\n",
            Some(i) => &source[i..i + 1],
            None if cfg!(windows) => "\r\n",
            None => "\n",
        };
        let terminated = source.is_empty() || source.ends_with(['\n', '\r']);
        if !terminated {
            next.push_str(newline);
        }
        next.push_str(key);
        next.push('=');
        next.push_str(&encoded);
        if terminated {
            next.push_str(newline);
        }
    }
    next
}

#[test]
fn server_edit_keeps_other_fields() -> Result<()> {
    // 保留注释、原有分隔符、自定义键、转义文本与换行，仅修改目标值。
    let source = "# MC\r\nmotd : old\r\nmod.key=\\u4e16\r\n";
    let fields = scan(source)?;
    let edited = replace(source, "motd", fields.get("motd"), "新世界");
    assert!(edited.starts_with("# MC\r\nmotd : "));
    assert!(edited.ends_with("\r\nmod.key=\\u4e16\r\n"));
    assert_eq!(scan(&edited)?["motd"].value, "新世界");
    Ok(())
}
