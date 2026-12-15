//! 本机实例库与偏好。数据目录只有主线程写 launcher.json，安装线程只发布实例文件。
mod index;
mod names;
pub(crate) use names::publish_directory;

use crate::{
    account::Account,
    game::{self, LoaderSelection},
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
    collections::BTreeMap,
    fs::{self, File},
    path::{Path, PathBuf},
};

#[derive(Clone, PartialEq, Eq)]
pub struct Instance {
    pub id: String,
    pub name: String,
    pub version: String,
    pub loader: String,
    pub loader_version: String,
    pub path: PathBuf,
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

pub(crate) fn loader_uid(loader: &str) -> Result<&'static str> {
    // 组件只接受正式支持的加载器。实例文件不能向启动参数注入任意入口。
    Ok(match loader {
        "fabric" => "net.fabricmc.fabric-loader",
        "quilt" => "org.quiltmc.quilt-loader",
        "forge" => "net.minecraftforge",
        "neoforge" => "net.neoforged",
        _ => anyhow::bail!("不支持的加载器。"),
    })
}

impl Instance {
    fn load(path: PathBuf) -> Result<Self> {
        let id = path
            .file_name()
            .and_then(|v| v.to_str())
            .context("实例标识不可用。")?
            .to_owned();
        // 部分文件系统无法提供稳定编号，保留普通浏览与启动能力，仅在回收前要求身份完整。
        let directory_id = identify_directory(&path).ok().map(|(_, key)| key);
        let pack_bytes = io::read_limited(&path.join("mmc-pack.json"), io::MAX_CONFIG)?;
        let pack: Value = serde_json::from_slice(&pack_bytes).context("MMC 组件列表格式异常。")?;
        let parts = pack["components"].as_array().context("组件列表缺失。")?;
        ensure!(
            pack["formatVersion"] == 1
                && (1..=2).contains(&parts.len())
                && parts[0]["uid"] == "net.minecraft"
                && parts.iter().all(|p| p["disabled"] != true),
            "游戏组件不受支持。"
        );
        let version = parts[0]["version"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("缺少游戏版本。")?
            .to_owned();
        // 如果有第二个组件，实际加载器及精确版本必须和 MMC 索引相符。
        let (mut loader, mut loader_version) = (String::new(), String::new());
        if let Some(extra) = parts.get(1) {
            loader = extra["koLoader"]
                .as_str()
                .context("加载器字段缺失。")?
                .into();
            loader_version = extra["version"]
                .as_str()
                .filter(|s| !s.is_empty())
                .context("加载器版本缺失。")?
                .into();
            ensure!(
                extra["uid"] == loader_uid(&loader)?,
                "加载器组件与索引不符。"
            );
        }
        let bytes = io::read_limited(&path.join("instance.cfg"), 256 * 1024)?;
        let name = mmc::instance_name(&bytes, &version)?;
        // 两份原始配置一起核对，包含启动器不解析的自定义字段，长度前缀避免两份文件拼接歧义。
        let mut digest = Sha256::new();
        digest.update((pack_bytes.len() as u64).to_le_bytes());
        digest.update(&pack_bytes);
        digest.update(&bytes);
        Ok(Self {
            id,
            name,
            version,
            loader,
            loader_version,
            path,
            directory_id,
            metadata_hash: digest.finalize().into(),
        })
    }

    pub fn game_dir(&self) -> PathBuf {
        self.path.join(".minecraft")
    }

    pub fn target(&self) -> packs::Target {
        packs::Target {
            path: self.path.clone(),
            mc: self.version.clone(),
            loader: self.loader.clone(),
            loader_version: self.loader_version.clone(),
        }
    }

    /// 只接受当前实例库的直接子目录。修复及回收都不跟随实例根、实例目录或游戏目录中的联接。
    fn read_target(&self, root: &Path) -> Result<Self> {
        let folder = root.join("instances");
        ensure!(
            directory(&folder) && directory(&self.path) && self.path.parent() == Some(&folder),
            "实例目录已变化，请刷新。"
        );
        let game = self.game_dir();
        match fs::symlink_metadata(&game) {
            Ok(meta) => ensure!(meta.is_dir() && io::regular(&meta), "游戏目录无效。"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error).context("无法检查游戏目录。"),
        }
        Self::load(self.path.clone())
    }

    /// 修复前和提交前都重新读取组件，外部改动过的实例必须刷新后再操作。
    pub fn check_repair_target(&self, root: &Path) -> Result<()> {
        let current = self.read_target(root)?;
        ensure!(
            self.version == current.version
                && self.loader == current.loader
                && self.loader_version == current.loader_version,
            "实例组件已变化，请刷新后再修复。"
        );
        Ok(())
    }

    pub fn metadata(&self) -> Result<Value> {
        // 离线启动也只读取可信的本机版本清单。加载器缺失时不能以原版误开该存档。
        ensure!(
            directory(&self.path) && directory(&self.game_dir()),
            "实例目录已变化，请刷新。"
        );
        let mut value = io::read_json(&self.path.join("version.json"))?;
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

/// 只从本次准备完毕的加载器文件推导组件，索引格式与上游 MMC 一致。
pub fn stage_components(path: &Path, id: &str) -> Result<()> {
    let mut parts = vec![json!({"uid":"net.minecraft","version":id,"important":true})];
    let loader = path.join("loader.json");
    if loader.try_exists()? {
        let meta = io::read_json(&loader)?;
        let key = meta["loader"].as_str().context("加载器标识缺失。")?;
        ensure!(
            meta["minecraft"] == id && meta["version"].as_str().is_some_and(|v| !v.is_empty()),
            "加载器与游戏版本不符。"
        );
        parts.push(json!({"uid":loader_uid(key)?,"version":meta["version"],"koLoader":key,"important":true}));
    }
    io::write_json(
        &path.join("mmc-pack.json"),
        &json!({"formatVersion":1,"components":parts}),
    )
}

/// 在暂存区先写入并回读 MMC 索引。只要有一步失败，就不会把半成品留在用户的实例列表中。
pub fn stage_instance(path: &Path, title: &str, id: &str) -> Result<()> {
    ensure!(
        directory(path) && directory(&path.join(".minecraft")),
        "发布目标不是有效的实例目录。"
    );
    mmc::save_instance(&path.join("instance.cfg"), None, title)?;
    stage_components(path, id)?;
    Instance::load(path.to_owned())?.metadata()?;
    Ok(())
}

/// 修复沿用原实例的 MMC 组件，不能把安装窗口的选择带过来或移除已经存在的加载器。
pub fn publish_repair(root: &Path, version: &Value, inst: &Instance) -> Result<String> {
    inst.check_repair_target(root)?;
    ensure!(version["id"] == inst.version, "修复目标已变化。");
    let game = inst.game_dir();
    if !game.try_exists()? {
        fs::create_dir(&game)?;
    }
    ensure!(directory(&game), "游戏目录无效。");
    io::write_json(&inst.path.join("version.json"), version)?;
    Ok(inst.id.clone())
}

/// 新建游戏实例。先把原版清单、可选加载器和 MMC 组件写到同一暂存区，再一次性发布整个目录。
pub fn publish_game(
    root: &Path,
    version: &Value,
    name: &str,
    loader: Option<&LoaderSelection>,
    java: Option<&Path>,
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
    let folder = root.join("instances");
    fs::create_dir_all(&folder)?;
    ensure!(directory(&folder), "实例库不允许使用目录联接。");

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

    // stage_instance 通过已保留的 MMC 接口写入实例配置，并回读检查组件与锁定文件。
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
    accounts: Vec<Value>,
    mirror: bool,
    last_instance: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_instance_removal: Option<PendingInstance>,
    java: JavaConfig,
    jvm: Value,
    curseforge: Value,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl Default for Config {
    fn default() -> Self {
        // 对齐首次使用的行为，启动时不主动写空配置。
        Self {
            accounts: vec![],
            mirror: true,
            last_instance: String::new(),
            pending_instance_removal: None,
            java: JavaConfig::default(),
            jvm: json!({}),
            curseforge: json!({}),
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
        if java.is_none() && jvm.is_none() && !selected {
            return Ok(None);
        }
        let fields = serde_json::to_vec(&(id, java, jvm, selected))?;
        Ok(Some(hex::encode(Sha256::digest(fields))))
    }

    /// 只摘掉当前实例对应的键，保留全局偏好、独立安装的 Java、账号、其他实例和未识别的扩展配置。
    fn forget_instance(&mut self, id: &str, next: &str) {
        self.java.instances.remove(id);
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
}

pub struct Library {
    pub root: PathBuf,
    pub instances: Vec<Instance>,
    // 目录快照和正在等待变化的任务始终对应当前这份实例列表。
    index: index::Index,
    pub accounts: Vec<Account>,
    config: Config,
    saved: Option<Value>,
    root_id: Option<DirectoryId>,
    _lock: File,
}

impl Library {
    pub fn open(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root).context("无法创建启动器数据目录。")?;
        ensure!(directory(&root), "启动器数据目录无效。");
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join("launcher.lock"))?;
        lock.try_lock()
            .map_err(|_| anyhow::anyhow!("数据目录已占用，请检查是否已启动 KoLauncher。"))?;
        let path = root.join("launcher.json");
        let saved = read_config(&path)?;
        ensure!(
            saved
                .as_ref()
                .is_none_or(|doc| doc.is_object() && doc.get("java").is_none_or(Value::is_object)),
            "启动器或 Java 配置格式异常，请检查 launcher.json。"
        );
        let config: Config = serde_json::from_value(saved.clone().unwrap_or_else(|| json!({})))
            .context("配置文件格式无效，请检查 launcher.json。")?;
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
            instances: vec![],
            index: index::Index::default(),
            accounts,
            config,
            saved,
            _lock: lock,
        };
        lib.scan()?;
        if let Some(pending) = &lib.config.pending_instance_removal {
            // 检查真实路径而不是扫描列表。清单损坏导致未入列、权限不足或路径被替换时，都保留原偏好。
            let folder = lib.root.join("instances");
            let moved = instance_id(&pending.id)
                && directory(&folder)
                && fs::symlink_metadata(folder.join(&pending.id))
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
            lib.finish_instance_removal(moved)?;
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
        self.recycle_instance(item, |path| {
            trash::delete(path)
                .context("无法将实例移到系统回收站，请检查目录占用、权限和回收站状态。")
        })
    }

    /// 系统调用独立于状态提交，方便用独占临时目录模拟成功和失败，不触碰真实回收站。
    fn recycle_instance(
        &mut self,
        item: &Instance,
        recycle: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<()> {
        ensure!(
            instance_id(&item.id) && self.instance(&item.id) == Some(item),
            "所选实例已变化，请刷新后重新确认。"
        );
        ensure!(
            self.config.pending_instance_removal.is_none(),
            "上一次实例回收记录尚未保存，请检查配置后重启。"
        );
        // 目录从已锁定的数据根及单个实例标识重新推导，禁止信任确认窗口传回的任意路径。
        let folder = self.root.join("instances");
        let path = folder.join(&item.id);
        ensure!(
            self.root.is_absolute()
                && item.path == path
                && directory(&self.root)
                && directory(&folder),
            "实例所在的目录已变化，请刷新。"
        );
        let (_root_guard, root_id) = identify_directory(&self.root)?;
        let (_folder_guard, folder_id) = identify_directory(&folder)?;
        let (target_guard, target_id) = identify_directory(&path)?;
        ensure!(
            self.root_id == Some(root_id)
                && root_id.volume == folder_id.volume
                && target_id.volume == folder_id.volume
                && item.directory_id == Some(target_id),
            "无法确认实例库或实例所在磁盘的身份，已保留原文件。"
        );
        // 组件和名称必须与用户确认的快照一致，不能用同名目录替代被移走的实例。
        ensure!(
            item.read_target(&self.root)? == *item,
            "实例目录或 MMC 配置已变化，请刷新后重新确认。"
        );
        let config_path = self.root.join("launcher.json");
        ensure!(
            read_config(&config_path)? == self.saved,
            "launcher.json 已被其他程序修改，请检查后重启。"
        );

        // 旧偏好保持不动，先持久化这次需要收尾的标识。配置不可写时在移动存档前就停止。
        if let Some(fingerprint) = self.config.instance_fingerprint(&item.id)? {
            self.mark_instance_removal(Some(PendingInstance {
                id: item.id.clone(),
                fingerprint,
            }))?;
        }
        // 写配置期间外部程序也可能改变磁盘内容。真正移动前再核对边界、目录编号和组件快照。
        let result: Result<()> = (|| {
            let actual_root = fs::canonicalize(&self.root)?;
            let actual_folder = fs::canonicalize(&folder)?;
            let actual = fs::canonicalize(&path)?;
            ensure!(
                actual_folder.parent() == Some(actual_root.as_path())
                    && actual == actual_folder.join(&item.id)
                    && identify_directory(&self.root)?.1 == root_id
                    && identify_directory(&folder)?.1 == folder_id
                    && read_config(&config_path)? == self.saved
                    && item.read_target(&self.root)? == *item
                    && identify_directory(&actual)?.1 == target_id,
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
                return Err(error)
                    .context(format!("回收未完成，清理待处理记录也失败了，{cleanup:#}"));
            }
            return Err(error);
        }
        saved.context("实例已移到系统回收站，但偏好写回失败。请检查 launcher.json 后重启。")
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

    pub fn mirror(&self) -> bool {
        self.config.mirror
    }
    pub fn set_mirror(&mut self, value: bool) -> Result<()> {
        self.edit(|c| c.mirror = value)
    }
    pub fn set_last(&mut self, id: &str) -> Result<()> {
        self.edit(|c| c.last_instance = id.to_owned())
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
        let path = self.root.join("launcher.json");
        ensure!(
            read_config(&path)? == self.saved,
            "launcher.json 已被其他程序修改，请检查后重启。"
        );
        io::write_json(&path, &value)?;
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

    pub fn options(&self) -> packs::Options {
        let c = &self.config.curseforge;
        packs::Options {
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
                scope["memory"]["initialMiB"] = json!(m.initial_mib);
                scope["memory"]["maximumMiB"] = json!(m.maximum_mib);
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

    pub fn preferred(&self, id: &str) -> Option<PathBuf> {
        self.choice(id)
            .or_else(|| self.choice(""))
            .map(Path::to_owned)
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

    pub fn known(&self, id: &str) -> bool {
        self.config.java.receipts.values().any(|known| known == id)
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
        Some(Removal {
            id: id.into(),
            entry,
            receipt: receipt.into(),
            global,
            direct,
            inherited,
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
        let root = temp.path();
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
        let config = root.join("launcher.json");
        io::write_json(
            &config,
            &json!({
                "lastInstance":"one",
                "java":{"instances":{"one":"first","two":"second"}},
                "jvm":{"instances":{"one":{"arguments":"-ea"},"two":{"arguments":"-esa"}}},
                "extension":{"keep":true}
            }),
        )?;
        let original = io::read_json(&config)?;
        let mut lib = Library::open(root.to_owned())?;
        let first = lib.instance("one").unwrap().clone();
        // 系统拒绝移动时，列表、原件及原有偏好都应保持可用，不能退回永久删除。
        let failed = lib.recycle_instance(&first, |_| anyhow::bail!("模拟系统拒绝回收"));
        assert!(failed.is_err() && lib.instance("one").is_some());
        assert_eq!(lib.last(), "one");
        assert_eq!(lib.choice("one"), Some(Path::new("first")));
        assert_eq!(lib.jvm("one")?.arguments.as_deref(), Some("-ea"));
        assert_eq!(fs::read(first.path.join(world))?, b"one");
        assert_eq!(io::read_json(&config)?, original);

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
        let mut reopened = Library::open(root.to_owned())?;
        assert_eq!(reopened.last(), "two");
        assert!(reopened.instance("one").is_none());
        assert!(reopened.choice("one").is_none());
        assert_eq!(reopened.jvm("one")?, Jvm::default());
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
        let recovered = Library::open(root.to_owned())?;
        assert!(recovered.last().is_empty() && recovered.choice("two").is_none());
        assert_eq!(recovered.jvm("two")?, Jvm::default());
        let document = io::read_json(&config)?;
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
        let context = eframe::egui::Context::default();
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
