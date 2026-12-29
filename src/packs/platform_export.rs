//! 平台整合包的清单。仅使用分享筛选后的游戏文件，绝不把本机安装记录直接复制到归档中。
use super::{
    Artifact, files, fixed_version, install, minecraft_version, modrinth, network, numeric_id,
    rows, supported_loader, text, valid_text, valid_version,
};
use crate::{job::Job, library::Instance, mmc::Digest, settings::MediaBatch};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExportFormat {
    Mmc,
    CurseForge,
    Modrinth,
}

impl ExportFormat {
    /// 两种 ZIP 格式的内部布局不同，保存对话框与写入器都以用户选择的格式为准。
    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Modrinth => "mrpack",
            Self::Mmc | Self::CurseForge => "zip",
        }
    }

    /// 平台格式只能声明一个精确加载器，无法表达的组合仍可通过原生 MMC 清单保留。
    pub(crate) fn supports(self, item: &Instance) -> bool {
        self == Self::Mmc
            || (item.extra_lite.is_none()
                && minecraft_version(&item.version)
                && if item.loader.is_empty() {
                    item.loader_version.is_empty()
                } else {
                    supported_loader(&item.loader)
                        && match self {
                            Self::Modrinth => fixed_version(&item.loader_version),
                            _ => {
                                valid_version(&item.loader_version)
                                    && item.loader_version.as_bytes()[0].is_ascii_digit()
                            }
                        }
                })
    }

    pub(super) fn validate(self, item: &Instance, version: &str, author: &str) -> Result<()> {
        ensure!(
            self.supports(item),
            "当前游戏或加载器版本无法用该格式表示，请使用 MultiMC / Prism。"
        );
        if self != Self::Mmc {
            ensure!(
                valid_text(item.name.trim(), 256),
                "请先检查实例名称是否为空或过长。"
            );
            let limit = if self == Self::Modrinth { 256 } else { 128 };
            ensure!(valid_text(version, limit), "请填写有效的整合包版本号。");
            ensure!(!author.contains(char::is_control), "请检查作者名称。");
        }
        Ok(())
    }
}

/// 文件路径只用于本机匹配。模组和资源以外的文件，包括配置、脚本及解包目录均不参与在线查询。
pub(super) type Fingerprints = HashMap<String, (String, Option<String>)>;

pub(super) fn digests(
    format: ExportFormat,
    path: &str,
) -> Result<Option<(Digest, Option<Digest>)>> {
    let Some((dir, name)) = path.split_once('/') else {
        return Ok(None);
    };
    let lower = name.to_ascii_lowercase();
    let supported = match dir {
        "mods" => lower.ends_with(".jar"),
        "resourcepacks" | "shaderpacks" => lower.ends_with(".zip"),
        _ => false,
    };
    if format == ExportFormat::Mmc || !supported || name.contains('/') {
        return Ok(None);
    }
    // CurseForge 安装记录使用 SHA-1，Modrinth v1 清单同时要求 SHA-1 与 SHA-512。
    let strong = (format == ExportFormat::Modrinth)
        .then(|| Digest::new(512))
        .transpose()?;
    Ok(Some((Digest::new(160)?, strong)))
}

pub(super) struct Manifest {
    pub name: &'static str,
    pub bytes: Vec<u8>,
    pub referenced: HashSet<String>,
    // 仅用于改写本次导出的游戏设置，不序列化进平台清单。
    names: MediaNames,
}

// 两个目录可以各有一个同名 ZIP；资源包标识和光影属性必须分别查找，不能互相改写。
#[derive(Default)]
struct MediaNames {
    resources: HashMap<String, String>,
    shaders: HashMap<String, String>,
}

impl Manifest {
    pub(super) fn has_renames(&self) -> bool {
        !self.names.resources.is_empty() || !self.names.shaders.is_empty()
    }

    /// 只对平台实际引用的一级 ZIP 换名；其余路径仍以玩家选择的原拼写参加冲突检查。
    pub(super) fn renamed_path(&self, path: &str) -> Option<String> {
        let (folder, name) = path.split_once('/')?;
        let official = match folder {
            "resourcepacks" => self.names.resources.get(name)?,
            "shaderpacks" => self.names.shaders.get(name)?,
            _ => return None,
        };
        Some(format!("{folder}/{official}"))
    }

    /// 由已选清单驱动，不主动读取配置目录，也不把其他目录下同名的文件当作游戏设置。
    pub(super) fn rewrites(&self, path: &str) -> bool {
        (path == "options.txt" && !self.names.resources.is_empty())
            || (!self.names.shaders.is_empty() && MediaBatch::is_shader_config(path))
    }

