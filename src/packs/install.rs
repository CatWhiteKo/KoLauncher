//! 统一安装、校验及发布。新包只写本次独占的暂存目录；旧实例在提交前不接受任何内容写入。

use super::{
    Artifact, Content, Kind, Manual, Options, Origin, Payload, Plan, Profile, Source, Target,
    archive::{Archive, Paths},
    curse, files, managed, modrinth_media, modrinth_mod, network, transfer,
};
use crate::{
    game, io,
    job::{FileAction, Job},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tempfile::{Builder, TempDir, TempPath};

// 媒体 ZIP 与模组 JAR 使用不同的文件名和启用规则。分开记录，避免模组冲突分析误读资源包记录。
const MODRINTH_MEDIA: &str = "modrinth-media.json";
mod media_update;
pub(crate) use media_update::update_media;

/// 在安装原版之前锁定所有游戏内路径。相同目录的拼写、文件与目录冲突也一起检查。
pub(super) fn validate(content: &Content) -> Result<()> {
    ensure!(
        content.files.len() <= 20_000
            && content.overlays.len() <= 32
            && !(content.files.is_empty() && content.overlays.is_empty()),
        "整合包文件数量无效。"
    );
    let mut paths = Paths::default();
    let mut total = 0;
    let mut digests = HashMap::new();
    for (index, item) in content.files.iter().enumerate() {
        ensure!(files::game_path(&item.path), "整合包包含不安全的文件路径。");
        paths.add(&item.path, false, 0, index)?;
    }
    for overlay in &content.overlays {
        // 本地覆盖包由文件选择器绑定，只允许目录下的单个原始文件，禁止从清单传入子路径。
        let archive = &overlay.archive;
        let valid_origin = match &archive.origin {
            Origin::Remote(_) => true,
            Origin::Local(_) => files::relative(&archive.path) && !archive.path.contains('/'),
            Origin::Curse(_) => false,
        };
        ensure!(
            !overlay.prefixes.is_empty() && valid_origin,
            "整合包覆盖层缺少有效来源。"
        );
    }
    for item in content
        .files
        .iter()
        .chain(content.overlays.iter().map(|overlay| &overlay.archive))
    {
        files::bits(&item.hash)?;
        ensure!(
            item.size <= files::MAX_FILE && total <= files::MAX_TOTAL - item.size,
            "单个文件超过 2 GiB 或整合包超过 24 GiB。"
        );
        total += item.size;
        ensure!(
            digests
                .insert(&item.hash, item.size)
                .is_none_or(|previous| previous == item.size),
            "相同摘要对应的文件大小不一致。"
        );
        match &item.origin {
            Origin::Curse(file) => {
                ensure!(
                    file.size == item.size && (item.hash.len() != 40 || item.hash == file.sha1),
                    "FTB 文件身份与 CurseForge 引用不一致。"
                );
            }
            Origin::Local(root) => {
                ensure!(
                    root.is_absolute() && item.hash.len() == 64,
                    "本地整合包的源目录或校验值无效。"
                );
            }
            Origin::Remote(urls) => ensure!(!urls.is_empty(), "整合包缺少有效的下载地址。"),
        }
    }
    Ok(())
}

struct Installer<'a> {
    root: &'a Path,
    stage: &'a Path,
    game: &'a Path,
    plan: &'a Plan,
    options: &'a Options,
    // 仅已准备的现有实例提供运行清单。新整合包和首启前的内容操作只依赖 MMC 组件。
    vanilla: Option<&'a Value>,
    java: Option<&'a crate::java::Runtime>,
    prompt: &'a dyn Fn(Manual),
    job: &'a Job,
    replacement: Option<Replacement<'a>>,
}

/// 只有从模组管理页明确发起的更新拥有这一份替换许可。依赖项和普通下载不能借用它。
struct Replacement<'a> {
    item: &'a managed::Item,
    // 只有人工选择的旧发布需要全实例预检，批量升级不能对每个模组重扫整包。
    downgrade: bool,
    old: String,
    next: String,
}

impl Replacement<'_> {
    fn verify(&self, root: &Path, target: &Target, job: &Job) -> Result<PathBuf> {
        // 复查扫描时记录的磁盘文件身份、安装记录和摘要。即使同名替换也必须让玩家重新选择。
        let path = managed::verify(root, target, self.item, job)?;
        ensure!(
            path == target.game_dir().join(&self.old),
            "原模组路径发生了变化，请重新检查更新。"
        );
        Ok(path)
    }
}

/// 当前批次只新增缺失内容，已存在而被复用的条目也要在用户补齐其他文件之后重新确认。
#[derive(Default)]
struct Resources {
    // 用事务中明确记录的写入意图决定是否发布，不能由暂存文件是否仍存在决定。
    publish_record: bool,
    pending: Vec<(String, u64, String)>,
    reused: Vec<(String, u64, String)>,
    absent: Vec<String>,
}

impl Resources {
    /// 待安装与已复用的模组都只能有一个启用状态。普通下载不允许悄悄启用另一份同名 JAR。
    fn protect_mods(
        &mut self,
        game: &Path,
        replacement: Option<&Replacement<'_>>,
        job: &Job,
    ) -> Result<()> {
        if let Some(update) = replacement {
            // 新主文件一律从已校验的暂存区写入，任何依赖都不能占用即将移走的原文件。
            ensure!(
                self.pending.iter().any(|(name, _, _)| name == &update.next)
                    && self.pending.iter().all(|(name, _, _)| name == &update.next
                        || files::key(name) != files::key(&update.old))
                    && self
                        .reused
                        .iter()
                        .all(|(name, _, _)| files::key(name) != files::key(&update.old)),
                "更新清单没有唯一的新主文件，或依赖与原模组重名。"
            );
            self.absent.push(other_state(&update.old));
        }
        let mut planned = HashSet::new();
        for (name, _, _) in self.pending.iter().chain(&self.reused) {
            if name.starts_with("mods/") {
                // 同一次更新也不能把主模组与依赖分别写成 foo.jar.disabled 和 foo.jar。
                let base = name.strip_suffix(".disabled").unwrap_or(name);
                ensure!(
                    planned.insert(files::key(base)),
                    "主模组和依赖的启用文件名重复。"
                );
                self.absent.push(other_state(name));
            }
        }
        self.check_aliases(game, job)?;
        // 下载前就报告禁用文件、依赖或其他版本的冲突。提交前还会验证这些位置保持为空。
        for relative in &self.absent {
            job.check()?;
            let (folder, name) = relative.split_once('/').context("安装目标路径无效。")?;
            ensure!(
                !files::exists(&game.join(folder), true)?
                    || !files::exists(&game.join(relative), false)?,
                "模组 {name} 已存在，请在模组管理中启用或更新，未创建另一份。"
            );
        }
        self.check_disabled_copies(game, job)?;
        Ok(())
    }

    /// 手工放入或改名过的 JAR 可能没有项目记录。不同来源也可能分发字节完全相同的文件。
    /// 先按启用状态和长度筛选，只有命中候选才在本机计算摘要，不向平台发送本机文件信息。
    fn check_disabled_copies(&self, game: &Path, job: &Job) -> Result<()> {
        let folder = game.join("mods");
        if !files::exists(&folder, true)? {
            return Ok(());
        }
        let mut candidates = HashMap::<(bool, u64, u16), HashSet<&str>>::new();
        for (name, size, hash) in self.pending.iter().chain(&self.reused) {
            if name.starts_with("mods/") {
                let disabled = name.ends_with(".disabled");
                candidates
                    .entry((!disabled, *size, files::bits(hash)?))
                    .or_default()
                    .insert(hash);
            }
        }
        for entry in fs::read_dir(&folder)? {
            job.check()?;
            let entry = entry?;
            let filename = entry.file_name();
            let Some(name) = filename.to_str() else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            let disabled = lower.ends_with(".jar.disabled");
            if (!disabled && !lower.ends_with(".jar"))
                || !files::relative(name)
                || !entry.file_type()?.is_file()
            {
                continue;
            }
            let size = entry.metadata()?.len();
            // 同一文件同一算法只读取一次，兼容两个平台各自提供的 SHA-1 和 SHA-512。
            for bits in [160, 512] {
                let Some(hashes) = candidates.get(&(disabled, size, bits)) else {
                    continue;
                };
                let digest = files::digest(&entry.path(), size, bits, job)?;
                ensure!(
                    !hashes.contains(digest.as_str()),
                    "实例已有内容相同但启用状态不同的模组 {name}，请先在模组管理中处理。"
                );
            }
        }
        Ok(())
    }

