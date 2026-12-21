//! 衣柜仅保存玩家收藏的公开外观与最近一次验证过的头像。不在此处缓存身份凭据或许可状态。
use super::*;
use crate::io;
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageFormat, RgbaImage, imageops};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Cursor;

// 进入上传、收藏或渲染流程前都要验证实际格式。限制解码资源，拒绝以 PNG 扩展名伪装的文件。
fn decode(bytes: &[u8], size: u32) -> Result<RgbaImage> {
    ensure!(
        image::guess_format(bytes)? == ImageFormat::Png,
        "请选择 PNG 图片。"
    );
    let mut input = image::ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(size);
    limits.max_image_height = Some(size);
    limits.max_alloc = Some(4 * 1024 * 1024);
    input.limits(limits);
    Ok(input.decode()?.into_rgba8())
}

/// 重新编码验证后的像素，上传和收藏均不转发 PNG 中的作者、文件路径等附带数据。
fn encode(pixels: &RgbaImage) -> Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    pixels.write_to(&mut out, ImageFormat::Png)?;
    Ok(out.into_inner())
}

/// 皮肤与披风的 UV 布局不同。披风按官方 2:1 纹理取样，渲染器保留完整的透明区。
pub(super) fn cape(data: &[u8]) -> Result<RgbaImage> {
    let pixels = decode(data, 2048)?;
    ensure!(
        pixels.width() >= 64 && pixels.width() == pixels.height() * 2,
        "披风尺寸无效。"
    );
    Ok(pixels)
}

#[derive(Clone)]
pub(super) struct Look {
    pub id: String,
    pub name: String,
    pub slim: bool,
    pub pixels: RgbaImage,
    pub png: Vec<u8>,
}

impl Look {
    pub fn courier() -> Self {
        // 离线时可用独立设计的示例试穿，不把它登记为正版账户已穿戴的皮肤。
        Self::read(
            include_bytes!("../../../assets/courier.png"),
            "山谷信使".into(),
            Some(false),
        )
        .expect("内置皮肤资源无效")
    }

    pub fn import(path: &Path) -> Result<Self> {
        // 本地原图只读。收藏使用独立副本，移动或重命名原文件不会破坏试穿记录。
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("本地皮肤");
        let data =
            io::read_limited(path, 1024 * 1024).context("请选择不超过 1 MiB 的 PNG 皮肤。")?;
        Self::read(&data, name.to_owned(), None)
            .context("皮肤需为 64 × 64 或 64 × 32 的 PNG 图片。")
    }

    pub fn read(data: &[u8], name: String, slim: Option<bool>) -> Result<Self> {
        let source = decode(data, 64)?;
        ensure!(
            source.width() == 64 && matches!(source.height(), 32 | 64),
            "皮肤尺寸无效。"
        );
        // 本地图片没有模型元数据。仅在两条手臂的窄版留白均透明时预选纤细，界面仍可手动切换。
        let half = source.height() == 32;
        let slim = slim.unwrap_or_else(|| {
            !half
                && [(54, 20), (55, 31), (46, 52), (47, 63)]
                    .iter()
                    .all(|&(x, y)| source.get_pixel(x, y)[3] == 0)
        });
        let mut pixels = RgbaImage::new(64, 64);
        imageops::replace(&mut pixels, &source, 0, 0);
        if half {
            // 半高皮肤左右共用肢体。镜像时还要交换内外侧，不能直接翻转整个贴图矩形。
            for (sx, dx) in [(0, 16), (40, 32)] {
                for (from, to, top, height) in [
                    (4, 4, 0, 4),
                    (8, 8, 0, 4),
                    (0, 8, 4, 12),
                    (4, 4, 4, 12),
                    (8, 0, 4, 12),
                    (12, 12, 4, 12),
                ] {
                    let face =
                        imageops::crop_imm(&source, sx + from, 16 + top, 4, height).to_image();
                    imageops::replace(
                        &mut pixels,
                        &imageops::flip_horizontal(&face),
                        i64::from(dx + to),
                        i64::from(48 + top),
                    );
                }
            }
            // 无透明通道的半高贴图使用实色填充空白帽层，与游戏的透明度判定一致。
            if (0..16).all(|y| (32..64).all(|x| pixels.get_pixel(x, y)[3] >= 128)) {
                for y in 0..16 {
                    for x in 32..64 {
                        pixels.get_pixel_mut(x, y)[3] = 0;
                    }
                }
            }
        }
        // 游戏始终将身体基础层视为不透明。外套、帽子等第二层原样保留透明度。
        for (left, top, right, bottom) in [(0, 0, 32, 16), (0, 16, 64, 32), (16, 48, 48, 64)] {
            for y in top..bottom {
                for x in left..right {
                    pixels.get_pixel_mut(x, y)[3] = 255;
                }
            }
        }
        let png = encode(&pixels)?;
        // 相同像素只保留一份收藏，文件名和压缩参数不参与身份判断。
        let id = hex::encode(Sha256::digest(pixels.as_raw()));
        Ok(Self {
            id,
            name,
            slim,
            pixels,
            png,
        })
    }

