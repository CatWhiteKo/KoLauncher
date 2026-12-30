//! JSON 以原文片段组装对象，不把整份配置重新序列化。空白、转义、数字精度和玩家键顺序均来自原文。
use super::*;

fn token(source: &str, offset: &mut usize) -> Result<u8> {
    while source
        .as_bytes()
        .get(*offset)
        .is_some_and(u8::is_ascii_whitespace)
    {
        *offset += 1;
    }
    source
        .as_bytes()
        .get(*offset)
        .copied()
        .context("JSON 结构不完整。")
}

/// 使用解析器提供的结束位置，不能把字符串里的逗号、括号和转义双引号当作分隔符。
fn value(source: &str, offset: &mut usize) -> Result<Value> {
    let mut stream = serde_json::Deserializer::from_str(&source[*offset..]).into_iter::<Value>();
    let result = stream.next().context("JSON 缺少值。")??;
    *offset += stream.byte_offset();
    Ok(result)
}

fn members(doc: &mut Document, source: &str, offset: &mut usize, parent: &Key) -> Result<()> {
    ensure!(
        parent.len() < 32 && token(source, offset)? == b'{',
        "JSON 对象层级无效。"
    );
    *offset += 1;
    while token(source, offset)? != b'}' {
        let member = *offset;
        let name = value(source, offset)?;
        let mut key = parent.clone();
        key.push(name.as_str().context("JSON 键无效。")?.to_owned());
        ensure!(token(source, offset)? == b':', "JSON 缺少冒号。");
        *offset += 1;
        let object = token(source, offset)? == b'{';
        let start = *offset;
        if object {
            members(doc, source, offset, &key)?;
        } else {
            // 不按下标合并数组，防止插入一个元素后把后续所有设置错配。
            value(source, offset)?;
        }
        doc.insert(key, member, start..*offset, object)?;
        if token(source, offset)? == b',' {
            *offset += 1;
        }
    }
    *offset += 1;
    Ok(())
}

pub(super) fn collect(doc: &mut Document, source: &str) -> Result<()> {
    // 先完整校验语法，再定位各字段并拒绝重复键。非对象根没有稳定的逐键合并语义。
    ensure!(
        serde_json::from_str::<Value>(source)?.is_object(),
        "JSON 根不是对象。"
    );
    members(doc, source, &mut 0, &Vec::new())
}

struct Writer<'doc> {
    local: &'doc Document,
    incoming: &'doc Document,
    chosen: &'doc BTreeSet<Key>,
    // 每个字段只进入其直接父对象一次，避免大配置对每一个子对象都重扫整份键表。
    children: BTreeMap<Key, Vec<&'doc Key>>,
    added: BTreeMap<Key, Vec<&'doc Key>>,
    output: String,
}

impl Writer<'_> {
    fn group(&mut self, parent: &Key, range: Range<usize>) -> Result<()> {
        let local = self.local;
        let source = local.body.as_str();
        let children = self.children.remove(parent).unwrap_or_default();
        let additions = self.added.remove(parent).unwrap_or_default();
        let mut written = false;
        let first = children.first().map(|key| local.fields[*key].member);
        let mut previous = first.unwrap_or(range.start + 1);
        self.output.push_str(&source[range.start..previous]);
        // 已验证的原始成员之间只有空白和一个逗号，复用其分隔符及缩进。首尾删除不会留悬挂逗号。
        let mut separator = if let Some(start) = first {
            format!(",{}", &source[range.start + 1..start])
        } else {
            ",".to_owned()
        };
        for key in children {
            let slot = &local.fields[key];
            let gap = &source[previous..slot.member];
            if !gap.is_empty() {
                separator = gap.to_owned();
            }
            previous = slot.span.end;
            let replace = self.chosen.contains(key);
            if replace && !self.incoming.fields.contains_key(key) {
                continue;
            }
            if written {
                self.output.push_str(gap);
            }
            self.output.push_str(&source[slot.member..slot.span.start]);
            if replace {
                self.output
                    .push_str(self.incoming.value(key).context("新版字段不存在。")?);
            } else if slot.object {
                self.group(key, slot.span.clone())?;
            } else {
                self.output.push_str(&source[slot.span.clone()]);
            }
            written = true;
        }
        // 新键追加在对象尾部，子树整体新增时仅插入顶层原文，不重复展开后代。
        for key in additions {
            if written {
                self.output.push_str(&separator);
            }
            let slot = &self.incoming.fields[key];
            self.output
                .push_str(&self.incoming.body[slot.member..slot.span.end]);
            // 一段异常长的缩进可能被成千上万个新增字段复用，逐项限制而不是等整个对象写完。
            ensure!(self.output.len() <= MAX_FILE, "JSON 合并后过大。");
            written = true;
        }
        self.output.push_str(&source[previous..range.end]);
        ensure!(self.output.len() <= MAX_FILE, "JSON 合并后过大。");
        Ok(())
    }
}

pub(super) fn render(
    local: &Document,
    incoming: &Document,
    chosen: &BTreeSet<Key>,
) -> Result<String> {
    let mut writer = Writer {
        local,
        incoming,
        chosen,
        children: BTreeMap::new(),
        added: BTreeMap::new(),
        output: String::new(),
    };
    for key in local.fields.keys() {
        writer
            .children
            .entry(key[..key.len() - 1].to_vec())
            .or_default()
            .push(key);
    }
    for key in chosen.iter().filter(|key| !local.fields.contains_key(*key)) {
        writer
            .added
            .entry(key[..key.len() - 1].to_vec())
            .or_default()
            .push(key);
    }
    // BTreeMap 按路径排序用于查重；写出时必须恢复各自文件里的真实先后次序。
    for fields in writer.children.values_mut() {
        fields.sort_by_key(|key| local.fields[*key].member);
    }
    for fields in writer.added.values_mut() {
        fields.sort_by_key(|key| incoming.fields[*key].member);
    }
    let start = local.body.find('{').context("缺少 JSON 对象。")?;
    let end = local.body.rfind('}').context("缺少 JSON 对象结尾。")? + 1;
    writer.output.push_str(&local.body[..start]);
    writer.group(&Vec::new(), start..end)?;
    writer.output.push_str(&local.body[end..]);
    Ok(writer.output)
}