    fn check_aliases(&self, game: &Path, job: &Job) -> Result<()> {
        let mut names = HashMap::new();
        let mut folders = HashSet::new();
        for (relative, _, _) in self.pending.iter().chain(&self.reused) {
            // 复用旧依赖的文件名也必须参与去重，不能让新依赖占据同一位置。
            ensure!(
                names
                    .insert(files::key(relative), relative.as_str())
                    .is_none(),
                "本次安装与已复用的依赖存在同名文件。"
            );
            let (folder, _) = relative.split_once('/').context("资源相对路径无效。")?;
            folders.insert(folder);
        }
        for relative in &self.absent {
            let (folder, _) = relative.split_once('/').context("资源相对路径无效。")?;
            folders.insert(folder);
            names
                .entry(files::key(relative))
                .or_insert(relative.as_str());
        }
        if folders.is_empty() {
            return Ok(());
        }
        // 在区分大小写的系统上也排除 Mods 与 mods、Unicode 组合形式不同的同名资源。
        // 只枚举此次受影响的一层目录，绝不递归读取存档或其它用户数据。
        for entry in fs::read_dir(game)? {
            job.check()?;
            let entry = entry?;
            let name = entry.file_name();
            let Some(folder) = name.to_str() else {
                continue;
            };
            let folded = files::key(folder);
            if !folders.contains(folded.as_str()) {
                continue;
            }
            ensure!(
                folded == folder,
                "资源目录存在仅拼写不同的别名，请先检查游戏目录。"
            );
            files::check_dir(&entry.path())?;
            for child in fs::read_dir(entry.path())? {
                job.check()?;
                let name = child?.file_name();
                let Some(name) = name.to_str() else { continue };
                let relative = format!("{folder}/{name}");
                if let Some(expected) = names.get(&files::key(&relative)) {
                    ensure!(
                        *expected == relative,
                        "游戏目录中存在与安装文件重名的路径别名。"
                    );
                }
            }
        }
        Ok(())
    }

    fn recheck(
        &self,
        existing: &Path,
        stage: &Path,
        replacement: Option<&Replacement<'_>>,
        job: &Job,
    ) -> Result<()> {
        self.check_aliases(existing, job)?;
        if self
            .pending
            .iter()
            .chain(&self.reused)
            .any(|(name, _, _)| name.starts_with("mods/"))
        {
            // 等待下载时也可能新放入另一份改过名的禁用文件，临近提交再检查一次。
            self.check_disabled_copies(existing, job)?;
        }
        for (relative, size, hash) in &self.reused {
            job.check()?;
            let path = files::target(existing, relative, false)?;
            ensure!(
                files::matches(&path, *size, hash, job)?,
                "复用的游戏文件在安装过程中已改变。"
            );
        }
        // 下载结束后还可能长时间等待加载器安装。真正提交前同时复查暂存内容和目标空位。
        for (relative, size, hash) in &self.pending {
            job.check()?;
            let path = files::target(stage, relative, false)?;
            ensure!(
                files::matches(&path, *size, hash, job)?,
                "准备提交的资源文件已改变，请重新安装。"
            );
        }
        for relative in self
            .pending
            .iter()
            .map(|(name, _, _)| name)
            .chain(&self.absent)
        {
            job.check()?;
            // 同名更新只有原件所在的这一处允许被占用，原件由 managed::verify 单独核对。
            if replacement.is_some_and(|update| relative == &update.old && relative == &update.next)
            {
                continue;
            }
            let parent = existing.join(relative.split('/').next().context("资源相对路径无效。")?);
            ensure!(
                !files::exists(&parent, true)? || !files::exists(&existing.join(relative), false)?,
                "安装期间出现了同名或冲突文件，未覆盖 {relative}。"
            );
        }
        Ok(())
    }
}

/// 这里的来源都是已经通过文件名验证的单层 mods 路径，不推断其他资源目录的启用规则。
fn other_state(path: &str) -> String {
    if path.to_ascii_lowercase().ends_with(".disabled") {
        path[..path.len() - ".disabled".len()].to_owned()
    } else {
        format!("{path}.disabled")
    }
}