    pub(super) fn rewrite_config(&self, path: &str, bytes: &[u8]) -> Result<String> {
        if path == "options.txt" {
            self.rewrite_options(bytes)
        } else {
            MediaBatch::rewrite_shader_config(path, bytes, &self.names.shaders)
        }
    }

    /// 仅处理导出副本的两组资源包标识。按原顺序单次查表，避免 A→B、B→C 发生连锁替换。
    fn rewrite_options(&self, bytes: &[u8]) -> Result<String> {
        let input = std::str::from_utf8(bytes).context("无法解析所选 options.txt 的编码。")?;
        let mut output = String::with_capacity(input.len());
        let mut replaced = 0u64;
        for line in input.split_inclusive('\n') {
            if let Some((field, value)) = line.split_once(':')
                && matches!(
                    field.trim_start_matches('\u{feff}').trim(),
                    "resourcePacks" | "incompatibleResourcePacks"
                )
            {
                let mut ids: Vec<String> = serde_json::from_str(value)
                    .context("无法解析所选 options.txt 的资源包列表。")?;
                let mut changed = false;
                for id in &mut ids {
                    // 新版使用 file/ 前缀，早期版本直接使用文件名；保留内置包、模组包和相似名称。
                    let (prefix, name) = id
                        .strip_prefix("file/")
                        .map_or(("", id.as_str()), |name| ("file/", name));
                    if let Some(official) = self.names.resources.get(name) {
                        // 对重复出现的标识也累计限制，防止短名称大量替换为长名称时内存膨胀。
                        replaced += official.len() as u64;
                        ensure!(replaced <= crate::io::MAX_CONFIG, "资源包列表过大。");
                        *id = format!("{prefix}{official}");
                        changed = true;
                    }
                }
                if changed {
                    // 保留行首 BOM、字段名、分隔符、行尾空白和换行格式，不新增任何选项。
                    output.push_str(&line[..line.len() - value.trim_start().len()]);
                    output.push_str(&serde_json::to_string(&ids)?);
                    output.push_str(&value[value.trim_end().len()..]);
                    continue;
                }
            }
            output.push_str(line);
        }
        ensure!(output.len() as u64 <= crate::io::MAX_CONFIG, "导出的 options.txt 过大。");
        Ok(output)
    }
}

/// 只接收本地名称与摘要同时吻合的安装记录。平台引用负责取件，资源包的启用名另行保存。
fn curse_files(
    item: &Instance,
    items: &[Artifact],
    hashes: &Fingerprints,
    names: &mut MediaNames,
    job: &Job,
) -> Result<Vec<(String, Value)>> {
    // 只关心这次选中的文件。没有候选项时无需读取本机记录，其他项目的重复关联不影响本次分享。
    let selected: HashSet<_> = hashes
        .iter()
        .filter_map(|(path, (sha, _))| path.split_once('/').map(|(_, name)| (name, sha.as_str())))
        .collect();
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let Some(bytes) = install::record(&item.path.join("curseforge.json"), job)
        .context("无法读取 CurseForge 安装记录。")?
    else {
        return Ok(Vec::new());
    };
    let data: Value = serde_json::from_slice(&bytes).context("CurseForge 安装记录已损坏。")?;
    let mut records = HashMap::new();
    for (key, row) in data.as_object().context("CurseForge 安装记录格式无效。")? {
        job.check()?;
        let Some(project) = key
            .parse::<i32>()
            .ok()
            .filter(|v| *v > 0 && v.to_string() == *key)
        else {
            continue;
        };
        if row["disabled"] == true {
            continue;
        }
        let Ok(id) = numeric_id(&row["fileId"]) else {
            continue;
        };
        let Ok(sha) = files::hash(text(&row["sha1"]), 40) else {
            continue;
        };
        let name = text(&row["file"]);
        if !selected.contains(&(name, sha.as_str())) {
            continue;
        }
        let old = records.insert((name, sha), (project, id, row.get("platformFile")));
        ensure!(
            old.is_none(),
            "同一文件关联多个 CurseForge 项目，请核对实例安装记录。"
        );
    }
    let mut references = Vec::new();
    let mut used = HashSet::new();
    for file in items {
        let Some((sha, _)) = hashes.get(&file.path) else {
            continue;
        };
        let Some((folder, name)) = file.path.split_once('/') else {
            continue;
        };
        if let Some(&(project, id, platform)) = records.get(&(name, sha.clone())) {
            ensure!(
                used.insert(id),
                "同一 CurseForge 文件对应多个路径，请检查重复的模组和资源。"
            );
            // 本地名和实际摘要都命中才采信官方名；没有记录时不猜测，也不把受限 ZIP 放入覆盖目录。
            let mapping = match folder {
                "resourcepacks" => Some((super::Kind::Resource, &mut names.resources)),
                "shaderpacks" => Some((super::Kind::Shader, &mut names.shaders)),
                _ => None,
            };
            if let (Some((kind, mapping)), Some(platform)) = (mapping, platform) {
                let official = text(platform);
                ensure!(
                    super::curse::safe_name(official, kind),
                    "{folder}/{name} 的 CurseForge 文件名无效，请检查安装记录。"
                );
                if official != name {
                    mapping.insert(name.to_owned(), official.to_owned());
                }
            }
            references.push((
                file.path.clone(),
                json!({"projectID":project,"fileID":id,"required":true}),
            ));
        }
    }
    Ok(references)
}

