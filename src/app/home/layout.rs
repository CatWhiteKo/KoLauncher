//! 实例库按实际工作区分配空间，不依赖系统是否将分屏窗口标为最大化。
use super::*;
use crate::app::alerts::MAX_FOOTER;

// 两行文字不再预留装饰图标列。按最长的常见参数和四个独立按钮估算换行边界。
const FIELD_WIDTH: f32 = 122.;
const FOUR_TOOLS_WIDTH: f32 = 304.;

/// 首屏主操作只与客户区有关。读取存档、切换参数项数和底栏进出均不移动启动按钮。
pub(super) struct Layout {
    pub view: Rect,
    pub landscape: Rect,
    pub heading: Rect,
    pub launch: Rect,
    pub tools: Rect,
    lower: Rect,
    stable_bottom: f32,
    portrait: bool,
    panoramic: bool,
    gap: f32,
    height: f32,
}

/// 下半区分别记录实际可用矩形和稳定列数；任务条只压缩间距，不重新排列工具。
pub(super) struct Details {
    pub environment: Rect,
    pub fields: usize,
    pub worlds: Rect,
    pub shortcuts: Rect,
    pub columns: usize,
}

impl Layout {
    pub(super) fn measure(canvas: Rect, window_bottom: f32, sleeping: bool) -> Self {
        // 分栏依据整个窗口，任务条短暂出现时不切换布局。正文底边仍然严格避开任务条。
        let viewport_height = window_bottom - canvas.top();
        let inset = (canvas.width() * 0.044)
            .min(viewport_height * 0.055)
            .clamp(16., 64.);
        let width = (canvas.width() - inset * 2.).min(1660.);
        // 最小窗口优先借用外边距。按两行底栏的最大占位保护下半区，再额外留出像素对齐的尾差。
        let bottom_pad = ((viewport_height - 330.) * 0.11).clamp(6., inset);
        let height = viewport_height - bottom_pad;
        // 底栏先占用原有下边距，余下内容才需要压缩。短消息在宽屏上通常不会造成任何位移。
        let footer_pad = 6.;
        let stable_bottom = window_bottom - MAX_FOOTER - footer_pad - 1.;
        let gap = ((height - 310.) * 0.08).min(height * 0.043).clamp(6., 40.);
        let view = rect(
            canvas.center().x - width * 0.5,
            canvas.top(),
            width,
            height.min(canvas.height() - footer_pad),
        );

        // 竖向分屏把余下高度交给两行内容；横向分屏需要足够宽度才能给三个栏目各留一整列。
        let portrait = height >= 700. && height > width * 1.08;
        let panoramic = width >= 1200. && canvas.width() > viewport_height * 2.22;
        let desired = if portrait {
            (height * 0.35).min(width * 0.40 + 108.).min(424.)
        } else if panoramic {
            (height * 0.49).min(426.)
        } else {
            (height * 0.44).min(444.)
        };
        let tool_height = (height * 0.074).clamp(36., 58.);
        // 下部至少可以容纳三个存档热区。横向三栏直接并排，不必另留一排运行参数。
        let strip = if panoramic {
            0.
        } else {
            strip_height(height) + gap * 0.75
        };
        let limit = stable_bottom - view.top() - strip - 102. - gap * 0.45 - tool_height * 0.5;
        let banner = desired.min(limit);
        // 保持右上角取景和双向渐隐。窄长窗口不纵向拉大图片，宽屏也不让山景侵入标题。
        let image_height = banner.min(canvas.width() * 0.46);
        let image_width = (canvas.width() * 0.74).min(image_height * 2.75);
        let landscape = canvas
            .with_min_x(canvas.right() - image_width)
            .with_max_y(canvas.top() + image_height);

        // 主按钮与标题共用起点，四个图文入口独占下一行。矮窗优先保证正文和点击高度。
        let separation = gap * 0.82;
        let baseline = if sleeping {
            // 休眠时没有运行参数和世界列表，让唤醒操作与压缩摘要一起靠近画布中段。
            height * 0.58
        } else {
            banner - tool_height * 0.5 - separation
        };
        let size = vec2(
            (width * 0.24).clamp(150., 230.),
            (height * 0.08).clamp((height * 0.105).clamp(40., 46.), 62.),
        );
        let launch = Rect::from_min_size(pos2(view.left(), view.top() + baseline - size.y), size);
        let heading = view.with_max_y(launch.top() - (gap * 0.68).max(4.));
        let span = if sleeping { width.min(390.) } else { width };
        let tools = rect(view.left(), launch.bottom() + separation, span, tool_height);

        // 工具栏下沿是动态内容的唯一锚点，异步填入数据不反向影响封面或主操作。
        let lower = view.with_min_y(tools.bottom() + gap * 0.45);
        Self {
            view,
            landscape,
            heading,
            launch,
            tools,
            lower,
            stable_bottom,
            portrait,
            panoramic,
            gap,
            height,
        }
    }

