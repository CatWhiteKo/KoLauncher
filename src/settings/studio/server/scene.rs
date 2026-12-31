//! 服务端的世界场景与缩略封面。背景只承载视觉，不参与服务端类型和运行状态的判断。
use super::*;

/// 同一个登记位置在封面和大图中使用相同的世界。画廊按登记顺序取景，筛选和重命名不会改变封面。
/// 服务端超过四个后轮换近景、冷暖光照，仍只用四份内置纹理，不为每个条目分配大图。
struct Landscape {
    key: &'static str,
    zoom: f32,
    tint: Color32,
}

impl Landscape {
    fn at(index: usize) -> Self {
        const SCENES: [&str; 4] = ["relay", "sky", "starlight", "valley"];
        let (zoom, tint) = match (index / SCENES.len()) % 3 {
            1 => (1.31, Color32::from_rgb(255, 211, 183)),
            2 => (1.15, Color32::from_rgb(175, 239, 255)),
            _ => (1., Color32::WHITE),
        };
        Self {
            key: SCENES[index % SCENES.len()],
            zoom,
            tint,
        }
    }

    /// 大小两处都保持原始比例。小封面把建筑移到正中，宽横幅则保留窗户与山脊，
    /// 只调整用于采样的纹理坐标，不改变像素形状和实际按钮坐标。
    fn paint(&self, ui: &Ui, area: Rect, image: &TextureHandle, anchor: Pos2, target: Pos2) {
        let size = image.size_vec2();
        let scale = (area.size() / size).max_elem() * self.zoom;
        let span = (area.size() / scale / size).min(Vec2::splat(1.));
        let first = (anchor.to_vec2() - span * target.to_vec2())
            .max(Vec2::ZERO)
            .min(Vec2::splat(1.) - span);
        Image::new((image.id(), area.size()))
            .uv(Rect::from_min_size(first.to_pos2(), span))
            .tint(self.tint)
            .corner_radius(CORNER_RADIUS)
            .paint_at(ui, area);
    }
}

/// 文字遮罩与画面分层。大图只在左侧提供对比度，保留右侧信标的亮度和湖水颜色；
/// 画廊中的名称贴近底边，因此改用纵向过渡。两个遮罩都按固定键缓存，调整窗口无需重新生成。
fn shade(ui: &Ui, area: Rect, key: &'static str, alpha: impl Fn(f32, f32) -> f32) {
    let mask = texture(ui.ctx(), key, || {
        let mut data = ColorImage::filled([96, 64], Color32::TRANSPARENT);
        for y in 0..64 {
            for x in 0..96 {
                let opacity = alpha(x as f32 / 95., y as f32 / 63.);
                data[(x, y)] = Color32::from_rgba_unmultiplied(5, 14, 35, (255. * opacity) as u8);
            }
        }
        data
    });
    Image::new((mask.id(), area.size()))
        .corner_radius(CORNER_RADIUS)
        .paint_at(ui, area);
}

/// 空库使用启动器的背景偏好。选定服务端后直接展开封面，切换工具时仍然看得出当前是哪座世界。
pub(super) fn world(ui: &Ui, area: Rect, compact: bool, index: Option<usize>) {
    if !area.is_positive() || !ui.is_rect_visible(area) {
        return;
    }
    let scene = Landscape::at(index.unwrap_or(0));
    let image = if index.is_some() {
        scenery(ui, scene.key)
    } else {
        theme::background(ui, scene.key)
    };
    scene.paint(ui, area, &image, pos2(0.68, 0.42), pos2(0.72, 0.42));
    theme::shade(ui, area, CORNER_RADIUS);
    if compact {
        // 横幅中部的图像承担选服识别功能。左侧保护进程信息，右侧为目录及启停操作留出对比度。
        shade(ui, area, "server-banner-shade", |x, _| {
            0.22 + 0.59 * ((0.62 - x) / 0.25).clamp(0., 1.) + 0.27 * x.powi(4)
        });
    } else {
        // 长服名也可能跨过明亮的太阳。暗部延伸到文字末端，山脊和右侧光源则不受整幅压暗影响。
        shade(ui, area, "server-world-shade", |x, y| {
            // 沿文字基线附近稍微延长过渡，上下边缘提早放开，避免天空中出现垂直的明暗分界。
            let rim = (2. * y - 1.).powi(2);
            let left = ((0.725 - x - 0.095 * rim) / 0.43).clamp(0., 1.);
            let smooth = left * left * (3. - 2. * left);
            (0.59 + 0.08 * y - 0.12 * rim) * smooth + 0.025 * y
        });
    }
}

