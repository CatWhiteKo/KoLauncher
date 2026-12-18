//! Windows 托盘随主窗口存活。回调只投递命令，不在 Shell 菜单循环内重入 egui。
use super::Event;
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use std::{cell::RefCell, os::windows::ffi::OsStrExt, path::Path, ptr};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Shell::{
            DefSubclassProc, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
            NOTIFYICONDATAW, RemoveWindowSubclass, SetWindowSubclass, Shell_NotifyIconW,
        },
        WindowsAndMessaging::*,
    },
};
use winit::{
    event_loop::EventLoopProxy,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};

const ICON_ID: usize = 1;
const TRAY_MESSAGE: u32 = WM_APP + 751;
const WAKE_MESSAGE: u32 = WM_APP + 752;
thread_local! {static PROXY:RefCell<Option<EventLoopProxy<Event>>>=const {RefCell::new(None)};}
fn notify(event: Event) {
    PROXY.with(|slot| {
        if let Some(proxy) = slot.borrow().as_ref() {
            let _ = proxy.send_event(event);
        }
    });
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

// 只用规范路径摘要标记主窗口，使不同便携副本互不干扰。
fn property(root: &Path) -> Result<Vec<u16>> {
    let mut hash = Sha256::new();
    for unit in root.canonicalize()?.as_os_str().encode_wide() {
        hash.update(unit.to_le_bytes());
    }
    Ok(wide(&format!(
        "KoLauncher.Wake.{}",
        hex::encode(hash.finalize())
    )))
}
pub(crate) fn wake(root: &Path) -> bool {
    let Ok(key) = property(root) else {
        return false;
    };
    struct Search {
        key: Vec<u16>,
        sent: bool,
    }
    unsafe extern "system" fn find(hwnd: HWND, data: LPARAM) -> i32 {
        // SAFETY: EnumWindows 同步调用，data 在枚举结束前指向当前线程的 Search。
        let search = unsafe { &mut *(data as *mut Search) };
        // SAFETY: 属性名已补 NUL，窗口句柄由系统提供。唤醒消息不传递指针或文件名。
        unsafe {
            if GetPropW(hwnd, search.key.as_ptr()) == hwnd {
                let mut pid = 0;
                if GetWindowThreadProcessId(hwnd, &mut pid) != 0 && pid != 0 {
                    AllowSetForegroundWindow(pid);
                    search.sent = PostMessageW(hwnd, WAKE_MESSAGE, 0, 0) != 0;
                    if search.sent {
                        return 0;
                    }
                }
            }
        }
        1
    }
    let mut search = Search { key, sent: false };
    // SAFETY: 回调只在枚举期间借用参数，包含隐藏的顶层窗口。
    unsafe {
        EnumWindows(Some(find), ptr::from_mut(&mut search) as LPARAM);
    }
    search.sent
}

// 每次右键按当前界面语言创建菜单，选择完毕即释放原生资源。
fn menu(hwnd: HWND) {
    let english = crate::locale::english();
    let open = wide(if english {
        "Open KoLauncher"
    } else {
        "打开 KoLauncher"
    });
    let hide = wide(if english {
        "Hide to tray"
    } else {
        "隐藏到托盘"
    });
    let quit = wide(if english { "Exit" } else { "退出" });
    // SAFETY: 菜单仅由当前线程持有，字符串存活至菜单销毁。
    let choice = unsafe {
        let mut point = POINT::default();
        if GetCursorPos(&mut point) == 0 {
            return;
        }
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        AppendMenuW(menu, MF_STRING, 1, open.as_ptr());
        if IsWindowVisible(hwnd) != 0 {
            AppendMenuW(menu, MF_STRING, 2, hide.as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
        AppendMenuW(menu, MF_STRING, 3, quit.as_ptr());
        SetForegroundWindow(hwnd);
        let result = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            ptr::null(),
        );
        DestroyMenu(menu);
        PostMessageW(hwnd, WM_NULL, 0, 0);
        result
    };
    match choice {
        1 => notify(Event::Show),
        2 => notify(Event::Hide),
        3 => notify(Event::Quit),
        _ => {}
    }
}
unsafe extern "system" fn callback(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _id: usize,
    restart: usize,
) -> LRESULT {
    match msg {
        WAKE_MESSAGE => notify(Event::Show),
        TRAY_MESSAGE if w == ICON_ID => match l as u32 {
            WM_LBUTTONUP => notify(Event::Show),
            WM_RBUTTONUP => menu(hwnd),
            _ => {}
        },
        value if restart != 0 && value as usize == restart => notify(Event::TaskbarCreated),
        // SAFETY: 原窗口过程链继续接收输入、关闭及销毁通知。
        _ => return unsafe { DefSubclassProc(hwnd, msg, w, l) },
    }
    0
}

pub(super) struct Tray {
    icon: NOTIFYICONDATAW,
    key: Vec<u16>,
    active: bool,
}
impl Tray {
    pub(super) fn attach(
        window: &Window,
        root: &Path,
        proxy: EventLoopProxy<Event>,
    ) -> Result<Self> {
        let RawWindowHandle::Win32(handle) = window.window_handle()?.as_raw() else {
            anyhow::bail!("主窗口不支持托盘。")
        };
        let hwnd = handle.hwnd.get() as HWND;
        let key = property(root)?;
        let restart = wide("TaskbarCreated");
        let mut tip = [0; 128];
        for (slot, unit) in tip.iter_mut().zip("KoLauncher".encode_utf16()) {
            *slot = unit;
        }
        // SAFETY: 当前线程拥有主窗口，编号 1 对应 build.rs 的 set_icon。LoadIconW 返回共享图标。
        let icon = unsafe {
            let message = RegisterWindowMessageW(restart.as_ptr());
            ensure!(
                SetWindowSubclass(hwnd, Some(callback), ICON_ID, message as usize) != 0,
                "无法注册托盘回调。"
            );
            if SetPropW(hwnd, key.as_ptr(), hwnd) == 0 {
                eprintln!("无法注册重复启动唤醒入口。");
            }
            NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: ICON_ID as u32,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: TRAY_MESSAGE,
                hIcon: LoadIconW(GetModuleHandleW(ptr::null()), 1usize as *const u16),
                szTip: tip,
                ..Default::default()
            }
        };
        PROXY.with(|slot| *slot.borrow_mut() = Some(proxy));
        let mut tray = Self {
            icon,
            key,
            active: false,
        };
        tray.register();
        Ok(tray)
    }
    pub(super) fn available(&self) -> bool {
        self.active
    }
    pub(super) fn register(&mut self) {
        // SAFETY: Shell 只在调用期间读取结构体，资源管理器重启时允许重新注册。
        self.active = !self.icon.hIcon.is_null()
            && unsafe {
                Shell_NotifyIconW(NIM_ADD, &self.icon) != 0
                    || Shell_NotifyIconW(NIM_MODIFY, &self.icon) != 0
            };
        if !self.active {
            eprintln!("系统托盘不可用，游戏启动后将最小化到任务栏。");
        }
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        PROXY.with(|slot| *slot.borrow_mut() = None);
        // SAFETY: 在主窗口销毁前撤销同一个图标、属性和窗口子类。
        unsafe {
            if self.active {
                Shell_NotifyIconW(NIM_DELETE, &self.icon);
            }
            RemovePropW(self.icon.hWnd, self.key.as_ptr());
            RemoveWindowSubclass(self.icon.hWnd, Some(callback), ICON_ID);
        }
    }
}
