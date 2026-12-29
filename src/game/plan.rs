//! 原版安装和启动共享的依赖计划。MMC 按操作系统、架构与功能条件选择实际生效的库。

use super::{MAX_JSON, field, valid_id, valid_sha1, valid_version_id};
use crate::mmc;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::HashMap;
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
#[derive(PartialEq, Eq)]
pub(super) struct Artifact {
    pub url: Url,
    pub path: String,
    pub sha1: String,
    pub size: Option<u64>,
}

impl Artifact {
    /// URL、散列和字节数均取自官方描述，保存路径由本地规则决定。
    pub(super) fn from_json(item: &Value, path: String) -> Result<Self> {
        let url = Url::parse(field(item, "url")?)?;
        let sha1 = field(item, "sha1")?.to_ascii_lowercase();
        let size = item["size"].as_u64().context("游戏文件缺少大小。")?;
        // 资源对象的地址只能由 Plan::assets 根据已验证的散列拼出，不能由客户端或日志记录指定。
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
        ensure!(valid_version_id(id), "所选版本的标识无效。");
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

/// 从原版清单读取推荐主版本。客户端用于自动选择，服务端安装器仍精确核对。部分早期清单发布时
/// 没有 javaVersion 字段，只对仍使用旧式参数串的清单按 Mojang 的 jre-legacy 选择 Java 8。
pub fn required_java(metadata: &Value) -> Result<u32> {
    if metadata.get("javaVersion").is_none()
        && metadata.get("arguments").is_none()
        && metadata["minecraftArguments"]
            .as_str()
            .is_some_and(|args| !args.trim().is_empty())
    {
        return Ok(8);
    }
    metadata["javaVersion"]["majorVersion"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| matches!(n, 8 | 16..))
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
    // 旧清单将待解压的 JAR 放在 classifiers 下，键为已验证的路径，值为解压时要跳过的前缀。
    // 新清单直接把带分类器的 JAR 放入类路径，由 LWJGL 自行加载，二者必须严格区分。
    pub(super) natives: HashMap<String, Vec<String>>,
    pub(super) index_id: String,
}

impl Plan {
    pub fn parse(metadata: &Value) -> Result<Self> {
        let id = field(metadata, "id")?;
        let index = &metadata["assetIndex"];
        let index_id = field(index, "id")?;
        let args = &metadata["arguments"];
        required_java(metadata)?;
        // 只允许 Mojang 官方客户端的入口。旧式清单没有 JVM 参数数组，游戏参数由启动模块按模板绑定。
        let main = field(metadata, "mainClass")?;
        let valid_launch = if let Some(template) = metadata.get("minecraftArguments") {
            // 位置式会话参数只适用于三个早期入口，命令环境也按相同的边界隐藏这部分参数。
            // 两种模板混填时不能让单串分支绕过现代清单的参数校验。
            let positional = matches!(
                main,
                "net.minecraft.launchwrapper.Launch"
                    | "com.mojang.rubydung.RubyDung"
                    | "com.mojang.minecraft.RubyDung"
            );
            let first = template
                .as_str()
                .and_then(|args| args.split_ascii_whitespace().next());
            metadata.get("arguments").is_none()
                && ((main == CLIENT_MAIN && first.is_some_and(|arg| arg.starts_with("--")))
                    || (positional && first == Some("${auth_player_name}")))
        } else {
            main == CLIENT_MAIN
                && ["jvm", "game"]
                    .iter()
                    .all(|&key| args[key].as_array().is_some_and(|a| !a.is_empty()))
        };
        ensure!(
            valid_version_id(id) && valid_id(index_id) && valid_launch,
            "游戏版本清单缺少必要参数，或客户端入口不属于受支持的原版。"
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

        // 下载缓存始终只按哈希分片。历史客户端需要的逻辑文件名在启动前另行校验并映射。
        let index = Artifact::from_json(index, format!("assets/indexes/{index_id}.json"))?;
        ensure!(
            index.size.is_some_and(|size| size <= MAX_JSON),
            "资源索引过大。"
        );
        let mut files = Vec::new();
        let mut natives = HashMap::new();
        let mut seen = HashMap::<String, usize>::new();
        let platform = if cfg!(windows) {
            "windows"
        } else if cfg!(target_os = "macos") {
            "osx"
        } else {
            "linux"
        };
        for library in metadata["libraries"]
            .as_array()
            .context("缺少游戏依赖列表。")?
        {
            if !mmc::rules_allow(library) {
                continue;
            }
            // 早期清单会分别列出 Java 和原生依赖，并对二者重复声明同一份 artifact。
            // 只合并路径、来源、摘要、长度均相同的记录，保留第一次出现的位置。
            let coordinate = field(library, "name")?;
            let downloads = &library["downloads"];
            let mut add =
                |file: &Value, path: String, extract: Option<Vec<String>>| -> Result<()> {
                    let jar = Artifact::from_json(file, format!("libraries/{path}"))?;
                    ensure!(
                        file["path"] == path
                            && jar.url.host_str() == Some(LIBRARIES)
                            && jar.url.path() == format!("/{path}"),
                        "版本 {id} 的依赖库记录不符合原版规范。"
                    );
                    let key = path.to_ascii_lowercase();
                    if let Some(&position) = seen.get(&key) {
                        ensure!(
                            files[position] == jar && natives.get(&jar.path) == extract.as_ref(),
                            "版本 {id} 的同名依赖存在冲突。"
                        );
                    } else {
                        seen.insert(key, files.len());
                        if let Some(exclude) = extract {
                            natives.insert(jar.path.clone(), exclude);
                        }
                        files.push(jar);
                    }
                    Ok(())
                };
            let (path, classifier) = mmc::gradle(coordinate)?;
            if let Some(file) = downloads.get("artifact") {
                if cpu_matches(&classifier) {
                    add(file, path, None)?;
                }
            } else {
                ensure!(
                    library["natives"].is_object(),
                    "依赖 {coordinate} 缺少下载信息。"
                );
            }

            // 只选择当前系统的原生分类器。部分库只给其他系统提供原生包，例如 macOS 不需要 Windows 的语音库。
            if let Some(map) = library.get("natives") {
                let Some(target) = map
                    .as_object()
                    .context("原生库映射格式无效。")?
                    .get(platform)
                else {
                    continue;
                };
                let target = target
                    .as_str()
                    .context("原生库分类器格式无效。")?
                    .replace("${arch}", &usize::BITS.to_string());
                let (path, selected) = mmc::gradle(&format!("{coordinate}:{target}"))?;
                ensure!(target == selected, "原生库分类器与坐标不符。");
                let file = &downloads["classifiers"][&target];
                // 22w19a 等过渡快照把 Netty 的 Linux 平台包放在分类器中。
                // 它从类路径的 META-INF/native 载入自身，不能作为普通 LWJGL 包解压。
                if coordinate.starts_with("io.netty:netty-transport-native-epoll:") {
                    if cpu_matches(&selected) {
                        add(file, path, None)?;
                    }
                    continue;
                }
                let mut exclude = Vec::new();
                if let Some(prefixes) = library["extract"].get("exclude") {
                    for prefix in prefixes.as_array().context("原生库解压规则格式无效。")?
                    {
                        exclude.push(
                            prefix
                                .as_str()
                                .context("原生库排除前缀格式无效。")?
                                .to_owned(),
                        );
                    }
                }
                add(file, path, Some(exclude))?;
            }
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
        Ok(Self {
            files,
            index,
            natives,
            index_id: index_id.to_owned(),
        })
    }

    /// 每个 SHA-1 只下载一份。借用索引里的首个资源名用于展示，磁盘位置与请求仍只由摘要决定。
    pub fn assets(index: &Value) -> Result<Vec<(Artifact, &str)>> {
        let objects = index["objects"]
            .as_object()
            .filter(|m| !m.is_empty())
            .context("资源索引缺少对象列表。")?;
        let mut seen = HashMap::new();
        let mut assets = Vec::with_capacity(objects.len());
        for (name, object) in objects {
            let hash = field(object, "hash")?;
            let size = object["size"].as_u64().context("资源对象大小无效。")?;
            ensure!(valid_sha1(hash), "资源索引含有无效的散列。");
            if let Some(previous) = seen.insert(hash, size) {
                ensure!(previous == size, "资源索引中同一散列的长度不一致。");
                continue;
            }
            // 散列已经严格校验为 40 位 ASCII 小写十六进制，可安全取前两位作分片目录。
            let key = format!("{}/{hash}", &hash[..2]);
            let file = Artifact {
                url: Url::parse(&format!("https://{RESOURCES}/{key}"))?,
                path: format!("assets/objects/{key}"),
                sha1: hash.to_owned(),
                size: Some(size),
            };
            assets.push((file, name.as_str()));
        }
        Ok(assets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mmc::Digest;
    use serde_json::json;

    #[test]
    fn mmc_selects_only_matching_artifacts_and_checks_the_coordinate() -> Result<()> {
        // 在内存中验证分块摘要、MMC 规则顺序与 Maven 分类器。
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
