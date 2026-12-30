//! 平台整合包的清单。仅使用分享筛选后的游戏文件，绝不把本机安装记录直接复制到归档中。
use super::{
    ExportFile, Kind, archive, files, fixed_version, install, jarinfo, managed, minecraft_version, modrinth,
    modrinth_mod, network, numeric_id, rows, supported_loader, text, valid_text, valid_version,
};
use crate::{job::Job, library::Instance, mmc::Digest, settings::MediaBatch};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    path::Path,
};
use url::Url;

/// 导出错误直接进入任务提示；仅翻译固定部分，不改写玩家选择的相对路径。
fn message(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

/// 两侧分别声明安装要求；不支持某侧不同于取消导出整个条目。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ExportNeed {
    #[default]
    Required,
    Optional,
    Unsupported,
}

impl ExportNeed {
    fn key(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Optional => "optional",
            Self::Unsupported => "unsupported",
        }
    }
}

/// 不修改设置时保持原来的双端必装语义。CurseForge 的单一 required 位必须两端一致。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExportRule {
    pub client: ExportNeed,
    pub server: ExportNeed,
}

impl ExportRule {
    fn optional(self) -> bool {
        self.client == ExportNeed::Optional || self.server == ExportNeed::Optional
    }

    /// 在计算摘要、读取安装记录或发起查询前先拒绝目标格式表达不了的规则。
    pub(super) fn validate(self, format: ExportFormat, file: &ExportFile) -> Result<()> {
        let valid = match format {
            ExportFormat::Mmc => self == Self::default(),
            ExportFormat::CurseForge => self.client == self.server && self.client != ExportNeed::Unsupported,
            ExportFormat::Modrinth => self.client != ExportNeed::Unsupported || self.server != ExportNeed::Unsupported,
        };
        ensure!(valid, "{}: {}", file.path, message(
            "此格式无法表示所选运行侧或安装要求。",
            "This format cannot represent the selected sides or installation requirements.",
        ));
        ensure!(!self.optional() || file.can_offer_optional(format), "{}: {}", file.path, message(
            "只有可核验的平台引用才能选装，请改为必装或取消勾选。",
            "Only verifiable platform references can be optional. Mark this file required or deselect it.",
        ));
        Ok(())
    }

    /// 覆盖层没有选装开关。即使网络查询中断，也绝不把选装文件悄悄变成必装副本。
    fn override_prefix(self, path: &str) -> Result<&'static str> {
        match (self.client, self.server) {
            (ExportNeed::Required, ExportNeed::Required) => Ok("overrides/"),
            (ExportNeed::Required, ExportNeed::Unsupported) => Ok("client-overrides/"),
            (ExportNeed::Unsupported, ExportNeed::Required) => Ok("server-overrides/"),
            _ => anyhow::bail!("{path}: {}", message(
                "无法核验选装引用，请检查平台记录或网络，或改为必装后重试。",
                "Optional reference not verified. Check the platform record or connection, or make this file required.",
            )),
        }
    }
}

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
            ensure!(
                author.is_empty() || valid_text(author, 256),
                "{}", message("请检查作者名称，最长 256 个字符。", "Check the author name (up to 256 characters).")
            );
        }
        Ok(())
    }
}

/// 文件路径只用于本机匹配。模组和资源以外的文件，包括配置、脚本及解包目录均不参与在线查询。
pub(super) type Fingerprints = HashMap<String, (String, Option<String>)>;

/// 界面、摘要计算和清单生成使用完全相同的候选范围。仅允许三个内容目录的一级归档。
pub(super) fn candidate(path: &str) -> bool {
    let Some((dir, name)) = path.split_once('/') else {
        return false;
    };
    match dir {
        "mods" => managed::jar_name(name).is_some_and(|(_, enabled)| enabled),
        "resourcepacks" | "shaderpacks" => super::curse::safe_name(name, super::Kind::Resource),
        _ => false,
    }
}

pub(super) fn digests(
    format: ExportFormat,
    path: &str,
) -> Result<Option<(Digest, Option<Digest>)>> {
    if format == ExportFormat::Mmc || !candidate(path) {
        return Ok(None);
    }
    // CurseForge 安装记录使用 SHA-1，Modrinth v1 清单同时要求 SHA-1 与 SHA-512。
    let strong = (format == ExportFormat::Modrinth)
        .then(|| Digest::new(512))
        .transpose()?;
    Ok(Some((Digest::new(160)?, strong)))
}

/// 只保存本次实际用过的本机记录，连同「原先不存在」一起在提交前复核，不随包分享。
#[derive(Default)]
struct Records {
    originals: Vec<(&'static str, Option<Vec<u8>>)>,
    // 清单不含 CurseForge 的目标路径。必须另留已选记录，回读时不能以待核验的 JSON 自证归属。
    curse: HashMap<String, CurseRecord>,
}

impl Records {
    fn read(&mut self, item: &Instance, name: &'static str, job: &Job) -> Result<Value> {
        let bytes = install::record(&item.path.join(name), job)?;
        let data = match &bytes {
            Some(raw) => serde_json::from_slice(raw)
                .with_context(|| format!("{name}: {}", message("记录已损坏。", "Invalid record.")))?,
            None => json!({}),
        };
        ensure!(data.is_object(), "{name}: {}", message("记录格式无效。", "Invalid record format."));
        self.originals.push((name, bytes));
        Ok(data)
    }

    fn verify(&self, item: &Instance, job: &Job, locks_only: bool) -> Result<()> {
        for (name, bytes) in &self.originals {
            job.check()?;
            if locks_only && *name != "mod-locks.json" {
                continue;
            }
            ensure!(install::record(&item.path.join(name), job)? == *bytes, "{name}: {}", message(
                "导出时安装记录或版本锁已变化，请重新扫描。",
                "Installation records or version locks changed. Scan the instance again.",
            ));
        }
        Ok(())
    }
}

/// 只从锁表读取基名和摘要，不按记录给出的名称访问磁盘；同一摘要的改名副本也禁止外发。
#[derive(Default)]
struct Locks {
    names: HashSet<String>,
    hashes: HashSet<String>,
}

impl Locks {
    fn read(records: &mut Records, item: &Instance, job: &Job) -> Result<Self> {
        let data = records.read(item, "mod-locks.json", job)?;
        let mut locks = Self::default();
        for (name, digest) in data.as_object().context("mod-locks.json")? {
            job.check()?;
            let sha = files::hash(text(digest), 40)?;
            ensure!(
                managed::jar_name(name).is_some_and(|(_, enabled)| enabled) && *digest == sha,
                "{}", message("模组版本锁无效。", "Invalid mod version lock.")
            );
            locks.names.insert(files::key(name));
            locks.hashes.insert(sha);
        }
        Ok(locks)
    }

