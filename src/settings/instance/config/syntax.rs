//! 所有格式共用“原文中的值区间”。表单只替换被修改的标量，完全不序列化其余部分。
use anyhow::{Context, Result, bail, ensure};
use std::{ops::Range, path::Path};

mod json;
mod properties;
mod yaml;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Format {
    Json,
    Toml,
    Yaml,
    Properties,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Flag,
    Integer,
    Float,
    Text,
}

pub(super) struct Field {
    pub key: String,
    pub kind: Kind,
    pub value: String,
    pub edit: String,
    pub note: String,
    pub default: Option<String>,
    pub choices: Vec<String>,
    pub bounds: Option<(f64, f64)>,
    span: Range<usize>,
}

impl Field {
    /// 只采用配置自己声明的元数据。当前值、第一份历史和模组缺省值各有不同含义。
    fn new(key: String, span: Range<usize>, value: String, kind: Kind) -> Self {
        Self {
            key,
            span,
            kind,
            edit: value.clone(),
            value,
            note: String::new(),
            default: None,
            choices: Vec::new(),
            bounds: None,
        }
    }

    fn annotate(&mut self, source: &str, properties: bool, previous: usize) {
        // 多行遍历时只读本字段紧邻的注释，不将上一个节的规则误用到当前字段。
        // 行内集合共享上方注释，不能把集合整体的默认值套在每个成员上。
        // 同一行只处理首项，并限制向前寻找说明的距离，防止长数组反复扫描整行。
        let prefix = &source[previous..self.span.start];
        if previous != 0 && !prefix.contains('\n') {
            return;
        }
        let prefix = &prefix[prefix.ceil_char_boundary(prefix.len().saturating_sub(8192))..];
        let mut lines = Vec::new();
        let mut before = prefix.rsplit('\n');
        let same_line = before.next().unwrap_or_default();
        // 行内表和数组上方的规则属于整个集合。不要给首个成员生成整个集合的还原入口。
        if !properties && same_line.contains(['[', '{']) {
            return;
        }
        for line in before.take(32) {
            let line = line.trim();
            let Some(comment) = line
                .strip_prefix('#')
                .or_else(|| properties.then(|| line.strip_prefix('!')).flatten())
            else {
                break;
            };
            lines.push(comment.trim());
        }
        lines.reverse();
        if !properties {
            let rest = &source[self.span.end..];
            let rest = rest[..rest.floor_char_boundary(8192.min(rest.len()))]
                .split('\n')
                .next()
                .unwrap_or_default()
                .trim();
            if let Some(comment) = rest.strip_prefix('#') {
                lines.push(comment.trim());
            }
        }
        self.note = lines.join("\n");
        for line in lines {
            let Some((name, data)) = line.split_once(':') else {
                continue;
            };
            let data = data.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "default" | "default value" | "默认值" => {
                    let proposed = if self.kind == Kind::Text {
                        serde_json::from_str::<String>(data).unwrap_or_else(|_| data.to_owned())
                    } else {
                        data.to_ascii_lowercase()
                    };
                    self.default = Some(proposed);
                }
                "range" | "范围" if matches!(self.kind, Kind::Integer | Kind::Float) => {
                    if let Some((lo, hi)) = data.split_once('~').or_else(|| data.split_once("..")) {
                        let (Ok(lo), Ok(hi)) = (lo.trim().parse::<f64>(), hi.trim().parse::<f64>())
                        else {
                            continue;
                        };
                        // 大整数超出滑块的精确表示范围时继续使用文本框，绝不近似写回。
                        if lo < hi
                            && lo.abs().max(hi.abs()) < (1_u64 << 53) as f64
                            && (self.kind != Kind::Integer
                                || (lo.fract() == 0. && hi.fract() == 0.))
                            && self
                                .value
                                .parse::<f64>()
                                .is_ok_and(|n| (lo..=hi).contains(&n))
                        {
                            self.bounds = Some((lo, hi));
                        }
                    }
                }
                "allowed values" | "valid values" | "可选值" if self.kind == Kind::Text => {
                    let values: Vec<_> = data
                        .trim_matches(['[', ']'])
                        .split(',')
                        .map(|s| s.trim().trim_matches('"').to_owned())
                        .collect();
                    if values.contains(&self.value)
                        && values.len() > 1
                        && !values.iter().any(String::is_empty)
                    {
                        self.choices = values;
                    }
                }
                _ => {}
            }
        }
        if self
            .default
            .as_ref()
            .is_some_and(|v| self.check(v).is_err() || v.contains(['\r', '\n']))
        {
            self.default = None;
        }
    }

    fn check(&self, value: &str) -> Result<()> {
        match self.kind {
            Kind::Flag => ensure!(matches!(value, "true" | "false"), "需要布尔值。"),
            Kind::Integer => ensure!(
                value.parse::<i64>().is_ok() || value.parse::<u64>().is_ok(),
                "需要整数。"
            ),
            Kind::Float => ensure!(
                value.parse::<f64>().is_ok_and(f64::is_finite),
                "需要有限数值。"
            ),
            Kind::Text => ensure!(
                self.choices.is_empty() || self.choices.iter().any(|s| s == value),
                "请选择枚举列表中的值。"
            ),
        }
        if let Some((lo, hi)) = self.bounds {
            ensure!(
                (lo..=hi).contains(&value.parse::<f64>()?),
                "数值必须在 {lo} 到 {hi} 之间。"
            );
        }
        Ok(())
    }

    /// 对字符串按目标格式转义。数字保持原类型，避免将 1.0 意外改成整数。
    fn encoded(&self, format: Format) -> Result<String> {
        let s = &self.edit;
        self.check(s).with_context(|| self.key.clone())?;
        Ok(match self.kind {
            Kind::Text => match format {
                Format::Properties => properties::encode(s),
                Format::Toml => toml_edit::Value::from(s.as_str()).to_string(),
                Format::Json | Format::Yaml => serde_json::to_string(s)?,
            },
            Kind::Float if !s.contains(['.', 'e', 'E']) => format!("{s}.0"),
            _ => s.clone(),
        })
    }
}