/// 查询结果必须对应本机文件的两个摘要和大小。仅采用平台提供的永久 CDN 地址，拒绝临时参数。
fn modrinth_row(file: &Artifact, sha: &str, strong: &str, version: &Value) -> Option<Value> {
    let project = text(&version["project_id"]);
    let id = text(&version["id"]);
    if !modrinth::id(project) || !modrinth::id(id) {
        return None;
    }
    let prefix = format!("/data/{project}/versions/{id}/");
    for entry in rows(&version["files"]) {
        if entry["size"] != file.size
            || !text(&entry["hashes"]["sha1"]).eq_ignore_ascii_case(sha)
            || !text(&entry["hashes"]["sha512"]).eq_ignore_ascii_case(strong)
        {
            continue;
        }
        let Some(url) = network::address(text(&entry["url"])) else {
            continue;
        };
        if url.host_str() != Some("cdn.modrinth.com")
            || !url.path().starts_with(&prefix)
            || url.path().ends_with('/')
            || url.query().is_some()
            || url.as_str().len() > 4096
        {
            continue;
        }
        return Some(
            json!({"path":file.path,"hashes":{"sha1":sha,"sha512":strong},
            "fileSize":file.size,"downloads":[url.as_str()]}),
        );
    }
    None
}

/// 按平台批量查找精确附件。网络暂不可用时沿用本地覆盖文件，失败后不再逐批等待超时。
fn modrinth_files(
    items: &[Artifact],
    hashes: &Fingerprints,
    job: &Job,
) -> Result<Vec<(String, Value)>> {
    let candidates: Vec<_> = items
        .iter()
        .filter_map(|file| {
            let (sha, strong) = hashes.get(&file.path)?;
            Some((file, sha, strong.as_ref()?))
        })
        .collect();
    let mut references = Vec::new();
    for (index, batch) in candidates.chunks(50).enumerate() {
        job.check()?;
        job.progress("匹配 Modrinth 下载文件", index * 50, candidates.len());
        let digests: Vec<_> = batch.iter().map(|(_, sha, _)| sha).collect();
        let result = network::post(
            Url::parse("https://api.modrinth.com/v2/version_files")?,
            &json!({"algorithm":"sha1", "hashes":digests}),
            12,
            job,
        );
        let data = match result {
            Ok(data) => data,
            Err(error) => {
                job.check()?;
                eprintln!("Modrinth 文件匹配暂不可用，未匹配的文件随包附带。{error:#}");
                break;
            }
        };
        for (file, sha, strong) in batch {
            if let Some(row) = modrinth_row(file, sha, strong, &data[sha.as_str()]) {
                references.push((file.path.clone(), row));
            }
        }
    }
    Ok(references)
}

