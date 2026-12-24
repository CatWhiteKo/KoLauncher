//! YAML 的真实类型取自整份文档。额外核对每个行内标量与对应节点，避免猜测块文本的边界。
use super::{Field, Kind, check_size, child};
use anyhow::{Context, Result, ensure};
use serde_yaml_ng::Value;

const RAW: &str = "此 YAML 使用了复杂结构，请使用原文编辑。";

/// 仅在引号之外、并且前面有空白时，井号才是注释起点。
fn content(text: &str) -> &str {
    let mut quote = None;
    let mut escape = false;
    let mut whitespace = true;
    for (i, ch) in text.char_indices() {
        if escape {
            escape = false;
        } else if quote == Some('"') && ch == '\\' {
            escape = true;
        } else if quote == Some(ch) {
            quote = None;
        } else if i == 0 && matches!(ch, '"' | '\'') {
            quote = Some(ch);
        } else if ch == '#' && whitespace && quote.is_none() {
            return text[..i].trim_end();
        }
        whitespace = ch.is_whitespace();
    }
    text.trim_end()
}

pub(super) fn collect(body: &str, fields: &mut Vec<Field>) -> Result<()> {
    let root: Value = serde_yaml_ng::from_str(body)?;
    // 缩进栈保存父节点和下一个序列下标。只接受能与整棵树逐项对上的普通映射和序列。
    let mut stack = vec![(0, String::new(), &root, 0usize)];
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let text = line.trim_start();
        if text.is_empty() || text.starts_with('#') || matches!(text.trim(), "---" | "...") {
            continue;
        }
        let depth = line.len() - text.len() + 1;
        while stack.last().is_some_and(|(indent, ..)| *indent >= depth) {
            stack.pop();
        }
        let (_, parent, node, counter) = stack.last_mut().context(RAW)?;
        // 使用原始语法树的借用，随后入栈不会延长对栈顶的可变借用。
        let node = *node;
        let (key, value, tail) = if let Some(values) = node.as_sequence() {
            let tail = text.strip_prefix('-').context(RAW)?;
            let value = values.get(*counter).context(RAW)?;
            let key = format!("{parent}[{counter}]");
            *counter += 1;
            (key, value, tail)
        } else {
            let (name, tail) = text.split_once(':').context(RAW)?;
            let name = name.trim();
            ensure!(
                !name.is_empty() && !name.starts_with(['!', '&', '*', '?', '[', '{']),
                RAW
            );
            let name = if name.starts_with(['"', '\'']) {
                serde_yaml_ng::from_str::<String>(name)?
            } else {
                name.to_owned()
            };
            let value = node
                .as_mapping()
                .context(RAW)?
                .get(Value::String(name.clone()))
                .context(RAW)?;
            (child(parent, &name), value, tail)
        };
        check_size(fields, &key)?;
        let tail = tail.trim_start();
        let raw = content(tail);
        if raw.is_empty() {
            if !value.is_null() {
                ensure!(value.is_mapping() || value.is_sequence(), RAW);
                stack.push((depth, key, value, 0));
            }
            continue;
        }
        // 别名可能同时改变多个值。块标量、别名和标签统一保留给原文模式。
        ensure!(!raw.starts_with(['>', '|', '&', '*', '!']), RAW);
        ensure!(&serde_yaml_ng::from_str::<Value>(raw)? == value, RAW);
        let (kind, display) = match value {
            Value::Bool(v) => (Kind::Flag, v.to_string()),
            Value::Number(n) if n.is_i64() || n.is_u64() => (Kind::Integer, n.to_string()),
            Value::Number(n) if n.as_f64().is_some_and(f64::is_finite) => {
                (Kind::Float, n.to_string())
            }
            Value::String(s) if !s.contains(['\r', '\n']) => (Kind::Text, s.clone()),
            _ => continue,
        };
        let pos = start + line.len() - tail.len();
        fields.push(Field::new(key, pos..pos + raw.len(), display, kind));
    }
    Ok(())
}
