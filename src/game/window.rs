//! 在本次游戏的进程树内等待可见窗口。Java 创建成功与窗口出现是两个不同的事件，
//! 因此准备资源、启动失败或等待子进程期间都不会提前隐藏启动器。

use std::time::{Duration, Instant};

/// 由持有游戏子进程的等待线程在收到停止请求后调用。返回 true 只表示请求已送达，
/// 实例仍由原任务占用，直到游戏保存完成并真正退出。
pub(super) fn request_close(pid: u32, wrapped: bool) -> std::io::Result<bool> {
    #[cfg(windows)]
    {
        // 每次停止都重新核对窗口归属，避免沿用游戏切换全屏前的旧窗口句柄。
        windows::find(&GameWindow::new(pid, false, wrapped, None), true)
    }
    #[cfg(unix)]
    {
        // 直接启动的 Java 一直由当前线程持有。包装器则只能操作经父链验证的游戏窗口或 Java。
        let target = if !wrapped {
            pid
        } else {
            #[cfg(target_os = "linux")]
            {
                let game = GameWindow::new(pid, false, true, None);
                let Some(desktop) = &game.desktop else {
                    return Ok(false);
                };
                return desktop.find(&game, true).map_err(std::io::Error::other);
            }
            #[cfg(target_os = "macos")]
            {
                let game = GameWindow::new(pid, false, true, None);
                let Some(owner) = macos::owner(&game, false) else {
                    return Ok(false);
                };
                owner
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            return Ok(false);
        };
        // SAFETY: 只向单个正 PID 发送可由 JVM 处理的退出信号，排除进程组及特殊 PID。
        if target <= 1 || target > libc::pid_t::MAX as u32 {
            return Ok(false);
        }
        if unsafe { libc::kill(target as libc::pid_t, libc::SIGTERM) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(true)
    }
}

pub(super) struct GameWindow {
    pid: u32,
    #[cfg(any(windows, target_os = "linux"))]
    maximize: bool,
    #[cfg(windows)]
    legacy_size: Option<(u16, u16)>,
    wrapped: bool,
    next: Instant,
    #[cfg(target_os = "linux")]
    desktop: Option<x11::Desktop>,
}

impl GameWindow {
    pub(super) fn new(
        pid: u32,
        maximize: bool,
        wrapped: bool,
        legacy_size: Option<(u16, u16)>,
    ) -> Self {
        // 旧客户端尺寸补正只针对 Windows 原生窗口，其他桌面沿用其自身的窗口管理策略。
        #[cfg(not(windows))]
        let _ = legacy_size;
        #[cfg(not(any(windows, target_os = "linux")))]
        let _ = maximize;
        Self {
            pid,
            #[cfg(any(windows, target_os = "linux"))]
            maximize,
            #[cfg(windows)]
            legacy_size,
            wrapped,
            next: Instant::now(),
            #[cfg(target_os = "linux")]
            desktop: x11::Desktop::connect()
                .inspect_err(|error| eprintln!("无法连接游戏窗口所在的 X11 桌面，{error:#}"))
                .ok(),
        }
    }

    /// 控制台每次读完一批输出都能调用此方法。按时间节流，避免刷屏时反复枚举系统窗口。
    /// 调用者收到 true 后移除监测对象，玩家在游戏中手动还原窗口时不会再次被最大化。
    pub(super) fn poll(&mut self) -> bool {
        let now = Instant::now();
        if now < self.next {
            return false;
        }
        self.next = now + Duration::from_millis(250);
        #[cfg(windows)]
        {
            windows::find(self, false).unwrap_or(false)
        }
        #[cfg(target_os = "linux")]
        {
            let Some(desktop) = &self.desktop else {
                return false;
            };
            match desktop.find(self, false) {
                Ok(visible) => visible,
                Err(error) => {
                    // 显示服务器断开时停止查询，进程、日志与时长统计仍由原任务负责。
                    eprintln!("无法继续检测 X11 游戏窗口，{error:#}");
                    self.desktop = None;
                    false
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            macos::owner(self, true).is_some()
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        {
            false
        }
    }

    /// Unix 包装器有时用 exec 原位替换进程，有时另起 Java。只沿候选窗口进程的父链回溯，
    /// 不把桌面上其他正在运行的 Java 实例认作这次启动。父进程退出或权限不足时放弃本轮。
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn owns(&self, mut pid: u32) -> bool {
        if !self.wrapped {
            return pid == self.pid;
        }
        #[cfg(target_os = "linux")]
        if !std::fs::read_link(format!("/proc/{pid}/exe"))
            .is_ok_and(|path| path.file_name().is_some_and(|name| name == "java"))
        {
            return false;
        }
        #[cfg(target_os = "macos")]
        if !macos::is_java(pid) {
            return false;
        }
        // 限制查询深度，防止进程号在查询途中被复用而出现循环。
        for _ in 0..64 {
            if pid == self.pid {
                return true;
            }
            if pid <= 1 {
                break;
            }
            #[cfg(target_os = "linux")]
            let parent = std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                // 进程名本身也可以带空格和括号，最后一个右括号之后才是运行状态、父 PID。
                .and_then(|stat| {
                    stat.rsplit_once(')')?
                        .1
                        .split_whitespace()
                        .nth(1)?
                        .parse()
                        .ok()
                });
            #[cfg(target_os = "macos")]
            let parent = macos::info(pid).map(|entry| entry.pbi_ppid);
            let Some(parent) = parent else { break };
            pid = parent;
        }
        false
    }
}

#[cfg(windows)]
mod windows {
    use super::GameWindow;
    use std::{
        collections::HashMap,
        os::windows::io::{FromRawHandle, OwnedHandle},
    };
    use windows_sys::Win32::{
        Foundation::{FILETIME, HWND, INVALID_HANDLE_VALUE, LPARAM, RECT},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
        UI::WindowsAndMessaging::{
            EnumChildWindows, EnumWindows, GW_OWNER, GWL_STYLE, GetClassNameW, GetClientRect,
            GetSystemMetrics, GetWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId,
            IsIconic, IsWindowVisible, IsZoomed, PostMessageW, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN, SW_MAXIMIZE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER,
            SetWindowPos, ShowWindowAsync, WM_CLOSE, WS_CAPTION, WS_MAXIMIZEBOX, WS_POPUP,
        },
    };

    /// 系统快照中的父 PID 可能已被复用。子进程不能早于对应的父进程创建。
    fn created(pid: u32) -> Option<u64> {
        // SAFETY: 只请求进程查询权限，句柄成功打开后立即交给 OwnedHandle 负责关闭。
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let _guard = unsafe { OwnedHandle::from_raw_handle(handle) };
        let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
        // SAFETY: handle 在作用域内有效，四个独立的输出缓冲在调用期间均由当前线程独占。
        let ok = unsafe { GetProcessTimes(handle, &mut start, &mut end, &mut kernel, &mut user) };
        (ok != 0)
            .then_some((u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime))
    }

    /// 只有使用包装器，且发现了符合游戏窗口类名的候选时才读取进程快照。
    /// 不读取程序路径或命令行，只保留父进程标识和 Java 入口标志。
    fn processes() -> HashMap<u32, (u32, bool)> {
        let mut tree = HashMap::new();
        // SAFETY: 快照只枚举进程。失败时保持空集合，此轮不会操作任何窗口。
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return tree;
        }
        let _guard = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        // SAFETY: 遍历使用同一有效快照和预设长度的结构体，读取的文件名不越过固定数组末尾。
        let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) };
        while ok != 0 {
            let name = entry
                .szExeFile
                .split(|c| *c == 0)
                .next()
                .unwrap_or_default();
            let java = name.len() <= 9 && {
                let name = String::from_utf16_lossy(name);
                name.eq_ignore_ascii_case("java.exe") || name.eq_ignore_ascii_case("javaw.exe")
            };
            tree.insert(entry.th32ProcessID, (entry.th32ParentProcessID, java));
            ok = unsafe { Process32NextW(snapshot, &mut entry) };
        }
        tree
    }

    struct Search<'a> {
        game: &'a GameWindow,
        tree: Option<HashMap<u32, (u32, bool)>>,
        close: bool,
        result: Option<std::io::Result<bool>>,
    }

    impl Search<'_> {
        fn owns(&mut self, mut pid: u32) -> bool {
            if !self.game.wrapped {
                return pid == self.game.pid;
            }
            let tree = self.tree.get_or_insert_with(processes);
            if !matches!(tree.get(&pid), Some((_, true))) {
                return false;
            }
            let mut latest = u64::MAX;
            for _ in 0..tree.len() {
                let Some(start) = created(pid) else { break };
                if start > latest {
                    break;
                }
                if pid == self.game.pid {
                    return true;
                }
                let Some(&(parent, _)) = tree.get(&pid) else {
                    break;
                };
                if parent == 0 || parent == pid {
                    break;
                }
                latest = start;
                pid = parent;
            }
            false
        }
    }

    /// 最早期的 Applet 嵌在 AWT 的 Frame 里。只有确实带可见游戏画布的框架才算出现，
    /// 避免把 Java 安装提示、报错对话框或加载器进度框误当成游戏窗口。
    unsafe extern "system" fn canvas(window: HWND, data: LPARAM) -> i32 {
        let mut class = [0u16; 64];
        // SAFETY: 同步回调只修改调用方栈中的 found 标志，窗口类名写入本地 UTF-16 数组。
        unsafe {
            let len = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32);
            let name = String::from_utf16_lossy(&class[..len as usize]);
            if matches!(name.as_str(), "SunAwtCanvas" | "LWJGL") && IsWindowVisible(window) != 0 {
                *(data as *mut bool) = true;
                return 0;
            }
        }
        1
    }

    /// 旧 Applet 和部分 LWJGL 2 客户端忽略分辨率参数。依据实际边框和标题栏厚度，
    /// 让目标宽高对应客户区像素，保留原窗口中心，放大时不把标题栏挤出桌面上沿。
    fn resize(window: HWND, client: RECT, size: (u16, u16)) -> bool {
        let dx = i32::from(size.0) - client.right;
        let dy = i32::from(size.1) - client.bottom;
        if dx == 0 && dy == 0 {
            return true;
        }
        let mut outer = RECT::default();
        // SAFETY: 仅处理已确认进程及类型的游戏窗口。异步改变大小，不改变焦点和窗口层级。
        unsafe {
            if GetWindowRect(window, &mut outer) == 0 {
                return false;
            }
            SetWindowPos(
                window,
                std::ptr::null_mut(),
                (outer.left - dx / 2).max(GetSystemMetrics(SM_XVIRTUALSCREEN)),
                (outer.top - dy / 2).max(GetSystemMetrics(SM_YVIRTUALSCREEN)),
                outer.right - outer.left + dx,
                outer.bottom - outer.top + dy,
                SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOZORDER,
            ) != 0
        }
    }

    unsafe extern "system" fn visit(window: HWND, data: LPARAM) -> i32 {
        // SAFETY: EnumWindows 在调用线程同步枚举，data 是 find 中独占借用的 Search，
        // 只在该次枚举内使用。所有 Win32 查询只写入各自的栈缓冲，窗口消失时跳过本项。
        let search = unsafe { &mut *(data as *mut Search<'_>) };
        let mut pid = 0;
        let mut bounds = RECT::default();
        let mut class = [0u16; 64];
        unsafe {
            if GetWindowThreadProcessId(window, &mut pid) == 0
                || (!search.game.wrapped && pid != search.game.pid)
                || IsWindowVisible(window) == 0
                || !GetWindow(window, GW_OWNER).is_null()
                // 最小化后客户区可能变成零大小，仍可接收关闭消息。启动时仍要求窗口可见且有尺寸。
                || (!search.close && (IsIconic(window) != 0
                    || GetClientRect(window, &mut bounds) == 0
                    || bounds.right <= 0
                    || bounds.bottom <= 0))
            {
                return 1;
            }
            // 类名不受模组自定义标题影响，Java 错误对话框、启动脚本终端都不会触发隐藏。
            let len = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32);
            let name = String::from_utf16_lossy(&class[..len as usize]);
            if !matches!(
                name.as_str(),
                "GLFW30" | "SDL_app" | "Minecraft" | "LWJGL" | "SunAwtFrame"
            ) || !search.owns(pid)
            {
                return 1;
            }
            if name == "SunAwtFrame" {
                // 子窗口可能隔着一层或多层 Panel，EnumChildWindows 会递归枚举全部后代。
                let mut found = false;
                EnumChildWindows(window, Some(canvas), (&raw mut found) as LPARAM);
                if !found {
                    return 1;
                }
            }
            // 进程查询期间窗口可能已经销毁重建。在执行任何窗口操作前再次核对 PID。
            let mut current = 0;
            if GetWindowThreadProcessId(window, &mut current) == 0 || current != pid {
                return 1;
            }
            if search.close {
                // 等同点击窗口关闭按钮。只投递一次，游戏卡顿或保存世界时仍能继续读取日志。
                search.result = Some(if PostMessageW(window, WM_CLOSE, 0, 0) != 0 {
                    Ok(true)
                } else {
                    Err(std::io::Error::last_os_error())
                });
                return 0;
            }
            let style = GetWindowLongW(window, GWL_STYLE) as u32;
            // 不触碰无边框或独占全屏窗口，也不还原已经最大化的游戏。
            if IsZoomed(window) == 0 && style & WS_POPUP == 0 && style & WS_CAPTION == WS_CAPTION {
                if search.game.maximize {
                    if style & WS_MAXIMIZEBOX != 0 && ShowWindowAsync(window, SW_MAXIMIZE) == 0 {
                        return 1;
                    }
                } else if let Some(size) = search.game.legacy_size
                    && !resize(window, bounds, size)
                {
                    return 1;
                }
            }
        }
        search.result = Some(Ok(true));
        0
    }

    pub(super) fn find(game: &GameWindow, close: bool) -> std::io::Result<bool> {
        let mut search = Search {
            game,
            tree: None,
            close,
            result: None,
        };
        // SAFETY: 调用返回前 search 不移动也不被外部访问。回调找到本次窗口后主动结束枚举。
        let complete = unsafe { EnumWindows(Some(visit), (&raw mut search) as LPARAM) };
        // 回调主动停止时系统同样返回零，优先保留回调中记录的投递结果。
        match search.result {
            Some(result) => result,
            None if complete == 0 => Err(std::io::Error::last_os_error()),
            None => Ok(false),
        }
    }
}