impl Installer<'_> {
    /// 更新只接管清单中的主项目。依赖沿用普通安装的查重、复用和冲突保护。
    fn replacing(&self, project: &str, name: &str) -> Result<Option<&Replacement<'_>>> {
        let Some(update) = self
            .replacement
            .as_ref()
            .filter(|_| self.plan.project == project)
        else {
            return Ok(None);
        };
        let suffix = if update.item.enabled { "" } else { ".disabled" };
        ensure!(
            update.next == format!("mods/{name}{suffix}"),
            "更新主文件与确认时的文件名不符。"
        );
        Ok(Some(update))
    }

    fn loader(&self) -> Result<Option<TempDir>> {
        let Profile {
            mc,
            loader,
            loader_version,
        } = &self.plan.profile;
        if loader.is_empty() {
            return Ok(None);
        }
        self.job.check()?;
        self.job.progress("准备模组加载器", 0, 0);
        // 加载器只来自游戏模块支持的官方清单，不能在游戏目录执行包内提供的安装命令。
        game::prepare_loader(
            self.root,
            self.game,
            mc,
            loader,
            loader_version,
            self.java,
            self.job,
        )
    }

    /// 尚未首次启动的原版实例添加首个模组时，只查询对应加载器的官方推荐构建。
    /// 组件索引必须包含确切版本，不能用空字符串或 latest 让下一次启动自行猜测。
    fn deferred_loader(&self) -> Result<Value> {
        let profile = &self.plan.profile;
        let kind = match profile.loader.as_str() {
            "fabric" => game::ModLoader::Fabric,
            "quilt" => game::ModLoader::Quilt,
            "forge" => game::ModLoader::Forge,
            "neoforge" => game::ModLoader::NeoForge,
            _ => bail!("不支持所选的模组加载器。"),
        };
        self.job.progress("查询推荐的加载器版本", 0, 0);
        let build = game::loader_versions(&profile.mc, kind, self.job)?
            .into_iter()
            .find(|item| item.recommended && !item.preview)
            .context("当前游戏没有可用的推荐加载器版本。")?;
        crate::library::component_index(&profile.mc, kind.id(), &build.version)
    }

    fn bundle(&self, base: &Content, selected: &[u64]) -> Result<()> {
        // 未选择时直接借用必需清单，不触发可选目录查询，也不复制大包的全部镜像。
        let merged;
        let content = if selected.is_empty() {
            base
        } else {
            // 新装与升级都按实际落盘数量检查平台上限，超限时不查询分发许可。
            let limit = if self.plan.source == Some(Source::Modrinth) {
                10_000
            } else {
                20_000
            };
            ensure!(
                base.files.len().saturating_add(selected.len()) <= limit,
                "勾选后的整合包文件超过 {limit} 项。"
            );
            merged = base.optional.selected(self.plan, base, selected, self.job)?;
            &merged
        };
        // 对最终集合重新检查路径别名、目录冲突、摘要与总体积，再估算磁盘空间。
        validate(content)?;
        // 安装副本与下载缓存各自占用磁盘，先检查实例的已知总大小。
        crate::io::space::require(self.game, content.files.iter().map(|file| file.size).sum())?;
        let source = self.plan.source.context("缺少整合包平台。")?;
        let mut unique = HashSet::new();
        let mut queue = Vec::new();
        let mut remaining = Vec::new();
        let mut references = Vec::new();
        for file in &content.files {
            self.job.check()?;
            match &file.origin {
                Origin::Remote(_) => {
                    ensure!(
                        matches!(source, Source::Modrinth | Source::Ftb),
                        "这个来源不能下载客户端文件。"
                    );
                    if unique.insert(&file.hash) {
                        // 每个摘要首次出现时下载并立即写入对应位置。重复引用稍后从同一缓存
                        // 独立校验并复制，避免多个工作线程排队等待一个大文件而阻塞其他附件。
                        queue.push(Placement {
                            file,
                            relative: &file.path,
                            extra: None,
                        });
                        continue;
                    }
                }
                Origin::Curse(reference) => {
                    ensure!(source == Source::Ftb, "平台与授权文件来源不匹配。");
                    references.push(reference.clone());
                }
                // 在线清单只能引用平台附件，本机选择的整包文件通过下方覆盖层单独核对。
                Origin::Local(_) => bail!("整合包清单不能引用本机文件。"),
            }
            remaining.push(file);
        }
        // 先处理需要手动补齐的所有引用，每批安装只显示一次缺件清单。
        transfer::obtain(self.root, &references, self.options, self.prompt, self.job)?;
        download(
            self.root,
            self.game,
            source,
            queue,
            "下载并写入整合包文件",
            self.job,
        )?;
        let phase = "写入整合包文件";
        if !remaining.is_empty() {
            self.job.progress(phase, 0, remaining.len());
        }
        for (index, file) in remaining.iter().enumerate() {
            self.job.check()?;
            let destination = files::target(self.game, &file.path, true)?;
            let (origin, extra) = match &file.origin {
                Origin::Remote(_) => (files::cached(self.root, &file.hash)?, None),
                Origin::Curse(reference) => (
                    files::cached(self.root, &reference.sha1)?,
                    Some(reference.sha1.as_str()),
                ),
                Origin::Local(_) => bail!("整合包清单不能引用本机文件。"),
            };
            // 缓存文件按目标路径展示。复制时重新核验预览摘要后才计入完成数。
            let activity = self
                .job
                .track_file(&file.path, file.size, FileAction::Write);
            files::copy_checked(
                &origin,
                &destination,
                file.size,
                &file.hash,
                extra,
                false,
                self.job,
            )?;
            activity.finish();
            self.job.progress(phase, index + 1, remaining.len());
        }
        for overlay in &content.overlays {
            self.job.progress("校验并解压整合包配置", 0, 0);
            let item = &overlay.archive;
            // 两种来源都要复核预览时锁定的完整摘要和大小。本地包不访问下载缓存，也不写入原目录。
            let open = |path: &Path| Archive::open(path, Some((&item.hash, item.size)), self.job);
            let mut archive = match &item.origin {
                Origin::Remote(_) => {
                    network::download_verified(self.root, source, item, self.job, open)?
                }
                Origin::Local(directory)
                    if source == Source::Modrinth
                        && self.plan.project.is_empty()
                        && self.plan.release.is_empty() =>
                {
                    open(&directory.join(&item.path))
                        .context("无法核验本地整合包，请重新选择原文件。")?
                }
                _ => bail!("整合包覆盖目录的文件来源不符。"),
            };
            archive.extract(&overlay.prefixes, self.game, self.job)?;
        }
        Ok(())
    }

    fn curse(&self, manifest: &curse::Manifest, selected: &[u64]) -> Result<()> {
        self.job.progress("核验并导入整合包配置", 0, 0);
        {
            // 先核验原始压缩包，只有已审核的覆盖目录会写入新实例。原件保持只读。
            let mut archive = Archive::open(
                &manifest.path,
                Some((&manifest.hash, manifest.size)),
                self.job,
            )?;
            archive.extract(std::slice::from_ref(&manifest.prefix), self.game, self.job)?;
        }
        let entries = curse::Selection {
            files: manifest.resolve(selected, self.job)?,
            ..curse::Selection::default()
        };
        self.resources(self.game, entries, &json!({}))?;
        Ok(())
    }

    fn resources(
        &self,
        existing_game: &Path,
        entries: curse::Selection,
        previous: &Value,
    ) -> Result<Resources> {
        // 已有目录和 ZIP 覆盖目录均可复用完全相同的文件。不同名称或内容的冲突在下载前统一处理。
        let mut record = previous.clone();
        let mut names = HashSet::new();
        let mut projects = HashSet::new();
        let mut pending = Vec::new();
        let mut resources = Resources {
            reused: entries.reused,
            absent: entries.absent,
            ..Resources::default()
        };
        let mut total = 0;
        for file in entries.files {
            self.job.check()?;
            let kind = file.kind.context("缺少经过验证的 CurseForge 项目分类。")?;
            let folder = match kind {
                Kind::Mod => {
                    ensure!(
                        !self.plan.profile.loader.is_empty(),
                        "整合包包含模组，却没有声明加载器。"
                    );
                    "mods"
                }
                Kind::Resource => "resourcepacks",
                Kind::Shader => "shaderpacks",
                Kind::Pack => bail!("不能把整合包写入资源目录。"),
            };
            ensure!(
                file.size <= files::MAX_FILE && total <= files::MAX_TOTAL - file.size,
                "整合包文件总量超过 24 GiB。"
            );
            total += file.size;
            let id = file.project.to_string();
            ensure!(
                projects.insert(file.project),
                "同一 CurseForge 项目在本次安装中引用了多个版本。"
            );
            let replacing = self.replacing(&id, &file.name)?;
            let relative = replacing.map_or_else(
                || format!("{folder}/{}", file.name),
                |update| update.next.clone(),
            );
            ensure!(
                names.insert(files::key(&relative)),
                "整合包含有重名资源文件。"
            );
            let parent = existing_game.join(folder);
            let exists = files::exists(&parent, true)?;
            let old = super::text(&record[&id]["file"]);
            if old != file.name && curse::safe_name(old, kind) {
                ensure!(
                    !exists || !files::exists(&parent.join(old), false)?,
                    "实例已有该项目的其他版本，请先移出 {old}。"
                );
                resources.absent.push(format!("{folder}/{old}"));
                if kind == Kind::Mod {
                    resources.absent.push(format!("mods/{old}.disabled"));
                }
            }
            // 关闭跟踪后不登记新模组。已登记的条目仍需维护，避免旧摘要在更新后指向错误文件。
            let track = kind != Kind::Mod
                || self.options.preferences.track_metadata
                || previous.get(&id).is_some()
                || replacing.is_some_and(|update| update.item.source.is_some());
            if track {
                record[&id] = json!({"file":file.name, "fileId":file.id, "sha1":file.sha1});
                // 只跟踪由本次单模组安装新增的依赖，复用的玩家文件和包内文件不能误标。
                if kind==Kind::Mod && self.plan.kind==Kind::Mod && (
                    replacing.is_some_and(|r| r.item.automatic()) ||
                    (id!=self.plan.project && (previous[&id]["autoDependency"]==true ||
                      (previous.get(&id).is_none() && (!exists || !files::exists(&existing_game.join(&relative),false)?))))
                ){record[&id]["autoDependency"]=json!(true);}
            }
            let destination = existing_game.join(&relative);
            if let Some(update) = replacing {
                // 更新与同名复用要严格区分，目标位置已有其他文件时即使内容一致也不能接管。
                ensure!(
                    update.old == relative || !files::exists(&destination, false)?,
                    "更新目标 {relative} 已存在，未覆盖其他模组。"
                );
                if track && !update.item.enabled {
                    record[&id]["disabled"] = json!(true);
                }
                resources
                    .pending
                    .push((relative, file.size, file.sha1.clone()));
                pending.push(file);
            } else if exists && files::exists(&destination, false)? {
                ensure!(
                    files::matches(&destination, file.size, &file.sha1, self.job)?,
                    "已经存在内容不同的同名文件，未覆盖 {}。",
                    file.name
                );
                resources.reused.push((relative, file.size, file.sha1));
            } else {
                resources
                    .pending
                    .push((relative, file.size, file.sha1.clone()));
                pending.push(file);
            }
        }
        if self.plan.kind == Kind::Mod {
            resources.protect_mods(existing_game, self.replacement.as_ref(), self.job)?;
        } else {
            resources.check_aliases(existing_game, self.job)?;
        }
        transfer::obtain(self.root, &pending, self.options, self.prompt, self.job)?;
        // 只计算实际需要写入的资源，已与覆盖目录匹配的文件不用再复制。
        if !pending.is_empty() {
            self.job.progress("写入已校验的资源", 0, pending.len());
        }
        for (index, (item, (path, _, _))) in pending.iter().zip(&resources.pending).enumerate() {
            self.job.check()?;
            let cached = files::cached(self.root, &item.sha1)?;
            let destination = files::target(self.game, path, true)?;
            // 按游戏内的最终文件名记录写入，避免把缓存摘要误当作模组名。
            let activity = self.job.track_file(path, item.size, FileAction::Write);
            files::copy_checked(
                &cached,
                &destination,
                item.size,
                &item.sha1,
                None,
                false,
                self.job,
            )?;
            activity.finish();
            self.job
                .progress("写入已校验的资源", index + 1, pending.len());
        }
        // 纯模组安装且未登记任何来源时不生成空清单；资源包与光影包的记录独立保留。
        if self.options.preferences.track_metadata || &record != previous {
            io::write_json(&self.stage.join("curseforge.json"), &record)?;
            resources.publish_record = true;
        }
        Ok(resources)
    }

    /// 将 Modrinth 的选定发布与依赖一起放进临时目录，原实例只参与查重和校验。
    fn modrinth(&self, game: &Path, row: &Value, previous: &Value) -> Result<Resources> {
        let entries = modrinth_mod::resolve(
            self.root,
            row,
            &self.plan.profile,
            game,
            previous,
            self.options.preferences.dependencies,
            self.job,
        )?;
        let mut record = previous.clone();
        let mut resources = Resources {
            absent: entries.absent,
            ..Resources::default()
        };
        let mut pending = Vec::new();
        let mut total = 0;
        let mut hashes = HashSet::new();
        // 仅检查 mods 根目录匹配本次附件长度的 JAR。即使玩家重命名过文件也不会再装一份。
        let folder = game.join("mods");
        let present = files::exists(&folder, true)?;
        let mut candidates = HashMap::<u64, Vec<String>>::new();
        if present {
            let sizes: HashSet<_> = entries.items.iter().map(|item| item.file.size).collect();
            for entry in fs::read_dir(&folder)? {
                self.job.check()?;
                let entry = entry?;
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if !curse::safe_name(&name, Kind::Mod)
                    || !entry.file_type()?.is_file()
                    || self
                        .replacement
                        .as_ref()
                        .is_some_and(|update| update.item.file == name)
                {
                    continue;
                }
                let size = entry.metadata()?.len();
                if sizes.contains(&size) {
                    candidates.entry(size).or_default().push(name);
                }
            }
        }
        for item in &entries.items {
            self.job.check()?;
            let file = &item.file;
            let name = file
                .path
                .strip_prefix("mods/")
                .context("模组目标目录无效。")?;
            ensure!(
                curse::safe_name(name, Kind::Mod) && files::game_path(&file.path),
                "模组目标路径无效。"
            );
            ensure!(
                file.size <= files::MAX_FILE && total <= files::MAX_TOTAL - file.size,
                "模组及依赖文件总量超过 24 GiB。"
            );
            total += file.size;
            ensure!(
                hashes.insert(&file.hash),
                "多个模组项目指向同一个 JAR，请检查项目的依赖声明。"
            );
            if let Some(update) = self.replacing(&item.project, name)? {
                ensure!(
                    update.old == update.next || !files::exists(&game.join(&update.next), false)?,
                    "更新目标 {} 已存在，未覆盖其他模组。",
                    update.next
                );
                // 只更新选中项目的记录，其他项目和用户禁用状态原样保留。
                if self.options.preferences.track_metadata || update.item.source.is_some() {
                    record[&item.project] = json!({
                        "file":name, "versionId":item.version, "hash":file.hash,
                        "size":file.size, "incompatible":item.incompatible, "environment":item.environment,
                    });
                    // 更新只继承已经核验的来源标志，手动导入的文件不由更新操作取得归属。
                    if update.item.automatic(){record[&item.project]["autoDependency"]=json!(true);}
                    if !update.item.enabled {
                        record[&item.project]["disabled"] = json!(true);
                    }
                }
                resources
                    .pending
                    .push((update.next.clone(), file.size, file.hash.clone()));
                pending.push(item);
                continue;
            }
            let old = previous.get(&item.project);
            let mut selected = None;
            if let Some(old) = old {
                // 本项目旧文件仍在时只允许复用相同内容，绝不并排放入两个版本或移除旧版。
                let old_name = super::text(&old["file"]);
                ensure!(
                    curse::safe_name(old_name, Kind::Mod),
                    "Modrinth 安装记录中的文件名无效。"
                );
                // 即使随后能从其他名称复用相同内容，也不能丢弃原本被禁用的这一份记录。
                resources.absent.push(format!("mods/{old_name}.disabled"));
                if old_name != name {
                    let path = folder.join(old_name);
                    if present && files::exists(&path, false)? {
                        ensure!(
                            files::matches(&path, file.size, &file.hash, self.job)?,
                            "实例已有该模组的其他版本，请先移出 {old_name}。"
                        );
                        selected = Some(old_name);
                    } else {
                        resources.absent.push(format!("mods/{old_name}"));
                    }
                }
            }
            if present && files::exists(&folder.join(name), false)? {
                ensure!(
                    files::matches(&folder.join(name), file.size, &file.hash, self.job)?,
                    "已经存在内容不同的同名文件，未覆盖 {name}。"
                );
                selected = Some(name);
            } else if selected.is_none()
                && let Some(names) = candidates.get(&file.size)
            {
                for candidate in names {
                    self.job.check()?;
                    if files::matches(&folder.join(candidate), file.size, &file.hash, self.job)? {
                        selected = Some(candidate);
                        break;
                    }
                }
            }
            if let Some(active) = selected {
                // 两种摘要同时存在时也要验证第二个摘要；最后提交前再复核主摘要。
                if let Some(sha1) = &item.sha1
                    && sha1 != &file.hash
                {
                    ensure!(
                        files::matches(&folder.join(active), file.size, sha1, self.job)?,
                        "现有模组 {active} 与来源提供的第二份摘要不符。"
                    );
                }
                resources
                    .reused
                    .push((format!("mods/{active}"), file.size, file.hash.clone()));
                // 仅借用已存在的依赖，不夺取手动安装或 CurseForge 管理的文件归属。
                if item.project != self.plan.project && old.is_none() {
                    continue;
                }
            } else {
                resources
                    .pending
                    .push((file.path.clone(), file.size, file.hash.clone()));
                pending.push(item);
            }
            // 下载、依赖复用、同名冲突检查不受元数据开关影响，只跳过新的平台记录。
            if !self.options.preferences.track_metadata && old.is_none() {
                continue;
            }
            // 记录实际生效的文件名和版本。声明的冲突供以后从相反的安装顺序核对。
            record[&item.project] = json!({
                "file":selected.unwrap_or(name), "versionId":item.version, "hash":file.hash,
                "size":file.size, "incompatible":item.incompatible, "environment":item.environment,
            });
            // 新下载的前置由启动器引入，已存在的手动安装项保持原归属。
            if item.project!=self.plan.project && (previous[&item.project]["autoDependency"]==true ||
                (old.is_none() && selected.is_none())) {
                record[&item.project]["autoDependency"]=json!(true);
            }
        }
        resources.protect_mods(game, self.replacement.as_ref(), self.job)?;
        // 更新时的目标名可能保留 .disabled。使用已检查过的实际目标，不用平台名覆盖它。
        let queue = pending
            .iter()
            .zip(&resources.pending)
            .map(|(item, (relative, _, _))| Placement {
                file: &item.file,
                relative,
                extra: item.sha1.as_deref(),
            })
            .collect();
        download(
            self.root,
            self.game,
            Source::Modrinth,
            queue,
            "下载并写入模组及依赖",
            self.job,
        )?;
        if self.options.preferences.track_metadata || &record != previous {
            io::write_json(&self.stage.join("modrinth.json"), &record)?;
            resources.publish_record = true;
        }
        Ok(resources)
    }

    /// 只向实例追加已验证的资源 ZIP。检查和下载都在独占目录完成，最后复用统一的提交与回退。
    fn media(&self, existing: &Path, row: &Value, previous: &Value) -> Result<Resources> {
        let plan = self.plan;
        let file = modrinth_media::file(
            plan.kind,
            &plan.project,
            &plan.release,
            &plan.profile.mc,
            row,
        )?;
        // 只允许应用选择的固定目录，不能采纳项目元数据提供的路径或加载器。
        let folder = match plan.kind {
            Kind::Shader => "shaderpacks",
            Kind::Resource => {
                // 已准备实例按原版元数据判断。首次启动前只读取清单版本，不为添加 ZIP 下载游戏文件。
                let mc = &plan.profile.mc;
                let legacy = match self.vanilla {
                    Some(metadata) => game::legacy_textures(mc, metadata),
                    None => game::legacy_texture_version(mc),
                };
                if legacy {
                    "texturepacks"
                } else {
                    "resourcepacks"
                }
            }
            _ => bail!("此类型不是 Modrinth 资源包或光影包。"),
        };
        let relative = format!("{folder}/{}", file.path);
        let mut resources = Resources::default();
        let entry = (relative.clone(), file.size, file.hash.clone());
        let present = files::exists(&existing.join(folder), true)?;
        let target = existing.join(&relative);
        if present && files::exists(&target, false)? {
            // 已安装的同名文件只有完全相同时才可复用，不能覆盖本地修改。
            ensure!(
                files::matches(&target, file.size, &file.hash, self.job)?,
                "已存在内容不同的同名文件，未覆盖 {}。",
                file.path
            );
            resources.reused.push(entry);
            resources.check_aliases(existing, self.job)?;
            modrinth_media::check_archive(&target, folder, &file, self.job)?;
        } else {
            resources.pending.push(entry);
            resources.check_aliases(existing, self.job)?;
            self.job.progress("下载 Modrinth 资源", 0, 0);
            let cached = network::download(self.root, Source::Modrinth, &file, self.job)?;
            self.job.progress("核验资源压缩包", 0, 0);
            modrinth_media::check_archive(&cached, folder, &file, self.job)?;
            let destination = files::target(self.game, &relative, true)?;
            files::copy_checked(
                &cached,
                &destination,
                file.size,
                &file.hash,
                None,
                false,
                self.job,
            )?;
        }
        // 玩家可并存不同分辨率或预设的 ZIP。按实例内相对路径登记，不删其他发布，不改写启用配置。
        let mut record = previous.clone();
        record[&relative] = json!({"projectId":plan.project,"versionId":plan.release,"size":file.size,"hash":file.hash});
        io::write_json(&self.stage.join(MODRINTH_MEDIA), &record)?;
        resources.publish_record = true;
        Ok(resources)
    }

    fn single(&self, target: &Target, row: &Value, staging: TempDir) -> Result<PathBuf> {
        let existing = target.game_dir();
        let index = verify_target(self.root, target)?;
        // 替换已有模组仍要求运行记录状态完全一致。
        let runtime_matches = |before, after| {
            if self.replacement.is_some() {
                before == after
            } else {
                self.plan.runtime_matches(before, after)
            }
        };
        let deferred = crate::library::needs_preparation_at(&target.path)?;
        ensure!(
            runtime_matches(self.vanilla.is_none(), deferred),
            "目标实例运行记录已改变，请重新选择。"
        );
        // 两个平台的项目编号互不通用。分开保存安装记录，共用下方临时目录和原子提交。
        let record_name = match self.plan.source.context("缺少资源平台。")? {
            Source::CurseForge => "curseforge.json",
            Source::Modrinth if self.plan.kind == Kind::Mod => "modrinth.json",
            Source::Modrinth if matches!(self.plan.kind, Kind::Resource | Kind::Shader) => {
                MODRINTH_MEDIA
            }
            _ => bail!("此来源不支持向实例安装单个资源。"),
        };
        let lock = target.path.join(record_name);
        let original = record(&lock, self.job)?;
        let mut previous: Value = match &original {
            Some(bytes) => serde_json::from_slice(bytes).context("实例的资源安装记录已损坏。")?,
            None => json!({}),
        };
        ensure!(previous.is_object(), "实例的资源安装记录无效。");
        // 手动替换的 JAR 可能留有同名项目旧记录，关闭跟踪时也要避免保留已失效的标识。
        let mut stale_record = false;
        if let Some(update) = &self.replacement {
            // 仅在本轮内存副本中去掉将被替换的旧发布，旧版独有的冲突不能套在新版上。
            // 若从外部 JAR 识别到的项目还绑定着其他实际文件，则没有替换其他文件的授权。
            let previous_item = previous
                .as_object_mut()
                .context("实例安装记录无效。")?
                .remove(&self.plan.project);
            if let Some(old) = previous_item {
                stale_record = update.item.source.is_none();
                let name = super::text(&old["file"]);
                ensure!(
                    curse::safe_name(name, Kind::Mod),
                    "原模组的安装记录包含无效文件名。"
                );
                let active = format!("mods/{name}");
                let inactive = other_state(&active);
                ensure!(
                    update.old == active
                        || other_state(&update.old) == active
                        || (update.item.source.is_none()
                            && !files::exists(&existing.join(&active), false)?
                            && !files::exists(&existing.join(&inactive), false)?),
                    "此项目已绑定其他模组，请检查实例目录后再更新。"
                );
            } else {
                ensure!(
                    update.item.source.is_none(),
                    "原模组的安装记录已失效，请重新扫描。"
                );
            }
        }
        let mut resources = if self.plan.source == Some(Source::Modrinth)
            && matches!(self.plan.kind, Kind::Resource | Kind::Shader)
        {
            self.media(&existing, row, &previous)?
        } else if self.plan.source == Some(Source::Modrinth) {
            self.modrinth(&existing, row, &previous)?
        } else {
            let entries = curse::single(
                &existing,
                &self.plan.profile,
                self.plan.kind,
                row,
                &previous,
                self.options.preferences.dependencies,
                self.job,
            )?;
            self.resources(&existing, entries, &previous)?
        };
        // 主项目没有新记录且该项目旧记录已失效时，只移除旧键，保留其他项目和平台记录。
        if stale_record && !resources.publish_record {
            io::write_json(&self.stage.join(record_name), &previous)?;
            resources.publish_record = true;
        }
        let add_loader = target.loader.is_empty() && self.plan.kind == Kind::Mod;
        let staged_index = self.stage.join("mmc-pack.json");
        let runtime = if add_loader {
            // 原版首次添加模组只改变组件选择。已准备的实例还需同时生成可立即启动的加载器锁。
            let (generated, runtime) = if let Some(metadata) = self.vanilla {
                io::write_json(&self.stage.join("version.json"), metadata)?;
                let runtime = self.loader()?;
                crate::library::stage_components(self.stage, &target.mc)?;
                (io::read_json(&staged_index)?, runtime)
            } else {
                (self.deferred_loader()?, None)
            };
            // 保留玩家在原有 MMC 索引中添加的其他字段，待文件和记录全部就绪后再原子替换。
            let updated = crate::mmc::pack::update(index.clone(), &generated)?;
            io::write_json(&staged_index, &updated)?;
            runtime
        } else {
            None
        };
        // 此时新 JAR 和必要前置已在暂存目录，尚未替换任何原件。只有降级才需验证反向依赖。
        if let Some(change) = &self.replacement && change.downgrade {
            super::updates::check_downgrade(self.root, target, change.item, &change.next,
                self.game, &resources.pending, self.job)?;
        }
        resources.recheck(&existing, self.game, self.replacement.as_ref(), self.job)?;
        // 长时间等待补齐或加载器安装后再验一次目标。不能拿旧快照覆盖期间修改的组件或安装记录。
        ensure!(
            runtime_matches(
                deferred,
                crate::library::needs_preparation_at(&target.path)?
            ) && verify_target(self.root, target)? == index
                && record(&lock, self.job)? == original,
            "实例组件或安装记录已改变，请重新安装。"
        );
        // 新组件索引可能因权限或占用无法替换，先留存安装记录的原始字节供失败时恢复。
        let backup = if let Some(bytes) = &original {
            let path = self.stage.join("previous-record.json");
            io::write_atomic(&path, bytes)?;
            Some(path)
        } else {
            None
        };
        let mut changes = Changes::default();
        let retiring = if let Some(update) = &self.replacement {
            // 等待下载、依赖或补齐之后再次核对原件。取消仅在所有检查通过后才关闭。
            let source = update.verify(self.root, target, self.job)?;
            let identity = files::identity(&source)?;
            Some((update, source, identity))
        } else {
            None
        };
        // 只为实际发布的模组建历史，复用的依赖不重复记为新增。
        let mut journal = Vec::new();
        if self.plan.kind == Kind::Mod {
            for (relative, _, _) in &resources.pending {
                let Some(name) = relative.strip_prefix("mods/") else {
                    continue;
                };
                let next =
                    managed::history::Version::read(name, &self.game.join(relative), self.job)?;
                let old = self
                    .replacement
                    .as_ref()
                    .filter(|r| &r.next == relative)
                    .map(|r| managed::history::capture(self.root, target, r.item, self.job, true))
                    .transpose()?;
                journal.push((old, next));
            }
        }
        // 所有字节都已在同一文件系统准备好。在第一项写入前关闭取消；IO 失败仍会回退本轮操作。
        self.job.commit()?;
        let commit = (|| -> Result<()> {
            self.job
                .progress("提交实例文件", 0, resources.pending.len());
            if let Some((update, source, identity)) = retiring {
                // 先将明确选中的原件同卷移入本次独占的暂存目录。后续任一步失败都按反序移回。
                let held = self.stage.join("previous-mod.jar");
                changes.hold(source, held.clone(), identity)?;
                ensure!(
                    files::matches(&held, update.item.size, &update.item.sha1, self.job)?,
                    "原模组在提交时已改变，已停止更新。"
                );
            }
            for (i, (relative, _, _)) in resources.pending.iter().enumerate() {
                let source = files::target(self.game, relative, false)?;
                let destination = changes.destination(&existing, relative)?;
                changes.publish(source, destination, None)?;
                self.job
                    .progress("提交实例文件", i + 1, resources.pending.len());
            }
            if add_loader && !deferred {
                changes.publish(
                    self.stage.join("loader.json"),
                    target.path.join("loader.json"),
                    None,
                )?;
            }
            if let Some(update) = &self.replacement {
                // 改名更新时原位置必须一直为空，外部工具也不能在另一启用状态下加回原件。
                ensure!(
                    (update.old == update.next
                        || !files::exists(&existing.join(&update.old), false)?)
                        && !files::exists(&existing.join(other_state(&update.old)), false)?
                        && !files::exists(&existing.join(other_state(&update.next)), false)?,
                    "更新期间模组文件发生了变化，停止提交。"
                );
                // 更新涉及旧件和多个新文件。确认各自仍在原定位置，才能公布新版安装记录。
                for change in &changes.files {
                    ensure!(
                        files::identity(&change.destination)? == change.identity,
                        "提交期间模组被外部修改，停止更新。"
                    );
                }
            }
            // 只替换启动器管理的记录。此前没有记录时要求目标仍为空，不能抢占新出现的文件。
            ensure!(
                record(&lock, self.job)? == original,
                "安装记录在提交期间已改变。"
            );
            // 关闭跟踪时若没有需要维护的旧记录，不触碰实例中的来源文件。
            if resources.publish_record {
                changes.publish(self.stage.join(record_name), lock, backup)?;
            }
            if add_loader {
                // 启用加载器是最后一次可能失败的操作。原子替换失败时旧 MMC 索引仍然有效。
                let destination = target.path.join("mmc-pack.json");
                files::open(&destination)?;
                ensure!(
                    io::read_json(&destination)? == index,
                    "组件索引在提交期间已改变。"
                );
                TempPath::try_from_path(staged_index)?
                    .persist(destination)
                    .map_err(|error| error.error)
                    .context("无法提交加载器索引。")?;
            }
            Ok(())
        })();
        if let Err(error) = commit {
            if let Err(rollback) = changes.restore() {
                // 若文件已被玩家替换或暂时被占用，不冒险覆盖。保留回退材料并给出准确位置。
                let recovery = staging.keep();
                if let Some(runtime) = runtime
                    && target.path.join("loader.json").try_exists().unwrap_or(true)
                {
                    let _path = runtime.keep();
                }
                return Err(error).context(format!(
                    "实例未完全恢复，已保留暂存目录 {}。{rollback:#}",
                    recovery.display()
                ));
            }
            return Err(error).context("安装未能完成，已撤回本轮写入。");
        }
        // 加载器配置已由现有实例引用，至此才保留本次 Forge 或 NeoForge 安装的独立运行目录。
        if let Some(runtime) = runtime {
            let _path = runtime.keep();
        }
        for (old, next) in journal {
            managed::history::record(
                self.root,
                &target.path,
                if old.is_some() { "更新" } else { "安装" },
                old,
                Some(next),
            );
        }
        Ok(target.path.clone())
    }
}

