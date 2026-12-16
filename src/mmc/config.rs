//! 按原文件的方言读写 instance.cfg。只修改目标值，避免重排或丢失其他启动器的扩展配置。
use crate::io;
use anyhow::{Context, Result, ensure};
use std::{ops::Range, path::Path};

/// 查找根设置时记录原始字节位置。Prism 使用 QSettings，根设置位于 [General] 中。
struct Field {
    prism: bool,
    legacy_quotes: bool,
    value: Option<Range<usize>>,
    insert_at: usize,
}

impl Field {
    fn locate(text: &str, key: &str) -> Self {
        // BOM 只影响第一项的识别，字节下标仍相对于原文件，改名时不移除 BOM。
        let content = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut offset = text.len() - content.len();
        let mut field = Self {
            prism: false,
            legacy_quotes: false,
            value: None,
            insert_at: offset,
        };
        let mut general = true;
        for line in content.split_inclusive('\n') {
            offset += line.len();
            // 其他分节内可能有同名键，例如单独记录的窗口或模组名称，不能把它当作实例名。
            if let Some(header) = line.trim_start().strip_prefix('[')
                && let Some((section, _)) = header.split_once(']')
            {
                general = section.trim().eq_ignore_ascii_case("General");
                // 部分 Prism 配置已使用 [General]，但还没有 ConfigVersion，仍沿用 MMC 的转义。
                if general && !field.prism {
                    field.legacy_quotes = true;
                }
            }
            if !general {
                continue;
            }
            field.insert_at = offset;
            // 只以第一个等号分隔键值。最后一个同名键生效，值中可以再含等号。
            let Some((left, right)) = line.split_once('=') else {
                continue;
            };
            let name = left.trim();
            if name == "ConfigVersion" {
                field.prism = true;
                // Prism 1.1 的分隔符引号可能在 QSettings 解码后仍然存在。
                field.legacy_quotes =
                    without_comment(right, true).trim().trim_matches('"') == "1.1";
            }
            if name == key {
                field.value = Some(offset - right.len()..offset);
            }
        }

        // ConfigVersion 可能排在目标字段之后，扫描完整个文件再区分两种注释及引号语义。
        if let Some(range) = &mut field.value {
            let raw = &text[range.clone()];
            let value = without_comment(raw, field.prism).trim_end();
            range.end = range.start + value.len();
            range.start = range.end - value.trim_start().len();
        }
        field
    }
}

fn without_comment(value: &str, prism: bool) -> &str {
    // MultiMC 允许 \# 表示字面量。Prism 保留 #，仅在双引号外将分号作为注释起点。
    let marker = if prism { ';' } else { '#' };
    let mut quoted = false;
    let mut escaped = false;
    for (pos, ch) in value.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if prism && ch == '"' {
            quoted = !quoted;
        } else if !quoted && ch == marker {
            return &value[..pos];
        }
    }
    value
}

/// MultiMC 的转义只有换行、制表、反斜线和井号，其他转义直接保留反斜线后的字符。
fn decode_mmc(raw: &str) -> String {
    let mut value = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            value.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => value.push('\n'),
            Some('t') => value.push('\t'),
            Some(other) => value.push(other),
            None => break,
        }
    }
    value
}

/// Prism 的 QSettings 字符串可以带引号，反斜线数字转义按 UTF-16 码元组成字符。
fn decode_prism(raw: &str) -> String {
    let mut units = Vec::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        // 未转义的引号只用于包住逗号、分号和等号。其余 UTF-8 内容逐字保留。
        if ch == '"' {
            continue;
        }
        if ch != '\\' {
            units.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
            continue;
        }
        let Some(escaped) = chars.next() else {
            break;
        };
        // 十六进制和八进制转义可以相邻，最后统一还原 UTF-16 代理对。
        if matches!(escaped, 'x' | '0'..='7') {
            let radix = if escaped == 'x' { 16 } else { 8 };
            let mut unit = escaped.to_digit(radix);
            while let Some(digit) = chars.peek().and_then(|c| c.to_digit(radix)) {
                chars.next();
                unit = Some((unit.unwrap_or(0) * radix + digit) & 0xffff);
            }
            if let Some(unit) = unit {
                units.push(unit as u16);
            }
            continue;
        }
        // 不解析二进制 QVariant 或执行任何外部命令，只解码实际使用的字符串字段。
        units.push(match escaped {
            'a' => 7,
            'b' => 8,
            'f' => 12,
            'n' => 10,
            'r' => 13,
            't' => 9,
            'v' => 11,
            '"' | '\'' | '?' | '\\' => escaped as u16,
            _ => continue,
        });
    }
    let mut value = String::from_utf16_lossy(&units);
    // QSettings 对字面量前导 @ 写两次，避免把普通字符串误当成特殊类型。
    if value.starts_with("@@") {
        value.remove(0);
    }
    value
}

pub fn instance_value(data: &[u8], key: &str) -> Result<Option<String>> {
    // 拒绝无法原样读回的配置，避免改名时用乱码覆盖文件。
    let text = std::str::from_utf8(data).context("实例配置不是有效的 UTF-8。")?;
    let field = Field::locate(text, key);
    Ok(field.value.map(|span| {
        let value = if field.prism {
            decode_prism(&text[span])
        } else {
            decode_mmc(&text[span])
        };
        // 只按旧 Prism 的分隔符规则去掉外层引号，原始 MultiMC 名称里的字面引号不受影响。
        if field.legacy_quotes
            && value.contains([';', ',', '='])
            && let Some(unquoted) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'))
        {
            return unquoted.to_owned();
        }
        value
    }))
}

