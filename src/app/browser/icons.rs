//! 当前页复用已上传的纹理，目录再次打开时从本地还原已解码的缩略图。
use super::*;
use crate::io;
use sha2::{Digest, Sha256};

// 首屏通常有多行。网络请求与图片解码共用四个名额，避免快速滚动时不断创建后台线程。
const PARALLEL: usize = 4;

// 每个槽位只存一张图。1024 个槽位全部写满时共约 39.1 MiB，无需遍历或清理其他文件。
const SLOTS: u16 = 1024;
const SIDE: usize = 100;
const RECORD_SIZE: usize = 32 + SIDE * SIDE * 4 + 4;

struct Thumbnail {
    key: [u8; 32],
    relative: String,
}

impl Thumbnail {
    fn new(project: &packs::Project) -> Option<Self> {
        // 两站共用定长图标缓存，同一封面只需解码一次。
        if !matches!(project.source, Source::CurseForge | Source::Modrinth) {
            return None;
        }
        // 地址只在内存中参与计算。槽位由摘要前两字节决定，命中时仍要比对完整摘要。
        let key: [u8; 32] = Sha256::digest(project.icon.as_bytes()).into();
        let slot = u16::from_be_bytes([key[0], key[1]]) % SLOTS;
        Some(Self {
            key,
            relative: format!("cache/pack-icons/{slot:03x}.rgba"),
        })
    }

    fn read(&self, root: &Path) -> Option<ColorImage> {
        // 逐级检查数据目录、缓存目录和目标文件，拒绝链接。过期后重新获取同地址更新的封面。
        let path = game::checked_path(root, &self.relative, false).ok()?;
        let age = std::fs::symlink_metadata(&path)
            .ok()?
            .modified()
            .ok()?
            .elapsed()
            .ok()?;
        if age > Duration::from_secs(7 * 24 * 3600) {
            return None;
        }
        // 严格限制读取长度。截断、槽位冲突或像素损坏统一视为未命中，交回原网络流程。
        let bytes = io::read_limited(&path, RECORD_SIZE as u64).ok()?;
        if bytes.len() != RECORD_SIZE || bytes[..32] != self.key {
            return None;
        }
        let (body, checksum) = bytes.split_at(RECORD_SIZE - 4);
        if crc32fast::hash(body).to_le_bytes() != checksum {
            return None;
        }
        // egui 保存的是预乘透明度的 RGBA，恢复时不能再次预乘，否则透明边缘会变暗。
        Some(ColorImage::from_rgba_premultiplied(
            [SIDE, SIDE],
            &body[32..],
        ))
    }

    fn write(&self, root: &Path, image: &ColorImage) -> Result<()> {
        // 数据来自统一的封面裁剪器。只有尺寸和像素数均吻合才写入固定格式。
        ensure!(
            image.size == [SIDE, SIDE] && image.pixels.len() == SIDE * SIDE,
            "缩略图尺寸不符。"
        );
        let mut bytes = Vec::with_capacity(RECORD_SIZE);
        bytes.extend_from_slice(&self.key);
        for pixel in &image.pixels {
            bytes.extend_from_slice(&pixel.to_array());
        }
        bytes.extend_from_slice(&crc32fast::hash(&bytes).to_le_bytes());
        // 网络下载期间目录可能被替换，提交前重新校验。原子替换让并发读取只看到完整记录。
        let path = game::checked_path(root, &self.relative, false)?;
        io::write_atomic(&path, &bytes)
    }
}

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
        // 暂离目录页时保留成功解码的图标。失败标记只在当前浏览期间生效，重新进入可重试。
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

    pub(super) fn load(&mut self, ctx: &Context, visible: &[packs::Project], root: &Path) {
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
            let root = root.to_owned();
            let task = Task::start(ctx, "读取封面", move |job| {
                // 本地读取、联网和解码都在同一可取消的工作任务内，继续共用原有并行上限。
                job.check()?;
                let cache = Thumbnail::new(&project);
                if let Some(image) = cache.as_ref().and_then(|entry| entry.read(&root)) {
                    job.check()?;
                    return Ok(image);
                }
                job.check()?;
                let data = packs::icon(&project, job)?;
                job.check()?;
                let image = article::decode(&data, true, job)?;
                job.check()?;
                // 磁盘空间不足或目录不可写时仍展示已解码的图，日志不记录远程地址。
                if let Some(entry) = cache
                    && let Err(error) = entry.write(&root, &image)
                {
                    eprintln!("无法缓存项目缩略图，{error:#}");
                }
                Ok(image)
            });
            self.pending.insert(item.icon.clone(), Some(task));
        }
    }
}
