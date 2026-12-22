//! 实例图标。个人选择、共享 PNG 与项目缩略图互相独立，不改写 MMC 配置或原图。
use super::*;
use std::sync::{Arc, Mutex};

const PERSONAL: &str = "ko-icon";
const PACK_ICON: &str = "ko-pack-icon";
const ICON_LIMIT: u64 = 4 * 1024 * 1024;
const SIDE: u32 = 128;

/// 长方形图片等比缩放并居中，空余位置保持透明，避免人物或文字被横向拉伸。
fn square(image: image::DynamicImage) -> image::RgbaImage {
    let small = image.thumbnail(SIDE, SIDE).into_rgba8();
    if small.dimensions() == (SIDE, SIDE) {
        return small;
    }
    let mut canvas = image::RgbaImage::new(SIDE, SIDE);
    let x = (SIDE - small.width()) / 2;
    let y = (SIDE - small.height()) / 2;
    image::imageops::overlay(&mut canvas, &small, x.into(), y.into());
    canvas
}

fn pixels(image: &image::RgbaImage) -> ColorImage {
    ColorImage::from_rgba_unmultiplied([SIDE as usize; 2], image.as_raw())
}

fn decode(bytes: &[u8]) -> Result<ColorImage> {
    Ok(pixels(&square(io::decode_image(bytes, true)?)))
}

/// 先完整解码，再将处理过的小图原子写入原实例。恢复默认只清空专属副本。
fn save_icon(item: &Instance, path: Option<&Path>, job: &Job) -> Result<Option<ColorImage>> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    let picture = if let Some(path) = path {
        let input = io::read_limited(path, MAX_BYTES).context("请选择不超过 32 MiB 的图标。")?;
        let image = square(
            io::decode_image(&input, false)
                .context("请选择宽高均不超过 4096 像素的 PNG、JPEG、WebP 或 GIF 图片。")?,
        );
        image.write_to(&mut bytes, image::ImageFormat::Png)?;
        Some(pixels(&image))
    } else {
        None
    };
    // 核对目录身份，防止选图期间实例被移动或被同名目录替换。
    let _guard = item.cover_guard()?;
    job.commit()?;
    io::write_atomic(&item.path.join(PERSONAL), bytes.get_ref()).context("无法保存实例图标。")?;
    Ok(picture)
}

/// 单个文件损坏只跳过当前候选，其他本地图标仍然可用。
fn local_file(path: &Path) -> Option<ColorImage> {
    if !path.is_file() {
        return None;
    }
    match io::read_limited(path, ICON_LIMIT).and_then(|data| decode(&data)) {
        Ok(icon) => Some(icon),
        Err(error) => {
            eprintln!("读取图标 {} 失败，{error:#}", path.display());
            None
        }
    }
}

/// 共享图标按稳定 UUID、MMC 图标键、实例目录名依次匹配。
fn shared(item: &Instance, dir: &Path) -> Result<Option<ColorImage>> {
    if !dir.is_dir() {
        return Ok(None);
    }
    packs::check_local(dir)?;
    let config = io::read_limited(&item.path.join("instance.cfg"), 256 * 1024)?;
    let key = crate::mmc::instance_value(&config, "iconKey")?;
    let leaf = item.path.file_name().and_then(|s| s.to_str());
    for name in [Some(item.uuid.as_str()), key.as_deref(), leaf]
        .into_iter()
        .flatten()
    {
        // 外部配置中的图标键只能指向图标库下的单个文件。
        if !name.is_empty()
            && !name.contains(['/', '\\'])
            && let Ok(path) = game::checked_path(dir, &format!("{name}.png"), false)
            && let Some(image) = local_file(&path)
        {
            return Ok(Some(image));
        }
    }
    Ok(None)
}

