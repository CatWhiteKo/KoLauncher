//! 三种整合包格式共用的实例快照、隐私筛选、压缩与发布。目录导入也使用相同的文件检查。
//! 只从当前实例的游戏目录读取可勾选内容，启动器根目录和个人启动参数不在选择范围内。

use super::{
    Artifact, Origin, archive, files,
    platform_export::{self, Candidates, ExportFormat, ExportRule, Fingerprints},
};
use crate::{
    io,
    job::Job,
    library::{DirectoryId, Instance, identify_directory},
    mmc::{self, Digest},
};
use anyhow::{Context, Result, ensure};
use regex::{Regex, bytes::Regex as ByteRegex};
use std::{
    fs,
    io::Write,
    path::Path,
    sync::{Arc, LazyLock},
};
use tempfile::NamedTempFile;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

/// 本机迁移按固定范围复制，分享时由用户从游戏目录中逐项选择。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Local,
    Share,
}

/// 本机 MMC 目录迁移允许复制的游戏内容目录。
fn game_root(name: &str) -> bool {
    // 仅进入游戏加载的内容目录。存档、运行时、账号和整个启动器安装根不在范围内。
    matches!(
        name,
        "mods"
            | "config"
            | "oresources"
            | "resourcepacks"
            | "shaderpacks"
            | "datapacks"
            | "resources"
            | "scripts"
            | "defaultconfigs"
            | "kubejs"
            | "global_packs"
            | "global_data_packs"
            | "global_resource_packs"
            | "openloader"
            | "patchouli_books"
            | "modpack_defaults"
            | "crafttweaker"
            | "groovyscript"
            | "coremods"
    )
}

/// 本机迁移和导出推荐项排除玩家数据、运行时与账号文件。
fn excluded(key: &str) -> bool {
    static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"(?:\A|[._-])(?:accounts?|credentials?|auth(?:entication)?|oauth|sessions?|identity|profiles?|",
        r"(?:access|refresh|client|auth|id)?[_-]?tokens?|secrets?|passwords?|api[_-]?keys?|private[_-]?keys?|",
        r"launch(?:er)?|(?:user[_-]?)?(?:java|jvm|minecraft)[_-]?(?:args|arguments)|usernames?|uuids?|xuid)(?:[._-]|\z)"
    )).expect("内置私有文件模式应当有效")
    });
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"\.(?:disabled|bak|old|tmp|part|lock|log|exe|dll|com|bat|cmd|ps1|vbs|sh|command|app|so|dylib|",
        r"lnk|url|args|vmoptions|key|pem|pfx|p12|jks|keystore|db|sqlite|sqlite3)\z"
    )).expect("内置排除后缀模式应当有效")
    });
    // 模组文件名里可能含 auth 或 profile。正常 JAR / ZIP 不因包含这些单词而被移除。
    key.split('/').any(|part| {
        part.starts_with('.')
            || part.ends_with('~')
            || part.contains(".log.")
            || part.starts_with("hs_err_pid")
            || SUFFIX.is_match(part)
            || (!part.ends_with(".jar") && !part.ends_with(".zip") && PRIVATE.is_match(part))
            || matches!(
                part,
                "saves"
                    | "world"
                    | "worlds"
                    | "region"
                    | "playerdata"
                    | "players"
                    | "stats"
                    | "screenshots"
                    | "backups"
                    | "backup"
                    | "logs"
                    | "log"
                    | "chatlogs"
                    | "chat-history.txt"
                    | "crash-reports"
                    | "cache"
                    | "caches"
                    | "disabledmods"
                    | "natives"
                    | "profilekeys"
                    | "skins"
                    | "realms"
                    | "journeymap"
                    | "xaerowaypoints"
                    | "accounts"
                    | "account"
                    | "auth"
                    | "authme"
                    | "ias"
                    | "essential"
                    | "oauth"
                    | "sessions"
                    | "identity"
                    | "ias.json"
                    | "authme.json"
                    | "essential.json"
                    | "in-game-account-switcher"
                    | "profilekeys.json"
                    | "instance.json"
                    | "instance.cfg"
                    | "mmc-pack.json"
                    | "version.json"
                    | "loader.json"
                    | "memorysettings.json"
                    | "options.txt"
                    | "optionsof.txt"
                    | "servers.dat"
                    | "servers.dat_old"
                    | "level.dat"
                    | "level.dat_old"
                    | "session.lock"
                    | "usercache.json"
                    | "usernamecache.json"
                    | "whitelist.json"
                    | "ops.json"
                    | "server.properties"
                    | "thumbs.db"
                    | "desktop.ini"
            )
    })
}

