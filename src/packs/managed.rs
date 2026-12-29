//! 实例模组管理。直接枚举磁盘上的 JAR，安装记录只有在文件名、摘要及来源编号均相符时才参与操作。
//! 启用、禁用、回收和更新都要重新校验扫描快照。真正的文件移动始终是最后一步，失败时还原安装记录。

pub(crate) mod labels;
pub(crate) mod history;
mod launch;
pub(crate) mod profiles;
// 启动诊断只公开文件名和摘要，不能由这份只读快照构造管理操作需要的 Item。
pub(crate) use launch::launch_inventory;
// 界面统一从 managed 引入展示类型，无需访问私有的归档读取模块。
pub use super::jarinfo::{EmbeddedMod, Environment};
use super::{Source, Target, files, install, jarinfo, modrinth, numeric_id, text};
use crate::{
    io,
    job::Job,
    library::{DirectoryId, identify_directory},
    mmc::Digest,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    path::{Path, PathBuf},
    sync::Arc,
};

/// file 是磁盘上的真实文件名，禁用时含 .disabled。未经过本机摘要核验的文件没有平台身份。
#[derive(Clone)]
pub struct Item {
    pub name: String,
    pub author: String,
    pub version: String,
    // 环境来源可直接用作悬浮说明。未知时不生成猜测性描述。
    pub environment: Environment,
    pub environment_source: String,
    // 路径从当前文件内部算起，快照复制只增加引用计数。扫描受限时仍保留已核实的组件。
    pub embedded: Arc<Vec<EmbeddedMod>>,
    pub embedded_incomplete: bool,
    // 扫描快照和可见行的纹理共享同一份预乘透明度像素，滚动列表时不再逐张复制。
    pub icon: Option<Arc<egui::ColorImage>>,
    pub file: String,
    pub enabled: bool,
    pub size: u64,
    pub source: Option<Source>,
    pub project: String,
    pub release: String,
    pub sha1: String,
    // 版本锁仅限制启动器替换，仍然允许玩家启停。每一次扫描都重算关系，避免沿用旧的依赖状态。
    pub locked: bool,
    pub issues: usize,
    pub relations: Arc<Vec<(bool, String)>>,
    pub(super) declarations: Arc<jarinfo::Declarations>,
    // 界面只复制轻量快照，不持有文件锁。任何写入都从这份私有快照重新构造并复核目标。
    snapshot: Arc<Snapshot>,
}

impl Item {
    // 只有加载器清单逐层引用、适用于当前客户端的组件才参与依赖检查。
    pub(super) fn embedded_providers(&self) -> impl Iterator<Item = &EmbeddedMod> {
        self.embedded.iter().filter(|entry| entry.provider)
    }

    /// 依赖保护以实际提供组件的外层 JAR 为单位。顶层别名同样有效，内嵌项只采信加载器声明的客户端组件。
    pub(super) fn providers(&self) -> impl Iterator<Item = (&str, &str)> {
        self.declarations
            .providers
            .iter()
            .map(|(id, version, _)| (id.as_str(), version.as_str()))
            .chain(
                self.embedded_providers()
                    .map(|entry| (entry.id.as_str(), entry.version.as_str())),
            )
    }

    // 已核验的全部来源都确认自动引入时，才允许将该文件列为疑似多余的前置。
    pub(super) fn automatic(&self)->bool {
        !self.snapshot.owners.is_empty() && self.snapshot.owners.iter().all(|o|o.automatic)
    }
}

struct Snapshot {
    instance: Arc<InstanceKey>,
    file: String,
    identity: files::Identity,
    // 增量复查必须包含曾经摘要不符的候选，否则安装记录补齐后仍可能沿用「本地文件」状态。
    candidates: Vec<Arc<Owner>>,
    owners: Vec<Arc<Owner>>,
}

#[derive(PartialEq, Eq)]
struct InstanceKey {
    path: PathBuf,
    directories: Vec<DirectoryId>,
    index: Value,
    pack: files::Identity,
}

/// 仅在扫描或提交期间持有目录句柄。Windows 上保护父目录，其他系统还会在写入前重新按路径核对编号。
struct Location {
    key: Arc<InstanceKey>,
    mods: PathBuf,
    _guards: Vec<File>,
}

// 目录保护由只读启动清单和完整管理扫描共用。只有管理操作还需要绑定组件文件及安装记录。
struct GuardedDirs {
    mods: Option<PathBuf>,
    ids: Vec<DirectoryId>,
    handles: Vec<File>,
}

fn guarded_dirs(root: &Path, target: &Target) -> Result<GuardedDirs> {
    let instances = crate::library::folders::parent(root, &target.path)?;
    ensure!(
        target
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(files::relative),
        "目标不属于此实例库。"
    );
    let game = target.game_dir();
    let mods = game.join("mods");
    // 一级一级检查父目录，不能通过联接、符号链接或云端占位目录间接进入其他实例。
    let mut checked = GuardedDirs {
        mods: None,
        ids: Vec::with_capacity(5),
        handles: Vec::with_capacity(5),
    };
    for path in [root, instances, &target.path, &game, &mods] {
        if path == game || path == mods {
            // 首次启动可能还没有游戏目录，原版实例也可能没有 mods。只读检查不创建目录。
            if !files::exists(path, true)? {
                return Ok(checked);
            }
        } else {
            files::check_dir(path)?;
        }
        let (guard, id) = identify_directory(path)?;
        checked.ids.push(id);
        checked.handles.push(guard);
    }
    checked.mods = Some(mods);
    Ok(checked)
}