/// 使用实例的精确组件版本生成 v1 平台清单。版本号由用户填写，作者仅在 CurseForge 格式中使用。
pub(super) fn manifest(
    item: &Instance,
    format: ExportFormat,
    version: &str,
    author: &str,
    items: &[Artifact],
    hashes: &Fingerprints,
    job: &Job,
) -> Result<Option<Manifest>> {
    let mut names = MediaNames::default();
    let refs = match format {
        ExportFormat::Mmc => return Ok(None),
        ExportFormat::CurseForge => curse_files(item, items, hashes, &mut names, job)?,
        ExportFormat::Modrinth => modrinth_files(items, hashes, job)?,
    };
    ensure!(
        refs.len() <= 10_000,
        "清单引用超过 10000 项，请精简整合包。"
    );
    let (referenced, entries): (HashSet<_>, Vec<_>) = refs.into_iter().unzip();
    let name = item.name.trim();
    let (entry, data, limit) = if format == ExportFormat::CurseForge {
        let mut loaders = Vec::new();
        if !item.loader.is_empty() {
            loaders.push(
                json!({"id":format!("{}-{}",item.loader,item.loader_version),"primary":true}),
            );
        }
        (
            "manifest.json",
            json!({"minecraft":{"version":item.version,"modLoaders":loaders},
            "manifestType":"minecraftModpack", "manifestVersion":1, "name":name, "version":version,
            "author":author, "files":entries, "overrides":"overrides"}),
            4 * files::MIB,
        )
    } else {
        let mut dependencies = json!({"minecraft":item.version});
        let loader = match item.loader.as_str() {
            "fabric" => "fabric-loader",
            "quilt" => "quilt-loader",
            other => other,
        };
        if !loader.is_empty() {
            dependencies[loader] = json!(item.loader_version);
        }
        (
            "modrinth.index.json",
            json!({"formatVersion":1,"game":"minecraft","name":name,"versionId":version,
            "dependencies":dependencies,"files":entries}),
            8 * files::MIB,
        )
    };
    let bytes = serde_json::to_vec(&data)?;
    ensure!(bytes.len() as u64 <= limit, "平台清单过大，请精简整合包。");
    Ok(Some(Manifest {
        name: entry,
        bytes,
        referenced,
        names,
    }))
}