/// 只检测明确设置了非空值的敏感字段，不提取、打印或保存字段值。
fn sensitive_fields(tail: &mut Vec<u8>, block: &[u8]) -> bool {
    static FIELD: LazyLock<ByteRegex> = LazyLock::new(|| {
        ByteRegex::new(concat!(
        r"(?i-u)\b(?:(?:access|client|refresh|auth|id|session)?[_-]?token|client[_-]?secret|api[_-]?key|password|",
        r"selected[_-]?account|user[_-]?name|player[_-]?uuid|xuid|preLaunchCommand|postExitCommand|wrapperCommand|",
        r#"(?:(?:user[_-]?)?(?:java|jvm|minecraft)[_-]?(?:args|arguments))|javaPath)\b["']?\s{0,24}[:=]\s{0,24}"#
    )).expect("内置设置字段模式应当有效")
    });
    tail.extend_from_slice(block);
    let private = FIELD.find_iter(tail).any(|key| {
        let value = &tail[key.end()..];
        if value.is_empty() {
            return false;
        }
        if matches!(value[0], b'"' | b'\'') {
            return value.get(1).is_some_and(|c| !b"\"'\r\n".contains(c));
        }
        if [b"null".as_slice(), b"false", b"true"].iter().any(|word| {
            value
                .get(..word.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(word))
                && value
                    .get(word.len())
                    .is_none_or(|c| !c.is_ascii_alphanumeric() && *c != b'_')
        }) {
            return false;
        }
        !value[0].is_ascii_whitespace() && !b"#;,}]".contains(&value[0])
    });
    // 键名恰好跨块时仍要检测。只保留不超过 128 字节的重叠区，不把整份文件读入内存。
    if tail.len() > 128 {
        tail.drain(..tail.len() - 128);
    }
    private
}

/// 本地迁移的固定范围也用作分享时的推荐内容，绝不据此隐藏可手动选择的文件。
fn local_content(key: &str, directory: bool) -> bool {
    let root = key.split('/').next().unwrap_or_default();
    // 本机迁移保留资源包顺序、图形和按键偏好。导出时由单独的默认勾选规则处理。
    if matches!(key, "options.txt" | "optionsof.txt" | "optionsshaders.txt") {
        return true;
    }
    if !game_root(root)
        && !matches!(
            root,
            "texturepacks"
                | "packmenu"
                | "fancymenu"
                | "defaultoptions"
                | "globalpacks"
                | "patchouli"
        )
    {
        return false;
    }

    // MMC 需要保留停用状态，检查原后缀但不重命名实际的文件。
    let checked = key
        .strip_suffix(".disabled")
        .filter(|s| {
            !directory && (s.ends_with(".jar") || s.ends_with(".zip") || s.ends_with(".litemod"))
        })
        .unwrap_or(key);
    if excluded(checked) {
        return false;
    }
    // 模组可能将自己的历史记录、地址簿或原生库保存在配置子目录。按完整路径段排除，
    // 不因名称中出现 server、chat 等普通单词而误删服务端脚本或聊天模组 JAR。
    static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?:^|/)(?:servers?|server[-_]?(?:list|history|ip|address)|chat(?:[-_]?history)?|",
            r"friends|waypoints|recent[-_]?servers|last[-_]?server|launcher_accounts|",
            r"launcher_profiles|private|credentials)(?:/|\.[^/]*$|$)|",
            r"\.(?:jnilib|node|pdb|dmp|msi|psm1|lnk|so(?:\.[0-9]+)+)$"
        ))
        .expect("内置个人数据与原生库文件名规则必须有效")
    });
    if PRIVATE.is_match(checked) {
        return false;
    }
    // 模组目录只携带游戏真正使用的归档。其他目录也可能有解包的资源、着色器、数据包和脚本。
    directory
        || (checked.contains('/')
            && (!matches!(root, "mods" | "coremods")
                || checked.ends_with(".jar")
                || checked.ends_with(".litemod")
                || checked.ends_with(".zip")))
}