fn locate(root: &Path, target: &Target) -> Result<Option<Location>> {
    let checked = guarded_dirs(root, target)?;
    let Some(mods) = checked.mods else {
        // 管理页仍要求游戏目录存在并核验组件，即使没有安装任何模组也不放宽目标验证。
        install::verify_target(root, target)?;
        return Ok(None);
    };
    let pack = files::identity(&target.path.join("mmc-pack.json"))?;
    let index = install::verify_target(root, target)?;
    Ok(Some(Location {
        key: Arc::new(InstanceKey {
            path: target.path.clone(),
            directories: checked.ids,
            index,
            pack,
        }),
        mods,
        _guards: checked.handles,
    }))
}

/// 命令面板只检索模组名和文件名，跳过摘要、依赖图和缩略图。实际操作重新按标准流程扫描。
pub(crate) fn search_titles(root: &Path, target: &Target, job: &Job) -> Result<Vec<(String,String,String)>> {
    let labels=labels::Book::read(root)?;
    let Some(location) = locate(root, target)? else { return Ok(Vec::new()); };
    let mut rows = Vec::new();
    for entry in fs::read_dir(&location.mods)? {
        job.check()?;
        let file = entry?;
        let Some(name) = file.file_name().to_str().map(str::to_owned) else { continue };
        let Some((base, _)) = jar_name(&name) else { continue };
        if !fs::symlink_metadata(file.path()).is_ok_and(|meta| files::ordinary(&meta, false)) { continue; }
        let info = jarinfo::title(&file.path(), &target.loader).unwrap_or_default();
        let title = if info.name.is_empty(){ &base[..base.len()-4] }else{ &info.name };
        let index = labels.make(title,&name,&info.author,&info.declarations);
        rows.push((index.title, name, index.search));
    }
    rows.sort_unstable();
    Ok(rows)
}

