//! 只读启用的顶层模组。既不解码图标也不进入配置、世界、账号、聊天或其它私有目录。
use super::*;
use crate::{
    library::identify_directory,
    mmc::Digest,
    packs::{install, jarinfo},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::PathBuf,
    sync::Arc,
};

pub(super) struct Local {
    pub module: Module,
    pub file: String,
    pub identity: files::Identity,
}

type List = BTreeMap<String, (u64, files::Identity)>;

fn listing(folder: &Path, job: &Job) -> Result<List> {
    let mut rows = BTreeMap::new();
    let mut total = 0;
    // 无法核实的 JAR 使整个快照变成未知，而不是从列表中悄悄漏掉一个可能必需的组件。
    for (index, entry) in fs::read_dir(folder)?.enumerate() {
        job.check()?;
        ensure!(index < 16_384, "模组目录条目过多。");
        let entry = entry?;
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
        {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .context("无法读取模组文件名。")?;
        ensure!(
            managed::jar_name(name).is_some_and(|(_, enabled)| enabled),
            "无法安全识别模组。"
        );
        let size = fs::symlink_metadata(&path)?.len();
        ensure!(
            rows.len() < MAX_MODS
                && (1..=files::MAX_FILE).contains(&size)
                && total <= files::MAX_TOTAL - size,
            "模组清单过大。"
        );
        total += size;
        ensure!(
            rows.insert(name.to_owned(), (size, files::identity(&path)?))
                .is_none(),
            "模组目录在扫描期间发生变化。"
        );
    }
    Ok(rows)
}

/// 来源记录只作查询提示。项目编号、文件编号、长度与摘要最终由访客独立向平台确认。
#[derive(Default)]
struct Hints {
    entries: BTreeMap<String, (Reference, managed::Environment)>,
}

impl Hints {
    fn read(path: &Path, job: &Job) -> Result<Self> {
        let mut hints = Self::default();
        for (filename, curse) in [("modrinth.json", false), ("curseforge.json", true)] {
            let Some(raw) = install::record(&path.join(filename), job)? else {
                continue;
            };
            let data: Value = serde_json::from_slice(&raw)?;
            for (project, value) in data.as_object().context("无法读取模组来源。")? {
                job.check()?;
                if value["disabled"] == true {
                    continue;
                }
                let (origin, hash, side) = if curse {
                    let (Ok(project), Some(file)) =
                        (project.parse::<u64>(), value["fileId"].as_u64())
                    else {
                        continue;
                    };
                    if project == 0
                        || file == 0
                        || project > i32::MAX as u64
                        || file > i32::MAX as u64
                    {
                        continue;
                    }
                    (
                        Reference::CurseForge { project, file },
                        &value["sha1"],
                        managed::Environment::Unknown,
                    )
                } else {
                    let Some(release) = value["versionId"].as_str() else {
                        continue;
                    };
                    if !modrinth::id(project) || !modrinth::id(release) {
                        continue;
                    }
                    (
                        Reference::Modrinth {
                            project: project.clone(),
                            release: release.to_owned(),
                        },
                        &value["hash"],
                        managed::Environment::modrinth(value),
                    )
                };
                // 本机文件可重命名，只按真实内容摘要关联来源。没有摘要的记录不能决定运行侧。
                if let Some(hash) = hash.as_str().filter(|text| matches!(text.len(), 40 | 128)) {
                    hints
                        .entries
                        .entry(hash.to_ascii_lowercase())
                        .or_insert((origin, side));
                }
            }
        }
        Ok(hints)
    }
}

fn clean(value: String) -> String {
    if displayable(&value) {
        value
    } else {
        String::new()
    }
}

fn read_folder(game: &Path, loader: &str, hints: Hints, job: &Job) -> Result<Vec<Local>> {
    // 原版忽略目录中遗留的 JAR；尚未准备游戏目录的实例也可以参与版本匹配。
    if loader.is_empty() || !files::exists(game, true)? {
        return Ok(Vec::new());
    }
    let (_game, game_id) = identify_directory(game)?;
    let folder = game.join("mods");
    if !files::exists(&folder, true)? {
        return Ok(Vec::new());
    }
    let (_mods, mods_id) = identify_directory(&folder)?;
    let entries = listing(&folder, job)?;
    let mut result = Vec::with_capacity(entries.len());
    for (index, (file, (size, identity))) in entries.iter().enumerate() {
        job.progress(
            t("核对联机模组", "Checking room mods"),
            index,
            entries.len(),
        );
        let path = folder.join(file);
        // 同一次分块读取计算两份摘要。SHA-1 用来关联原平台，精确复用和手选补齐还要核验 SHA-512。
        let mut short = Digest::new(160)?;
        let mut strong = Digest::new(512)?;
        files::read(&path, *size, job, |block| {
            short.update(block);
            strong.update(block);
            Ok(())
        })?;
        let sha1 = short.finish();
        let sha512 = strong.finish();
        let mut info = jarinfo::title(&path, loader).unwrap_or_default();
        let hint = hints
            .entries
            .get(&sha512)
            .or_else(|| hints.entries.get(&sha1));
        if let Some((_, side)) = hint.filter(|(_, side)| *side != managed::Environment::Unknown) {
            info.supplement_environment(*side);
        }
        let id = info
            .declarations
            .providers
            .iter()
            .find(|(_, _, alias)| !*alias)
            .map(|(id, _, _)| id.clone())
            .unwrap_or_default();
        result.push(Local {
            file: file.clone(),
            identity: identity.clone(),
            module: Module {
                id: clean(id),
                name: clean(info.name),
                version: clean(info.version),
                size: *size,
                sha1,
                sha512,
                side: info.environment.into(),
                origin: hint.map(|(reference, _)| reference.clone()),
            },
        });
    }
    // 跨文件扫描结束时再查目录身份、文件编号和修改时间，不能混合两轮启用状态。
    ensure!(
        identify_directory(game)?.1 == game_id
            && identify_directory(&folder)?.1 == mods_id
            && listing(&folder, job)? == entries,
        "模组目录已变化，请重新检查。"
    );
    Ok(result)
}

pub(super) fn read_instance(root: &Path, item: &Instance, job: &Job) -> Result<Vec<Local>> {
    job.check()?;
    let _guard = item.cover_guard()?;
    item.check_repair_target(root)?;
    ensure!(
        item.extra_lite.is_none(),
        "联机清单无法完整表示多加载器实例。"
    );
    let hints = if item.loader.is_empty() {
        Hints::default()
    } else {
        Hints::read(&item.path, job)?
    };
    let rows = read_folder(&item.game_dir(), &item.loader, hints, job)?;
    item.check_repair_target(root)?;
    job.check()?;
    Ok(rows)
}

pub(super) fn read_server(root: &Path, loader: &str, job: &Job) -> Result<Vec<Module>> {
    Ok(read_folder(root, loader, Hints::default(), job)?
        .into_iter()
        .map(|row| row.module)
        .collect())
}

/// 跨阶段只保留本机既有文件的位置与身份。实际复制时重新锁定原实例并校验摘要，不保留可写句柄。
#[derive(Clone)]
pub(super) struct Reuse {
    pub item: Arc<Instance>,
    pub file: String,
    pub identity: files::Identity,
}

impl Reuse {
    pub fn source(&self, root: &Path) -> Result<PathBuf> {
        self.item.check_repair_target(root)?;
        let folder = self.item.game_dir().join("mods");
        files::check_dir(&folder)?;
        let path = folder.join(&self.file);
        ensure!(
            files::identity(&path)? == self.identity,
            "本机模组已变化，请重新匹配。"
        );
        Ok(path)
    }
}

/// 比较时只看启用项；真正补齐还可以复用其它空闲实例中的同文件，包括已禁用的副本。
pub(super) fn reuse<'a>(
    root: &Path,
    available: &[Instance],
    needed: impl Iterator<Item = &'a Module>,
    copies: &mut HashMap<String, Reuse>,
    job: &Job,
) -> Result<()> {
    let mut sizes = HashMap::<u64, HashSet<&str>>::new();
    for entry in needed {
        if !copies.contains_key(&entry.sha512) {
            sizes.entry(entry.size).or_default().insert(&entry.sha512);
        }
    }
    // 限制额外目录枚举和候选摘要的工作量。未找到本机副本不会降低远端文件核验标准。
    let mut remaining = files::MAX_TOTAL;
    let mut entries = 32_768usize;
    for item in available.iter().take(128) {
        job.check()?;
        if sizes.is_empty() || entries == 0 {
            break;
        }
        if item.loader.is_empty() || item.sleeping() {
            continue;
        }
        let Ok(_instance) = item.cover_guard() else {
            continue;
        };
        if item.check_repair_target(root).is_err() {
            continue;
        }
        let game = item.game_dir();
        let Ok(_game) = identify_directory(&game) else {
            continue;
        };
        let folder = game.join("mods");
        let Ok(_mods) = identify_directory(&folder) else {
            continue;
        };
        let Ok(files) = fs::read_dir(&folder) else {
            continue;
        };
        let item = Arc::new(item.clone());
        for candidate in files {
            job.check()?;
            if sizes.is_empty() || entries == 0 {
                break;
            }
            entries -= 1;
            let Ok(candidate) = candidate else { continue };
            let Ok(file) = candidate.file_name().into_string() else {
                continue;
            };
            if managed::jar_name(&file).is_none() {
                continue;
            }
            let path = folder.join(&file);
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let size = meta.len();
            if !files::ordinary(&meta, false) || size > remaining || !sizes.contains_key(&size) {
                continue;
            }
            remaining -= size;
            let Ok(identity) = files::identity(&path) else {
                continue;
            };
            let Ok(hash) = files::digest(&path, size, 512, job) else {
                job.check()?;
                continue;
            };
            let Some(hashes) = sizes.get_mut(&size) else {
                continue;
            };
            if hashes.remove(hash.as_str()) {
                if hashes.is_empty() {
                    sizes.remove(&size);
                }
                copies.insert(
                    hash,
                    Reuse {
                        item: item.clone(),
                        file,
                        identity,
                    },
                );
            }
        }
    }
    job.check()
}
