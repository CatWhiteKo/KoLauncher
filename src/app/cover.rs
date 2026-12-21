//! 实例封面。优先读取用户选定的图片，仅在需要时请求整合包项目图。
//! 自动缓存与个人图片分开保存，恢复自动时无需重新下载，也不会修改用户选择的原文件。
use super::*;
use crate::io;
use crate::locale::tr;
use sha2::{Digest, Sha256};

const CUSTOM: &str = "ko-cover";
const CACHE: &str = "ko-pack-cover";
const MAX_BYTES: u64 = 32 * 1024 * 1024;
const EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Custom,
    Gallery,
    Icon,
}

type Picture = (ColorImage, Origin);

/// 只为当前实例持有显存。异步保存与浏览分开，切走不会丢失用户刚选的图片。
#[derive(Default)]
pub(super) struct Covers {
    selected: Option<Instance>,
    loading: Option<Task<Option<Picture>>>,
    texture: Option<(TextureHandle, Origin)>,
    saving: Option<Task<Option<Picture>>>,
    target: Option<Instance>,
    failed: bool,
}

/// 优先查找稳定 UUID，再尝试 MMC 指定的图标名和实际目录名，避免重名实例共用个人图标。
fn read_icon(item: &Instance, dir: &Path) -> Result<Option<ColorImage>> {
    crate::packs::check_local(dir)?;
    let _guard = item.cover_guard()?;
    let config = io::read_limited(&item.path.join("instance.cfg"), 256 * 1024)?;
    let key = crate::mmc::instance_value(&config, "iconKey")?;
    let leaf = item.path.file_name().and_then(|s| s.to_str());
    for name in [Some(item.uuid.as_str()), key.as_deref(), leaf]
        .into_iter()
        .flatten()
    {
        // 外部 MMC 字段绝不能拼成任意路径，所有候选都限制为图标目录内的单张图片。
        if name.is_empty() || name.contains(['/', '\\']) {
            continue;
        }
        let Ok(path) = game::checked_path(dir, &format!("{name}.png"), false) else {
            continue;
        };
        if !path.try_exists()? {
            continue;
        }
        let bytes = io::read_limited(&path, 4 * 1024 * 1024)?;
        let image = io::decode_image(&bytes, true)?
            .thumbnail(96, 96)
            .into_rgba8();
        return Ok(Some(ColorImage::from_rgba_unmultiplied(
            [image.width() as usize, image.height() as usize],
            image.as_raw(),
        )));
    }
    Ok(None)
}

/// 每个可见实例只排一次后台解码；换目录、修改 MMC 或刷新实例列表后，旧纹理不会串到新目标。
pub(super) fn instance_icon(ui: &Ui, lib: &Library, item: &Instance) -> Option<TextureHandle> {
    use std::sync::{Arc, Mutex};
    #[derive(Default)]
    struct Icon {
        source: Option<Id>,
        loading: Option<Task<Option<ColorImage>>>,
        texture: Option<TextureHandle>,
    }
    // 同一实例最多一个后台任务和一张纹理。手动刷新时重新检查图标，替换缓存而不累积旧显存。
    let dir = if lib.folders().icons.as_os_str().is_empty() {
        lib.root.join("icons")
    } else {
        lib.folders().icons.clone()
    };
    let id = Id::new(("instance-icon", &item.uuid));
    let source = Id::new((&dir, &item.path, lib.icon_revision()));
    let state = ui
        .ctx()
        .data_mut(|data| data.get_temp_mut_or_default::<Arc<Mutex<Icon>>>(id).clone());
    let mut icon = state.lock().expect("图标读取状态锁异常");
    if icon.source != Some(source) {
        icon.source = Some(source);
        icon.texture = None;
        icon.loading = dir.is_dir().then(|| {
            let item = item.clone();
            Task::start(ui.ctx(), "加载实例图标", move |_| {
                read_icon(&item, &dir)
            })
        });
    }
    if let Some(result) = Task::take(&mut icon.loading) {
        match result {
            Ok(Some(image)) => {
                icon.texture = Some(ui.ctx().load_texture(
                    "实例图标",
                    image,
                    TextureOptions::LINEAR,
                ));
            }
            Ok(None) => (),
            Err(error) => eprintln!("无法读取实例图标，{error:#}"),
        }
    }
    icon.texture.clone()
}