// Linux 使用 X11 窗口管理器的标准 EWMH 协议。XWayland 中的游戏同样可用，
// 原生 Wayland 不允许其他应用枚举和操纵窗口，找不到匹配项时保持启动器可见。
#[cfg(target_os = "linux")]
mod x11 {
    use super::GameWindow;
    use anyhow::Result;
    use x11rb::{
        connection::Connection,
        protocol::xproto::{
            AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, MapState, Window,
        },
        rust_connection::RustConnection,
    };

    x11rb::atom_manager! {
        Atoms: AtomsCookie {
            _NET_CLIENT_LIST,
            _NET_CLOSE_WINDOW,
            _NET_WM_PID,
            _NET_WM_STATE,
            _NET_WM_STATE_FULLSCREEN,
            _NET_WM_STATE_MAXIMIZED_HORZ,
            _NET_WM_STATE_MAXIMIZED_VERT,
        }
    }

    pub(super) struct Desktop {
        conn: RustConnection,
        root: Window,
        atoms: Atoms,
    }

    impl Desktop {
        pub(super) fn connect() -> Result<Self> {
            // 每次启动只连接一次显示服务器并解析属性编号，后续轮询复用同一个连接。
            let (conn, index) = x11rb::connect(None)?;
            let root = conn.setup().roots[index].root;
            let atoms = Atoms::new(&conn)?.reply()?;
            Ok(Self { conn, root, atoms })
        }

