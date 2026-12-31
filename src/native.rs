//! Windows 使用一个原生窗口承载所有 egui 面板。窗口只处理输入、重绘和显示，
//! 游戏进程、后台任务与关闭前的保存流程仍由 Launcher 统一管理。
pub(crate) mod explorer;
mod painter;
pub(crate) use painter::scenery::Plate;
mod tray;
pub(crate) use tray::{balloon, wake};
pub(crate) mod video;

use crate::{app::Launcher, design, library::Library};
use anyhow::{Context as _, Result};
use egui::{Context, IconData, ViewportCommand, ViewportEvent, ViewportId};
use egui_winit::{ActionRequested, State};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    monitor::MonitorHandle,
    window::{Window, WindowId},
};

// Windows 在虚拟显示器等环境下可能报告 0 或 1 Hz，无法取得有效刷新率时沿用原有节奏。
fn frame_interval(monitor: Option<&MonitorHandle>) -> Duration {
    let rate = monitor
        .and_then(MonitorHandle::refresh_rate_millihertz)
        .filter(|&rate| rate > 1_000)
        .unwrap_or(60_000);
    // 输入单位为毫赫兹，直接转纳秒以保留非整数刷新率。
    Duration::from_nanos(1_000_000_000_000 / u64::from(rate))
}

pub(crate) fn run(library: Library, icon: IconData, profile: Option<Instant>) -> Result<()> {
    let event_loop = EventLoop::<Event>::with_user_event().build()?;
    let ctx = Context::default();
    ctx.set_embed_viewports(true);
    design::configure(&ctx);

    // UI 线程本帧的请求会随 FullOutput 一起返回。只有其他线程需要向消息泵投递通知，
    // 使下载、日志和目录扫描能从无限等待中唤醒窗口，也避免每帧给自己再发一条消息。
    let ui_thread = std::thread::current().id();
    let proxy = Mutex::new(event_loop.create_proxy());
    ctx.set_request_repaint_callback(move |info| {
        if std::thread::current().id() != ui_thread
            && let Some(time) = Instant::now().checked_add(info.delay)
        {
            // 退出后任务仍可能完成，此时原生消息队列已销毁，不再需要其绘制结果。
            let _ = proxy
                .lock()
                .expect("重绘队列锁异常")
                .send_event(Event::Repaint(time));
        }
    });
    let mut desktop = Desktop {
        proxy: event_loop.create_proxy(),
        app: Launcher::new(ctx.clone(), library, profile),
        ctx,
        icon: Some(icon),
        view: None,
        error: None,
        wake: None,
        earliest: Instant::now(),
        memory: IdleMemory::default(),
    };
    event_loop.run_app(&mut desktop)?;
    desktop.error.map_or(Ok(()), Err)
}

// 原生回调只投递命令，避免在 Shell 菜单的嵌套消息循环中重入 egui。
enum Event {
    Repaint(Instant),
    Show,
    Hide,
    Quit,
    TaskbarCreated,
    Balloon(&'static str, bool),
}

struct Desktop {
    proxy: winit::event_loop::EventLoopProxy<Event>,
    app: Launcher,
    ctx: Context,
    icon: Option<IconData>,
    view: Option<View>,
    error: Option<anyhow::Error>,
    // 同一帧只保留最早一次请求。窗口事件密集时鼠标和按键仍全部进入输入队列。
    wake: Option<Instant>,
    earliest: Instant,
    memory: IdleMemory,
}

/// 启动及离开其他工作区后，仅在窗口安静时考虑移出不再使用的代码页和缓存页。
/// 同一页面连续使用不轮询；快速往返只保留最后一次切换，并给重新载入的页面留出复用时间。
#[derive(Default)]
struct IdleMemory {
    workspace: Option<egui::Id>,
    pending: bool,
    due: Option<Instant>,
    last_release: Option<Instant>,
}

impl IdleMemory {
    fn observe(&mut self, workspace: Option<egui::Id>, quiet: bool) {
        if workspace != self.workspace {
            self.workspace = workspace;
            self.pending = workspace.is_some();
        }
        // 输入、动画或新任务会延后或取消回收，绝不在拖动或加载进度更新时抢占帧时间。
        self.due = (self.pending && quiet).then(|| {
            let idle = Instant::now() + Duration::from_secs(2);
            self.last_release
                .map_or(idle, |last| idle.max(last + Duration::from_secs(12)))
        });
    }

