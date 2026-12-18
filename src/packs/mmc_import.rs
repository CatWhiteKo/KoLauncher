//! 本地 MMC / Prism 实例的两阶段导入。预览只读，确认后只向本轮的独占暂存目录写入。
use super::{
    Artifact, Kind, Origin, Payload, Plan, Preview, Profile, archive::Archive, files, mmc_export,
    valid_text,
};
use crate::{
    io,
    job::{FileAction, Job},
    mmc,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// ZIP 以完整文件摘要为准。目录没有整体摘要，保留两个入口的原始内容和每个待复制文件的摘要。
enum Input {
    Zip {
        path: PathBuf,
        hash: String,
        size: u64,
        game: String,
        count: usize,
    },
    Folder {
        path: PathBuf,
        game: PathBuf,
        index: Vec<u8>,
        config: Vec<u8>,
        files: Vec<Artifact>,
    },
}

pub(super) struct Manifest {
    pub(super) document: Value,
    pub(super) extra_lite: Option<String>,
    input: Input,
}

impl Manifest {
    pub(super) fn count(&self) -> usize {
        match &self.input {
            Input::Zip { count, .. } => *count,
            Input::Folder { files, .. } => files.len(),
        }
    }

    pub(super) fn from_folder(&self) -> bool {
        matches!(self.input, Input::Folder { .. })
    }

    pub(super) fn install(&self, destination: &Path, job: &Job) -> Result<()> {
        job.check()?;
        match &self.input {
            Input::Zip {
                path,
                hash,
                size,
                game,
                ..
            } => {
                // 即使只有清单、没有游戏文件，也必须重验原始 ZIP，不能在预览后被替换。
                job.progress("核验 MMC 整合包", 0, 0);
                let mut zip = Archive::open(path, Some((hash, *size)), job)?;
                zip.extract(std::slice::from_ref(game), destination, job)?;
            }
            Input::Folder {
                path,
                game,
                index,
                config,
                files,
            } => {
                // 拷贝前后分别检查入口及目录身份。游戏内文件由 copy_checked 在同一遍复制中校验。
                let check = || -> Result<()> {
                    files::local_root(path)?;
                    mmc::pack::check_patches(path, &self.document)?;
                    ensure!(
                        path.join(mmc::pack::game_folder(path)?) == *game
                            && read(path, "mmc-pack.json", io::MAX_CONFIG, job)? == *index
                            && read(path, "instance.cfg", 256 * 1024, job)? == *config,
                        "预览后的来源实例已改变，请重新选择。"
                    );
                    Ok(())
                };
                check()?;
                // 仅统计通过预览筛选的游戏文件，纯组件实例不创建空复制步骤。
                if !files.is_empty() {
                    job.progress("复制 MMC 实例", 0, files.len());
                }
                for (i, entry) in files.iter().enumerate() {
                    job.check()?;
                    ensure!(
                        matches!(&entry.origin, Origin::Local(root) if root == game),
                        "来源目录与预览不一致。"
                    );
                    let source = files::target(game, &entry.path, false)?;
                    let target = files::target(destination, &entry.path, true)?;
                    // 只显示游戏内路径，复制时若源文件与预览摘要不符则不增加完成数。
                    let activity = job.track_file(&entry.path, entry.size, FileAction::Write);
                    files::copy_checked(
                        &source,
                        &target,
                        entry.size,
                        &entry.hash,
                        None,
                        false,
                        job,
                    )?;
                    activity.finish();
                    job.progress("复制 MMC 实例", i + 1, files.len());
                }
                check()?;
            }
        }
        Ok(())
    }
}

/// 空前缀表示入口直接在 ZIP 根目录。两个入口必须同级，不能把两个不同实例拼成一份安装计划。
pub(super) fn prefix(archive: &Archive) -> Result<Option<String>> {
    let mut folder = None;
    let mut curse = false;
    for (path, directory) in archive.paths() {
        if directory {
            continue;
        }
        curse |= path == "manifest.json";
        let Some(base) = path
            .strip_suffix("mmc-pack.json")
            .filter(|s| s.is_empty() || s.ends_with('/'))
        else {
            continue;
        };
        ensure!(folder.is_none(), "ZIP 包含多份 MMC 实例，请一次导入一个。");
        folder = Some(base.to_owned());
    }
    ensure!(
        !curse || folder.is_none(),
        "ZIP 同时包含 CurseForge 和 MMC 清单，请核对来源。"
    );
    ensure!(
        curse || folder.is_some(),
        "未找到 CurseForge 或 MultiMC / Prism 整合包清单。"
    );
    Ok(folder)
}

pub(super) fn zip(path: &Path, mut archive: Archive, base: &str, job: &Job) -> Result<Preview> {
    let index = archive.member(&format!("{base}mmc-pack.json"), io::MAX_CONFIG, job)?;
    let config = archive.member(&format!("{base}instance.cfg"), 256 * 1024, job)?;
    let identity = identity(&index, &config)?;
    let mut patches = Vec::new();
    // 检查完整首级目录名。ZIP 可以省略显式目录项，两个拼写均存在时不能静默选择其一。
    let mut game = None;
    let mut count = 0;
    for (name, directory) in archive.paths() {
        job.check()?;
        let Some(relative) = name.strip_prefix(base) else {
            continue;
        };
        let (first, child) = relative.split_once('/').unwrap_or((relative, ""));
        if !directory
            && first.eq_ignore_ascii_case("patches")
            && child.to_ascii_lowercase().ends_with(".json")
        {
            // 先收集准确路径，待只读枚举结束再按需读取补丁，包内补丁一律不会直接解压执行。
            patches.push((name.to_owned(), child.to_owned()));
        }
        if matches!(first, "minecraft" | ".minecraft") {
            ensure!(
                game.is_none_or(|selected| selected == first),
                "整合包同时包含 minecraft 和 .minecraft，无法确定唯一游戏目录。"
            );
            game = Some(first);
            count += usize::from(!directory);
        }
    }
    // 没有游戏目录时仍然可以导入纯组件实例。绝不将整个外层目录作为覆盖层。
    let game = format!("{base}{}", game.unwrap_or(".minecraft"));
    for (path, patch) in patches {
        job.check()?;
        mmc::pack::check_patch(&identity.document, &patch, || {
            archive.member(&path, 256 * 1024, job)
        })?;
    }
    archive.audit(std::slice::from_ref(&game), job)?;
    let input = Input::Zip {
        path: path.to_owned(),
        hash: archive.hash,
        size: archive.size,
        game,
        count,
    };
    preview(identity, input)
}

/// 受限读取也校验真实句柄与本机路径，和模组文件采用完全一样的链接及别名检查。
fn read(folder: &Path, name: &str, limit: u64, job: &Job) -> Result<Vec<u8>> {
    let path = folder.join(name);
    let size = files::open(&path)
        .with_context(|| format!("无法读取实例中的 {name}。"))?
        .metadata()?
        .len();
    ensure!(size <= limit, "{name} 超过允许的大小。");
    let mut data = Vec::with_capacity(size as usize);
    files::read(&path, size, job, |chunk| {
        data.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(data)
}

pub(super) fn directory(path: &Path, job: &Job) -> Result<Preview> {
    files::local_root(path)?;
    let index = read(path, "mmc-pack.json", io::MAX_CONFIG, job)?;
    let config = read(path, "instance.cfg", 256 * 1024, job)?;
    // 在遍历或计算大型模组摘要之前，先确认来源类型、版本和加载器能被完整识别。
    let identity = identity(&index, &config)?;
    mmc::pack::check_patches(path, &identity.document)?;
    let game = path.join(mmc::pack::game_folder(path)?);
    let files = mmc_export::collect(&game, job)?;
    let input = Input::Folder {
        path: path.to_owned(),
        game,
        index,
        config,
        files,
    };
    preview(identity, input)
}

struct Identity {
    name: String,
    profile: Profile,
    extra_lite: Option<String>,
    document: Value,
}

fn identity(index: &[u8], config: &[u8]) -> Result<Identity> {
    // 仅抽取组件、实例名。原版和加载器均在用户确认后从受信任的清单取得，包内地址、锁和命令不执行。
    mmc::pack::check_type(config)?;
    let mut document: Value = serde_json::from_slice(index).context("无法解析 mmc-pack.json。")?;
    let mmc::pack::Components {
        mc,
        loader,
        loader_version,
        extra_lite,
    } = mmc::pack::portable(&mut document)?;
    let name = mmc::instance_name(config, &mc)?;
    ensure!(valid_text(&name, 256), "MMC 实例名称无效。");
    Ok(Identity {
        name: name.trim().to_owned(),
        extra_lite,
        profile: Profile {
            mc,
            loader,
            loader_version,
        },
        document,
    })
}

fn preview(identity: Identity, input: Input) -> Result<Preview> {
    let Identity {
        name,
        profile,
        document,
        extra_lite,
    } = identity;
    Plan {
        source: None,
        profile,
        kind: Kind::Pack,
        project: String::new(),
        release: String::new(),
        version: String::new(),
        payload: Payload::Mmc(Manifest {
            document,
            input,
            extra_lite,
        }),
    }
    .preview(name)
}

#[cfg(test)]
#[test]
fn mmc_prism_directory_and_zip_roundtrip() -> Result<()> {
    use crate::{
        library::Library,
        packs::{Options, install, local_pack},
    };
    use serde_json::json;
    use std::fs;
    // 仅使用本轮的离线临时库。Prism 样本保留不同顺序的依赖和禁用项，不引入 Java 或外部网络。
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let job = || Job::new(&egui::Context::default(), "核对实例");
    let source = root.join("instances/原始目录");
    let game = source.join("minecraft");
    fs::create_dir_all(game.join("mods"))?;
    fs::create_dir_all(game.join("saves/旅行世界"))?;
    fs::write(game.join("mods/示例.jar.disabled"), b"test")?;
    fs::write(game.join("saves/旅行世界/level.dat"), b"world")?;
    fs::write(game.join("options.txt"), b"renderDistance:8")?;
    let cfg = "[General]\nConfigVersion=1.3\nInstanceType=OneSix\nname=旅行 #1\nPreLaunchCommand=untrusted\n";
    fs::write(source.join("instance.cfg"), cfg)?;
    let mut pack = json!({"formatVersion":1,"extra":true,"components":[
        {"uid":"org.lwjgl3","dependencyOnly":true,"cachedVersion":"3.3.3"},
        {"uid":"net.fabricmc.fabric-loader","cachedVersion":"0.16.14"},
        {"uid":"net.minecraft","version":"1.21.1","custom":"keep"},
        {"uid":"net.fabricmc.intermediary","version":"1.21.1","dependencyOnly":true},
        {"uid":"other","disabled":true}
    ]});
    io::write_json(&source.join("mmc-pack.json"), &pack)?;
    let mut lib = Library::open(root.to_owned())?;
    let original = lib.instance("原始目录").context("未找到 Prism 实例")?;
    assert_eq!(original.game_dir(), game);
    assert!(original.needs_preparation()?);
    // 已停用组件的本地补丁不参与运行，替换官方入口的补丁必须在预览前拦截。
    mmc::pack::check_patch(&pack, "other.json", || panic!("停用项不应读取"))?;
    assert!(mmc::pack::check_patch(&pack, "net.minecraft.json", || Ok(vec![])).is_err());
    let directory = local_pack(&source.join("instance.cfg"), &job())?;
    assert_eq!(
        (
            &*directory.name,
            &*directory.loader,
            &*directory.loader_version
        ),
        ("旅行 #1", "fabric", "0.16.14")
    );
    // 本机目录迁移保留游戏选项，分享用 ZIP 的默认勾选范围单独核对。
    assert_eq!(directory.required, 2);
    // 两个有效加载器绝不回退到原版。再模拟手动切到原版，验证其他组件和扩展可往返。
    pack["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"uid":"net.minecraftforge","version":"52.0.1"}));
    assert!(mmc::pack::parse(&pack).is_err());
    pack["components"].as_array_mut().unwrap().pop();
    let plain =
        json!({"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"}]});
    let updated = mmc::pack::update(pack, &plain)?;
    io::write_json(&source.join("mmc-pack.json"), &updated)?;
    lib.scan()?;
    let item = lib.instance("原始目录").context("未找到已切换实例")?;
    let zip = root.join("旅行.zip");
    // 模拟用户沿用默认选择。存档和设置都应在列表中可见，但不能自动进入分享包。
    let files = mmc_export::export_files(root, item, &job())?;
    for name in ["saves/旅行世界/level.dat", "options.txt"] {
        assert!(
            files.iter().any(|f| f.path == name && !f.default_selected),
            "{name}"
        );
    }
    let selected: Vec<_> = files.into_iter().filter(|f| f.default_selected).collect();
    mmc_export::export_pack(
        root,
        item,
        &zip,
        super::ExportFormat::Mmc,
        "",
        "",
        &selected,
        &job(),
    )?;
    let preview = local_pack(&zip, &job())?;
    assert_eq!(preview.name, "旅行 #1");
    assert_eq!(preview.required, 1);
    let installed = install(
        root,
        &preview,
        &[],
        None,
        None,
        &Options::default(),
        &|_| panic!("不应请求网络补齐"),
        &job(),
    )?;
    lib.scan()?;
    let copy = lib.instance("旅行 #1").context("未找到导入实例")?;
    assert!(copy.needs_preparation()?);
    assert_eq!(copy.version, "1.21.1");
    assert!(copy.content_metadata(root)?.is_none());
    assert_eq!(
        fs::read(copy.game_dir().join("mods/示例.jar.disabled"))?,
        b"test"
    );
    assert!(!copy.game_dir().join("saves").exists());
    assert!(!copy.game_dir().join("options.txt").exists());
    assert!(!fs::read_to_string(installed.join("instance.cfg"))?.contains("untrusted"));
    assert_eq!(io::read_json(&installed.join("mmc-pack.json"))?, updated);
    assert_eq!(fs::read_to_string(source.join("instance.cfg"))?, cfg);
    Ok(())
}
