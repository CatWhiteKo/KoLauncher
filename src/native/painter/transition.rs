//! 页面切换只混合已栅格化的像素。旧页不再执行任何 UI 代码，下一页只重绘数据发生变化的区域。
use super::damage::Region;
use crate::design::liquid::Transition;
use std::time::Instant;

/// 主位图始终是上一次实际提交的画面，转场过程中额外保存起点和仍在更新的目标。
/// 中途切往第三页时用主位图重置起点，不会闪回上一页，也不会形成历史帧队列。
pub(super) struct Blend {
    source: Vec<u32>,
    pub target: Vec<u32>,
    pub area: Region,
    // 各行入场的时间差，与窗口分辨率无关。整个交接始终按相同坐标读写。
    stagger: f32,
    seconds: f32,
    start: Option<Instant>,
    // 上一次提交的时间位置用来跳过已经落定的行，不积攒历史位图。
    progress: f32,
}

impl Region {
    // 转场中遇到窗口外的区域时提前裁切，保证后续逐行访问永远落在位图内。
    fn clipped(rect: egui::Rect, scale: f32, width: usize, height: usize) -> Option<Self> {
        let px = |p: f32| (p * scale).round() as usize;
        let x = px(rect.left());
        let y = px(rect.top());
        let right = px(rect.right()).min(width);
        let bottom = px(rect.bottom()).min(height);
        if x >= right || y >= bottom {
            return None;
        }
        Some(Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        })
    }

    pub(super) fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self {
            x,
            y,
            width: (self.x + self.width).max(other.x + other.width) - x,
            height: (self.y + self.height).max(other.y + other.height) - y,
        }
    }
}

impl Blend {
    pub fn begin(
        previous: Option<Self>,
        pixels: &[u32],
        width: usize,
        scale: f32,
        plan: Transition,
    ) -> Option<Self> {
        // 子页的狭窄裁剪框可能在物理像素取整后变空，此时不能丢掉上一场仍在播放的交叠。
        let Some(mut area) = Region::clipped(plan.area, scale, width, pixels.len() / width) else {
            return previous;
        };
        // 快速折返时从已经显示的颜色接续，缩短第二次的等待，避免连续点击时出现拖尾。
        let interrupted = previous.is_some();
        // 新请求可能只改变子页。旧过渡尚未结束的部分也需要抵达最终状态。
        let (mut source, target) = if let Some(prev) = previous {
            area = area.union(prev.area);
            (prev.source, prev.target)
        } else {
            (Vec::new(), pixels.to_vec())
        };
        source.clear();
        source.reserve(area.width * area.height);
        for row in pixels.chunks_exact(width).skip(area.y).take(area.height) {
            source.extend_from_slice(&row[area.x..area.x + area.width]);
        }
        // 只调整交接时间，DPI 缩放只用于计算裁切框，不再影响画面中的任一像素位置。
        Some(Self {
            source,
            target,
            area,
            stagger: plan.passage.stagger() * if interrupted { 0.5 } else { 1. },
            seconds: plan.passage.seconds() * if interrupted { 0.84 } else { 1. },
            start: None,
            progress: 0.,
        })
    }

    /// 只在主画面发生实质变化时写回目标的脏区。标题栏、其他控件及底栏照常接受输入。
    pub fn draw(&mut self, pixels: &mut [u32], width: usize, dirty: Option<Region>) -> bool {
        if let Some(r) = dirty {
            for y in r.y..r.y + r.height {
                let row = y * width;
                let end = r.x + r.width;
                let mut copy = |left: usize, right: usize| {
                    if left < right {
                        let span = row + left..row + right;
                        pixels[span.clone()].copy_from_slice(&self.target[span]);
                    }
                };
                // 过渡区内的像素由下面的采样一次写完，只在两侧直接更新不参与过渡的控件。
                if y < self.area.y || y >= self.area.y + self.area.height {
                    copy(r.x, end);
                } else {
                    copy(r.x, end.min(self.area.x));
                    copy(r.x.max(self.area.x + self.area.width), end);
                }
            }
        }
        // 新页面首次排版、上传纹理和绘制的时间不计入播放进度，首帧与旧画面严格衔接。
        let start = self.start.get_or_insert_with(Instant::now);
        let t = (start.elapsed().as_secs_f32() / self.seconds).min(1.);
        // 最后一行的颜色达到目标后不再额外请求相同画面。
        self.sample(pixels, width, t, dirty)
    }

