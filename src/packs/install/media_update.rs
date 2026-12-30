//! 原位更新单个资源 ZIP。游戏通过文件名引用资源包和光影包，更新时保留该名称及启用顺序。
use super::*;
use crate::packs::{Project, Release, media_versions, text};

/// 按安装时的原始字节保存记录。网络查询可能耗时较长，提交前需识别外部编辑。
struct Record {
    path: PathBuf,
    original: Option<Vec<u8>>,
    data: Value,
}

impl Record {
    fn read(path: PathBuf, job: &Job) -> Result<Self> {
        let original = record(&path, job)?;
        let data = match &original {
            Some(bytes) => serde_json::from_slice(bytes)?,
            None => json!({}),
        };
        ensure!(data.is_object(), "安装记录格式有误。");
        Ok(Self {
            path,
            original,
            data,
        })
    }

    fn verify(&self, job: &Job) -> Result<()> {
        ensure!(
            record(&self.path, job)? == self.original,
            "安装记录发生变化，请重新扫描。"
        );
        Ok(())
    }
}

/// 来源与文件摘要必须同时吻合。回收后重新导入同名 ZIP 时，过期的记录不能授权覆盖。
struct Local {
    relative: String,
    path: PathBuf,
    identity: files::Identity,
    size: u64,
    sha1: String,
    mr: Record,
    cf: Record,
}

impl Local {
    fn read(target: &Target, folder: &str, path: &Path, job: &Job) -> Result<Self> {
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .context("文件名无效。")?;
        let relative = format!("{folder}/{name}");
        ensure!(
            curse::safe_name(name, Kind::Resource)
                && files::target(&target.game_dir(), &relative, false)? == path,
            "所选文件不属于该资源目录。"
        );
        let identity = files::identity(path)?;
        let size = fs::symlink_metadata(path)?.len();
        ensure!((1..=files::MAX_FILE).contains(&size), "压缩包大小无效。");
        let sha1 = files::digest(path, size, 160, job)?;
        Ok(Self {
            relative,
            path: path.to_owned(),
            identity,
            size,
            sha1,
            mr: Record::read(target.path.join(MODRINTH_MEDIA), job)?,
            cf: Record::read(target.path.join("curseforge.json"), job)?,
        })
    }

    fn source(&self, kind: Kind, job: &Job) -> Result<Option<(Source, String, String)>> {
        let mut found = None;
        let name = self
            .path
            .file_name()
            .and_then(|v| v.to_str())
            .context("文件名无效。")?;
        // CurseForge 的资源包和光影包可以同名同内容；已声明类别的记录不能跨目录认领。
        for (id, row) in self.cf.data.as_object().context("安装记录无效。")? {
            if row.get("classId").is_some_and(|value| *value != curse::class(kind))
                || row.get("gameId").is_some_and(|value| *value != 432)
                || row.get("size").is_some_and(|value| *value != self.size)
            {
                continue;
            }
            if row["file"] == name && row["sha1"] == self.sha1 {
                ensure!(found.is_none(), "同一文件关联了多个项目，请检查安装记录。");
                let version = row["fileId"].as_u64().context("缺少已安装的版本编号。")?;
                found = Some((Source::CurseForge, id.clone(), version.to_string()));
            }
        }
        // Modrinth 允许同项目多种分辨率共存，只核对本次选择的相对路径。
        let row = &self.mr.data[&self.relative];
        if row["size"] == self.size
            && files::matches(&self.path, self.size, text(&row["hash"]), job)?
        {
            ensure!(found.is_none(), "文件同时关联多个平台，未自动替换。");
            found = Some((
                Source::Modrinth,
                text(&row["projectId"]).to_owned(),
                text(&row["versionId"]).to_owned(),
            ));
        }
        Ok(found)
    }

