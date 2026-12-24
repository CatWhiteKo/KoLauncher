//! 实例封面。优先读取用户选定的图片，仅在需要时请求整合包项目图。
//! 自动缓存与个人图片分开保存，恢复自动时无需重新下载，也不会修改用户选择的原文件。
use super::*;
mod icons;
mod previews;
pub(super) use icons::{custom_icon, instance_icon};
pub(super) use previews::refresh_previews;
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

// 图标和封面共用写入互斥与退出等待，结果分别交给自己的纹理缓存。
enum Saved {
    Cover(Option<Picture>),
    Icon(Option<ColorImage>),
}

/// 只为当前实例持有显存。异步保存与浏览分开，切走不会丢失用户刚选的图片。
#[derive(Default)]
pub(super) struct Covers {
    selected: Option<Instance>,
    loading: Option<Task<Option<Picture>>>,
    texture: Option<(TextureHandle, Origin)>,
    // 记录本轮切换的起点和独立淡入的起点，不将旧实例的图片用作新实例的占位。
    switching: Option<f64>,
    uploaded: Option<f64>,
    saving: Option<Task<Saved>>,
    target: Option<Instance>,
    // 保存图标时只在目标行反馈，避免封面出现无关的进度提示。
    pub(super) saving_icon: bool,
    failed: bool,
}

/// 主封面和设置页横幅共用缓存头校验。先核对来源摘要与图片类型，再由调用方决定是否解码。
fn cached<T>(
    path: &Path,
    hash: &[u8],
    decode: impl FnOnce(&[u8], Origin) -> Result<T>,
) -> Result<T> {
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
    decode(&bytes[33..], origin)
}