    fn release(&mut self) -> bool {
        use windows_sys::Win32::System::{
            ProcessStatus::{K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::GetCurrentProcess,
        };
        // 消费本次机会，包括当前占用已经很低或系统拒绝操作的情况。不会按固定周期重试。
        self.pending = false;
        self.due = None;
        let mut info = PROCESS_MEMORY_COUNTERS::default();
        let bytes = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        info.cb = bytes;
        // SAFETY: 只操作本进程的伪句柄，无需关闭；结构体的长度和可写范围相符。
        unsafe {
            let process = GetCurrentProcess();
            if K32GetProcessMemoryInfo(process, &mut info, bytes) == 0 {
                eprintln!("查询启动器工作集失败，{}", std::io::Error::last_os_error());
                return false;
            }
            // 此处仅用目标值跳过无必要的回收，不给进程设置硬上限，下载与游戏仍能正常分配内存。
            if info.WorkingSetSize < 15_000_000 {
                return false;
            }
            if K32EmptyWorkingSet(process) == 0 {
                eprintln!(
                    "释放启动器空闲工作集失败，{}",
                    std::io::Error::last_os_error()
                );
                return false;
            }
        }
        self.last_release = Some(Instant::now());
        true
    }
}

struct View {
    // Rust 按字段顺序释放资源。播放器必须在父窗口和它的 STA 消息环境之前关闭。
    video: video::Host,
    // 先撤下通知图标及窗口子类，最后由 winit 销毁 HWND。
    tray: Option<tray::Tray>,
    fallback_minimized: bool,
    window: Window,
    // 移动窗口只检查显示器标识，跨屏时才重新查询显示模式。
    monitor: Option<MonitorHandle>,
    interval: Duration,
    input: State,
    painter: painter::Painter,
}

impl View {
    fn create(events: &ActiveEventLoop, ctx: &Context, icon: IconData) -> Result<Self> {
        // egui_winit 创建窗口时会乘上界面缩放。先将桌面逻辑尺寸换算为界面坐标，
        // 保持初始窗口和最小窗口大小不变，让缩放只影响窗口内的排版和控件。
        let zoom = ctx.zoom_factor();
        let mut size = design::INITIAL_WINDOW / zoom;
        let mut builder = egui::ViewportBuilder::default()
            .with_title("KoLauncher")
            .with_app_id("kolauncher")
            .with_icon(icon)
            .with_visible(false)
            .with_decorations(false)
            .with_resizable(true)
            .with_min_inner_size(design::MIN_WINDOW / zoom)
            .with_drag_and_drop(true);
        if let Some(monitor) = events
            .primary_monitor()
            .or_else(|| events.available_monitors().next())
        {
            // 屏幕大小和原点也转换到同一坐标系，避免高 DPI 或多屏环境下窗口偏离中心。
            let scale = monitor.scale_factor() * f64::from(zoom);
            let pixels = monitor.size().to_logical::<f32>(scale);
            let origin = monitor.position().to_logical::<f32>(scale);
            let screen = egui::vec2(pixels.width, pixels.height);
            size = size.min(screen);
            builder = builder.with_position(egui::pos2(origin.x, origin.y) + (screen - size) * 0.5);
        }
        let window = egui_winit::create_window(ctx, events, &builder.with_inner_size(size))
            .context("无法创建 KoLauncher 主窗口。")?;
        let mut input = State::new(
            ctx.clone(),
            ViewportId::ROOT,
            events,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(4096),
        );
        egui_winit::update_viewport_info(
            input
                .egui_input_mut()
                .viewports
                .entry(ViewportId::ROOT)
                .or_default(),
            ctx,
            &window,
            true,
        );
        let monitor = window.current_monitor();
        Ok(Self {
            interval: frame_interval(monitor.as_ref()),
            monitor,
            video: video::Host::default(),
            tray: None,
            fallback_minimized: false,
            window,
            input,
            painter: painter::Painter::default(),
        })
    }

