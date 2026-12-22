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
    lift: f32,
    seconds: f32,
    start: Option<Instant>,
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
        let mut area = Region::clipped(plan.area, scale, width, pixels.len() / width)?;
        // 快速折返从已显示帧接续，减小第二次起步的距离，避免连续切页重复下沉。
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
        // 进入和返回共用位移上限，保证短面板也只在自身区域内采样。
        let limit = area.height as f32 * 0.1;
        Some(Self {
            source,
            target,
            area,
            lift: (plan.lift * scale).clamp(-limit, limit)
                * if interrupted { 0.5 } else { 1. },
            seconds: plan.seconds * if interrupted { 0.88 } else { 1. },
            start: None,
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
        // 透明度和亚像素位移都已到达最终取整值时，不再额外请求视觉上相同的帧。
        self.sample(pixels, width, t)
    }

    fn sample(&self, pixels: &mut [u32], width: usize, t: f32) -> bool {
        // 亮度变化在前段完成，后段只让文字自然减速落位。整体画面不经过黑场或白场。
        let r = self.area;
        // 实例切换时没有全页位移，用完整时间交叠封面。其他页面仍为末段减速预留时间。
        let fade = if self.lift == 0. { t } else { (t * 1.45).min(1.) };
        let alpha = (256. * fade * fade * (3. - 2. * fade)).round() as u32;
        // 尾段将小于四分之一像素的位移平滑收敛到零，字形提早恢复锐利，静止后不再重复混合。
        let returning = self.lift < 0.;
        let offset = self.lift.abs() * (1. - t).powi(3);
        let offset = if offset < 0.25 { offset * (8. * offset - 16. * offset * offset) } else { offset };
        let rows = offset.floor() as usize;
        let fraction = (offset.fract() * 256.).round() as u32;
        for y in 0..r.height {
            let index = (r.y + y) * width + r.x;
            let output = &mut pixels[index..index + r.width];
            let old = &self.source[y * r.width..(y + 1) * r.width];
            // 相邻两条扫描线按位移的小数部分采样。低 DPI 下仍能在两行像素之间平滑移动。
            // 返回时从下方取样，进入时从上方取样。到达裁切边界就复制边缘行，
            // 不把相邻导航、标题或下载底栏的像素混入工作区。
            let available = if returning { r.height - 1 - y } else { y };
            let delta = rows.min(available) * width;
            let start = if returning { index + delta } else { index - delta };
            let first = &self.target[start..start + r.width];
            if alpha == 0 {
                output.copy_from_slice(old);
            } else if fraction == 0 || available <= rows {
                // 实例切换时工具栏、大面积共用背景通常一致，直接复制相同行，跳过逐通道计算。
                if alpha == 256 || old == first {
                    output.copy_from_slice(first);
                } else {
                    blend_row(output, old, first, alpha);
                }
            } else {
                let adjacent = if returning { start + width } else { start - width };
                let next = &self.target[adjacent..adjacent + r.width];
                if alpha == 256 {
                    blend_row(output, first, next, fraction);
                } else {
                    // 一次写入完成行间采样与新旧页面混合，减少高分屏下的内存往返。
                    for (((dst, &a), &b), &prev) in output.iter_mut().zip(first).zip(next).zip(old) {
                        *dst = mix(prev, mix(a, b, fraction), alpha);
                    }
                }
            }
        }
        alpha < 256 || rows > 0 || fraction > 0
    }
}

// GDI 的 BGRA 按两对独立通道同时插值。两份权重相加恒为 256，最大累加值不会跨越 16 位。
#[inline(always)]
fn mix(a: u32, b: u32, t: u32) -> u32 {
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

    #[test]
    fn interrupted_transition_continues_from_visible_pixels() {
        // 取画布中间的一块正文，边缘保留静止的标题栏和侧栏。
        let plan = Transition {
            area: egui::Rect::from_min_max(egui::pos2(2., 2.), egui::pos2(6., 14.)),
            seconds: 0.265,
            lift: 1.,
            priority: 3,
        };
        let mut frame = vec![0xff11_2233; 8 * 16];
        let mut blend = Blend::begin(None, &frame, 8, 1., plan).unwrap();
        blend.target.fill(0xfffc_fefe);
        blend.sample(&mut frame, 8, 0.35);
        assert_eq!(frame[0], 0xff11_2233);
        assert_ne!(frame[18], frame[0]);
        assert_ne!(frame[18], blend.target[18]);

        // 半途反向时复用目标缓冲，起点必须和屏幕完全一致，落点则精确等于新页。
        let visible = frame.clone();
        let reverse = Transition { lift: -1., ..plan };
        let mut back = Blend::begin(Some(blend), &frame, 8, 1., reverse).unwrap();
        back.target.fill(0xff11_2233);
        back.sample(&mut frame, 8, 0.);
        assert_eq!(frame, visible);
        // 最后一行必须钳在正文边界，下一行的亮色不应渗入画面。
        back.target[14 * 8 + 2] = 0xffff_ffff;
        back.sample(&mut frame, 8, 0.25);
        assert_eq!(frame[13 * 8 + 2], frame[12 * 8 + 2]);
        back.target[14 * 8 + 2] = frame[14 * 8 + 2];
        back.sample(&mut frame, 8, 1.);
        assert_eq!(frame, back.target);
    }
}