/// 根文件、存档、截图、日志和自建目录都可以手选。账号、密钥和启动器的保留路径不进入选择树。
fn include(path: &str, directory: bool, scope: Scope) -> bool {
    if !files::game_path(path) {
        return false;
    }
    let key = files::key(path);
    if scope == Scope::Local {
        return local_content(&key, directory);
    }
    // 只按路径段判断，避免将名称中带有 auth 等字样的模组、资源包或普通世界误判为账号文件。
    static PROTECTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?:^|[._-])(?:accounts?|credentials?|oauth|authentication|auth|profilekeys|",
            r"(?:access|refresh|client|auth|id|session)?[_-]?tokens?|secrets?|passwords?|api[_-]?keys?|",
            r"private[_-]?keys?|launcher_profiles|(?:user[_-]?)?(?:java|jvm|minecraft)[_-]?(?:args|arguments))",
            r"(?:[._-]|$)|\.(?:key|pem|pfx|p12|jks|keystore|args|vmoptions)$"
        )).expect("内置凭据文件名规则必须有效")
    });
    !key.split('/').any(|part| {
        matches!(
            part,
            ".git"
                | ".ssh"
                | ".env"
                | "ias.json"
                | "authme.json"
                | "in-game-account-switcher"
                | "mmc-pack.json"
        ) || (!part.ends_with(".jar")
            && !part.ends_with(".zip")
            && !part.ends_with(".jar.disabled")
            && !part.ends_with(".zip.disabled")
            && PROTECTED.is_match(part))
    })
}

/// 设置只影响初始勾选。整夹选择、全选和写入归档都以用户最后的选择为准。
fn recommended(path: &str) -> bool {
    let key = files::key(path);
    let Some((root, rest)) = key.split_once('/') else {
        // 包括 options.txt、OptiFine 选项和模组自行保存在根目录的文件。
        return false;
    };
    // 光影 ZIP 旁的同名参数文件属于玩家偏好，解包光影内部的着色器资源照常选择。
    if root == "shaderpacks" && !rest.contains('/') && rest.ends_with(".txt") {
        return false;
    }
    !key.split('/').any(|part| {
        matches!(
            part,
            "config"
                | "configs"
                | "settings"
                | "defaultconfigs"
                | "defaultoptions"
                | "serverconfig"
                | "modpack_defaults"
        )
    }) && local_content(&key, false)
}

