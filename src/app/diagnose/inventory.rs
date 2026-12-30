//! 分开保存上次启动和最近正常退出的记录。连续崩溃只推进启动记录，不会冲掉可供排查的基线。
use super::text;
use crate::{
    game::{Console, GameProcess},
    io, java,
    library::{Instance, history},
    packs,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io::Read, path::Path};

// 未完成扫描和扫描到零个模组语义不同。前者不能覆盖任何一份清单。
#[derive(Default)]
pub(in crate::app) struct Inventory(Option<BTreeMap<String, String>>);

#[derive(Serialize, Deserialize)]
struct Record {
    uuid: String,
    enabled: BTreeMap<String, String>,
}

// 仅存可比较的版本信息和数值。绝不记录 Java 路径、自由填写的 JVM 参数、账号或服务器地址。
#[derive(Serialize, Deserialize)]
pub(super) struct Session {
    mods: Record,
    game: String,
    loader: String,
    java: String,
    heap_mib: Option<u32>,
    // 即使配置完全相同，每次正常退出也有不同标识，用于准确匹配那一次自动快照。
    run_id: String,
    #[serde(skip)]
    previous: Option<Record>,
}

#[derive(Default)]
pub(super) struct Comparison {
    pub changes: Vec<String>,
    pub mods_changed: bool,
    pub stable: Option<history::StableRun>,
    pub test: Option<history::StableTest>,
}

// 限制文件类型与实际读取长度，无法解析的同名文件一律保留，不拿空清单覆盖。
fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<(T, Vec<u8>)>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(meta) => ensure!(meta.len() <= io::MAX_CONFIG, "诊断清单过大。"),
    }
    let mut bytes = Vec::new();
    packs::open_local(path)?
        .take(io::MAX_CONFIG + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= io::MAX_CONFIG, "诊断清单过大。");
    Ok(Some((serde_json::from_slice(&bytes)?, bytes)))
}

fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() as u64 <= io::MAX_CONFIG, "诊断清单过大。");
    io::write_atomic(path, &bytes)
}

/// 正常退出基线和异常退出历史必须读取同一项实际生效的最大堆，不保留其他 JVM 参数。
pub(super) fn heap_limit(jvm: &[String]) -> Option<u32> {
    jvm.iter()
        .rev()
        .find_map(|arg| arg.strip_prefix("-Xmx")?.strip_suffix('M')?.parse().ok())
}

impl Inventory {
    /// 启动只需要启用文件的 SHA-1。明确查无模组才记录空表，失败或取消由启动流程单独处理。
    pub(in crate::app) fn for_launch(
        root: &Path,
        item: &Instance,
        job: &crate::job::Job,
    ) -> Result<Self> {
        let enabled = packs::managed::launch_inventory(root, item, job)?;
        Ok(Self(Some(enabled)))
    }

    /// 固定本次实际启动的组件，游玩期间改过的设置不能算到这次游戏上。
    pub(super) fn session(
        self,
        item: &Instance,
        java: &java::Runtime,
        jvm: &[String],
    ) -> Option<Session> {
        let mut loader = format!("{} {}", item.loader, item.loader_version)
            .trim()
            .to_owned();
        if let Some(extra) = &item.extra_lite {
            loader.push_str(&format!(" + LiteLoader {extra}"));
        }
        // 只取启动器已生成的最大堆数值，保留最后一个有效值。
        let heap_mib = heap_limit(jvm);
        Some(Session {
            mods: Record {
                uuid: item.uuid.clone(),
                enabled: self.0?,
            },
            game: item.version.clone(),
            loader,
            java: java.version.clone(),
            heap_mib,
            run_id: uuid::Uuid::new_v4().simple().to_string(),
            previous: None,
        })
    }
}

impl Session {
    /// 崩溃后才对已有摘要做一次顺序聚合；不读第二遍 JAR，不在历史索引里留下模组文件名。
    pub(super) fn mod_summary(&self) -> (usize, String) {
        let mut digest = Sha256::new();
        for (name, hash) in &self.mods.enabled {
            digest.update((name.len() as u64).to_le_bytes());
            digest.update(name.as_bytes());
            digest.update(hash.as_bytes());
        }
        (self.mods.enabled.len(), hex::encode(digest.finalize()))
    }

    /// 启动记录仅在还没有正常退出记录时作为对照。相同清单不重复写盘。
    pub(super) fn started(&mut self, item: &Instance) -> Result<()> {
        let _guard = item.cover_guard()?;
        let path = item.path.join("last-run-mods.json");
        self.previous = read::<Record>(&path)?
            .map(|(record, _)| record)
            .filter(|record| record.uuid == self.mods.uuid);
        if self
            .previous
            .as_ref()
            .is_some_and(|record| record.enabled == self.mods.enabled)
        {
            return Ok(());
        }
        save(&path, &self.mods)
    }

    /// 正常退出后才提交，退出备份会连同本记录一起校验和保存。
    pub(super) fn success(&self, item: &Instance) -> Result<()> {
        let _guard = item.cover_guard()?;
        let path = item.path.join(history::GOOD_RUN);
        read::<Self>(&path)?;
        save(&path, self)
    }

