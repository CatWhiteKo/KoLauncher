//! TOML 更新已有值时只替换解析器标出的值区间。仅新增键时使用保留装饰的可编辑语法树。
use super::*;
use toml_edit::{DocumentMut, Item, Table};

// 此标记不是值摘要；显式节、点号展开的节及隐式父节都需要保留相同的结构语义。
const TABLE: &str = ":table:";

fn fields(doc: &mut Document, table: &Table, parent: &mut Key) -> Result<()> {
    ensure!(
        parent.len() < 32 && table.len() <= MAX_FIELDS,
        "TOML 表嵌套过深或键过多。"
    );
    // 按键排序后只组合下一层的名称和摘要。整节比较不受注释、缩进、键顺序影响，也不重复哈希子树原文。
    let mut digest = Sha256::new();
    for (name, item) in table.iter().collect::<BTreeMap<_, _>>() {
        parent.push(name.to_owned());
        digest.update((name.len() as u64).to_le_bytes());
        digest.update(name.as_bytes());
        match item {
            Item::Table(child) => {
                // 先登记父节点，不能因节内没有叶子或玩家删除全部子项就忘记原来的类型。
                doc.charge(parent)?;
                ensure!(
                    doc.tables.insert(parent.clone(), String::new()).is_none(),
                    "TOML 节重复。"
                );
                fields(doc, child, parent)?;
                digest.update(doc.tables[&*parent].as_bytes());
            }
            Item::Value(value) => {
                // 行内表和数组视为一个值，不用可能变化的位置指认单个成员。
                let span = value.span().context("无法确定 TOML 值的原文位置。")?;
                doc.insert(parent.clone(), span.start, span, false)?;
                digest.update(doc.fields[&*parent].digest.as_bytes());
            }
            // 表数组的多个同名节没有稳定身份，绝不能把第一个节的基线套在另一个节上。
            _ => anyhow::bail!("TOML 表数组需整份选择。"),
        }
        parent.pop();
    }
    if !parent.is_empty() {
        let marker = doc.tables.get_mut(&*parent).context("缺少 TOML 父节。")?;
        *marker = format!("{TABLE}{}", hex::encode(digest.finalize()));
    }
    Ok(())
}

pub(super) fn collect(doc: &mut Document, source: &str) -> Result<()> {
    let parsed = toml_edit::Document::parse(source)?;
    fields(doc, parsed.as_table(), &mut Vec::new())
}

/// 结构冲突不能退化成「作者新增」或一组互相排斥的叶子选择，否则会复活玩家删除的整棵配置。
pub(super) fn structural_conflict(local: &Document, incoming: &Document, base: &Baseline) -> bool {
    let keys: BTreeSet<_> = local.tables.keys().chain(incoming.tables.keys()).collect();
    for key in keys {
        let original = base.values.get(&key_digest(key));
        let current = local
            .tables
            .get(key)
            .or_else(|| local.fields.get(key).map(|slot| &slot.digest));
        let next = incoming
            .tables
            .get(key)
            .or_else(|| incoming.fields.get(key).map(|slot| &slot.digest));
        // 单边本地编辑或两端已经收敛，不必为了更新无关项而要求玩家整份覆盖。
        if current == next || next == original {
            continue;
        }
        // 同一原节内部的编辑可以继续逐键处理；同时从原标量转换出不同的节则不能猜测合并结果。
        if local.tables.contains_key(key)
            && incoming.tables.contains_key(key)
            && original.is_none_or(|value| value.starts_with(TABLE))
        {
            continue;
        }
        // 只有原先从未出现且本地也没有的非空节，才可随首个新增值安全创建。空节没有可套用的值。
        if original.is_none()
            && current.is_none()
            && incoming
                .fields
                .range(key.clone()..)
                .next()
                .is_some_and(|(child, _)| child.starts_with(key))
        {
            continue;
        }
        return true;
    }
    // 原来是节、现在两边都不再是节时，仍要识别一边删除而另一边改成标量的反向结构冲突。
    local
        .fields
        .keys()
        .chain(incoming.fields.keys())
        .any(|key| {
            !local.tables.contains_key(key)
                && !incoming.tables.contains_key(key)
                && local.value(key) != incoming.value(key)
                && base
                    .values
                    .get(&key_digest(key))
                    .is_some_and(|value| value.starts_with(TABLE))
        })
}