    fn named(&self, path: &str) -> bool {
        path.strip_prefix("mods/").is_some_and(|name| self.names.contains(&files::key(name)))
    }
}

/// 两个内容目录可以同时存在字节完全相同的 ZIP。只有安装时核实的项目分类能确定引用的落盘位置。
struct CurseRecord {
    project: u64,
    id: u64,
    folder: &'static str,
    name: String,
    sha: String,
    size: Option<u64>,
    automatic: bool,
}

impl CurseRecord {
    fn parse(key: &str, row: &Value) -> Option<Self> {
        // 与导入器使用相同的正整数编号范围，不接受前导零、负数、跨游戏或已停用的记录。
        let project = key.parse::<i32>().ok().filter(|id| *id > 0 && id.to_string() == key)? as u64;
        if row.get("disabled").is_some_and(|value| *value != false)
            || row.get("gameId").is_some_and(|value| *value != 432)
            || row.get("size").is_some_and(|value| !value.is_u64())
            || row.get("autoDependency").is_some_and(|value| !value.is_boolean())
        {
            return None;
        }
        // 不从扩展名、所在目录或同名副本猜分类。未知分类只能按用户的必装规则随包携带。
        let (kind, folder) = match row["classId"].as_u64()? {
            6 => (Kind::Mod, "mods"),
            12 => (Kind::Resource, "resourcepacks"),
            6552 => (Kind::Shader, "shaderpacks"),
            _ => return None,
        };
        let name = text(&row["file"]);
        if !super::curse::safe_name(name, kind) {
            return None;
        }
        Some(Self {
            project,
            id: numeric_id(&row["fileId"]).ok()?,
            folder,
            name: name.to_owned(),
            sha: files::hash(text(&row["sha1"]), 40).ok()?,
            size: row["size"].as_u64(),
            automatic: row["autoDependency"] == true,
        })
    }

    // 这里的路径只用于内存索引，不用安装记录给出的名称访问文件系统。
    fn path(&self) -> String {
        format!("{}/{}", self.folder, self.name)
    }

    fn matches(&self, file: &ExportFile, hashes: &Fingerprints) -> bool {
        // 预览之后还要对照本轮读取的实际内容和原始选择，不能把同名同摘要的跨目录副本算作引用。
        file.path.split_once('/') == Some((self.folder, self.name.as_str()))
            && self.size.is_none_or(|size| size == file.size)
            && hashes.get(&file.path).is_some_and(|(sha, _)| sha == &self.sha)
    }
}

/// 勾选树无需读取未选 JAR 的内容。安装记录损坏时不提供选装入口，但不妨碍本地 MMC 导出。
#[derive(Default)]
pub(super) struct Candidates {
    curse: HashSet<String>,
    locks: Option<Locks>,
}

impl Candidates {
    pub(super) fn read(item: &Instance, job: &Job) -> Result<Self> {
        let mut records = Records::default();
        let locks = match Locks::read(&mut records, item, job) {
            Ok(locks) => Some(locks),
            Err(error) => {
                job.check()?;
                eprintln!("无法预览模组锁，暂不开放选装：{error:#}");
                None
            }
        };
        let mut curse = HashSet::new();
        match records.read(item, "curseforge.json", job) {
            Ok(data) => {
                for (key, row) in data.as_object().context("curseforge.json")? {
                    job.check()?;
                    if let Some(record) = CurseRecord::parse(key, row)
                        && !record.automatic
                    {
                        curse.insert(record.path());
                    }
                }
            }
            Err(error) => {
                job.check()?;
                eprintln!("无法预览 CurseForge 选装候选：{error:#}");
            }
        }
        Ok(Self { curse, locks })
    }

    pub(super) fn allows(&self, path: &str, format: ExportFormat) -> bool {
        if !candidate(path) || self.locks.as_ref().is_none_or(|locks| locks.named(path)) {
            return false;
        }
        match format {
            ExportFormat::Mmc => false,
            ExportFormat::CurseForge => self.curse.contains(path),
            ExportFormat::Modrinth => true,
        }
    }
}

pub(super) struct Manifest {
    pub name: &'static str,
    pub bytes: Vec<u8>,
    pub referenced: HashSet<String>,
    // 只有非公共覆盖项需要索引；以最初验证过的游戏路径为键，绝不接受外部 ZIP 前缀。
    sided: HashMap<String, &'static str>,
    records: Records,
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
    pub(super) fn prefix(&self, path: &str) -> &'static str {
        self.sided.get(path).copied().unwrap_or("overrides/")
    }

    pub(super) fn directories(&self) -> impl Iterator<Item = &'static str> + '_ {
        ["overrides/", "client-overrides/", "server-overrides/"].into_iter()
            .filter(move |root| *root == "overrides/" || self.sided.values().any(|prefix| prefix == root))
    }

    pub(super) fn verify_records(&self, item: &Instance, job: &Job) -> Result<()> {
        self.records.verify(item, job, false)
    }