    /// 栏目位置只取决于窗口。实例内容仅决定参数带内部的排法，不参与下方工作区分栏。
    pub(super) fn details(&self, count: usize) -> Details {
        let lower = self.lower;
        let width = lower.width();
        let gap = self.gap;
        let stable = self.stable_bottom - lower.top();
        if self.panoramic {
            // 上下分屏时先排成名称与值左右对齐的清单。矮窗再改成两列或三列，
            // 只看底栏完全展开时的高度，不因 Java 探测结果或翻译长度来回改排。
            let gutter = (width * 0.038).min(62.);
            let column = (width - 2. * gutter) / 3.;
            let fields = if stable >= count as f32 * 40. {
                1
            } else if count == 4 {
                2
            } else {
                3
            };
            let columns = tool_columns(column, stable);
            // 同一条基线约束三个栏目，避免统计开关或底栏把其中一列单独拉长。
            let lower = section_area(lower, stable, columns);
            return Details {
                environment: lower.with_max_x(lower.left() + column),
                fields,
                worlds: lower.shrink2(vec2(column + gutter, 0.)),
                shortcuts: lower.with_min_x(lower.right() - column),
                columns,
            };
        }

        // 始终按四项的最小宽度确定参数带高度。只有三项时仍然横排，异步读到 Java
        // 版本或首次出现游玩时长也不会改变世界标题、目录和常用工具的位置。
        let minimum_links = if self.portrait { 2. * 106. + gap } else { 106. };
        let room = stable - minimum_links - gap * 0.75;
        let wrap = width < FIELD_WIDTH * 4. && room >= 108.;
        let strip = if wrap {
            (self.height * 0.14).clamp(108., 136.).min(room)
        } else {
            strip_height(self.height)
        };
        let environment = lower.with_max_y(lower.top() + strip);
        let links = lower.with_min_y(environment.bottom() + gap * 0.75);
        let budget = self.stable_bottom - links.top();
        let (worlds, shortcuts, columns) = if self.portrait {
            // 竖屏按最拥挤状态固定分界，世界列表、快捷图标的命中区都不跟随底部动画来回移动。
            let world_height = ((budget - gap) * 0.55).max(102.);
            let divider = links.top() + world_height;
            let reserved = budget - world_height - gap;
            let columns = tool_columns(width, reserved);
            (
                links.with_max_y(divider),
                section_area(links.with_min_y(divider + gap), reserved, columns),
                columns,
            )
        } else {
            // 常规窗口固定等宽双栏，共用标题、内容区上下沿。空存档、读取中和真实存档
            // 只替换左栏内容，切换实例时无需缓存或猜测下一次磁盘查询的结果。
            let gutter = (width * 0.036).clamp(16., 40.);
            let column = (width - gutter) * 0.5;
            let columns = tool_columns(column, budget);
            let links = section_area(links, budget, columns);
            (
                links.with_max_x(links.left() + column),
                links.with_min_x(links.right() - column),
                columns,
            )
        };
        Details {
            environment,
            fields: if wrap && count == 4 { 2 } else { count },
            worlds,
            shortcuts,
            columns,
        }
    }
}

/// 参数名和数值各占一行，省下的高度留给最近世界和工具区。
fn strip_height(height: f32) -> f32 {
    (height * 0.10).clamp(48., 82.)
}

/// 只看底栏完全展开后的保底面积，不能按当前动画帧的剩余高度切换列数。
fn tool_columns(width: f32, reserved: f32) -> usize {
    let (_, body) = gallery::section(rect(0., 0., width, reserved));
    if body.height() < 118. && width >= FOUR_TOOLS_WIDTH {
        4
    } else {
        2
    }
}

/// 普通窗口给三条存档与紧凑统计留出空间；矮窗最多借用当前未占用的底栏，绝不越界。
fn section_area(area: Rect, reserved: f32, columns: usize) -> Rect {
    let target = if columns == 4 { 164. } else { 224. };
    area.with_max_y(area.bottom().min(area.top() + reserved.max(target)))
}

#[test]
fn sections_fit_full_split_and_short_windows() {
    // 同时检查全屏、竖半屏、横半屏、原本因底栏换行的窗口，以及最小客户区。
    for (width, height) in [
        (1592., 998.),
        (745., 1006.),
        (859., 1185.),
        (1928., 567.),
        (1084., 526.),
        (504., 388.),
    ] {
        let canvas = rect(200., 52., width, height);
        let normal = Layout::measure(canvas, canvas.bottom(), false);
        for footer in [36., 56., MAX_FOOTER] {
            let reserved = canvas.with_max_y(canvas.bottom() - footer);
            let busy = Layout::measure(reserved, canvas.bottom(), false);
            // 提示单独出现、下载出现和两者并存时，主按钮和图文工具栏完全不动。
            assert_eq!(busy.launch, normal.launch);
            assert_eq!(busy.tools, normal.tools);
            // 显示时长只改变参数栏内部的排列；四个工具在最矮窗口也不会被底栏挤出。
            let reference = busy.details(3);
            for count in [3, 4] {
                let details = busy.details(count);
                let initial = normal.details(count);
                assert!(matches!(details.columns, 2 | 4));
                assert_eq!(count % details.fields, 0);
                let tools = gallery::section(details.shortcuts).1;
                assert!(tools.height() / (4 / details.columns) as f32 >= 32.);
                assert!(tools.width() / details.columns as f32 >= 72.);
                assert_eq!(reference.environment, details.environment);
                assert_eq!(reference.worlds, details.worlds);
                assert_eq!(reference.shortcuts, details.shortcuts);
                assert_eq!(reference.columns, details.columns);
                assert_eq!(initial.columns, details.columns);
                assert_eq!(initial.fields, details.fields);
                if initial.shortcuts.bottom() <= busy.stable_bottom {
                    assert_eq!(initial.shortcuts, details.shortcuts);
                }
                if busy.portrait && count == 3 {
                    assert_eq!(details.fields, 3);
                }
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
}
