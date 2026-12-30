//! 联机只交换受限的声明式环境。传输对象与本机路径、候选文件、平台下载凭证严格分开。
mod inventory;
mod matching;
mod publish;
mod server;

use super::{Profile, files, managed, modrinth};
use crate::{job::Job, library::Instance, rooms::t};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::Path};

pub(crate) use matching::{Difference, Matches, Row};
pub(crate) use publish::{Completion, Missing, Request};

const MAX_MODS: usize = 2048;

/// 双端仅表示两边都可加载，不据此承诺一定能进服；明确的客户端和独立服务端组件分别列出。
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Side {
    Client,
    Server,
    Both,
    Unknown,
}

impl From<managed::Environment> for Side {
    fn from(value: managed::Environment) -> Self {
        match value {
            managed::Environment::Client => Self::Client,
            managed::Environment::Server => Self::Server,
            managed::Environment::Both => Self::Both,
            managed::Environment::Unknown => Self::Unknown,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Reference {
    Modrinth { project: String, release: String },
    CurseForge { project: u64, file: u64 },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Module {
    // 只使用 JAR 内的声明。没有可读名称时展示摘要前缀，不回退到用户重命名的本地文件名。
    id: String,
    name: String,
    version: String,
    pub side: Side,
    size: u64,
    sha1: String,
    pub sha512: String,
    origin: Option<Reference>,
}

impl Module {
    pub(crate) fn label(&self) -> String {
        let name = if !self.name.is_empty() {
            &self.name
        } else if !self.id.is_empty() {
            &self.id
        } else {
            &self.sha512[..12]
        };
        if self.version.is_empty() {
            name.to_owned()
        } else {
            format!("{name}  {}", self.version)
        }
    }

    pub(crate) fn relevant(&self) -> bool {
        matches!(self.side, Side::Both | Side::Unknown)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub mc: String,
    pub loader: String,
    pub build: String,
    pub mods: Vec<Module>,
}

/// 过滤换行、双向文字控制符、地址和目录。显示用声明也不能冒充操作、下载链接或本机位置。
fn displayable(text: &str) -> bool {
    text.len() <= 160 && !text.chars().any(|ch| {
        ch.is_control()
            || matches!(ch, '/' | '\\' | ':' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

impl Manifest {
    pub(crate) const LIMIT: usize = 1024 * 1024;

    fn profile(&self) -> Profile {
        Profile {
            mc: self.mc.clone(),
            loader: self.loader.clone(),
            loader_version: self.build.clone(),
        }
    }

    pub(crate) fn description(&self) -> String {
        if self.loader.is_empty() {
            format!("{}  ·  {}", self.mc, t("原版", "Vanilla"))
        } else {
            format!("{}  ·  {} {}", self.mc, self.loader, self.build)
        }
    }

    fn validate(&self) -> Result<()> {
        self.profile().validate(false)?;
        ensure!(
            self.mods.len() <= MAX_MODS && (!self.loader.is_empty() || self.mods.is_empty()),
            "房间组件数量或加载器无效。"
        );
        let mut total = 0;
        let mut digests = HashSet::new();
        for entry in &self.mods {
            // 对端没有权限指定路径、命令、仓库、网站或文件名；两个摘要都必须是规范小写十六进制。
            ensure!(
                displayable(&entry.name) && displayable(&entry.id) && displayable(&entry.version),
                "房间模组声明无效。"
            );
            ensure!(
                files::hash(&entry.sha1, 40)? == entry.sha1
                    && files::hash(&entry.sha512, 128)? == entry.sha512
                    && digests.insert(&entry.sha1),
                "房间文件摘要重复或无效。"
            );
            ensure!(
                (1..=files::MAX_FILE).contains(&entry.size)
                    && total <= files::MAX_TOTAL - entry.size,
                "房间文件总量过大。"
            );
            total += entry.size;
            match &entry.origin {
                Some(Reference::Modrinth { project, release }) => {
                    ensure!(
                        modrinth::id(project) && modrinth::id(release),
                        "Modrinth 编号无效。"
                    );
                }
                Some(Reference::CurseForge { project, file }) => {
                    ensure!(
                        (1..=i32::MAX as u64).contains(project)
                            && (1..=i32::MAX as u64).contains(file),
                        "CurseForge 编号无效。"
                    );
                }
                None => (),
            }
        }
        Ok(())
    }

    pub(crate) fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let body = serde_json::to_vec(self)?;
        ensure!(body.len() <= Self::LIMIT, "房间清单超过大小限制。");
        Ok(body)
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= Self::LIMIT, "房间清单过大。");
        // 丢弃包含远端字段原文的反序列化错误，日志和通知都不能回显不可信内容。
        let value: Self =
            serde_json::from_slice(bytes).map_err(|_| anyhow::anyhow!("房间清单格式无效。"))?;
        value.validate()?;
        Ok(value)
    }

    pub(crate) fn from_game(root: &Path, item: &Instance, job: &Job) -> Result<Self> {
        // 只在房主对本次共享明确授权后调用。关闭页签或换房不会沿用授权。
        let snapshot = inventory::read_instance(root, item, job)?;
        let value = Self {
            mc: item.version.clone(),
            loader: item.loader.clone(),
            build: item.loader_version.clone(),
            mods: snapshot.into_iter().map(|row| row.module).collect(),
        };
        value.encode()?;
        Ok(value)
    }

    pub(crate) fn from_server(entry: &Path, job: &Job) -> Result<Self> {
        server::read(entry, job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};

    #[test]
    fn room_manifest_never_accepts_paths_or_download_urls() -> Result<()> {
        let mut data = serde_json::json!({
            "mc":"1.20.1","loader":"fabric","build":"0.15.11",
            "mods":[{"id":"sample","name":"Sample","version":"1","side":"Unknown","size":42,
                "sha1":"a".repeat(40),"sha512":"b".repeat(128),"origin":null}]
        });
        let value = Manifest::decode(&serde_json::to_vec(&data)?)?;
        assert!(value.mods[0].side == Side::Unknown);
        data["mods"][0]["url"] = "https://example.invalid/evil.jar".into();
        assert!(Manifest::decode(&serde_json::to_vec(&data)?).is_err());
        data["mods"][0].as_object_mut().unwrap().remove("url");
        data["mods"][0]["name"] = "../private".into();
        assert!(Manifest::decode(&serde_json::to_vec(&data)?).is_err());
        Ok(())
    }

    #[test]
    fn room_ranks_exact_files_without_requiring_client_mods() -> Result<()> {
        // 使用临时 MMC 目录和仅含声明的 JAR；同名同版本换包仍应被认作实际文件差异。
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let index = crate::library::component_index("1.20.1", "fabric", "0.15.11")?;
        let make = |name: &str, build: &str| -> Result<Instance> {
            let path = root.join("instances").join(name);
            let mods = path.join(".minecraft/mods");
            fs::create_dir_all(&mods)?;
            let mut writer = zip::ZipWriter::new(fs::File::create_new(mods.join("local.jar"))?);
            writer.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
            writer.write_all(
                serde_json::to_string(&serde_json::json!({
                    "schemaVersion":1, "id":"sample", "name":"Sample", "version":"1",
                    "environment":"*", "description":build
                }))?
                .as_bytes(),
            )?;
            writer.finish()?;
            crate::library::stage_mmc(&path, name, &index)
        };
        let current = make("before", "old")?;
        let exact = make("after", "new")?;
        let job = Job::new(&egui::Context::default(), "核对环境");
        let mut host = Manifest::from_game(root, &exact, &job)?;
        let mut client = host.mods[0].clone();
        client.id = "visual".into();
        client.side = Side::Client;
        client.sha1 = "c".repeat(40);
        client.sha512 = "d".repeat(128);
        host.mods.push(client);
        let result = Matches::scan(
            root,
            &host,
            vec![current.clone(), exact.clone()],
            &current.uuid,
            &job,
        )?;
        assert!(result.recommendation() == Some(&exact));
        assert_eq!(result.get(&exact).unwrap().changed, 0);
        assert!(result.get(&current).unwrap().rows[0].difference == Difference::Changed);
        Ok(())
    }
}
