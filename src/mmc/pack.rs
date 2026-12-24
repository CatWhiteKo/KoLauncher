//! MultiMC / Prism 的实例组件清单。索引、整合包预览、安装和修复都以同一套 UID 规则为准。
use crate::{game, io};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{collections::HashSet, fs, path::Path};

// 短名称只供本机安装器使用。跨启动器的文件只需标准 UID，不能依赖厂商私有字段。
const LITE: &str = "com.mumfrey.liteloader";
const LOADERS: [(&str, &str); 5] = [
    ("liteloader", LITE),
    ("fabric", "net.fabricmc.fabric-loader"),
    ("quilt", "org.quiltmc.quilt-loader"),
    ("forge", "net.minecraftforge"),
    ("neoforge", "net.neoforged"),
];

/// 只接受现代 Minecraft 组件实例，避免把旧启动方式或其他游戏当作标准客户端。
pub(crate) fn check_type(config: &[u8]) -> Result<()> {
    let kind = super::instance_value(config, "InstanceType")?;
    ensure!(
        kind.as_deref().is_none_or(|v| v == "OneSix"),
        "需要 OneSix 类型的 MMC 实例。"
    );
    Ok(())
}

pub(crate) fn loader_uid(loader: &str) -> Result<&'static str> {
    LOADERS
        .iter()
        .find(|(name, _)| *name == loader)
        .map(|(_, uid)| *uid)
        .context("不支持的加载器。")
}

fn loader_name(uid: &str) -> Option<&'static str> {
    LOADERS
        .iter()
        .find(|(_, key)| *key == uid)
        .map(|(name, _)| *name)
}

/// 只记录将交给本机游戏安装器的精确版本，不把组件自带的下载地址或命令带入启动参数。
#[derive(Default, PartialEq, Eq)]
pub(crate) struct Components {
    pub mc: String,
    pub loader: String,
    pub loader_version: String,
    // 同版本 LaunchWrapper Forge 允许追加一个 LiteLoader。单独使用时它就是主加载器。
    pub extra_lite: Option<String>,
}

fn version(part: &Value) -> Result<&str> {
    // 显式锁定版本优先。仅在未锁定时采用该实例上次实际解析的版本，不能猜 latest 或推荐版。
    for field in ["version", "cachedVersion"] {
        if let Some(value) = part.get(field) {
            let id = value.as_str().context("MMC 组件版本必须是字符串。")?;
            if !id.is_empty() {
                ensure!(
                    game::valid_version_id(id)
                        && !id.contains("..")
                        && !id.eq_ignore_ascii_case("latest"),
                    "MMC 组件版本无效。"
                );
                return Ok(id);
            }
        }
    }
    bail!(
        "组件 {} 缺少精确版本，请在来源启动器中固定版本后再试。",
        part["uid"]
    )
}

fn runtime(uid: &str) -> bool {
    // 这些由游戏版本依赖解析器提供。原始条目仍留在清单内，供其他启动器读取。
    matches!(
        uid,
        "org.lwjgl"
            | "org.lwjgl3"
            | "net.minecraft.java"
            | "net.adoptium.java"
            | "com.ibm.java"
            | "com.azul.java"
    )
}

/// 与 Prism 的 Component::isEnabled 一致，必要组件和自动依赖不能通过 disabled 停用。
fn disabled(part: &Value) -> bool {
    part["disabled"] == true && part["important"] != true && part["dependencyOnly"] != true
}

