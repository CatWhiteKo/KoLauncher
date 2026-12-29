//! 本机实例库与偏好。主线程在配置目录写 launcher.json，安装线程只在数据目录发布实例文件。
pub(crate) mod backups;
pub(crate) mod folders;
pub(crate) mod network;
pub(crate) mod preferences;
pub(crate) mod servers;
pub(crate) mod history;
pub(crate) mod hibernate;
pub(crate) mod activity;
mod identity;
mod java_scope;
pub(crate) use java_scope::JavaScope;
mod shelf;
pub(crate) use shelf::Placement;
mod index;
mod names;
pub(crate) mod portable;
pub(crate) use names::publish_directory;

use crate::{
    account::Account,
    game::{self, LoaderSelection},
    global::{Global, Overrides},
    io,
    java::{self, Jvm},
    job::Job,
    mmc, packs,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    path::{Path, PathBuf},
};

#[derive(Clone, PartialEq, Eq)]
pub struct Instance {
    pub id: String,
    // 目录名负责路径定位，随机 UUID 随实例一起移动，用于关联偏好、时长与历史版本。
    pub uuid: String,
    pub name: String,
    pub version: String,
    pub loader: String,
    pub loader_version: String,
    // 仅限经验证的 Forge 与 LiteLoader 联用实例，独立 LiteLoader 仍显示为主加载器。
    pub extra_lite: Option<String>,
    pub path: PathBuf,
    // 与扫描快照绑定，不能在一次操作中途从原来的存档目录切换到另一套目录。
    game_folder: &'static str,
    // 休眠只收起游戏目录，MMC 入口、封面和 UUID 始终留在原位。
    sleep: Option<hibernate::State>,
    // 目录名和显示名都能重复使用，不能只按字符串判断确认框仍指向原来的存档。
    directory_id: Option<DirectoryId>,
    metadata_hash: [u8; 32],
}

fn directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && io::regular(&m))
}

/// 只在当前进程内比较目录身份，不将本机文件编号写入实例或公开配置。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct DirectoryId {
    volume: u64,
    index: u64,
    created: Option<std::time::SystemTime>,
}

/// 自身必须是普通目录。保留返回的父目录句柄时，Windows 不允许它在检查和回收之间被改名。
pub(crate) fn identify_directory(path: &Path) -> Result<(File, DirectoryId)> {
    let mut options = File::options();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        options
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
    }
    let handle = options.open(path)?;
    let metadata = handle.metadata()?;
    ensure!(
        metadata.is_dir() && io::regular(&metadata),
        "目录不是普通目录或已被替换。"
    );
    #[cfg(windows)]
    let (volume, index) = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: 只读取当前持有的目录句柄，输出结构体在调用期间有效并由本线程独占。
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error()).context("无法取得实例目录身份。");
        }
        (
            u64::from(info.dwVolumeSerialNumber),
            (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        )
    };
    #[cfg(unix)]
    let (volume, index) = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    };
    ensure!(index != 0, "文件系统未提供可核对的目录编号。");
    Ok((
        handle,
        DirectoryId {
            volume,
            index,
            created: metadata.created().ok(),
        },
    ))
}

impl Instance {
    pub(crate) fn load(path: PathBuf) -> Result<Self> {
        let id = path
            .file_name()
            .and_then(|v| v.to_str())
            .context("实例标识不可用。")?
            .to_owned();
        // 部分文件系统无法提供稳定编号，保留普通浏览与启动能力，仅在回收前要求身份完整。
        let directory_id = identify_directory(&path).ok().map(|(_, key)| key);
        let pack_bytes = io::read_limited(&path.join("mmc-pack.json"), io::MAX_CONFIG)?;
        let pack: Value = serde_json::from_slice(&pack_bytes).context("MMC 组件列表格式异常。")?;
        // MMC 会自动加入映射、LWJGL 和 Java 组件，数组顺序与是否已在其他启动器运行过有关。
        let mmc::pack::Components {
            mc: version,
            loader,
            loader_version,
            extra_lite,
        } = mmc::pack::parse(&pack)?;
        // 休眠时目录可能已不存在。必须记住原来的拼写，不能把 minecraft 唤醒到 .minecraft。
        let sleep = hibernate::inspect(&path);
        let game_folder = match &sleep {
            Some(state) => state.folder(),
            None => mmc::pack::game_folder(&path)?,
        };
        mmc::pack::check_patches(&path, &pack)?;
        let bytes = io::read_limited(&path.join("instance.cfg"), 256 * 1024)?;
        mmc::pack::check_type(&bytes)?;
        let name = mmc::instance_name(&bytes, &version)?;
        // 两份原始配置一起核对，包含启动器不解析的自定义字段，长度前缀避免两份文件拼接歧义。
        let mut digest = Sha256::new();
        digest.update((pack_bytes.len() as u64).to_le_bytes());
        digest.update(&pack_bytes);
        digest.update(&bytes);
        Ok(Self {
            id,
            // 只读取标识。扫描时首次登记由主线程执行，复核旧目标时不能偷偷补写新身份。
            uuid: identity::read(&path)?.unwrap_or_default(),
            name,
            version,
            loader,
            loader_version,
            extra_lite,
            path,
            game_folder,
            sleep,
            directory_id,
            metadata_hash: digest.finalize().into(),
        })
    }

    /// 封面读写只允许落到选中时的同一个实例。下载期间释放句柄，提交时再核对，
    /// 防止慢请求把图片写入已经移走、随后又被同名新实例占用的目录。
    pub(crate) fn cover_guard(&self) -> Result<(File, File)> {
        let folder = self.path.parent().context("实例目录无效。")?;
        let (parent, _) = identify_directory(folder)?;
        let (target, id) = identify_directory(&self.path)?;
        ensure!(
            self.directory_id == Some(id)
                && identity::read(&self.path)?.as_ref() == Some(&self.uuid),
            "实例已变化，请刷新后重试。"
        );
        Ok((parent, target))
    }

    /// 换版本或重命名显示标题时允许保留编辑状态，原目录被同名替换后旧窗口失效。
    pub(crate) fn same_directory(&self, other: &Self) -> bool {
        self.uuid == other.uuid
            && self.path == other.path
            && self.directory_id == other.directory_id
    }

    pub fn game_dir(&self) -> PathBuf {
        self.path.join(self.game_folder)
    }

    pub fn target(&self) -> packs::Target {
        packs::Target {
            path: self.path.clone(),
            game_folder: self.game_folder,
            mc: self.version.clone(),
            loader: self.loader.clone(),
            loader_version: self.loader_version.clone(),
        }
    }

    /// 只接受当前实例库的直接子目录。修复及回收都不跟随实例根、实例目录或游戏目录中的联接。
    pub(crate) fn read_target(&self, root: &Path) -> Result<Self> {
        let id = folders::key(root, &self.path)?;
        ensure!(
            directory(&self.path) && id == self.id,
            "实例目录已变化，请刷新。"
        );
        let game = self.game_dir();
        match fs::symlink_metadata(&game) {
            Ok(meta) => ensure!(meta.is_dir() && io::regular(&meta), "游戏目录无效。"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error).context("无法检查游戏目录。"),
        }
        let mut current = Self::load(self.path.clone())?;
        current.id = id;
        Ok(current)
    }

    /// 修复前和提交前都重新读取组件，外部改动过的实例必须刷新后再操作。
    pub fn check_repair_target(&self, root: &Path) -> Result<()> {
        let current = self.read_target(root)?;
        ensure!(!current.sleeping(), "请先唤醒实例再修复。");
        ensure!(
            self.same_directory(&current)
                && self.game_folder == current.game_folder
                && self.version == current.version
                && self.loader == current.loader
                && self.loader_version == current.loader_version
                && self.extra_lite == current.extra_lite,
            "实例组件已变化，请刷新后再修复。"
        );
        Ok(())
    }

    /// 新装整合包与直接放入实例库的 MultiMC / Prism 实例共用首次启动入口。
    pub(crate) fn needs_preparation(&self) -> Result<bool> {
        needs_preparation_at(&self.path)
    }

