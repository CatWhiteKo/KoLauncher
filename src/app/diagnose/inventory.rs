//! 只记录实例上次启动时实际启用的 JAR。文件名和摘要仅用于显示差异，绝不从清单构造操作路径。
use super::text;
use crate::{game::Console, io, library::Instance, packs};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io::Read};

// None 表示本次未取得完整清单，不能把它当成用户停用了所有模组。
#[derive(Default)]
pub(in crate::app) struct Inventory(Option<BTreeMap<String, String>>);

#[derive(Serialize, Deserialize)]
struct Record {
    uuid: String,
    enabled: BTreeMap<String, String>,
}

impl Inventory {
    /// 复用启动检查已核验的摘要，避免再打开整套 JAR。启用与停用分别反映在活动集合的增减中。
    pub(in crate::app) fn from_items(items: &[packs::managed::Item]) -> Self {
        Self(Some(
            items
                .iter()
                .filter(|m| m.enabled)
                .map(|m| (m.file.clone(), m.sha1.clone()))
                .collect(),
        ))
    }

    /// 在实际启动后推进一次本地记录。同名实例被替换、导入副本或 UUID 改变均重新建立基线。
    pub(super) fn advance(
        self,
        item: &Instance,
        child: &crate::game::GameProcess<'_>,
    ) -> Result<Vec<String>> {
        let Some(enabled) = self.0 else {
            return Ok(vec![]);
        };
        let _guard = item.cover_guard()?;
        let path = item.path.join("last-run-mods.json");
        let current = Record {
            uuid: item.uuid.clone(),
            enabled,
        };
        let mut changes = Vec::new();
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                // 不覆盖其他用途的同名文件。读取和反序列化均受配置大小上限约束。
                ensure!(meta.len() <= io::MAX_CONFIG, "模组清单过大。");
                let mut bytes = Vec::new();
                packs::open_local(&path)?
                    .take(io::MAX_CONFIG + 1)
                    .read_to_end(&mut bytes)?;
                ensure!(bytes.len() as u64 <= io::MAX_CONFIG, "模组清单过大。");
                let last: Record = serde_json::from_slice(&bytes)?;
                if last.uuid == current.uuid {
                    if last.enabled == current.enabled {
                        return Ok(vec![]);
                    }
                    // 清单是本地可编辑文件，被篡改的文件名也必须经过过滤再交给界面。
                    let filtered = Console::default();
                    for (label, name) in current.changes(&last).take(16) {
                        if packs::safe_relative(name)
                            && !name.contains('/')
                            && name.to_ascii_lowercase().ends_with(".jar")
                        {
                            child.diagnostic_line(&filtered, &format!("{label}   {name}"));
                        }
                    }
                    changes.extend(
                        filtered
                            .lines()
                            .into_iter()
                            .map(|(_, _, line)| line.to_string()),
                    );
                }
            }
            // 空清单也是有效基线，确保下一轮首次启用模组能被准确识别。
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let bytes = serde_json::to_vec(&current)?;
        ensure!(bytes.len() as u64 <= io::MAX_CONFIG, "模组清单过大。");
        io::write_atomic(&path, &bytes)?;
        Ok(changes)
    }
}

impl Record {
    /// 先列出新增、启用或同名替换，再列出已移除或停用。文件名变更不能凭版本文字猜测为升级。
    fn changes<'a>(&'a self, last: &'a Record) -> impl Iterator<Item = (&'static str, &'a str)> {
        self.enabled
            .iter()
            .filter_map(|(name, digest)| {
                let label = match last.enabled.get(name) {
                    Some(old) if old == digest => return None,
                    Some(_) => text("已替换", "Replaced"),
                    None => text("新增或启用", "Added or enabled"),
                };
                Some((label, name.as_str()))
            })
            .chain(
                last.enabled
                    .keys()
                    .filter(|name| !self.enabled.contains_key(*name))
                    .map(|name| (text("移除或停用", "Removed or disabled"), name.as_str())),
            )
    }
}

#[cfg(test)]
#[test]
fn detects_active_jar_changes() {
    // 同名 JAR 的内容变化不能漏报，未变化的模组也不能出现在变更提示中。
    let record = |values: [(&str, &str); 3]| Record {
        uuid: "same".into(),
        enabled: values
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
    };
    let last = record([("keep.jar", "1"), ("old.jar", "2"), ("same.jar", "3")]);
    let now = record([("keep.jar", "1"), ("new.jar", "2"), ("same.jar", "4")]);
    assert_eq!(
        now.changes(&last).map(|(_, name)| name).collect::<Vec<_>>(),
        ["new.jar", "same.jar", "old.jar"]
    );
}
