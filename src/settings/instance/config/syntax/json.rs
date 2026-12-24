//! 先由 serde_json 完整校验，再以流式标量解析取得字节位置，保留缩进和用户的键顺序。
use super::{Field, Kind, check_size, child};
use anyhow::{Context, Result, ensure};
use serde_json::{Deserializer, Value};
use std::collections::HashSet;

pub(super) fn collect(source: &str, fields: &mut Vec<Field>) -> Result<()> {
    serde_json::from_str::<Value>(source)?;
    walk(source, &mut 0, String::new(), fields)
}

fn peek(source: &str, pos: &mut usize) -> Result<u8> {
    while source
        .as_bytes()
        .get(*pos)
        .is_some_and(u8::is_ascii_whitespace)
    {
        *pos += 1;
    }
    source
        .as_bytes()
        .get(*pos)
        .copied()
        .context("JSON 结构不完整。")
}

fn scalar(source: &str, pos: &mut usize) -> Result<Value> {
    let mut stream = Deserializer::from_str(&source[*pos..]).into_iter::<Value>();
    let value = stream.next().context("JSON 缺少字段。")??;
    *pos += stream.byte_offset();
    Ok(value)
}

fn walk(source: &str, pos: &mut usize, key: String, fields: &mut Vec<Field>) -> Result<()> {
    check_size(fields, &key)?;
    let token = peek(source, pos)?;
    if matches!(token, b'{' | b'[') {
        *pos += 1;
        let mut keys = HashSet::new();
        let mut index = 0;
        while !matches!(peek(source, pos)?, b'}' | b']') {
            if index != 0 {
                *pos += 1; // 前面的完整解析已校验逗号和冒号，跳过后再定位下一项。
                peek(source, pos)?;
            }
            let nested = if token == b'{' {
                let name = scalar(source, pos)?;
                let name = name.as_str().context("JSON 键不是字符串。")?;
                ensure!(keys.insert(name.to_owned()), "存在重复键，请在原文中处理。");
                peek(source, pos)?;
                *pos += 1;
                child(&key, name)
            } else {
                format!("{key}[{index}]")
            };
            walk(source, pos, nested, fields)?;
            index += 1;
        }
        *pos += 1;
    } else {
        let start = *pos;
        let (kind, text) = match scalar(source, pos)? {
            Value::Bool(v) => (Kind::Flag, v.to_string()),
            Value::Number(v) => (
                if v.is_f64() {
                    Kind::Float
                } else {
                    Kind::Integer
                },
                source[start..*pos].to_owned(),
            ),
            Value::String(v) if !v.contains(['\r', '\n']) => (Kind::Text, v),
            _ => return Ok(()),
        };
        fields.push(Field::new(
            if key.is_empty() { "$".to_owned() } else { key },
            start..*pos,
            text,
            kind,
        ));
    }
    Ok(())
}