impl Format {
    pub fn of(file: &Path) -> Option<Self> {
        Some(
            match file.extension()?.to_str()?.to_ascii_lowercase().as_str() {
                "json" => Self::Json,
                "toml" => Self::Toml,
                "yaml" | "yml" => Self::Yaml,
                "properties" => Self::Properties,
                _ => return None,
            },
        )
    }

    /// 原文模式只要求语法有效；不强迫配置局限于表单支持的语法子集。
    pub fn validate(self, source: &str) -> Result<()> {
        let body = source.strip_prefix('\u{feff}').unwrap_or(source);
        match self {
            Self::Json => {
                serde_json::from_str::<serde_json::Value>(body)?;
            }
            Self::Toml => {
                toml_edit::Document::parse(body)?;
            }
            Self::Yaml => {
                serde_yaml_ng::from_str::<serde_yaml_ng::Value>(body)?;
            }
            Self::Properties => properties::validate(body)?,
        }
        Ok(())
    }

    pub fn fields(self, source: &str) -> Result<Vec<Field>> {
        let body = source.strip_prefix('\u{feff}').unwrap_or(source);
        let mut fields = Vec::new();
        match self {
            Self::Json => json::collect(body, &mut fields)?,
            Self::Toml => {
                let document = toml_edit::Document::parse(body)?;
                table(document.as_table(), "", &mut fields)?;
            }
            Self::Yaml => yaml::collect(body, &mut fields)?,
            Self::Properties => properties::collect(body, &mut fields)?,
        }
        ensure!(!fields.is_empty(), "没有可单独编辑的字段，请使用原文。");
        fields.sort_by_key(|field| field.span.start);
        let offset = source.len() - body.len();
        let mut end = 0;
        for field in &mut fields {
            ensure!(
                field.span.start >= end && body.get(field.span.clone()).is_some(),
                "字段位置不明确，请使用原文。"
            );
            if self != Self::Json {
                field.annotate(body, self == Self::Properties, end);
            }
            end = field.span.end;
            // BOM 不参与语法分析，写回时仍然按原字节位置定位。
            field.span.start += offset;
            field.span.end += offset;
        }
        Ok(fields)
    }