/// 账号字段和 Webhook 密钥禁止分享。普通服务器地址只取消默认勾选，允许手动携带游戏选项。
fn sensitive(tail: &mut Vec<u8>, block: &[u8], recommended: &mut bool) -> bool {
    static NETWORK: LazyLock<ByteRegex> = LazyLock::new(|| {
        ByteRegex::new(concat!(
            r#"(?i-u)\b(?:ip|server[_-]?(?:ip|address)|last[_-]?server)\b["']?\s{0,24}[:=]\s{0,24}["']?[\w\[.:]|"#,
            r"\b(?:[0-9]{1,3}\.){3}[0-9]{1,3}\b|\[(?:[0-9a-f]{0,4}:){2,7}[0-9a-f]{0,4}\]"
        ))
        .expect("内置服务器地址规则必须有效")
    });
    static WEBHOOK: LazyLock<ByteRegex> = LazyLock::new(|| {
        ByteRegex::new(r#"(?i-u)\bwebhook(?:[_-]?url)?\b["']?\s{0,24}[:=]\s{0,24}["']?[\w\[.:]|discord(?:app)?\.com/api/webhooks/"#)
            .expect("内置服务凭据规则必须有效")
    });
    // 上个块末尾可能恰好停在字段名或 IP 地址中间。复用账号检查保留的短尾，避免整份配置进内存。
    let previous = tail.len();
    tail.extend_from_slice(block);
    let found = WEBHOOK.is_match(tail);
    if *recommended && NETWORK.is_match(tail) {
        *recommended = false;
    }
    tail.truncate(previous);
    found || sensitive_fields(tail, block)
}

/// 已压缩的媒体和模组不按文本解析，也不重复压缩。内容摘要仍然覆盖整个原文件。
fn binary(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.strip_suffix(".disabled").unwrap_or(&lower);
    // 世界区块、玩家 NBT 和旧版地图是二进制数据，预览时不读取数百 MiB 的未选存档。
    if name.starts_with("saves/")
        && matches!(
            name.rsplit('.').next(),
            Some("mca" | "mcr" | "mcc" | "dat" | "dat_old" | "nbt" | "lock" | "lz4" | "bin")
        )
    {
        return true;
    }
    matches!(
        name.rsplit('.').next(),
        Some(
            "jar"
                | "litemod"
                | "zip"
                | "gz"
                | "png"
                | "jpg"
                | "jpeg"
                | "webp"
                | "gif"
                | "ogg"
                | "mp3"
                | "mp4"
        )
    )
}

/// 界面只显示游戏相对路径与大小。复制勾选项时共享只读快照，防止编辑显示字段后导出其他文件。
#[derive(Clone)]
pub(crate) struct ExportFile {
    pub path: String,
    pub size: u64,
    pub default_selected: bool,
    // 编辑的是本次分发方式，不能通过它更换快照对应的源文件。
    pub rule: ExportRule,
    snapshot: Arc<FileSnapshot>,
}

struct FileSnapshot {
    game: DirectoryId,
    path: String,
    size: u64,
    identity: EntryIdentity,
    // 文本在隐私检查时顺便记录摘要。大型二进制文件只在用户确认选择后读取内容。
    text_hash: Option<String>,
    // 只缓存本机可见的候选资格，不把平台记录、摘要或版本锁交给界面。
    curse_candidate: bool,
    modrinth_candidate: bool,
    // 记录可导出的启用模组数量，提交时无需重新枚举目录即可知道玩家是否略过了前置候选。
    mod_count: usize,
}

/// 空目录没有内容摘要，用目录自身的编号区分原目录和后来替换的同名目录。
#[derive(PartialEq, Eq)]
enum EntryIdentity {
    File(files::Identity),
    EmptyFolder(DirectoryId),
}

impl ExportFile {
    pub(crate) fn empty_folder(&self) -> bool {
        matches!(self.snapshot.identity, EntryIdentity::EmptyFolder(_))
    }

    /// 只有一级可查询附件才可能选装。空目录、停用文件、配置和空文件均只能随包附带。
    pub(crate) fn can_offer_optional(&self, format: ExportFormat) -> bool {
        self.size > 0 && !self.empty_folder() && match format {
            ExportFormat::Mmc => false,
            ExportFormat::CurseForge => self.snapshot.curse_candidate,
            ExportFormat::Modrinth => self.snapshot.modrinth_candidate,
        }
    }

    pub(super) fn mod_count(&self) -> usize {
        self.snapshot.mod_count
    }

    // 复核时只核对该条目自身，不把后来新增的目录内容纳入归档。
    pub(super) fn unchanged(&self, source: &Path) -> Result<bool> {
        let current = if self.empty_folder() {
            EntryIdentity::EmptyFolder(identify_directory(source)?.1)
        } else {
            EntryIdentity::File(files::identity(source)?)
        };
        Ok(current == self.snapshot.identity)
    }
}

/// 本地目录导入与分享清单共用安全枚举。这里完全不计算平台指纹，也不读取平台安装记录。
fn enumerate(game: &Path, scope: Scope, job: &Job) -> Result<Vec<(String, Option<u64>)>> {
    job.check()?;
    // 未启动过的标准实例可能只有两个入口，此时导出空游戏目录即可。
    if !files::exists(game, true)? {
        return Ok(Vec::new());
    }
    job.progress("检查实例内容", 0, 0);
    for ancestor in game.ancestors() {
        files::check_dir(ancestor)?;
    }
    // 入栈前和实际读取前都检查普通目录身份，不跟随指向实例外部的链接和联接。
    let mut folders = vec![game.to_path_buf()];
    let mut paths = archive::Paths::default();
    let mut pending = Vec::new();
    let (mut count, mut total) = (0, 0);
    let mut name_bytes = 0u64;
    while let Some(folder) = folders.pop() {
        files::check_dir(&folder)?;
        let mut children = fs::read_dir(&folder)
            .context("无法枚举实例游戏目录。")?
            .peekable();
        // 空文件夹也是独立的可选项。用 None 标记，与零字节文件区分，游戏根目录由写入器生成。
        if scope == Scope::Share && folder != game && children.peek().is_none() {
            let name = folder
                .strip_prefix(game)?
                .to_str()
                .context("游戏目录名无效。")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            pending.push((name, None));
        }
        for entry in children {
            job.check()?;
            count += 1;
            // 勾选树允许比最终 ZIP 更大的候选范围，但仍需限制极端目录树的节点数和路径内存。
            if scope == Scope::Local {
                ensure!(count <= archive::MAX_ENTRIES, "实例目录项超过允许数量。");
            } else {
                ensure!(count <= 4 * archive::MAX_ENTRIES, "实例目录项过多，无法安全生成导出列表。");
            }
            let source = entry?.path();
            let name = source
                .strip_prefix(game)?
                .to_str()
                .context("游戏文件名无法转换为 UTF-8。")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            if scope == Scope::Local && folder == game && !include(&name, true, scope) {
                continue;
            }
            let meta = fs::symlink_metadata(&source)?;
            // 分享列表忽略不可安全读取的条目，本机整目录迁移则延续原来的严格检查。
            if scope == Scope::Share {
                if !files::ordinary(&meta, meta.is_dir()) {
                    continue;
                }
            } else {
                ensure!(
                    files::game_path(&name)
                        && io::regular(&meta)
                        && (meta.is_file() || meta.is_dir()),
                    "实例内容包含不安全路径、链接或特殊文件。"
                );
            }
            if !include(&name, meta.is_dir(), scope) {
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                ensure!(
                    meta.dev() == fs::symlink_metadata(&folder)?.dev(),
                    "游戏目录中含有挂载的其他文件系统。"
                );
            }
            // 仅在实际复制范围内登记路径别名。分享由 snapshot 对勾选结果进行同样的检查。
            if scope == Scope::Local {
                paths.add(&name, meta.is_dir(), 0, count)?;
            } else {
                name_bytes += name.len() as u64;
                ensure!(name_bytes <= 2 * archive::MAX_INDEX, "导出列表的路径总长度超过限制。");
            }
            if meta.is_dir() {
                folders.push(source);
                continue;
            }
            // 本地迁移始终复制全部文件。分享时总大小仅对最终勾选项计算，过大的单个文件不可选。
            if scope == Scope::Local {
                ensure!(
                    meta.len() <= files::MAX_FILE && total <= files::MAX_TOTAL - meta.len(),
                    "实例内容超过本地整合包的文件大小限制。"
                );
                total += meta.len();
            } else if meta.len() > files::MAX_FILE {
                continue;
            }
            pending.push((name, Some(meta.len())));
        }
    }
    // 固定文件顺序，借助项目现有的只读句柄校验保护硬链接、修改时间及实际读取长度。
    pending.sort_unstable();
    Ok(pending)
}

/// 本地迁移继续复制原有的允许项，包括本机游戏偏好。没有平台检查，也不需要等待用户勾选。
pub(super) fn collect(game: &Path, job: &Job) -> Result<Vec<Artifact>> {
    let pending = enumerate(game, Scope::Local, job)?;
    let mut items = Vec::with_capacity(pending.len());
    for (index, (path, size)) in pending.iter().enumerate() {
        job.check()?;
        job.progress("核对游戏文件", index, pending.len());
        let size = size.context("本地迁移清单含有非文件条目。")?;
        let source = files::target(game, path, false)?;
        let hash = files::digest(&source, size, 256, job)?;
        items.push(Artifact {
            path: path.clone(),
            size,
            hash,
            origin: Origin::Local(game.to_owned()),
        });
    }
    Ok(items)
}

/// 一边检查敏感字段，一边绑定文本内容。只保存摘要，配置正文和匹配内容均不进入选择界面或日志。
fn check_text(source: &Path, size: u64, job: &Job) -> Result<Option<(String, bool)>> {
    let mut digest = Digest::new(256)?;
    let mut private = false;
    let mut recommend = true;
    let mut tail = Vec::new();
    files::read(source, size, job, |block| {
        if !private {
            private = sensitive(&mut tail, block, &mut recommend);
            digest.update(block);
        }
        Ok(())
    })?;
    Ok((!private).then(|| (digest.finish(), recommend)))
}

/// 后台生成可分享文件列表。目录仅供遍历，界面通过文件的相对路径构建树。
pub(crate) fn export_files(root: &Path, item: &Instance, job: &Job) -> Result<Vec<ExportFile>> {
    job.check()?;
    let _instance = item.cover_guard()?;
    item.check_repair_target(root)?;
    let game = item.game_dir();
    if !files::exists(&game, true)? {
        return Ok(Vec::new());
    }
    // 锁定来源游戏目录，防止切换同名实例后把旧列表用在另一个实例上。
    let (_guard, game_id) = identify_directory(&game)?;
    let pending = enumerate(&game, Scope::Share, job)?;
    // 只读取本机的候选名称及锁表。未勾选的二进制仍不散列，也不在此阶段访问平台。
    let candidates = if pending.iter().any(|(path, size)| size.is_some() && platform_export::candidate(path)) {
        Candidates::read(item, job)?
    } else {
        Candidates::default()
    };
    let mod_count = pending.iter().filter(|(path, size)| {
        size.is_some() && path.starts_with("mods/") && platform_export::candidate(path)
    }).count();
    let amount = pending.len();
    let mut entries = Vec::with_capacity(amount);
    for (index, (path, size)) in pending.into_iter().enumerate() {
        job.check()?;
        job.progress("检查可分享文件", index, amount);
        let source = files::target(&game, &path, false)?;
        // 不对目录调用文件读取接口，目录也不参与文件摘要、敏感文本或平台匹配。
        let identity = if size.is_none() {
            EntryIdentity::EmptyFolder(identify_directory(&source)?.1)
        } else {
            EntryIdentity::File(
                files::identity(&source)
                    .context("无法核对实例文件，请关闭占用文件的程序后重试。")?,
            )
        };
        let mut default_selected = recommended(&path);
        let text_hash = if size.is_none() || binary(&path) {
            None
        } else {
            let Some((hash, safe_default)) = check_text(&source, size.unwrap_or_default(), job)?
            else {
                continue;
            };
            // 地址类内容需要用户显式确认，非敏感内容仍服从目录和文件名的初始选择。
            default_selected &= safe_default;
            ensure!(
                EntryIdentity::File(files::identity(&source)?) == identity,
                "配置在检查时已变化，请重新扫描。"
            );
            Some(hash)
        };
        let size = size.unwrap_or_default();
        let snapshot = Arc::new(FileSnapshot {
            game: game_id,
            path: path.clone(),
            size,
            identity,
            text_hash,
            curse_candidate: candidates.allows(&path, ExportFormat::CurseForge),
            modrinth_candidate: candidates.allows(&path, ExportFormat::Modrinth),
            mod_count,
        });
        entries.push(ExportFile {
            path,
            size,
            default_selected,
            rule: ExportRule::default(),
            snapshot,
        });
    }
    item.check_repair_target(root)?;
    ensure!(
        identify_directory(&game)?.1 == game_id,
        "实例游戏目录已变化，请重新扫描。"
    );
    Ok(entries)
}

/// 只访问用户勾选的精确路径，绝不按目录重新扫描。空选择表示仅导出实例元数据。
fn snapshot(
    game: &Path,
    game_id: Option<DirectoryId>,
    selected: &[ExportFile],
    format: ExportFormat,
    job: &Job,
) -> Result<(Vec<Artifact>, Fingerprints)> {
    job.check()?;
    ensure!(
        selected.len() <= archive::MAX_ENTRIES,
        "勾选的文件数量过多，请精简后重试。"
    );
    let mut paths = archive::Paths::default();
    let mut total = 0;
    let mut items = Vec::with_capacity(selected.len());
    let mut fingerprints = Fingerprints::default();
    for (index, entry) in selected.iter().enumerate() {
        job.check()?;
        job.progress("核对已选文件", index, selected.len());
        let old = &entry.snapshot;
        let path = &entry.path;
        let size = entry.size;
        // 界面可读字段必须与扫描快照完全吻合，不能换到另一路径或同名的新目录。
        ensure!(
            Some(old.game) == game_id
                && old.path == *path
                && old.size == size
                && include(path, entry.empty_folder(), Scope::Share),
            "导出选择与原实例不符，请重新扫描。"
        );
        // 不能让切换格式前的草稿或其他调用方绕过运行侧、选装资格的限制。
        entry.rule.validate(format, entry)?;
        paths.add(path, entry.empty_folder(), 0, index)?;
        ensure!(
            size <= files::MAX_FILE && total <= files::MAX_TOTAL - size,
            "已选文件超过整合包大小限制，请减少勾选项。"
        );
        total += size;
        let source =
            files::target(game, path, false).context("已选文件的目录已变化，请重新扫描。")?;
        let changed = || format!("已选文件「{path}」已变化或无法读取，请重新扫描。");
        ensure!(entry.unchanged(&source).with_context(changed)?, changed());
        // 已核实的空目录由 ZIP 写入器直接创建，不伪装成平台附件或零字节文件。
        if entry.empty_folder() {
            continue;
        }
        // 文本重新检查隐私和完整内容。二进制只读一次即可同时生成归档校验值与平台指纹。
        let hash = if let Some(expected) = &old.text_hash {
            let (hash, _) =
                check_text(&source, size, job)?.context("已选配置包含敏感字段，请重新扫描。")?;
            ensure!(hash == *expected, changed());
            hash
        } else {
            let mut digest = Digest::new(256)?;
            let mut platform = if size == 0 { None } else { platform_export::digests(format, path)? };
            files::read(&source, size, job, |block| {
                digest.update(block);
                if let Some((sha1, sha512)) = &mut platform {
                    sha1.update(block);
                    if let Some(strong) = sha512 {
                        strong.update(block);
                    }
                }
                Ok(())
            })
            .with_context(changed)?;
            if let Some((sha1, sha512)) = platform {
                fingerprints.insert(path.clone(), (sha1.finish(), sha512.map(Digest::finish)));
            }
            digest.finish()
        };
        ensure!(entry.unchanged(&source).with_context(changed)?, changed());
        items.push(Artifact {
            path: path.clone(),
            size,
            hash,
            origin: Origin::Local(game.to_owned()),
        });
    }
    items.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok((items, fingerprints))
}

/// 组件清单保留其他启动器的依赖、禁用状态及扩展信息。只移除 KoLauncher 的私有加载器别名。
fn components(item: &Instance) -> Result<Vec<u8>> {
    let mut document = io::read_json(&item.path.join("mmc-pack.json"))?;
    mmc::pack::portable(&mut document)?;
    let bytes = serde_json::to_vec(&document)?;
    ensure!(
        bytes.len() as u64 <= io::MAX_CONFIG && !sensitive_fields(&mut Vec::new(), &bytes),
        "实例组件清单过大或含有个人配置，无法安全导出。"
    );
    Ok(bytes)
}

/// 把标准入口与筛选出的游戏文件写入同卷临时文件，核验全部完成后独占发布。
#[allow(clippy::too_many_arguments)]
pub(crate) fn export_pack(
    root: &Path,
    item: &Instance,
    destination: &Path,
    format: ExportFormat,
    version: &str,
    author: &str,
    selected: &[ExportFile],
    job: &Job,
) -> Result<()> {
    job.check()?;
    format.validate(item, version, author)?;
    let _instance = item.cover_guard()?;
    item.check_repair_target(root)?;
    // 不接受设备名、替代数据流或实例内部的目标位置，临时文件也不能出现在来源目录中。
    let parent = destination.parent().context("导出路径无效。")?;
    ensure!(
        destination
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(files::relative)
            && destination
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case(format.extension())),
        "请选择有效的 .{} 文件名。",
        format.extension()
    );
    for folder in parent.ancestors() {
        files::check_dir(folder)?;
    }
    let (_target, target_id) = identify_directory(parent)?;
    ensure!(
        !parent
            .canonicalize()?
            .starts_with(item.path.canonicalize()?),
        "导出位置不能在当前实例内。"
    );
    ensure!(
        !files::exists(destination, false)?,
        "目标文件已存在，请更换文件名。"
    );

    // 仅生成三个安全字段。原始配置中的 Java 路径、UUID、命令、环境变量和本机账号不会带出。
    let name = item.name.trim();
    ensure!(
        !name.is_empty() && !name.contains(char::is_control),
        "实例名称无效。"
    );
    let folder = files::instance_stem(name);
    let config = mmc::new_instance_config(name);
    ensure!(config.len() <= 256 * 1024, "导出配置超过 256 KiB。");
    let pack = components(item)?;
    let game = item.game_dir();
    let inspect_game = || {
        files::exists(&game, true)?
            .then(|| identify_directory(&game))
            .transpose()
    };
    let before = inspect_game()?;
    for ancestor in game.ancestors().skip(1) {
        files::check_dir(ancestor)?;
    }
    let (mut items, fingerprints) = snapshot(
        &game,
        before.as_ref().map(|(_, id)| *id),
        selected,
        format,
        job,
    )?;
    // 平台已经引用的文件不能再放入覆盖目录。其余内容继续使用同一套路径和摘要复核。
    let manifest =
        platform_export::manifest(item, format, version, author, selected, &fingerprints, job)?;
    let (prefix, mut expanded) = if let Some(index) = &manifest {
        if index.has_renames() {
            // 用平台下载后的最终路径复核全部所选项，连同空目录、隐式父目录和大小写别名一起查重。
            let mut paths = archive::Paths::default();
            for (position, entry) in selected.iter().enumerate() {
                job.check()?;
                let path = index.renamed_path(&entry.path);
                paths
                    .add(
                        path.as_deref().unwrap_or(&entry.path),
                        entry.empty_folder(),
                        0,
                        position,
                    )
                    .context("资源包或光影包按 CurseForge 文件名安装后会发生路径冲突，请检查所选文件。")?;
            }
        }
        items.retain(|entry| !index.referenced.contains(&entry.path));
        ("overrides/".to_owned(), index.bytes.len() as u64)
    } else {
        (
            format!("{folder}/.minecraft/"),
            (config.len() + pack.len()) as u64,
        )
    };
    // 引用已从写入列表移除；每个本地文件和空目录都使用同一份经验证的分侧路径。
    let member_path = |path: &str| {
        let base = manifest.as_ref().map_or(prefix.as_str(), |index| index.prefix(path));
        format!("{base}{path}")
    };
    let empty_folders = selected
        .iter()
        .filter(|entry| entry.empty_folder())
        .collect::<Vec<_>>();
    ensure!(
        items.len() + empty_folders.len() + 4 <= archive::MAX_ENTRIES,
        "实例文件数量超过 ZIP 限制。"
    );
    for item in &items {
        ensure!(
            item.size <= archive::MAX_MEMBER && expanded <= archive::MAX_EXPANDED - item.size,
            "整合包解压后超过 4 GiB 或单个文件超过 512 MiB。"
        );
        ensure!(
            files::relative(&member_path(&item.path)),
            "整合包内的相对路径过长。"
        );
        expanded += item.size;
    }

    // 显式写出空游戏目录，保证没有模组或配置的实例也能被其他启动器定位。
    let mut temp = NamedTempFile::new_in(parent)?;
    let mut writer = ZipWriter::new(temp.as_file_mut());
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    if let Some(index) = &manifest {
        // 两种平台的入口均位于归档根目录，不能再套一层实例目录。
        writer.start_file(index.name, deflated)?;
        writer.write_all(&index.bytes)?;
        // 公共覆盖根始终保留，只有确实包含独占条目时才写入相应的运行侧根目录。
        for root in index.directories() {
            writer.add_directory(root, stored)?;
        }
    } else {
        writer.add_directory(format!("{folder}/"), stored)?;
        writer.start_file(format!("{folder}/instance.cfg"), deflated)?;
        writer.write_all(config.as_bytes())?;
        writer.start_file(format!("{folder}/mmc-pack.json"), deflated)?;
        writer.write_all(&pack)?;
        writer.add_directory(&prefix, stored)?;
    }
    // ZIP 目录条目使用尾斜线，在 MMC 游戏目录与两种平台的 overrides 下保持相同的相对结构。
    for entry in empty_folders {
        job.check()?;
        let name = member_path(&entry.path);
        ensure!(files::relative(&name), "整合包内的目录路径过长。");
        writer.add_directory(format!("{name}/"), stored)?;
    }
    for (index, entry) in items.iter().enumerate() {
        job.check()?;
        job.progress("导出整合包", index, items.len());
        // 重读时再次验证来源目录和完整摘要。检查通过后被换成敏感配置的同名文件不能随包发布。
        let source = files::target(&game, &entry.path, false)?;
        let options = if binary(&entry.path) || entry.size > 16 * files::MIB {
            stored
        } else {
            deflated
        };
        writer.start_file(member_path(&entry.path), options)?;
        // 只有玩家同时勾选了改名的 ZIP 和相关配置，才暂存配置副本。其余文件仍逐块写入。
        let rewrite = manifest
            .as_ref()
            .filter(|index| index.rewrites(&entry.path));
        if rewrite.is_some() {
            ensure!(entry.size <= io::MAX_CONFIG, "所选配置 {} 过大。", entry.path);
        }
        let mut original = Vec::new();
        let mut digest = Digest::new(256)?;
        files::read(&source, entry.size, job, |block| {
            digest.update(block);
            if rewrite.is_some() {
                original.extend_from_slice(block);
            } else {
                writer.write_all(block)?;
            }
            Ok(())
        })?;
        ensure!(
            digest.finish() == entry.hash,
            "实例文件在导出期间发生变化，请重试。"
        );
        if let Some(index) = rewrite {
            // 先核对原始字节的隐私扫描摘要，再改写 ZIP 中的副本，并按实际字节复核解压上限。
            let output = index.rewrite_config(&entry.path, &original)?;
            // 多个光影引擎可同时存在，每次都要累计上一次改写造成的大小变化。
            expanded = expanded - entry.size + output.len() as u64;
            ensure!(
                expanded <= archive::MAX_EXPANDED,
                "调整资源包或光影包名称后整合包解压大小超过限制。"
            );
            writer.write_all(output.as_bytes())?;
        }
    }
    let file = writer.finish()?;
    file.sync_all()?;
    ensure!(
        file.metadata()?.len() <= files::MAX_FILE,
        "整合包超过 2 GiB，请精简要分享的内容。"
    );
    // 用导入器检查真实的压缩长度、目录、路径和压缩比，超限的临时文件不会对用户可见。
    job.progress("校验整合包", 0, 0);
    archive::verify_export(file, job)?;
    if let Some(index) = &manifest {
        // 除 ZIP 安全检查外，复核实际写出的两端清单、选装位和本地覆盖层位置。
        index.verify_archive(file, selected, &fingerprints, job)?;
    }
    // 被平台清单引用的文件不会再写入 ZIP，也要在发布前检查是否被移动、替换或编辑。
    for entry in selected {
        job.check()?;
        let source = files::target(&game, &entry.path, false)?;
        ensure!(
            entry
                .unchanged(&source)
                .context("无法确认已选文件，请重新扫描。")?,
            "已选文件在导出期间已变化，请重新扫描。"
        );
    }
    item.check_repair_target(root)?;
    let _current = item.cover_guard()?;
    if let Some(index) = &manifest {
        index.verify_records(item, job)?;
    }
    ensure!(
        components(item)? == pack
            && inspect_game()?.map(|(_, id)| id) == before.as_ref().map(|(_, id)| *id)
            && identify_directory(parent)?.1 == target_id,
        "实例组件或导出位置已变化，请重新选择。"
    );
    // 直到这一步均可取消。最后使用同卷的无覆盖提交，其他程序抢先写入也不会丢失原文件。
    job.commit()?;
    files::publish(temp, destination, false, job)
}
