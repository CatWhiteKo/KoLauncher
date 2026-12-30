//! 不绑定现有实例的项目检索。收藏只走本地索引；只有手动提交的公开检索词可以发给所选站点。
use super::{Key, Kind, Source, curse, wording};
use crate::{
    job::{Job, Task},
    library::Library,
    packs::{Page, Project, Query, favorites, modrinth, valid_text},
};
use anyhow::{Result, ensure};

/// 选择只携带展示名和不可变项目号，不能持有搜索结果里的下载地址、网页、授权或任意请求参数。
#[derive(Clone)]
pub(crate) struct Choice {
    pub(crate) source: Source,
    pub(crate) id: String,
    pub(crate) name: String,
}

impl Choice {
    pub(crate) fn from_project(project: &Project) -> Result<Self> {
        ensure!(project.kind == Kind::Mod, "只能选择模组项目。");
        let choice = Self {
            source: project.source,
            id: project.id.clone(),
            name: project.name.clone(),
        };
        choice.validate()?;
        Ok(choice)
    }

    pub(super) fn validate(&self) -> Result<()> {
        // 两个站点的编号空间彼此独立，数字字符串不能互换。收藏中的展示名不能进入平台查询。
        let valid = match self.source {
            Source::Modrinth => modrinth::id(&self.id),
            Source::CurseForge => self
                .id
                .parse::<i32>()
                .is_ok_and(|id| id > 0 && id.to_string() == self.id),
            Source::Ftb => false,
        };
        ensure!(valid && valid_text(&self.name, 256), "模组项目身份无效。");
        Ok(())
    }

    pub(super) fn key(&self) -> Key {
        (self.source, self.id.clone())
    }

    pub(crate) fn same(&self, other: &Choice) -> bool {
        self.source == other.source && self.id == other.id
    }
}

const PAGE_SIZE: usize = 20;

// 收藏夹可能包含大量分组与多语言别名。工作线程取得整个快照的所有权，筛选结束后再归还，免复制、免重读。
struct LocalPage {
    shelf: favorites::Shelf,
    term: String,
    page: usize,
    items: Vec<Project>,
    pages: usize,
}

impl LocalPage {
    fn filter(mut self, job: &Job) -> Result<Self> {
        // 每站只取当前页，跳过已到末页的来源，避免收藏页自动回退造成重复。
        for source in [Source::Modrinth, Source::CurseForge] {
            job.check()?;
            let offset = self.page * PAGE_SIZE;
            let mut query = Query {
                source,
                kind: Kind::Mod,
                offset,
                limit: PAGE_SIZE,
                term: self.term.clone(),
                ..Default::default()
            };
            let page = self.shelf.page(&mut query, "");
            self.pages = self.pages.max(page.total.div_ceil(PAGE_SIZE));
            if offset < page.total {
                self.items.extend(page.items);
            }
        }
        job.check()?;
        Ok(self)
    }
}

/// 两个入口各持有自己的只读分页、收藏快照与任务接收端，不操作全局模组浏览器或当前实例。
#[derive(Default)]
pub(crate) struct Finder {
    pub(crate) source: Option<Source>,
    pub(crate) term: String,
    pub(crate) items: Vec<Project>,
    pub(crate) page: usize,
    pub(crate) pages: usize,
    pub(crate) error: String,
    local: favorites::Shelf,
    filtering: Option<Task<LocalPage>>,
    loaded: bool,
    pending: Option<Task<Page<Project>>>,
}

impl Finder {
    pub(crate) fn change_source(&mut self, source: Option<Source>) {
        // 离开收藏时连同本地关键词一起释放，避免将玩家自己的分组、标签误发给平台。
        self.invalidate();
        self.source = source;
        self.filtering = None;
        self.local = Default::default();
        self.term.clear();
    }

    /// 立即清空选项并取消在线请求。连续输入本地关键词时只保留一个工作线程，归还快照后再匹配最新词。
    pub(crate) fn invalidate(&mut self) {
        self.pending = None;
        self.items.clear();
        self.page = 0;
        self.pages = 0;
        self.error.clear();
        self.loaded = false;
    }

    pub(crate) fn waiting(&self) -> bool {
        self.pending.is_some() || (self.source.is_none() && !self.loaded && self.error.is_empty())
    }