/// 缓存头为来源清单的摘要及一字节图片类型。清单被替换时不能沿用上个项目的图片。
fn cached(path: &Path, hash: &[u8], job: &Job) -> Result<Picture> {
    let bytes = io::read_limited(path, MAX_BYTES)?;
    ensure!(
        bytes.len() > 33 && &bytes[..32] == hash,
        "整合包封面缓存已失效。"
    );
    let origin = match bytes[32] {
        0 => Origin::Gallery,
        1 => Origin::Icon,
        _ => anyhow::bail!("整合包封面缓存格式无效。"),
    };
    Ok((article::decode(&bytes[33..], false, job)?, origin))
}

/// 本机资料和网络图片都在工作线程限量解码。没有项目编号的实例不会发出请求。
fn load(item: &Instance, job: &Job) -> Result<Option<Picture>> {
    let (record, hash) = {
        let _guard = item.cover_guard()?;
        let local = item.path.join(CUSTOM);
        if local.try_exists()? {
            let bytes = io::read_limited(&local, MAX_BYTES)?;
            if !bytes.is_empty() {
                // 本地副本被外部程序损坏时，保留文件，先显示可用的整合包图片。
                match article::decode(&bytes, false, job) {
                    Ok(image) => return Ok(Some((image, Origin::Custom))),
                    Err(error) => eprintln!("无法读取自定义封面，{error:#}"),
                }
            }
        }
        let file = item.path.join("modpack.json");
        if !file.try_exists()? {
            return Ok(None);
        }
        let bytes = io::read_limited(&file, 64 * 1024)?;
        let hash = Sha256::digest(&bytes);
        let path = item.path.join(CACHE);
        if path.try_exists()? {
            match cached(&path, &hash, job) {
                Ok(image) => return Ok(Some(image)),
                Err(error) => eprintln!("将重新加载整合包封面，{error:#}"),
            }
        }
        (serde_json::from_slice::<Value>(&bytes)?, hash)
    };

    // 不使用实例显示名称搜索项目，防止同名包或用户重命名后取错图片。
    job.check()?;
    let source = record["source"].as_str().context("缺少整合包来源。")?;
    let project = record["project"].as_str().context("缺少整合包编号。")?;
    // 单次解码同时完成尺寸校验和纹理准备。原图不合用时平台适配器会继续尝试预览图。
    let picture = packs::pack_cover(source, project, job, |bytes, icon| {
        let image = article::decode(&bytes, false, job)?;
        Ok((bytes, icon, image))
    })?;
    let Some((bytes, icon, image)) = picture else {
        return Ok(None);
    };
    let mut cache = Vec::with_capacity(bytes.len() + 33);
    cache.extend_from_slice(&hash);
    cache.push(u8::from(icon));
    cache.extend_from_slice(&bytes);

    // 下载时目录可能已经被更名、回收或替换。只有同一个来源仍存在时才尝试写缓存。
    job.check()?;
    let _guard = item.cover_guard()?;
    let current = io::read_limited(&item.path.join("modpack.json"), 64 * 1024)?;
    ensure!(Sha256::digest(current) == hash, "整合包来源已变化。");
    job.commit()?;
    if let Err(error) = io::write_atomic(&item.path.join(CACHE), &cache) {
        eprintln!("无法缓存整合包封面，{error:#}");
    }
    Ok(Some((
        image,
        if icon { Origin::Icon } else { Origin::Gallery },
    )))
}

