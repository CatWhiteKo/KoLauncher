//! 实例库按实际工作区分配空间，不依赖系统是否将分屏窗口标为最大化。
use super::*;

/// 所有入口先完成排版再绘制。切换实例、读取到存档或 Java 版本时不会改变点击位置。
pub(super) struct Layout {
    pub view: Rect,
    pub landscape: Rect,
    pub heading: Rect,
    pub launch: Rect,
    pub tools: Rect,
    pub environment: Rect,
    pub worlds: Rect,
    pub shortcuts: Rect,
}

impl Layout {
    pub(super) fn measure(canvas: Rect, window_bottom: f32, sleeping: bool) -> Self {
        // 分栏依据整个窗口，任务条短暂出现时不切换布局。正文底边仍然严格避开任务条。
        let viewport_height = window_bottom - canvas.top();
        let inset = (canvas.width() * 0.044)
            .min(viewport_height * 0.055)
            .clamp(16., 64.);
        let width = (canvas.width() - inset * 2.).min(1660.);
        let available = canvas.height() - inset;
        // 常规窗口从下半区让出任务条，避免启动键随进度条跳动。极矮窗口再由上半区分担高度。
        let height = (viewport_height - inset).min(available + (available - 380.).max(0.));
        let gap = (height * 0.043).min(width * 0.06).clamp(12., 40.);
        let view = rect(
            canvas.center().x - width * 0.5,
            canvas.top(),
            width,
            available,
        );

        // 竖向分屏把余下高度交给两行内容；横向分屏需要足够宽度才能给三个栏目各留一整列。
        let portrait = height >= 700. && height > width * 1.08;
        let panoramic = width >= 1200. && canvas.width() > viewport_height * 2.22;
        let banner = if portrait {
            (height * 0.35).min(width * 0.40 + 108.).min(424.)
        } else if panoramic {
            (height * 0.49).min(426.)
        } else {
            (height * 0.44).min(444.)
        };
        // 保持右上角取景和双向渐隐。窄长窗口不纵向拉大图片，宽屏也不让山景侵入标题。
        let image_height = banner.min(canvas.width() * 0.46);
        let image_width = (canvas.width() * 0.74).min(image_height * 2.75);
        let landscape = canvas
            .with_min_x(canvas.right() - image_width)
            .with_max_y(canvas.top() + image_height);

        // 主按钮与标题共用起点，四个图文入口独占下一行。矮窗优先保证正文和点击高度。
        let tool_height = (height * 0.074).clamp(36., 58.);
        let separation = gap * 0.82;
        let baseline = if sleeping {
            // 休眠时没有运行参数和世界列表，让唤醒操作与压缩摘要一起靠近画布中段。
            height * 0.58
        } else {
            banner - tool_height * 0.5 - separation
        };
        let size = vec2(
            (width * 0.24).clamp(150., 230.),
            (height * 0.08).clamp(46., 62.),
        );
        let launch = Rect::from_min_size(pos2(view.left(), view.top() + baseline - size.y), size);
        let heading = view.with_max_y(launch.top() - (gap * 0.68).max(10.));
        let span = if sleeping { width.min(390.) } else { width };
        let tools = rect(view.left(), launch.bottom() + separation, span, tool_height);

        // 后续布局只依赖工具栏下沿，不依赖任何异步数据，避免内容填入时挤动其他入口。
        let lower = view.with_min_y(tools.bottom() + gap * 0.45);
        let (environment, worlds, shortcuts) = if panoramic {
            // 上下分屏的高度珍贵，运行参数改为紧凑方阵，旁边留出三条世界和两排工具的空间。
            let gutter = (width * 0.038).min(62.);
            let column = (width - 2. * gutter) / 3.;
            let environment = lower.with_max_x(lower.left() + column);
            let worlds = lower.shrink2(vec2(column + gutter, 0.));
            let shortcuts = lower.with_min_x(lower.right() - column);
            (environment, worlds, shortcuts)
        } else {
            // 纵向空间足够而每项偏窄时，将参数排成两行，恢复图标旁的名称和完整数值。
            let strip = if portrait && width < 688. && height >= 830. {
                (height * 0.15).clamp(136., 168.)
            } else {
                (height * 0.118).clamp(54., 100.)
            };
            let environment = lower.with_max_y(lower.top() + strip);
            let links = lower.with_min_y(environment.bottom() + gap * 0.75);
            let (worlds, shortcuts) = if portrait {
                // 左右分屏时先展示世界，再展示常用工具。为三行记录保留比两排工具更多的高度。
                let divider = links.top() + (links.height() - gap) * 0.55;
                (links.with_max_y(divider), links.with_min_y(divider + gap))
            } else {
                // 普通窗口与全屏沿用熟悉的双栏，左右栏目等宽且标题对齐。
                let gutter = (width * 0.062).clamp(22., 88.);
                let middle = links.center().x;
                (
                    links.with_max_x(middle - gutter * 0.5),
                    links.with_min_x(middle + gutter * 0.5),
                )
            };
            (environment, worlds, shortcuts)
        };
        Self {
            view,
            landscape,
            heading,
            launch,
            tools,
            environment,
            worlds,
            shortcuts,
        }
    }
}

#[test]
fn sections_fit_full_split_and_short_windows() {
    // 测量的是扣除实例侧栏和标题栏后的区域，同时覆盖普通、竖向、横向与最小窗口。
    for (width, height) in [(1592., 998.), (859., 1185.), (1928., 567.), (504., 448.)] {
        let canvas = rect(200., 52., width, height);
        let normal = Layout::measure(canvas, canvas.bottom(), false);
        let reserved = canvas.with_max_y(canvas.bottom() - 56.);
        let busy = Layout::measure(reserved, canvas.bottom(), false);
        // 任务条占位后所有热区仍在画布内，图文工具栏不与启动键、运行参数或下方栏目重叠。
        let regions = [
            busy.heading,
            busy.launch,
            busy.tools,
            busy.environment,
            busy.worlds,
            busy.shortcuts,
        ];
        for (index, region) in regions.iter().enumerate() {
            assert!(region.is_positive() && reserved.contains_rect(*region));
            assert!(
                regions[..index]
                    .iter()
                    .all(|other| !other.intersects(*region))
            );
        }
        assert!(busy.tools.top() > busy.launch.bottom());
        assert!(gallery::section(busy.worlds).1.height() >= 3. * 26.);
        if height >= 560. {
            assert_eq!(busy.launch, normal.launch);
            assert_eq!(busy.tools, normal.tools);
        }
    }
}