    /// 在原临时文件句柄上回读，避免 Windows 重开可写文件的共享冲突，也不重复解压大附件。
    pub(super) fn verify_archive(
        &self,
        file: &mut File,
        selected: &[ExportFile],
        hashes: &Fingerprints,
        job: &Job,
    ) -> Result<()> {
        job.check()?;
        let invalid = message(
            "回读的清单或覆盖目录与导出选择不符，未发布整合包。",
            "The manifest or overrides differ from the selection. The pack was not published.",
        );
        // 调用方已审核中央目录和各条目限额。清单再以实际序列化长度为界，多读一字节完成 CRC 校验。
        let mut archive = zip::ZipArchive::new(file)?;
        let mut bytes = Vec::with_capacity(self.bytes.len());
        archive.by_name(self.name)?.take(self.bytes.len() as u64 + 1).read_to_end(&mut bytes)?;
        ensure!(bytes == self.bytes, "{invalid}");
        let document: Value = serde_json::from_slice(&bytes)?;
        let modrinth = self.name == "modrinth.index.json";
        let mut entries = document["files"].as_array().context(invalid)?.iter();
        // 每条核准的 CurseForge 记录都必须恰好出现一次，不能丢失引用后偷偷改写为覆盖文件。
        ensure!(modrinth || entries.len() == self.records.curse.len(), "{invalid}");
        let mut members = 1;
        for root in self.directories() {
            ensure!(archive.by_name(root)?.is_dir(), "{invalid}");
            members += 1;
        }
        // 按核验时的原选择顺序逐项匹配，不能用客户端预览代替对仅服务端条目的检查。
        for entry in selected {
            job.check()?;
            if self.referenced.contains(&entry.path) {
                let row = entries.next().context(invalid)?;
                if modrinth {
                    let (sha, strong) = hashes.get(&entry.path).context(invalid)?;
                    ensure!(
                        row["path"] == entry.path && row["fileSize"] == entry.size
                            && row["hashes"]["sha1"] == *sha
                            && row["hashes"]["sha512"] == strong.as_deref().context(invalid)?
                            && row["env"]["client"] == entry.rule.client.key()
                            && row["env"]["server"] == entry.rule.server.key(),
                        "{invalid}"
                    );
                } else {
                    // 对照写包前核实的原记录逐个比较双编号和分类目录，不能只检查它们是合法数字。
                    let record = self.records.curse.get(&entry.path).context(invalid)?;
                    ensure!(
                        record.matches(entry, hashes)
                            && row["projectID"] == record.project && row["fileID"] == record.id
                            && (!record.automatic || !entry.rule.optional())
                            && row["required"].as_bool() == Some(!entry.rule.optional())
                            && row.get("env").is_none(),
                        "{invalid}"
                    );
                }
            } else {
                // 独立从原始选择推导预期位置。既要存在于正确的侧，也不能额外混入公共覆盖层。
                let prefix = entry.rule.override_prefix(&entry.path)?;
                let suffix = if entry.empty_folder() { "/" } else { "" };
                let name = format!("{prefix}{}{suffix}", entry.path);
                let member = archive.by_name(&name)?;
                ensure!(member.name_raw() == name.as_bytes() && member.is_dir() == entry.empty_folder(), "{invalid}");
                members += 1;
            }
        }
        // 原选择已按目标路径去重，数量一致即可排除未勾选的副本、双写的引用和错误分层。
        ensure!(entries.next().is_none() && archive.len() == members, "{invalid}");
        Ok(())
    }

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

/// 只接收分类、相对路径与摘要同时吻合的安装记录。平台引用负责取件，资源包的启用名另行保存。
fn curse_files(
    item: &Instance,
    items: &[ExportFile],
    hashes: &Fingerprints,
    names: &mut MediaNames,
    documents: &mut Records,
    job: &Job,
) -> Result<Vec<(String, Value)>> {
    // 只关心这次选中的文件。没有候选项时无需读取本机记录，其他项目的重复关联不影响本次分享。
    let selected: HashMap<_, _> = items
        .iter()
        .filter(|file| hashes.contains_key(&file.path))
        .map(|file| (file.path.as_str(), file))
        .collect();
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let data = documents.read(item, "curseforge.json", job)?;
    let mut used = HashSet::new();
    for (key, row) in data.as_object().context("CurseForge 安装记录格式无效。")? {
        job.check()?;
        let Some(record) = CurseRecord::parse(key, row) else {
            continue;
        };
        let path = record.path();
        let Some(file) = selected.get(path.as_str()) else { continue };
        if !record.matches(file, hashes) {
            continue;
        }
        // 归属、长度和摘要均匹配后再处理选装与重名。不同目录的同名 ZIP 不会占用彼此的编号。
        ensure!(!file.rule.optional() || !record.automatic, "{path}: {}", message(
            "自动安装的前置不能改为选装。", "An automatically installed dependency cannot be optional.",
        ));
        ensure!(used.insert(record.id), "{}", message(
            "同一 CurseForge 文件对应多个路径，请检查重复的模组和资源。",
            "The same CurseForge file is assigned to multiple paths. Check for duplicate content.",
        ));
        ensure!(!documents.curse.contains_key(&path), "{path}: {}", message(
            "同一文件关联多个 CurseForge 项目，请核对实例安装记录。",
            "Multiple CurseForge projects claim this file. Check the installation records.",
        ));
        ensure!(documents.curse.len() < 10_000, "{}", message(
            "清单引用超过 10000 项，请精简整合包。", "Reduce the manifest to 10,000 references or fewer.",
        ));
        // 只有通过核对的那一类内容能改写对应配置。另一目录的同名副本保持原本的启用名。
        let mapping = match record.folder {
            "resourcepacks" => Some((Kind::Resource, &mut names.resources)),
            "shaderpacks" => Some((Kind::Shader, &mut names.shaders)),
            _ => None,
        };
        if let (Some((kind, mapping)), Some(platform)) = (mapping, row.get("platformFile")) {
            let official = text(platform);
            ensure!(super::curse::safe_name(official, kind), "{path}: {}", message(
                "CurseForge 文件名无效，请检查安装记录。",
                "Invalid CurseForge file name. Check the installation records.",
            ));
            if official != record.name {
                mapping.insert(record.name.clone(), official.to_owned());
            }
        }
        documents.curse.insert(path, record);
    }
    // 记录的遍历顺序不代表用户的勾选顺序；写入与回读都按原选择逐个定位。
    let mut references = Vec::new();
    for file in items {
        job.check()?;
        if let Some(record) = documents.curse.get(&file.path) {
            references.push((
                file.path.clone(),
                json!({"projectID":record.project,"fileID":record.id,"required":!file.rule.optional()}),
            ));
        }
    }
    Ok(references)
}

/// 查询结果必须对应本机文件的两个摘要和大小。仅采用平台提供的永久 CDN 地址，拒绝临时参数。
fn modrinth_row(file: &ExportFile, sha: &str, strong: &str, version: &Value) -> Option<Value> {
    let project = text(&version["project_id"]);
    let id = text(&version["id"]);
    if !modrinth::id(project) || !modrinth::id(id)
        || version.get("status").is_some_and(|status| !matches!(text(status), "listed" | "archived" | "unlisted"))
    {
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
        // 两侧都显式写入，不能从某一侧倒推另一侧；本地路径、摘要、大小均来自本轮核验。
        return Some(json!({
            "path":file.path, "hashes":{"sha1":sha,"sha512":strong},
            "env":{"client":file.rule.client.key(),"server":file.rule.server.key()},
            "fileSize":file.size,"downloads":[url.as_str()]
        }));
    }
    None
}

/// 版本号和项目号分别建索引。不同发布的附件不能代替精确版本，也不能由本地文件名猜测项目。
#[derive(Default)]
struct RequiredReleases {
    owners: HashMap<usize, (String, String)>,
    by_project: HashMap<String, [bool; 2]>,
    by_version: HashMap<String, (String, [bool; 2])>,
    edges: Vec<(usize, String, String)>,
}

impl RequiredReleases {
    fn bind(&mut self, index: usize, file: &ExportFile, project: &str, release: &str) -> Result<()> {
        // 本地记录与双摘要查询可以互相印证，不能让一份附件冒充两个不同项目的前置。
        let owner = self.owners.entry(index).or_insert_with(|| (project.to_owned(), release.to_owned()));
        ensure!(owner.0 == project && owner.1 == release, "{}: {}", file.path, message(
            "本机记录与 Modrinth 发布归属不一致。", "The local record and Modrinth release disagree.",
        ));
        let available = self.by_project.entry(project.to_owned()).or_default();
        let exact = self.by_version.entry(release.to_owned())
            .or_insert_with(|| (project.to_owned(), [false; 2]));
        ensure!(exact.0 == project, "{}", message(
            "同一 Modrinth 发布对应多个项目。", "Conflicting Modrinth release ownership.",
        ));
        // 每侧至少要有一个必装提供者。两个独立的选装项在导入时不保证同时勾选。
        for (side, need) in [file.rule.client, file.rule.server].into_iter().enumerate() {
            available[side] |= need == ExportNeed::Required;
            exact.1[side] |= need == ExportNeed::Required;
        }
        Ok(())
    }

    fn edge(&mut self, index: usize, edge: &Value) -> Result<()> {
        let project = text(&edge["project_id"]);
        let release = text(&edge["version_id"]);
        // 安装记录的 required 数组已经过分类；同样不允许损坏的版本约束降成宽松项目依赖。
        ensure!(
            (edge["project_id"].is_null() || modrinth::id(project))
                && (edge["version_id"].is_null() || modrinth::id(release))
                && !(project.is_empty() && release.is_empty()) && self.edges.len() < 65_536,
            "{}", message("平台依赖无效或过多。", "Invalid or excessive platform dependencies.")
        );
        self.edges.push((index, project.to_owned(), release.to_owned()));
        Ok(())
    }

    fn add(&mut self, index: usize, file: &ExportFile, version: &Value) -> Result<()> {
        self.bind(index, file, text(&version["project_id"]), text(&version["id"]))?;
        for edge in modrinth_mod::Mod::checked_dependencies(version)?
            .iter().filter(|edge| edge["dependency_type"] == "required")
        {
            self.edge(index, edge)?;
        }
        Ok(())
    }