    /// 复用安装事务，先移入旧件，再无覆盖地放入新版，最后更新来源记录。
    fn publish(self, stage: TempDir, source: Source, job: &Job) -> Result<()> {
        let lock = if source == Source::Modrinth {
            &self.mr
        } else {
            &self.cf
        };
        let next = stage.path().join("next.json");
        io::write_json(&next, &lock.data).context("无法暂存安装记录，已保留原文件。")?;
        let backup = if let Some(bytes) = &lock.original {
            let path = stage.path().join("previous.json");
            io::write_atomic(&path, bytes).context("无法备份安装记录，已保留原文件。")?;
            Some(path)
        } else {
            None
        };
        self.mr
            .verify(job)
            .context("无法核对 Modrinth 安装记录，请重新扫描。")?;
        self.cf
            .verify(job)
            .context("无法核对 CurseForge 安装记录，请重新扫描。")?;
        let held = stage.path().join("previous.zip");
        let mut changes = Changes::default();
        job.commit()?;
        let result = (|| -> Result<()> {
            changes.hold(self.path.clone(), held.clone(), self.identity)?;
            ensure!(
                files::matches(&held, self.size, &self.sha1, job)?,
                "原文件已经改变。"
            );
            changes.publish(stage.path().join("new.zip"), self.path, None)?;
            lock.verify(job)?;
            // 只有旧件和新件仍然位于刚才提交的位置时，才能登记新的版本号。
            for change in &changes.files {
                ensure!(
                    files::identity(&change.destination)? == change.identity,
                    "更新期间文件发生变化。"
                );
            }
            changes.publish(next, lock.path.clone(), backup)
        })();
        if let Err(error) = result {
            // 还原遇到外部占用时保留暂存目录，不能让临时目录析构带走玩家原件。
            if let Err(rollback) = changes.restore() {
                let recovery = stage.keep();
                eprintln!("更新回退失败，已保留 {}，{rollback:#}", recovery.display());
                return Err(error).context("无法完整还原，已保留原文件，请检查日志中的恢复目录。");
            }
            return Err(error).context("更新未完成，已撤回本次写入。请关闭占用文件的程序后重试。");
        }
        Ok(())
    }
}

