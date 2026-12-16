//! 视频是原生窗口内唯一的 WebView2 子控件。egui 只提供当前帧的位置和已点击的视频地址，
//! COM 对象始终留在窗口线程上，关闭弹层或更换视频立即撤销旧会话。
mod player;

use egui::{Context, Id, Rect};
use std::{
    cell::{Cell, OnceCell},
    rc::Rc,
};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller;
use windows::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{RDW_INTERNALPAINT, RedrawWindow};
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::{Fullscreen, Window},
};

// egui 的临时数据同时按 Id 和类型索引。这里只存放可跨线程的值，不把控制器放进 Context。
#[derive(Clone)]
struct Request {
    area: Rect,
    source: String,
}

#[derive(Clone)]
struct Failure {
    source: String,
    message: String,
}

pub(super) fn begin(ctx: &Context) {
    ctx.data_mut(|data| data.remove::<Request>(Id::NULL));
}

/// 只在用户已经点开视频的弹层中调用。失败时保留错误直到弹层关闭，避免每帧反复联网。
pub(crate) fn show(ctx: &Context, area: Rect, source: &str) -> Result<(), String> {
    ctx.data_mut(|data| {
        data.insert_temp(
            Id::NULL,
            Request {
                area,
                source: source.to_owned(),
            },
        );
        if let Some(error) = data
            .get_temp::<Failure>(Id::NULL)
            .filter(|e| e.source == source)
        {
            return Err(error.message);
        }
        Ok(())
    })
}

#[derive(Default)]
pub(super) struct Host {
    active: Option<Rc<Session>>,
    bounds: Option<RECT>,
    // 只恢复由播放控件主动进入的全屏，避免覆盖用户原本的窗口状态。
    fullscreen: bool,
}

// 异步事件仅保存 Weak<Session>。取消时即使环境初始化还未完成，也不会在后台启动播放。
struct Session {
    source: String,
    hwnd: HWND,
    controller: OnceCell<Controller>,
    error: OnceCell<String>,
    fullscreen: Cell<bool>,
    escape: Cell<bool>,
}

struct Controller(ICoreWebView2Controller);

impl Drop for Controller {
    fn drop(&mut self) {
        // 显式关闭会同时中断音视频、注销事件和销毁原生子窗口。
        if let Err(error) = unsafe { self.0.Close() } {
            eprintln!("关闭视频播放器失败，{error}");
        }
    }
}

impl Session {
    fn redraw(&self) {
        // WebView2 回调发生在当前线程两帧之间，主动让 winit 在下一次消息循环唤醒。
        // 沿用 winit 的内部重绘请求。全屏时父窗口的客户区会完全被子窗口裁掉，
        // 不能依赖可见区域失效来收到 WM_PAINT，也不能在事件回调内直接关闭控制器。
        unsafe {
            RedrawWindow(
                self.hwnd.0,
                std::ptr::null(),
                std::ptr::null_mut(),
                RDW_INTERNALPAINT,
            );
        }
    }

    fn fail(&self, message: &str, error: impl std::fmt::Display) {
        if self.error.set(message.to_owned()).is_ok() {
            eprintln!("视频播放失败，{message}（{error}）");
            self.redraw();
        }
    }
}