#[test]
fn history_upgrade_toml_structure_keeps_independent_edits() -> Result<()> {
    // 玩家分别做值转节和节转值；作者仅调节无关字段并重排节内键，不能要求玩家放弃一整份配置。
    let path = ".minecraft/config/shape.toml";
    let mut budget = MAX_FIELDS;
    let base = Baseline::capture(path, b"other=1\na=1\n[b]\nx=1\ny=2\n", &mut budget)
        .context("缺少原始 TOML 结构。")?;
    let local = Document::parse(path, b"other=1\nb=4\n[a]\nsize=5\n")?;
    let next = Document::parse(path, b"other=2\na=1\n[b]\ny=2\nx=1\n")?;
    assert!(!structural_conflict(&local, &next, &base));
    let merge = Merge::compare(local, next, &base).context("无关字段未合并。")?;
    assert_eq!(merge.render(path, None)?, b"other=2\nb=4\n[a]\nsize=5\n");
    // 反向结构冲突：本地删除了整个 b 节，作者却用同名标量替换，不能自动恢复这个键。
    let deleted = Document::parse(path, b"other=1\na=1\n")?;
    let changed = Document::parse(path, b"other=1\na=1\nb=4\n")?;
    assert!(structural_conflict(&deleted, &changed, &base));
    Ok(())
}

/// 仅为新版新增项建立确实缺少的节，若已有同名标量则不能擅自改成表。
fn parent_table<'doc>(doc: &'doc mut DocumentMut, parent: &[String]) -> Result<&'doc mut Table> {
    let mut table = doc.as_table_mut();
    for part in parent {
        if !table.contains_key(part) {
            table.insert(part, Item::Table(Table::new()));
        }
        table = table
            .get_mut(part)
            .and_then(Item::as_table_mut)
            .context("TOML 节与原有值冲突。")?;
    }
    Ok(table)
}

pub(super) fn render(
    local: &Document,
    incoming: &Document,
    chosen: &BTreeSet<Key>,
) -> Result<String> {
    let mut patches = Vec::new();
    let mut additions = Vec::new();
    for key in chosen {
        match (local.fields.get(key), incoming.value(key)) {
            (Some(slot), Some(value)) => patches.push((slot.span.clone(), value)),
            (Some(slot), None) => {
                // TOML 赋值从物理行开头开始，值本身可以跨行。仅移除赋值，保留上方以及行尾的玩家注释。
                let start = local.body[..slot.span.start]
                    .rfind('\n')
                    .map_or(0, |index| index + 1);
                let rest = &local.body[slot.span.end..];
                let tail = rest.split_inclusive('\n').next().unwrap_or_default();
                let end = if tail.trim().is_empty() {
                    slot.span.end + tail.len()
                } else {
                    slot.span.end
                };
                patches.push((start..end, ""));
            }
            (None, Some(_)) => additions.push(key),
            (None, None) => anyhow::bail!("缺少待合并的 TOML 键。"),
        }
    }
    // 按源文顺序单次复制，不改变玩家注释、空白、引号风格以及未参与更新的任何字节。
    patches.sort_by_key(|(span, _)| span.start);
    let mut body = String::with_capacity(local.body.len());
    let mut offset = 0;
    for (span, value) in patches {
        ensure!(offset <= span.start, "TOML 修改区间重叠。");
        body.push_str(&local.body[offset..span.start]);
        body.push_str(value);
        offset = span.end;
    }
    body.push_str(&local.body[offset..]);
    if additions.is_empty() {
        return Ok(body);
    }
    // 结构变更要求语法树原样往返。混合换行或无法保真表示时交由整文件选择，不能偷偷重排。
    let crlf = local.body.contains("\r\n");
    let newline = local.body.ends_with('\n');
    let normalized = body.replace("\r\n", "\n");
    ensure!(
        !crlf || !local.body.replace("\r\n", "").contains('\n'),
        "TOML 换行不统一。"
    );
    let mut doc: DocumentMut = normalized.parse()?;
    let next: DocumentMut = incoming.body.replace("\r\n", "\n").parse()?;
    ensure!(
        doc.to_string().trim_end_matches('\n') == normalized.trim_end_matches('\n'),
        "TOML 原文无法保真往返。"
    );
    // 新增项按作者文件中的位置依次加入，不因内部键表按名称排序而改变原有次序。
    additions.sort_by_key(|key| incoming.fields[*key].span.start);
    for key in additions {
        let (name, parent) = key.split_last().context("TOML 键为空。")?;
        let table = parent_table(&mut doc, parent)?;
        let mut source = next.as_table();
        for part in parent {
            source = source
                .get(part)
                .and_then(Item::as_table)
                .context("新版 TOML 节不存在。")?;
        }
        let item = source.get(name).context("新版 TOML 键不存在。")?.clone();
        ensure!(
            table.insert(name, item).is_none(),
            "新增 TOML 键与原文冲突。"
        );
    }
    let mut result = doc.to_string();
    if !newline && result.ends_with('\n') {
        result.pop();
    }
    if crlf {
        result = result.replace('\n', "\r\n");
    }
    Ok(result)
}
