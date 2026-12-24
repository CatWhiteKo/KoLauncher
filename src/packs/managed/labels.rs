//! 中文名只作为展示和搜索线索。模组身份、更新与依赖校验始终使用原有安装记录。
use super::*;
use pinyin::ToPinyin;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, sync::LazyLock};

/// 保留原词，同时索引无声调拼音和首字母，英文数字保持原样。
fn phonetic(s: &str) -> String {
    let mut all = String::new();
    let mut short = String::new();
    for c in s.chars() {
        if let Some(py) = c.to_pinyin() {
            all.push_str(py.plain());
            if let Some(head) = py.plain().chars().next() {
                short.push(head);
            }
        } else if c.is_alphanumeric() {
            all.push(c);
            short.push(c);
        }
    }
    format!("{s} {all} {short}").to_lowercase()
}
fn key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
struct Name {
    chinese: &'static str,
    tags: &'static str,
    search: String,
}
struct Table {
    rows: Vec<Name>,
    by_name: HashMap<String, usize>,
    online: HashMap<String, &'static str>,
}
/// 词表内同名词不强行选项目，线上始终由玩家在真实目录里确认。
static TABLE: LazyLock<Table> = LazyLock::new(|| {
    let mut table = Table {
        rows: Vec::new(),
        by_name: HashMap::new(),
        online: HashMap::new(),
    };
    for line in include_str!("names.tsv").lines() {
        let mut cols = line.split('\t');
        let (Some(english), Some(chinese), Some(tags)) = (cols.next(), cols.next(), cols.next())
        else {
            continue;
        };
        let ids = cols.next().unwrap_or("");
        let index = table.rows.len();
        table.by_name.insert(key(english), index);
        for id in ids.split(',').filter(|v| !v.is_empty()) {
            table.by_name.insert(key(id), index);
        }
        let mut search = format!("{} {}", english, ids).to_lowercase();
        for word in chinese.split_whitespace() {
            let expanded = phonetic(word);
            for term in expanded
                .split_whitespace()
                .filter(|t| !t.is_ascii() || t.len() >= 3)
            {
                table
                    .online
                    .entry(term.into())
                    .and_modify(|old| {
                        if *old != english {
                            *old = ""
                        }
                    })
                    .or_insert(english);
            }
            search.push(' ');
            search.push_str(&expanded);
        }
        for tag in tags.split_whitespace() {
            search.push_str(&format!(" @{tag}"));
        }
        table.rows.push(Name {
            chinese,
            tags,
            search,
        });
    }
    table
});
fn lookup(s: &str) -> Option<&'static Name> {
    let base = s.split(['[', '(']).next().unwrap_or(s);
    TABLE.by_name.get(&key(base)).map(|&i| &TABLE.rows[i])
}
pub(crate) fn online(term: &str) -> String {
    TABLE
        .online
        .get(&term.trim().to_lowercase())
        .copied()
        .filter(|v| !v.is_empty())
        .unwrap_or(term)
        .to_string()
}
pub(crate) fn display(name: &str) -> String {
    if !crate::locale::english()
        && let Some(row) = lookup(name)
    {
        return format!(
            "{}  ·  {name}",
            row.chinese.split_whitespace().next().unwrap_or(name)
        );
    }
    name.into()
}
pub(crate) fn matches(name: &str, query: &str) -> bool {
    lookup(name).is_some_and(|row| row.search.contains(query))
}