/// 只接收单个文件名。忽略扩展名大小写，主动改名时保留原始文件名及 .jar 的拼写。
pub(crate) fn jar_name(name: &str) -> Option<(&str, bool)> {
    if name.contains('/') || !files::relative(name) {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let base = if lower.ends_with(".jar.disabled") {
        &name[..name.len() - ".disabled".len()]
    } else if lower.ends_with(".jar") {
        name
    } else {
        return None;
    };
    (base.len() > 4).then_some((base, base == name))
}

const LOCKS: &str = "mod-locks.json";
type Locks = BTreeMap<String, String>;

/// 按实际 JAR 基名保存摘要，后缀改变无需重写。损坏的文件不能被误认为「没有锁」。
fn locks(instance: &Path) -> Result<Locks> {
    let path = instance.join(LOCKS);
    if !files::exists(&path, false)? {
        return Ok(Locks::new());
    }
    let values: Locks = serde_json::from_slice(&io::read_limited(&path, io::MAX_CONFIG)?)
        .context("模组版本锁格式错误，请检查 mod-locks.json。")?;
    for (key, digest) in &values {
        ensure!(
            jar_name(key).is_some_and(|(_, enabled)| enabled)
                && files::hash(digest, 40)? == *digest,
            "模组版本锁记录无效，请检查 mod-locks.json。"
        );
    }
    Ok(values)
}

/// 仅从实例当前真实目录返回文件名，外部写入的 JSON 不能指定要保护或操作的路径。
pub(crate) fn locked_files(instance: &Path) -> Result<Vec<String>> {
    files::check_dir(instance)?;
    let pins = locks(instance)?;
    let mods = instance
        .join(crate::mmc::pack::game_folder(instance)?)
        .join("mods");
    if pins.is_empty() || !files::exists(&mods, true)? {
        return Ok(Vec::new());
    }
    let mut protected = Vec::new();
    for entry in fs::read_dir(mods)? {
        let entry = entry?;
        if let Some(file) = entry.file_name().to_str()
            && let Some((base, _)) = jar_name(file)
            && pins.contains_key(base)
        {
            protected.push(file.to_owned());
        }
    }
    Ok(protected)
}

/// 先复核磁盘、来源及本次选择，再一次性发布锁表。不会改写 JAR 或安装来源。
pub(crate) fn toggle_lock(root: &Path, target: &Target, item: &Item, job: &Job) -> Result<()> {
    let _guard = checked(root, target, item, job)?;
    let (base, _) = jar_name(&item.file).context("模组名称无效。")?;
    let original = locks(&target.path)?;
    ensure!(
        original.contains_key(base) == item.locked,
        "版本锁已变化，请刷新后重试。"
    );
    let mut next = original.clone();
    if item.locked {
        next.remove(base);
    } else {
        next.insert(base.to_owned(), item.sha1.clone());
    }
    let document = serde_json::to_value(&next)?;
    check_location(root, target, &item.snapshot.instance)?;
    ensure!(locks(&target.path)? == original, "版本锁已由其他程序修改。");
    job.commit()?;
    io::write_json(&target.path.join(LOCKS), &document)
}

/// 更新、回收前再查一遍版本锁。迟到的更新任务不能绕过扫描完成后才设置的锁。
fn unlocked(target: &Target, item: &Item) -> Result<()> {
    let (base, _) = jar_name(&item.file).context("模组名称无效。")?;
    ensure!(
        !item.locked && !locks(&target.path)?.contains_key(base),
        "{} 已锁定，请先解锁。",
        item.file
    );
    Ok(())
}

/// 每个来源的文件名只来自启动器内置常量，清单中的字符串没有路径权限。
struct Document {
    path: PathBuf,
    original: Option<Vec<u8>>,
    data: Value,
}

#[derive(Clone, PartialEq, Eq)]
struct Owner {
    document: usize,
    source: Source,
    project: String,
    release: String,
    hash: String,
    size: Option<u64>,
    disabled: bool,
    automatic: bool,
    // 连同候选身份一起参与快照比较，平台补录环境后增量刷新也会重新识别。
    environment: Environment,
}

struct Records {
    documents: Vec<Document>,
    candidates: HashMap<String, Vec<Arc<Owner>>>,
}

impl Records {
    fn read(target: &Target, job: &Job) -> Result<Self> {
        let mut documents = Vec::new();
        let mut candidates = HashMap::<String, Vec<Arc<Owner>>>::new();
        // 同一份 JAR 可同时出现在两个来源的记录中。展示顺序固定，两边的有效绑定都要维护。
        for (source, file) in [
            (Source::Modrinth, "modrinth.json"),
            (Source::CurseForge, "curseforge.json"),
        ] {
            job.check()?;
            let path = target.path.join(file);
            let original = install::record(&path, job)?;
            let data: Value = match &original {
                Some(bytes) => serde_json::from_slice(bytes)
                    .with_context(|| format!("{file} 安装记录已损坏，未改动文件。"))?,
                None => Value::Object(Default::default()),
            };
            let entries = data
                .as_object()
                .with_context(|| format!("{file} 安装记录不是有效对象。"))?;
            for (project, row) in entries {
                job.check()?;
                // 不符合平台编号或摘要约定的旧行保持原状，不能因文件同名就让它认领本机文件。
                if let Some((base, owner)) = Self::candidate(documents.len(), source, project, row)
                {
                    candidates
                        .entry(base.to_owned())
                        .or_default()
                        .push(Arc::new(owner));
                }
            }
            documents.push(Document {
                path,
                original,
                data,
            });
        }
        Ok(Self {
            documents,
            candidates,
        })
    }

    fn candidate<'a>(
        document: usize,
        source: Source,
        project: &str,
        row: &'a Value,
    ) -> Option<(&'a str, Owner)> {
        let (base, active_name) = jar_name(text(&row["file"]))?;
        let disabled = match row.get("disabled") {
            Some(value) => value.as_bool()?,
            None => !active_name,
        };
        let size = match row.get("size") {
            Some(value) => Some(value.as_u64()?),
            None => None,
        };
        let (release, hash) = match source {
            Source::Modrinth => {
                let version = text(&row["versionId"]);
                let hash = text(&row["hash"]);
                if !modrinth::id(project)
                    || !modrinth::id(version)
                    || !matches!(hash.len(), 40 | 128)
                {
                    return None;
                }
                (version.to_owned(), files::hash(hash, hash.len()).ok()?)
            }
            Source::CurseForge => {
                let id: i32 = project.parse().ok()?;
                if id <= 0 || id.to_string() != project {
                    return None;
                }
                let release = numeric_id(&row["fileId"]).ok()?.to_string();
                (release, files::hash(text(&row["sha1"]), 40).ok()?)
            }
            _ => return None,
        };
        Some((
            base,
            Owner {
                document,
                source,
                project: project.to_owned(),
                release,
                hash,
                size,
                disabled,
                automatic: row["autoDependency"] == true,
                // 这里只暂存平台声明，必须等 identify 核对文件摘要后才允许展示。
                environment: if source == Source::Modrinth {
                    Environment::modrinth(row)
                } else {
                    Environment::Unknown
                },
            },
        ))
    }

    /// 允许玩家在启动器外改过禁用后缀，但两份文件都存在时只认记录明确指向的那一份。
    fn possible(&self, path: &Path) -> Result<Vec<Arc<Owner>>> {
        let file = path
            .file_name()
            .and_then(|n| n.to_str())
            .context("模组文件名无效。")?;
        let (base, enabled) = jar_name(file).context("不是独立的模组文件。")?;
        let Some(candidates) = self.candidates.get(base) else {
            return Ok(Vec::new());
        };
        let counterpart_absent = candidates.iter().any(|o| o.disabled == enabled) && {
            let other = if enabled {
                format!("{base}.disabled")
            } else {
                base.to_owned()
            };
            fs::symlink_metadata(path.with_file_name(other))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        };
        Ok(candidates
            .iter()
            .filter(|o| o.disabled != enabled || counterpart_absent)
            .cloned()
            .collect())
    }

    /// 同一趟读取计算更新查询所需的 SHA-1，以及安装记录要求的 SHA-512，避免反复读大型模组。
    fn identify(
        path: &Path,
        size: u64,
        candidates: &[Arc<Owner>],
        job: &Job,
    ) -> Result<(String, Vec<Arc<Owner>>)> {
        let mut sha1 = Digest::new(160)?;
        let mut strong = candidates
            .iter()
            .any(|owner| owner.hash.len() == 128)
            .then(|| Digest::new(512))
            .transpose()?;
        files::read(path, size, job, |block| {
            sha1.update(block);
            if let Some(sha512) = &mut strong {
                sha512.update(block);
            }
            Ok(())
        })?;
        let sha1 = sha1.finish();
        let strong = strong.map(Digest::finish);
        let mut owners = Vec::new();
        for owner in candidates {
            if size == 0
                || owner.size.is_some_and(|expected| expected != size)
                || (owner.hash != sha1 && Some(&owner.hash) != strong.as_ref())
            {
                continue;
            }
            owners.push(owner.clone());
        }
        Ok((sha1, owners))
    }

    /// 只要文档在本轮操作中发生过外部变化就终止，不能用旧的 JSON 覆盖其他项目刚写入的状态。
    fn check(&self, job: &Job) -> Result<()> {
        for document in &self.documents {
            ensure!(
                install::record(&document.path, job)? == document.original,
                "模组安装记录已改变，请刷新。"
            );
        }
        Ok(())
    }
}

