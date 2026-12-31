//! 本机背景的角色场景素材。取色和模糊只在解码任务中进行，绘制时只取纹理句柄和定长色值。
use egui::{Color32, ColorImage, TextureHandle};
use image::{DynamicImage, GenericImageView, Rgba, RgbaImage, imageops};

#[derive(Clone)]
pub(crate) struct Wallpaper {
    pub picture: TextureHandle,
    // 保留小图的共享像素，角色页据此制作与内置场景相同的柔焦及暗部，不再解码本机照片。
    pub soft: std::sync::Arc<ColorImage>,
    pub light: WallpaperLight,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct WallpaperLight {
    // 两种颜色均为未经主题映射、未压暗的原始亮度 RGB。
    pub sky: [u8; 3],
    pub ground: [u8; 3],
    // 负数从左照来，正数从右照来，绝对值最大为 100。
    pub side: i8,
}

/// 按可见度累加未预乘的颜色，最后只舍入一次，避免半透明边缘把光色拉向黑色。
#[derive(Default)]
struct Average {
    sum: [f64; 3],
    weight: f64,
}

impl Average {
    fn add(&mut self, rgb: [f64; 3], weight: f64) {
        for (sum, channel) in self.sum.iter_mut().zip(rgb) {
            *sum += channel * weight;
        }
        self.weight += weight;
    }

    fn color(&self) -> Option<[u8; 3]> {
        (self.weight > 0.).then(|| self.sum.map(|sum| (sum / self.weight).round() as u8))
    }
}

impl Wallpaper {
    pub(crate) fn sample(source: &DynamicImage) -> Option<(ColorImage, WallpaperLight)> {
        // 在原始解码图上按格心取样，长边固定为 192，保持整图比例并限制柔焦纹理的开销。
        let longest = source.width().max(source.height());
        let fit = |size: u32| ((size * 192 + longest / 2) / longest).max(1);
        let width = fit(source.width());
        let height = fit(source.height());
        let center = |index: u32, count: u32, size: u32| (2 * index + 1) * size / (2 * count);
        let mut sky = Average::default();
        let mut ground = Average::default();
        let mut sides = [(0_f64, 0_f64); 2];
        let samples = RgbaImage::from_fn(width, height, |column, row| {
            let pixel = source.get_pixel(
                center(column, width, source.width()),
                center(row, height, source.height()),
            );
            let [red, green, blue, alpha] = pixel.0;
            if alpha == 0 {
                return Rgba([0; 4]);
            }
            let rgb = [red, green, blue].map(f64::from);
            let opacity = f64::from(alpha);
            if row * 2 < height {
                // 亮部对主光色贡献更大，但不把暗景归一化成白昼；地表只按可见度取平均。
                let luma = (0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]) / 255.;
                sky.add(rgb, opacity * (0.1 + luma * luma));
                // 左右独立记录亮度与覆盖量，奇数宽的正中列只参与取色，不偏向任何一侧。
                if column * 2 + 1 != width {
                    let (energy, coverage) = &mut sides[usize::from(column * 2 + 1 > width)];
                    *energy += luma * opacity;
                    *coverage += opacity;
                }
            } else {
                ground.add(rgb, opacity);
            }
            // 在模糊前预乘透明度，防止透明像素中残留的 RGB 在边缘形成色晕。
            Rgba(Color32::from_rgba_unmultiplied(red, green, blue, alpha).to_array())
        });
        // 上下只有一处可见时沿用同图可见色；全部透明则不上传任何纹理。
        let ground = ground.color();
        let sky = sky.color().or(ground)?;
        let [(left, left_area), (right, right_area)] = sides;
        let side = if left_area > 0. && right_area > 0. {
            // 用两侧平均亮度的相对差判定方向，给暗景留出噪声余量，避免微弱差异变成强侧光。
            let left = left / left_area;
            let right = right / right_area;
            (100. * (right - left) / (right + left).max(0.25)).round() as i8
        } else {
            // 缺一侧时无法比较，不能把透明区当作阴影。
            0
        };
        let light = WallpaperLight {
            sky,
            ground: ground.unwrap_or(sky),
            side,
        };
        // 取色之后再柔化，光照分区不会互相串色，原图也不参与滤镜处理。
        let blurred = imageops::blur(&samples, 2.5);
        let soft = ColorImage::from_rgba_premultiplied([width as usize, height as usize], &blurred);
        Some((soft, light))
    }
}
