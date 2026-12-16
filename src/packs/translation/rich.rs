//! 让翻译服务读到完整句子。带样式的文字用数字标记，代码、网址等只以空标记占位。
//! 回填只从原文复制样式和目标地址，绝不将翻译结果交给 HTML 解析器。
use super::{PIECE_CHARS, Paragraph, Span, Style, needs_translation};
use std::fmt::Write;

enum Piece {
    Plain,
    Styled,
    Local,
}

/// 只为样式边界加标记，允许没有特殊样式的多个相邻词自然地合并、换序或省略。
fn piece(span: &Span) -> Piece {
    let style = &span.style;
    if style.code || !needs_translation(&span.text) {
        Piece::Local
    } else if style.bold || style.italic || style.strike || style.link.is_some() {
        Piece::Styled
    } else {
        Piece::Plain
    }
}

pub(super) fn encode(p: &Paragraph) -> Option<String> {
    // 普通单段无需额外标记。作者原文含尖括号时直接走逐片翻译，避免与标记混淆。
    if p.spans.len() < 2 || p.spans.len() > 48 {
        return None;
    }
    let mut value = String::new();
    let mut has_words = false;
    for (i, span) in p.spans.iter().enumerate() {
        let n = i + 1;
        if span.text.contains(['<', '>']) {
            return None;
        }
        // 保留相邻英文单词之间的空格，标记不吞掉前导空白。
        let words = span.text.trim();
        if span.text.starts_with(char::is_whitespace) {
            value.push(' ');
        }
        match piece(span) {
            Piece::Plain => value.push_str(words),
            Piece::Styled => write!(value, "<{n}>{words}</{n}>").ok()?,
            Piece::Local => {
                write!(value, "<{n}/>").ok()?;
                continue;
            }
        }
        has_words = true;
        if span.text.ends_with(char::is_whitespace) {
            value.push(' ');
        }
    }
    // 长段需要按句号拆分，不能从标记中间截断。交回普通分段器处理。
    (has_words && value.chars().count() <= PIECE_CHARS).then_some(value)
}

/// 标记以外的内容只能生成无链接的纯文本。残留标记表示服务改写了结构，转逐片翻译。
fn append(out: &mut Vec<Span>, value: &str, style: &Style) -> Option<()> {
    if value.contains(['<', '>']) {
        return None;
    }
    if !value.is_empty() {
        out.push(Span {
            text: value.to_owned(),
            style: style.clone(),
        });
    }
    Some(())
}

/// 严格按原文的标记编号配对。整段校验完成前不改任何字符，避免损坏链接热区或丢失代码。
pub(super) fn decode(p: &Paragraph, mut rest: &str) -> Option<Vec<Span>> {
    let mut out = Vec::new();
    let plain = Style::default();
    for (i, span) in p.spans.iter().enumerate() {
        let n = i + 1;
        match piece(span) {
            Piece::Plain => continue,
            Piece::Styled => {
                let (before, marked) = rest.split_once(&format!("<{n}>"))?;
                let (text, after) = marked.split_once(&format!("</{n}>"))?;
                if text.trim().is_empty() {
                    return None;
                }
                append(&mut out, before, &plain)?;
                append(&mut out, text, &span.style)?;
                rest = after;
            }
            Piece::Local => {
                let (before, after) = rest.split_once(&format!("<{n}/>"))?;
                append(&mut out, before, &plain)?;
                out.push(span.clone());
                rest = after;
            }
        }
    }
    append(&mut out, rest, &plain)?;
    (!out.is_empty()).then_some(out)
}
