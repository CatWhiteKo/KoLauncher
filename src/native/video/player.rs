//! 只承载启动器生成的播放器页面。整合包说明中的 HTML、iframe 属性和脚本均不传给浏览器。
use super::{Controller, Session};
use std::rc::Rc;
use url::Url;
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Win32::{
        Foundation::{E_POINTER, HGLOBAL},
        System::Com::{STREAM_SEEK_SET, StructuredStorage::CreateStreamOnHGlobal},
    },
    core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, Result as WinResult, w},
};

// 沿用桌面应用的 bundle ID。由 WebView2 在内存中应答这个地址，绝不向站点发送详情页内容。
// 这样 iframe 会携带真实的 HTTPS 来源，符合 YouTube 嵌入播放器的 Referer 要求。
const PAGE: &str = "https://org.kolauncher.desktop/";
const RUNTIME: &str = "无法启动播放器，请安装或更新 Microsoft Edge WebView2 运行时";
const LOAD: &str = "视频加载失败，请检查网络或稍后重试";

/// 使用规范化地址重新构造有限的播放器参数。直链只能作为 video 资源，不能成为网页。
fn media(source: &str) -> Option<(Url, bool)> {
    let mut url = Url::parse(source).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let mut query = url.query_pairs();
    match url.host_str()? {
        "www.youtube-nocookie.com" => {
            let id = url.path().strip_prefix("/embed/")?;
            if id.len() != 11
                || !id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            {
                return None;
            }
            if let Some((name, value)) = query.next()
                && (name != "start" || value.parse::<u32>().is_err() || query.next().is_some())
            {
                return None;
            }
            url.query_pairs_mut()
                .append_pair("origin", PAGE.trim_end_matches('/'))
                .append_pair("autoplay", "1")
                .append_pair("playsinline", "1");
        }
        "player.bilibili.com" if url.path() == "/player.html" => {
            let (key, value) = query.next()?;
            match key.as_ref() {
                "bvid"
                    if value.starts_with("BV")
                        && value.len() == 12
                        && value.bytes().all(|c| c.is_ascii_alphanumeric()) => {}
                "aid" if value.parse::<u64>().ok()? > 0 => {}
                _ => return None,
            }
            let mut params = format!("{key}={value}&autoplay=1&danmaku=0");
            if let Some((name, value)) = query.next() {
                let page = value.parse::<u32>().ok()?;
                if !matches!(name.as_ref(), "p" | "page") || page == 0 || query.next().is_some() {
                    return None;
                }
                // 官方外链播放器使用 p 指定分集，网页链接有时使用 page。
                params.push_str(&format!("&p={page}"));
            }
            url.set_query(Some(&params));
        }
        "cdn.modrinth.com" | "media.forgecdn.net" | "cdn.feed-the-beast.com" | "i.imgur.com"
            if url.query().is_none()
                && url.path().rsplit_once('.').is_some_and(|(_, ext)| {
                    ext.eq_ignore_ascii_case("mp4") || ext.eq_ignore_ascii_case("webm")
                }) =>
        {
            return Some((url, false));
        }
        _ => return None,
    }
    Some((url, true))
}

pub(super) fn start(session: &Rc<Session>) -> std::result::Result<(), String> {
    let (url, embed) = media(&session.source).ok_or("此视频地址不支持内嵌播放")?;
    // WebView2 也使用这份启动器的数据目录，创建环境前检查路径中的目录链接。
    let root = crate::io::launcher_dir().map_err(|error| error.to_string())?;
    let directory = crate::game::checked_path(&root, "data/Video", true)
        .map_err(|error| format!("无法访问播放器数据目录，{error:#}"))?;
    let weak = Rc::downgrade(session);
    // winit 已为窗口拖放调用 OleInitialize，当前线程属于 STA。继续沿用同一个消息循环，
    // 不同步等待浏览器启动，避免启动器被嵌套消息泵阻塞或重新进入 egui。
    unsafe {
        let options = CoreWebView2EnvironmentOptions::default();
        // 只有用户明确点击后才创建这份独立环境，允许点击直接触发有声播放。
        options
            .set_additional_browser_arguments("--autoplay-policy=no-user-gesture-required".into());
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(directory.as_os_str()),
            &ICoreWebView2EnvironmentOptions::from(options),
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
                if let Some(session) = weak.upgrade()
                    && let Err(error) = result.and_then(|()| {
                        let env = env.ok_or(E_POINTER)?;
                        create_controller(&session, env, url, embed)
                    })
                {
                    session.fail(RUNTIME, error);
                }
                Ok(())
            })),
        )
        .map_err(|error| {
            eprintln!("创建 WebView2 环境失败，{error}");
            RUNTIME.to_owned()
        })
    }
}