/// 自动图标只认本实例的来源摘要。封面缓存中类型为 1 的图片才是项目图标。
fn project_icon(item: &Instance, job: &Job) -> Result<Option<ColorImage>> {
    let record = item.path.join("modpack.json");
    let manifest = {
        let _guard = item.cover_guard()?;
        if !record.try_exists()? {
            return Ok(None);
        }
        io::read_limited(&record, 64 * 1024)?
    };
    let hash = Sha256::digest(&manifest);
    let cache = item.path.join(PACK_ICON);
    for path in [&cache, &item.path.join(CACHE)] {
        // 项目图标的下载上限小于封面；大幅图库照片不读入内存。
        if let Ok(data) = io::read_limited(path, ICON_LIMIT)
            && data.starts_with(&hash)
            && data.get(32) == Some(&1)
            && let Ok(image) = decode(&data[33..])
        {
            return Ok(Some(image));
        }
    }
    // 只提交平台与已登记的项目编号，绝不按实例名称搜索或使用清单自带网址。
    let source: Value = serde_json::from_slice(&manifest)?;
    let Some(bytes) = packs::description::pack_icon(
        source["source"].as_str().context("缺少整合包来源。")?,
        source["project"].as_str().context("缺少整合包编号。")?,
        job,
    )?
    else {
        return Ok(None);
    };
    let image = decode(&bytes)?;
    // 网络等待期间不锁住目录，回来后复核身份与来源；缓存写入失败仍能使用本次图片。
    job.check()?;
    let _guard = item.cover_guard()?;
    ensure!(
        io::read_limited(&record, 64 * 1024)? == manifest,
        "整合包来源已变化。"
    );
    let mut data = hash.to_vec();
    data.push(1);
    data.extend_from_slice(&bytes);
    if let Err(error) = io::write_atomic(&cache, &data) {
        eprintln!("无法缓存整合包图标，{error:#}");
    }
    Ok(Some(image))
}

fn read_icon(item: &Instance, dir: &Path, job: &Job) -> Result<(Option<ColorImage>, bool)> {
    {
        let _guard = item.cover_guard()?;
        // 零字节代表用户已恢复自动选择。图标库尚未创建时同样读取实例自己的图片。
        let custom = item.path.join(PERSONAL);
        if custom.metadata().is_ok_and(|meta| meta.len() > 0)
            && let Some(icon) = local_file(&custom)
        {
            return Ok((Some(icon), true));
        }
        match shared(item, dir) {
            Ok(Some(icon)) => return Ok((Some(icon), false)),
            Err(error) => eprintln!("读取共享图标失败，{error:#}"),
            Ok(None) => (),
        }
        if let Some(icon) = local_file(&item.path.join("icon.png")) {
            return Ok((Some(icon), false));
        }
    }
    Ok((project_icon(item, job)?, false))
}

#[derive(Default)]
struct Icon {
    source: Option<Id>,
    loading: Option<Task<(Option<ColorImage>, bool)>>,
    texture: Option<TextureHandle>,
    custom: bool,
}

// 菜单、列表和拖动预览共享同一份状态。只在后台读取文件，界面线程只上传小图。
fn state(ctx: &Context, item: &Instance) -> Arc<Mutex<Icon>> {
    let id = Id::new(("instance-icon", &item.uuid));
    ctx.data_mut(|data| data.get_temp_mut_or_default::<Arc<Mutex<Icon>>>(id).clone())
}

pub(in crate::app) fn custom_icon(ctx: &Context, item: &Instance) -> bool {
    state(ctx, item).lock().expect("实例图标锁异常").custom
}

fn upload(ctx: &Context, image: ColorImage) -> TextureHandle {
    ctx.load_texture("实例图标", image, TextureOptions::LINEAR)
}

pub(super) fn publish(ctx: &Context, item: &Instance, image: Option<ColorImage>) {
    let state = state(ctx, item);
    let mut icon = state.lock().expect("实例图标锁异常");
    // 旧的自动读取结果不得覆盖新选择。还原时仅让目标行重新匹配默认来源。
    icon.loading = None;
    icon.custom = image.is_some();
    icon.texture = image.map(|image| upload(ctx, image));
    if !icon.custom {
        icon.source = None;
    }
    ctx.request_repaint();
}