pub(super) fn record(path: &Path, job: &Job) -> Result<Option<Vec<u8>>> {
    if !files::exists(path, false)? {
        return Ok(None);
    }
    // 区分缺失文件和原有空对象，回退时必须恢复原来的状态及原始编码。
    let length = fs::symlink_metadata(path)?.len();
    ensure!(length <= io::MAX_CONFIG, "实例的资源安装记录超过 8 MiB。");
    let mut bytes = Vec::with_capacity(length as usize);
    files::read(path, length, job, |block| {
        bytes.extend_from_slice(block);
        Ok(())
    })?;
    Ok(Some(bytes))
}

pub(super) fn verify_target(root: &Path, target: &Target) -> Result<Value> {
    ensure!(
        crate::library::folders::parent(root, &target.path).is_ok()
            && target
                .path
                .file_name()
                .is_some_and(|name| name.to_str().is_some_and(files::relative)),
        "所选实例不属于当前实例库。"
    );
    files::check_dir(&target.path)?;
    ensure!(
        crate::mmc::pack::game_folder(&target.path)? == target.game_folder,
        "目标游戏目录已改变。"
    );
    files::check_dir(&target.game_dir())?;
    // 浏览实例列表后用户可能已改动 MMC 组件，仅核对 version.json 无法识别这种变化。
    let index_path = target.path.join("mmc-pack.json");
    files::open(&index_path)?;
    let index = io::read_json(&index_path)?;
    // 与实例库共用 UID 解析，兼容已由其他启动器补齐的依赖、版本缓存和禁用项。
    let components = crate::mmc::pack::parse(&index)?;
    crate::mmc::pack::check_patches(&target.path, &index)?;
    ensure!(
        components.mc == target.mc
            && components.loader == target.loader
            && components.loader_version == target.loader_version,
        "目标实例的组件已改变，请重新选择。"
    );
    // 首次启动前的整合包仅由上面已经核验的 MMC 组件确定游戏和加载器版本。
    // 只缺少一份应有记录时仍按原有规则报错，避免错误放行部分损坏的已准备实例。
    if crate::library::needs_preparation_at(&target.path)? {
        return Ok(index);
    }
    let vanilla = io::read_json(&target.path.join("version.json"))?;
    let loader = target.path.join("loader.json");
    ensure!(
        vanilla["id"] == target.mc && files::exists(&loader, false)? != target.loader.is_empty(),
        "目标实例的游戏或加载器已经改变，请先修复或重新选择。"
    );
    if !target.loader.is_empty() {
        let info = io::read_json(&loader)?;
        ensure!(
            info["loader"] == target.loader
                && info["minecraft"] == target.mc
                && info["version"] == target.loader_version,
            "目标实例加载器版本已改变。"
        );
    }
    Ok(index)
}