    /// 锁定项和联网未命中的必装覆盖件仍可能提供或依赖精确发布。只在本地绑定，不据此生成下载 URL。
    fn installed(&mut self, data: &Value, items: &[ExportFile], hashes: &Fingerprints, job: &Job) -> Result<()> {
        let selected: HashMap<_, _> = items.iter().enumerate().filter_map(|(index, file)| {
            let name = file.path.strip_prefix("mods/")?;
            Some((name, (index, file, hashes.get(&file.path)?)))
        }).collect();
        for (project, row) in data.as_object().context("modrinth.json")? {
            job.check()?;
            let Some(&(index, file, digests)) = selected.get(text(&row["file"])) else { continue };
            let (sha, strong) = digests;
            let hash = text(&row["hash"]);
            let release = text(&row["versionId"]);
            if !modrinth::id(project) || !modrinth::id(release)
                || row.get("disabled").is_some_and(|value| *value != false)
                || row["size"] != file.size
                || !(hash.eq_ignore_ascii_case(sha) || strong.as_ref().is_some_and(|value| hash.eq_ignore_ascii_case(value)))
            {
                continue;
            }
            ensure!(!file.rule.optional() || row["autoDependency"] != true, "{}: {}", file.path,
                message("自动安装的前置不能改为选装。", "An automatically installed dependency cannot be optional."));
            self.bind(index, file, project, release)?;
            if let Some(edges) = row.get("required") {
                let edges = edges.as_array().filter(|values| values.len() <= 2048)
                    .context(message("前置安装记录无效。", "Invalid dependency record."))?;
                for edge in edges {
                    self.edge(index, edge)?;
                }
            }
        }
        Ok(())
    }