/// 整合包更新仅用非别名的顶层 ID 辨认改名 JAR，不把文件名中的版本号当成项目 ID。
pub(crate) fn mod_ids(path: &Path, loader: &str) -> Vec<String> {
    // 文件改名只看顶层身份，既不解码图标，也不让内嵌模组认领外层文件。
    jarinfo::title(path, loader)
        .map(|desc| {
            desc.declarations
                .providers
                .into_iter()
                .filter_map(|(id, _, alias)| (!alias).then_some(id))
                .collect()
        })
        .unwrap_or_default()
}

/// 直接从声明建立正反两组必需依赖，冲突与可选依赖留在详细说明中。
pub(crate) fn neighbors(item: &Item, items: &[Item]) -> (Vec<String>, Vec<String>) {
    let required = |m: &Item| {
        m.declarations
            .rules
            .iter()
            .filter(|r| !r.conflict && !r.optional)
            .map(|r| r.id.clone())
            .collect::<std::collections::BTreeSet<_>>()
    };
    let outgoing = required(item);
    let incoming = items
        .iter()
        .filter(|other| other.enabled && other.file != item.file)
        .filter_map(|other| {
            let rules = required(other);
            // 将内嵌前置的反向依赖指向真正能被启停的外层文件，同一文件只显示一次。
            item.providers()
                .any(|(id, _)| rules.contains(id))
                .then(|| other.name.clone())
        })
        .collect();
    (incoming, outgoing.into_iter().collect())
}

/// 扫描 mods 第一层。目录、链接、其他扩展名和不可用的设备文件不会作为模组，更不会执行 JAR。
pub fn scan(root: &Path, target: &Target, job: &Job) -> Result<Vec<Item>> {
    rescan(root, target, &[], true, job)
}