/// 用独立的临时库验证两种归档都能由启动器重新安装，不访问外部平台或玩家实例。
#[cfg(test)]
#[test]
fn platform_export_roundtrip() -> Result<()> {
    use crate::{
        io, library,
        packs::{self, Options, archive::Archive},
    };
    use std::fs;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let source = root.join("instances/original");
    let game = source.join(".minecraft");
    // 同时准备常规整合包内容、真实层级的世界存档和游戏目录下的任意自定义子目录。
    for folder in ["config", "mods", "saves/旅行世界", "custom/地图/标记"] {
        fs::create_dir_all(game.join(folder))?;
    }
    fs::write(game.join("config/pack.toml"), "color=1")?;
    fs::write(game.join("config/local.toml"), "color=2")?;
    // 使用普通名称，确保命中的是文本内容过滤，而非敏感文件名过滤。
    fs::write(game.join("config/settings.toml"), "password=test")?;
    // 即使账号文件不含可匹配的明文字段，也必须在展示勾选列表之前排除。
    fs::write(game.join("launcher_accounts.json"), b"{}")?;
    fs::write(game.join("mods/example.jar.disabled"), b"disabled")?;
    fs::write(game.join("mods/omit.jar"), b"skip")?;
    fs::write(game.join("options.txt"), b"renderDistance:8")?;
    fs::write(game.join("saves/旅行世界/level.dat"), b"world")?;
    fs::write(game.join("custom/地图/标记/起点.txt"), b"start")?;
    fs::write(game.join("custom/地图/标记/终点.txt"), b"end")?;
    io::write_json(&source.join("version.json"), &json!({"id":"1.21.1"}))?;
    io::write_json(
        &source.join("loader.json"),
        &json!({"loader":"fabric","minecraft":"1.21.1","version":"0.16.14"}),
    )?;
    library::stage_instance(&source, "旅行", "1.21.1")?;
    let lib = library::Library::open(root.clone())?;
    let item = lib.instance("original").context("测试实例缺失")?;
    let job = || Job::new(&egui::Context::default(), "核对导出整合包");
    // 存档、游戏设置和模组配置必须可选但默认不选，账号文件和含凭据的配置不可选。
    let mut selected = packs::export_files(&root, item, &job())?;
    for name in [
        "config/pack.toml",
        "options.txt",
        "saves/旅行世界/level.dat",
    ] {
        assert!(
            selected
                .iter()
                .any(|f| f.path == name && !f.default_selected),
            "{name}"
        );
    }
    for name in ["launcher_accounts.json", "config/settings.toml"] {
        assert!(!selected.iter().any(|f| f.path == name), "{name}");
    }
    // 手动勾选各类文件，保留同一子目录下的未选项，验证导出范围精确到单个文件。
    let chosen = [
        "config/pack.toml",
        "mods/example.jar.disabled",
        "options.txt",
        "saves/旅行世界/level.dat",
        "custom/地图/标记/起点.txt",
    ];
    selected.retain(|f| chosen.contains(&f.path.as_str()));
    assert_eq!(selected.len(), chosen.len());
    fs::write(game.join("config/added.toml"), "late=true")?;
    for format in [ExportFormat::CurseForge, ExportFormat::Modrinth] {
        let output = root.join(format!("example.{}", format.extension()));
        packs::export_pack(&root, item, &output, format, "2.0", "", &selected, &job())?;
        let mut preview = packs::local_pack(&output, &job())?;
        assert_eq!(preview.required, 0);
        assert_eq!(preview.name, "旅行");
        assert_eq!(preview.version, "2.0");
        assert_eq!(preview.mc, "1.21.1");
        assert_eq!(preview.loader, "fabric");
        assert_eq!(preview.loader_version, "0.16.14");
        preview.instance_name = format!("copy-{format:?}");
        let dest = packs::install(
            &root,
            &preview,
            &[],
            None,
            None,
            &Options::default(),
            &|_| panic!("离线导入不应请求补齐"),
            &job(),
        )?;
        let copy = dest.join(".minecraft");
        // 两种平台格式都要按原路径恢复全部所选文件，并逐一比对内容。
        for name in chosen {
            assert_eq!(
                fs::read(copy.join(name))?,
                fs::read(game.join(name))?,
                "{name}"
            );
        }
        // 任何未选项、凭据以及扫描之后新增的文件都不能进入新实例。
        for name in [
            "launcher_accounts.json",
            "custom/地图/标记/终点.txt",
            "config/local.toml",
            "config/settings.toml",
            "config/added.toml",
            "mods/omit.jar",
        ] {
            assert!(!copy.join(name).exists());
        }
        assert!(!dest.join("modpack.json").exists());
    }
    // 旧列表中已选文件被改写时停止导出。空选择仍允许只生成平台元数据。
    fs::write(game.join("config/pack.toml"), "color=200")?;
    let empty = root.join("metadata.mrpack");
    assert!(
        packs::export_pack(
            &root,
            item,
            &empty,
            ExportFormat::Modrinth,
            "2.0",
            "",
            &selected,
            &job()
        )
        .is_err()
    );
    assert!(!empty.exists());
    packs::export_pack(
        &root,
        item,
        &empty,
        ExportFormat::Modrinth,
        "2.0",
        "",
        &[],
        &job(),
    )?;
    let mut metadata = Archive::open(&empty, None, &job())?;
    let index: Value =
        serde_json::from_slice(&metadata.member("modrinth.index.json", files::MIB, &job())?)?;
    assert_eq!(index["files"], json!([]));
    assert!(!metadata.contains_file(|name| name.starts_with("overrides/")));
    // 本机安装记录与实际文件同时吻合才生成引用，同一文件不会重复写入 overrides。
    let jar = game.join("mods/sample.jar");
    fs::write(&jar, b"example")?;
    let sha = files::digest(&jar, 7, 160, &job())?;
    let omitted = files::digest(&game.join("mods/omit.jar"), 4, 160, &job())?;
    // 同名重复的未选记录不能阻止导出已选项目，也不能写入平台清单。
    io::write_json(
        &source.join("curseforge.json"),
        &json!({"123":{"file":"sample.jar","fileId":456,"sha1":sha},
            "124":{"file":"omit.jar","fileId":457,"sha1":omitted},
            "125":{"file":"omit.jar","fileId":458,"sha1":omitted}}),
    )?;
    let mut selected = packs::export_files(&root, item, &job())?;
    selected.retain(|f| f.path == "mods/sample.jar");
    let output = root.join("reference.zip");
    packs::export_pack(
        &root,
        item,
        &output,
        ExportFormat::CurseForge,
        "3.0",
        "Test",
        &selected,
        &job(),
    )?;
    let mut zip = Archive::open(&output, None, &job())?;
    let data: Value = serde_json::from_slice(&zip.member("manifest.json", files::MIB, &job())?)?;
    assert_eq!(data["author"], "Test");
    assert_eq!(
        data["files"],
        json!([{"projectID":123,"fileID":456,"required":true}])
    );
    assert!(!zip.contains_file(|name| name.starts_with("overrides/")));
    // 用本地附件模拟平台返回，只有两个摘要和文件大小都匹配时才允许使用下载地址。
    let strong = files::digest(&jar, 7, 512, &job())?;
    let (project, release) = packs::cached_test_project(&root, 1, packs::Kind::Mod)?;
    let file = Artifact {
        path: "mods/sample.jar".into(),
        size: 7,
        hash: sha.clone(),
        origin: super::Origin::Local(game),
    };
    let version = json!({"project_id":project.id,"id":release.id,"files":[{"hashes":{"sha1":sha,"sha512":strong},"size":7,"url":"https://cdn.modrinth.com/data/Project1/versions/Version1/sample.jar"}]});
    assert!(modrinth_row(&file, &sha, &strong, &version).is_some());
    assert!(modrinth_row(&file, &sha, &"0".repeat(128), &version).is_none());
    Ok(())
}
