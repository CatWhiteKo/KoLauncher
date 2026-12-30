//! 访客端独立核验来源并在同一卷暂存。房间不提供下载地址、安装目录、文件名、脚本或任何 JAR 字节。
use super::*;
use crate::{
    game::{self, ModLoader},
    io, library,
    packs::{Kind, Source, curse, jarinfo, modrinth_mod, network},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use url::Url;

pub(crate) struct Missing {
    pub index: usize,
    pub reason: &'static str,
}

pub(crate) enum Completion {
    Manual(Vec<Missing>),
    Published { id: String, uuid: String },
}

pub(crate) struct Request {
    manifest: Arc<Manifest>,
    copies: HashMap<String, inventory::Reuse>,
    available: Vec<Instance>,
    manual: HashMap<usize, PathBuf>,
    unknown: bool,
    track: bool,
}

/// 仅平台适配器能产生自动安装来源。手选文件独立保存物理身份，绝不根据房间提示搜索用户下载目录。
enum SourceFile {
    Modrinth(modrinth_mod::Mod),
    Curse(curse::File),
    Chosen(PathBuf, files::Identity),
}

struct Planned {
    index: usize,
    filename: String,
    source: SourceFile,
}

fn modrinth_file(data: &Value, host: &Manifest, entry: &Module) -> Option<modrinth_mod::Mod> {
    // 摘要命中的可能是同一发布下的非主附件。只接受主 JAR、精确版本、尺寸和两份摘要均一致的结果。
    if data["status"] != "listed" {
        return None;
    }
    let file = modrinth_mod::Mod::parse(data, &host.mc, &host.loader).ok()?;
    if let Some(Reference::Modrinth { project, release }) = &entry.origin
        && (&file.project != project || &file.version != release)
    {
        return None;
    }
    (file.file.size == entry.size
        && file.file.hash == entry.sha512
        && file.sha1.as_deref() == Some(entry.sha1.as_str())
        && file.environment != Some("server_only"))
    .then_some(file)
}

fn identify(host: &Manifest, indices: &[usize], job: &Job) -> Result<HashMap<usize, SourceFile>> {
    let mut verified = HashMap::new();
    let mut metadata = 0u64;
    for group in indices.chunks(32) {
        job.check()?;
        let mut hashes = Vec::new();
        let mut references = Vec::new();
        for &index in group {
            let entry = &host.mods[index];
            if let Some(Reference::CurseForge { project, file }) = &entry.origin {
                references.push(curse::Reference {
                    project: *project,
                    id: *file,
                    required: true,
                });
            } else {
                // 没有本机安装记录时也允许按强摘要查询。找不到精确发布就交还给用户，不搜索相似名称。
                hashes.push(&entry.sha512);
            }
        }
        if !hashes.is_empty() {
            let response = network::post(
                Url::parse("https://api.modrinth.com/v2/version_files")?,
                &json!({"algorithm":"sha512", "hashes":hashes}),
                20,
                job,
            )?;
            ensure!(response.is_object(), "Modrinth 文件查询返回无效。");
            let mut candidates = Vec::new();
            for &index in group {
                let entry = &host.mods[index];
                if matches!(&entry.origin, Some(Reference::CurseForge { .. })) {
                    continue;
                }
                if let Some(file) = response
                    .get(&entry.sha512)
                    .and_then(|row| modrinth_file(row, host, entry))
                {
                    candidates.push((index, file));
                }
            }
            if !candidates.is_empty() {
                // 单独核对项目分类和客户端支持，不能把数据包、插件或服务端专属文件作为客户端代码。
                let ids: Vec<_> = candidates.iter().map(|(_, file)| &file.project).collect();
                let mut endpoint = Url::parse("https://api.modrinth.com/v2/projects")?;
                endpoint
                    .query_pairs_mut()
                    .append_pair("ids", &serde_json::to_string(&ids)?);
                let projects = network::catalog(Source::Modrinth, endpoint, job)?;
                let rows = projects.as_array().context("Modrinth 项目查询返回无效。")?;
                for (index, mut file) in candidates {
                    if rows.iter().any(|row| {
                        row["id"] == file.project
                            && row["project_type"] == "mod"
                            && row["status"] == "approved"
                            && row["client_side"] != "unsupported"
                    }) {
                        // 不解析或追加房主清单之外的依赖。限制跨批次累计保留的关系数据。
                        file.required = Vec::new();
                        metadata += serde_json::to_vec(&file.incompatible)?.len() as u64;
                        ensure!(metadata <= io::MAX_CONFIG, "联机文件的来源元数据过大。");
                        verified.insert(index, SourceFile::Modrinth(file));
                    }
                }
            }
        }
        if !references.is_empty() {
            // 当前分发许可与项目分类统一由已有绑定器核实。拒绝分发时不猜 CDN、不换站绕过。
            let files = match curse::bind(&references, Source::CurseForge, job) {
                Ok(files) => files,
                Err(error) => {
                    job.check()?;
                    eprintln!("联机文件无法核实 CurseForge 授权，转手动处理，{error:#}");
                    continue;
                }
            };
            for &index in group {
                let entry = &host.mods[index];
                let Some(Reference::CurseForge { project, file }) = &entry.origin else {
                    continue;
                };
                if let Some(row) = files.get(file)
                    && row.id == *file
                    && row.project == *project
                    && row.kind == Some(Kind::Mod)
                    && row.size == entry.size
                    && row.sha1 == entry.sha1
                    && row.download.is_some()
                {
                    verified.insert(index, SourceFile::Curse(row.clone()));
                }
            }
        }
    }
    Ok(verified)
}

impl Request {
    pub(crate) fn new(
        manifest: Arc<Manifest>,
        matches: Option<&Matches>,
        manual: HashMap<usize, PathBuf>,
        unknown: bool,
        track: bool,
        available: Vec<Instance>,
    ) -> Self {
        // 冻结此刻未被其它写入占用的候选，后续不根据主窗口新选择改变复制源。
        let current: HashMap<_, _> = available
            .iter()
            .map(|item| (item.uuid.as_str(), item))
            .collect();
        let copies = matches
            .into_iter()
            .flat_map(|report| report.copies.iter())
            .filter(|(_, source)| {
                current.get(source.item.uuid.as_str()).copied() == Some(source.item.as_ref())
            })
            .map(|(key, source)| (key.clone(), source.clone()))
            .collect();
        Self {
            manifest,
            copies,
            available,
            manual,
            unknown,
            track,
        }
    }

    fn plan(&self, job: &Job) -> Result<Result<Vec<Planned>, Vec<Missing>>> {
        let host = &self.manifest;
        let mut plan = Vec::new();
        let mut manual = Vec::new();
        let mut automatic = Vec::new();
        for (index, entry) in host.mods.iter().enumerate() {
            job.check()?;
            if !entry.relevant() || (entry.side == Side::Unknown && !self.unknown) {
                continue;
            }
            if let Some(path) = self.manual.get(&index) {
                // 手选只能是玩家本地明确指定的完整 JAR，既不移动也不登记为平台文件。
                files::local_root(path.parent().context("请选择本地 JAR 文件。")?)?;
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .context("文件名无效。")?;
                ensure!(
                    curse::safe_name(name, Kind::Mod),
                    "请选择安全的 JAR 文件名。"
                );
                let identity = files::identity(path)?;
                if !files::matches(path, entry.size, &entry.sha512, job)? || !jarinfo::valid(path) {
                    manual.push(Missing {
                        index,
                        reason: t("所选文件不符，请重新选择", "Wrong file. Select again"),
                    });
                    continue;
                }
                plan.push(Planned {
                    index,
                    filename: name.to_owned(),
                    source: SourceFile::Chosen(path.clone(), identity),
                });
            } else {
                automatic.push(index);
            }
        }
        job.progress(t("核验平台发布", "Verifying releases"), 0, automatic.len());
        let mut verified = identify(host, &automatic, job)?;
        for index in automatic {
            let Some(source) = verified.remove(&index) else {
                manual.push(Missing {
                    index,
                    reason: t(
                        "受限或未核实，请手选原件",
                        "Restricted or unknown. Choose exact JAR",
                    ),
                });
                continue;
            };
            let filename = match &source {
                SourceFile::Modrinth(file) => file
                    .file
                    .path
                    .strip_prefix("mods/")
                    .context("Modrinth 路径无效。")?
                    .to_owned(),
                SourceFile::Curse(file) => file.name.clone(),
                SourceFile::Chosen(..) => unreachable!(),
            };
            plan.push(Planned {
                index,
                filename,
                source,
            });
        }
        if !manual.is_empty() {
            manual.sort_by_key(|entry| entry.index);
            return Ok(Err(manual));
        }
        let mut names = HashSet::new();
        let mut projects = HashSet::new();
        for row in &plan {
            // 跨站同名、大小写冲突、一个项目多个发布都不能用最后一个文件覆盖前面的文件。
            ensure!(
                curse::safe_name(&row.filename, Kind::Mod)
                    && names.insert(files::key(&row.filename)),
                "联机文件重名或名称无效：{}",
                row.filename
            );
            let project = match &row.source {
                SourceFile::Modrinth(file) => (Source::Modrinth, file.project.clone()),
                SourceFile::Curse(file) => (Source::CurseForge, file.project.to_string()),
                SourceFile::Chosen(..) => continue,
            };
            ensure!(projects.insert(project), "房间清单包含同一项目的多个版本。");
        }
        Ok(Ok(plan))
    }

    fn obtain(&self, root: &Path, row: &Planned, destination: &Path, job: &Job) -> Result<()> {
        let entry = &self.manifest.mods[row.index];
        let copy = |path: &Path| {
            files::copy_checked(
                path,
                destination,
                entry.size,
                &entry.sha512,
                Some(&entry.sha1),
                false,
                job,
            )
        };
        if let SourceFile::Chosen(path, identity) = &row.source {
            files::local_root(path.parent().context("本地文件位置无效。")?)?;
            ensure!(
                files::identity(path)? == *identity,
                "手选文件已变化，请重选。"
            );
            return copy(path);
        }
        if let Some(local) = self.copies.get(&entry.sha512) {
            // 复制前锁定实例、游戏和模组目录；原件只读，不能建立会让两个实例联动的硬链接。
            let _instance = local.item.cover_guard()?;
            let _game = library::identify_directory(&local.item.game_dir())?;
            let _mods = library::identify_directory(&local.item.game_dir().join("mods"))?;
            let path = local.source(root)?;
            copy(&path)?;
            local.source(root)?;
            return Ok(());
        }
        match &row.source {
            SourceFile::Modrinth(file) => {
                network::download_verified(root, Source::Modrinth, &file.file, job, copy)
            }
            SourceFile::Curse(file) => {
                let path = files::cached(root, &file.sha1)?;
                let _slot = network::reserve_download(&path, job)?;
                if !files::matches(&path, file.size, &file.sha1, job)? {
                    io::space::require(root, file.size)?;
                    network::authorized(file, None, &path, true, false, job, |_| {})?;
                }
                copy(&path)
            }
            SourceFile::Chosen(..) => unreachable!(),
        }
    }

    pub(crate) fn publish(mut self, root: &Path, job: &Job) -> Result<Completion> {
        job.check()?;
        let host = &self.manifest;
        host.validate()?;
        let plan = match self.plan(job)? {
            Ok(plan) => plan,
            Err(missing) => return Ok(Completion::Manual(missing)),
        };
        // 跨实例复用只在玩家明确创建后开始。仅按已核验目标的长度筛选，不全量扫描或启用原件。
        let needed = plan
            .iter()
            .filter(|row| !matches!(&row.source, SourceFile::Chosen(..)))
            .map(|row| &host.mods[row.index]);
        inventory::reuse(root, &self.available, needed, &mut self.copies, job)?;
        // 组件同样使用可信目录的精确版本，房主只提供用于比较的编号，不能选择仓库或执行安装命令。
        let mirror = job.download_sources().mirror(game::DownloadKind::Manifest);
        ensure!(
            game::versions(root, mirror, job)?
                .iter()
                .any(|row| row["id"] == host.mc),
            "游戏版本不在发布目录中。"
        );
        if !host.loader.is_empty() {
            let kind = [
                ModLoader::Fabric,
                ModLoader::Forge,
                ModLoader::NeoForge,
                ModLoader::Quilt,
            ]
            .into_iter()
            .find(|kind| kind.id() == host.loader)
            .context("不支持此加载器。")?;
            ensure!(
                game::loader_versions(&host.mc, kind, job)?
                    .iter()
                    .any(|release| release.version == host.build),
                "加载器构建不适用于该游戏版本。"
            );
        }
        let index = library::component_index(&host.mc, &host.loader, &host.build)?;
        let name = format!("{} {}", t("联机", "Room"), host.mc);
        Instance::validate_name(&name)?;
        let folder = library::folders::ensure_instances(root)?;
        let (_parent, parent_id) = library::identify_directory(&folder)?;
        let staging = tempfile::Builder::new()
            .prefix(".ko-room-")
            .tempdir_in(&folder)?;
        let _staging = library::identify_directory(staging.path())?;
        let stage = files::directory(staging.path(), "instance")?;
        let stage_guard = library::identify_directory(&stage)?;
        let game = files::directory(&stage, ".minecraft")?;
        let game_guard = library::identify_directory(&game)?;
        let mods = files::directory(&game, "mods")?;
        let mods_guard = library::identify_directory(&mods)?;
        io::space::require(
            &game,
            plan.iter().map(|row| host.mods[row.index].size).sum(),
        )?;
        let done = Mutex::new(0);
        let title = t("补齐联机模组", "Preparing room mods");
        job.progress(title, 0, plan.len());
        let staged = network::download_batch(plan.iter().collect(), job, |row| {
            job.check()?;
            let path = files::target(&game, &format!("mods/{}", row.filename), false)?;
            self.obtain(root, row, &path, job)?;
            let stamp = files::identity(&path)?;
            ensure!(
                jarinfo::valid(&path),
                "文件不是完整的 JAR：{}",
                row.filename
            );
            let mut count = done.lock().expect("联机进度锁异常");
            *count += 1;
            job.progress(title, *count, plan.len());
            Ok((path, stamp))
        })?;
        // 网络阶段可能持续较久。写入本地元数据前不能接管第三方放入的入口、配置或额外游戏目录。
        only_child(&stage, ".minecraft")?;
        only_child(&game, "mods")?;
        if self.track {
            records(&stage, &plan, job)?;
        }
        // 仅创建新的 MMC 组件与身份。首次启动沿用正常准备路径，不继承任何原实例的账户、命令或配置。
        let ready = library::stage_mmc(&stage, &name, &index)?;
        ensure!(
            ready.version == host.mc
                && ready.loader == host.loader
                && ready.loader_version == host.build,
            "暂存组件与联机清单不符。"
        );
        ensure!(
            library::folders::instances(root) == folder
                && library::identify_directory(&folder)?.1 == parent_id
                && library::identify_directory(&stage)?.1 == stage_guard.1
                && library::identify_directory(&game)?.1 == game_guard.1
                && library::identify_directory(&mods)?.1 == mods_guard.1,
            "联机实例目录已变化。"
        );
        // 提交前复查文件集合与身份。任何冲突、撤销、校验失败都不会留下半个可见实例。
        let mut count = 0;
        for entry in fs::read_dir(&mods)? {
            job.check()?;
            ensure!(entry?.file_type()?.is_file(), "暂存目录出现非预期条目。");
            count += 1;
        }
        ensure!(count == staged.len(), "暂存文件数量已变化。");
        let mut provided = HashSet::new();
        for (path, stamp) in staged {
            job.check()?;
            ensure!(files::identity(&path)? == stamp, "暂存模组已变化。");
            if let Some(info) = jarinfo::title(&path, &host.loader) {
                ensure!(
                    info.environment != managed::Environment::Server,
                    "不能把服务端专属组件安装到客户端。"
                );
                for (id, _, alias) in info.declarations.providers {
                    ensure!(alias || provided.insert(id), "联机清单包含重复的模组 ID。");
                }
            }
        }
        only_child(&game, "mods")?;
        ensure!(
            Instance::load(stage.clone())? == ready && ready.needs_preparation()?,
            "联机实例组件或身份已变化。"
        );
        drop((mods_guard, game_guard, stage_guard));
        let id = library::publish_directory(&folder, &stage, &name, job)?;
        Ok(Completion::Published {
            id,
            uuid: ready.uuid,
        })
    }
}

fn only_child(folder: &Path, name: &str) -> Result<()> {
    let mut children = fs::read_dir(folder)?;
    let child = children.next().context("联机暂存目录缺失。")??;
    ensure!(
        child.file_name() == name && child.file_type()?.is_dir() && children.next().is_none(),
        "联机暂存目录包含其它文件。"
    );
    Ok(())
}

fn records(stage: &Path, plan: &[Planned], job: &Job) -> Result<()> {
    // 只保存本机向平台核实的安装元数据，手动补齐的文件保持本地来源，不写入任何邀请信息。
    let mut mr = json!({});
    let mut cf = json!({});
    for row in plan {
        job.check()?;
        match &row.source {
            SourceFile::Modrinth(file) => {
                mr[&file.project] = json!({"file":row.filename,"versionId":file.version,"hash":file.file.hash,
                    "size":file.file.size,"environment":file.environment,"incompatible":file.incompatible});
            }
            SourceFile::Curse(file) => {
                cf[file.project.to_string()] = file.installed_record(&row.filename)?;
            }
            SourceFile::Chosen(..) => (),
        }
    }
    for (name, data) in [("modrinth.json", mr), ("curseforge.json", cf)] {
        if data.as_object().is_some_and(|value| !value.is_empty()) {
            let bytes = serde_json::to_vec(&data)?;
            ensure!(bytes.len() as u64 <= io::MAX_CONFIG, "联机来源记录过大。");
            io::write_atomic(&stage.join(name), &bytes)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_only_accepts_exact_platform_primary_jar() -> Result<()> {
        // 只检查内存中的平台回包，绝不连接示例域名或访问真实服务。
        let host = Manifest::decode(&serde_json::to_vec(&json!({
            "mc":"1.20.1", "loader":"fabric", "build":"0.15.11",
            "mods":[{"id":"sample","name":"Sample","version":"1","side":"Both","size":123,
                "sha1":"a".repeat(40),"sha512":"b".repeat(128),
                "origin":{"Modrinth":{"project":"abc12345","release":"def12345"}}}]
        }))?)?;
        let mut data = json!({
            "id":"def12345", "project_id":"abc12345", "status":"listed", "dependencies":[],
            "loaders":["fabric"], "game_versions":["1.20.1"],
            "files":[{"filename":"sample.jar","size":123,"primary":true,
                "url":"https://cdn.modrinth.com/data/abc12345/versions/def12345/sample.jar",
                "hashes":{"sha1":"a".repeat(40),"sha512":"b".repeat(128)}}]
        });
        let valid = |data: &Value| modrinth_file(data, &host, &host.mods[0]).is_some();
        assert!(valid(&data));
        data["files"][0]["hashes"]["sha512"] = "c".repeat(128).into();
        assert!(!valid(&data));
        data["files"][0]["hashes"]["sha512"] = "b".repeat(128).into();
        data["files"][0]["url"] = "https://example.invalid/sample.jar".into();
        assert!(!valid(&data));
        Ok(())
    }
}