/// 切换单个模组后的增量扫描。每次仍重新枚举目录并读取两份安装记录，只有同一实例中完全一致的
/// 文件和候选才可复用展示数据。手动刷新及真正的写操作始终重新计算摘要。
pub fn rescan(
    root: &Path,
    target: &Target,
    previous: &[Item],
    detect_conflicts: bool,
    job: &Job,
) -> Result<Vec<Item>> {
    job.check()?;
    let Some(mut location) = locate(root, target)? else {
        return Ok(Vec::new());
    };
    // 同批快照共用实例信息。一次核对后按引用身份匹配，避免为每个模组重复比较完整 MMC 索引。
    if let Some(first) = previous.first()
        && first.snapshot.instance == location.key
    {
        location.key = Arc::clone(&first.snapshot.instance);
    }
    let cached: HashMap<_, _> = previous
        .iter()
        .filter(|item| Arc::ptr_eq(&item.snapshot.instance, &location.key))
        .map(|item| (item.snapshot.file.as_str(), item))
        .collect();
    let records = Records::read(target, job)?;
    let mut names = Vec::new();
    for entry in fs::read_dir(&location.mods).context("无法打开实例模组目录。")? {
        job.check()?;
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if jar_name(&name).is_some() && entry.file_type()?.is_file() {
            names.push(name);
        }
    }
    let mut result = Vec::with_capacity(names.len());
    let total = names.len();
    for (index, file) in names.into_iter().enumerate() {
        job.check()?;
        job.progress("读取实例模组", index, total);
        let path = location.mods.join(&file);
        // 单个不可读文件或重解析点不能让其他可管理的模组消失，实际操作仍只允许经过验证的普通文件。
        let identity = match files::identity(&path) {
            Ok(id) => id,
            Err(error) => {
                eprintln!("跳过无法核验的模组 {file}，{error:#}");
                continue;
            }
        };
        let size = fs::symlink_metadata(&path)?.len();
        let candidates = records.possible(&path)?;
        if let Some(&last) = cached.get(file.as_str())
            && last.file == file && last.size == size
            // files::Identity 同时包含卷、物理文件编号、长度和最后修改时间。同名替换也要重新读 JAR。
            && last.snapshot.identity == identity && last.snapshot.candidates == candidates
        {
            result.push(last.clone());
            continue;
        }
        let (sha1, owners) = Records::identify(&path, size, &candidates, job)
            .with_context(|| format!("无法校验模组 {file}。"))?;
        let (base, enabled) = jar_name(&file).context("模组文件名已变化。")?;
        // 缺少标准模组清单、旧格式或损坏的 JAR 也可由玩家禁用或回收，不猜测版本号。
        let (mut info, icon) = jarinfo::read(&path, &target.loader, job)?.unwrap_or_default();
        // 本地安装记录只补充展示信息，不用平台的逻辑侧代替加载器的物理侧过滤依赖。
        // 同一文件若被多条记录认领，只有已核验且相互一致的来源才可补充。
        let mut sides = owners.iter().map(|owner| owner.environment)
            .filter(|side| *side != Environment::Unknown);
        if let Some(side) = sides.next()
            && sides.all(|other| other == side)
        {
            info.supplement_environment(side);
        }
        let mut name = info.name;
        if name.trim().is_empty() {
            name = base[..base.len() - 4].to_owned();
        }
        ensure!(
            files::identity(&path)? == identity,
            "模组 {file} 在扫描期间已变化，请刷新。"
        );
        let first = owners.first();
        result.push(Item {
            name,
            author: info.author,
            version: info.version,
            environment: info.environment,
            environment_source: info.environment_source,
            embedded: Arc::new(info.embedded),
            embedded_incomplete: info.embedded_incomplete,
            declarations: Arc::new(info.declarations),
            locked: false,
            issues: 0,
            relations: Arc::default(),
            // 后台完成颜色格式转换，转换后立即释放未预乘的原始缩略图。
            icon: icon.map(|image| {
                let size = [image.width() as usize, image.height() as usize];
                Arc::new(egui::ColorImage::from_rgba_unmultiplied(
                    size,
                    image.as_raw(),
                ))
            }),
            file: file.clone(),
            enabled,
            size,
            sha1,
            source: first.map(|owner| owner.source),
            project: first.map(|owner| owner.project.clone()).unwrap_or_default(),
            release: first.map(|owner| owner.release.clone()).unwrap_or_default(),
            snapshot: Arc::new(Snapshot {
                instance: location.key.clone(),
                file,
                identity,
                candidates,
                owners,
            }),
        });
    }
    // 防止安装任务或外部程序在耗时扫描中换入另一个实例、组件索引或来源记录。
    check_location(root, target, &location.key)?;
    records.check(job)?;
    // 关系和版本锁会受其他文件影响，复用 JAR 描述时也要更新这两项。
    let pins = locks(&target.path)?;
    jarinfo::analyse(&mut result, target, detect_conflicts, job)?;
    for item in &mut result {
        let (base, _) = jar_name(&item.file).context("模组名称无效。")?;
        item.locked = pins.contains_key(base);
        if pins.get(base).is_some_and(|hash| hash != &item.sha1) {
            item.issues += 1;
            Arc::make_mut(&mut item.relations).insert(
                0,
                (
                    true,
                    "文件内容与锁定版本不一致，请检查是否被外部替换。".into(),
                ),
            );
        }
    }
    result.sort_by_cached_key(|item| {
        (
            files::key(&item.name),
            files::key(&item.file),
            item.file.clone(),
        )
    });
    job.check()?;
    job.progress("读取实例模组", total, total);
    Ok(result)
}

fn check_location(root: &Path, target: &Target, expected: &InstanceKey) -> Result<()> {
    ensure!(
        locate(root, target)?.is_some_and(|current| current.key.as_ref() == expected),
        "实例目录或组件已改变，请重新打开模组列表。"
    );
    Ok(())
}

struct Checked {
    location: Location,
    records: Records,
    path: PathBuf,
}

/// 执行前复查同一份物理文件、摘要和所有有效的来源绑定。不能拿旧列表去覆盖同路径的新文件。
fn checked(root: &Path, target: &Target, item: &Item, job: &Job) -> Result<Checked> {
    job.check()?;
    let snapshot = &item.snapshot;
    let location = locate(root, target)?.context("模组目录已不存在。")?;
    ensure!(
        location.key == snapshot.instance
            && item.file == snapshot.file
            && jar_name(&item.file).is_some_and(|(_, enabled)| enabled == item.enabled),
        "实例或模组已变化，请刷新。"
    );
    let path = location.mods.join(&snapshot.file);
    ensure!(
        files::identity(&path)? == snapshot.identity,
        "模组文件已被替换，请刷新。"
    );
    let records = Records::read(target, job)?;
    let candidates = records.possible(&path)?;
    let (sha1, owners) = Records::identify(&path, item.size, &candidates, job)?;
    ensure!(
        sha1 == item.sha1 && files::identity(&path)? == snapshot.identity,
        "模组内容已改变，请刷新。"
    );
    let first = owners.first();
    ensure!(
        owners == snapshot.owners
            && item.source == first.map(|o| o.source)
            && item.project == first.map_or("", |o| o.project.as_str())
            && item.release == first.map_or("", |o| o.release.as_str()),
        "模组来源或发布记录已变化，请刷新。"
    );
    check_location(root, target, &location.key)?;
    records.check(job)?;
    job.check()?;
    Ok(Checked {
        location,
        records,
        path,
    })
}

/// 更新查询和发布都可以使用此入口。它只做校验，不提交任务，也不更改平台记录。
pub(super) fn verify(root: &Path, target: &Target, item: &Item, job: &Job) -> Result<PathBuf> {
    let checked = checked(root, target, item, job)?;
    unlocked(target, item)?;
    ensure!(
        item.snapshot.owners.len() <= 1,
        "多个安装记录指向同一份模组，无法确定应更新的项目。"
    );
    Ok(checked.path)
}