    fn head(&self) -> RgbaImage {
        // 正面 8 × 8 上叠加头饰，最近邻放大后保留清晰的像素边缘。
        let mut head = imageops::crop_imm(&self.pixels, 8, 8, 8, 8).to_image();
        let hat = imageops::crop_imm(&self.pixels, 40, 8, 8, 8).to_image();
        imageops::overlay(&mut head, &hat, 0, 0);
        head
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Favorite {
    name: String,
    slim: bool,
    png: String,
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Storage {
    favorites: Vec<Favorite>,
    portraits: HashMap<String, String>,
}

/// 将本机外观单独存放，避免影响启动器设置。错误文件保留原样，禁止使用空集合将其覆盖。
#[derive(Default)]
pub(super) struct Shelf {
    storage: Storage,
    // 只保留原文件摘要，若运行期间被其他程序编辑则拒绝覆盖。
    digest: Option<[u8; 32]>,
    blocked: bool,
    pub looks: Vec<Look>,
    heads: HashMap<String, TextureHandle>,
}

impl Shelf {
    fn path(root: &Path) -> Result<PathBuf> {
        // 衣柜加载与写入必须使用同一份目录配置，旧目录和原始皮肤文件保持不变。
        let skins = crate::library::folders::active(root).skins;
        if skins.as_os_str().is_empty() {
            return Ok(root.join("wardrobe.json"));
        }
        crate::packs::check_local(&skins)?;
        crate::game::checked_path(&skins, "wardrobe.json", false)
    }

    pub fn open(ctx: &Context, root: &Path) -> Self {
        match Self::load(ctx, root) {
            Ok(shelf) => shelf,
            Err(e) => {
                eprintln!("无法载入本机衣柜，{e:#}");
                Self {
                    blocked: true,
                    ..Self::default()
                }
            }
        }
    }

    fn load(ctx: &Context, root: &Path) -> Result<Self> {
        let path = Self::path(root)?;
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let bytes = io::read_limited(&path, io::MAX_CONFIG)?;
        let storage: Storage = serde_json::from_slice(&bytes)?;
        let mut looks = Vec::new();
        for entry in &storage.favorites {
            looks.push(Look::read(
                &STANDARD.decode(&entry.png)?,
                entry.name.clone(),
                Some(entry.slim),
            )?);
        }
        let mut heads = HashMap::new();
        for (uuid, data) in &storage.portraits {
            let head = decode(&STANDARD.decode(data)?, 8)?;
            ensure!(head.dimensions() == (8, 8), "缓存头像尺寸异常。");
            heads.insert(uuid.clone(), Self::texture(ctx, &head));
        }
        Ok(Self {
            storage,
            digest: Some(Sha256::digest(bytes).into()),
            looks,
            heads,
            blocked: false,
        })
    }

    fn save(&mut self, root: &Path, next: Storage) -> Result<()> {
        ensure!(
            !self.blocked,
            "本机衣柜读取失败，请检查数据目录中的 wardrobe.json。"
        );
        let path = Self::path(root)?;
        let current = if path.try_exists()? {
            Some(Sha256::digest(io::read_limited(&path, io::MAX_CONFIG)?).into())
        } else {
            None
        };
        ensure!(
            self.digest == current,
            "本机衣柜已在其他地方修改，请重启启动器后再试。"
        );
        let bytes = serde_json::to_vec(&next)?;
        ensure!(
            bytes.len() as u64 <= io::MAX_CONFIG,
            "本机衣柜已满，请先取消部分收藏。"
        );
        // 磁盘提交成功后再替换内存快照，避免写入失败时出现已经收藏或已移除的错觉。
        io::write_atomic(&path, &bytes).context("无法保存本机衣柜，请检查数据目录和可用空间。")?;
        self.digest = Some(Sha256::digest(bytes).into());
        self.storage = next;
        Ok(())
    }

    pub fn favorite(&mut self, root: &Path, look: &Look, keep: bool) -> Result<()> {
        let mut next = self.storage.clone();
        let position = self.looks.iter().position(|entry| entry.id == look.id);
        if let Some(index) = position {
            next.favorites.remove(index);
        }
        if keep {
            next.favorites.insert(
                0,
                Favorite {
                    name: look.name.clone(),
                    slim: look.slim,
                    png: STANDARD.encode(&look.png),
                },
            );
        }
        self.save(root, next)?;
        if let Some(index) = position {
            self.looks.remove(index);
        }
        if keep {
            self.looks.insert(0, look.clone());
        }
        Ok(())
    }

    fn texture(ctx: &Context, head: &RgbaImage) -> TextureHandle {
        ctx.load_texture(
            "正版头像",
            ColorImage::from_rgba_unmultiplied([8, 8], head),
            TextureOptions::NEAREST,
        )
    }

    pub fn cache_face(
        &mut self,
        ctx: &Context,
        root: &Path,
        uuid: &str,
        look: Option<&Look>,
    ) -> Result<()> {
        // 仅从服务端确认的穿戴状态更新，试穿及未提交的修改不会改变顶栏头像。
        let mut next;
        if let Some(look) = look {
            let head = look.head();
            let data = STANDARD.encode(encode(&head)?);
            // 常规刷新时同一个头像无需复制整份收藏或重写文件。
            if self.storage.portraits.get(uuid) == Some(&data) && self.heads.contains_key(uuid) {
                return Ok(());
            }
            next = self.storage.clone();
            self.heads.insert(uuid.into(), Self::texture(ctx, &head));
            next.portraits.insert(uuid.into(), data);
        } else {
            self.heads.remove(uuid);
            next = self.storage.clone();
            if next.portraits.remove(uuid).is_none() {
                return Ok(());
            }
        }
        self.save(root, next)
    }

    pub fn portrait(&self, ui: &Ui, area: Rect, uuid: &str) {
        if let Some(head) = self.heads.get(uuid) {
            ui.painter()
                .image(head.id(), area, rect(0., 0., 1., 1.), Color32::WHITE);
        } else {
            portrait(ui, area, uuid);
        }
    }

    pub fn unavailable(&self) -> bool {
        self.blocked
    }
}
