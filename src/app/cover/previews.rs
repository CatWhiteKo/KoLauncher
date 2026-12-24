//! 从命令面板直接进入实例设置时只读本机封面。没有可用照片时由调用方绘制默认背景，不触发联网或写入。
use super::*;
use std::sync::{Arc, OnceLock};

/// 仅在主界面还没有对应的大图时，为设置页横幅等比缩小本地封面。小图不放大、不拉伸。
fn thumbnail(data: &[u8]) -> Result<ColorImage> {
    let source = io::decode_image(data, false)?;
    let image = if source.width() > 768 || source.height() > 432 {
        source.resize(768, 432, image::imageops::FilterType::Triangle)
    } else {
        source
    };
    // 仅将缩小后的像素交给纹理管理器，原图随本次解码释放。
    Ok(ColorImage::from_rgba_unmultiplied(
        [image.width() as usize, image.height() as usize],
        &image.into_rgba8(),
    ))
}

/// 探测文件时也不跟随链接，避免仅因打开设置就访问指向远程位置的重解析点。
fn present(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) => Ok(meta.is_file() && io::regular(&meta) && meta.len() > 0),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// 仅从受保护的实例目录选图，绝不调用带网络回退的主封面或项目图标加载器。
fn read(item: &Instance) -> Result<Option<ColorImage>> {
    let mut guard = item.cover_guard()?;
    let custom = item.path.join(CUSTOM);
    // 恢复自动封面会留下空文件。损坏的个人副本也允许回退到有效的画廊缓存。
    if present(&custom)? {
        match io::read_limited(&custom, MAX_BYTES) {
            Ok(data) => {
                // 解码期间释放目录句柄，避免生成预览时阻止用户移动或回收实例。
                drop(guard);
                match thumbnail(&data) {
                    Ok(image) => return Ok(Some(image)),
                    Err(error) => eprintln!("无法解码自定义封面缩略图，{error:#}"),
                }
                // 回退前重新确认目录仍属于当前实例。
                guard = item.cover_guard()?;
            }
            Err(error) => eprintln!("无法读取自定义封面，{error:#}"),
        }
    }

    // 缓存缺失时无需读取清单。校验通过后仍要过滤徽标，避免将它解码为背景。
    let cache = item.path.join(CACHE);
    let manifest = item.path.join("modpack.json");
    if !present(&cache)? || !present(&manifest)? {
        return Ok(None);
    }
    let hash = Sha256::digest(io::read_limited(&manifest, 64 * 1024)?);
    cached(&cache, &hash, |data, origin| {
        drop(guard);
        (origin == Origin::Gallery)
            .then(|| thumbnail(data))
            .transpose()
    })
}

#[derive(Clone)]
struct Preview {
    item: Instance,
    // 未赋值表示正在读取，已赋值的 None 表示本次没有可用图片，避免逐帧重试。
    texture: Arc<OnceLock<Option<TextureHandle>>>,
}

#[derive(Clone, Default)]
struct Previews {
    // 设置页同一时间只需一张图。在后台任务运行时保留配额，避免快速切换造成多个解码任务。
    current: Option<Preview>,
    permits: Arc<()>,
}

/// 仅在访问短暂的内存状态时持有 egui 上下文锁，读盘、解码、上传均在锁外进行。
fn with_cache<T>(ctx: &Context, f: impl FnOnce(&mut Previews) -> T) -> T {
    ctx.data_mut(|data| f(data.get_temp_mut_or_default(Id::new("instance-previews"))))
}

/// 刷新时保留在途任务的配额。旧任务只持有原槽位的弱引用，不能覆盖新结果。
pub(in crate::app) fn refresh_previews(ctx: &Context) {
    with_cache(ctx, |cache| cache.current = None);
    ctx.request_repaint();
}

/// 仅在当前目标的文件被更新时释放旧图，写入完成后允许重新取景。
pub(super) fn invalidate(ctx: &Context, item: &Instance) {
    with_cache(ctx, |cache| {
        if cache
            .current
            .as_ref()
            .is_some_and(|p| p.item.same_directory(item))
        {
            cache.current = None;
        }
    });
    ctx.request_repaint();
}

/// 后台读取尚未经过主页的实例，目录身份包含 UUID、路径和文件编号，避免同名替换后串图。
pub(super) fn instance_preview(ui: &Ui, item: &Instance) -> Option<TextureHandle> {
    let ctx = ui.ctx();
    let (texture, permit) = with_cache(ctx, |cache| {
        if let Some(entry) = &cache.current
            && entry.item.same_directory(item)
        {
            return Some((entry.texture.clone(), None));
        }
        // 切走即丢弃旧槽位。旧任务退出时会请求重绘，届时再开始读取当前目标。
        cache.current = None;
        if Arc::strong_count(&cache.permits) > 1 {
            return None;
        }
        let texture = Arc::new(OnceLock::new());
        cache.current = Some(Preview {
            item: item.clone(),
            texture: texture.clone(),
        });
        Some((texture, Some(cache.permits.clone())))
    })?;

    // 只在首次分配槽位时启动后台线程，避免创建线程时占用界面状态锁。
    if let Some(permit) = permit {
        let slot = Arc::downgrade(&texture);
        let ctx = ctx.clone();
        let item = item.clone();
        std::thread::spawn(move || {
            let image = read(&item).unwrap_or_else(|error| {
                eprintln!("读取实例封面缩略图失败，{error:#}");
                None
            });
            // 仅仍被缓存引用的结果需要上传。先释放配额再重绘，让等待中的目标有机会加载。
            if let Some(slot) = slot.upgrade() {
                let _ = slot.set(image.map(|image| {
                    ctx.load_texture("实例封面缩略图", image, TextureOptions::LINEAR)
                }));
            }
            drop(permit);
            ctx.request_repaint();
        });
    }
    texture.get()?.clone()
}