pub fn instance_name(data: &[u8], fallback: &str) -> Result<String> {
    // 只有完全缺少名称才使用调用方提供的游戏版本，空字符串仍按原配置读取。
    Ok(instance_value(data, "name")?.unwrap_or_else(|| fallback.to_owned()))
}

/// 创建本机实例和导出 ZIP 共用这三个键，不带出本机命令、路径或账号信息。
pub fn new_instance_config(name: &str) -> String {
    // 新建和导出使用 MultiMC 的无分节格式，外部换行不能在配置中增加额外的键。
    format!(
        "InstanceType=OneSix\niconKey=grass\nname={}\n",
        encode(name, false)
    )
}

fn encode(value: &str, prism: bool) -> String {
    // QSettings 的分隔符须放在双引号中，MultiMC 的引号则是名称本身的一部分。
    let quoted = prism && (value.contains([';', ',', '=']) || value.trim() != value);
    let mut output = String::with_capacity(value.len());
    if quoted {
        output.push('"');
    }
    if prism && value.starts_with('@') {
        output.push('@');
    }
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => output.push_str(r"\\"),
            '\t' => output.push_str(r"\t"),
            '\n' => output.push_str(r"\n"),
            '\r' if prism => output.push_str(r"\r"),
            // MultiMC 只定义了 \n，将 Windows 和单独的回车都转换为一次换行。
            '\r' => {
                chars.next_if_eq(&'\n');
                output.push_str(r"\n");
            }
            '#' if !prism => output.push_str(r"\#"),
            '"' if prism => output.push_str("\\\""),
            _ => output.push(ch),
        }
    }
    if quoted {
        output.push('"');
    }
    output
}

fn renamed(data: Option<&[u8]>, name: &str) -> Result<String> {
    // 仅新建时生成实例类型和草方块图标，已有实例始终沿用自身配置。
    let Some(data) = data else {
        return Ok(new_instance_config(name));
    };
    let mut text = std::str::from_utf8(data)
        .context("实例配置不是有效的 UTF-8。")?
        .to_owned();
    let field = Field::locate(&text, "name");
    let encoded = encode(name, field.prism);
    if let Some(range) = field.value {
        // 仅替换生效值，保留缩进、注释、未知键、分节和原文件的换行风格。
        text.replace_range(range, &encoded);
    } else {
        // 没有名称时仍要写在根配置区，不能跟随文件末尾的其他分节。
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let before = &text[..field.insert_at];
        let separator = if before.is_empty() || before.ends_with(['\n', '\u{feff}']) {
            ""
        } else {
            newline
        };
        text.insert_str(
            field.insert_at,
            &format!("{separator}name={encoded}{newline}"),
        );
    }
    Ok(text)
}

pub fn save_instance(path: &Path, data: Option<&[u8]>, name: &str) -> Result<()> {
    // 保证改名后依旧能通过实例库的文件大小检查，并复用同目录原子提交和链接检查。
    let name = name.trim();
    ensure!(!name.is_empty() && !name.contains('\0'), "实例名称无效。");
    let text = renamed(data, name)?;
    ensure!(
        text.len() <= 256 * 1024,
        "实例配置超过 256 KiB，原文件未修改。"
    );
    io::write_atomic(path, text.as_bytes()).context("无法写入实例配置。")
}

#[test]
fn mmc_and_prism_keep_settings_when_renaming() -> Result<()> {
    // MultiMC 的注释、重复键、BOM 和未知字段必须原样保留，导出值中的换行不可生成额外配置。
    let old = "\u{feff}name=旧名\r\nother=abc=123\r\n name = 原名 # 注释\r\n";
    let title = "雪山 #1\\A\tB\nkey=value";
    let changed = renamed(Some(old.as_bytes()), title)?;
    assert_eq!(changed, old.replace("原名", r"雪山 \#1\\A\tB\nkey=value"));
    assert_eq!(instance_name(changed.as_bytes(), "")?, title);
    assert_eq!(instance_value(changed.as_bytes(), "key")?, None);

    // Prism 中 # 是普通字符，分节内的同名键不能串入根设置，缺失名称应补在原来的分节之前。
    let prism = "[General]\nConfigVersion=1.3\n[Other]\nname=独立配置\n";
    let title = "@雨林 #2, \"测试\"; x=1";
    let changed = renamed(Some(prism.as_bytes()), title)?;
    assert!(changed.ends_with("[Other]\nname=独立配置\n"));
    assert_eq!(instance_name(changed.as_bytes(), "")?, title);
    let replaced = renamed(Some(changed.as_bytes()), "新名")?;
    assert_eq!(replaced, prism.replace("[Other]", "name=新名\n[Other]"));
    // 旧 Prism 的额外引号仅包裹含分隔符的值，应与新版本读取为相同的标题。
    assert_eq!(instance_name(b"[General]\nname=\"A, B\"\n", "")?, "A, B");
    Ok(())
}
