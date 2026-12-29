//! 首页只预览当前实例的 Java；真正启动仍需重新核对磁盘，不能把缓存当作执行许可。
use super::*;

/// 未准备、缺少运行时和配置错误需要不同的下一步，不能都显示成「自动选择」。
enum State {
    Checking,
    Deferred,
    Missing(u32),
    Ready(java::Runtime),
    Invalid,
}

/// 每次换实例、重读实例库、更新 Java 安装或修改偏好，都让上一轮接收端失效。
#[derive(Default)]
pub(in crate::app) struct Preview {
    instance: String,
    revision: (u64, u64),
    preferred: Vec<PathBuf>,
    task: Option<Task<State>>,
    state: Option<State>,
}

impl Preview {
    /// 首次准备完成时即使首页不在前台，也不能继续沿用「启动时检测」。
    pub(in crate::app) fn invalidate(&mut self, instance: &str) {
        if self.instance == instance {
            *self = Self::default();
        }
    }
}

impl Launcher {
    pub(super) fn java_summary(&mut self, item: &Instance) -> (String, String) {
        // 任务已锁定启动参数。优先显示该任务实测的 Java，不能被后来保存的偏好覆盖。
        if let Some(play) = self.runs.get(&item.id) {
            self.sidebar.java_preview.invalidate(&item.id);
            return match &play.runtime {
                Some(runtime) => runtime_label(runtime),
                None => label(tr("检测中…")),
            };
        }

        // 每帧只比较内存中的标识、版本代数和至多两条偏好路径，不读取文件或启动 JVM。
        let preview = &mut self.sidebar.java_preview;
        let revision = (self.lib.icon_revision(), self.settings.java_revision());
        if preview.instance != item.id
            || preview.revision != revision
            || !self.lib.java_preferences(&item.id).eq(preview.preferred.iter().map(PathBuf::as_path))
        {
            // 先丢弃旧任务，防止快速切换时迟到的结果覆盖新实例。
            let preferred = self.lib.java_preferences(&item.id).map(Path::to_owned).collect();
            *preview = Preview {
                instance: item.id.clone(),
                revision,
                preferred,
                ..Preview::default()
            };
        }

        if preview.state.is_none() {
            // 等待侧栏连续选择落定再探测，避免键盘快速浏览时同时唤起多组 Java 进程。
            if self.sidebar.pending_selection.is_some() {
                return label(tr("检测中…"));
            }
            let target = item.clone();
            let root = self.lib.root.clone();
            let preferred = preview.preferred.clone();
            preview.state = Some(State::Checking);
            preview.task = Some(Task::start(&self.ctx, "核对实例 Java", move |job| {
                // 首次准备之前也能核验实例或全局指定的路径；只有自动匹配需要等待游戏清单。
                let recommended = target.content_metadata(&root)?
                    .as_ref().map(game::required_java).transpose()?;
                let paths = preferred.iter().map(PathBuf::as_path);
                // 与启动共用实例优先、全局次之的选择顺序，不推测未准备实例的推荐版本。
                let rule = java::Requirement::Game(recommended.unwrap_or(0));
                Ok(match (java::select(rule, paths, job)?, recommended) {
                    (Some(runtime), _) => State::Ready(runtime),
                    (None, Some(major)) => State::Missing(major),
                    (None, None) => State::Deferred,
                })
            }));
        }

        // 任务完成时 Job 会唤醒窗口。只消费一次结果，错误保留至用户刷新或修复。
        if let Some(result) = Task::take(&mut preview.task) {
            preview.state = Some(result.unwrap_or_else(|error| {
                eprintln!("无法核对实例 {} 的 Java，{error:#}", item.label());
                State::Invalid
            }));
        }
        match preview.state.as_ref() {
            Some(State::Ready(runtime)) => runtime_label(runtime),
            Some(State::Missing(major)) => (
                tr("待选择").to_owned(),
                format!("{} Java {major}", tr("推荐")),
            ),
            // 尚未准备的实例没有可核验的模板，不暗示启动前会弹出版本确认框。
            Some(State::Deferred) => (
                tr("启动时检测").to_owned(),
                tr("首次启动时自动检测推荐的 Java 版本").to_owned(),
            ),
            Some(State::Invalid) => label(tr("检查配置")),
            _ => label(tr("检测中…")),
        }
    }
}

/// 只有核验过的受管入口才展示带构建号的标识，普通目录名不能充当版本号。
fn runtime_label(runtime: &java::Runtime) -> (String, String) {
    let version = runtime.managed_id().unwrap_or_else(|| runtime.version.clone());
    // 首页只展示实际选用的运行时；推荐版本与故障线索由设置页和异常退出诊断分别提供。
    let detail = format!("{version}  ·  {}\n{}", runtime.vendor, runtime.path.display());
    (version, detail)
}

/// 没有路径时，悬浮提示仍可阅读窄窗口内被截断的完整状态。
fn label(text: &str) -> (String, String) {
    (text.to_owned(), text.to_owned())
}