/// 选服和选实例共用取景与预览缓存。只有文字直接压在图片上时才需要下缘遮罩。
pub(super) fn thumbnail(ui: &Ui, area: Rect, index: usize, caption_on_art: bool) {
    if !area.is_positive() || !ui.is_rect_visible(area) {
        return;
    }
    let scene = Landscape::at(index);
    // 角色模式按登记次序分配首页相册的小图，不因打开列表就预载十张高清图。
    // 经典模式仍按服务端封面编号取景，筛选、选服和更名均不改变缩略图顺序。
    let picture = if glass::active() {
        let places = crate::design::Location::ALL;
        places[index % places.len()].plate().thumbnail(ui)
    } else {
        scenery_preview(ui, scene.key)
    };
    scene.paint(ui, area, &picture, pos2(0.68, 0.47), pos2(0.52, 0.44));
    // 玻璃画廊把服名放在图下，此处保留原景的明暗和细节，窄栏中更容易区分相邻服务端。
    if !caption_on_art {
        return;
    }
    shade(ui, area, "server-gallery-shade", |_, y| {
        let fade = ((y - 0.32) / 0.68).clamp(0., 1.);
        0.04 + 0.91 * fade * fade * (3. - 2. * fade)
    });
}

/// 每种材质依次给出受光顶面、正面和背光侧面。机柜亮边与实际进程指示灯互不依赖。
type Material = [u32; 3];
const STEEL: Material = [0x617ba8, 0x374b70, 0x243453];
const INK: Material = [0x304364, 0x162340, 0x101931];
const CASES: [Material; 5] = [
    [0xd7edff, 0x97c4f2, 0x5a8aca],
    [0xffe2ac, 0xf2af70, 0xb77150],
    [0xacfae2, 0x68d2be, 0x368d93],
    [0xe6d9ff, 0xbb9ff0, 0x8674c6],
    [0xffd1d8, 0xea95a7, 0xbc657e],
];

struct Canvas {
    pixels: ColorImage,
    origin: [i32; 2],
}

impl Canvas {
    /// 方块坐标为底面远角，两个水平轴向左右下方各走两列一行，高度轴竖直向上。
    /// 直接填充三个面共用的整数边界，缩小时也不会在相邻像素间露出透明缝隙。
    fn block(&mut self, [x, y, z]: [i32; 3], [w, d, h]: [i32; 3], colors: Material) {
        let [top, front, side] = colors.map(|value| {
            let [_, r, g, b] = value.to_be_bytes();
            Color32::from_rgb(r, g, b)
        });
        let left = self.origin[0] + (x - y - d) * 2;
        let peak = self.origin[1] + x + y - z - h;
        for u in 0..(w + d) * 2 {
            let col = left + u;
            if !(0..self.pixels.width() as i32).contains(&col) {
                continue;
            }
            let from = peak + (u / 2 - d).max(d - 1 - u / 2);
            let edge = peak + w + d - (u / 2 - w).max(w - 1 - u / 2);
            let wall = if u < 2 * w { front } else { side };
            for v in from.max(0)..(edge + h).min(self.pixels.height() as i32) {
                self.pixels[(col as usize, v as usize)] = if v < edge { top } else { wall };
            }
        }
    }

    /// 两层抽屉机架。机箱之间留一道深色缝，面板上的灯和侧面通风槽按同一投影绘制。
    fn machine(&mut self, finish: Material) {
        self.block([-7, -5, 0], [14, 10, 3], INK);
        for z in [3, 15] {
            self.block([-8, -5, z], [16, 10, 11], finish);
            self.block([-7, 5, z + 2], [14, 1, 7], INK);
            for x in [-6, -4, -2, 0] {
                self.block([x, 6, z + 3], [1, 1, 4], STEEL);
            }
            self.block([3, 6, z + 4], [2, 1, 2], [0xffefa8, 0xffc56e, 0xd66743]);
            for y in [-3, -1, 1] {
                self.block([8, y, z + 2], [1, 1, 6], STEEL);
            }
            if z == 3 {
                self.block([-7, -4, 14], [14, 8, 1], STEEL);
            }
        }
        // 顶盖上的短条纹随机身透视收窄，小图仍能辨认机柜朝向。
        for y in [-3, -1, 1] {
            self.block([-5, y, 26], [7, 1, 1], STEEL);
        }
    }

    /// 冷杉从树干到树冠逐层收拢，背光面延续山体蓝绿色阴影。
    fn pine(&mut self, x: i32, y: i32, base: i32) {
        self.block(
            [x - 1, y - 1, base],
            [2, 2, 9],
            [0xb57d50, 0x865139, 0x53364a],
        );
        for (n, r, leaves) in [
            (6, 5, [0x4bba8e, 0x218071, 0x1a555c]),
            (12, 4, [0x6ed490, 0x389c74, 0x21696a]),
            (18, 3, [0x9fdf87, 0x49af78, 0x2e7d73]),
            (24, 1, [0xc0ed87, 0x86d373, 0x479f6d]),
        ] {
            self.block([x - r, y - r, base + n], [2 * r, 2 * r, 6], leaves);
        }
    }