pub(crate) fn parse(doc: &Value) -> Result<Components> {
    ensure!(
        doc["formatVersion"] == 1,
        "仅支持 MMC formatVersion 1 组件清单。"
    );
    let parts = doc["components"]
        .as_array()
        .context("缺少 MMC 组件列表。")?;
    let mut found = Components::default();
    let mut seen = HashSet::new();
    for part in parts {
        let uid = part["uid"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("MMC 组件缺少 UID。")?;
        ensure!(seen.insert(uid), "重复的 MMC 组件 {uid}。");
        ensure!(
            ["disabled", "important", "dependencyOnly"]
                .into_iter()
                .all(|name| part.get(name).is_none_or(Value::is_boolean)),
            "组件 {uid} 的启用状态无效。"
        );
        // 禁用条目只参与往返保存。启用但不认识的组件不能静默跳过，以免按原版误开模组存档。
        if disabled(part) {
            continue;
        }
        if uid == "net.minecraft" {
            found.mc = version(part)?.to_owned();
        } else if uid == LITE {
            // 先独立记录，组件排列不决定 Forge 和 LiteLoader 的安装顺序。
            found.extra_lite = Some(version(part)?.to_owned());
        } else if let Some(name) = loader_name(uid) {
            ensure!(
                found.loader.is_empty(),
                "存在多个启用的模组加载器，请在来源实例中仅启用一个。"
            );
            let number = version(part)?;
            ensure!(!number.contains(' '), "加载器版本无效。");
            found.loader = name.to_owned();
            found.loader_version = number.to_owned();
        } else if uid != "net.fabricmc.intermediary" && !runtime(uid) {
            bail!("暂不支持启用的 MMC 组件 {uid}，无法按原配置启动。");
        }
    }
    ensure!(!found.mc.is_empty(), "缺少启用的 Minecraft 组件。");
    if let Some(lite) = found.extra_lite.take() {
        ensure!(
            game::liteloader::supported(&found.mc, &lite),
            "暂未核实 Minecraft {} 的 LiteLoader {lite} 构建，无法安装。",
            found.mc
        );
        if found.loader.is_empty() {
            found.loader = "liteloader".into();
            found.loader_version = lite;
        } else {
            // 只能与同代的 Forge 共用 LaunchWrapper。现代加载器使用完全不同的入口。
            ensure!(
                found.loader == "forge" && !game::installer_needs_java(&found.mc, "forge"),
                "LiteLoader 只能单独使用或与同版本的 LaunchWrapper Forge 联用。"
            );
            found.extra_lite = Some(lite);
        }
    }
    // Fabric 与 Quilt 按游戏版本安装映射。固定到其他版本时不得静默改成当前版本。
    if matches!(found.loader.as_str(), "fabric" | "quilt")
        && let Some(mapping) = parts
            .iter()
            .find(|part| part["uid"] == "net.fabricmc.intermediary" && !disabled(part))
        && let Some(id) = mapping["version"].as_str().filter(|s| !s.is_empty())
    {
        ensure!(id == found.mc, "Intermediary 映射与 Minecraft 版本不一致。");
    }
    Ok(found)
}

/// 交换实例时固定已解析的游戏和加载器版本。剔除本机历史标记，保留标准缓存和其他启动器扩展。
pub(crate) fn portable(doc: &mut Value) -> Result<Components> {
    let components = parse(doc)?;
    for part in doc["components"]
        .as_array_mut()
        .context("实例组件列表无效。")?
    {
        let inactive = disabled(part);
        let fields = part.as_object_mut().context("组件字段无效。")?;
        fields.remove("koLoader");
        if inactive {
            continue;
        }
        // 必需组件的无效停用位可能被其他启动器误读，导出时统一为实际状态。
        if fields.get("disabled").is_some_and(|v| v == true) {
            fields.remove("disabled");
        }
        if part["uid"] == "net.minecraft" {
            part["version"] = Value::String(components.mc.clone());
        } else if part["uid"] == LITE
            && let Some(lite) = &components.extra_lite
        {
            part["version"] = Value::String(lite.clone());
        } else if part["uid"].as_str().and_then(loader_name).is_some() {
            part["version"] = Value::String(components.loader_version.clone());
        }
    }
    Ok(components)
}

/// 用户主动修改版本或第一次加装加载器时，只替换受影响的组件。外部扩展、禁用项和顺序尽量原样保留。
pub(crate) fn update(mut doc: Value, generated: &Value) -> Result<Value> {
    let old = parse(&doc)?;
    let mut next = parse(generated)?;
    let mc_changed = old.mc != next.mc;
    // 仅升级同一游戏的 Forge 时保留原先同时启用的 LiteLoader，切到其他架构后移除。
    if !mc_changed && next.loader == "forge" && next.extra_lite.is_none() {
        next.extra_lite = old.extra_lite;
    }
    let parts = doc["components"]
        .as_array_mut()
        .context("实例组件列表无效。")?;
    parts.retain(|part| {
        let uid = part["uid"].as_str().unwrap_or_default();
        if disabled(part) {
            return true;
        }
        if let Some(loader) = loader_name(uid) {
            return loader == next.loader || (uid == LITE && next.extra_lite.is_some());
        }
        // 新版本需要重新解析 Java、LWJGL 和映射依赖，不能继续给其他启动器提供旧游戏的缓存。
        if uid == "net.fabricmc.intermediary" {
            return !mc_changed && matches!(next.loader.as_str(), "fabric" | "quilt");
        }
        !mc_changed || !runtime(uid)
    });
    for new in generated["components"]
        .as_array()
        .context("新组件列表无效。")?
    {
        if let Some(old) = parts.iter_mut().find(|p| p["uid"] == new["uid"]) {
            let changed = old["version"] != new["version"] || mc_changed;
            let fields = old.as_object_mut().context("组件字段无效。")?;
            if changed {
                // 只清除上游派生出的版本缓存，不动无关的扩展字段。
                for field in [
                    "cachedVersion",
                    "cachedName",
                    "cachedRequires",
                    "cachedConflicts",
                    "cachedVolatile",
                ] {
                    fields.remove(field);
                }
            }
            fields.remove("disabled");
            fields.remove("koLoader");
            fields.insert("version".into(), new["version"].clone());
        } else {
            parts.push(new.clone());
        }
    }
    ensure!(parse(&doc)? == next, "切换后的组件版本与安装结果不符。");
    Ok(doc)
}

/// MultiMC 与 Prism 新建游戏目录使用不同拼写。仅允许普通目录，两个同时存在时不能猜测哪份存档有效。
pub(crate) fn game_folder(instance: &Path) -> Result<&'static str> {
    // 缺失的游戏目录也可能已被休眠。拦住安装器、存档复制等操作，避免创建第二套游戏目录。
    ensure!(
        !crate::library::hibernate::present(instance),
        "实例已休眠，请先唤醒再操作。"
    );
    let mut selected = None;
    for name in [".minecraft", "minecraft"] {
        match fs::symlink_metadata(instance.join(name)) {
            Ok(meta) => {
                ensure!(
                    meta.is_dir() && io::regular(&meta),
                    "游戏目录 {name} 类型异常或含链接。"
                );
                ensure!(
                    selected.is_none(),
                    "实例同时存在 minecraft 与 .minecraft，请先核对要使用的游戏目录。"
                );
                selected = Some(name);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error).context("无法检查实例游戏目录。"),
        }
    }
    // 尚未启动的空实例可以没有游戏目录。新建和修复都沿用本机的标准目录名。
    Ok(selected.unwrap_or(".minecraft"))
}

