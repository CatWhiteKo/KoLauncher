//! 世界统计只在打开、刷新或切换玩家时读取，界面筛选完全使用内存中的快照。
use super::*;
use std::sync::Arc;

mod data;
mod read;
mod view;

use data::{Group, Report, Section};
use read::{Catalog, Snapshot};

#[derive(Default)]
pub(in crate::settings) struct Panel {
    // 每次窗口只绑定一个世界。关闭时 Task 自动取消，旧结果无法送到新窗口。
    target: Option<(PathBuf, crate::library::DirectoryId)>,
    task: Option<Task<Snapshot>>,
    snapshot: Snapshot,
    error: Option<String>,
    // 玩家搜索只作用于下拉列表，正文搜索与分类可在玩家之间保留，方便对照。
    player_query: String,
    query: String,
    section: Option<Section>,
    // 仅在切换数据或条件时重建索引，滚动时不重复遍历整份模组统计。
    rows: Vec<view::Visible>,
    // 展开项按当前快照的组号和行号定位，切换玩家时不沿用相同序号。
    expanded: std::collections::BTreeSet<(usize, usize)>,
    reset: bool,
}

impl Panel {
    fn start(
        &mut self,
        ctx: &Context,
        item: &Instance,
        dir: &Path,
        identity: crate::library::DirectoryId,
        catalog: Option<Arc<Catalog>>,
    ) {
        // 在发起请求时冻结所选玩家，并清空上一个玩家的结果和错误，避免错配。
        let item = item.clone();
        let dir = dir.to_owned();
        let selected = self.snapshot.selected.clone();
        self.snapshot.report = Report::default();
        self.error = None;
        self.rows.clear();
        self.expanded.clear();
        self.reset = true;
        self.task = Some(Task::start(ctx, tr("读取世界统计"), move |job| {
            read::load(&item, &dir, identity, catalog, selected, job)
        }));
    }

    pub(in crate::settings) fn show(
        &mut self,
        ui: &mut Ui,
        item: &Instance,
        dir: &Path,
        identity: crate::library::DirectoryId,
    ) -> Result<()> {
        // 首帧异步扫描。即使调用方复用了窗口实例，也不向另一个世界展示旧数据。
        if self
            .target
            .as_ref()
            .is_none_or(|(path, id)| path != dir || *id != identity)
        {
            *self = Self::default();
            self.target = Some((dir.to_owned(), identity));
            self.start(ui.ctx(), item, dir, identity, None);
        }
        // 主线程只接收已完成的结果。目录校验失败时保留刷新入口，不反复提交失败任务。
        if let Some(result) = Task::take(&mut self.task) {
            match result {
                Ok(snapshot) => self.snapshot = snapshot,
                Err(err) => {
                    eprintln!("读取世界统计失败，{err:#}");
                    self.snapshot = Snapshot::default();
                    self.error = Some(format!("{err:#}"));
                }
            }
            self.reset = true;
        }

        // 一次占用外层提供的剩余区域，所有控件和滚动裁剪均限制在关闭区以内。
        let size = ui.available_size();
        let (area, _) = ui.allocate_exact_size(size, Sense::hover());
        let mut body = widgets::pane(ui, area, ("world-statistics", dir));
        body.spacing_mut().item_spacing.y = 0.;
        let previous = self.snapshot.selected.clone();
        if self.toolbar(&mut body) {
            self.start(ui.ctx(), item, dir, identity, None);
        } else if previous != self.snapshot.selected {
            // 切换时只复用已经枚举的文件名，后台仍会重新校验父目录和实体文件。
            let catalog = Arc::clone(&self.snapshot.catalog);
            self.start(ui.ctx(), item, dir, identity, Some(catalog));
        }
        self.content(&mut body);
        Ok(())
    }
}