pub(in crate::app) fn instance_icon(
    ui: &Ui,
    lib: &Library,
    item: &Instance,
) -> Option<TextureHandle> {
    let dir = if lib.folders().icons.as_os_str().is_empty() {
        lib.root.join("icons")
    } else {
        lib.folders().icons.clone()
    };
    let source = Id::new((&dir, &item.path, lib.icon_revision()));
    let state = state(ui.ctx(), item);
    let mut icon = state.lock().expect("实例图标锁异常");
    if icon.source != Some(source) {
        // 同一窗口最多并行读取四张图。上下滚动时不为每个经过的整合包无限创建联网线程。
        // 上下文保留一个引用，每个在途任务再持有一个，任务完成后由 Task 自动唤醒下一帧。
        let permit = ui.ctx().data_mut(|data| {
            let pool = data.get_temp_mut_or_default::<Arc<()>>(Id::new("instance-icon-jobs"));
            (Arc::strong_count(pool) <= 4).then(|| pool.clone())
        });
        if let Some(permit) = permit {
            // 同一 UUID 刷新时保留当前图标，等新图片就绪再替换，避免闪回加载器图标。
            let item = item.clone();
            icon.source = Some(source);
            icon.loading = Some(Task::start(ui.ctx(), "加载实例图标", move |job| {
                let _permit = permit;
                read_icon(&item, &dir, job)
            }));
        }
    }
    if let Some(result) = Task::take(&mut icon.loading) {
        match result {
            Ok((image, custom)) => {
                icon.custom = custom;
                icon.texture = image.map(|image| upload(ui.ctx(), image));
            }
            Err(error) => {
                icon.custom = false;
                icon.texture = None;
                eprintln!("读取实例图标失败，{error:#}");
            }
        }
    }
    icon.texture.clone()
}

impl Covers {
    pub(in crate::app) fn change_icon(&mut self, ctx: &Context, item: &Instance, reset: bool) {
        if self.busy() {
            return;
        }
        // 取消选择不产生任何写入；恢复操作仅在菜单确认有个人图标时提供。
        let path = if reset {
            None
        } else {
            let Some(file) = rfd::FileDialog::new()
                .set_title(tr("选择实例图标"))
                .add_filter(tr("图片"), EXTENSIONS)
                .pick_file()
            else {
                return;
            };
            Some(file)
        };
        self.saving_icon = true;
        self.target = Some(item.clone());
        let item = item.clone();
        self.saving = Some(Task::start(ctx, tr("更换实例图标"), move |job| {
            save_icon(&item, path.as_deref(), job).map(Saved::Icon)
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_icon_restores_cached_project_without_shared_folder() -> Result<()> {
        // 独立实例库模拟项目图片已缓存、图标目录尚未创建的情况，全程不访问网络。
        let root = tempfile::tempdir()?;
        let dir = root.path().join("instances").join("图标测试");
        std::fs::create_dir_all(dir.join(".minecraft"))?;
        io::write_json(&dir.join("version.json"), &json!({"id":"1.21.1"}))?;
        library::stage_instance(&dir, "图标测试", "1.21.1")?;
        let mut lib = Library::open(root.path().to_owned())?;
        lib.scan()?;
        let item = lib.instance("图标测试").unwrap();
        let icons = root.path().join("icons");
        let ctx = Context::default();
        let job = || Job::new(&ctx, "测试图标");
        let record = br#"{"source":"local","project":"example"}"#;
        io::write_atomic(&dir.join("modpack.json"), record)?;
        let file = root.path().join("image.png");
        image::RgbaImage::from_pixel(16, 16, image::Rgba([255, 0, 0, 255])).save(&file)?;
        let mut cache = Sha256::digest(record).to_vec();
        cache.push(1);
        cache.extend(std::fs::read(&file)?);
        io::write_atomic(&dir.join(CACHE), &cache)?;
        let read = || read_icon(item, &icons, &job());
        assert_eq!(read()?.0.unwrap()[(64, 64)], Color32::RED);

        // 长图居中且不被拉伸；选图失败和源文件变化都不能破坏此前保存的副本。
        image::RgbaImage::from_pixel(32, 16, image::Rgba([0, 0, 255, 255])).save(&file)?;
        save_icon(item, Some(&file), &job())?;
        io::write_atomic(&file, b"bad image")?;
        assert!(save_icon(item, Some(&file), &job()).is_err());
        let (picture, custom) = read()?;
        let picture = picture.unwrap();
        assert!(custom);
        assert_eq!(picture[(64, 64)], Color32::BLUE);
        assert_eq!(picture[(64, 0)], Color32::TRANSPARENT);
        save_icon(item, None, &job())?;
        let (picture, custom) = read()?;
        assert!(!custom);
        assert_eq!(picture.unwrap()[(64, 64)], Color32::RED);
        Ok(())
    }
}
