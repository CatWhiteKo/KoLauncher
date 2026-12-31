//! 实例库按实际工作区分配空间，不依赖系统是否将分屏窗口标为最大化。
use super::*;
use crate::app::alerts::MAX_FOOTER;

// 一列至少容纳标题、间距和三个 24 点高的存档。窄高窗口叠放时另留两栏之间的空隙。
const MIN_SECTION: f32 = 100.;
const FOUR_TOOLS_WIDTH: f32 = 304.;

/// 主操作只由客户区决定。任务条、游戏时长、异步读到的实例数据都不能移动启动键。
pub(super) struct Layout {
    pub view: Rect,
    pub landscape: Rect,
    pub heading: Rect,
    pub launch: Rect,
    pub tools: Rect,
    lower: Rect,
    environment: Rect,
    portrait: bool,
}

/// 时长已经回到启动行，底边始终横排三个运行参数，分屏只改变世界与工具的排列。
pub(super) struct Details {
    pub environment: Rect,
    pub worlds: Rect,
    pub shortcuts: Rect,
    pub columns: usize,
}

impl Layout {
    pub(super) fn measure(canvas: Rect, window_bottom: f32, sleeping: bool) -> Self {
        // 用完整客户区选择分栏和主操作位置，实际可见下沿只用于避开下载、通知和它们的动画。
        let height = window_bottom - canvas.top();
        let inset = (canvas.width() * (42. / 1016.)).min(height * 0.075).clamp(16., 84.);
        let width = (canvas.width() - 2. * inset).min(1660.);
        let view = rect(canvas.center().x - width * 0.5, canvas.top(), width, canvas.height());
        let portrait = height >= 700. && height > width * 1.08;
        let minimum = if portrait { 2. * MIN_SECTION + 16. } else { MIN_SECTION + 4. };

        // 常规画布按 1016 × 738 的构图分给风景 492 点，最后 72 点直接承托操作行。
        // 竖屏限制放大倍数，避免只剩山谷的一条竖缝；休眠无需给下方的内容区预留空间。
        let stable = height - MAX_FOOTER;
        let stage = if sleeping {
            (height * 0.84).min(stable)
        } else {
            let desired = if portrait {
                (height * 0.56).min(canvas.width() * 0.70)
            } else {
                height * (492. / 738.)
            };
            // 极矮窗先借用风景上沿的留白，仍给底部三项配置各留一整行点击高度。
            desired.min((stable - minimum - 36.).max(148.))
        };
        let landscape = canvas.with_max_y(canvas.top() + stage);
        let band = instance_action_band(stage);
        let tool_height = band - ((band - 36.) / 9.).min(4.);
        let tools = view
            .with_max_x(if sleeping { view.right().min(view.left() + 390.) } else { view.right() })
            .with_min_y(landscape.bottom() - tool_height)
            .with_max_y(landscape.bottom());

        // 标题、组件行和主按钮共用左基线。短窗先收紧按钮下方留白，不缩小交互热区。
        let left = view.left() + 2.;
        let button_height = (stage * (55. / 492.)).clamp(40., 68.);
        let launch = rect(
            left,
            (canvas.top() + stage * (293. / 492.)).min(tools.top() - button_height - 6.),
            (width * (178. / 932.)).clamp(150., 222.),
            button_height,
        );
        let heading = view
            .with_min_x(left)
            .with_max_y(launch.top() - (stage * (30. / 492.)).clamp(5., 42.));

        // 下边线始终钉在可见客户区底部；任务条进出时先压缩栏目留白，再收紧参数行。
        let available = view.bottom() - landscape.bottom();
        let strip = (height * (57. / 738.)).clamp(36., 76.).min((available - minimum).max(36.));
        let environment = view.with_min_y(view.bottom() - strip);
        let lower = view.with_min_y(landscape.bottom()).with_max_y(environment.top());
        Self {
            view,
            landscape,
            heading,
            launch,
            tools,
            lower,
            environment,
            portrait,
        }
    }

