//! 角色首页只在文字和操作背后收光。光区跟随真实控件，不再按宽窄窗套用两张矩形遮罩。
use super::*;

/// 用连续的曲面收住光区。横竖半径分别跟随控件宽高，不在标题下方留下齐平的暗边。
#[derive(Clone, Copy, PartialEq)]
struct Pool {
    center: Pos2,
    radius: Vec2,
    strength: f32,
}

impl Pool {
    fn coverage(&self, point: Pos2) -> f32 {
        // 四次曲线在中心较平，能同时托住靠边和靠内的字。到外沿时亮度和斜率一起归零。
        let offset = (point - self.center) / self.radius;
        let square = offset * offset;
        // 交叉项把横、竖两段衰减接成弧线，尤其在浅色天空中避免出现近似直角的阴影。
        let falloff = (1. - square.length_sq() - 0.45 * square.x * square.y).max(0.);
        self.strength * falloff * falloff
    }
}

/// 仅记录实际影响边缘的几何。角色呼吸、转头或拖动人物大小不会使静态风景重新生成。
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Surround {
    pub(super) area: Rect,
    pools: [Option<Pool>; 5],
}

impl Launcher {
    pub(super) fn scene_surround(
        &self,
        ui: &Ui,
        area: Rect,
        layout: &Layout,
        searching: bool,
        bound: bool,
    ) -> Surround {
        // 用逻辑点约束衰减半径。小窗口给文字留对比度，大屏不让侧栏无限向人物扩散。
        let spread = vec2(
            (area.width() * 0.17).clamp(118., 270.),
            (area.height() * 0.22).clamp(100., 230.),
        );
        let [brand, actions] = self.scene_mast(ui, area);
        let header = |center: Pos2, region: Rect| Pool {
            center,
            radius: vec2(
                region.width() + spread.x * 1.55,
                region.height() + spread.y * 0.69,
            ),
            strength: 0.80,
        };

        // 按本帧实际可见的行数收住下沿，展开搜索时再包含输入框。空库不留悬空的暗色侧栏。
        let empty = self.lib.instances.is_empty();
        let rail = (!empty).then(|| {
            let rows = self.sidebar.match_count as f32 * IndexStyle::Character.step(ui);
            let height = (index::scene_header(searching) + rows).min(layout.rail.height());
            let band = layout.rail.with_max_y(layout.rail.top() + height);
            Pool {
                center: pos2(area.left(), band.center().y),
                radius: vec2(band.right() - area.left(), height * 0.5) + spread * 0.86,
                strength: 0.98,
            }
        });

        // 无匹配时只有右下提示。空库的导入键与休眠实例的更多键只占左下角第一格。
        let current = self
            .lib
            .instance(&self.current)
            .filter(|_| !self.sidebar.filtered_out);
        let tools = if empty || current.is_some_and(|item| item.sleeping()) {
            Some(layout.first_tool())
        } else {
            current.map(|_| layout.tools)
        };
        let tools = tools.map(|region| Pool {
            center: area.left_bottom(),
            radius: (region.right_top() - area.left_bottom()).abs() + spread,
            strength: 0.91,
        });

        // 金色实心按钮只要一层很轻的衬底；绑定的账号标签和没有匹配项时的白字需要更多对比度。
        let hint = !empty && current.is_none();
        let bound = bound && current.is_some();
        let action = if bound {
            layout.binding().left_top()
        } else {
            layout.launch.left_top()
        };
        let launch = Pool {
            center: area.right_bottom(),
            radius: area.right_bottom() - action + spread,
            strength: if hint {
                0.96
            } else if bound {
                0.78
            } else {
                0.60
            },
        };
        Surround {
            // 光区中心跟随实际控件，网格坐标则始终跟随整窗原片。底栏进出只改变裁切，不改镜头。
            area: ui.ctx().content_rect(),
            pools: [
                Some(header(area.left_top(), brand)),
                Some(header(area.right_top(), actions)),
                rail,
                tools,
                Some(launch),
            ],
        }
    }
}

impl Surround {
    /// 二级页没有人物页的左右按钮簇。顶部仅保护实际导航，服务端空库额外为左侧标题和操作收光。
    pub(super) fn workspace(
        area: Rect,
        main: bool,
        settings: bool,
        sources: bool,
        server: bool,
    ) -> Self {
        // 两端分别托住标题、账号和窗口控制。衣柜与登录没有中间导航，允许天光穿过顶部中央。
        let width = area.width();
        let height = (area.height() * 0.2).clamp(126., 192.);
        let cap = |center: Pos2, span: f32, extra: f32| Pool {
            center,
            radius: vec2(span.min(width), height + extra),
            strength: 0.84,
        };
        // 设置的正文标题和下载来源位于第二行。只把它们所在的一侧延长，不给全窗套一条暗带。
        let heading = if settings || sources {
            cap(area.left_top(), (width * 0.58).clamp(674., 940.), 102.)
        } else {
            cap(area.left_top(), (width * 0.34).clamp(354., 590.), 0.)
        };
        let buttons = cap(
            area.right_top(),
            if main {
                (width * 0.43).clamp(524., 740.)
            } else {
                323.
            },
            if settings || sources { 84. } else { 0. },
        );
        let tabs = main.then(|| {
            cap(
                area.center_top(),
                (width * 0.44).clamp(378., 654.),
                if sources { 84. } else { 0. },
            )
        });
        // 设置目录直接浮在山谷中，左侧保留一整列稳定的阅读光区，不再另画一堵实色侧墙。
        let directory = settings.then(|| Pool {
            center: area.left_center(),
            radius: vec2((width * 0.395).clamp(396., 562.), area.height() * 1.34),
            strength: 0.91,
        });
        let introduction = server.then(|| Pool {
            center: area.left_center(),
            radius: vec2((area.width() * 0.78).max(640.), area.height() * 0.85),
            strength: 0.88,
        });
        Self {
            area,
            pools: [Some(heading), Some(buttons), tabs, introduction, directory],
        }
    }

    /// 空白边缘只留一层很浅的镜头暗角。两端光区各自消散，天空、雪地与脚下反光可以一直延伸到窗边。
    pub(super) fn coverage(&self, point: Pos2) -> f32 {
        let radius = ((point - self.area.center()) / self.area.size()).abs() * 2.;
        let rim = 0.38 * radius.x.powi(12)
            + 0.36 * radius.y.powi(10)
            + 0.17 * (radius.x * radius.y).powi(4);
        // 合并透光率而不是叠黑色；相邻区域交汇时没有接缝，小窗也不出现超过原色范围的黑块。
        let through = self
            .pools
            .iter()
            .flatten()
            .fold(1. - rim, |light, pool| light * (1. - pool.coverage(point)));
        1. - through
    }
}

/// 一次处理当前照片的柔焦小图。保留暖灯与冷天光的色相，只压缩过亮的云、雪和光源，不把夜景涂黑。
pub(super) fn tone(source: &ColorImage) -> ColorImage {
    let mut result = source.clone();
    for pixel in &mut result.pixels {
        // 小图已预乘透明度。按可见亮度调节增益，透明背景下的白字也有稳定的深蓝衬色。
        let [red, green, blue, alpha] = pixel.to_array().map(f32::from);
        let light = (red * 0.2126 + green * 0.7152 + blue * 0.0722) / 255.;
        let gain = 0.63 / (1. + 4.8 * light);
        let ink = 1. - gain * alpha / 255.;
        *pixel = Color32::from_rgb(
            (red * gain + 7. * ink).round() as u8,
            (green * gain + 18. * ink).round() as u8,
            (blue * gain + 37. * ink).round() as u8,
        );
    }
    result
}