/// 每次成功移动后立即登记文件身份。不接管原本就存在的资源，也不把既有目录纳入清理。
struct Change {
    source: PathBuf,
    destination: PathBuf,
    identity: files::Identity,
    backup: Option<PathBuf>,
}

#[derive(Default)]
pub(super) struct Changes {
    files: Vec<Change>,
    folders: Vec<PathBuf>,
}

/// 首次准备时两份记录都归本次任务创建。复用安装事务的文件身份检查和无覆盖发布，
/// 任一文件提交失败都只撤回本次已经提交的文件，下一次启动可以从缓存重试。
pub(crate) fn publish_initial_runtime(
    instance: &Path,
    version: &Value,
    loader: Option<&Value>,
) -> Result<()> {
    let stage = Builder::new().prefix(".ko-runtime-").tempdir_in(instance)?;
    let staged_version = stage.path().join("version.json");
    let staged_loader = stage.path().join("loader.json");
    // 先在同一卷写完所有字节，序列化错误或磁盘不足都不会留下半套运行记录。
    io::write_json(&staged_version, version)?;
    if let Some(lock) = loader {
        io::write_json(&staged_loader, lock)?;
    }
    let mut changes = Changes::default();
    changes.publish(staged_version, instance.join("version.json"), None)?;
    if loader.is_some()
        && let Err(error) = changes.publish(staged_loader, instance.join("loader.json"), None)
    {
        changes
            .restore()
            .with_context(|| format!("无法撤回首次准备的运行记录，{error:#}"))?;
        return Err(error).context("加载器记录写入失败，已撤回本轮登记。");
    }
    Ok(())
}

