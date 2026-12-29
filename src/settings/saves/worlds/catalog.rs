//! 工具台的全局世界列表。实例和世界共用一次扫描快照，筛选、排序只改变可见行的顺序。
use super::*;
use crate::library::{DirectoryId, Library};
use std::sync::Arc;

mod storage;
mod view;

#[derive(Default)]
pub(in crate::settings) struct Catalog {
    // 保留完整的实例快照，外部库也可能有同名实例，不能用显示名或下标跨轮匹配。
    items: Arc<[Instance]>,
    loading: Option<Task<Index>>,
    thumbnails: Option<Task<Vec<(usize, Picture)>>>,
    index: Index,
    shown: bool,
    busy: bool,
    refresh_needed: bool,
    // 搜索与排序即时生效。选择器使用独立查询，关掉后仍停在原世界所在的位置。
    query: String,
    order: SortKey,
    visible: Vec<usize>,
    picker: Option<usize>,
    target_query: String,
    inspector: Option<Inspector>,
    // 后台任务独立于工具页存活，取消时也要等工作线程结束后再释放两端占用。
    transfer: Option<Task<String>>,
    owners: [String; 2],
    notice: Option<(Instant, String)>,
}

#[derive(Default)]
struct Index {
    sites: Vec<Site>,
    rows: Vec<Row>,
    warnings: Vec<String>,
}

/// 记录扫描时实际存在的目录。空实例允许缺少游戏目录或 saves，后续不可偷换成别的目录。
#[derive(Clone)]
struct Site {
    item: Instance,
    game: Option<DirectoryId>,
    saves: Option<DirectoryId>,
    search: String,
}

