//! 原版安装和启动共享的依赖计划。MMC 按操作系统、架构与功能条件选择实际生效的库。

use super::{MAX_JSON, field, valid_id, valid_sha1};
use crate::mmc;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use url::Url;

pub(super) const CLIENT_MAIN: &str = "net.minecraft.client.main.Main";
pub(super) const LIBRARIES: &str = "libraries.minecraft.net";
pub(super) const RESOURCES: &str = "resources.download.minecraft.net";
const METADATA: &str = "piston-meta.mojang.com";

/// 浏览和安装共用同一条来源约束。散列必须和官方路径中的包标识一致。
pub(super) fn manifest_source(entry: &Value) -> Result<(Url, &str)> {
    let url = Url::parse(field(entry, "url")?)?;
    let hash = field(entry, "sha1")?;
    ensure!(
        valid_sha1(hash)
            && official(&url)
            && url.host_str() == Some(METADATA)
            && url.path().starts_with(&format!("/v1/packages/{hash}/")),
        "版本清单中存在无效的官方来源或摘要。"
    );
    Ok((url, hash))
}

/// 所有路径相对于启动器数据目录。只有版本描述本身没有固定长度，仍须受 JSON 上限约束。
pub(super) struct Artifact {
    pub url: Url,
    pub path: String,
    pub sha1: String,
    pub size: Option<u64>,
}

impl Artifact {
    /// URL、散列和字节数均取自官方描述，保存路径由本地规则决定。
    fn from_json(item: &Value, path: String) -> Result<Self> {
        let url = Url::parse(field(item, "url")?)?;
        let sha1 = field(item, "sha1")?.to_ascii_lowercase();
        let size = item["size"].as_u64().context("游戏文件缺少大小。")?;
        // 资源对象的地址只能由 add_assets 根据已验证的散列拼出，不能由客户端或日志记录指定。
        ensure!(
            official(&url) && url.host_str() != Some(RESOURCES) && valid_sha1(&sha1) && size > 0,
            "游戏文件的来源、大小或摘要无效，{path}。"
        );
        Ok(Self {
            url,
            path,
            sha1,
            size: Some(size),
        })
    }

    /// 先验证版本清单中每条记录的哈希和服务端路径，再允许以选中的版本号构建本地路径。
    pub(super) fn metadata(entry: &Value) -> Result<Self> {
        let id = field(entry, "id")?;
        ensure!(valid_id(id), "所选版本的标识无效。");
        let (url, sha1) = manifest_source(entry)?;
        Ok(Self {
            url,
            path: format!("versions/{id}/{id}.json"),
            sha1: sha1.to_owned(),
            size: None,
        })
    }
}

