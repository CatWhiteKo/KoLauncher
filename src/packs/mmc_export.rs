//! MultiMC / Prism Launcher 实例的可移植游戏内容。导入目录与导出 ZIP 共用筛选和校验规则。
//! 只从选中的实例读取，绝不把启动器根目录、个人启动参数或游戏运行时复制到整合包中。

use super::{Artifact, Origin, archive, atlauncher, files};
use crate::{
    io,
    job::Job,
    library::{Instance, identify_directory},
    mmc::{self, Digest},
};
use anyhow::{Context, Result, ensure};
use regex::{Regex, bytes::Regex as ByteRegex};
use std::{fs, io::Write, path::Path, sync::LazyLock};
use tempfile::NamedTempFile;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

/// 本机迁移保留更多游戏设置。用于分享的 ZIP 另外过滤地址、敏感字段和玩家个人偏好。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Local,
    Share,
}

/// 路径以游戏目录为起点，统一使用 ZIP 的正斜线。保留原始文件名，只对比较键做大小写折叠。
fn include(path: &str, directory: bool, scope: Scope) -> bool {
    // 先限定游戏内容所在的目录。根部的服务器列表、聊天记录、个人选项和实例配置均不在范围内。
    if !files::game_path(path) {
        return false;
    }
    let key = files::key(path);
    let root = key.split('/').next().unwrap_or_default();
    // 游戏选项含有资源包启用顺序、图形与按键偏好。只允许从本机选择的实例复制。
    if scope == Scope::Local
        && matches!(
            key.as_str(),
            "options.txt" | "optionsof.txt" | "optionsshaders.txt"
        )
    {
        return true;
    }
    if !atlauncher::game_root(root)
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

    // ATLauncher 导入只要启用项。MMC 需要保留停用状态，检查原后缀但不重命名实际的文件。
    let checked = key
        .strip_suffix(".disabled")
        .filter(|s| {
            !directory && (s.ends_with(".jar") || s.ends_with(".zip") || s.ends_with(".litemod"))
        })
        .unwrap_or(&key);
    if atlauncher::excluded(checked) {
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

/// 匹配常见的明文账号字段、远程服务器地址和服务凭据，不输出匹配内容或原始配置。
fn sensitive(tail: &mut Vec<u8>, block: &[u8]) -> bool {
    static NETWORK: LazyLock<ByteRegex> = LazyLock::new(|| {
        ByteRegex::new(concat!(
            r#"(?i-u)\b(?:ip|server[_-]?(?:ip|address)|last[_-]?server|webhook(?:[_-]?url)?)\b["']?\s{0,24}[:=]\s{0,24}["']?[\w\[.:]|"#,
            r"\b(?:[0-9]{1,3}\.){3}[0-9]{1,3}\b|\[(?:[0-9a-f]{0,4}:){2,7}[0-9a-f]{0,4}\]|",
            r"discord(?:app)?\.com/api/webhooks/"
        ))
        .expect("内置服务器地址规则必须有效")
    });
    // 上个块末尾可能恰好停在字段名或 IP 地址中间。复用账号检查保留的短尾，避免整份配置进内存。
    let previous = tail.len();
    tail.extend_from_slice(block);
    let found = NETWORK.is_match(tail);
    tail.truncate(previous);
    found || atlauncher::sensitive(tail, block)
}

/// 已压缩的媒体和模组不按文本解析，也不重复压缩。内容摘要仍然覆盖整个原文件。
fn binary(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.strip_suffix(".disabled").unwrap_or(&lower);
    matches!(
        name.rsplit('.').next(),
        Some(
            "jar"
                | "litemod"
                | "zip"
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

/// 生成本次操作独占的文件快照。空的纯原版实例仍可只导出组件和名称。
pub(super) fn collect(game: &Path, scope: Scope, job: &Job) -> Result<Vec<Artifact>> {
    job.check()?;
    // 未启动过的标准实例可能只有两个入口，此时导出空游戏目录即可。
    if !files::exists(game, true)? {
        return Ok(Vec::new());
    }
    job.progress("检查实例内容", 0, 0);
    for ancestor in game.ancestors() {
        files::check_dir(ancestor)?;
    }
    // 只枚举允许的目录。入栈前和实际读取前都检查普通目录身份，不进入链接、联接或隐藏的存档目录。
    let mut folders = vec![game.to_path_buf()];
    let mut paths = archive::Paths::default();
    let mut pending = Vec::new();
    let (mut count, mut total) = (0, 0);
    while let Some(folder) = folders.pop() {
        files::check_dir(&folder)?;
        for entry in fs::read_dir(&folder).context("无法枚举实例游戏目录。")? {
            job.check()?;
            count += 1;
            ensure!(count <= archive::MAX_ENTRIES, "实例目录项超过允许数量。");
            let source = entry?.path();
            let name = source
                .strip_prefix(game)?
                .to_str()
                .context("游戏文件名无法转换为 UTF-8。")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            if folder == game && !include(&name, true, scope) {
                continue;
            }
            let meta = fs::symlink_metadata(&source)?;
            ensure!(
                files::game_path(&name) && io::regular(&meta) && (meta.is_file() || meta.is_dir()),
                "实例内容包含不安全路径、链接或特殊文件。"
            );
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
            // 一并登记隐式父目录，排除 Windows 和 macOS 解压时会相互覆盖的大小写或 Unicode 别名。
            paths.add(&name, meta.is_dir(), 0, count)?;
            if meta.is_dir() {
                folders.push(source);
                continue;
            }
            ensure!(
                meta.len() <= files::MAX_FILE && total <= files::MAX_TOTAL - meta.len(),
                "实例内容超过本地整合包的文件大小限制。"
            );
            total += meta.len();
            pending.push((name, meta.len()));
        }
    }
    // 固定文件顺序，借助项目现有的只读句柄校验保护硬链接、修改时间及实际读取长度。
    pending.sort_unstable();
    let amount = pending.len();
    let mut items = Vec::with_capacity(amount);
    for (index, (path, size)) in pending.into_iter().enumerate() {
        job.progress("核对游戏文件", index, amount);
        let source = files::target(game, &path, false)?;
        let mut digest = Digest::new(256)?;
        let mut tail = Vec::new();
        let mut private = false;
        let text = scope == Scope::Share && !binary(&path);
        files::read(&source, size, job, |block| {
            if text && !private {
                private = sensitive(&mut tail, block);
            }
            digest.update(block);
            Ok(())
        })?;
        // 配置含敏感字段时整份跳过，不改写用户原件，也不将原始内容暂存在目标 ZIP 中。
        if !private {
            items.push(Artifact {
                path,
                size,
                hash: digest.finish(),
                origin: Origin::Local(game.to_owned()),
            });
        }
    }
    Ok(items)
}

/// 组件清单保留其他启动器的依赖、禁用状态及扩展信息。只移除 KoLauncher 的私有加载器别名。
fn components(item: &Instance) -> Result<Vec<u8>> {
    let mut document = io::read_json(&item.path.join("mmc-pack.json"))?;
    mmc::pack::portable(&mut document)?;
    let bytes = serde_json::to_vec(&document)?;
    ensure!(
        bytes.len() as u64 <= io::MAX_CONFIG && !atlauncher::sensitive(&mut Vec::new(), &bytes),
        "实例组件清单过大或含有个人配置，无法安全导出。"
    );
    Ok(bytes)
}

/// 把标准入口与筛选出的游戏文件写入同卷临时文件，核验全部完成后独占发布。
pub(crate) fn export(root: &Path, item: &Instance, destination: &Path, job: &Job) -> Result<()> {
    job.check()?;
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
                .is_some_and(|s| s.eq_ignore_ascii_case("zip")),
        "请选择有效的 ZIP 文件名。"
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
    let items = collect(&game, Scope::Share, job)?;
    let prefix = format!("{folder}/.minecraft/");
    let mut expanded = (config.len() + pack.len()) as u64;
    ensure!(
        items.len() + 4 <= archive::MAX_ENTRIES,
        "实例文件数量超过 ZIP 限制。"
    );
    for item in &items {
        ensure!(
            item.size <= archive::MAX_MEMBER && expanded <= archive::MAX_EXPANDED - item.size,
            "整合包解压后超过 4 GiB 或单个文件超过 512 MiB。"
        );
        ensure!(
            files::relative(&format!("{prefix}{}", item.path)),
            "整合包内的相对路径过长。"
        );
        expanded += item.size;
    }

    // 显式写出空游戏目录，保证没有模组或配置的实例也能被其他启动器定位。
    let mut temp = NamedTempFile::new_in(parent)?;
    let mut writer = ZipWriter::new(temp.as_file_mut());
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    writer.add_directory(format!("{folder}/"), stored)?;
    writer.start_file(format!("{folder}/instance.cfg"), deflated)?;
    writer.write_all(config.as_bytes())?;
    writer.start_file(format!("{folder}/mmc-pack.json"), deflated)?;
    writer.write_all(&pack)?;
    writer.add_directory(&prefix, stored)?;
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
        writer.start_file(format!("{prefix}{}", entry.path), options)?;
        let mut digest = Digest::new(256)?;
        files::read(&source, entry.size, job, |block| {
            digest.update(block);
            writer.write_all(block)?;
            Ok(())
        })?;
        ensure!(
            digest.finish() == entry.hash,
            "实例文件在导出期间发生变化，请重试。"
        );
    }
    let file = writer.finish()?;
    file.sync_all()?;
    // 用导入器检查真实的压缩长度、目录、路径和压缩比，超限的临时文件不会对用户可见。
    job.progress("校验整合包", 0, 0);
    archive::verify_export(file, job)?;
    item.check_repair_target(root)?;
    let _current = item.cover_guard()?;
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