    /// 两道分隔线之间只铺工具底板，世界列表与运行参数都直接用画布色。
    pub(super) fn details(&self) -> Details {
        let lower = self.lower;
        let (worlds, shortcuts) = if self.portrait {
            // 竖屏用同一条中线分配两栏，标题和列表之间的间距由各自的实际行高决定。
            let pad = ((lower.height() - 2. * MIN_SECTION) * 0.16).clamp(4., 40.);
            let both = lower.shrink2(vec2(0., pad));
            (
                both.with_max_y(both.center().y - pad),
                both.with_min_y(both.center().y + pad),
            )
        } else {
            // 常规窗口按 1.06 : 1 分给世界与工具，缩放时两栏共享相同的标题与列表基线。
            let pad = ((lower.height() - MIN_SECTION) * 0.25).clamp(2., 40.);
            let both = lower.shrink2(vec2(0., pad));
            let gap = (both.width() * (58. / 932.)).clamp(16., 86.);
            let split = both.right() - (both.width() - gap) / 2.06;
            (both.with_max_x(split - gap), both.with_min_x(split))
        };
        // 固定四个工具的顺序与键盘焦点。只依据净宽换列，底栏动画不会触发重排。
        let columns = if shortcuts.width() >= FOUR_TOOLS_WIDTH { 4 } else { 2 };
        Details {
            environment: self.environment,
            worlds,
            shortcuts,
            columns,
        }
    }
}

#[test]
fn sections_fit_full_split_and_short_windows() {
    // 参考画布、全屏、竖半屏、横半屏、原本因底栏换行的窗口，以及最小客户区。
    for (width, height) in [
        (1016., 738.),
        (1592., 998.),
        (745., 1006.),
        (859., 1185.),
        (1928., 567.),
        (1084., 526.),
        (504., 388.),
    ] {
        let canvas = rect(200., 52., width, height);
        let normal = Layout::measure(canvas, canvas.bottom(), false);
        // 校验参考图中的裁剪边界和按钮锚点，不能退回右上角小幅横幅。
        if width == 1016. {
            assert!((normal.landscape.height() - 492.).abs() < 0.01);
            assert!((normal.launch.min - canvas.min - vec2(44., 293.)).length() < 0.01);
            assert!((normal.launch.size() - vec2(178., 55.)).length() < 0.01);
            assert!((normal.details().environment.height() - 57.).abs() < 0.01);
        }
        for footer in [0., 36., 56., MAX_FOOTER] {
            let reserved = canvas.with_max_y(canvas.bottom() - footer);
            let busy = Layout::measure(reserved, canvas.bottom(), false);
            // 底栏不移动主操作和地标；风景直达工具行下沿，三项配置始终在两栏下方。
            assert_eq!(busy.launch, normal.launch);
            assert_eq!(busy.tools, normal.tools);
            assert_eq!(busy.landscape, normal.landscape);
            assert_eq!(busy.landscape.x_range(), reserved.x_range());
            assert_eq!(busy.landscape.bottom(), busy.tools.bottom());
            let details = busy.details();
            assert_eq!(details.environment.bottom(), reserved.bottom());
            assert!(details.environment.top() > details.worlds.bottom());
            assert!(details.environment.top() > details.shortcuts.bottom());
            assert_eq!(normal.details().columns, details.columns);
            assert!(matches!(details.columns, 2 | 4));
            let tools = gallery::section(details.shortcuts).1;
            assert!(tools.height() / (4 / details.columns) as f32 >= 32.);
            assert!(tools.width() / details.columns as f32 >= 72.);
            let regions = [
                busy.heading,
                busy.launch,
                busy.tools,
                details.environment,
                details.worlds,
                details.shortcuts,
            ];
            for (index, region) in regions.iter().enumerate() {
                assert!(region.is_positive() && reserved.contains_rect(*region));
                assert!(
                    regions[..index]
                        .iter()
                        .all(|other| !other.intersects(*region))
                );
            }
            assert!(gallery::section(details.worlds).1.height() >= 3. * 24.);
            if !busy.portrait {
                assert_eq!(details.worlds.y_range(), details.shortcuts.y_range());
            }
        }
    }
}
