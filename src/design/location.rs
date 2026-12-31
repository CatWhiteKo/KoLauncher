//! 同一世界有两台相机：宽幅给实例封面，近地的 16:10 镜头给全身人物。
//! 选择只保存场地名，角度、光源和动作不会变成可以互相矛盾的多套设置。
use super::*;
use serde::{Deserialize, Serialize};

/// 运行时区分实拍机位与用户照片。取样结果只保留在内存，不向本机偏好写入图像特征。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CharacterScene {
    BuiltIn(Location),
    Local(theme::WallpaperLight),
}

/// 每个场地的四份资源使用同一个文件名，保证面板小图和柔焦边缘不会错配。
macro_rules! locations {
    ($($variant:ident => ($cover:literal, $plate:literal)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub(crate) enum Location {
            $($variant),+
        }

        impl Location {
            // 保持实例库的原始分配顺序；改排序、选主题不修改已固定的场地。
            pub(crate) const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub(crate) fn cover(self) -> &'static str {
                match self { $(Self::$variant => $cover),+ }
            }

            // 普通页面仍可按原有资产名选择风景。无指定场地时保留山谷默认图。
            pub(super) fn cover_bytes(key: &str, preview: bool) -> &'static [u8] {
                let place = match key {
                    $($cover => Self::$variant,)+
                    _ => Self::Castle,
                };
                match place {
                    $(Self::$variant => if preview {
                        include_bytes!(concat!(env!("OUT_DIR"), "/scene-", $cover, ".png"))
                    } else {
                        include_bytes!(concat!("../../assets/", $cover, ".png"))
                    },)+
                }
            }

            // 正常首页、返程取景和换景面板可能分别编译。每个机位只定义一次静态资源，
            // 调用方只拿引用，避免内联时把整组高清照片和柔焦图再次嵌入可执行文件。
            pub(crate) fn plate(self) -> &'static Plate {
                match self {
                    $(Self::$variant => {
                        static PLATE: Plate = Plate {
                            key: $plate,
                            full: include_bytes!(concat!(env!("OUT_DIR"), "/full-", $plate, ".jpg")),
                            half: include_bytes!(concat!(env!("OUT_DIR"), "/half-", $plate, ".jpg")),
                            preview: include_bytes!(concat!(env!("OUT_DIR"), "/scene-", $plate, ".png")),
                            soft: include_bytes!(concat!(env!("OUT_DIR"), "/soft-", $plate, ".png")),
                        };
                        &PLATE
                    }),+
                }
            }
        }
    };
}

include!("shots.rs");

/// 静态切片不复制像素。只有被选中的场景才解码大图，缩略图不占用全景的缓存槽。
pub(crate) struct Plate {
    pub(super) key: &'static str,
    full: &'static [u8],
    half: &'static [u8],
    preview: &'static [u8],
    soft: &'static [u8],
}

impl Plate {
    pub(crate) fn picture(&self, ui: &Ui) -> TextureHandle {
        cached_scenery(ui, self.key, |small| self.pixels(small))
    }

    /// 工作线程预取与直接进入场景共用相同的原片和分辨率，不为加速切换临时降低画质。
    pub(super) fn pixels(&self, small: bool) -> ColorImage {
        let bytes = if small { self.half } else { self.full };
        let photo = image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg)
            .expect("无法读取角色场景")
            .into_rgb8();
        ColorImage::from_rgb([photo.width() as usize, photo.height() as usize], &photo)
    }

    pub(crate) fn thumbnail(&self, ui: &Ui) -> TextureHandle {
        texture(ui.ctx(), &format!("preview-{}", self.key), || {
            panorama_pixels(self.preview, false)
        })
    }

    /// 只在场景进入画面时解码一次。原色柔焦和边缘受光都从这份小图生成，不额外读取原片。
    pub(crate) fn edges(&self) -> Arc<ColorImage> {
        Arc::new(panorama_pixels(self.soft, false))
    }
}