/// 自定义补丁按文件名绑定 UID。只有确定停用且不会被加载器自动引入的补丁才可忽略。
/// 另外允许与上游标准 Intermediary 完全等价的描述，实际下载仍由本机加载器验证。
pub(crate) fn check_patch(
    doc: &Value,
    file: &str,
    read: impl FnOnce() -> Result<Vec<u8>>,
) -> Result<()> {
    let Some((uid, ext)) = file.rsplit_once('.') else {
        return Ok(());
    };
    if !ext.eq_ignore_ascii_case("json") {
        return Ok(());
    }
    let parts = doc["components"].as_array().context("补丁缺少组件清单。")?;
    let mappings = "net.fabricmc.intermediary";
    if uid != mappings
        && !runtime(uid)
        && parts
            .iter()
            .any(|part| part["uid"] == uid && disabled(part))
    {
        return Ok(());
    }
    if uid == mappings {
        let selected = parse(doc)?;
        let patch: Value = serde_json::from_slice(&read()?).context("映射补丁不是有效的 JSON。")?;
        // 除了显示信息，逐字段核对依赖、仓库和坐标。额外的主类、参数和下载地址都不能混入。
        let allowed = patch.as_object().is_some_and(|obj| {
            obj.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "uid"
                        | "version"
                        | "formatVersion"
                        | "libraries"
                        | "requires"
                        | "name"
                        | "order"
                        | "releaseTime"
                        | "type"
                        | "volatile"
                )
            })
        });
        let dependency = serde_json::json!([{"uid":"net.minecraft","equals":selected.mc}]);
        let libraries = serde_json::json!([{
            "name":format!("net.fabricmc:intermediary:{}",selected.mc),
            "url":"https://maven.fabricmc.net"
        }]);
        if matches!(selected.loader.as_str(), "fabric" | "quilt")
            && allowed
            && patch["formatVersion"] == 1
            && patch["uid"] == mappings
            && patch["version"] == selected.mc
            && patch["requires"] == dependency
            && patch["libraries"] == libraries
        {
            return Ok(());
        }
    }
    bail!("暂不支持自定义 MMC 补丁 {file}，无法按原配置启动。")
}

/// 同名自定义组件优先于官方入口。导入、启动与修复都要重新检查，避免按原版误开存档。
pub(crate) fn check_patches(instance: &Path, doc: &Value) -> Result<()> {
    let path = instance.join("patches");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
        Ok(m) => ensure!(io::regular(&m) && m.is_dir(), "实例补丁目录无效。"),
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let file = entry.file_name();
        let name = file.to_str().context("补丁文件名无效。")?;
        check_patch(doc, name, || io::read_limited(&entry.path(), 256 * 1024))?;
    }
    Ok(())
}

#[test]
fn mmc_liteloader_follows_the_exact_game_and_companion() -> Result<()> {
    use serde_json::json;
    // 刻意把 LiteLoader 放在主组件前面，确认独立、联用和冲突三种状态都根据 UID 判断。
    let mut doc = json!({"formatVersion":1,"components":[
        {"uid":LITE, "cachedVersion":"1.12.2-SNAPSHOT"},
        {"uid":"net.minecraft","version":"1.12.2","important":true,"disabled":true},
        {"uid":"net.minecraftforge","version":"14.23.5.2860","disabled":true}
    ]});
    let single = portable(&mut doc)?;
    assert_eq!(single.loader, "liteloader");
    assert_eq!(doc["components"][0]["version"], "1.12.2-SNAPSHOT");
    doc["components"][2]["disabled"] = Value::Bool(false);
    let pair = portable(&mut doc)?;
    assert_eq!(pair.loader, "forge");
    assert_eq!(pair.extra_lite.as_deref(), Some("1.12.2-SNAPSHOT"));
    assert_eq!(doc["components"][2]["version"], "14.23.5.2860");
    doc["components"][2]["uid"] = json!("net.fabricmc.fabric-loader");
    assert!(parse(&doc).is_err());
    doc["components"][2]["disabled"] = Value::Bool(true);
    doc["components"][1]["version"] = json!("1.12.1");
    assert!(parse(&doc).is_err());
    Ok(())
}