/// 使用系统的独占改名操作。不能把原始模组托付给会自动清理源文件的临时路径对象。
pub(crate) fn move_new(source: &Path, destination: &Path) -> Result<()> {
    for path in [source, destination] {
        files::check_dir(path.parent().context("模组目录无效。")?)?;
        ensure!(path.file_name().is_some(), "模组名称无效。");
    }
    ensure!(
        files::exists(source, false)? && !files::exists(destination, false)?,
        "原模组不存在或目标已被占用，未覆盖。"
    );
    #[cfg(windows)]
    let success = {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let wide = |path: &Path| -> Result<Vec<u16>> {
            let parent = fs::canonicalize(path.parent().context("模组目录无效。")?)?;
            let name = path.file_name().context("模组名称无效。")?;
            Ok(parent
                .join(name)
                .as_os_str()
                .encode_wide()
                .chain([0])
                .collect())
        };
        let from = wide(source)?;
        let to = wide(destination)?;
        // SAFETY: 两个路径都来自本机已验证目录及单个文件名，UTF-16 缓冲区包含尾零并覆盖本次调用。
        // 标志为 0，既不允许替换目标，也不允许跨卷复制再删除。
        unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) != 0 }
    };
    #[cfg(unix)]
    let success = {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let from = CString::new(source.as_os_str().as_bytes())?;
        let to = CString::new(destination.as_os_str().as_bytes())?;
        #[cfg(target_os = "linux")]
        // SAFETY: 真实绝对路径在调用中有效，RENAME_NOREPLACE 在内核中检查目标不存在。
        unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            ) == 0
        }
        #[cfg(target_os = "macos")]
        // SAFETY: CString 已排除内嵌零字节，RENAME_EXCL 拒绝覆盖既有文件。
        unsafe {
            libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) == 0
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            anyhow::bail!("当前平台不支持安全地切换模组状态。")
        }
    };
    if !success {
        return Err(std::io::Error::last_os_error())
            .context("无法改名，请检查文件占用或同名模组。");
    }
    Ok(())
}

/// 记录的原始字节和新文档先写入同盘独占目录。回退前核对新文件身份，不覆盖用户后来写入的内容。
struct Change {
    document: usize,
    backup: PathBuf,
    staged: PathBuf,
    identity: files::Identity,
}

fn prepare(
    records: &mut Records,
    updates: &[(&Item, Option<bool>)],
    staging: &Path,
    job: &Job,
) -> Result<Vec<Change>> {
    let mut changes = Vec::new();
    for (index, document) in records.documents.iter_mut().enumerate() {
        job.check()?;
        let entries = document
            .data
            .as_object_mut()
            .context("模组记录格式无效。")?;
        let mut changed = false;
        // 同一方案内所有启停先合并到内存，每个平台只暂存和替换一份完整文档。
        for &(item, enabled) in updates {
            let (base, _) = jar_name(&item.file).context("模组名称无效。")?;
            for owner in item.snapshot.owners.iter().filter(|o| o.document == index) {
                if let Some(enabled) = enabled {
                    // 安装记录保留标准 JAR 名，禁用状态单独保存。启用后恢复正常依赖解析所用的原始格式。
                    let row = entries
                        .get_mut(&owner.project)
                        .and_then(Value::as_object_mut)
                        .context("模组记录已消失。")?;
                    row.insert("file".into(), Value::String(base.to_owned()));
                    if enabled {
                        row.remove("disabled");
                    } else {
                        row.insert("disabled".into(), Value::Bool(true));
                    }
                } else {
                    // 只清理已通过文件摘要复核的项目，不尝试删除它的依赖或整合包中的其他文件。
                    entries.remove(&owner.project).context("模组记录已消失。")?;
                }
                changed = true;
            }
        }
        if !changed {
            continue;
        }
        let name = document.path.file_name().context("模组记录名称无效。")?;
        let backup = staging.join(name);
        let staged = staging.join(format!("next-{index}.json"));
        io::write_atomic(
            &backup,
            document.original.as_deref().context("缺少原安装记录。")?,
        )?;
        io::write_json(&staged, &document.data)?;
        let identity = files::identity(&staged)?;
        changes.push(Change {
            document: index,
            backup,
            staged,
            identity,
        });
    }
    Ok(changes)
}