struct Row {
    site: usize,
    world: World,
    // None 代表还没有处理；处理过但缺少有效图片时用 Picture 内置的世界图标。
    picture: Option<Picture>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum SortKey {
    #[default]
    Recent,
    Name,
    Instance,
    Ticks,
    Version,
}

/// 工具台沿用全局语言设置，世界、文件夹和实例名保留玩家填写的原文。
fn text(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

impl Catalog {
    /// 隐藏工具页不会解除窗口与原世界的绑定，上层退出检查也要能看到这份草稿。
    pub(in crate::settings) fn pending_blocks(&self) -> bool {
        self.inspector.as_ref().is_some_and(Inspector::pending_blocks)
    }

    /// 只读扫描无需阻挡启动和退出，只有跨实例复制需要工具台等待提交或取消收尾。
    pub(crate) fn job(&self) -> Option<&Job> {
        self.transfer.as_ref().map(|task| &task.job)
    }

    pub(crate) fn uses(&self, id: &str) -> bool {
        self.transfer.is_some() && self.owners.iter().any(|owner| owner == id)
    }

    /// 即使切走工具页也接收结束通知。发布由后台完成，主线程不遍历或清理大型世界。
    pub(crate) fn poll(&mut self) -> Result<()> {
        if let Some(result) = Task::take(&mut self.transfer) {
            self.owners = Default::default();
            self.refresh_needed = true;
            let message = result?;
            self.notice = Some((Instant::now(), message));
        }
        if let Some(result) = Task::take(&mut self.loading) {
            // 新快照的行号可能完全不同，旧缩略图不允许写回。
            self.thumbnails = None;
            // 即使扫描失败或某个外部库暂时离线，也先阻止旧窗口提交，再交给上层报告错误。
            self.index = Index::default();
            let outcome = result.map(|index| self.index = index);
            self.filter();
            if let Some(inspector) = &mut self.inspector {
                let index = &self.index;
                inspector.reconcile(index.rows.iter().map(|row| {
                    (&index.sites[row.site].item, &row.world)
                }));
            }
            outcome?;
        }
        if let Some(result) = Task::take(&mut self.thumbnails) {
            for (index, image) in result? {
                self.index.rows[index].picture = Some(image);
            }
        }
        Ok(())
    }

    fn refresh(&mut self, ctx: &Context) {
        // 关闭依赖旧下标的选择器；替换 Task 会取消上一轮，迟到的结果不会进入新索引。
        self.picker = None;
        self.refresh_needed = false;
        let items = self.items.clone();
        self.loading = Some(Task::start(
            ctx,
            text("读取世界", "Reading worlds"),
            move |job| {
                let mut index = Index::default();
                for (i, item) in items.iter().enumerate() {
                    job.check()?;
                    // 休眠实例的存档在压缩包内，不能将它当作新建世界的空目录。
                    if item.sleeping() {
                        continue;
                    }
                    job.progress(item.label(), i, items.len());
                    // 每个实例单独报告异常，离线的外部实例库不能挡住其余可用世界。
                    if let Err(error) = index.read_instance(item, job) {
                        job.check()?;
                        let warning =
                            format!("{} · {}\n{error:#}", item.label(), item.path.display());
                        eprintln!("读取实例世界失败，{warning}");
                        index.warnings.push(warning);
                    }
                }
                job.progress(text("读取世界", "Reading worlds"), items.len(), items.len());
                Ok(index)
            },
        ));
    }

    /// 只在查询、排序或数据变化时重建可见索引，避免每帧重新排序或移动已解码的纹理。
    fn filter(&mut self) {
        let Index { rows, sites, .. } = &self.index;
        let query = self.query.to_lowercase();
        self.visible.clear();
        self.visible.extend((0..rows.len()).filter(|&i| {
            let row = &rows[i];
            query.split_whitespace().all(|word| {
                row.world.search.contains(word) || sites[row.site].search.contains(word)
            })
        }));
        self.visible.sort_by(|&left, &right| {
            let a = &rows[left];
            let b = &rows[right];
            let (x, y) = (&a.world, &b.world);
            // 缺少时间、运行刻数或格式版本的世界统一排在对应数据完整的世界之后。
            let first = match self.order {
                SortKey::Recent => y.info.time.cmp(&x.info.time),
                SortKey::Name => x.title.cmp(&y.title),
                SortKey::Instance => sites[a.site].item.label().cmp(sites[b.site].item.label()),
                SortKey::Ticks => y.info.ticks.cmp(&x.info.ticks),
                SortKey::Version => y.info.data_version.cmp(&x.info.data_version),
            };
            first
                .then_with(|| y.info.time.cmp(&x.info.time))
                .then_with(|| x.title.cmp(&y.title))
                .then_with(|| x.dir.cmp(&y.dir))
        });
    }

    /// 离开页面释放列表缓存和未确认的目标选择，保留草稿和仍在接收写入结果的窗口。
    pub(in crate::settings) fn finish_frame(&mut self) {
        if std::mem::take(&mut self.shown)
            || (self.items.is_empty() && self.loading.is_none() && self.inspector.is_none())
        {
            return;
        }
        // 页面重新出现时即使实例库已经变空，也必须重新扫描，不能继续用隐藏前的状态提交。
        if self.pending_blocks() || self.inspector.as_ref().is_some_and(Inspector::writing) {
            self.refresh_needed = true;
            if self.items.is_empty() && self.loading.is_none() {
                return;
            }
        } else {
            self.inspector = None;
        }
        self.loading = None;
        self.thumbnails = None;
        self.picker = None;
        self.items = Arc::default();
        self.index = Index::default();
        self.visible.clear();
    }

    pub(in crate::settings) fn show(
        &mut self,
        ui: &mut Ui,
        lib: &mut Library,
        busy: bool,
        edits: &mut Edits,
    ) -> Result<()> {
        self.shown = true;
        // 只从 Library 取得实例，也包含自定义实例库；变动时立即丢弃与旧下标关联的界面。
        if self.items.as_ref() != lib.instances.as_slice() {
            self.items = Arc::from(lib.instances.clone());
            self.index = Index::default();
            self.visible.clear();
            self.loading = None;
            self.thumbnails = None;
            self.picker = None;
            // 编辑器不依赖旧下标；保留草稿，待新快照核实原实例和世界后再允许提交。
            self.refresh_needed = true;
        }
        // 游戏或其他写入任务退出后，重新读取可能变动的世界。
        if self.busy && !busy {
            self.refresh_needed = true;
        }
        self.busy = busy;
        if busy {
            self.picker = None;
        }
        if self.refresh_needed && self.transfer.is_none() {
            self.refresh(ui.ctx());
        }

        // 先绘制有界列表，再绘制独立浮窗。即使筛选后没有可见行，浮窗仍能接收后台结果。
        let reset = self.toolbar(ui);
        self.status(ui);
        self.list(ui, reset)?;
        self.choose_target(ui);
        if Inspector::display(
            &mut self.inspector,
            ui.ctx(),
            busy || self.transfer.is_some() || self.loading.is_some(),
            edits,
        ) {
            self.refresh(ui.ctx());
        }
        Ok(())
    }
}