/// 官方地址和后续跳转都要求 HTTPS，禁止凭据、非标准端口和可能携带额外参数的片段。
pub(super) fn secure(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

pub(super) fn official(url: &Url) -> bool {
    secure(url)
        && url.query().is_none()
        && matches!(
            url.host_str(),
            Some(
                METADATA
                    | LIBRARIES
                    | RESOURCES
                    | "piston-data.mojang.com"
                    | "launcher.mojang.com"
                    | "launchermeta.mojang.com"
            )
        )
}

/// 设置、启动与加载器安装直接读取同一份原版 Java 要求，不依据游戏版本号猜测。
pub fn required_java(metadata: &Value) -> Result<u32> {
    metadata["javaVersion"]["majorVersion"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n >= 17)
        .context("实例缺少受支持的 Java 版本，请核对游戏版本或修复实例。")
}

/// Mojang 对同一系统的多个原生库可能给出相同系统规则，还需核对分类器中的 CPU 架构。
fn cpu_matches(classifier: &str) -> bool {
    let arm = cfg!(target_arch = "aarch64");
    if classifier.ends_with("-x86") {
        return false;
    }
    if classifier.ends_with("-arm64") || classifier.ends_with("-aarch_64") {
        return arm;
    }
    if classifier.ends_with("-x86_64") || matches!(classifier, "natives-windows" | "natives-macos")
    {
        return !arm;
    }
    // 例如 natives-macos-patch 是通用补丁，不可按名称前缀直接过滤。
    true
}

/// 客户端必须排在原版依赖之后；日志配置仅供系统属性取用，不进入 Java 类路径。
pub(super) struct Plan {
    pub files: Vec<Artifact>,
    pub index: Artifact,
}

impl Plan {
    pub fn parse(metadata: &Value) -> Result<Self> {
        let id = field(metadata, "id")?;
        let index = &metadata["assetIndex"];
        let index_id = field(index, "id")?;
        let args = &metadata["arguments"];
        required_java(metadata)?;
        ensure!(
            valid_id(id)
                && valid_id(index_id)
                && metadata["mainClass"] == CLIENT_MAIN
                && ["jvm", "game"]
                    .iter()
                    .all(|&key| args[key].as_array().is_some_and(|a| !a.is_empty())),
            "清单不完整或游戏版本不受支持，请选择 1.19 起的原版客户端。"
        );
        ensure!(
            cfg!(any(
                all(
                    target_arch = "x86_64",
                    any(windows, target_os = "linux", target_os = "macos")
                ),
                all(target_arch = "aarch64", target_os = "macos")
            )),
            "当前系统和架构缺少对应的 Minecraft 原生库。"
        );

        // 资源索引校验通过后才能展开对象；绝不使用资源名或远端给出的本地路径。
        let index = Artifact::from_json(index, format!("assets/indexes/{index_id}.json"))?;
        ensure!(
            index.size.is_some_and(|size| size <= MAX_JSON),
            "资源索引过大。"
        );
        let mut files = Vec::new();
        let mut seen = HashSet::new();
        for library in metadata["libraries"]
            .as_array()
            .context("缺少游戏依赖列表。")?
        {
            if !mmc::rules_allow(library) {
                continue;
            }
            // 由 MMC 还原 Maven 坐标，元数据路径和 HTTPS 下载路径都必须一致。
            let (path, classifier) = mmc::gradle(field(library, "name")?)?;
            if !cpu_matches(&classifier) {
                continue;
            }
            let file = &library["downloads"]["artifact"];
            let jar = Artifact::from_json(file, format!("libraries/{path}"))?;
            ensure!(
                library.get("natives").is_none()
                    && file["path"] == path
                    && seen.insert(path.to_ascii_lowercase())
                    && jar.url.host_str() == Some(LIBRARIES)
                    && jar.url.path() == format!("/{path}"),
                "版本 {id} 的依赖库记录不符合原版规范。"
            );
            files.push(jar);
        }
        ensure!(!files.is_empty(), "没有适用当前平台的游戏依赖。");
        files.push(Artifact::from_json(
            &metadata["downloads"]["client"],
            format!("versions/{id}/{id}.jar"),
        )?);

        // 客户端日志配置可以省略或为空。存在配置时只允许官方 XML，不能执行清单中的任意模板。
        if let Some(logging) = metadata["logging"]
            .get("client")
            .filter(|item| !item.is_null() && !item.as_object().is_some_and(|map| map.is_empty()))
        {
            let file = &logging["file"];
            let name = field(file, "id")?;
            ensure!(
                valid_id(name) && name.ends_with(".xml"),
                "游戏日志文件名无效。"
            );
            files.push(Artifact::from_json(
                file,
                format!("assets/log_configs/{name}"),
            )?);
        }
        Ok(Self { files, index })
    }

    /// 资源名可以不同，但同一 SHA-1 只能对应一个长度和一个文件。
    pub fn add_assets(&mut self, index: &Value) -> Result<()> {
        let objects = index["objects"]
            .as_object()
            .filter(|m| !m.is_empty())
            .context("资源索引缺少对象列表。")?;
        let mut seen = HashMap::new();
        self.files.reserve(objects.len());
        for object in objects.values() {
            let hash = field(object, "hash")?;
            let size = object["size"].as_u64().context("资源对象大小无效。")?;
            ensure!(valid_sha1(hash), "资源索引含有无效的散列。");
            if let Some(previous) = seen.insert(hash, size) {
                ensure!(previous == size, "资源索引中同一散列的长度不一致。");
                continue;
            }
            // 散列已经严格校验为 40 位 ASCII 小写十六进制，可安全取前两位作分片目录。
            let key = format!("{}/{hash}", &hash[..2]);
            self.files.push(Artifact {
                url: Url::parse(&format!("https://{RESOURCES}/{key}"))?,
                path: format!("assets/objects/{key}"),
                sha1: hash.to_owned(),
                size: Some(size),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mmc::Digest;
    use serde_json::json;

    #[test]
    fn mmc_selects_only_matching_artifacts_and_checks_the_coordinate() -> Result<()> {
        // 在内存中穿过真正的 MMC 桥，验证跨语言传递分块字节、规则顺序与 Maven 分类器。
        let mut digest = Digest::new(160)?;
        digest.update(b"a");
        digest.update(b"bc");
        let sha1 = digest.finish();
        assert_eq!(sha1, "a9993e364706816aba3e25717850c26c9cd0d89d");

        // 第二项故意没有下载信息，只有最后一条命中规则确实生效才会被排除。
        let path = "org/example/common/1.2.3/common-1.2.3-client.jar";
        let mut version = json!({
            "id": "1.21.1", "javaVersion": {"majorVersion": 21}, "mainClass": CLIENT_MAIN,
            "arguments": {"jvm": ["-cp", "${classpath}"], "game": ["--version", "${version_name}"]},
            "assetIndex": {"id":"17", "url":"https://piston-meta.mojang.com/test/index", "size":3, "sha1":sha1},
            "downloads": {"client": {"url":"https://piston-data.mojang.com/test/client", "size":3, "sha1":sha1}},
            "libraries": [
                {"name":"org.example:common:1.2.3:client", "rules":[
                    {"action":"disallow"}, {"action":"allow", "features":{"is_demo_user":false}}
                ], "downloads":{"artifact":{
                    "url":format!("https://libraries.minecraft.net/{path}"), "path":path, "size":3, "sha1":sha1
                }}},
                {"rules":[{"action":"allow"}, {"action":"disallow","features":{"is_demo_user":false}}]}
            ]
        });
        let plan = Plan::parse(&version)?;
        assert_eq!(plan.files.len(), 2);
        assert_eq!(plan.files[0].path, format!("libraries/{path}"));
        assert_eq!(plan.files[1].path, "versions/1.21.1/1.21.1.jar");

        // 主机正确也不能把本地路径指向其他组件。
        version["libraries"][0]["downloads"]["artifact"]["path"] = json!("other.jar");
        assert!(Plan::parse(&version).is_err());
        Ok(())
    }
}
