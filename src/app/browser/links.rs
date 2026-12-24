//! 在线资源地址只负责导航。详情和版本行仍使用手动选择、预览及确认流程。
use super::{Browser, Context, Kind, Library, Source, packs, source_name};
use crate::locale::tr;

/// 同一个后台任务返回核对后的查询条件、项目以及可选的单个发布，避免跨请求拼接数据。
pub(super) type Resolved = (packs::Query, packs::Project, Option<packs::Release>);

impl Browser {
    /// 收藏搜索始终留在本地。普通详情的项目搜索词也不能被当作新的跳转请求。
    pub(super) fn link_request(&self) -> bool {
        self.online_query.is_none()
            && (self.project.is_none() || self.link_origin.is_some())
            && packs::Query::looks_like_link(&self.query.term)
    }

    /// 只有当前任务的完整结果可以进入详情；未指定发布时继续使用现有分页和兼容筛选。
    pub(super) fn open_link(&mut self, ctx: &Context, lib: &Library, resolved: Resolved) {
        let (query, project, release) = resolved;
        // 刷新时即使平台重新分配了短名或更改分类，也不能把已锁定的发布替换成另一项目。
        if self.link_origin.is_some()
            && (self.query.term != query.term || self.query.kind != query.kind)
        {
            self.error = "链接对应的项目或发布已变化，请返回目录重新核对。".into();
            return;
        }
        // 媒体目录不保存模组加载器，跨类别查找模组时需在结果到达后重新核对实际加载器。
        if query.kind == Kind::Mod
            && self.query.kind != Kind::Mod
            && lib
                .instance(&self.target)
                .is_none_or(|item| item.loader != query.loader)
        {
            self.error = "目标实例的加载器已变化，请刷新后重新核对。".into();
            return;
        }
        // 刷新精确版本时沿用第一次进来的目录，不能用临时详情覆盖返回目标。
        if self.link_origin.is_none() {
            let mut original = self.query.clone();
            original.term.clear();
            original.offset = 0;
            self.link_origin = Some(original);
            self.filters = Default::default();
            self.reader.clear();
            self.versions_folded = false;
            self.project_cursor = None;
            self.search_offset = 0;
        }
        // 具体发布只展示一行，清除光标，粘贴或回车提交本身均不能触发下载操作。
        self.query = query;
        self.project = Some(project);
        self.composition = None;
        self.version_filter.clear();
        self.cursor = None;
        self.reset = true;
        if let Some(item) = release {
            self.versions = Some(packs::Page {
                items: vec![item],
                total: 1,
            });
        } else {
            self.fetch(ctx, lib);
        }
        ctx.request_repaint();
    }

    /// 在原主页图标的位置标明真实平台和类型。小窗口只占一个现有图标的宽度。
    pub(super) fn link_button(&self, project: &packs::Project) -> (&'static str, String) {
        if self.link_origin.is_none() {
            return ("link", tr("打开项目主页").to_owned());
        }
        let icon = match project.source {
            Source::Modrinth => "mountain",
            Source::CurseForge => "package",
            Source::Ftb => "link",
        };
        let category = match project.kind {
            Kind::Pack => tr("整合包"),
            Kind::Mod => tr("模组"),
            Kind::Resource => tr("资源包"),
            Kind::Shader => tr("光影包"),
        };
        (
            icon,
            format!(
                "{} · {category} · {}",
                source_name(project.source),
                tr("打开项目主页")
            ),
        )
    }
}