/// 本机资料和网络图片都在工作线程限量解码。没有项目编号的实例不会发出请求。
fn load(item: &Instance, job: &Job, ctx: &Context) -> Result<Option<Picture>> {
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
            match cached(&path, &hash, |data, origin| {
                Ok((article::decode(data, false, job)?, origin))
            }) {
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
    } else if !icon {
        // 只在新画廊图写入成功后刷新同一实例的设置横幅，切换实例导致主面板丢弃结果也不影响刷新。
        previews::invalidate(ctx, item);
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
        self.switching = None;
        self.uploaded = None;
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
            save(&instance, path.as_deref(), job).map(Saved::Cover)
        }));
    }

    fn upload(&mut self, ctx: &Context, (image, origin): Picture) {
        // 本地图片若在交叠初段就绪，让原生画笔一次合成新旧封面，跳过中间的默认背景淡入。
        // 晚到的网络图片或手动更换的图片仍从当前背景平滑显现。
        let now = ctx.input(|i| i.time);
        let early = self.switching.take().is_some_and(|start| now - start <= 0.050);
        self.uploaded = (!early).then_some(now);
        self.texture = Some((
            ctx.load_texture("实例封面", image, TextureOptions::LINEAR),
            origin,
        ));
    }

    pub(super) fn poll(&mut self, ctx: &Context) -> Result<()> {
        // 只把用户操作失败作为弹窗。自动配图不可用时允许正常启动，保留重试入口。
        if let Some(result) = Task::take(&mut self.saving) {
            self.saving_icon = false;
            let target = self.target.take().expect("保存图片时已绑定实例");
            match result? {
                // 切到其他实例后仍更新原行，绝不把图标写到当前选中的实例上。
                Saved::Icon(image) => icons::publish(ctx, &target, image),
                Saved::Cover(picture) => {
                    // 更换与恢复都使原实例的缩略图失效，主面板只接收当前实例的保存结果。
                    previews::invalidate(ctx, &target);
                    if self.selected.as_ref() == Some(&target) {
                        self.loading = None;
                        self.failed = false;
                        match picture {
                            Some(image) => self.upload(ctx, image),
                            None => self.refresh(),
                        }
                    }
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

    /// 主界面已经有对应照片时直接复用纹理。方形徽标保留在主页，避免横向裁剪后只剩局部。
    pub(super) fn settings_picture(&self, ui: &Ui, item: &Instance) -> Option<TextureHandle> {
        if self.selected.as_ref() == Some(item) {
            return match &self.texture {
                Some((texture, Origin::Custom | Origin::Gallery)) => Some(texture.clone()),
                _ => None,
            };
        }
        previews::instance_preview(ui, item)
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        launch: Rect,
        scene: &str,
    ) {
        if !ui.is_enabled() && self.selected.as_ref() != Some(item) {
            // 目录操作尚未完成时不展示其他实例的缓存，也不启动会回写图片的任务。
            postcard(ui, scene, area, None);
            return;
        }
        if self.selected.as_ref() != Some(item) {
            self.refresh();
            self.switching = liquid::blending_instance(ui.ctx()).then(|| ui.input(|i| i.time));
            self.selected = Some(item.clone());
            let instance = item.clone();
            // 后台写入画廊缓存时，通过原窗口上下文通知设置页刷新。
            let ctx = ui.ctx().clone();
            self.loading = Some(Task::start(ui.ctx(), "读取实例封面", move |job| {
                load(&instance, job, &ctx)
            }));
        }
        // 大图只调整 UV，窗口缩放不重新解码。方形徽标单独完整展示，不能横向拉伸或截掉文字。
        // 异步图片可能晚于页面过渡到达，从内置场景逐渐显现，避免下载结束时整幅闪切。
        let reveal = if let Some(uploaded) = self.uploaded && ui.style().animation_time > 0. {
            let t = ((ui.input(|i| i.time) - uploaded) / 0.24).clamp(0., 1.) as f32;
            if t < 1. {
                ui.ctx().request_repaint();
            }
            1. - (1. - t).powi(3)
        } else {
            1.
        };
        match &self.texture {
            // 上方为账号和换图入口留出 58 像素，下方与启动按钮之间至少留 15 像素。
            // 超矮窗口若连 32 像素的徽标也放不下，就只显示背景和侧栏中的实例图标。
            Some((_, Origin::Icon)) if launch.top() - area.top() < 105. => {
                postcard(ui, scene, area, None);
            }
            Some((texture, Origin::Icon)) => {
                postcard(ui, scene, area, None);
                let side = (launch.top() - area.top() - 73.).min(launch.width()).min(136.);
                let center = pos2(launch.center().x, area.top() + 58. + side * 0.5);
                let badge = centered(center, side * (0.92 + 0.08 * reveal));
                ui.painter().rect_filled(
                    badge.expand(5.),
                    CORNER_RADIUS,
                    Color32::from_black_alpha(112).gamma_multiply(reveal),
                );
                Image::new((texture.id(), badge.size()))
                    .tint(Color32::WHITE.gamma_multiply(reveal))
                    .corner_radius(CORNER_RADIUS)
                    .paint_at(ui, badge);
            }
            Some((texture, _)) => {
                let span = area.size() / texture.size_vec2();
                let uv = Rect::from_center_size(pos2(0.5, 0.5), span / span.max_elem());
                // 实例自定义封面与默认封面使用相同的圆角和文字保护层。
                postcard(ui, scene, area, Some((texture, uv, reveal)));
            }
            None => postcard(ui, scene, area, None),
        }

        // 图标位置与左侧时长标签对齐。只有存在个人图片时才提供恢复操作。
        let photo = rect(area.right() - 46., area.top() + 13., 30., 30.);
        if self.saving_icon {
            // 只暂时禁用封面入口，避免保存图标时右上角的操作突然消失。
            ui.disable();
        } else if self.busy() {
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
        assert!(covers.texture.is_none() && load(other, &job(), &ctx)?.is_none());
        // 原图被修改不影响本地副本。无效图片不会替换已选封面，还原后直接命中离线项目图。
        io::write_atomic(&input, b"invalid")?;
        assert!(save(pack, Some(&input), &job()).is_err());
        assert!(matches!(load(pack, &job(), &ctx)?, Some((_, Origin::Custom))));
        save(pack, None, &job())?;
        assert!(matches!(load(pack, &job(), &ctx)?, Some((_, Origin::Icon))));
        Ok(())
    }
}