    fn verify(&self, items: &[ExportFile], job: &Job) -> Result<()> {
        // 所有批次匹配完再检查，跨批次引用、回环依赖均只需遍历一次。
        for (index, project, release) in &self.edges {
            job.check()?;
            let available = if release.is_empty() {
                self.by_project.get(project)
            } else {
                self.by_version.get(release)
                    .filter(|(owner, _)| project.is_empty() || owner == project)
                    .map(|(_, sides)| sides)
            };
            let dependency = if release.is_empty() { project } else { release };
            require_sides(&items[*index], dependency, available.copied().unwrap_or_default())?;
        }
        Ok(())
    }
}

/// 主项即使本身选装，用户仍可以单独选中它，因此在可能安装的一侧不能留下缺失或选装的前置。
fn require_sides(parent: &ExportFile, dependency: &str, available: [bool; 2]) -> Result<()> {
    for (side, need) in [parent.rule.client, parent.rule.server].into_iter().enumerate() {
        if need != ExportNeed::Unsupported && !available[side] {
            let side = if side == 0 { crate::locale::tr("客户端") } else { crate::locale::tr("服务端") };
            anyhow::bail!("{} · {side}: {} {dependency}", parent.path, message(
                "请勾选并设为必装，或核对前置版本：", "Select and require this dependency or check its version:",
            ));
        }
    }
    Ok(())
}

/// 按平台批量查找精确附件。网络不可用时只允许必装项回退到对应侧的覆盖目录。
fn modrinth_files(
    items: &[ExportFile],
    hashes: &Fingerprints,
    locks: &Locks,
    mut required: RequiredReleases,
    job: &Job,
    mut lookup: impl FnMut(&[&str]) -> Result<Value>,
) -> Result<Vec<(String, Value)>> {
    let candidates: Vec<_> = items
        .iter()
        .enumerate()
        .filter_map(|(index, file)| {
            let (sha, strong) = hashes.get(&file.path)?;
            if locks.named(&file.path) || locks.hashes.contains(sha) {
                return None;
            }
            Some((index, file, sha.as_str(), strong.as_deref()?))
        })
        .collect();
    ensure!(candidates.len() <= 10_000, "{}", message(
        "平台查询超过 10000 项，请精简整合包。", "Reduce the platform lookup to 10,000 files or fewer.",
    ));
    // 取消勾选某个模组时，即使余项全是双端必装，也要核对已匹配主项的发布依赖。
    let mods = hashes.keys().filter(|path| path.starts_with("mods/")).count();
    let custom = !required.owners.is_empty() || candidates.iter().any(|(_, file, ..)| {
        file.rule != ExportRule::default() || (file.path.starts_with("mods/") && file.mod_count() != mods)
    });
    let mut references = Vec::new();
    for (index, batch) in candidates.chunks(50).enumerate() {
        job.check()?;
        job.progress("匹配 Modrinth 下载文件", index * 50, candidates.len());
        let digests: Vec<_> = batch.iter().map(|(_, _, sha, _)| *sha).collect();
        let data = match lookup(&digests) {
            Ok(data) => data,
            Err(error) => {
                job.check()?;
                eprintln!("Modrinth 匹配中断，仅允许必装项随包附带。{error:#}");
                break;
            }
        };
        for &(position, file, sha, strong) in batch {
            job.check()?;
            let version = &data[sha];
            if let Some(row) = modrinth_row(file, sha, strong, version) {
                // 只有附件本身通过双摘要和来源核对，才允许它参与平台依赖图。
                if custom {
                    required.add(position, file, version).with_context(|| format!("{}: {}", file.path,
                        message("无法核验 Modrinth 依赖。", "Cannot verify Modrinth dependencies.")))?;
                }
                references.push((file.path.clone(), row));
            }
        }
    }
    required.verify(items, job)?;
    Ok(references)
}

/// 常规诊断只保留客户端规则。导出时从同一份限额清单重建两侧的硬依赖，不改变提供者或模组自身环境。
fn forge_rules(path: &Path, loader: &str, data: &mut jarinfo::Declarations, job: &Job) -> Result<()> {
    if !matches!(loader, "forge" | "neoforge") {
        return Ok(());
    }
    let invalid = message("无法安全核验 Forge 前置声明。", "Cannot verify Forge dependencies safely.");
    let mut file = files::open(path)?;
    let size = file.metadata()?.len();
    // 与模组描述读取器相同，先约束中央目录、条目数和 ZIP64 尾部，再交给 ZIP 库分配索引。
    let (start, count, directory) = archive::directory(&mut file, size)?;
    let trailer = size.checked_sub(start).and_then(|rest| rest.checked_sub(directory.len() as u64));
    ensure!(directory.len() >= count * 46 && trailer.is_some_and(|bytes| bytes <= 128 * 1024), "{invalid}");
    drop(directory);
    let mut jar = zip::ZipArchive::new(file)?;
    ensure!(jar.len() == count && jar.central_directory_start() == start, "{invalid}");
    let name = if loader == "neoforge" && jar.file_names().any(|name| name == "META-INF/neoforge.mods.toml") {
        "META-INF/neoforge.mods.toml"
    } else {
        "META-INF/mods.toml"
    };
    if !jar.file_names().any(|entry| entry == name) {
        return Ok(());
    }
    let member = jar.by_name(name)?;
    let length = member.size();
    ensure!(
        member.is_file() && member.name_raw() == name.as_bytes() && !member.encrypted()
            && (1..=256 * 1024).contains(&length) && member.compressed_size() <= 320 * 1024
            && member.data_start().checked_add(member.compressed_size()).is_some_and(|end| end <= start),
        "{invalid}"
    );
    let mut bytes = Vec::with_capacity(length as usize);
    member.take(length + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == length, "{invalid}");
    // 不将解析器附带的清单正文带到错误提示或日志。只检查确实由当前归档声明的主组件。
    let table = std::str::from_utf8(&bytes)?.trim_start_matches('\u{feff}').parse::<toml::Table>()
        .ok().context(invalid)?;
    let Some(mods) = table.get("mods").and_then(toml::Value::as_array) else {
        return Ok(());
    };
    ensure!(mods.len() <= 128, "{invalid}");
    // 原列表已经含有客户端声明，必须整体替换，不能把同一条件再当成一条双端规则。
    data.rules.clear();
    let mut seen = HashSet::new();
    for component in mods {
        job.check()?;
        let Some(id) = component.get("modId").and_then(toml::Value::as_str) else { continue };
        // 同一依赖表只读一次，防止重复主组件把限额内的长范围成倍展开。
        let id = id.trim();
        if !seen.insert(id) {
            continue;
        }
        let Some(deps) = table.get("dependencies").and_then(|value| value.get(id))
            .and_then(toml::Value::as_array) else { continue };
        ensure!(deps.len() <= 256, "{invalid}");
        for dep in deps {
            job.check()?;
            let rule = jarinfo::Declarations::forge_rule(dep).context(invalid)?;
            if rule.optional || rule.conflict {
                continue;
            }
            // 诊断器允许略过不可显示的范围，导出不能把被截断、损坏的显式约束放宽为通配符。
            if let Some(value) = dep.get("versionRange") {
                let range = value.as_str().context(invalid)?.trim();
                ensure!(range.is_empty() || rule.range == range, "{invalid}");
            }
            // 逐条保留适用侧和版本范围。同一 ID 的另一条规则既不能覆盖它，也不能借用它的匹配结果。
            data.rules.push(rule);
        }
    }
    Ok(())
}

/// 仅校验本轮已选、已启用的一级 JAR。配置、停用副本和没有勾选的文件不参与读取。
fn local_dependencies(item: &Instance, items: &[ExportFile], job: &Job) -> Result<()> {
    let selected: Vec<_> = items.iter().filter(|file| {
        !file.empty_folder() && file.path.starts_with("mods/") && candidate(&file.path)
    }).collect();
    // 未变更任何模组分发规则且所有模组都在时，不额外打开 JAR 或重复执行全库诊断。
    if selected.iter().all(|file| file.rule == ExportRule::default() && file.mod_count() == selected.len()) {
        return Ok(());
    }
    let game = item.game_dir();
    let mut mods = Vec::new();
    let mut providers = HashMap::<String, Vec<(usize, String, jarinfo::Environment)>>::new();
    let mut declarations = 0usize;
    let mut rule_bytes = 0usize;
    for (index, file) in selected.iter().enumerate() {
        job.check()?;
        job.progress(message("核对导出前置", "Checking export dependencies"), index, selected.len());
        let path = files::target(&game, &file.path, false)?;
        ensure!(file.unchanged(&path)?, "{}", message("模组已变化，请重新扫描。", "Mods changed. Scan again."));
        // 使用已限额的内存解析器，不加载类或执行脚本。无描述文件时不能从文件名猜测组件。
        let Some((mut info, _)) = jarinfo::read(&path, &item.loader, job)? else {
            continue;
        };
        forge_rules(&path, &item.loader, &mut info.declarations, job)?;
        ensure!(file.unchanged(&path)?, "{}", message("模组已变化，请重新扫描。", "Mods changed. Scan again."));
        // 只保留硬依赖。版本范围可能包含多条长字符串，除条数外还需限制累计驻留的文本。
        info.declarations.rules.retain(|rule| !rule.optional && !rule.conflict);
        for rule in &info.declarations.rules {
            rule_bytes += rule.id.len() + text(&rule.range).len()
                + rows(&rule.range).iter().map(|value| text(value).len()).sum::<usize>();
        }
        declarations += info.declarations.rules.len() + info.declarations.providers.len() + info.embedded.len();
        ensure!(declarations <= 65_536 && rule_bytes as u64 <= archive::MAX_INDEX, "{}", message(
            "模组声明过多，请精简整合包。", "Too many mod declarations. Reduce the pack size.",
        ));
        // 别名与主组件都属于同一个文件；内嵌组件仅采用加载器声明能提供的条目。
        for (id, version, _) in info.declarations.providers.drain(..) {
            providers.entry(id).or_default().push((index, version, info.environment));
        }
        for child in info.embedded.into_iter().filter(|child| child.provider) {
            providers.entry(child.id).or_default().push((index, child.version, child.environment));
        }
        mods.push((index, info.environment, info.declarations));
    }
    // 以索引查找前置而不是递归遍历依赖链，额外限制畸形清单制造的大量同名提供者。
    let mut comparisons = 0usize;
    for (index, environment, data) in mods {
        job.check()?;
        // 每条声明独立检查，两个运行侧即使依赖同名组件，也可能分别要求完全不同的版本。
        for rule in &data.rules {
            job.check()?;
            let id = rule.id.as_str();
            if matches!(id,
                "minecraft" | "java" | "fabricloader" | "quilt_loader" | "forge" | "neoforge" | "fml" | "javafml")
            {
                continue;
            }
            // 只在主项实际加载的一侧要求前置。单个归档内部的提供者可随选装的外层一起出现。
            let parent = selected[index];
            let mut available = [
                !rule.sides[0] || environment == jarinfo::Environment::Server || parent.rule.client == ExportNeed::Unsupported,
                !rule.sides[1] || environment == jarinfo::Environment::Client || parent.rule.server == ExportNeed::Unsupported,
            ];
            for (provider, version, side) in providers.get(id).into_iter().flatten() {
                // 已满足或不分发的侧无需再找提供者，不让无关候选消耗本轮的比较限额。
                if available == [true; 2] {
                    break;
                }
                comparisons += 1;
                if comparisons % 256 == 0 {
                    job.check()?;
                }
                ensure!(comparisons <= 262_144, "{}", message(
                    "模组依赖关系过于复杂。", "The mod dependency graph is too complex.",
                ));
                // 纯服务端的前置同样有版本要求，不能只按 ID 和是否勾选判断。
                if rule.matches(version) == Some(false) {
                    continue;
                }
                let policy = selected[*provider].rule;
                available[0] |= *side != jarinfo::Environment::Server
                    && (*provider == index || policy.client == ExportNeed::Required);
                available[1] |= *side != jarinfo::Environment::Client
                    && (*provider == index || policy.server == ExportNeed::Required);
            }
            require_sides(parent, id, available)?;
        }
    }
    Ok(())
}

/// 使用实例的精确组件版本生成 v1 平台清单。版本号由用户填写，作者仅在 CurseForge 格式中使用。
pub(super) fn manifest(
    item: &Instance,
    format: ExportFormat,
    version: &str,
    author: &str,
    items: &[ExportFile],
    hashes: &Fingerprints,
    job: &Job,
) -> Result<Option<Manifest>> {
    // 网络入口保持固定；解析、降级和清单生成不依赖真实服务，便于离线核对最终归档。
    manifest_with(item, format, (version, author), items, hashes, job, |digests| {
        network::post(
            Url::parse("https://api.modrinth.com/v2/version_files")?,
            &json!({"algorithm":"sha1", "hashes":digests}),
            12,
            job,
        )
    })
}

fn manifest_with(
    item: &Instance,
    format: ExportFormat,
    (version, author): (&str, &str),
    items: &[ExportFile],
    hashes: &Fingerprints,
    job: &Job,
    mut lookup: impl FnMut(&[&str]) -> Result<Value>,
) -> Result<Option<Manifest>> {
    if format == ExportFormat::Mmc {
        return Ok(None);
    }
    local_dependencies(item, items, job)?;
    let mut names = MediaNames::default();
    let mut records = Records::default();
    let mut locks = if !hashes.is_empty() && (format == ExportFormat::Modrinth
        || items.iter().any(|entry| entry.rule.optional()))
    {
        Locks::read(&mut records, item, job)?
    } else {
        Locks::default()
    };
    // 即使锁定的原路径被外部改写，它现在的摘要和锁定时的摘要也都不允许用于联网识别。
    for (path, (sha, _)) in hashes {
        if locks.named(path) {
            locks.hashes.insert(sha.clone());
        }
    }
    for file in items.iter().filter(|file| file.rule.optional()) {
        ensure!(hashes.get(&file.path).is_some_and(|(sha, _)| !locks.hashes.contains(sha)),
            "{}: {}", file.path, message("锁定或无法核验的文件不能选装。", "Locked or unverified files cannot be optional."));
    }
    let refs = if format == ExportFormat::CurseForge {
        curse_files(item, items, hashes, &mut names, &mut records, job)?
    } else {
        // 保存位置确认后才允许查询；请求只含已选择且未锁定的文件摘要，不发送路径和配置。
        let mut required = RequiredReleases::default();
        let mods = hashes.keys().filter(|path| path.starts_with("mods/")).count();
        if items.iter().any(|file| file.path.starts_with("mods/") && hashes.contains_key(&file.path)
            && (file.rule != ExportRule::default() || file.mod_count() != mods))
        {
            let data = records.read(item, "modrinth.json", job)?;
            required.installed(&data, items, hashes, job)?;
        }
        modrinth_files(items, hashes, &locks, required, job, |digests| {
            // 每批重新核对版本锁；较慢的前一批请求期间新锁定的摘要也不能继续发送。
            records.verify(item, job, true)?;
            lookup(digests)
        })?
    };
    ensure!(
        refs.len() <= 10_000,
        "清单引用超过 10000 项，请精简整合包。"
    );
    let (referenced, entries): (HashSet<_>, Vec<_>) = refs.into_iter().unzip();
    let mut sided = HashMap::new();
    for file in items {
        job.check()?;
        if !referenced.contains(&file.path) {
            // 未命中的选装项在创建临时文件之前就中止，不写入公共或某一侧的覆盖目录。
            let prefix = file.rule.override_prefix(&file.path)?;
            if prefix != "overrides/" {
                sided.insert(file.path.clone(), prefix);
            }
        }
    }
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
        sided,
        records,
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
        &json!({"123":{"classId":6,"file":"sample.jar","fileId":456,"sha1":sha},
            "124":{"classId":6,"file":"omit.jar","fileId":457,"sha1":omitted},
            "125":{"classId":6,"file":"omit.jar","fileId":458,"sha1":omitted}}),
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
    // 改成选装后，客户端预览必须真的读出可选引用；不能再留一个始终会安装的覆盖副本。
    selected[0].rule = ExportRule { client: ExportNeed::Optional, server: ExportNeed::Optional };
    let optional = root.join("optional.zip");
    packs::export_pack(&root, item, &optional, ExportFormat::CurseForge, "3.1", "", &selected, &job())?;
    let preview = packs::local_pack(&optional, &job())?;
    assert_eq!((preview.required, preview.optional), (0, 1));
    let mut zip = Archive::open(&optional, None, &job())?;
    let data: Value = serde_json::from_slice(&zip.member("manifest.json", files::MIB, &job())?)?;
    assert_eq!(data["files"], json!([{"projectID":123,"fileID":456,"required":false}]));
    assert!(!zip.contains_file(|name| name.starts_with("overrides/")));
    // 候选记录仍存在但字节摘要失效时，必须拒绝发布，不能按本地必装项回退。
    io::write_json(&source.join("curseforge.json"),
        &json!({"123":{"classId":6,"file":"sample.jar","fileId":456,"sha1":omitted}}))?;
    let stale = root.join("stale.zip");
    assert!(packs::export_pack(&root, item, &stale, ExportFormat::CurseForge, "3.2", "", &selected, &job()).is_err());
    assert!(!stale.exists());
    // 用本地附件模拟平台返回，只有两个摘要和文件大小都匹配时才允许使用下载地址。
    let strong = files::digest(&jar, 7, 512, &job())?;
    let (project, release) = packs::cached_test_project(&root, 1, packs::Kind::Mod)?;
    selected[0].rule.server = ExportNeed::Unsupported;
    let file = &selected[0];
    let version = json!({"project_id":project.id,"id":release.id,"dependencies":[],"files":[{"hashes":{"sha1":sha,"sha512":strong},"size":7,"url":"https://cdn.modrinth.com/data/Project1/versions/Version1/sample.jar"}]});
    let hashes = Fingerprints::from([(file.path.clone(), (sha.clone(), Some(strong.clone())))]);
    let index = manifest_with(item, ExportFormat::Modrinth, ("3.3", ""), &selected, &hashes, &job(),
        |digests| {
            assert_eq!(digests, &[sha.as_str()]);
            Ok(json!({(sha.clone()):version}))
        })?.context("缺少 Modrinth 清单")?;
    let data: Value = serde_json::from_slice(&index.bytes)?;
    assert_eq!(data["files"][0]["env"], json!({"client":"optional","server":"unsupported"}));
    // 把生产清单交回两套读取器，确认客户端确实出现选装项，且没有任何必装附件。
    let mrpack = root.join("reference.mrpack");
    {
        use std::io::Write;
        let mut writer = zip::ZipWriter::new(File::create_new(&mrpack)?);
        writer.start_file(index.name, zip::write::SimpleFileOptions::default())?;
        writer.write_all(&index.bytes)?;
        writer.add_directory("overrides/", zip::write::SimpleFileOptions::default())?;
        writer.finish()?;
    }
    index.verify_archive(&mut File::open(&mrpack)?, &selected, &hashes, &job())?;
    let preview = packs::local_pack(&mrpack, &job())?;
    assert_eq!((preview.required, preview.optional), (0, 1));
    assert!(modrinth_row(file, &sha, &"0".repeat(128), &version).is_none());
    assert!(manifest_with(item, ExportFormat::Modrinth, ("3.3", ""), &selected, &hashes,
        &job(), |_| Ok(json!({}))).is_err());
    // 锁定摘要的改名副本也不允许触发查询。切换到不支持运行侧的平台不得静默丢弃要求。
    let locks = Locks { hashes: HashSet::from([sha]), ..Locks::default() };
    assert!(modrinth_files(&selected, &hashes, &locks, RequiredReleases::default(), &job(),
        |_| panic!("不得查询锁定摘要"))?.is_empty());
    assert!(file.rule.validate(ExportFormat::CurseForge, file).is_err());
    assert!(file.rule.validate(ExportFormat::Mmc, file).is_err());
    Ok(())
}

/// 不提供任何可联网候选，直接验证三种覆盖层、空目录和导入器实际可见的客户端子集。
#[cfg(test)]
#[test]
fn modrinth_export_side_overrides() -> Result<()> {
    use crate::{io, library, packs::{self, archive::Archive}};
    use std::fs;
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let source = root.join("instances/sides");
    let game = source.join(".minecraft");
    fs::create_dir_all(game.join("config/empty"))?;
    for name in ["common", "client", "server"] {
        fs::write(game.join(format!("config/{name}.txt")), name)?;
    }
    io::write_json(&source.join("version.json"), &json!({"id":"1.21.1"}))?;
    library::stage_instance(&source, "sides", "1.21.1")?;
    let lib = library::Library::open(root.clone())?;
    let item = lib.instance("sides").context("缺少分侧测试实例")?;
    let job = || Job::new(&egui::Context::default(), "分侧覆盖层");
    let mut files = packs::export_files(&root, item, &job())?;
    for file in &mut files {
        match file.path.as_str() {
            "config/client.txt" => file.rule.server = ExportNeed::Unsupported,
            "config/server.txt" | "config/empty" => file.rule.client = ExportNeed::Unsupported,
            _ => {}
        }
    }
    let output = root.join("sides.mrpack");
    packs::export_pack(&root, item, &output, ExportFormat::Modrinth, "1", "", &files, &job())?;
    let zip = Archive::open(&output, None, &job())?;
    let paths: HashSet<_> = zip.paths().collect();
    assert!(paths.contains(&("overrides/config/common.txt", false)));
    assert!(paths.contains(&("client-overrides/config/client.txt", false)));
    assert!(paths.contains(&("server-overrides/config/server.txt", false)));
    assert!(paths.contains(&("server-overrides/config/empty", true)));
    let mut preview = packs::local_pack(&output, &job())?;
    preview.instance_name = "client-copy".into();
    let copy = packs::install(&root, &preview, &[], None, None, &packs::Options::default(),
        &|_| panic!("分侧覆盖层不应联网"), &job())?.join(".minecraft/config");
    assert_eq!(fs::read_to_string(copy.join("client.txt"))?, "client");
    assert_eq!(fs::read_to_string(copy.join("common.txt"))?, "common");
    assert!(!copy.join("server.txt").exists() && !copy.join("empty").exists());
    // 普通配置不能伪装成选装附件，且至少有一侧能安装才允许保留勾选。
    let invalid = root.join("invalid.mrpack");
    for requirement in [ExportNeed::Optional, ExportNeed::Unsupported] {
        files[0].rule = ExportRule { client: requirement, server: ExportNeed::Unsupported };
        assert!(packs::export_pack(&root, item, &invalid, ExportFormat::Modrinth, "1", "", &files, &job()).is_err());
        assert!(!invalid.exists());
    }
    Ok(())
}

/// 同时验证本地组件别名和平台精确发布依赖。前置只在主项实际分发的侧必须安装。
#[cfg(test)]
#[test]
fn export_required_dependency_sides() -> Result<()> {
    use crate::{io, library, packs};
    use std::{fs, io::Write};
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let source = root.join("instances/deps");
    let game = source.join(".minecraft");
    fs::create_dir_all(game.join("mods"))?;
    for (name, data) in [
        ("base", json!({"schemaVersion":1,"id":"base","version":"1.0","provides":["api"]})),
        ("main", json!({"schemaVersion":1,"id":"main","version":"1.0","depends":{"api":"*"}})),
    ] {
        let mut jar = zip::ZipWriter::new(File::create(game.join(format!("mods/{name}.jar")))?);
        jar.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
        jar.write_all(&serde_json::to_vec(&data)?)?;
        // 同一多加载器归档中的 Forge 清单另含仅服务端前置，不能套用客户端筛选结果。
        if name == "main" {
            jar.start_file("META-INF/mods.toml", zip::write::SimpleFileOptions::default())?;
            jar.write_all(br#"[[mods]]
modId = "main"
[[dependencies.main]]
modId = "base"
mandatory = true
side = "SERVER"
versionRange = "[2.0,)"
[[dependencies.main]]
modId = "api"
type = "required"
side = "CLIENT"
"#)?;
        }
        jar.finish()?;
    }
    io::write_json(&source.join("version.json"), &json!({"id":"1.21.1"}))?;
    io::write_json(&source.join("loader.json"),
        &json!({"loader":"fabric","minecraft":"1.21.1","version":"0.16.14"}))?;
    library::stage_instance(&source, "deps", "1.21.1")?;
    let lib = library::Library::open(root.clone())?;
    let item = lib.instance("deps").context("缺少前置测试实例")?;
    let job = Job::new(&egui::Context::default(), "导出前置");
    // 即使常规诊断会过滤服务端规则，导出仍必须保留它的版本下界。
    let mut forge = jarinfo::Declarations::default();
    forge_rules(&game.join("mods/main.jar"), "forge", &mut forge, &job)?;
    assert_eq!(forge.rules.len(), 2);
    assert_eq!(forge.rules[0].sides, [false, true]);
    assert_eq!(forge.rules[0].matches("1.0"), Some(false));
    assert_eq!(forge.rules[1].sides, [true, false]);
    let mut files = packs::export_files(&root, item, &job)?;
    files.retain(|file| file.path.starts_with("mods/"));
    assert_eq!(files[0].path, "mods/base.jar");
    assert!(local_dependencies(item, &files[1..], &job).is_err());
    files[0].rule.server = ExportNeed::Optional;
    assert!(local_dependencies(item, &files, &job).is_err());
    files[1].rule.server = ExportNeed::Unsupported;
    local_dependencies(item, &files, &job)?;
    // 每个场景从独立的选择快照建图。同一附件不能先充当错误版本，再就地换成正确版本。
    let graph = |release: &str| -> Result<RequiredReleases> {
        let mut required = RequiredReleases::default();
        required.add(1, &files[1], &json!({"project_id":"Project1","id":"Version1","dependencies":[
            {"dependency_type":"required","project_id":"Project2","version_id":"Version2"}
        ]}))?;
        required.add(0, &files[0], &json!({"project_id":"Project2","id":release,"dependencies":[]}))?;
        Ok(required)
    };
    // 同项目的其他发布不能补齐精确依赖，篡改同一附件的版本或项目也不能改变原有归属。
    let mut wrong = graph("Version3")?;
    assert!(wrong.verify(&files, &job).is_err());
    for (project, release) in [("Project2", "Version2"), ("Project3", "Version3")] {
        assert!(wrong.add(0, &files[0], &json!({
            "project_id":project,"id":release,"dependencies":[]
        })).is_err());
    }
    assert!(wrong.verify(&files, &job).is_err());
    // 精确发布只在客户端必装。主项一旦也分发到服务端，选装的服务端前置仍不满足要求。
    let required = graph("Version2")?;
    required.verify(&files, &job)?;
    files[1].rule.server = ExportNeed::Required;
    assert!(required.verify(&files, &job).is_err());
    Ok(())
}

/// 同一个组件在两侧使用不同版本时，只能由该侧实际必装且版本匹配的文件提供。
#[cfg(test)]
#[test]
fn export_forge_dependency_ranges_by_side() -> Result<()> {
    use crate::{library, packs};
    use std::{fs, io::Write};
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let job = Job::new(&egui::Context::default(), "分侧前置版本");
    for (loader, version, descriptor, required) in [
        ("forge", "52.0.28", "META-INF/mods.toml", "mandatory = true"),
        ("neoforge", "21.1.1", "META-INF/neoforge.mods.toml", "type = \"required\""),
    ] {
        // 由两个真实 JAR 分别提供 1.0 和 2.0，服务端专属主项只有一条带下界的约束。
        let source = root.join("instances").join(loader);
        let folder = source.join(".minecraft/mods");
        fs::create_dir_all(&folder)?;
        let item = library::stage_mmc(&source, loader, &library::component_index("1.21.1", loader, version)?)?;
        let write_jar = |name: &str, body: &str| -> Result<()> {
            let mut jar = zip::ZipWriter::new(File::create_new(folder.join(name))?);
            jar.start_file(descriptor, zip::write::SimpleFileOptions::default())?;
            jar.write_all(body.as_bytes())?;
            jar.finish()?;
            Ok(())
        };
        for (name, release) in [("old.jar", "1.0"), ("new.jar", "2.0")] {
            write_jar(name, &format!("[[mods]]\nmodId = 'base'\nversion = '{release}'\n"))?;
        }
        let server = format!("[[dependencies.main]]\nmodId = 'base'\n{required}\nside = 'SERVER'\nversionRange = '[2.0,)'\n");
        let client = format!("[[dependencies.main]]\nmodId = 'base'\n{required}\nside = 'CLIENT'\nversionRange = '[1.0,2.0)'\n");
        write_jar("dedicated.jar", &format!("[[mods]]\nmodId = 'main'\n{server}"))?;
        write_jar("both.jar", &format!("[[mods]]\nmodId = 'main'\n{client}{server}"))?;
        let files = packs::export_files(&root, &item, &job)?;
        let select = |path: &str| files.iter().find(|file| file.path == path).cloned().context("缺少测试模组");
        let mut old = select("mods/old.jar")?;
        let mut new = select("mods/new.jar")?;
        let dedicated = select("mods/dedicated.jar")?;
        // 服务端只有 1.0 时不能仅凭相同 ID 通过；达到 2.0 下界即可通过。
        assert!(local_dependencies(&item, &[old.clone(), dedicated.clone()], &job).is_err());
        local_dependencies(&item, &[new.clone(), dedicated], &job)?;
        // 两条同名声明不能互相覆盖或交叉套用。调换文件的运行侧后，即使两个版本都存在也不能通过。
        let both = select("mods/both.jar")?;
        old.rule.server = ExportNeed::Unsupported;
        new.rule.client = ExportNeed::Unsupported;
        local_dependencies(&item, &[old.clone(), new.clone(), both.clone()], &job)?;
        std::mem::swap(&mut old.rule, &mut new.rule);
        assert!(local_dependencies(&item, &[old, new, both], &job).is_err());
    }
    Ok(())
}

/// 用相同文件名、大小和摘要构造两个目录的副本，验证候选、写入和独立回读都按真实归属处理。
#[cfg(test)]
#[test]
fn curse_export_checks_class_and_reference_ids() -> Result<()> {
    use crate::{io, library, packs::{self, archive::Archive}};
    use std::{fs, io::Write};
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let source = root.join("instances/media");
    let game = source.join(".minecraft");
    let resource = "resourcepacks/same.zip";
    let shader = "shaderpacks/same.zip";
    for folder in ["resourcepacks", "shaderpacks"] {
        fs::create_dir_all(game.join(folder))?;
        fs::write(game.join(folder).join("same.zip"), b"pack")?;
    }
    let item = library::stage_mmc(&source, "media", &library::component_index("1.21.1", "", "")?)?;
    let job = || Job::new(&egui::Context::default(), "核对分类与编号");
    let sha = files::digest(&game.join(resource), 4, 160, &job())?;
    let hashes = Fingerprints::from([
        (resource.to_owned(), (sha.clone(), None)),
        (shader.to_owned(), (sha.clone(), None)),
    ]);
    let format = ExportFormat::CurseForge;
    let path = source.join("curseforge.json");
    let mut records = json!({"123":{"classId":12,"fileId":456,"file":"same.zip","sha1":sha}});
    io::write_json(&path, &records)?;
    let mut files = packs::export_files(&root, &item, &job())?;
    files.retain(|file| file.path == resource || file.path == shader);
    assert_eq!(files.len(), 2);
    let optional = ExportRule { client: ExportNeed::Optional, server: ExportNeed::Optional };
    for file in &mut files {
        // 当前只有资源包分类，光影副本没有选装资格，但勾选必装时仍应按原目录随包附带。
        assert_eq!(file.can_offer_optional(format), file.path == resource);
        if file.path == resource {
            file.rule = optional;
        }
    }
    let output = root.join("media.zip");
    packs::export_pack(&root, &item, &output, format, "1", "", &files, &job())?;
    let mut archive = Archive::open(&output, None, &job())?;
    let data: Value = serde_json::from_slice(&archive.member("manifest.json", files::MIB, &job())?)?;
    assert_eq!(data["files"], json!([{"projectID":123,"fileID":456,"required":false}]));
    assert!(archive.contains_file(|name| name == "overrides/shaderpacks/same.zip"));
    assert!(!archive.contains_file(|name| name == "overrides/resourcepacks/same.zip"));

    // 预览后分类丢失或改变不能让原选装项冒用另一个目录。分类不明的必装项则全部退回覆盖层。
    let build = |selected: &[ExportFile]| -> Result<Manifest> {
        manifest_with(&item, format, ("1", ""), selected, &hashes, &job(),
            |_| panic!("CurseForge 导出不得发送文件摘要"))?.context("缺少 CurseForge 清单")
    };
    records["123"]["classId"] = Value::Null;
    io::write_json(&path, &records)?;
    assert!(build(&files).is_err());
    let required = packs::export_files(&root, &item, &job())?;
    assert!(required.iter().all(|file| !file.can_offer_optional(format)));
    assert!(build(&required)?.referenced.is_empty());
    records["123"]["classId"] = json!(6552);
    io::write_json(&path, &records)?;
    assert!(build(&files).is_err());

    // 双方各有已核实的项目时允许共存。回读时同时替换归档与待写字节，排除仅比较序列化结果的假通过。
    records["789"] = json!({"classId":12,"fileId":987,"file":"same.zip","sha1":sha});
    io::write_json(&path, &records)?;
    let mut index = build(&files)?;
    assert_eq!(index.referenced.len(), 2);
    let verify = |manifest: &Manifest| -> Result<()> {
        let mut writer = zip::ZipWriter::new(tempfile::tempfile_in(&root)?);
        writer.start_file(manifest.name, zip::write::SimpleFileOptions::default())?;
        writer.write_all(&manifest.bytes)?;
        writer.add_directory("overrides/", zip::write::SimpleFileOptions::default())?;
        manifest.verify_archive(&mut writer.finish()?, &files, &hashes, &job())
    };
    verify(&index)?;
    let original: Value = serde_json::from_slice(&index.bytes)?;
    for key in ["projectID", "fileID"] {
        let mut altered = original.clone();
        altered["files"][0][key] = json!(999);
        index.bytes = serde_json::to_vec(&altered)?;
        assert!(verify(&index).is_err(), "{key}");
    }
    Ok(())
}