    fn visible(&self) -> bool {
        self.window.is_visible() != Some(false) && self.window.is_minimized() != Some(true)
    }

    // 系统关闭和标题栏的关闭按钮均进入同一条事件通道，由业务层检查是否仍有未提交的操作。
    fn close_request(&mut self) {
        self.input
            .egui_input_mut()
            .viewports
            .entry(ViewportId::ROOT)
            .or_default()
            .events
            .push(ViewportEvent::Close);
    }

    /// 返回 None 表示已获准退出，Some 则携带下一次刷新所需的等待时长。
    fn frame(&mut self, ctx: &Context, app: &mut Launcher) -> Result<Option<Duration>> {
        // 每次读取最新 DPI、可用区域和最大化状态。take_egui_input 只消费本次输入事件。
        egui_winit::update_viewport_info(
            self.input
                .egui_input_mut()
                .viewports
                .entry(ViewportId::ROOT)
                .or_default(),
            ctx,
            &self.window,
            false,
        );
        let mut raw = self.input.take_egui_input(&self.window);
        // 以本次真实客户区排版，系统分屏、最大化和跨 DPI 拖动均在绘制前完成换算。
        app.lib.activity().look.fit_window(ctx, &mut raw);
        // egui 在静置后的首帧及延迟重绘估算中也使用当前帧间隔，动画仍按真实时间推进。
        raw.predicted_dt = self.interval.as_secs_f32();
        // WebView2 获得焦点后，普通按键不会再进入 winit。只把退出弹层的 Esc 交还给 egui。
        self.video.forward_escape(&mut raw);
        let closing = raw.viewport().close_requested();
        // 页面动效在持有完整前帧时交给原生画笔。关闭动态效果、授权页或大画布走普通路径。
        let retain = app.allow_transition()
            && painter::Painter::can_retain(&self.window)
            && ctx.style().animation_time > 0.;
        // 能保存新帧不代表已经有旧帧。首次恢复缓存时由当前前景自行淡入，下一次再使用原位交叠。
        design::liquid::begin_frame(ctx, retain && self.painter.has_frame(&self.window));
        let mut output = ctx.run(raw, |ctx| {
            // 布局调整可能让 egui 在同一帧内重新计算多次，只使用最后一次的播放区域。
            video::begin(ctx);
            app.frame(ctx);
        });
        // 系统输入法候选框、复制文字/图片、浏览器跳转和鼠标样式沿用 egui-winit。
        self.input
            .handle_platform_output(&self.window, output.platform_output);
        let mut root = output
            .viewport_output
            .remove(&ViewportId::ROOT)
            .context("主窗口缺少视口信息。")?;
        if closing && !root.commands.contains(&ViewportCommand::CancelClose) {
            return Ok(None);
        }
        // 拖动、缩放、最大化、隐藏和恢复都作用于当前窗口。Close 在这里变成下一帧的输入，
        // 不能直接退出，否则会绕过设置保存、子进程管理和下载取消。
        let mut actions = Vec::new();
        let viewport = self
            .input
            .egui_input_mut()
            .viewports
            .entry(ViewportId::ROOT)
            .or_default();
        // Explorer 不可用时保留任务栏入口。只自动还原为游戏隐藏而最小化的窗口。
        for command in &mut root.commands {
            match command {
                ViewportCommand::Visible(false)
                    if !self.tray.as_ref().is_some_and(tray::Tray::available) =>
                {
                    self.fallback_minimized = true;
                    *command = ViewportCommand::Minimized(true);
                }
                ViewportCommand::Visible(true) if self.fallback_minimized => {
                    self.fallback_minimized = false;
                    self.window.set_visible(true);
                    *command = ViewportCommand::Minimized(false);
                }
                _ => {}
            }
        }
        egui_winit::process_viewport_commands(
            ctx,
            viewport,
            root.commands,
            &self.window,
            &mut actions,
        );
        let mut delay = root.repaint_delay;
        if viewport.close_requested() || !actions.is_empty() {
            delay = Duration::ZERO;
        }
        for action in actions {
            let event = match action {
                ActionRequested::Copy => egui::Event::Copy,
                ActionRequested::Cut => egui::Event::Cut,
                ActionRequested::Paste => {
                    let Some(text) = self.input.clipboard_text().filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    egui::Event::Paste(text.replace("\r\n", "\n"))
                }
                // 启动器的截图页直接读取实例 PNG，当前未使用窗口截屏命令。
                ActionRequested::Screenshot(_) => continue,
            };
            self.input.egui_input_mut().events.push(event);
        }
        // 隐藏时继续处理任务和纹理的增量写入/释放，不创建三角网格和屏幕缓冲副本。
        let visible = self.visible();
        if self
            .video
            .sync(ctx, &self.window, output.pixels_per_point, visible)
        {
            // 原生子窗口移动或消失时，之前被子窗口裁掉的像素必须补画。
            self.painter.invalidate();
        }
        let shapes = if visible {
            ctx.tessellate(output.shapes, output.pixels_per_point)
        } else {
            Vec::new()
        };
        // 切页时仅重绘目标页的脏区，随后在画笔里合成每个显示帧。结束后自动恢复按需刷新。
        // 处理输入后才知道本次提交是否包含临时短码；此类画面不保留为下一次切页的起点。
        let retain = retain
            && app.allow_transition()
            && design::liquid::can_replay(ctx)
            && ctx.style().animation_time > 0.;
        if self.painter.paint(
            &self.window,
            &shapes,
            output.textures_delta,
            output.pixels_per_point,
            delay <= self.interval,
            retain,
            design::liquid::take_transition(ctx),
        )? {
            delay = Duration::ZERO;
        }
        Ok(Some(delay))
    }
}

impl Desktop {
    fn schedule(&mut self, time: Instant) {
        let due = time.max(self.earliest);
        self.wake = Some(self.wake.map_or(due, |old| old.min(due)));
    }

