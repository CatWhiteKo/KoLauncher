//! 每个目录只维护当前页的图标。原始图片由网络层缓存，这里复用已解码、已上传的缩略图。
use super::*;

// 首屏通常有多行。网络请求与图片解码共用四个名额，避免快速滚动时不断创建后台线程。
const PARALLEL: usize = 4;

#[derive(Default)]
pub(super) struct Icons {
    // 以实际地址识别图标。索引与官网可能共用一张图，也可能在核对后换成新的封面。
    textures: HashMap<String, Option<TextureHandle>>,
    pending: HashMap<String, Option<Task<ColorImage>>>,
}

impl Icons {
    pub(super) fn texture(&self, item: &packs::Project) -> Option<&TextureHandle> {
        self.textures.get(&item.icon)?.as_ref()
    }

    pub(super) fn pause(&mut self, keep_page: bool) {
        // 暂离整合包页时保留成功解码的图标。失败标记只在当前浏览期间生效，重新进入可重试。
        self.pending.clear();
        self.textures
            .retain(|_, image| keep_page && image.is_some());
    }

    pub(super) fn retain_page(&mut self, items: &[packs::Project]) {
        // 排序、筛选和翻页都可能有重叠项目。新列表确认后释放不再使用的纹理，避免跨页累积。
        self.textures
            .retain(|url, _| items.iter().any(|item| item.icon == *url));
    }

    pub(super) fn poll(&mut self, ctx: &Context) {
        self.pending.retain(|url, slot| {
            // 主动让位给其他可见行的请求不算下载失败，滚回来时仍可继续加载。
            let cancelled = slot.as_ref().is_some_and(|task| task.job.cancelled());
            let Some(result) = Task::take(slot) else {
                return true;
            };
            if !cancelled {
                let texture = result
                    .ok()
                    .map(|image| ctx.load_texture("项目缩略图", image, TextureOptions::LINEAR));
                self.textures.insert(url.clone(), texture);
            }
            false
        });
    }

    pub(super) fn load(&mut self, ctx: &Context, visible: &[packs::Project]) {
        // 有空位时让在途的旧图标自然完成。可见图标需要等待时，只取消已经滚出视口的请求。
        let missing = visible
            .iter()
            .filter(|item| {
                !item.icon.is_empty()
                    && !self.textures.contains_key(&item.icon)
                    && !self.pending.contains_key(&item.icon)
            })
            .take(PARALLEL)
            .count();
        if missing == 0 {
            return;
        }
        let active = self
            .pending
            .values()
            .flatten()
            .filter(|task| !task.job.cancelled())
            .count();
        let shortage = (missing + active).saturating_sub(PARALLEL);
        for task in self
            .pending
            .iter()
            .filter(|(url, _)| !visible.iter().any(|item| item.icon == url.as_str()))
            .filter_map(|(_, slot)| slot.as_ref())
            .filter(|task| !task.job.cancelled())
            .take(shortage)
        {
            task.job.cancel();
        }

        // 取消中的任务仍占用名额，直到 poll 确认退出。每轮只从最新视口取项目，不保存候选队列。
        for item in visible {
            if self.pending.len() >= PARALLEL {
                break;
            }
            if item.icon.is_empty()
                || self.textures.contains_key(&item.icon)
                || self.pending.contains_key(&item.icon)
            {
                continue;
            }
            let project = item.clone();
            let task = Task::start(ctx, "读取封面", move |job| {
                let data = packs::icon(&project, job)?;
                job.check()?;
                article::decode(&data, true, job)
            });
            self.pending.insert(item.icon.clone(), Some(task));
        }
    }
}