    fn landscape(&mut self) {
        // 远处碎石和星点由几个独立的小立方体组成，在浅色主题也有明确轮廓。
        for [x, y, z, s] in [
            [-23, 5, 2, 3],
            [15, -17, 3, 3],
            [-19, 13, -8, 2],
            [21, -4, -2, 2],
            [4, 24, -2, 2],
        ] {
            self.block([x, y, z], [s, s, s], STEEL);
        }
        for [x, y, z] in [
            [-23, -4, 9],
            [7, -22, 19],
            [-15, 13, 26],
            [16, -15, 22],
            [-7, 24, 12],
        ] {
            self.block([x, y, z], [1, 1, 4], [0xffe8a8, 0xffbf75, 0xce8346]);
            self.block([x - 1, y, z + 1], [3, 1, 1], [0xffedc5, 0xffcb75, 0xe08d4a]);
        }
        // 从远到近铺出不规则的草地。邻近方块的岩层有不同厚度，前侧溪流越过岛沿形成瀑布。
        for x in -4_i32..4 {
            for y in -4_i32..4 {
                let distance = (2 * x + 1).abs() + (2 * y + 1).abs();
                if distance > 12 {
                    continue;
                }
                let (u, v) = (x * 4, y * 4);
                let variation = (x * 11 + y * 7 + x * y * 3).rem_euclid(5);
                let depth = 20 - distance + variation;
                let rock = if variation < 2 {
                    STEEL
                } else {
                    [0x526797, 0x34486f, 0x273656]
                };
                self.block([u, v, -depth], [4, 4, depth - 5], rock);
                self.block([u, v, -5], [4, 4, 3], [0xc48353, 0x945d49, 0x5f4052]);
                let grass = match variation {
                    0 | 1 => [0x9ed960, 0x76a948, 0x498467],
                    2 => [0xc1e774, 0x82bc53, 0x509069],
                    _ => [0xafe36b, 0x75b353, 0x438561],
                };
                self.block([u, v, -2], [4, 4, 2], grass);
            }
        }
        // 右岸至前缘的浅水。水柱和高光高低错开，避免水面形成一块平色。
        for [x, y, w, d] in [[8, 0, 8, 4], [4, 4, 12, 4], [4, 8, 8, 4], [4, 12, 8, 4]] {
            self.block([x, y, 0], [w, d, 1], [0x66def5, 0x37aadc, 0x3086bd]);
        }
        for (x, h) in [(4, 12), (6, 19), (8, 14), (10, 10)] {
            let water = if x % 4 == 0 {
                [0x9defff, 0x51c5eb, 0x339ed8]
            } else {
                [0x62d9f3, 0x339fd6, 0x3168b6]
            };
            self.block([x, 16, -h], [2, 1, h + 1], water);
        }
        for p in [[5, 10, 1], [9, 6, 1], [7, 16, -23]] {
            self.block(p, [2, 1, 1], [0xc0fcff, 0x8fe3ff, 0x52bde6]);
        }
        // 机柜背后保留树冠和小山，前景点缀草丛、花朵以及通往维护口的石板路。
        self.pine(-12, 0, 0);
        self.pine(6, -11, 2);
        self.pine(12, -4, -1);
        for x in [-5, -1] {
            for y in [7, 11] {
                self.block([x, y, 0], [3, 3, 1], [0xeedaa1, 0xc4a471, 0xab7959]);
            }
        }
        self.machine(CASES[0]);
        for [x, y] in [[-11, 6], [-8, 12], [2, 12], [12, 8], [-14, 3]] {
            self.block([x, y, 0], [2, 2, 3], [0xe6f797, 0x83ce57, 0x4ea16a]);
            self.block([x, y, 3], [1, 1, 2], [0xffdaa1, 0xff9357, 0xcc553d]);
        }
    }
}

/// 缓存键只包含固定图案和有限色号，服务端再多也不会为每条记录创建独立纹理。
fn draw(ui: &Ui, area: Rect, finish: Option<usize>) {
    if !ui.is_rect_visible(area) || !area.is_positive() {
        return;
    }
    let id = Id::new(("local-server-art", finish));
    let texture = ui
        .ctx()
        .data(|d| d.get_temp::<TextureHandle>(id))
        .unwrap_or_else(|| {
            let (size, origin) = if finish.is_some() {
                ([60, 56], [30, 40])
            } else {
                ([160, 112], [80, 60])
            };
            let mut canvas = Canvas {
                pixels: ColorImage::filled(size, Color32::TRANSPARENT),
                origin,
            };
            if let Some(i) = finish {
                canvas.machine(CASES[i]);
            } else {
                canvas.landscape();
            }
            let texture =
                ui.ctx()
                    .load_texture("server-island", canvas.pixels, TextureOptions::NEAREST);
            ui.ctx().data_mut(|d| d.insert_temp(id, texture.clone()));
            texture
        });
    // 保持等角轮廓和完整像素台阶。极窄或极矮窗口按短边缩放，不裁掉外侧的细节。
    let scale = (area.size() / texture.size_vec2()).min_elem();
    let target = Rect::from_center_size(area.center(), texture.size_vec2() * scale);
    ui.painter()
        .image(texture.id(), target, rect(0., 0., 1., 1.), Color32::WHITE);
}

pub(super) fn island(ui: &Ui, area: Rect) {
    draw(ui, area, None);
}

pub(super) fn rack(ui: &Ui, area: Rect, id: &str) {
    let index = id
        .bytes()
        .fold(0usize, |value, b| (value * 31 + b as usize) % CASES.len());
    draw(ui, area, Some(index));
}