impl Host {
    pub(super) fn forward_escape(&self, input: &mut egui::RawInput) {
        // 全屏内的 Esc 由浏览器恢复播放器尺寸，普通播放时才送回弹层。
        if self
            .active
            .as_ref()
            .is_some_and(|s| s.escape.replace(false))
        {
            for pressed in [true, false] {
                input.events.push(egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: input.modifiers,
                });
            }
        }
    }

    pub(super) fn parent_moved(&self) {
        // 即便客户区尺寸不变，播放器的屏幕坐标也会影响鼠标提示和输入位置。
        if let Some(session) = &self.active
            && let Some(controller) = session.controller.get()
            && let Err(error) = unsafe { controller.0.NotifyParentWindowPositionChanged() }
        {
            session.fail("播放器窗口已失效", error);
        }
    }

    /// 返回值表示子窗口覆盖范围是否发生变化，供父窗口补画先前被遮挡的内容。
    pub(super) fn sync(
        &mut self,
        ctx: &Context,
        window: &Window,
        scale: f32,
        visible: bool,
    ) -> bool {
        let request = ctx.data_mut(|data| {
            let request = data.get_temp::<Request>(Id::NULL);
            if let Some(failure) = data.get_temp::<Failure>(Id::NULL) {
                if request
                    .as_ref()
                    .is_some_and(|req| req.source == failure.source)
                {
                    return None;
                }
                data.remove::<Failure>(Id::NULL);
            }
            request
        });
        let previous = self.bounds;
        if self
            .active
            .as_ref()
            .is_some_and(|s| request.as_ref().is_none_or(|r| s.source != r.source))
        {
            self.close(window);
        }
        if let Some(req) = request
            && let Err(message) = self.update(window, &req, scale, visible)
        {
            self.close(window);
            ctx.data_mut(|data| {
                data.insert_temp(
                    Id::NULL,
                    Failure {
                        source: req.source,
                        message,
                    },
                )
            });
            window.request_redraw();
        }
        self.bounds != previous
    }

    fn close(&mut self, window: &Window) {
        self.active = None;
        self.bounds = None;
        if self.fullscreen {
            self.fullscreen = false;
            window.set_fullscreen(None);
        }
    }

    fn update(
        &mut self,
        window: &Window,
        req: &Request,
        scale: f32,
        visible: bool,
    ) -> Result<(), String> {
        if self.active.is_none() {
            // 最小化时不启动异步浏览器进程，在可见且有明确播放区域后才创建。
            if !visible || !req.area.is_positive() {
                return Ok(());
            }
            let RawWindowHandle::Win32(raw) = window
                .window_handle()
                .map_err(|_| "无法取得播放窗口")?
                .as_raw()
            else {
                return Err("播放器需要 Windows 桌面窗口".into());
            };
            let session = Rc::new(Session {
                source: req.source.clone(),
                hwnd: HWND(raw.hwnd.get() as _),
                controller: OnceCell::new(),
                error: OnceCell::new(),
                fullscreen: Cell::new(false),
                escape: Cell::new(false),
            });
            player::start(&session)?;
            self.active = Some(session);
        }
        let session = self.active.as_ref().expect("已创建播放会话");
        if let Some(message) = session.error.get() {
            return Err(message.clone());
        }
        let Some(controller) = session.controller.get() else {
            // 初始化由 winit 消息泵驱动。期间 egui 正常响应关闭、切换页面和拖动窗口。
            return Ok(());
        };

        let fullscreen = session.fullscreen.get();
        if fullscreen && window.fullscreen().is_none() {
            window.set_fullscreen(Some(Fullscreen::Borderless(None)));
            self.fullscreen = true;
        } else if !fullscreen && self.fullscreen {
            window.set_fullscreen(None);
            self.fullscreen = false;
        }

        // egui 使用逻辑点，WebView2 控制器默认使用相对客户区左上角的物理像素。
        // 两侧分别取整并限制到窗口内部，避免缩放后盖住周围的关闭按钮。
        let size = window.inner_size();
        let width = size.width as i32;
        let height = size.height as i32;
        let pixel = |value: f32, limit| ((value * scale).round() as i32).clamp(0, limit);
        let area = req.area;
        let rect = if fullscreen {
            RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            }
        } else {
            RECT {
                left: pixel(area.left(), width),
                top: pixel(area.top(), height),
                right: pixel(area.right(), width),
                bottom: pixel(area.bottom(), height),
            }
        };
        let bounds = (visible && rect.left < rect.right && rect.top < rect.bottom).then_some(rect);
        if self.bounds != bounds {
            // 先移动子窗口，再显示。无变化的帧不发 COM 消息，以免拖慢动画或视频。
            unsafe {
                if let Some(rect) = bounds {
                    controller.0.SetBounds(rect).map_err(|error| {
                        eprintln!("调整视频播放区域失败，{error}");
                        "无法调整视频播放区域"
                    })?;
                }
                if self.bounds.is_some() != bounds.is_some() {
                    controller
                        .0
                        .SetIsVisible(bounds.is_some())
                        .map_err(|error| {
                            eprintln!("切换视频窗口可见性失败，{error}");
                            "播放器窗口已失效"
                        })?;
                }
            }
            self.bounds = bounds;
        }
        Ok(())
    }
}