/// 新旧文件名可以不同。只采用平台返回的主附件与摘要，写入位置取自用户选中的本地文件。
#[allow(clippy::too_many_arguments)]
fn prepare(
    root: &Path,
    local: &mut Local,
    project: &Project,
    release: &Release,
    options: &Options,
    prompt: &dyn Fn(Manual),
    job: &Job,
) -> Result<(Artifact, PathBuf)> {
    release.validate_file(project)?;
    match project.source {
        Source::Modrinth => {
            let file = modrinth_media::file(
                project.kind,
                &project.id,
                &release.id,
                &release.mc,
                &release.data,
            )?;
            let cached = network::download(root, Source::Modrinth, &file, job)?;
            local.mr.data[&local.relative] = json!({"projectId":project.id,"versionId":release.id,"size":file.size,"hash":file.hash});
            Ok((file, cached))
        }
        Source::CurseForge => {
            let file = curse::File::from_release(project, release)?;
            // 受限文件使用与安装相同的手动补齐窗口，完成后仍需核对完整压缩包。
            transfer::obtain(root, std::slice::from_ref(&file), options, prompt, job)?;
            let cached = files::cached(root, &file.sha1)?;
            // 资源包和光影包都在原位更新，file 继续保留游戏正在引用的本地名。
            let name = local.path.file_name().and_then(|value| value.to_str()).context("本地文件名无效。")?;
            let row = &mut local.cf.data[&project.id];
            *row = file.installed_record(name)?;
            // 已核验的官方名与发布编号、摘要同事务提交，官方改回原名时也不能沿用上次映射。
            row["platformFile"] = json!(file.name);
            Ok((
                Artifact {
                    path: file.name.clone(),
                    size: file.size,
                    hash: file.sha1.clone(),
                    origin: Origin::Curse(file),
                },
                cached,
            ))
        }
        _ => bail!("该平台不支持自动更新。"),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn update_media(
    root: &Path,
    target: &Target,
    kind: Kind,
    folder: &str,
    path: &Path,
    options: &Options,
    prompt: &dyn Fn(Manual),
    job: &Job,
) -> Result<bool> {
    ensure!(
        matches!(
            (kind, folder),
            (Kind::Resource, "resourcepacks" | "texturepacks") | (Kind::Shader, "shaderpacks")
        ),
        "资源目录与包类型不符。"
    );
    job.progress("核对本地版本", 0, 0);
    let index = verify_target(root, target).context("实例已经变化，请重新扫描。")?;
    let mut local = Local::read(target, folder, path, job)
        .context("无法读取压缩包或安装记录，请检查文件后重试。")?;
    let source = local
        .source(kind, job)
        .context("无法核对安装来源，请检查安装记录。")?;
    let origin = source
        .as_ref()
        .map(|(s, p, v)| (*s, p.as_str(), v.as_str()));
    job.progress("查找兼容正式版", 0, 0);
    let Some((project, release)) =
        media_versions::newer(kind, &target.mc, origin, &local.sha1, local.size, job)?
    else {
        return Ok(false);
    };
    ensure!(
        project.kind == kind
            && release.mc == target.mc
            && origin.map_or(project.source == Source::Modrinth, |(s, p, _)| s
                == project.source
                && p == project.id),
        "新版来源或游戏版本不符，未替换。"
    );
    let (file, cached) = prepare(root, &mut local, &project, &release, options, prompt, job)
        .context("无法获取新版压缩包，请检查网络或下载权限。")?;
    // 在同卷独立目录检查将要发布的实际字节。压缩包无效时仍完整保留当前安装。
    job.progress("核验新版压缩包", 0, 0);
    let stage = Builder::new()
        .prefix(".ko-media-")
        .tempdir_in(&target.path)
        .context("无法创建暂存目录，请检查写入权限。")?;
    let new = stage.path().join("new.zip");
    files::copy_checked(&cached, &new, file.size, &file.hash, None, false, job)
        .context("无法暂存新版，请检查磁盘空间和文件权限。")?;
    modrinth_media::check_archive(&new, folder, &file, job)
        .context("新版压缩包结构无效，已保留原文件。")?;
    ensure!(
        verify_target(root, target).context("无法核对实例。")? == index,
        "更新期间实例已变化，请重新扫描。"
    );
    local.publish(stage, project.source, job)?;
    Ok(true)
}

#[cfg(test)]
#[test]
fn curse_resource_export_keeps_enabled_name() -> Result<()> {
    curse_media_export(Kind::Resource)
}

#[cfg(test)]
#[test]
fn curse_shader_export_keeps_enabled_name() -> Result<()> {
    curse_media_export(Kind::Shader)
}

#[cfg(test)]
fn curse_media_export(kind: Kind) -> Result<()> {
    use crate::{library, packs};
    use std::{io::Write, sync::Arc};

    // 原实例按旧名启用资源包或光影包。用独立临时库和已缓存的 ZIP 模拟禁止直接分发的新版。
    let shader = kind == Kind::Shader;
    let (folder, class) = if shader { ("shaderpacks", 6552) } else { ("resourcepacks", 12) };
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let source = root.join("instances/original");
    let game = source.join(".minecraft");
    fs::create_dir_all(game.join(folder))?;
    let item = library::stage_mmc(
        &source,
        "原实例",
        &library::component_index("1.21.1", "", "")?,
    )?;
    let job = || Job::new(&egui::Context::default(), "核对资源包导出");
    let path = game.join(folder).join("old.zip");
    fs::write(&path, b"old")?;
    let old = files::digest(&path, 3, 160, &job())?;
    io::write_json(
        &source.join("curseforge.json"),
        &json!({"123":{"file":"old.zip", "fileId":455, "sha1":old}}),
    )?;
    let settings = concat!(
        "\u{feff}resourcePacks:[\"vanilla\",\"file/old.zip\",\"file/old.zip.bak\",\"mod:old.zip\"]\r\n",
        "incompatibleResourcePacks:[\"old.zip\"]\r\n",
        "other:file/old.zip"
    );
    fs::write(game.join("options.txt"), settings)?;
    let configs = ["config/iris.properties", "config/oculus.properties", "optionsshaders.txt"];
    let properties = "\u{feff}# shaderPack=old.zip\r\n  shaderPack : ol\\u0064.zip\r\nenableShaders=true\r\nother=old.zip";
    if shader {
        fs::create_dir(game.join("config"))?;
        for config in configs {
            fs::write(game.join(config), properties)?;
        }
    }

    let stage = tempfile::tempdir_in(&source)?;
    let new = stage.path().join("new.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&new)?);
    zip.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())?;
    zip.write_all(br#"{"pack":{"pack_format":34,"description":"test"}}"#)?;
    if shader {
        zip.start_file("shaders/test.fsh", zip::write::SimpleFileOptions::default())?;
        zip.write_all(b"void main(){}")?;
    }
    let size = zip.finish()?.metadata()?.len();
    let sha1 = files::digest(&new, size, 160, &job())?;
    fs::copy(&new, files::cached(&root, &sha1)?)?;
    let project = curse::from_project(
        json!({"id":123,"name":"Test","gameId":432,"classId":class,"allowModDistribution":false}),
        kind,
    )?;
    let release = Release {
        id: "456".into(),
        name: "新版".into(),
        mc: item.version.clone(),
        loader: String::new(),
        website: String::new(),
        source: Source::CurseForge,
        project: project.id.clone(),
        data: Arc::new(json!({
            "id":456,"modId":123,"fileName":"new.zip","fileLength":size,"isAvailable":true,
            "hashes":[{"algo":1,"value":sha1}]
        })),
    };
    // 经过实际更新记录和文件提交流程，而不是在测试中直接构造新名称映射。
    let mut local = Local::read(&item.target(), folder, &path, &job())?;
    let (file, _) = prepare(
        &root,
        &mut local,
        &project,
        &release,
        &Options::default(),
        &|_| panic!("已有校验缓存，不应请求补齐"),
        &job(),
    )?;
    modrinth_media::check_archive(&new, folder, &file, &job())?;
    local.publish(stage, Source::CurseForge, &job())?;
    assert!(files::matches(&path, size, &sha1, &job())?);

    // 只勾选 ZIP 时不导出设置；同时勾选时只改写两个列表的精确匹配项，保留顺序、BOM 和换行。
    let mut selected = packs::export_files(&root, &item, &job())?;
    for with_settings in [true, false] {
        if !with_settings {
            selected.retain(|entry| entry.path != "options.txt" && !configs.contains(&entry.path.as_str()));
        }
        let output = root.join(format!("pack-{with_settings}.zip"));
        packs::export_pack(
            &root,
            &item,
            &output,
            packs::ExportFormat::CurseForge,
            "1.0",
            "",
            &selected,
            &job(),
        )?;
        let mut archive = Archive::open(&output, None, &job())?;
        let manifest: Value =
            serde_json::from_slice(&archive.member("manifest.json", files::MIB, &job())?)?;
        assert_eq!(
            manifest["files"],
            json!([{"projectID":123,"fileID":456,"required":true}])
        );
        assert!(!archive.contains_file(|name| name.starts_with(&format!("overrides/{folder}/"))));
        if shader {
            // 三个引擎共用相同属性语法；注释、开关和其他字段不变，未勾选的配置绝不能被补进压缩包。
            for config in configs {
                let member = format!("overrides/{config}");
                assert_eq!(archive.contains_file(|name| name == member), with_settings);
                if with_settings {
                    let copy = archive.member(&member, files::MIB, &job())?;
                    assert_eq!(String::from_utf8(copy)?, properties.replace("ol\\u0064.zip", "new.zip"));
                }
                assert_eq!(fs::read_to_string(game.join(config))?, properties);
            }
        }
        assert_eq!(
            archive.contains_file(|name| name == "overrides/options.txt"),
            with_settings
        );
        if with_settings {
            let copy = archive.member("overrides/options.txt", files::MIB, &job())?;
            let expected = concat!(
                "\u{feff}resourcePacks:[\"vanilla\",\"file/new.zip\",\"file/old.zip.bak\",\"mod:old.zip\"]\r\n",
                "incompatibleResourcePacks:[\"new.zip\"]\r\n",
                "other:file/old.zip"
            );
            assert_eq!(String::from_utf8(copy)?, if shader { settings } else { expected });
        }
    }
    assert_eq!(fs::read_to_string(game.join("options.txt"))?, settings);
    if shader {
        // 即使当前磁盘路径不同，平台落盘名也不能撞上覆盖目录中的另一份 ZIP。
        fs::write(game.join("shaderpacks/NEW.zip"), b"other")?;
        let selected = packs::export_files(&root, &item, &job())?;
        let output = root.join("collision.zip");
        assert!(packs::export_pack(
            &root, &item, &output, packs::ExportFormat::CurseForge, "1.0", "", &selected, &job(),
        ).is_err());
        assert!(!output.exists());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn media_batch_publish_and_restore() -> Result<()> {
    // 只在临时目录操作。第一轮故意缺少待发布文件，模拟移走旧包后写入失败。
    let temp = tempfile::tempdir()?;
    let target = Target {
        path: temp.path().canonicalize()?,
        game_folder: ".minecraft",
        mc: "1.21.1".into(),
        loader: String::new(),
        loader_version: String::new(),
    };
    let ctx = egui::Context::default();
    for (folder, source) in [
        ("resourcepacks", Source::Modrinth),
        ("shaderpacks", Source::CurseForge),
    ] {
        let dir = target.game_dir().join(folder);
        fs::create_dir_all(&dir)?;
        let path = dir.join("chosen.zip");
        fs::write(&path, b"original")?;
        for success in [false, true] {
            let job = Job::new(&ctx, "测试更新事务");
            let mut local = Local::read(&target, folder, &path, &job)?;
            let stage = tempfile::tempdir_in(&target.path)?;
            let lock = if source == Source::Modrinth {
                &mut local.mr
            } else {
                &mut local.cf
            };
            let record_path = lock.path.clone();
            lock.data = json!({"test":"new"});
            if success {
                fs::write(stage.path().join("new.zip"), b"updated")?;
            }
            assert_eq!(local.publish(stage, source, &job).is_ok(), success);
            if success {
                assert_eq!(fs::read(&path)?, b"updated");
                assert_eq!(io::read_json(&record_path)?["test"], "new");
            } else {
                assert_eq!(fs::read(&path)?, b"original");
                assert!(!record_path.exists());
            }
        }
    }
    Ok(())
}