    /// 首次启动前即可管理整合包内容。此时仍须重新核对目录身份、实例配置及精确组件，
    /// 只有确实没有运行记录的实例才返回空值，已有记录仍按启动时的完整规则校验。
    pub(crate) fn content_metadata(&self, root: &Path) -> Result<Option<Value>> {
        if !self.needs_preparation()? {
            return self.metadata().map(Some);
        }
        ensure!(
            self.read_target(root)? == *self && directory(&self.game_dir()),
            "实例配置或目录已改变，请刷新实例库。"
        );
        Ok(None)
    }

    pub fn metadata(&self) -> Result<Value> {
        // 离线启动也只读取可信的本机版本清单。加载器缺失时不能以原版误开该存档。
        ensure!(
            directory(&self.path) && directory(&self.game_dir()),
            "实例目录已变化，请刷新。"
        );
        // 直接读取磁盘只得到目录名。附加库还需要按实际父目录重新生成扫描时的命名空间；
        // 主库和尚未发布的暂存实例仍使用原目录名，不要求暂存区提前登记到实例库。
        let mut current = Self::load(self.path.clone())?;
        if self.id.contains('/') {
            let parent = current.path.parent().context("实例目录没有上级目录。")?;
            current.id = folders::attached_key(parent, &current.id);
        }
        // 保留完整比较，目录身份、UUID、原始配置摘要、游戏目录及组件任何一项变化都须刷新。
        ensure!(
            current == *self,
            "实例配置已改变，请刷新实例库。"
        );
        let mut value = io::read_json(&self.path.join("version.json"))
            .context("缺少可用的本机版本清单，请先校验并修复实例。")?;
        ensure!(
            value["id"] == self.version,
            "实例的版本清单不一致，请修复游戏文件。"
        );
        let loader = self.path.join("loader.json");
        ensure!(
            loader.try_exists()? != self.loader.is_empty(),
            "实例的加载器清单与索引不一致。"
        );
        let object = value.as_object_mut().context("实例版本清单无效。")?;
        object.remove("koLoader");
        object.remove("koLoaderVersion");
        // 附加的 Tweaker 必须来自刚复核的 MMC 清单，不接受 version.json 自带的同名选项。
        object.remove("koLiteLoader");
        if let Some(version) = &self.extra_lite {
            object.insert("koLiteLoader".into(), json!(version));
        }
        if !self.loader.is_empty() {
            let lock = io::read_json(&loader)?;
            ensure!(
                lock["loader"] == self.loader
                    && lock["version"] == self.loader_version
                    && lock["minecraft"] == self.version,
                "实例加载器版本不符。"
            );
            object.insert("koLoader".into(), json!(self.loader));
            object.insert("koLoaderVersion".into(), json!(self.loader_version));
        }
        Ok(value)
    }

    /// 输入框和落盘共用校验，按 MMC 所使用的 QString 长度限制显示名。
    pub fn validate_name(title: &str) -> Result<()> {
        ensure!(
            !title.trim().is_empty() && title.encode_utf16().count() <= 64,
            "实例名称需要 1 至 64 个字符。"
        );
        ensure!(
            !title.contains(char::is_control),
            "实例名称不能包含控制字符。"
        );
        Ok(())
    }

    /// 新建时留空表示接受原有名称。只校验用户输入，保留来源提供的完整整合包标题。
    pub fn creation_name<'a>(draft: &'a str, default: &'a str) -> Result<&'a str> {
        let name = draft.trim();
        if name.is_empty() {
            return Ok(default.trim());
        }
        Self::validate_name(name)?;
        Ok(name)
    }
}

/// 两份运行记录均不存在才允许自动准备。只缺其一、路径异常或已有记录损坏时不能覆盖。
pub(crate) fn needs_preparation_at(path: &Path) -> Result<bool> {
    Ok(
        !game::checked_path(path, "version.json", false)?.try_exists()?
            && !game::checked_path(path, "loader.json", false)?.try_exists()?,
    )
}

/// 整合包按作者锁定的版本登记组件。清单不携带安装命令、仓库地址或本机路径。
pub(crate) fn component_index(id: &str, loader: &str, version: &str) -> Result<Value> {
    let mut parts = vec![json!({"uid":"net.minecraft","version":id,"important":true})];
    ensure!(
        loader.is_empty() == version.is_empty(),
        "加载器缺少精确版本。"
    );
    if !loader.is_empty() {
        parts
            .push(json!({"uid":mmc::pack::loader_uid(loader)?,"version":version,"important":true}));
    }
    let index = json!({"formatVersion":1,"components":parts});
    mmc::pack::parse(&index)?;
    Ok(index)
}

/// 手动安装或更换组件时仍从已经准备好的加载器文件推导实际版本。
pub fn stage_components(path: &Path, id: &str) -> Result<()> {
    let loader = path.join("loader.json");
    let index = if loader.try_exists()? {
        let meta = io::read_json(&loader)?;
        let key = meta["loader"].as_str().context("加载器标识缺失。")?;
        ensure!(
            meta["minecraft"] == id && !key.is_empty(),
            "加载器与游戏版本不符。"
        );
        component_index(
            id,
            key,
            meta["version"].as_str().context("加载器版本缺失。")?,
        )?
    } else {
        component_index(id, "", "")?
    };
    io::write_json(&path.join("mmc-pack.json"), &index)
}

/// 在暂存区先写入并回读 MMC 索引。只要有一步失败，就不会把半成品留在用户的实例列表中。
pub fn stage_instance(path: &Path, title: &str, id: &str) -> Result<()> {
    ensure!(
        directory(path) && directory(&path.join(".minecraft")),
        "发布目标不是有效的实例目录。"
    );
    mmc::save_instance(&path.join("instance.cfg"), None, title)?;
    stage_components(path, id)?;
    identity::initialize(path)?;
    Instance::load(path.to_owned())?.metadata()?;
    Ok(())
}

/// 整合包只登记声明式组件。重建实例配置，避免引入外部账号、启动命令和绝对路径。
pub(crate) fn stage_mmc(path: &Path, title: &str, document: &Value) -> Result<Instance> {
    ensure!(
        directory(path) && directory(&path.join(".minecraft")),
        "实例暂存目录异常。"
    );
    io::write_json(&path.join("mmc-pack.json"), document)?;
    mmc::save_instance(&path.join("instance.cfg"), None, title)?;
    identity::initialize(path)?;
    // 验证落盘索引与目录可由实例库读取。原版和加载器锁只能由首次启动或主动修复生成。
    let staged = Instance::load(path.to_owned())?;
    ensure!(staged.needs_preparation()?, "整合包不能预置本机运行记录。");
    Ok(staged)
}

/// 修复沿用原实例的 MMC 组件，不能把安装窗口的选择带过来或移除已经存在的加载器。
pub fn publish_repair(
    root: &Path,
    version: &Value,
    inst: &Instance,
    initial: bool,
    pending: Option<game::LoaderRepair>,
) -> Result<String> {
    inst.check_repair_target(root)?;
    ensure!(version["id"] == inst.version, "修复目标已变化。");
    let game = inst.game_dir();
    if !game.try_exists()? {
        fs::create_dir(&game)?;
    }
    ensure!(directory(&game), "游戏目录无效。");
    if initial {
        // 首次启动和对未准备实例的显式修复共用同一事务，不能覆盖外部程序刚写入的记录。
        ensure!(
            inst.needs_preparation()? && pending.is_some() != inst.loader.is_empty(),
            "首次准备的运行记录与实例组件不符。"
        );
        if let Some(loader) = pending {
            loader.publish(|_, lock| {
                packs::publish_initial_runtime(&inst.path, version, Some(lock))
            })?;
        } else {
            packs::publish_initial_runtime(&inst.path, version, None)?;
        }
    } else {
        // 已准备实例的手动修复沿用原子替换，验证通过的既有加载器无需改写。
        io::write_json(&inst.path.join("version.json"), version)?;
        if let Some(loader) = pending {
            loader.publish(io::write_json)?;
        }
    }
    Ok(inst.id.clone())
}