    /// 进入复核时中止仍在运行的检索，已经完成的结果则保留供返回上一步继续挑选。
    pub(crate) fn cancel_pending(&mut self) {
        if self.waiting() {
            self.invalidate();
            self.filtering = None;
            self.local = Default::default();
        }
    }

    pub(crate) fn submitted(&self) -> bool {
        self.loaded
    }

    pub(crate) fn submit(
        &mut self,
        ctx: &egui::Context,
        lib: &Library,
        page: usize,
        target: Option<(&str, &str)>,
    ) {
        // 每次提交只绑定当前输入和来源。迁移可附加已选的公开游戏版本和加载器，不上传原目录或文件名。
        self.invalidate();
        self.page = page;
        let Some(source) = self.source else {
            self.poll(ctx, lib);
            return;
        };
        let term = self.term.trim().to_owned();
        if term.encode_utf16().count() > 128
            || term.contains(char::is_control)
            || page >= 10_000 / PAGE_SIZE
        {
            self.error = wording(
                "搜索词过长或页码无效。",
                "Search term too long or invalid page.",
            )
            .into();
            return;
        }
        let (mc, loader) = target.unwrap_or_default();
        let mut query = Query {
            source,
            kind: Kind::Mod,
            term,
            mc: mc.into(),
            loader: loader.into(),
            offset: page * PAGE_SIZE,
            limit: PAGE_SIZE,
            ..Default::default()
        };
        let job = Job::with_download_settings(
            ctx,
            wording("查找模组项目", "Finding mods"),
            lib.download_limits(),
            lib.download_sources(),
        );
        self.pending = Some(Task::spawn(job, move |job| {
            job.check()?;
            // 复用模组目录的公开中英文名称映射，不涉及用户的私人标签或安装记录。
            query.term = super::managed::labels::online(&query.term);
            ensure!(
                query.term.encode_utf16().count() <= 128 && !query.term.contains(char::is_control),
                "检索词无效。"
            );
            // 普通安装目录要求已有目标。只有本入口可不带版本检索，且来源、分类、排序和分页均已固定。
            if !query.mc.is_empty() || !query.loader.is_empty() {
                query.validate()?;
            }
            match source {
                Source::Modrinth => modrinth::search(&query, job),
                Source::CurseForge => curse::search(&query, job),
                Source::Ftb => anyhow::bail!("该来源没有独立模组目录。"),
            }
        }));
    }

    pub(crate) fn poll(&mut self, ctx: &egui::Context, lib: &Library) {
        if self.source.is_some() {
            if let Some(result) = Task::take(&mut self.pending) {
                self.loaded = true;
                match result {
                    Ok(page) => {
                        self.items = page.items;
                        self.pages = page.total.min(10_000).div_ceil(PAGE_SIZE);
                    }
                    Err(error) => {
                        eprintln!("检索公开模组项目失败，{error:#}");
                        self.error =
                            wording("检索失败，请重试。", "Search failed. Try again.").into();
                    }
                }
            }
            return;
        }
        if self.loaded || !self.error.is_empty() {
            return;
        }
        if let Some(result) = Task::take(&mut self.filtering) {
            match result {
                Ok(page) => {
                    self.local = page.shelf;
                    // 旧结果只能归还收藏快照。输入或页码变化时本帧重新提交，不闪现旧查询结果。
                    if page.term == self.term && page.page == self.page {
                        self.items = page.items;
                        self.pages = page.pages;
                        self.loaded = true;
                        return;
                    }
                }
                Err(error) => {
                    eprintln!("筛选模组收藏失败，{error:#}");
                    self.error = wording("无法筛选收藏。", "Cannot filter favorites.").into();
                    return;
                }
            }
        }
        if self.filtering.is_some() {
            return;
        }
        if let Err(error) = self.local.poll(ctx, &lib.root) {
            eprintln!("读取模组收藏失败，{error:#}");
            self.local = Default::default();
            self.error = wording("无法读取收藏。", "Cannot read favorites.").into();
            return;
        }
        if !self.local.ready() {
            return;
        }
        let page = LocalPage {
            shelf: std::mem::take(&mut self.local),
            term: self.term.clone(),
            page: self.page,
            items: Vec::new(),
            pages: 0,
        };
        self.filtering = Some(Task::start(
            ctx,
            wording("筛选模组收藏", "Filtering favorites"),
            move |job| page.filter(job),
        ));
    }
}