    pub(super) fn compare(self, item: &Instance, child: &GameProcess<'_>) -> Comparison {
        // 只在崩溃后读取正常退出记录，损坏或缺失时仍可展示与上次启动的差异。
        let stable = item
            .cover_guard()
            .and_then(|_guard| read::<Self>(&item.path.join(history::GOOD_RUN)))
            .unwrap_or_else(|e| {
                eprintln!("读取正常退出记录失败，{e:#}");
                None
            })
            .filter(|(session, _)| session.mods.uuid == self.mods.uuid);
        let mut result = Comparison::default();
        let filtered = Console::default();
        let reference = if let Some((session, bytes)) = stable {
            // 报告持有当时读到的正常记录，打开恢复页时不能改用其他轮次的模组组合。
            result.stable = Some(history::StableRun {
                digest: hex::encode(Sha256::digest(bytes)),
                enabled: session.mods.enabled.clone(),
            });
            // 配置同样来自本地可编辑文件。进入 UI 前限制长度、移除控制符并沿用控制台脱敏。
            let difference = |name: &str, old: &str, now: &str| {
                if old != now {
                    let display = |v: &str| {
                        if v.is_empty() {
                            "—".to_string()
                        } else {
                            v.chars().filter(|c| !c.is_control()).take(80).collect()
                        }
                    };
                    child.diagnostic_line(
                        &filtered,
                        &format!("{name}   {} → {}", display(old), display(now)),
                    );
                }
            };
            difference("Minecraft", &session.game, &self.game);
            difference(text("加载器", "Loader"), &session.loader, &self.loader);
            difference("Java", &session.java, &self.java);
            let heap = |value: Option<u32>| value.map(|m| format!("{m} MiB")).unwrap_or_default();
            difference(
                text("最大堆", "Heap cap"),
                &heap(session.heap_mib),
                &heap(self.heap_mib),
            );
            // 只在版本与加载器未改变时提供精简副本。缺失和替换过的旧文件只能从快照恢复。
            if self.game == session.game && self.loader == session.loader {
                result.test = history::StableTest::new(&session.mods.enabled, &self.mods.enabled);
            }
            session.mods
        } else if let Some(last) = self.previous {
            last
        } else {
            return result;
        };
        // 只有环境变化时，不把没有明确错误特征的崩溃引导到模组管理。
        result.mods_changed = self.mods.enabled != reference.enabled;
        // 只显示受约束的文件名，超出首批变化时告知实际剩余数量。
        let mut changes = self.mods.changes(&reference).filter(|(_, name)| {
            packs::safe_relative(name)
                && !name.contains('/')
                && name.to_ascii_lowercase().ends_with(".jar")
        });
        for (label, name) in changes.by_ref().take(16) {
            child.diagnostic_line(&filtered, &format!("{label}   {name}"));
        }
        result.changes = filtered
            .lines()
            .into_iter()
            .map(|(_, _, line)| line.to_string())
            .collect();
        let more = changes.count();
        if more > 0 {
            result.changes.push(format!(
                "+ {more}   {}",
                text("其他模组变化", "other mod changes")
            ));
        }
        result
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

#[cfg(test)]
#[test]
fn launch_inventory_tracks_enabled_jars() -> Result<()> {
    use crate::{job::Job, library};
    use anyhow::Context;

    // 只在临时实例库内构造样本。首次运行没有游戏目录或 mods 时，必须是已完成的空清单。
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let path = root.join("instances/launch");
    let game = path.join(".minecraft");
    fs::create_dir_all(&game)?;
    let item = library::stage_mmc(
        &path,
        "launch",
        &library::component_index("1.20.1", "", "")?,
    )?;
    let job = Job::new(&egui::Context::default(), "启动诊断");
    let inventory = || {
        Inventory::for_launch(&root, &item, &job)?
            .0
            .context("未完成扫描")
    };
    let parked = path.join("parked");
    fs::rename(&game, &parked)?;
    assert!(inventory()?.is_empty() && !game.exists());
    fs::rename(&parked, &game)?;
    let mods = game.join("mods");
    assert!(inventory()?.is_empty() && !mods.exists());

    // 类型冲突不能被当成零模组。来源记录损坏则与本次只读诊断无关，也不需要有效 ZIP。
    fs::write(&mods, b"not a directory")?;
    assert!(inventory().is_err());
    fs::rename(&mods, path.join("not-mods"))?;
    fs::create_dir_all(mods.join("nested"))?;
    fs::write(path.join("modrinth.json"), b"not json")?;
    fs::write(mods.join("nested/skip.jar"), b"nested")?;
    fs::write(mods.join("skip.jar.disabled"), b"disabled")?;
    let active = mods.join("active.JAR");
    fs::write(&active, b"abc")?;
    let expected = |bytes: &[u8]| {
        BTreeMap::from([(
            "active.JAR".to_owned(),
            hex::encode(sha1::Sha1::digest(bytes)),
        )])
    };
    assert_eq!(inventory()?, expected(b"abc"));
    assert_eq!(inventory()?, expected(b"abc"));

    // 同名等长替换并还原原修改时间，随后禁用、重新启用和移走，不能沿用旧摘要或旧集合。
    let modified = active.metadata()?.modified()?;
    fs::rename(&active, path.join("previous"))?;
    fs::write(&active, b"xyz")?;
    fs::File::options()
        .write(true)
        .open(&active)?
        .set_modified(modified)?;
    assert_eq!(inventory()?, expected(b"xyz"));
    let disabled = mods.join("active.JAR.disabled");
    fs::rename(&active, &disabled)?;
    assert!(inventory()?.is_empty());
    fs::rename(&disabled, &active)?;
    assert_eq!(inventory()?, expected(b"xyz"));
    fs::rename(&active, path.join("removed"))?;
    assert!(inventory()?.is_empty());
    job.cancel();
    assert!(inventory().is_err());
    Ok(())
}