/// 先检查实际图片并完成解码，再原子替换本地副本。空内容表示恢复自动选择。
fn save(item: &Instance, path: Option<&Path>, job: &Job) -> Result<Option<Picture>> {
    let (bytes, image) = if let Some(path) = path {
        let data = io::read_limited(path, MAX_BYTES).context("请选择不超过 32 MiB 的封面图片。")?;
        let image = article::decode(&data, false, job)
            .context("无法读取图片，请使用宽高均不超过 4096 像素的 PNG、JPEG、WebP 或 GIF。")?;
        (data, Some((image, Origin::Custom)))
    } else {
        (vec![], None)
    };
    let _guard = item.cover_guard()?;
    job.commit()?;
    io::write_atomic(&item.path.join(CUSTOM), &bytes).context("无法保存实例封面。")?;
    Ok(image)
}

impl Covers {
    pub(super) fn busy(&self) -> bool {
        self.saving.is_some()
    }

    pub(super) fn saving(&self, item: &Instance) -> bool {
        self.target.as_ref() == Some(item)
    }

    pub(super) fn refresh(&mut self) {
        // 旧任务的通道随句柄释放，晚到的自动配图不再有机会覆盖后来选择的照片。
        self.selected = None;
        self.texture = None;
        self.loading = None;
        self.failed = false;
    }

    fn replace(&mut self, ctx: &Context, item: &Instance, path: Option<PathBuf>) {
        if self.busy() {
            return;
        }
        self.target = Some(item.clone());
        let instance = item.clone();
        self.saving = Some(Task::start(ctx, tr("更换实例封面"), move |job| {
            save(&instance, path.as_deref(), job)
        }));
    }

    fn upload(&mut self, ctx: &Context, (image, origin): Picture) {
        self.texture = Some((
            ctx.load_texture("实例封面", image, TextureOptions::LINEAR),
            origin,
        ));
    }

    pub(super) fn poll(&mut self, ctx: &Context) -> Result<()> {
        // 只把用户操作失败作为弹窗。自动配图不可用时允许正常启动，保留重试入口。
        if let Some(result) = Task::take(&mut self.saving) {
            let same = self.target.take() == self.selected;
            let picture = result?;
            if same {
                self.loading = None;
                self.failed = false;
                match picture {
                    Some(image) => self.upload(ctx, image),
                    None => self.refresh(),
                }
            }
        }
        if let Some(result) = Task::take(&mut self.loading) {
            match result {
                Ok(Some(picture)) => self.upload(ctx, picture),
                Ok(None) => (),
                Err(error) => {
                    eprintln!("自动读取实例封面失败，{error:#}");
                    self.failed = true;
                }
            }
        }
        Ok(())
    }