        pub(super) fn find(&self, game: &GameWindow, close: bool) -> Result<bool> {
            let a = &self.atoms;
            let conn = &self.conn;
            let list = conn
                .get_property(
                    false,
                    self.root,
                    a._NET_CLIENT_LIST,
                    AtomEnum::WINDOW,
                    0,
                    4096,
                )?
                .reply()?;
            let Some(windows) = list.value32() else {
                return Ok(false);
            };
            // 一次发出进程属性查询，再批量读取回复。窗口在此期间被销毁是正常情况，跳过即可。
            let mut requests = Vec::new();
            for window in windows {
                let query =
                    conn.get_property(false, window, a._NET_WM_PID, AtomEnum::CARDINAL, 0, 1)?;
                requests.push((window, query));
            }
            for (window, query) in requests {
                let Some(pid) = query.reply().ok().and_then(|reply| reply.value32()?.next()) else {
                    continue;
                };
                if !game.owns(pid) {
                    continue;
                }
                if close {
                    // 只请求窗口管理器关闭已验证的客户端，避免向包装器或整个进程组发信号。
                    let message =
                        ClientMessageEvent::new(32, window, a._NET_CLOSE_WINDOW, [0, 1, 0, 0, 0]);
                    let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
                    conn.send_event(false, self.root, mask, message)?.check()?;
                    return Ok(true);
                }
                if !conn
                    .get_window_attributes(window)?
                    .reply()
                    .is_ok_and(|attrs| attrs.map_state == MapState::VIEWABLE)
                {
                    continue;
                }
                if game.maximize {
                    // 已全屏的游戏保持原状。仅请求添加水平、垂直最大化，避免将已最大化窗口还原。
                    let Ok(state) = conn
                        .get_property(false, window, a._NET_WM_STATE, AtomEnum::ATOM, 0, 128)?
                        .reply()
                    else {
                        continue;
                    };
                    if !state
                        .value32()
                        .is_some_and(|mut states| states.any(|s| s == a._NET_WM_STATE_FULLSCREEN))
                    {
                        let message = ClientMessageEvent::new(
                            32,
                            window,
                            a._NET_WM_STATE,
                            [
                                1,
                                a._NET_WM_STATE_MAXIMIZED_HORZ,
                                a._NET_WM_STATE_MAXIMIZED_VERT,
                                1,
                                0,
                            ],
                        );
                        let mask =
                            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
                        conn.send_event(false, self.root, mask, message)?.check()?;
                    }
                }
                return Ok(true);
            }
            Ok(false)
        }
    }
}