    fn redraw(&mut self, events: &ActiveEventLoop) {
        let Some(view) = &mut self.view else {
            return;
        };
        let start = Instant::now();
        self.wake = None;
        // 消息泵轻微晚醒时仍按原定时刻排下一帧，防止每帧累积延迟。
        // 窗口系统强制重绘、明显掉帧或空闲恢复时重新起算，避免连续追赶过期帧。
        let late = start.saturating_duration_since(self.earliest);
        let base = if start >= self.earliest && late < view.interval / 4 {
            self.earliest
        } else {
            start
        };
        self.earliest = base + view.interval;
        match view.frame(&self.ctx, &mut self.app) {
            Ok(Some(delay)) => {
                // 等待主界面动画完全停止，并检查当前没有鼠标按下或键盘操作。
                let quiet = delay >= Duration::from_secs(2)
                    && view.visible()
                    && !self
                        .ctx
                        .input(|i| i.pointer.any_down() || !i.keys_down.is_empty());
                self.memory.observe(self.app.idle_workspace(), quiet);
                // egui 用 Duration::MAX 表示无需重绘，保持消息泵休眠直到再次输入。
                if let Some(time) = start.checked_add(delay) {
                    self.schedule(time);
                }
            }
            Ok(None) => events.exit(),
            Err(error) => {
                self.error = Some(error);
                events.exit();
            }
        }
    }
}

impl ApplicationHandler<Event> for Desktop {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        // Windows 初次进入消息循环后建立唯一窗口，后续恢复事件无需重建应用状态。
        let Some(icon) = self.icon.take() else {
            return;
        };
        match View::create(events, &self.ctx, icon) {
            Ok(mut view) => {
                match tray::Tray::attach(&view.window, &self.app.lib.root, self.proxy.clone()) {
                    Ok(tray) => view.tray = Some(tray),
                    Err(error) => eprintln!("无法注册托盘，已保留任务栏入口，{error:#}"),
                }
                view.window.set_visible(true);
                self.view = Some(view);
                self.redraw(events);
            }
            Err(error) => {
                self.error = Some(error);
                events.exit();
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(view) = self.view.as_mut().filter(|view| view.window.id() == id) else {
            return;
        };
        match event {
            WindowEvent::Destroyed => events.exit(),
            WindowEvent::CloseRequested => {
                view.close_request();
                self.redraw(events);
            }
            // 直接响应系统的重绘和边框拖动。Windows 调整尺寸期间会进入原生消息循环。
            WindowEvent::RedrawRequested => {
                // 由窗口系统请求的重绘不能假定屏幕上还保留上一帧内容。
                view.painter.invalidate();
                self.redraw(events);
            }
            _ => {
                if matches!(event, WindowEvent::Moved(_)) {
                    view.video.parent_moved();
                }
                // 跨屏移动、调整大小或切回窗口时响应显示模式变化，鼠标移动及动画帧不查询系统配置。
                let refresh = matches!(
                    event,
                    WindowEvent::Focused(true) | WindowEvent::ScaleFactorChanged { .. }
                );
                if refresh || matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_)) {
                    let monitor = view.window.current_monitor();
                    if refresh || monitor != view.monitor {
                        view.interval = frame_interval(monitor.as_ref());
                        view.monitor = monitor;
                    }
                }
                let response = view.input.on_window_event(&view.window, &event);
                if matches!(
                    event,
                    WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }
                ) {
                    self.redraw(events);
                } else if response.repaint {
                    self.schedule(Instant::now());
                }
            }
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, event: Event) {
        if let Event::Repaint(time) = event {
            self.schedule(time);
            return;
        }
        let Some(view) = &mut self.view else { return };
        match event {
            Event::Balloon(text, warning) => {
                // 保持所有通知图标调用都在拥有主窗口的事件线程上。
                if let Some(tray) = &view.tray {
                    tray.show_message(text, warning);
                }
            }
            Event::TaskbarCreated => {
                // 资源管理器重启会清除图标，重建失败时主动让隐藏窗口重新出现在任务栏。
                if let Some(tray) = &mut view.tray {
                    tray.register();
                    if !tray.available() && view.window.is_visible() == Some(false) {
                        view.window.set_visible(true);
                    }
                }
            }
            Event::Show | Event::Quit => {
                view.fallback_minimized = false;
                view.window.set_visible(true);
                if view.window.is_minimized() == Some(true) {
                    view.window.set_minimized(false);
                }
                view.window.focus_window();
                view.painter.invalidate();
                if matches!(event, Event::Quit) {
                    // 退出同样检查游戏、传输和设置写入，不能直接终止进程。
                    view.close_request();
                }
            }
            Event::Hide if view.tray.as_ref().is_some_and(tray::Tray::available) => {
                view.window.set_visible(false)
            }
            _ => {}
        }
        self.schedule(Instant::now());
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        if events.exiting() {
            // 如果窗口创建失败，Windows 的消息泵尚未收到过窗口消息，需要跳过最后一次等待。
            events.set_control_flow(ControlFlow::Poll);
            return;
        }
        if self.wake.is_some_and(|time| time <= Instant::now()) {
            self.wake = None;
            // 应用自身的重绘可以只提交发生变化的屏幕区域。隐藏时同样推进游戏恢复与退出。
            self.redraw(events);
        }
        if !events.exiting() && self.memory.due.is_some_and(|time| time <= Instant::now()) {
            self.memory.due = None;
            if self.app.idle_workspace() == self.memory.workspace
                && let Some(view) = self.view.as_mut().filter(|v| v.visible())
                && self.memory.release()
            {
                // Windows 可能同时移出热页。立即完整重绘，让真正需要的代码、字体与纹理重新驻留，
                // 避免把整个界面的缺页开销推给下一次输入，测量时也能反映实际使用的页面。
                view.painter.invalidate();
                self.redraw(events);
            }
        }
        // 没有新的切页事件时只保留原来的唤醒请求，不引入周期性定时器。
        let next = self.wake.into_iter().chain(self.memory.due).min();
        events.set_control_flow(if events.exiting() {
            ControlFlow::Poll
        } else {
            next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil)
        });
    }
}