/// 使用声明的主 ID 跨版本共享个人备注，没声明时只绑定同名文件。备注从不作为请求参数。
#[derive(Default, Clone, Deserialize, Serialize, PartialEq)]
pub(crate) struct Note {
    pub alias: String,
    pub tags: String,
}
#[derive(Default)]
pub(crate) struct Book {
    rows: BTreeMap<String, Note>,
    original: Option<Vec<u8>>,
}
const FILE: &str = "mod-labels.json";
impl Book {
    pub fn read(root: &Path) -> Result<Self> {
        let path = crate::game::checked_path(root, FILE, false)?;
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let bytes = io::read_limited(&path, io::MAX_CONFIG)?;
        Ok(Self {
            rows: serde_json::from_slice(&bytes)?,
            original: Some(bytes),
        })
    }
    pub fn set(&mut self, root: &Path, id: &str, note: Note) -> Result<()> {
        // 防止另一个窗口修改备注后，旧草稿覆盖新文件。
        ensure!(
            Self::read(root)?.original == self.original,
            "模组别名已被外部修改，请刷新。"
        );
        let mut rows = self.rows.clone();
        if note.alias.trim().is_empty() && note.tags.trim().is_empty() {
            rows.remove(id);
        } else {
            rows.insert(id.into(), note);
        }
        let bytes = serde_json::to_vec(&rows)?;
        ensure!(bytes.len() as u64 <= io::MAX_CONFIG, "模组备注过大。");
        io::write_atomic(&crate::game::checked_path(root, FILE, false)?, &bytes)?;
        self.original = Some(bytes);
        self.rows = rows;
        Ok(())
    }
    pub fn index(&self, item: &Item) -> Index {
        self.make(&item.name, &item.file, &item.author, &item.declarations)
    }
    pub(super) fn make(
        &self,
        name: &str,
        file: &str,
        author: &str,
        decl: &jarinfo::Declarations,
    ) -> Index {
        let id = decl.providers.iter().find(|v| !v.2).map(|v| v.0.as_str());
        let identity = id
            .map(|s| format!("mod:{s}"))
            .unwrap_or_else(|| format!("file:{}", file.trim_end_matches(".disabled")));
        let note = self.rows.get(&identity).cloned().unwrap_or_default();
        let known = id.and_then(lookup).or_else(|| lookup(name));
        let mut tags = Vec::new();
        let mut search =
            format!("{} {} {} {}", name, file, author, phonetic(&note.alias)).to_lowercase();
        for (component, _, _) in &decl.providers {
            search.push(' ');
            search.push_str(component);
        }
        if let Some(row) = known {
            search.push(' ');
            search.push_str(&row.search);
            tags.extend(row.tags.split_whitespace().map(String::from));
        }
        for tag in note
            .tags
            .split([' ', ',', '，', '、'])
            .map(|s| s.trim_start_matches('@'))
            .filter(|s| !s.is_empty())
        {
            if !tags.iter().any(|v| v == tag) {
                tags.push(tag.to_owned());
            }
            search.push_str(&format!(" @{}", phonetic(tag)));
        }
        let label = if !note.alias.trim().is_empty() {
            note.alias.trim()
        } else if !crate::locale::english() {
            known
                .and_then(|v| v.chinese.split_whitespace().next())
                .unwrap_or("")
        } else {
            ""
        };
        let title = if label.is_empty() || label == name {
            name.into()
        } else {
            format!("{label}  ·  {name}")
        };
        Index {
            identity,
            note,
            title,
            search,
            tags,
        }
    }
}
pub(crate) struct Index {
    pub identity: String,
    pub note: Note,
    pub title: String,
    pub search: String,
    pub tags: Vec<String>,
}

/// 仅建议检查新安装时明确作为依赖引入的文件。保守保留禁用项、可选关系、别名和锁定项。
pub(crate) fn unused(items: &[Item], removed: &[Item]) -> HashSet<String> {
    let omit: HashSet<_> = removed.iter().map(|i| &i.file).collect();
    let kept = items.iter().filter(|i| !omit.contains(&i.file));
    let required: HashSet<_> = kept
        .clone()
        .flat_map(|i| &i.declarations.rules)
        .filter(|r| !r.conflict)
        .map(|r| &r.id)
        .collect();
    kept.filter(|i| {
        i.automatic()
            && !i.locked
            && !i.declarations.providers.is_empty()
            && !i
                .declarations
                .providers
                .iter()
                .any(|p| required.contains(&p.0))
    })
    .map(|i| i.file.clone())
    .collect()
}

#[test]
fn names_and_initials() {
    assert_eq!(online("jxdl"), "Create");
    assert_eq!(online("钠"), "Sodium");
    assert_eq!(online("钠拓展"), "Sodium Extra");
    assert!(matches("Create", "@机械"));
    assert_eq!(online("未知模组"), "未知模组");
}