    pub fn render(self, original: &str, fields: &[Field]) -> Result<String> {
        let mut output = String::with_capacity(original.len());
        let mut start = 0;
        for field in fields.iter().filter(|f| f.edit != f.value) {
            output.push_str(&original[start..field.span.start]);
            output.push_str(&field.encoded(self)?);
            start = field.span.end;
        }
        output.push_str(&original[start..]);
        // YAML 允许裸词、指数和带前导零的数值采用不同解释。表单输入不得静默改变字段类型。
        if self == Self::Yaml {
            let reparsed = self.fields(&output)?;
            ensure!(
                reparsed.len() == fields.len()
                    && reparsed.iter().zip(fields).all(|(a, b)| {
                        a.key == b.key
                            && a.kind == b.kind
                            && (a.kind != Kind::Text || a.value == b.edit)
                    }),
                "修改将改变 YAML 字段类型，请检查输入或改用原文。"
            );
        }
        Ok(output)
    }
}

/// 每次递归都限制路径和字段总数。大型自动生成表由原文编辑器接管。
fn check_size(fields: &[Field], path: &str) -> Result<()> {
    ensure!(
        fields.len() < 8192 && path.len() <= 2048,
        "配置结构过大，请使用原文。"
    );
    Ok(())
}

fn child(parent: &str, key: &str) -> String {
    if parent.is_empty() {
        key.to_owned()
    } else {
        format!("{parent}.{key}")
    }
}

/// TOML 表、表数组、行内表与普通数组共用解析器返回的精确字节位置。
fn table(table: &toml_edit::Table, prefix: &str, fields: &mut Vec<Field>) -> Result<()> {
    for (name, item) in table.iter() {
        let key = child(prefix, name);
        check_size(fields, &key)?;
        match item {
            toml_edit::Item::Value(value) => toml_value(value, key, fields)?,
            toml_edit::Item::Table(nested) => self::table(nested, &key, fields)?,
            toml_edit::Item::ArrayOfTables(list) => {
                for (i, nested) in list.iter().enumerate() {
                    self::table(nested, &format!("{key}[{i}]"), fields)?;
                }
            }
            _ => bail!("此 TOML 项目需要原文编辑。"),
        }
    }
    Ok(())
}

fn toml_value(value: &toml_edit::Value, key: String, fields: &mut Vec<Field>) -> Result<()> {
    use toml_edit::Value::*;
    check_size(fields, &key)?;
    let (kind, text) = match value {
        String(v) if !v.value().contains(['\n', '\r']) => (Kind::Text, v.value().clone()),
        Boolean(v) => (Kind::Flag, v.value().to_string()),
        Integer(v) => (Kind::Integer, v.value().to_string()),
        Float(v) if v.value().is_finite() => (Kind::Float, v.value().to_string()),
        Array(values) => {
            for (i, elem) in values.iter().enumerate() {
                toml_value(elem, format!("{key}[{i}]"), fields)?;
            }
            return Ok(());
        }
        InlineTable(values) => {
            for (name, elem) in values.iter() {
                toml_value(elem, child(&key, name), fields)?;
            }
            return Ok(());
        }
        // 日期时间、多行字符串和非有限浮点值保留原文，不强行变为普通字符串。
        _ => return Ok(()),
    };
    fields.push(Field::new(
        key,
        value.span().context("无法定位 TOML 字段。")?,
        text,
        kind,
    ));
    Ok(())
}

#[test]
fn scalar_edit_preserves_surroundings() -> Result<()> {
    // 只替换指定字段，保留注释、其他值、换行和键名。
    for (format, source) in [
        (Format::Json, "{\"count\":41,\"keep\":1}"),
        (Format::Yaml, "count: 41\nkeep: 1\n"),
        (Format::Properties, "# 数量\ncount=41\nkeep=1\n"),
        (Format::Toml, "count = 41 # 数量\nkeep = 1\n"),
    ] {
        let mut fields = format.fields(source)?;
        fields[0].edit = "42".into();
        let output = format.render(source, &fields)?;
        format.validate(&output)?;
        assert_eq!(output, source.replace("41", "42"));
    }
    Ok(())
}
