//! 只读启动器已经安装的 Java 客户端。不启动虚拟机、不下载资源，也不向磁盘解包游戏材质。
use super::{CharacterScene, ColorImage, Location, geometry, mesh::Quad};
use crate::{
    game, io,
    job::{Job, Task},
    library::Library,
    packs,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    io::{BufReader, Read},
    path::Path,
    sync::Arc,
};
use zip::ZipArchive;

// 悬挂灯要用具有灯体和挂链的方块模型。静态港口只选原版罗盘的一帧，不模拟玩家的存档方位。
const MODELS: [(Location, &str); 6] = [
    (Location::Snow, "block/lantern_hanging"),
    (Location::Mesa, "item/diamond_pickaxe"),
    (Location::Blossom, "item/cherry_sapling"),
    (Location::Rift, "item/diamond_sword"),
    (Location::Harbor, "item/compass_19"),
    (Location::Stars, "item/nether_star"),
];

/// 仅保存原版网格、第三人称比例和单帧颜色。手臂和光照在换装后重新变换，不需要重新打开 JAR。
#[derive(PartialEq)]
pub(super) struct Item {
    pub faces: Vec<Quad>,
    pub material: ColorImage,
    pub scale: f32,
}

// 读取任务交付新资源时，换景中的旧道具仍要用原来的网格和材质完成收手。
type Items = HashMap<Location, Arc<Item>>;
type Client = ZipArchive<BufReader<fs::File>>;

/// 每个成员都有独立的读取上限；不解压到本地路径，也不跟随资源包重定向。
fn member(client: &mut Client, name: &str) -> Result<Vec<u8>> {
    const LIMIT: u64 = 64 * 1024;
    let mut bytes = Vec::new();
    let entry = client
        .by_name(name)
        .with_context(|| format!("缺少原版资源 {name}。"))?;
    ensure!(entry.size() <= LIMIT, "原版物品资源过大。");
    entry.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "原版物品资源读取超限。");
    Ok(bytes)
}

/// 仅从 minecraft 命名空间读取方块或物品资源。名称只作为 ZIP 内索引，绝不当作可执行路径。
fn resource(name: &str) -> Result<&str> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    ensure!(
        (name.starts_with("item/") || name.starts_with("block/"))
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_/".contains(&byte)),
        "物品资源名无效。"
    );
    Ok(name)
}

fn model(client: &mut Client, name: &str) -> Result<Value> {
    let path = format!("assets/minecraft/models/{}.json", resource(name)?);
    Ok(serde_json::from_slice(&member(client, &path)?)?)
}

fn item(client: &mut Client, name: &str) -> Result<Item> {
    // 子模型给出材质名，父模型给出渲染方法。樱花树苗使用方块材质，不能从物品名拼接 PNG 路径。
    let mut definition = model(client, name)?;
    let hanging = name == "block/lantern_hanging";
    let layer = if hanging { "lantern" } else { "layer0" };
    let texture = definition["textures"][layer]
        .as_str()
        .context("缺少物品材质。")?;
    let path = format!("assets/minecraft/textures/{}.png", resource(texture)?);
    let pixels = io::decode_image(&member(client, &path)?, true)?.into_rgba8();
    // 静态场景取动画竖条的首帧。限制实际尺寸，同时限制轮廓建模的顶点数量。
    ensure!(
        pixels.width() == 16 && pixels.height().is_multiple_of(16),
        "原版物品材质尺寸异常。"
    );
    let material = ColorImage::from_rgba_unmultiplied([16, 16], &pixels.as_raw()[..16 * 16 * 4]);
    let mut size = None;
    for _ in 0..4 {
        // 挂灯保持铅垂，按手提灯而非手中缩小的建筑方块展示。几何和每个面均由方块模板决定。
        if hanging && let Some(elements) = definition.get_mut("elements") {
            let faces = geometry::hanging(elements.take())?;
            ensure!(!faces.is_empty(), "悬挂提灯缺少可绘制的面。");
            return Ok(Item {
                faces,
                material,
                scale: 0.72,
            });
        }
        // 优先继承最近一级的第三人称大小，防止 handheld 的握持比例被 generated 覆盖。
        if size.is_none()
            && let Some(scale) = definition.pointer("/display/thirdperson_righthand/scale")
        {
            let [width, height, depth]: [f32; 3] = serde_json::from_value(scale.clone())?;
            ensure!(
                width == height && height == depth && (0.1..=1.).contains(&width),
                "手持物比例异常。"
            );
            size = Some(width);
        }
        let parent = definition["parent"]
            .as_str()
            .context("原版物品缺少模型父级。")?;
        if !hanging && parent.strip_prefix("minecraft:").unwrap_or(parent) == "builtin/generated" {
            let faces = geometry::generated(&pixels);
            ensure!(!faces.is_empty(), "手持物没有实体轮廓。");
            return Ok(Item {
                faces,
                material,
                scale: size.context("缺少第三人称比例。")?,
            });
        }
        // 只沿一条短父链解析，循环引用和未知模型均停止，不猜测另一种物品作为替代。
        definition = model(client, parent)?;
    }
    anyhow::bail!("原版物品的模型继承层数异常。")
}