    fn sample(
        &mut self,
        pixels: &mut [u32],
        width: usize,
        progress: f32,
        dirty: Option<Region>,
    ) -> bool {
        use rayon::prelude::*;

        // 源帧、目标帧和实际位图始终使用同一屏幕坐标，只把不同扫描线分派给不同绘制线程。
        let area = self.area;
        let spread = self.stagger.abs();
        let last = area.height.saturating_sub(1);
        let delay = spread / last.max(1) as f32;
        let duration = 1. - spread;
        let previous = std::mem::replace(&mut self.progress, progress);
        let paint = |(row, line): (usize, &mut [u32])| {
            // 一整行只求一次权重。起点就是当前显示内容；已到终点的行只响应后续真实交互。
            let order = if self.stagger < 0. { last - row } else { row };
            let start = order as f32 * delay;
            let screen_row = area.y + row;
            let updated = dirty.is_some_and(|patch| {
                screen_row >= patch.y
                    && screen_row < patch.y + patch.height
                    && patch.x < area.x + area.width
                    && patch.x + patch.width > area.x
            });
            if progress <= start || (previous >= start + duration && !updated) {
                return;
            }
            let index = screen_row * width + area.x;
            let output = &mut line[area.x..area.x + area.width];
            let origin = row * area.width;
            let old = &self.source[origin..origin + area.width];
            let new = &self.target[index..index + area.width];
            // 没动过的山脊和天空无需反复写回。若目标刚恢复到旧色，仍要清掉上帧残留的中间色。
            if old == new {
                if updated {
                    output.copy_from_slice(new);
                }
                return;
            }
            let phase = ((progress - start) / duration).min(1.);
            let weight = (256. * phase * phase * (3. - 2. * phase)).round() as u32;
            if weight == 256 {
                output.copy_from_slice(new);
            } else if weight != 0 {
                blend_row(output, old, new, weight);
            }
        };
        let rows = &mut pixels[area.y * width..(area.y + area.height) * width];
        if let Some(pool) = super::workers(area) {
            // 让每批线程处理连续的多行，不为每个像素或每行创建独立任务。
            pool.install(|| {
                rows.par_chunks_mut(width)
                    .enumerate()
                    .with_min_len(24)
                    .for_each(paint)
            });
        } else {
            rows.chunks_exact_mut(width).enumerate().for_each(paint);
        }
        progress < 1.
    }
}

// GDI 的 BGRA 按两对独立通道同时插值。两份权重相加恒为 256，最大累加值不会跨越 16 位。
#[inline(always)]
pub(super) fn mix(a: u32, b: u32, t: u32) -> u32 {
    const MASK: u32 = 0x00ff_00ff;
    let pair = |x, y| ((x & MASK) * (256 - t) + (y & MASK) * t + 0x0080_0080) >> 8 & MASK;
    pair(a, b) | pair(a >> 8, b >> 8) << 8
}

fn blend_row(output: &mut [u32], a: &[u32], b: &[u32], weight: u32) {
    // 三个连续切片按相同步长遍历，允许编译器直接向量化，不需要每像素采样纹理或计算几何。
    for ((dst, &left), &right) in output.iter_mut().zip(a).zip(b) {
        *dst = mix(left, right, weight);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design::liquid::Passage;

    #[test]
    fn scene_transition_keeps_matching_pixels_and_reverses_the_order() {
        // 背景每行都有不同色值，位移或相邻行插值都会破坏它。只替换中间两列模拟页面文字。
        let background: Vec<u32> = (0..128)
            .map(|index| 0xff00_0000 + index * 0x010203)
            .collect();
        for returning in [false, true] {
            let plan = Transition {
                area: egui::Rect::from_min_max(egui::pos2(2., 2.), egui::pos2(6., 14.)),
                passage: Passage::Workspace { returning },
            };
            let mut frame = background.clone();
            let mut target = background.clone();
            for row in 2..14 {
                let index = row * 8 + 3;
                frame[index..index + 2].fill(0xff00_0000);
                target[index..index + 2].fill(0xffff_ffff);
            }
            // 从实际可见的黑色文字开始，检查首帧、半程方向和末帧；左右两侧的风景始终逐像素相等。
            let start = frame.clone();
            let mut blend = Blend::begin(None, &frame, 8, 1., plan).unwrap();
            blend.target = target;
            assert!(blend.sample(&mut frame, 8, 0., None));
            assert_eq!(frame, start);
            assert!(blend.sample(&mut frame, 8, 0.5, None));
            for (index, pixel) in frame.iter().enumerate() {
                if start[index] == blend.target[index] {
                    assert_eq!(*pixel, background[index]);
                } else {
                    assert!(*pixel > start[index] && *pixel < blend.target[index]);
                }
            }
            assert_eq!(frame[2 * 8 + 3] < frame[13 * 8 + 3], returning);
            assert!(!blend.sample(&mut frame, 8, 1., None));
            assert_eq!(frame, blend.target);
        }
    }

    #[test]
    fn interrupted_transition_continues_from_visible_pixels() {
        // 取画布中间的一块正文，边缘保留静止的标题栏和侧栏。
        let plan = Transition {
            area: egui::Rect::from_min_max(egui::pos2(2., 2.), egui::pos2(6., 14.)),
            passage: Passage::Workspace { returning: false },
        };
        let mut frame = vec![0xff11_2233; 8 * 16];
        let mut blend = Blend::begin(None, &frame, 8, 1., plan).unwrap();
        blend.target.fill(0xfffc_fefe);
        blend.sample(&mut frame, 8, 0.35, None);
        assert_eq!(frame[0], 0xff11_2233);
        assert_ne!(frame[18], frame[0]);
        assert_ne!(frame[18], blend.target[18]);

        // 半途反向时复用目标缓冲，起点必须和屏幕完全一致，落点则精确等于新页。
        let visible = frame.clone();
        let reverse = Transition {
            passage: Passage::Workspace { returning: true },
            ..plan
        };
        let mut back = Blend::begin(Some(blend), &frame, 8, 1., reverse).unwrap();
        back.target.fill(0xff11_2233);
        back.sample(&mut frame, 8, 0., None);
        assert_eq!(frame, visible);
        // 最后一行不应受到裁剪范围外的亮色影响；比较同一行的两个相同目标。
        back.target[14 * 8 + 2] = 0xffff_ffff;
        back.sample(&mut frame, 8, 0.25, None);
        assert_eq!(frame[13 * 8 + 2], frame[13 * 8 + 3]);
        back.target[14 * 8 + 2] = frame[14 * 8 + 2];
        back.sample(&mut frame, 8, 1., None);
        assert_eq!(frame, back.target);
    }
}