// macOS 仅通过窗口列表查询可见状态，不读取标题、不采集屏幕，也不申请辅助功能权限。
#[cfg(target_os = "macos")]
mod macos {
    use super::GameWindow;
    use std::{ffi::c_void, mem::MaybeUninit};

    type Object = *const c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGWindowListCopyWindowInfo(options: u32, relative: u32) -> Object;
        static kCGWindowOwnerPID: Object;
        static kCGWindowLayer: Object;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFArrayGetCount(array: Object) -> isize;
        fn CFArrayGetValueAtIndex(array: Object, index: isize) -> Object;
        fn CFDictionaryGetValue(dict: Object, key: Object) -> Object;
        fn CFNumberGetValue(number: Object, kind: isize, value: *mut i32) -> u8;
        fn CFRelease(object: Object);
    }

    pub(super) fn info(pid: u32) -> Option<libc::proc_bsdinfo> {
        let mut entry = MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let len = size_of::<libc::proc_bsdinfo>() as i32;
        // SAFETY: 只向内核提供同一结构体的地址和大小，内核完整写入后才读取其字段。
        unsafe {
            let size = libc::proc_pidinfo(
                pid as i32,
                libc::PROC_PIDTBSDINFO,
                0,
                entry.as_mut_ptr().cast(),
                len,
            );
            (size == len).then(|| entry.assume_init())
        }
    }

    pub(super) fn is_java(pid: u32) -> bool {
        info(pid).is_some_and(|proc| {
            // 只判断进程短名称，不读取命令行或用户的环境变量。
            proc.pbi_comm[..5] == [b'j' as i8, b'a' as i8, b'v' as i8, b'a' as i8, 0]
        })
    }

    pub(super) fn owner(game: &GameWindow, visible_only: bool) -> Option<u32> {
        // SAFETY: 启动只查屏幕上的窗口，停止时允许最小化窗口。字典及其值均由持有的数组保持有效。
        // 两个必需字段是 CFNumber，按 kCFNumberSInt32Type 读取，最终释放唯一的 Copy 引用。
        unsafe {
            let windows = CGWindowListCopyWindowInfo(u32::from(visible_only), 0);
            if windows.is_null() {
                return None;
            }
            let found = (0..CFArrayGetCount(windows)).find_map(|index| {
                let window = CFArrayGetValueAtIndex(windows, index);
                let number = |key| {
                    let field = CFDictionaryGetValue(window, key);
                    let mut value = 0;
                    (!field.is_null() && CFNumberGetValue(field, 3, &mut value) != 0)
                        .then_some(value)
                };
                // 仅匹配普通桌面层，菜单、悬浮层和系统提示不会改变启动器可见性。
                if number(kCGWindowLayer) != Some(0) {
                    return None;
                }
                let pid = u32::try_from(number(kCGWindowOwnerPID)?).ok()?;
                (pid > 0 && game.owns(pid)).then_some(pid)
            });
            CFRelease(windows);
            found
        }
    }
}