/// 先准备并提交可回退的安装记录，最后一步才做不可覆盖的改名或调用系统回收站。
fn change(
    root: &Path,
    target: &Target,
    item: &Item,
    job: &Job,
    new_file: Option<&str>,
    operation: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let mut checked = checked(root, target, item, job)?;
    if new_file.is_none() {
        unlocked(target, item)?;
    }
    // 提交前先识别占用和大小写、Unicode 别名冲突，发生冲突时连安装记录也不改动。
    if let Some(name) = new_file {
        let key = files::key(name);
        for entry in fs::read_dir(&checked.location.mods)? {
            job.check()?;
            ensure!(
                entry?
                    .file_name()
                    .to_str()
                    .is_none_or(|file| files::key(file) != key),
                "目标文件 {name} 已存在，未覆盖。"
            );
        }
    }
    let enabled = new_file.map(|_| !item.enabled);
    let records = &mut checked.records;
    // 玩家手动放入的模组不需要创建任何平台记录或暂存目录。
    let staging = (!item.snapshot.owners.is_empty())
        .then(|| {
            tempfile::Builder::new()
                .prefix(".ko-mod-")
                .tempdir_in(&target.path)
        })
        .transpose()
        .context("无法准备模组记录，请检查实例目录写入权限。")?;
    let changes = match &staging {
        Some(dir) => prepare(records, &[(item, enabled)], dir.path(), job)?,
        None => Vec::new(),
    };
    check_location(root, target, &checked.location.key)?;
    records.check(job)?;
    ensure!(
        files::identity(&checked.path)? == item.snapshot.identity,
        "模组文件已改变，请刷新。"
    );
    // 启停只记摘要，回收还必须在操作前保留旧文件。
    let old = history::capture(root, target, item, job, new_file.is_none())?;
    // 只有确认所有前置条件后才关闭取消入口，避免执行了一半的文件操作被取消。
    job.commit()?;
    let mut applied = 0;
    let result: Result<()> = (|| {
        for change in &changes {
            let record = &records.documents[change.document];
            ensure!(
                install::record(&record.path, job)? == record.original
                    && files::identity(&change.staged)? == change.identity,
                "模组安装记录在提交期间已发生变化。"
            );
            fs::rename(&change.staged, &record.path).context("无法写入模组安装记录。")?;
            applied += 1;
        }
        // 再检查一次目录身份和原文件，避免用户在保存记录期间调整了 mods。
        check_location(root, target, &checked.location.key)?;
        ensure!(
            files::identity(&checked.path)? == item.snapshot.identity,
            "原模组已发生变化。"
        );
        operation(&checked.path)
    })();
    if let Err(error) = result {
        let mut failures = Vec::new();
        for change in changes[..applied].iter().rev() {
            let record = &records.documents[change.document];
            let restore = (|| -> Result<()> {
                // 必须仍是本轮发布的文档，且备份没有被动过，才可原子恢复。
                check_location(root, target, &checked.location.key)?;
                ensure!(
                    files::identity(&record.path)? == change.identity
                        && install::record(&change.backup, job)? == record.original,
                    "模组记录或备份已变化，已停止覆盖。"
                );
                fs::rename(&change.backup, &record.path)?;
                Ok(())
            })();
            if let Err(reason) = restore {
                failures.push(format!("{}，{reason:#}", record.path.display()));
            }
        }
        if !failures.is_empty()
            && let Some(dir) = staging
        {
            let recovery = dir.keep();
            return Err(error).context(format!(
                "未能完整恢复模组记录，备份保留于 {}。{}",
                recovery.display(),
                failures.join("。")
            ));
        }
        return Err(error);
    }
    let next = new_file.map(|name| {
        let mut v = old.clone();
        v.file = name.to_owned();
        v
    });
    let action = match enabled {
        Some(true) => "启用",
        Some(false) => "禁用",
        None => "回收",
    };
    history::record(root, &target.path, action, Some(old), next);
    Ok(())
}

/// 启用和禁用仅在原 mods 目录里改变后缀，不复制 JAR，不覆盖同名文件。
pub fn toggle(root: &Path, target: &Target, item: &Item, job: &Job) -> Result<()> {
    let (base, enabled) = jar_name(&item.file).context("模组名称无效。")?;
    let name = if enabled {
        format!("{base}.disabled")
    } else {
        base.to_owned()
    };
    ensure!(
        jar_name(&name).is_some(),
        "切换状态后的模组名称过长或无效。"
    );
    job.progress(
        if enabled {
            "正在禁用模组"
        } else {
            "正在启用模组"
        },
        0,
        0,
    );
    change(root, target, item, job, Some(&name), |source| {
        let destination = source.with_file_name(&name);
        // 文件名检测后仍可能有人写入，实际移动仍由系统原子地拒绝覆盖。
        move_new(source, &destination)
    })
}