fn read_client(root: &Path, version: &str, items: &mut Items, job: &Job) -> Result<()> {
    let base = format!("versions/{version}/{version}");
    let file = game::checked_path(root, &format!("{base}.jar"), false)?;
    let metadata = game::checked_path(root, &format!("{base}.json"), false)?;
    if !file.try_exists()? || !metadata.try_exists()? {
        return Ok(());
    }
    // 与游戏启动复用同一份客户端长度和摘要校验。跳过只下载了清单、尚未准备客户端的版本。
    let document = io::read_json(&metadata)?;
    ensure!(document["id"] == version, "游戏版本元数据不匹配。");
    let client = &document["downloads"]["client"];
    let size = client["size"].as_u64().context("缺少原版客户端长度。")?;
    let hash = client["sha1"].as_str().context("缺少原版客户端摘要。")?;
    ensure!(
        game::matches_file(&file, size, hash, job)?,
        "原版客户端校验失败。"
    );
    let mut archive = ZipArchive::new(BufReader::new(packs::open_local(&file)?))?;
    let manifest: Value = serde_json::from_slice(&member(&mut archive, "version.json")?)?;
    ensure!(manifest["id"] == version, "客户端内置版本号不符。");
    // 一次打开集中读取。某个版本缺少个别物品时，其余模型仍可使用。
    for (place, name) in MODELS {
        job.check()?;
        if !items.contains_key(&place) {
            match item(&mut archive, name) {
                Ok(value) => {
                    items.insert(place, Arc::new(value));
                }
                Err(error) => eprintln!("无法读取 {version} 原版模型 {name}，{error:#}"),
            }
        }
    }
    Ok(())
}

fn collect(root: &Path, preferred: Option<&str>, job: &Job) -> Result<Items> {
    let mut items = Items::new();
    let folder = game::checked_path(root, "versions", true)?;
    if !folder.try_exists()? {
        return Ok(items);
    }
    // 只检查受管客户端目录。优先使用打开角色页时所选实例的版本，缺少的模型才从其他本机版本补齐。
    let mut versions = Vec::new();
    for entry in fs::read_dir(folder)? {
        job.check()?;
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && let Ok(version) = entry.file_name().into_string()
            && game::valid_version_id(&version)
        {
            versions.push(version);
        }
    }
    versions.sort_unstable_by(|first, second| {
        let priority = |value: &String| preferred == Some(value.as_str());
        priority(second)
            .cmp(&priority(first))
            .then_with(|| second.cmp(first))
    });
    for version in versions {
        job.check()?;
        if let Err(error) = read_client(root, &version, &mut items, job) {
            job.check()?;
            eprintln!("跳过无法读取的本机客户端 {version}，{error:#}");
        }
        if items.len() == MODELS.len() {
            break;
        }
    }
    Ok(items)
}

/// 目录刷新或延迟安装完成后再读盘。普通重绘、调大小、换装和切景只访问内存。
#[derive(Default)]
pub(super) struct Inventory {
    revision: Option<u64>,
    task: Option<Task<Items>>,
    items: Items,
}

impl Inventory {
    pub(super) fn invalidate(&mut self) {
        if self.items.len() < MODELS.len() {
            self.revision = None;
        }
    }

    pub(super) fn update(
        &mut self,
        ctx: &egui::Context,
        library: &Library,
        current: &str,
        scene: CharacterScene,
    ) -> bool {
        let CharacterScene::BuiltIn(place) = scene else {
            return false;
        };
        if !MODELS.iter().any(|(target, _)| *target == place) {
            return false;
        }
        let revision = library.icon_revision();
        if self.revision != Some(revision) {
            let root = library.root.clone();
            let preferred = library
                .instance(current)
                .map(|instance| instance.version.clone());
            self.revision = Some(revision);
            self.task = Some(Task::start(ctx, "读取原版手持物", move |job| {
                collect(&root, preferred.as_deref(), job)
            }));
        }
        // 后台任务只交付一次；错误不阻塞启动，空结果也缓存到下次刷新，绝不回退到界面图标。
        let Some(result) = Task::take(&mut self.task) else {
            return false;
        };
        match result {
            Ok(items) => {
                // 只在当前道具确实发生变化时调整握姿和光照。F5 重扫到同一份网格时不重播换景。
                let redraw = self.items.get(&place) != items.get(&place);
                self.items = items;
                redraw
            }
            Err(error) => {
                eprintln!("读取原版手持物失败，{error:#}");
                false
            }
        }
    }

    pub(super) fn get(&self, scene: CharacterScene) -> Option<Arc<Item>> {
        let CharacterScene::BuiltIn(place) = scene else {
            return None;
        };
        self.items.get(&place).cloned()
    }
}