fn create_controller(
    session: &Rc<Session>,
    env: ICoreWebView2Environment,
    url: Url,
    embed: bool,
) -> WinResult<()> {
    let weak = Rc::downgrade(session);
    unsafe {
        // 只用专属数据目录下的隐私窗口，不复用系统浏览器的账号、Cookie、历史或扩展。
        let host = env.cast::<ICoreWebView2Environment10>()?;
        let opts = host.CreateCoreWebView2ControllerOptions()?;
        opts.SetIsInPrivateModeEnabled(true)?;
        host.CreateCoreWebView2ControllerWithOptions(
            session.hwnd,
            &opts,
            &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                move |result, control| {
                    // 即使在等待期间用户关闭了弹层，也应立即 Close 迟到的子窗口。
                    let control = control.map(Controller);
                    if let Some(session) = weak.upgrade() {
                        let initialized = result.and_then(|()| {
                            let controller = control.ok_or(E_POINTER)?;
                            configure(&session, &controller.0, &env, url, embed)?;
                            let _ = session.controller.set(controller);
                            Ok(())
                        });
                        match initialized {
                            Ok(()) => session.redraw(),
                            Err(error) => session.fail(RUNTIME, error),
                        }
                    }
                    Ok(())
                },
            )),
        )
    }
}

fn configure(
    session: &Rc<Session>,
    controller: &ICoreWebView2Controller,
    env: &ICoreWebView2Environment,
    url: Url,
    embed: bool,
) -> WinResult<()> {
    unsafe {
        // 先隐藏默认的白色窗口，装好隔离规则且父窗口算出像素坐标后再显示。
        controller.SetIsVisible(false)?;
        controller
            .cast::<ICoreWebView2Controller2>()?
            .SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: 255,
                R: 0,
                G: 0,
                B: 0,
            })?;
        controller
            .cast::<ICoreWebView2Controller4>()?
            .SetAllowExternalDrop(false)?;
        let web = controller.CoreWebView2()?;
        restrict(&web, embed.then(|| url.as_str().to_owned()))?;
        observe(session, controller, &web)?;
        serve(&web, env, url, embed)?;
        web.Navigate(&HSTRING::from(PAGE))
    }
}

/// 所有事件在子窗口 Close 时一并解除。持有的闭包不捕获 WebView 或控制器本身。
fn restrict(web: &ICoreWebView2, frame: Option<String>) -> WinResult<()> {
    unsafe {
        let settings = web.Settings()?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.SetIsZoomControlEnabled(false)?;
        settings.SetIsBuiltInErrorPageEnabled(false)?;
        settings
            .cast::<ICoreWebView2Settings3>()?
            .SetAreBrowserAcceleratorKeysEnabled(false)?;

        // 顶层仅接受内存页面。子框架仅接受此次点击对应的官方嵌入地址。
        let mut token = 0;
        web.add_NavigationStarting(&navigation(Some(PAGE.to_owned())), &mut token)?;
        web.add_FrameNavigationStarting(&navigation(frame), &mut token)?;
        web.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
                args.ok_or(E_POINTER)?.SetHandled(true)
            })),
            &mut token,
        )?;
        web.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                args.ok_or(E_POINTER)?
                    .SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)
            })),
            &mut token,
        )?;
        // 下载和唤起外部应用由独立回调处理，单靠禁止窗口导航不能阻止这两种行为。
        web.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new(|_, args| {
                let args = args.ok_or(E_POINTER)?;
                args.SetCancel(true)?;
                args.SetHandled(true)
            })),
            &mut token,
        )?;
        web.cast::<ICoreWebView2_18>()?
            .add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
                    args.ok_or(E_POINTER)?.SetCancel(true)
                })),
                &mut token,
            )?;
        Ok(())
    }
}

fn navigation(allowed: Option<String>) -> ICoreWebView2NavigationStartingEventHandler {
    NavigationStartingEventHandler::create(Box::new(move |_, args| unsafe {
        let args = args.ok_or(E_POINTER)?;
        let mut ptr = PWSTR::null();
        args.Uri(&mut ptr)?;
        if allowed.as_deref() != Some(take_pwstr(ptr).as_str()) {
            args.SetCancel(true)?;
        }
        Ok(())
    }))
}