/// 仅由确认窗口调用。系统不支持回收、权限不足或文件被占用时返回错误，绝不尝试永久删除。
pub fn remove(root: &Path, target: &Target, item: &Item, job: &Job) -> Result<()> {
    job.progress("正在核验并回收模组", 0, 0);
    change(root, target, item, job, None, io::recycle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 所有文件均为临时样本，以移动到本用例的另一目录来模拟回收，不执行 Java 或访问真实回收站。
    #[test]
    fn local_mod_changes_recheck_identity_and_restore_both_records() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let target = Target {
            game_folder: ".minecraft",
            path: root.join("instances").join("one"),
            mc: "1.21.1".into(),
            loader: String::new(),
            loader_version: String::new(),
        };
        let game = target.game_dir();
        fs::create_dir_all(&game)?;
        io::write_json(
            &target.path.join("mmc-pack.json"),
            &json!({
                "formatVersion":1, "components":[{"uid":"net.minecraft","version":target.mc}]
            }),
        )?;
        io::write_json(&target.path.join("version.json"), &json!({"id":target.mc}))?;
        let context = egui::Context::default();
        let job = || Job::new(&context, "临时模组");
        let list = || scan(root, &target, &job());
        let mods = game.join("mods");
        assert!(list()?.is_empty() && !mods.exists());
        // 缺少加载器、压缩包元数据时也能管理已有文件。忽略子目录与其他扩展名。
        fs::create_dir_all(mods.join("nested"))?;
        fs::write(mods.join("nested/skip.jar"), b"nested")?;
        fs::write(mods.join("skip.zip"), b"zip")?;
        let active = mods.join("mod.jar");
        let disabled = mods.join("mod.jar.disabled");
        fs::write(&active, b"abc")?;
        fs::write(mods.join("other.jar.disabled"), b"other")?;
        let sha1 = files::digest(&active, 3, 160, &job())?;
        let sha512 = files::digest(&active, 3, 512, &job())?;
        let mr = target.path.join("modrinth.json");
        let cf = target.path.join("curseforge.json");
        io::write_json(
            &mr,
            &json!({"projectA":{
                "file":"mod.jar","versionId":"versionA","size":3,"hash":sha512,"custom":42
            }}),
        )?;
        io::write_json(
            &cf,
            &json!({
                "12":{"file":"mod.jar","fileId":34,"sha1":sha1},
                "56":{"file":"other.jar","fileId":78,"sha1":sha1,"disabled":true}
            }),
        )?;
        let items = list()?;
        assert_eq!(items.len(), 2);
        let original = items.iter().find(|i| i.enabled).unwrap();
        let other = items.iter().find(|i| !i.enabled).unwrap();
        assert_eq!(original.source, Some(Source::Modrinth));
        assert!(other.source.is_none());
        // 多个来源不能各自替换同一 JAR，但本机状态切换必须同时维护所有匹配的记录。
        assert!(verify(root, &target, original, &job()).is_err());
        let check = job();
        verify(root, &target, other, &check)?;
        assert!(check.can_cancel());
        // 锁定本地禁用项后，即使调用方仍持有旧的未锁定列表也不能发起替换。
        toggle_lock(root, &target, other, &job())?;
        assert!(verify(root, &target, other, &job()).is_err());
        let locked = list()?
            .into_iter()
            .find(|item| item.file == other.file)
            .unwrap();
        assert!(locked.locked);
        toggle_lock(root, &target, &locked, &job())?;
        verify(root, &target, other, &job())?;
        toggle(root, &target, original, &job())?;
        assert!(!active.exists() && fs::read(&disabled)? == b"abc");
        let before_mr = io::read_json(&mr)?;
        let before_cf = io::read_json(&cf)?;
        assert_eq!(before_mr["projectA"]["file"], "mod.jar");
        assert_eq!(before_mr["projectA"]["disabled"], true);
        assert_eq!(before_cf["12"]["disabled"], true);
        // 增量刷新仅为同一实例中同名、同一文件且来源候选完全一致的项目复用快照。
        let refreshed = rescan(root, &target, &items, true, &job())?;
        let reused = refreshed.iter().find(|i| i.file == other.file).unwrap();
        assert!(Arc::ptr_eq(&reused.snapshot, &other.snapshot));
        let off = refreshed
            .into_iter()
            .find(|i| i.file == "mod.jar.disabled")
            .unwrap();
        assert!(!Arc::ptr_eq(&off.snapshot, &original.snapshot));
        // 启用目标已被占用，不能覆盖另外一个文件。回收被拒绝时，两个平台的记录都恢复原状。
        fs::write(&active, b"occupied")?;
        assert!(toggle(root, &target, &off, &job()).is_err());
        assert_eq!(fs::read(&active)?, b"occupied");
        fs::rename(&active, root.join("occupied"))?;
        assert!(
            change(root, &target, &off, &job(), None, |_| anyhow::bail!(
                "模拟回收失败"
            ))
            .is_err()
        );
        assert_eq!(io::read_json(&mr)?, before_mr);
        assert_eq!(io::read_json(&cf)?, before_cf);
        toggle(root, &target, &off, &job())?;
        assert!(io::read_json(&mr)?["projectA"].get("disabled").is_none());
        assert_eq!(io::read_json(&mr)?["projectA"]["custom"], 42);
        // 文件名和内容相同也不能复用旧快照。重新扫描后只清理摘要匹配的记录。
        fs::rename(&active, root.join("old"))?;
        fs::write(&active, b"abc")?;
        assert!(toggle(root, &target, original, &job()).is_err());
        let on = list()?.into_iter().find(|i| i.enabled).unwrap();
        change(root, &target, &on, &job(), None, |path| {
            fs::rename(path, root.join("mock-recycle"))?;
            Ok(())
        })?;
        assert!(io::read_json(&mr)?.get("projectA").is_none());
        assert!(io::read_json(&cf)?.get("12").is_none());
        assert_eq!(io::read_json(&cf)?["56"], before_cf["56"]);
        assert_eq!(fs::read(root.join("mock-recycle"))?, b"abc");
        // 即使 JAR 本身未变化，只要安装记录中的摘要已修正，就应重新核对来源。
        let mut reindexed = io::read_json(&cf)?;
        reindexed["56"]["sha1"] = json!(other.sha1);
        io::write_json(&cf, &reindexed)?;
        let fresh = rescan(root, &target, &items, true, &job())?;
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].source, Some(Source::CurseForge));
        assert!(!Arc::ptr_eq(&fresh[0].snapshot, &other.snapshot));
        Ok(())
    }
}