impl Changes {
    pub(super) fn hold(
        &mut self,
        source: PathBuf,
        destination: PathBuf,
        identity: files::Identity,
    ) -> Result<()> {
        // TempPath 专用于本次创建的临时文件，绝不让其析构逻辑接管用户已有的原件。
        files::check_dir(source.parent().context("原模组目录无效。")?)?;
        files::check_dir(destination.parent().context("模组暂存目录无效。")?)?;
        ensure!(
            files::identity(&source)? == identity,
            "待更新的原模组已改变。"
        );
        managed::move_new(&source, &destination)
            .context("无法暂存旧模组，请先关闭占用它的程序。")?;
        self.files.push(Change {
            source,
            destination,
            identity,
            backup: None,
        });
        Ok(())
    }

    fn destination(&mut self, root: &Path, relative: &str) -> Result<PathBuf> {
        // 只向固定的资源目录写入一级文件。旧版材质包使用 texturepacks，不能落入现代资源包目录。
        let (folder, name) = relative.split_once('/').context("资源缺少目标目录。")?;
        ensure!(
            matches!(
                folder,
                "mods" | "resourcepacks" | "texturepacks" | "shaderpacks"
            ) && !name.contains('/')
                && files::game_path(relative),
            "资源目标路径无效。"
        );
        files::check_dir(root)?;
        let path = root.join(folder);
        if !files::exists(&path, true)? {
            fs::create_dir(&path).context("无法创建游戏资源目录。")?;
            self.folders.push(path);
        }
        files::target(root, relative, false)
    }