/// 传给 WebView 的只有启动器拼出的固定标签和已经验证并转义的媒体地址。
fn serve(
    web: &ICoreWebView2,
    env: &ICoreWebView2Environment,
    url: Url,
    embed: bool,
) -> WinResult<()> {
    let src = url.as_str().replace('&', "&amp;").replace('"', "&quot;");
    let origin = url.origin().ascii_serialization();
    let (policy, tag) = if embed {
        (
            format!("frame-src {origin}"),
            format!(
                r#"<iframe src="{src}" sandbox="allow-scripts allow-same-origin allow-presentation" allow="autoplay; encrypted-media; fullscreen" allowfullscreen></iframe>"#
            ),
        )
    } else {
        (
            format!("media-src {origin}"),
            format!(
                r#"<video src="{src}" controls autoplay playsinline controlslist="nodownload noremoteplayback" disablepictureinpicture></video>"#
            ),
        )
    };
    let html = format!(
        r#"<!doctype html><html><head><meta charset="utf-8">
        <meta name="referrer" content="strict-origin-when-cross-origin">
        <meta http-equiv="Content-Security-Policy" content="default-src 'none'; base-uri 'none'; form-action 'none'; style-src 'unsafe-inline'; {policy}">
        <style>html,body,iframe,video{{width:100%;height:100%;margin:0;border:0;overflow:hidden;background:black}}</style>
        </head><body>{tag}</body></html>"#
    );

    let env = env.clone();
    unsafe {
        // 仅截获启动器自己的固定页面，视频分片、字幕及解码均由官方播放器或浏览器处理。
        web.AddWebResourceRequestedFilter(
            &HSTRING::from(PAGE),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
        )?;
        web.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
                stream
                    .Write(html.as_ptr().cast(), html.len() as u32, None)
                    .ok()?;
                stream.Seek(0, STREAM_SEEK_SET, None)?;
                let response = env.CreateWebResourceResponse(
                    &stream,
                    200,
                    w!("OK"),
                    w!("Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\n"),
                )?;
                args.ok_or(E_POINTER)?.SetResponse(&response)
            })),
            &mut 0,
        )
    }
}

fn observe(
    session: &Rc<Session>,
    controller: &ICoreWebView2Controller,
    web: &ICoreWebView2,
) -> WinResult<()> {
    let mut token = 0;
    unsafe {
        // 顶层页面和嵌入视频分别通知加载结果。主动拦截站外跳转不影响原视频继续播放。
        let weak = Rc::downgrade(session);
        let completed = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
            let args = args.ok_or(E_POINTER)?;
            let mut success = BOOL::default();
            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
            args.IsSuccess(&mut success)?;
            if !success.as_bool() {
                args.WebErrorStatus(&mut status)?;
                if status != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED
                    && let Some(session) = weak.upgrade()
                {
                    session.fail(LOAD, status.0);
                }
            }
            Ok(())
        }));
        web.add_NavigationCompleted(&completed, &mut token)?;
        web.add_FrameNavigationCompleted(&completed, &mut token)?;

        let weak = Rc::downgrade(session);
        web.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                args.ok_or(E_POINTER)?.ProcessFailedKind(&mut kind)?;
                if matches!(
                    kind,
                    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                        | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                        | COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED
                ) && let Some(session) = weak.upgrade()
                {
                    session.fail("视频播放器意外退出，请重新打开", kind.0);
                }
                Ok(())
            })),
            &mut token,
        )?;

        // 浏览器报告 DOM 全屏变化，交由下一帧的 winit 窗口处理，保留系统原有的窗口尺寸。
        let weak = Rc::downgrade(session);
        web.add_ContainsFullScreenElementChanged(
            &ContainsFullScreenElementChangedEventHandler::create(Box::new(move |web, _| {
                if let Some(session) = weak.upgrade() {
                    let mut full = BOOL::default();
                    web.ok_or(E_POINTER)?.ContainsFullScreenElement(&mut full)?;
                    session.fullscreen.set(full.as_bool());
                    session.redraw();
                }
                Ok(())
            })),
            &mut token,
        )?;

        let weak = Rc::downgrade(session);
        controller.add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                let args = args.ok_or(E_POINTER)?;
                let mut key = 0;
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                args.VirtualKey(&mut key)?;
                args.KeyEventKind(&mut kind)?;
                if key == 0x1b
                    && kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                    && let Some(session) = weak.upgrade()
                    && !session.fullscreen.get()
                {
                    args.SetHandled(true)?;
                    session.escape.set(true);
                    session.redraw();
                }
                Ok(())
            })),
            &mut token,
        )
    }
}