    pub(super) fn show(&mut self, ui: &mut Ui, area: Rect, item: &Instance) {
        if !ui.is_enabled() && self.selected.as_ref() != Some(item) {
            // 目录操作尚未完成时不展示其他实例的缓存，也不启动会回写图片的任务。
            scene(ui, "valley", area);
            return;
        }
        if self.selected.as_ref() != Some(item) {
            self.refresh();
            self.selected = Some(item.clone());
            let instance = item.clone();
            self.loading = Some(Task::start(ui.ctx(), "读取实例封面", move |job| {
                load(&instance, job)
            }));
        }
        // 大图只调整 UV，窗口缩放不重新解码。方形徽标单独完整展示，不能横向拉伸或截掉文字。
        match &self.texture {
            Some((texture, Origin::Icon)) => {
                scene(ui, "valley", area);
                let side = (area.height() - 100.).clamp(54., 148.);
                let center = pos2(
                    area.left() + area.width() * 0.68,
                    area.top() + area.height() * 0.39,
                );
                let badge = centered(center, side);
                ui.painter()
                    .rect_filled(badge.expand(5.), 14, Color32::from_black_alpha(112));
                Image::new((texture.id(), badge.size()))
                    .corner_radius(10)
                    .paint_at(ui, badge);
            }
            Some((texture, _)) => {
                let span = area.size() / texture.size_vec2();
                let uv = Rect::from_center_size(pos2(0.5, 0.5), span / span.max_elem());
                ui.painter().image(texture.id(), area, uv, Color32::WHITE);
                panorama_shade(ui, area);
            }
            None => scene(ui, "valley", area),
        }

        // 图标位置与左侧时长标签对齐。只有存在个人图片时才提供恢复操作。
        let photo = rect(area.right() - 46., area.top() + 13., 30., 30.);
        if self.busy() {
            liquid::progress(
                ui,
                ui.id().with("save-cover"),
                Rect::from_center_size(photo.center(), vec2(30., 4.)),
                None,
                MINT,
            );
            return;
        }
        if btn(ui, photo, "photo", "", tr("更换实例封面"), Tone::Glass).clicked()
            && let Some(path) = rfd::FileDialog::new()
                .set_title(tr("选择实例封面"))
                .add_filter(tr("图片"), EXTENSIONS)
                .pick_file()
        {
            self.replace(ui.ctx(), item, Some(path));
        }
        let reset = photo.translate(vec2(-36., 0.));
        if self
            .texture
            .as_ref()
            .is_some_and(|(_, origin)| *origin == Origin::Custom)
        {
            if btn(ui, reset, "reset", "", tr("恢复自动封面"), Tone::Glass).clicked() {
                self.replace(ui.ctx(), item, None);
            }
        } else if self.failed
            && btn(ui, reset, "refresh", "", tr("重新读取封面"), Tone::Glass).clicked()
        {
            self.refresh();
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_cover_round_trip() -> Result<()> {
        // 模拟已缓存的整合包和另一独立实例。测试不读取真实用户资料，也不请求在线接口。
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let mut library = Library::open(root.to_owned())?;
        for name in ["整合包", "原版"] {
            let path = root.join("instances").join(name);
            std::fs::create_dir_all(path.join(".minecraft"))?;
            io::write_json(&path.join("version.json"), &json!({"id":"1.21.1"}))?;
            library::stage_instance(&path, name, "1.21.1")?;
        }
        library.scan()?;
        let pack = library.instance("整合包").unwrap();
        let other = library.instance("原版").unwrap();
        let ctx = Context::default();
        let job = || Job::new(&ctx, "测试封面");
        let record = br#"{"source":"modrinth","project":"1234abcd"}"#;
        io::write_atomic(&pack.path.join("modpack.json"), record)?;
        let input = root.join("sample.png");
        image::RgbaImage::new(8, 4).save(&input)?;
        let mut bytes = Sha256::digest(record).to_vec();
        bytes.push(1);
        bytes.extend(std::fs::read(&input)?);
        io::write_atomic(&pack.path.join(CACHE), &bytes)?;

        // 更换图片后切到另一实例，再接收保存结果。自定义图片应留在原实例，不能覆盖当前的显示。
        let mut covers = Covers {
            selected: Some(pack.clone()),
            ..Default::default()
        };
        covers.replace(&ctx, pack, Some(input.clone()));
        covers.selected = Some(other.clone());
        let deadline = Instant::now() + Duration::from_secs(5);
        while covers.busy() {
            ensure!(Instant::now() < deadline, "封面写入超时");
            std::thread::sleep(Duration::from_millis(5));
            covers.poll(&ctx)?;
        }
        assert!(covers.texture.is_none() && load(other, &job())?.is_none());
        // 原图被修改不影响本地副本。无效图片不会替换已选封面，还原后直接命中离线项目图。
        io::write_atomic(&input, b"invalid")?;
        assert!(save(pack, Some(&input), &job()).is_err());
        assert!(matches!(load(pack, &job())?, Some((_, Origin::Custom))));
        save(pack, None, &job())?;
        assert!(matches!(load(pack, &job())?, Some((_, Origin::Icon))));
        Ok(())
    }
}