    pub(super) fn publish(
        &mut self,
        source: PathBuf,
        destination: PathBuf,
        backup: Option<PathBuf>,
    ) -> Result<()> {
        let identity = files::identity(&source)?;
        files::check_dir(destination.parent().context("资源目录无效。")?)?;
        let staged = TempPath::try_from_path(source.clone())?;
        if backup.is_some() {
            // 仅本平台自有的安装记录可走替换分支，备份已于提交前准备完毕。
            staged
                .persist(&destination)
                .map_err(|error| error.error)
                .context("无法提交资源安装记录。")?;
        } else {
            staged
                .persist_noclobber(&destination)
                .map_err(|error| error.error)
                .context("目标已被占用或无法写入游戏内容。")?;
        }
        self.files.push(Change {
            source,
            destination,
            identity,
            backup,
        });
        Ok(())
    }

    pub(super) fn restore(self) -> Result<()> {
        // 即使某项还原遇到文件占用，也要继续撤回其他项，最后合并报告未恢复的内容。
        let mut failures = Vec::new();
        for change in self.files.into_iter().rev() {
            if let Err(error) = change.restore() {
                failures.push(format!("{}，{error:#}", change.destination.display()));
            }
        }
        for folder in self.folders.into_iter().rev() {
            // 只撤回本次新建且仍为空的目录，绝不递归删除其中后来出现的其他内容。
            if let Err(error) = fs::remove_dir(&folder)
                && !matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
                )
            {
                failures.push(format!("{}，{error}", folder.display()));
            }
        }
        ensure!(failures.is_empty(), "{}", failures.join("。"));
        Ok(())
    }
}

impl Change {
    fn restore(&self) -> Result<()> {
        // 若玩家或外部程序已修改该位置，保留其现状并在外层提供恢复材料。
        ensure!(
            files::identity(&self.destination)? == self.identity,
            "提交后的文件已改变，未覆盖。"
        );
        if let Some(backup) = &self.backup {
            files::open(backup)?;
            fs::rename(backup, &self.destination).context("无法恢复原安装记录。")?;
        } else {
            // 与撤回新文件一样，恢复原模组也不得抢占已被其他程序重新写入的位置。
            files::check_dir(self.destination.parent().context("待还原文件目录无效。")?)?;
            files::check_dir(self.source.parent().context("还原目标目录无效。")?)?;
            managed::move_new(&self.destination, &self.source).context("无法无覆盖地还原文件。")?;
        }
        Ok(())
    }
}

/// 路径冲突已由清单或模组安装计划统一检查。只有本次独占的暂存目录允许并行写入。
struct Placement<'a> {
    file: &'a Artifact,
    relative: &'a str,
    extra: Option<&'a str>,
}

fn download(
    root: &Path,
    game: &Path,
    source: Source,
    mut items: Vec<Placement<'_>>,
    phase: &str,
    job: &Job,
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    // 已复用的本地模组不在写入队列，更新时只核算此次暂存容量。
    crate::io::space::require(game, items.iter().map(|item| item.file.size).sum())?;
    let total = items.len();
    job.progress(phase, 0, total);
    let done = Mutex::new(0);
    // 大文件优先，按用户当前设置派发。在下载中扩大并发时，不必等待第一个大文件结束。
    items.sort_unstable_by_key(|item| Reverse(item.file.size));
    network::download_batch(items, job, |item| {
        job.check()?;
        let destination = files::target(game, item.relative, true)?;
        let file = item.file;
        // 本件下载完即可复制，其他线程同时下载下一件。复制时仍计算主摘要和可选的
        // 第二摘要，只有通过核对的临时文件才会独占发布到暂存目录。
        network::download_verified(root, source, file, job, |cached| {
            files::copy_checked(
                cached,
                &destination,
                file.size,
                &file.hash,
                item.extra,
                false,
                job,
            )
        })
        .with_context(|| format!("{phase}失败，文件为 {}", item.relative))?;
        // 同一把短锁内发布完成数，防止并发完成时界面进度倒退。
        let mut finished = done.lock().expect("文件进度锁异常");
        *finished += 1;
        job.progress(phase, *finished, total);
        Ok(())
    })?;
    Ok(())
}

/// 管理页更新保留原有实例和加载器。只有确认过的一个项目可替换旧文件，
/// 未登记的 JAR 必须从其精确 SHA-1 重新取得平台身份，不能仅凭名称或版本号更新。
pub(crate) fn update(
    root: &Path,
    item: &managed::Item,
    preview: &super::Preview,
    vanilla: Option<&Value>,
    options: &Options,
    prompt: &dyn Fn(Manual),
    job: &Job,
) -> Result<PathBuf> {
    switch_version(root, item, preview, vanilla, options, prompt, job, false)
}