/// 新建游戏实例。先把原版清单、可选加载器和 MMC 组件写到同一暂存区，再一次性发布整个目录。
pub fn publish_game(
    root: &Path,
    version: &Value,
    name: &str,
    loader: Option<&LoaderSelection>,
    java: Option<&java::Runtime>,
    job: &Job,
) -> Result<String> {
    job.check()?;
    let id = version["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("缺少原版元数据。")?;
    // 显示名称和最终目录使用相同的输入，游戏依赖仍严格按原版版本号解析。
    let default = format!("Minecraft {id}");
    let title = Instance::creation_name(name, &default)?;
    let folder = folders::ensure_instances(root)?;

    // 暂存区根目录没有 mmc-pack.json。后台安装期间即使刷新实例库也不会看到半个实例。
    let staging = tempfile::Builder::new()
        .prefix(".ko-game-")
        .tempdir_in(&folder)?;
    let stage = staging.path().join("instance");
    let game = stage.join(".minecraft");
    fs::create_dir_all(&game)?;
    io::write_json(&stage.join("version.json"), version)?;

    // 只有手动选了加载器才安装。任何一步失败都回收本次暂存区，不把用户的选择降级成原版。
    let runtime = if let Some(selected) = loader {
        ensure!(!selected.version.is_empty(), "请选择具体的加载器版本。");
        job.progress("准备模组加载器", 0, 0);
        let runtime = game::prepare_loader(
            root,
            &game,
            id,
            selected.kind.id(),
            &selected.version,
            java,
            job,
        )?;
        job.check()?;
        // 安装器输出和用户点选的版本必须完全一致。预先创建常用目录，便于第一次启动前放入模组。
        let lock = io::read_json(&stage.join("loader.json"))?;
        ensure!(
            lock["loader"] == selected.kind.id()
                && lock["version"] == selected.version
                && lock["minecraft"] == id,
            "安装结果与所选的模组加载器不符。"
        );
        fs::create_dir(game.join("mods"))?;
        runtime
    } else {
        None
    };

    folders::apply_template(root, &game, job)?;
    let optifine = game::optifine::prepare(&stage, id, loader, job)?;
    game::optifine::publish(optifine, &game, || Ok(()))?;
    // 发布前写入标准 MMC 实例配置，并回读检查组件与锁定文件。
    job.check()?;
    job.progress("登记实例", 0, 0);
    stage_instance(&stage, title, id)?;
    let instance_id = publish_directory(&folder, &stage, title, job)?;
    // Forge 的补丁目录要在实例真正可见后才移交，失败或取消时由临时目录对象自动回收。
    if let Some(runtime) = runtime {
        let _path = runtime.keep();
    }
    Ok(instance_id)
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JavaConfig {
    global: PathBuf,
    instances: BTreeMap<String, PathBuf>,
    receipts: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_removal: Option<Pending>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Pending {
    receipt: String,
    entry: PathBuf,
}

/// 只记录需要收尾的偏好及原始摘要。即使启动器中途退出，也绝不根据配置文件再次执行目录移动。
#[derive(Clone, Serialize, Deserialize)]
struct PendingInstance {
    id: String,
    parent: String,
    fingerprint: String,
}

/// 配置中的待处理标识只能是一个完整目录名，绝不能把绝对路径、父目录或分隔符拼到实例库外。
fn instance_id(id: &str) -> bool {
    Path::new(id).file_name().and_then(|s| s.to_str()) == Some(id)
        && !id.contains('\0')
        && !(cfg!(windows) && (id.contains(':') || id.ends_with(['.', ' '])))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Config {
    // 所有可变路径及代理只属于本机，不能由整合包或实例覆盖。
    folders: folders::Folders,
    network: network::Network,
    behavior: preferences::Behavior,
    mod_preferences: packs::preferences::Preferences,
    // 界面语言保存在便携配置，与 Minecraft 客户端的语言选项相互独立。
    language: crate::locale::Language,
    // 系统通知需要用户显式开启，独立于实例和游戏内通知。
    notifications: bool,
    // 仅显式开启时在启动后查询官方正式版。
    check_launcher_updates: bool,
    accounts: Vec<Value>,
    // 只记录用户已确认、尚未完成移除的微软角色 UUID。重启后保留重试入口，不自动操作系统密钥环。
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pending_account_removals: BTreeSet<String>,
    // 仍使用同一个配置字段，统一手动选源保存布尔值，分类测速可为各类保存独立结果。
    mirror: crate::game::DownloadSources,
    // 并发数仅由启动器的全局下载设置指定，实例与导入的整合包不能影响请求数量。
    download_parallelism: usize,
    last_instance: String,
    // 本地服务端按导入顺序保存在启动器配置中，独立于客户端实例和游戏内的联机收藏。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    local_servers: Vec<servers::Server>,
    // 选择跟随稳定标识，改名或重新定位启动文件后仍可恢复原来的服务端。
    #[serde(skip_serializing_if = "String::is_empty")]
    last_local_server: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_instance_removal: Option<PendingInstance>,
    java: JavaConfig,
    jvm: Value,
    curseforge: Value,
    // 全局偏好与时长独立保存，打开设置期间结束的游戏不会被较早的设置草稿覆盖。
    game: Global,
    // 本机保存目录键与实例身份的绑定，外部改名和换入同名目录时先核对绑定再读取偏好。
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    instance_identities: BTreeMap<String, String>,
    // 只保存明确覆盖的字段，实例及整合包内的文件不能注入命令。
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    game_overrides: BTreeMap<String, Overrides>,
    play_seconds: BTreeMap<String, u64>,
    // 使用同一份原子配置提交汇总，防止统计与累计时长只写入一半。
    activity: activity::Preferences,
    // 分组、账号及排序按 UUID 保存，实例改名后仍然跟随原实例。
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    shelf: BTreeMap<String, Placement>,
    shelf_sort: usize,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl Default for Config {
    fn default() -> Self {
        // 对齐首次使用的行为，启动时不主动写空配置。
        Self {
            folders: Default::default(),
            network: Default::default(),
            behavior: Default::default(),
            mod_preferences: Default::default(),
            language: crate::locale::Language::default(),
            notifications: false,
            check_launcher_updates: false,
            accounts: vec![],
            pending_account_removals: BTreeSet::new(),
            mirror: crate::game::DownloadSources::Uniform(true),
            download_parallelism: io::DEFAULT_DOWNLOAD_PARALLELISM,
            last_instance: String::new(),
            local_servers: Vec::new(),
            last_local_server: String::new(),
            pending_instance_removal: None,
            java: JavaConfig::default(),
            jvm: json!({}),
            curseforge: json!({}),
            game: Global::default(),
            instance_identities: BTreeMap::new(),
            game_overrides: BTreeMap::new(),
            play_seconds: BTreeMap::new(),
            activity: activity::Preferences::default(),
            shelf: BTreeMap::new(),
            shelf_sort: 0,
            extra: Map::new(),
        }
    }
}

impl Config {
    /// 仅比较这个实例的偏好。配置没有关联记录时无需为回收操作新建 launcher.json。
    fn instance_fingerprint(&self, id: &str) -> Result<Option<String>> {
        let java = self.java.instances.get(id);
        let jvm = self.jvm.get("instances").and_then(|items| items.get(id));
        let selected = self.last_instance == id;
        let game = self.game_overrides.get(id);
        let seconds = self.play_seconds.get(id);
        let placement = self.instance_identities.get(id).and_then(|uuid| self.shelf.get(uuid));
        if java.is_none() && jvm.is_none() && !selected && seconds.is_none() && game.is_none() && placement.is_none() {
            return Ok(None);
        }
        // 只包含原始覆盖。其他实例或全局偏好改变不应阻止该实例的回收收尾。
        let fields = if let Some(placement) = placement {
            serde_json::to_vec(&(id, java, jvm, selected, seconds, game, placement))?
        } else {
            serde_json::to_vec(&(id, java, jvm, selected, seconds, game))?
        };
        Ok(Some(hex::encode(Sha256::digest(fields))))
    }

    /// 只摘掉当前实例对应的键，保留全局偏好、独立安装的 Java、账号、其他实例和未识别的扩展配置。
    fn forget_instance(&mut self, id: &str, next: &str) {
        if let Some(uuid) = self.instance_identities.remove(id) {
            self.shelf.remove(&uuid);
        }
        self.java.instances.remove(id);
        self.game_overrides.remove(id);
        self.play_seconds.remove(id);
        if let Some(instances) = self.jvm.get_mut("instances").and_then(Value::as_object_mut) {
            instances.remove(id);
        }
        if self.last_instance == id {
            self.last_instance = next.to_owned();
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Removal {
    pub id: String,
    pub entry: PathBuf,
    pub receipt: String,
    pub global: bool,
    pub direct: Vec<String>,
    pub inherited: Vec<String>,
    // 服务端允许重名、换入口。快照保留完整登记项，确认时连同路径、名称和绑定一起复核。
    pub(crate) direct_servers: Vec<servers::Server>,
    pub(crate) inherited_servers: Vec<servers::Server>,
}

/// 只有锁竞争才能触发重复启动唤醒。权限错误和文件系统异常仍交给正常的诊断流程。
#[derive(Debug)]
pub(crate) struct DirectoryInUse;

impl std::fmt::Display for DirectoryInUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("数据目录已占用，请检查是否已启动 KoLauncher。")
    }
}

impl std::error::Error for DirectoryInUse {}

pub struct Library {
    pub root: PathBuf,
    // 保存配置目录的绝对路径，读取、冲突检查、原子写入都从这里定位同一份文件。
    config_dir: PathBuf,
    pub instances: Vec<Instance>,
    // 目录快照和正在等待变化的任务始终对应当前这份实例列表。
    index: index::Index,
    pub accounts: Vec<Account>,
    config: Config,
    // 配置成功写盘后发布最新上限，正在等待网络的任务也会立即被唤醒。
    downloads: tokio::sync::watch::Sender<usize>,
    saved: Option<Value>,
    root_id: Option<DirectoryId>,
    _lock: File,
}

impl Library {
    /// Unix 唤醒端点只登记在已独占的锁文件，不能由另一个实例更换路径后写入外部文件。
    #[cfg(unix)]
    pub(crate) fn wake_lock(&self) -> &File {
        &self._lock
    }

    /// 数据和配置并列放在当前启动器旁，使用同一把锁保护这套实例与偏好。
    pub fn open_portable(base: &Path) -> Result<Self> {
        Self::open_dirs(base.join("data"), base.join("config"))
    }

    /// 部分单元测试预先在临时根目录构造实例和配置，仅在测试中允许共用该目录。
    #[cfg(test)]
    pub fn open(root: PathBuf) -> Result<Self> {
        Self::open_dirs(root.clone(), root)
    }

    fn open_dirs(root: PathBuf, config_dir: PathBuf) -> Result<Self> {
        // 目录不存在时创建，已有文件、链接或不可写位置直接报错，避免静默切换到其他库。
        for dir in [&root, &config_dir] {
            fs::create_dir_all(dir)
                .with_context(|| format!("无法创建启动器目录 {}。", dir.display()))?;
            ensure!(directory(dir), "启动器目录无效或为链接 {}。", dir.display());
        }
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(game::checked_path(&root, "launcher.lock", false)?)
            .with_context(|| format!("无法锁定数据目录 {}，请检查写入权限。", root.display()))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(DirectoryInUse.into()),
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(error).context("无法锁定启动器目录。");
            }
        }
        let path = game::checked_path(&config_dir, "launcher.json", false)?;
        let saved = read_config(&path)?;
        ensure!(
            saved
                .as_ref()
                .is_none_or(|doc| doc.is_object() && doc.get("java").is_none_or(Value::is_object)),
            "启动器或 Java 配置格式异常，请检查 launcher.json。"
        );
        let config: Config = serde_json::from_value(saved.clone().unwrap_or_else(|| json!({})))
            .context("配置文件格式无效，请检查 launcher.json。")?;
        // 任何后台预热和自动更新都必须先使用已验证的本机网络设置。
        config.network.activate()?;
        config.behavior.validate()?;
        // 只恢复合法身份。保留原始 JSON 快照，编辑其他配置时不重写无关字段。
        let accounts = config
            .accounts
            .iter()
            .filter(|row| row.is_object())
            .filter_map(|a| serde_json::from_value::<Account>(a.clone()).ok())
            .filter(Account::valid)
            .collect();
        let mut lib = Self {
            root_id: identify_directory(&root).ok().map(|(_, key)| key),
            root,
            config_dir,
            instances: vec![],
            index: index::Index::default(),
            accounts,
            // 即使手工修改配置，也不能让任务队列宽度为零或无限创建工作线程。
            downloads: tokio::sync::watch::Sender::new(
                config
                    .download_parallelism
                    .clamp(1, io::MAX_DOWNLOAD_PARALLELISM),
            ),
            config,
            saved,
            _lock: lock,
        };
        lib.bind_folders()?;
        // 已独占数据目录后才检查上次替换的日志，先恢复缺失目录，再让扫描器绑定偏好。
        if let Err(error) = history::recover(&lib.root) {
            // 损坏记录不能让整个实例库无法打开。保留日志并阻止新的替换，仍可到备份中心另存副本。
            eprintln!("无法自动还原中断前的实例，已保留原快照和替换日志，{error:#}");
        }
        lib.scan()?;
        if let Some(pending) = &lib.config.pending_instance_removal {
            // 检查真实路径而不是扫描列表。清单损坏导致未入列、权限不足或路径被替换时，都保留原偏好。
            let moved = folders::resolve(&lib.root, &pending.id).is_ok_and(|path| {
                // 切换主目录后，即便新目录没有同名实例，也不能据此判断原实例已回收。
                path.parent().is_some_and(|dir| folders::namespace(dir) == pending.parent)
                    && fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            });
            lib.finish_instance_removal(moved)?;
            lib.scan()?;
        }
        if let Some(pending) = lib.config.java.pending_removal.clone() {
            // 仅在回收已完成且登记、入口都相符时清理偏好。启动过程不会再次触发文件移动。
            let moved = lib
                .config
                .java
                .receipts
                .get(&pending.receipt)
                .and_then(|id| java::managed_path(id))
                .is_some_and(|path| {
                    path == pending.entry
                        && path.ancestors().nth(2).is_some_and(|home| {
                            home.parent().is_some_and(directory)
                                && fs::symlink_metadata(home)
                                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                        })
                });
            lib.finish_removal(moved)?;
        }
        // 先完成上次回收的配置收尾，再按实例的实际名称整理现有随机目录。
        lib.name_existing_instances()?;
        Ok(lib)
    }

    pub fn instance(&self, id: &str) -> Option<&Instance> {
        self.instances.iter().find(|i| i.id == id)
    }

    /// 主界面已确认操作并核对任务占用，这里只向系统回收站提交一个经过复核的实例目录。
    /// 不遍历存档、模组或链接，不会清理共享的版本、资源、依赖或加载器运行目录。
    pub fn remove_instance(&mut self, item: &Instance) -> Result<()> {
        self.recycle_instance(item, io::recycle)
    }

    /// 系统调用独立于状态提交，方便用独占临时目录模拟成功和失败，不触碰真实回收站。
    fn recycle_instance(
        &mut self,
        item: &Instance,
        recycle: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<()> {
        ensure!(
            self.instance(&item.id) == Some(item),
            "所选实例已变化，请刷新后重新确认。"
        );
        ensure!(
            self.config.pending_instance_removal.is_none(),
            "上一次实例回收记录尚未保存，请检查配置后重启。"
        );
        // 目录从已锁定的数据根及单个实例标识重新推导，禁止信任确认窗口传回的任意路径。
        let path = folders::resolve(&self.root, &item.id)?;
        let folder = folders::parent(&self.root, &path)?.to_owned();
        ensure!(
            self.root.is_absolute()
                && item.path == path
                && directory(&self.root)
                && directory(&folder),
            "实例所在的目录已变化，请刷新。"
        );
        // 目录校验和配置读取也可能遇到系统错误。保留错误链供日志使用，界面只展示操作建议。
        let (_root_guard, root_id) =
            identify_directory(&self.root).context("无法访问启动器数据目录，请检查权限。")?;
        let (_folder_guard, folder_id) =
            identify_directory(&folder).context("无法访问实例库，请检查目录权限。")?;
        let (target_guard, target_id) =
            identify_directory(&path).context("无法访问实例目录，请关闭占用它的程序后刷新。")?;
        ensure!(
            self.root_id == Some(root_id)
                && target_id.volume == folder_id.volume
                && item.directory_id == Some(target_id),
            "无法确认实例库或实例所在磁盘的身份，已保留原文件。"
        );
        // 组件和名称必须与用户确认的快照一致，不能用同名目录替代被移走的实例。
        ensure!(
            item.read_target(&self.root)
                .context("无法读取实例信息，请刷新后重试。")?
                == *item,
            "实例目录或 MMC 配置已变化，请刷新后重新确认。"
        );
        let config_path = game::checked_path(&self.config_dir, "launcher.json", false)?;
        ensure!(
            read_config(&config_path).context("无法读取启动器设置，请检查文件权限。")?
                == self.saved,
            "launcher.json 已被其他程序修改，请检查后重启。"
        );

        // 旧偏好保持不动，先持久化这次需要收尾的标识。配置不可写时在移动存档前就停止。
        if let Some(fingerprint) = self
            .config
            .instance_fingerprint(&item.id)
            .context("无法核对实例设置，请重启后重试。")?
        {
            self.mark_instance_removal(Some(PendingInstance {
                id: item.id.clone(),
                parent: folders::namespace(&folder),
                fingerprint,
            }))
            .context("无法保存回收记录，请检查启动器配置目录的写入权限。")?;
        }
        // 写配置期间外部程序也可能改变磁盘内容。真正移动前再核对边界、目录编号和组件快照。
        let result: Result<()> = (|| {
            let check = "无法核对实例目录或设置，请刷新后重试。";
            let actual_folder = fs::canonicalize(&folder).context(check)?;
            let actual = fs::canonicalize(&path).context(check)?;
            ensure!(
                folders::resolve(&self.root, &item.id).context(check)? == path
                    && actual == actual_folder.join(path.file_name().context(check)?)
                    && identify_directory(&self.root).context(check)?.1 == root_id
                    && identify_directory(&folder).context(check)?.1 == folder_id
                    && read_config(&config_path).context(check)? == self.saved
                    && item.read_target(&self.root).context(check)? == *item
                    && identify_directory(&actual).context(check)?.1 == target_id,
                "实例或配置已变化，已停止回收，请刷新后再试。"
            );
            // 至此才放开目标目录的改名限制，父目录仍受保护。系统回收站需要独占移动目标本身。
            drop(target_guard);
            recycle(&actual)?;
            ensure!(
                fs::symlink_metadata(&path)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
                "无法确认实例目录已移到回收站，请刷新后核对。"
            );
            Ok(())
        })();
        if result.is_ok() {
            // 只有系统确认成功才撤下对应实例。其他实例的顺序和快照保持原样。
            self.instances.retain(|instance| instance.id != item.id);
            self.index.forget(&item.path);
        }
        let saved = self.finish_instance_removal(result.is_ok());
        if let Err(error) = result {
            if let Err(cleanup) = saved {
                // 清理失败时禁止从原错误继续推断可以重试，交由启动时的恢复逻辑收尾。
                eprintln!("回收实例失败，{error:#}。清理回收记录失败，{cleanup:#}");
                anyhow::bail!("回收未完成，无法更新回收记录。请重启启动器后核对实例列表。");
            }
            return Err(error);
        }
        saved.context("实例已移到回收站，但设置未能更新。请重启启动器。")
    }

    /// 标记与回退只改动原始 JSON 的一个键，系统拒绝回收时连未填写的默认字段也不会被额外写入。
    fn mark_instance_removal(&mut self, pending: Option<PendingInstance>) -> Result<()> {
        let mut document = self.saved.clone().context("无法取得原始实例配置。")?;
        let fields = document.as_object_mut().context("实例配置不是有效对象。")?;
        if let Some(record) = &pending {
            fields.insert(
                "pendingInstanceRemoval".into(),
                serde_json::to_value(record)?,
            );
        } else {
            fields.remove("pendingInstanceRemoval");
        }
        self.write_config(document)?;
        self.config.pending_instance_removal = pending;
        Ok(())
    }

    /// 仅处理配置。即使回收后中途断电也不会再次操作文件，外部程序改过的偏好按当前内容保留。
    fn finish_instance_removal(&mut self, moved: bool) -> Result<()> {
        let Some(pending) = self.config.pending_instance_removal.clone() else {
            return Ok(());
        };
        if !moved
            || self.config.instance_fingerprint(&pending.id)?.as_ref() != Some(&pending.fingerprint)
        {
            return self.mark_instance_removal(None);
        }
        let next = self
            .instances
            .first()
            .map(|item| item.id.clone())
            .unwrap_or_default();
        let saved = self.edit(|config| {
            config.pending_instance_removal = None;
            config.forget_instance(&pending.id, &next);
        });
        if saved.is_err() {
            // 系统已经移动目录。立即同步内存列表，保留标记给下次启动恢复，避免又一次回收覆盖它。
            self.config.forget_instance(&pending.id, &next);
        }
        saved
    }

    pub fn last(&self) -> &str {
        &self.config.last_instance
    }
    /// 外部移走实例不会改写启动器配置。恢复选择时只接受仍在当前列表中的标识。
    pub fn default_instance_id(&self) -> &str {
        self.instance(self.last())
            .or(self.instances.first())
            .map_or("", |item| item.id.as_str())
    }

    pub(crate) fn auto_updates(&self) -> bool {
        self.config.check_launcher_updates
    }

    pub(crate) fn set_auto_updates(&mut self, enabled: bool) -> Result<()> {
        self.edit(|config| config.check_launcher_updates = enabled)
    }

    pub(crate) fn notifications(&self) -> bool {
        self.config.notifications
    }

    pub(crate) fn set_notifications(&mut self, enabled: bool) -> Result<()> {
        self.edit(|config| config.notifications = enabled)
    }

    pub fn language(&self) -> crate::locale::Language {
        self.config.language
    }

    pub fn set_language(&mut self, value: crate::locale::Language) -> Result<()> {
        // 配置原子写入成功后再切换显示，失败时保留原语言及控件选中状态。
        self.edit(|c| c.language = value)?;
        crate::locale::set_language(value);
        Ok(())
    }

    pub(crate) fn download_sources(&self) -> crate::game::DownloadSources {
        self.config.mirror
    }
    pub(crate) fn set_download_sources(&mut self, value: crate::game::DownloadSources) -> Result<()> {
        self.edit(|c| c.mirror = value)
    }

    pub fn download_parallelism(&self) -> usize {
        *self.downloads.borrow()
    }

    /// 为每个文件任务创建独立的接收端。不同任务读取变化时不会消耗对方的通知。
    pub(crate) fn download_limits(&self) -> tokio::sync::watch::Receiver<usize> {
        self.downloads.subscribe()
    }

    pub fn set_download_parallelism(&mut self, value: usize) -> Result<()> {
        ensure!(
            (1..=io::MAX_DOWNLOAD_PARALLELISM).contains(&value),
            "下载并发数超出范围。"
        );
        // 和下载源共用原子保存流程，写入失败时新任务继续使用上一次成功保存的设置。
        self.edit(|c| c.download_parallelism = value)
            .context("无法保存下载并发数。")?;
        // 无活动下载时也保留最新值。连续操作只需按最后一次选择调度，避免积压过期指令。
        self.downloads.send_replace(value);
        Ok(())
    }

    pub fn set_last(&mut self, id: &str) -> Result<()> {
        self.edit(|c| c.last_instance = id.to_owned())
    }

    pub fn global(&self) -> &Global {
        &self.config.game
    }

    /// 设置页只更新本机的游戏偏好，其余字段使用此刻最新的已提交快照。
    pub fn set_global(&mut self, value: &Global) -> Result<()> {
        value.validate_env()?;
        self.edit(|config| config.game = value.clone())
            .context("无法保存全局游戏设置。")
    }

    /// 界面直接读取覆盖状态，不能从当前值是否等于全局值反推玩家的选择。
    pub fn game_overrides(&self, id: &str) -> Option<&Overrides> {
        self.config.game_overrides.get(id)
    }

    /// 每次启动重新合并。返回独立的运行快照，使后续编辑不影响已启动的进程。
    pub fn game_options(&self, id: &str) -> Global {
        let global = self.global();
        self.game_overrides(id)
            .map_or_else(|| global.clone(), |value| value.effective(global))
    }

    /// 延时保存前确认目标仍是实例库中的原目录。文件选择器和编辑草稿都不能在实例消失后遗留命令。
    pub fn set_game_overrides(&mut self, id: &str, value: &Overrides) -> Result<()> {
        let item = self
            .instance(id)
            .context("实例已不存在，无法保存游戏设置。")?;
        ensure!(
            folders::resolve(&self.root, id)? == item.path
                && directory(&item.path)
                && identity::read(&item.path)?.as_ref() == Some(&item.uuid)
                && item.directory_id.is_none_or(|identity| {
                    identify_directory(&item.path).is_ok_and(|(_, current)| identity == current)
                }),
            "实例目录已变化，请刷新后再修改游戏设置。"
        );
        value.validate(self.global())?;
        self.edit(|config| {
            // 恢复最后一项继承时移除整条实例记录，不向磁盘写入全局默认值。
            if value == &Overrides::default() {
                config.game_overrides.remove(id);
            } else {
                config.game_overrides.insert(id.to_owned(), value.clone());
            }
        })
        .context("无法保存实例游戏设置。")
    }

    /// 不保存多余的总计字段。实例库按当前可见的实例集合累加，不受搜索筛选影响。
    pub fn play_seconds(&self, id: &str) -> u64 {
        self.config
            .play_seconds
            .get(id)
            .copied()
            .unwrap_or_default()
    }

    /// 只在真正启动过的游戏进程结束时提交一次，不能让被外部换入的同名目录继承本次时长。
    #[cfg(test)]
    pub fn record_play(&mut self, item: &Instance, seconds: u64) -> Result<()> {
        self.record_session(item, seconds, false, None)
    }

    pub(crate) fn record_session(&mut self, item: &Instance, seconds: u64, crashed: bool, sample: Option<activity::LaunchSample>) -> Result<()> {
        if self.config.activity.paused {
            return Ok(());
        }
        // 玩家可能在游戏运行时移动目录。按启动时的 UUID 查找最新名称，拒绝同名替身。
        let current = self
            .instances
            .iter()
            .find(|candidate| candidate.uuid == item.uuid)
            .context("实例目录已变化，未写入本次游戏时长。")?;
        let _guard = current.cover_guard()?;
        let id = current.id.clone();
        let date = activity::today()?.to_string();
        self.edit(|config| {
            config.activity.add(item, date, seconds, crashed);
            // 和游戏时长原子写入，同一轮退出不会留下半条记录。
            if let Some(sample) = sample {
                let history = config.activity.launches.entry(item.uuid.clone()).or_default();
                history.push(sample);
                history.drain(..history.len().saturating_sub(10));
            }
            let total = config.play_seconds.entry(id).or_default();
            *total = total.saturating_add(seconds);
        })
        .context("无法保存本次游戏时长。")
    }

    fn edit(&mut self, change: impl FnOnce(&mut Config)) -> Result<()> {
        // 在候选副本上操作。外部进程修改、序列化或原子替换失败时保留上一份内存与磁盘状态。
        let mut next = self.config.clone();
        change(&mut next);
        let value = serde_json::to_value(&next)?;
        if value == serde_json::to_value(&self.config)? {
            return Ok(());
        }
        self.write_config(value)?;
        self.config = next;
        Ok(())
    }

    /// 普通偏好编辑和回收标记都要先确认原始文档未被外部程序修改，成功替换后才能推进快照。
    fn write_config(&mut self, value: Value) -> Result<()> {
        let path = game::checked_path(&self.config_dir, "launcher.json", false)?;
        ensure!(
            read_config(&path)? == self.saved,
            "launcher.json 已被其他程序修改，请检查后重启。"
        );
        io::write_json(&path, &value)
            .with_context(|| format!("无法保存配置 {}。", path.display()))?;
        self.saved = Some(value);
        Ok(())
    }

    pub fn choose(&mut self, account: Account) -> Result<()> {
        ensure!(account.valid(), "玩家身份无效。");
        // 仅把本次核验的身份移到首位。其他条目的顺序、未知字段和暂时无法识别的记录保持原状。
        let mut values = self.config.accounts.clone();
        let mut active = serde_json::to_value(&account)?;
        values.retain(|value| {
            let same = value.is_object()
                && serde_json::from_value::<Account>(value.clone()).is_ok_and(|known| {
                    known.valid() && account.uuid.eq_ignore_ascii_case(&known.uuid)
                });
            if same && let (Some(old), Some(new)) = (value.as_object(), active.as_object_mut()) {
                for (k, v) in old {
                    new.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
            !same
        });
        values.insert(0, active);
        self.edit(|c| c.accounts = values)?;
        self.accounts
            .retain(|a| !a.uuid.eq_ignore_ascii_case(&account.uuid));
        self.accounts.insert(0, account);
        Ok(())
    }

    pub(crate) fn account_removal_pending(&self, user: &Account) -> bool {
        let pending = &self.config.pending_account_removals;
        !user.offline() && !pending.is_empty() && pending.contains(&user.uuid.to_ascii_lowercase())
    }

    /// 微软凭据与本机配置无法同时提交。先登记用户意图，成功清理凭据后再一并提交账号列表和绑定。
    pub(crate) fn forget_account(
        &mut self,
        user: &Account,
        forget_credentials: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        ensure!(user.valid() && self.accounts.first() == Some(user), "当前账号已经变化。");
        let uuid = user.uuid.to_ascii_lowercase();
        if !user.offline() {
            // 只在原文档增补移除标记，拒绝移除时可以原样回退，不为其他偏好写入缺省字段。
            let original = self.saved.clone().context("无法取得原始账号配置。")?;
            let mut document = original.clone();
            let mut pending = self.config.pending_account_removals.clone();
            let first_attempt = pending.insert(uuid.clone());
            document["pendingAccountRemovals"] = serde_json::to_value(&pending)?;
            // 即使重试时标记已存在，也要重新检查磁盘冲突及可写性，不能让 edit 的相等短路跳过检查。
            self.write_config(document)?;
            self.config.pending_account_removals = pending;

            // 首次被密钥环拒绝时撤销标记，保留账号、会话和绑定。已有标记则无法断定上次是否清理过，
            // 必须保留待处理状态，直到用户重试成功；密钥环报告条目不存在也视为清理完成。
            if let Err(error) = forget_credentials() {
                if first_attempt {
                    self.write_config(original).with_context(|| {
                        format!("{error} 未能撤销移除标记，请检查配置并重启后重试移除。")
                    })?;
                    self.config.pending_account_removals.remove(&uuid);
                }
                return Err(error);
            }
        }

        // 离线角色无需中间状态。遍历全部实例偏好，包括休眠实例及暂时未挂载的附加库。
        let saved = self.edit(|config| {
            config.accounts.retain(|row| {
                !serde_json::from_value::<Account>(row.clone())
                    .is_ok_and(|known| known.valid() && known.uuid.eq_ignore_ascii_case(&user.uuid))
            });
            for placement in config.shelf.values_mut() {
                placement.invalidate_account(user);
            }
            config.pending_account_removals.remove(&uuid);
        });
        if user.offline() {
            saved?;
        } else {
            saved.context("微软凭据已清除，本机账号移除未完成。请检查配置并重启后在账号中心重试移除。")?;
        }
        // 最后一步失败时仍保留原条目和待处理标记，只有完整提交后才切换当前角色。
        self.accounts
            .retain(|known| !known.uuid.eq_ignore_ascii_case(&user.uuid));
        Ok(())
    }

    pub fn options(&self) -> packs::Options {
        let c = &self.config.curseforge;
        packs::Options {
            preferences: self.mod_preferences().clone(),
            match_modrinth: c["matchModrinth"].as_bool().unwrap_or(true),
            watch_downloads: c["watchDownloads"].as_bool().unwrap_or(true),
            directory: PathBuf::from(c["directory"].as_str().unwrap_or("")),
        }
    }

    pub fn set_options(&mut self, v: &packs::Options) -> Result<()> {
        ensure!(
            self.config.curseforge.is_object(),
            "CurseForge 全局配置格式异常。"
        );
        self.edit(|c| {
            c.curseforge["matchModrinth"] = json!(v.match_modrinth);
            c.curseforge["watchDownloads"] = json!(v.watch_downloads);
            c.curseforge["directory"] = json!(v.directory);
        })
    }

    pub fn jvm(&self, id: &str) -> Result<Jvm> {
        let j = &self.config.jvm;
        ensure!(
            j.is_object() && (id.is_empty() || j.get("instances").is_none_or(Value::is_object)),
            "JVM 配置格式异常。"
        );
        let scope = if id.is_empty() {
            j.get("global")
        } else {
            j["instances"].get(id)
        };
        // 结构体反序列化也支持数组；先明确校验 JSON 对象才能安全地进行局部键值编辑。
        ensure!(
            scope.is_none_or(|v| v.is_object() && v.get("memory").is_none_or(Value::is_object)),
            "JVM 配置或内存设置不是有效对象。"
        );
        let value: Jvm = serde_json::from_value(scope.cloned().unwrap_or_else(|| json!({})))
            .context("JVM 配置字段格式异常。")?;
        Ok(if id.is_empty() {
            value.effective(&Jvm::default())
        } else {
            value
        })
    }

    pub fn set_jvm(&mut self, id: &str, v: &Jvm) -> Result<()> {
        self.jvm(id)?;
        v.build()?;
        self.edit(|c| {
            // 两项可分别继承。只更新用户管理的键，保留未识别字段。
            let scope = if id.is_empty() {
                &mut c.jvm["global"]
            } else {
                &mut c.jvm["instances"][id]
            };
            if scope.is_null() {
                *scope = json!({});
            }
            if let Some(m) = v.memory {
                // 只保存唯一的分配值，移除已取消的独立字段，保留其他扩展配置。
                scope["memory"]["maximumMiB"] = json!(m.mib);
                if let Some(memory) = scope["memory"].as_object_mut() {
                    memory.remove("initialMiB");
                }
            } else if let Some(o) = scope.as_object_mut() {
                o.remove("memory");
            }
            if let Some(a) = &v.arguments {
                scope["arguments"] = json!(a);
            } else if let Some(o) = scope.as_object_mut() {
                o.remove("arguments");
            }
            if !id.is_empty()
                && scope.as_object().is_some_and(Map::is_empty)
                && let Some(o) = c.jvm["instances"].as_object_mut()
            {
                o.remove(id);
            }
        })
    }

    pub fn choice(&self, id: &str) -> Option<&Path> {
        let j = &self.config.java;
        if id.is_empty() {
            Some(&j.global)
        } else {
            j.instances.get(id)
        }
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::as_path)
    }

    /// 首页与启动任务使用相同的手选顺序。保留全局候选，以便实例路径失效时继续核验。
    pub(crate) fn java_preferences(&self, id: &str) -> impl Iterator<Item = &Path> {
        self.choice(id)
            .filter(|_| !id.is_empty())
            .into_iter()
            .chain(self.choice(""))
    }

    pub fn locations(&self) -> Vec<PathBuf> {
        std::iter::once("")
            .chain(self.instances.iter().map(|i| i.id.as_str()))
            .filter_map(|id| self.choice(id).map(Path::to_owned))
            .collect()
    }

    pub fn set_java(&mut self, id: &str, entry: Option<&Path>) -> Result<()> {
        ensure!(
            id.is_empty() || self.instance(id).is_some(),
            "原实例已经不存在。"
        );
        ensure!(
            !self
                .config
                .java
                .pending_removal
                .as_ref()
                .is_some_and(|p| entry.is_some_and(|v| java::references(v, &p.entry))),
            "该 Java 正在移到回收站。"
        );
        self.edit(|c| {
            if id.is_empty() {
                c.java.global = entry.unwrap_or(Path::new("")).to_owned();
            } else if let Some(path) = entry {
                c.java.instances.insert(id.into(), path.to_owned());
            } else {
                c.java.instances.remove(id);
            }
        })
    }

    pub fn register(&mut self, receipt: String, id: String) -> Result<()> {
        self.edit(|c| {
            c.java.receipts.insert(receipt, id);
        })
    }

    // 体检任务只接收已登记的构建快照，不读取其他全局偏好。
    pub(crate) fn java_receipts(&self) -> BTreeMap<String, String> {
        self.config.java.receipts.clone()
    }

    pub fn known(&self, id: &str) -> bool {
        self.config.java.receipts.values().any(|known| known == id)
    }

    /// 持久化意图覆盖后台移动和失败后等待写回的整个区间，不能只看后台任务是否还在。
    pub(crate) fn java_removal_pending(&self) -> bool {
        self.config.java.pending_removal.is_some()
    }

    pub fn removal(&self, id: &str, receipt: &str) -> Option<Removal> {
        let j = &self.config.java;
        if j.receipts.get(receipt)? != id {
            return None;
        }
        let entry = java::managed_path(id)?;
        let global = java::references(&j.global, &entry);
        let mut direct = vec![];
        let mut inherited = vec![];
        // 记录受影响的所有实例，手动改选或实例列表变化后不可沿用旧确认。
        for (key, path) in &j.instances {
            if java::references(path, &entry) {
                direct.push(key.clone());
            }
        }
        if global {
            for item in &self.instances {
                if self.choice(&item.id).is_none() {
                    inherited.push(item.id.clone());
                }
            }
        }
        // 独立指定优先于全局；两组互斥，按登记顺序展示，不访问服务端目录或执行 Java。
        let mut direct_servers = Vec::new();
        let mut inherited_servers = Vec::new();
        for server in self.servers() {
            match server.java.as_deref() {
                Some(path) if java::references(path, &entry) => direct_servers.push(server.clone()),
                None if global => inherited_servers.push(server.clone()),
                _ => {}
            }
        }
        Some(Removal {
            id: id.into(),
            entry,
            receipt: receipt.into(),
            global,
            direct,
            inherited,
            direct_servers,
            inherited_servers,
        })
    }

    pub fn begin_removal(&mut self, plan: &Removal) -> Result<()> {
        // 上一次回收成功但配置落盘失败时保留原意图，不能被另一次请求覆盖。
        ensure!(
            self.config.java.pending_removal.is_none(),
            "上一次 Java 回收记录尚未保存，请稍后重试。"
        );
        ensure!(
            self.removal(&plan.id, &plan.receipt).as_ref() == Some(plan),
            "Java 使用范围已变化，请重新确认。"
        );
        self.edit(|c| {
            c.java.pending_removal = Some(Pending {
                receipt: plan.receipt.clone(),
                entry: plan.entry.clone(),
            })
        })
    }

    pub fn finish_removal(&mut self, moved: bool) -> Result<()> {
        self.edit(|c| {
            let j = &mut c.java;
            if let Some(plan) = j.pending_removal.take()
                && moved
            {
                j.receipts.remove(&plan.receipt);
                if java::references(&j.global, &plan.entry) {
                    j.global.clear();
                }
                j.instances
                    .retain(|_, path| !java::references(path, &plan.entry));
                // 与全局和实例偏好一次落盘。失败不动绑定，重启补写也只清理仍指向旧安装的独立路径。
                for server in &mut c.local_servers {
                    if server
                        .java
                        .as_deref()
                        .is_some_and(|path| java::references(path, &plan.entry))
                    {
                        server.java = None;
                    }
                }
            }
        })
    }
}

fn read_config(path: &Path) -> Result<Option<Value>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
        Ok(_) => Ok(Some(io::read_json(path)?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recycle_only_confirmed_instance_and_keep_other_preferences() -> Result<()> {
        // 只在本用例的临时目录内创建两个同名实例及共享文件。以同盘改名模拟回收，不调用系统回收站。
        let temp = tempfile::tempdir()?;
        // 复用正式的目录布局，核对配置与实例的读取、保存及重启恢复始终指向同一套文件。
        let root = temp.path().join("data");
        let folder = root.join("instances");
        let world = Path::new(".minecraft/saves/测试世界/level.dat");
        for id in ["one", "two"] {
            let target = folder.join(id);
            fs::create_dir_all(target.join(world).parent().unwrap())?;
            fs::write(target.join(world), id)?;
            io::write_json(&target.join("version.json"), &json!({"id":"1.21.1"}))?;
            stage_instance(&target, "同名实例", "1.21.1")?;
        }
        let shared = root.join("shared");
        fs::write(&shared, b"shared")?;
        let config = temp.path().join("config/launcher.json");
        io::write_json(
            &config,
            &json!({
                "lastInstance":"one",
                "java":{"instances":{"one":"first","two":"second"}},
                "jvm":{"instances":{"one":{"arguments":"-ea"},"two":{"arguments":"-esa"}}},
                "extension":{"keep":true}
            }),
        )?;
        let mut original = io::read_json(&config)?;
        let mut lib = Library::open_portable(temp.path())?;
        // 首次扫描只补齐身份索引。以登记完成后的磁盘状态为准，失败回收不得再更改配置。
        original["instanceIdentities"] = serde_json::to_value(&lib.config.instance_identities)?;
        assert_eq!(lib.root, root);
        assert!(root.join("launcher.lock").is_file());
        assert!(Library::open_portable(temp.path()).is_err());
        let first = lib.instance("one").unwrap().clone();
        // 系统拒绝移动时，列表、原件及原有偏好都应保持可用，不能退回永久删除。
        let failed = lib.recycle_instance(&first, |_| anyhow::bail!("模拟系统拒绝回收"));
        assert!(failed.is_err() && lib.instance("one").is_some());
        assert_eq!(lib.last(), "one");
        assert_eq!(lib.choice("one"), Some(Path::new("first")));
        assert_eq!(lib.jvm("one")?.arguments.as_deref(), Some("-ea"));
        assert_eq!(fs::read(first.path.join(world))?, b"one");
        assert_eq!(io::read_json(&config)?, original);

        // 修改第一项时不影响同名的第二个实例。即使宽度恰好等于原全局值，明确覆盖也应生效。
        let width = lib.global().width;
        let mut local = Overrides {
            width: Some(width),
            pre_launch: Some(String::new()),
            ..Overrides::default()
        };
        lib.set_game_overrides("one", &local)?;
        let mut global = lib.global().clone();
        global.width = 1280;
        global.height = 720;
        global.pre_launch = "global-hook".into();
        lib.set_global(&global)?;
        let options = lib.game_options("one");
        assert_eq!((options.width, options.height), (width, 720));
        assert!(options.pre_launch.is_empty() && lib.game_options("two") == global);
        // 只落盘独立项。恢复继承后移除整条记录，再保留不同设置检查后面的正常回收和中断恢复。
        assert_eq!(
            io::read_json(&config)?["gameOverrides"]["one"],
            json!({"width":width,"preLaunch":""})
        );
        lib.set_game_overrides("one", &Overrides::default())?;
        assert!(io::read_json(&config)?.get("gameOverrides").is_none());
        lib.set_game_overrides("one", &local)?;
        local.width = Some(1024);
        lib.set_game_overrides("two", &local)?;

        // 同名且配置完全相同的替身也不能通过确认，物理目录编号必须与快照一致。
        let held = root.join("held");
        fs::rename(&first.path, &held)?;
        fs::create_dir(&first.path)?;
        for file in ["mmc-pack.json", "instance.cfg"] {
            fs::copy(held.join(file), first.path.join(file))?;
        }
        assert!(
            lib.recycle_instance(&first, |_| unreachable!("不可回收替身"))
                .is_err()
        );
        fs::rename(&first.path, root.join("replacement"))?;
        fs::rename(&held, &first.path)?;

        // 成功回收只移动目标目录，存档完整，剩余实例与共享内容不受影响。
        let recycled = root.join("mock-recycle");
        lib.recycle_instance(&first, |path| {
            fs::rename(path, &recycled)?;
            Ok(())
        })?;
        assert_eq!(fs::read(recycled.join(world))?, b"one");
        assert_eq!(fs::read(folder.join("two").join(world))?, b"two");
        assert_eq!(fs::read(shared)?, b"shared");
        drop(lib);
        assert!(!root.join("launcher.json").exists());
        let mut reopened = Library::open_portable(temp.path())?;
        assert_eq!(reopened.last(), "two");
        assert!(reopened.instance("one").is_none());
        assert!(reopened.choice("one").is_none());
        assert_eq!(reopened.jvm("one")?, Jvm::default());
        assert!(reopened.game_overrides("one").is_none());
        assert_eq!(reopened.game_options("two").width, 1024);
        assert_eq!(reopened.choice("two"), Some(Path::new("second")));
        assert_eq!(reopened.jvm("two")?.arguments.as_deref(), Some("-esa"));
        assert_eq!(io::read_json(&config)?["extension"]["keep"], true);

        // 模拟另一程序恰在系统完成目录移动后修改全局配置。不能强行覆盖，重启只补做偏好清理。
        let second = reopened.instance("two").unwrap().clone();
        let moved = root.join("mock-recycle-second");
        let interrupted = reopened.recycle_instance(&second, |path| {
            fs::rename(path, &moved)?;
            let mut external = io::read_json(&config)?;
            external["extension"]["changed"] = json!(true);
            io::write_json(&config, &external)
        });
        assert!(interrupted.is_err() && reopened.instances.is_empty());
        assert!(reopened.last().is_empty());
        assert!(
            io::read_json(&config)?
                .get("pendingInstanceRemoval")
                .is_some()
        );
        drop(reopened);
        let recovered = Library::open_portable(temp.path())?;
        assert!(recovered.last().is_empty() && recovered.choice("two").is_none());
        assert_eq!(recovered.jvm("two")?, Jvm::default());
        let document = io::read_json(&config)?;
        assert!(document.get("gameOverrides").is_none());
        assert_eq!(document["extension"]["changed"], true);
        assert!(document.get("pendingInstanceRemoval").is_none());
        assert_eq!(fs::read(moved.join(world))?, b"two");
        Ok(())
    }

    #[test]
    fn install_choice_is_committed_only_after_the_loader_is_ready() -> Result<()> {
        // 使用最小原版清单，覆盖两条发布分支。所有实例均在本次独占的临时目录内，不发出网络请求。
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let context = egui::Context::default();
        let version = json!({"id":"1.21.1"});
        let plain = publish_game(
            root,
            &version,
            "",
            None,
            None,
            &Job::new(&context, "纯原版"),
        )?;
        assert_eq!(plain, "Minecraft 1.21.1");
        let folder = root.join("instances");
        let item = Instance::load(folder.join(&plain))?;
        assert!(item.loader.is_empty() && !item.path.join("loader.json").exists());
        assert_eq!(item.metadata()?, version);

        // Forge 缺少必须的 Java 时应直接失败，不得降级成第二个原版，也不能残留暂存目录。
        let selected = LoaderSelection {
            kind: game::ModLoader::Forge,
            version: "52.1.20".to_owned(),
            optifine: None,
        };
        let result = publish_game(
            root,
            &version,
            "测试服",
            Some(&selected),
            None,
            &Job::new(&context, "Forge"),
        );
        assert!(result.is_err());
        assert_eq!(fs::read_dir(&folder)?.count(), 1);
        assert_eq!(Instance::load(folder.join(plain))?.metadata()?, version);
        // 自定义名称只改变实例标题和目录，不应改变原版版本或覆盖先前的安装。
        let custom = publish_game(
            root,
            &version,
            "  我的生存服  ",
            None,
            None,
            &Job::new(&context, "自定义名称"),
        )?;
        assert_eq!(custom, "我的生存服");
        let item = Instance::load(folder.join(&custom))?;
        assert_eq!(item.name, custom);
        assert_eq!(item.metadata()?, version);
        assert!(Instance::creation_name(&"界".repeat(65), "Minecraft 1.21.1").is_err());
        Ok(())
    }
}