/// 降级与升级使用同一份交换事务、历史记录和回退机制，只增加提交前的检查。
#[allow(clippy::too_many_arguments)]
pub(crate) fn switch_version(
    root: &Path,
    item: &managed::Item,
    preview: &super::Preview,
    vanilla: Option<&Value>,
    options: &Options,
    prompt: &dyn Fn(Manual),
    job: &Job,
    downgrade: bool,
) -> Result<PathBuf> {
    job.check()?;
    let plan = &preview.plan;
    let Payload::Single { target, file } = &plan.payload else {
        bail!("更新仅支持已安装的单个模组。");
    };
    ensure!(
        plan.kind == Kind::Mod
            && matches!(plan.source, Some(Source::Modrinth | Source::CurseForge))
            && super::supported_loader(&target.loader)
            && plan.profile.mc == target.mc
            && vanilla.is_none_or(|metadata| metadata["id"] == target.mc)
            && plan.profile.loader == target.loader
            && plan.profile.loader_version == target.loader_version,
        "请先为目标实例安装兼容的模组加载器，再重新检查更新。"
    );
    let name = super::text(&file["fileName"]);
    ensure!(curse::safe_name(name, Kind::Mod), "更新文件名无效。");
    let suffix = if item.enabled { "" } else { ".disabled" };
    let replacement = Replacement {
        item,
        downgrade,
        old: format!("mods/{}", item.file),
        next: format!("mods/{name}{suffix}"),
    };
    // 先确认 Item 的不可变扫描快照及所属实例，再允许查询其摘要或读取项目绑定。
    replacement.verify(root, target, job)?;
    let (source, project, release) = if let Some(source) = item.source {
        (source, item.project.clone(), item.release.clone())
    } else {
        let (project, release) = super::updates::identify(item, job)?;
        (Source::Modrinth, project, release)
    };
    ensure!(
        Some(source) == plan.source && project == plan.project && release != plan.release,
        "更新文件不属于原项目，或仍是当前版本。"
    );
    // 所有下载、依赖解析、手动补齐与回退共用现有单模组安装器，不在更新时重建 MMC 索引。
    let parent = crate::library::folders::parent(root, &target.path)?;
    let staging = Builder::new().prefix(".ko-update-").tempdir_in(parent)?;
    let stage = files::directory(staging.path(), "instance")?;
    let game = files::directory(&stage, ".minecraft")?;
    Installer {
        root,
        stage: &stage,
        game: &game,
        plan,
        options,
        vanilla,
        java: None,
        prompt,
        job,
        replacement: Some(replacement),
    }
    .single(target, file, staging)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    root: &Path,
    upgrade: Option<&Path>,
    preview: &super::Preview,
    selected: &[u64],
    vanilla: Option<&Value>,
    java: Option<&crate::java::Runtime>,
    options: &Options,
    prompt: &dyn Fn(Manual),
    job: &Job,
) -> Result<PathBuf> {
    let plan = &preview.plan;
    // 新装与升级共用这一道入口，禁止将选装编号传给单文件或 MMC 导入流程。
    ensure!(
        selected.is_empty() || matches!(&plan.payload, Payload::Curse(_) | Payload::Bundle(_)),
        "此来源不支持选装文件。"
    );
    // 确认后固定发布名称，后续始终用它写入显示名和分配目录。
    let title = preview.install_title()?;
    let parent = match (&plan.payload, upgrade) {
        (Payload::Single { target, .. }, _) => crate::library::folders::parent(root, &target.path)?.to_owned(),
        (_, Some(destination)) => destination.parent().context("无法定位升级目录。")?.to_owned(),
        _ => crate::library::folders::ensure_instances(root)?,
    };
    // 在实例库同一卷创建暂存目录，尚未提交的部分只在该目录内，失败或取消由 TempDir 自动回收。
    let staging = Builder::new().prefix(".ko-pack-").tempdir_in(&parent)?;
    let stage = files::directory(staging.path(), "instance")?;
    let game = files::directory(&stage, ".minecraft")?;
    let installer = Installer {
        root,
        stage: &stage,
        game: &game,
        plan,
        options,
        vanilla,
        java,
        prompt,
        job,
        replacement: None,
    };
    // 各平台只展开、校验并安装整合包自己的文件。运行清单、Java 和加载器在首次启动时准备。
    match &plan.payload {
        Payload::Bundle(content) => installer.bundle(content, selected)?,
        Payload::Mmc(manifest) => manifest.install(&game, job)?,
        Payload::Curse(manifest) => installer.curse(manifest, selected)?,
        Payload::Single { target, file } => return installer.single(target, file, staging),
    }
    // 各平台都在发布前写入身份记录，给实例封面提供稳定来源。单独安装模组已提前返回，
    // 本地 ZIP 没有经过平台核验的项目编号，不能根据名称或依赖猜测归属。
    if !plan.project.is_empty() {
        let name = match plan.source.context("项目缺少来源平台。")? {
            Source::Modrinth => "modrinth",
            Source::Ftb => "ftb",
            Source::CurseForge => "curseforge",
        };
        // 不保存外部下载地址、用户原实例路径或授权凭据。
        io::write_json(
            &stage.join("modpack.json"),
            &json!({
                "source":name, "project":plan.project, "release":plan.release, "version":plan.version,
            }),
        )?;
    }
    // 保留 MMC 导入时已审核的完整组件（含双加载器及禁用项）。其他来源只登记精确版本。
    job.check()?;
    let profile = &plan.profile;
    let generated;
    let index = if let Payload::Mmc(manifest) = &plan.payload {
        &manifest.document
    } else {
        generated =
            crate::library::component_index(&profile.mc, &profile.loader, &profile.loader_version)?;
        &generated
    };
    // 发布前用实例库重新解析落盘清单，防止丢失加载器或意外回退到原版。
    let instance = crate::library::stage_mmc(&stage, title, index)?;
    ensure!(
        instance.version == profile.mc
            && instance.loader == profile.loader
            && instance.loader_version == profile.loader_version
            && instance.extra_lite.as_deref() == preview.extra_lite(),
        "整合包组件与确认时不一致。"
    );
    // 仅在线整合包记录作者文件摘要。比较版本时不从玩家当前目录反推原始内容。
    if !plan.project.is_empty() {
        crate::library::history::upgrade::record(&stage, job)?;
    }
    // 更新候选只移动到调用方的临时工作区，等待差异确认，不发布到实例列表。
    if let Some(destination) = upgrade {
        job.check()?;
        io::move_directory(&stage, destination)?;
        return Ok(destination.to_owned());
    }
    // 整合包与原版共用按名称发布和同名避让规则。
    files::check_dir(&parent)?;
    job.progress("发布整合包实例", 0, 0);
    let id = crate::library::publish_directory(&parent, &stage, title, job)?;
    Ok(parent.join(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用独立临时实例模拟提交后半程的同名冲突。验证新资源、安装记录和用户原件三者的边界。
    #[test]
    fn failed_component_commit_restores_instance() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path().canonicalize()?;
        let stage = files::directory(&root, "stage")?;
        let instance = files::directory(&root, "instance")?;
        let game = files::directory(&instance, ".minecraft")?;
        let original = instance.join("curseforge.json");
        let backup = stage.join("previous-curseforge.json");
        let old = b"{ \"original\": true }\n";
        fs::write(&original, old)?;
        fs::write(&backup, old)?;
        fs::write(stage.join("curseforge.json"), b"{}")?;
        fs::write(stage.join("new.jar"), b"new")?;

        // 第一项资源和记录已经发布，接下来模拟外部程序占用第三个目标文件名。
        let mut changes = Changes::default();
        // 同名模组更新会先托管原件。后半段失败时必须先撤回新内容，再恢复同一路径的旧内容。
        let old_mod = game.join("prior.jar.disabled");
        fs::write(&old_mod, b"old mod")?;
        let identity = files::identity(&old_mod)?;
        changes.hold(old_mod.clone(), stage.join("prior.jar"), identity)?;
        fs::write(stage.join("update.jar"), b"new mod")?;
        changes.publish(stage.join("update.jar"), old_mod.clone(), None)?;
        let destination = changes.destination(&game, "mods/new.jar")?;
        changes.publish(stage.join("new.jar"), destination, None)?;
        changes.publish(
            stage.join("curseforge.json"),
            original.clone(),
            Some(backup),
        )?;
        let occupied = instance.join("loader.json");
        fs::write(&occupied, b"existing")?;
        fs::write(stage.join("loader.json"), b"new")?;
        assert!(
            changes
                .publish(stage.join("loader.json"), occupied.clone(), None)
                .is_err()
        );

        // 只撤销本轮成功提交的项目。原始 JSON 保留空格和换行，外部文件内容不受影响。
        changes.restore()?;
        assert_eq!(fs::read(old_mod)?, b"old mod");
        assert_eq!(fs::read(&original)?, old);
        assert_eq!(fs::read(&occupied)?, b"existing");
        assert_eq!(fs::read(stage.join("new.jar"))?, b"new");
        assert!(!game.join("mods").try_exists()?);

        // 首次启动若在提交第二份记录时遭遇同名文件，必须撤回第一份，保留外部文件并允许重试。
        let version = json!({"id":"1.21.1"});
        let loader = json!({"loader":"forge","minecraft":"1.21.1","version":"52.0.1"});
        assert!(publish_initial_runtime(&instance, &version, Some(&loader)).is_err());
        assert!(!instance.join("version.json").try_exists()?);
        assert_eq!(fs::read(&occupied)?, b"existing");
        fs::rename(&occupied, stage.join("external.json"))?;
        assert!(crate::library::needs_preparation_at(&instance)?);
        publish_initial_runtime(&instance, &version, Some(&loader))?;
        assert!(!crate::library::needs_preparation_at(&instance)?);
        assert_eq!(io::read_json(&instance.join("version.json"))?, version);
        assert_eq!(io::read_json(&occupied)?, loader);
        Ok(())
    }
}
