//! Windows 在资源管理器浏览子目录时可能拒绝移动整棵实例目录。
//! 用户明确重试后，只让正在显示该实例的视图回到实例库，不关闭窗口或进程。
use anyhow::{Context, Result, ensure};
use std::{os::windows::ffi::OsStrExt, path::Path};
use windows::{
    Win32::{
        System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance, CoTaskMemFree, IServiceProvider},
        UI::Shell::{
            Common::ITEMIDLIST, IFolderView, ILCreateFromPathW, ILIsEqual, ILIsParent,
            IPersistFolder2, IShellBrowser, IShellWindows, SBSP_ABSOLUTE, SBSP_SAMEBROWSER,
            SID_STopLevelBrowser, ShellWindows,
        },
    },
    core::{Interface, PCWSTR},
};

/// Shell 返回的绝对目录标识由调用方释放，窗口在枚举期间关闭也要归还内存。
struct FolderId(*mut ITEMIDLIST);

impl FolderId {
    fn from_path(path: &Path) -> Result<Self> {
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: 路径来自已验证的实例库，UTF-16 缓冲区在调用结束前有效。
        let id = unsafe { ILCreateFromPathW(PCWSTR(wide.as_ptr())) };
        ensure!(!id.is_null(), "无法取得资源管理器目录标识。");
        Ok(Self(id))
    }
}

impl Drop for FolderId {
    fn drop(&mut self) {
        // SAFETY: 两种来源都使用 COM 任务分配器，每个非空标识只交给一个所有者。
        unsafe { CoTaskMemFree(Some(self.0.cast())) };
    }
}

/// 通过当前视图的真实 Shell 位置判断父子关系，避免按标题或字符串前缀误匹配同名实例。
fn leave_view(
    windows: &IShellWindows,
    index: i32,
    target: &FolderId,
    parent: &FolderId,
) -> Result<()> {
    // SAFETY: 接口和目录标识全部限制在本次同步调用内，成功查询后才使用相应的 COM 接口。
    unsafe {
        let window = windows.Item(&index.into())?;
        let browser: IShellBrowser = window
            .cast::<IServiceProvider>()?
            .QueryService(&SID_STopLevelBrowser)?;
        let view: IFolderView = browser.QueryActiveShellView()?.cast()?;
        let folder: IPersistFolder2 = view.GetFolder()?;
        let current = FolderId(folder.GetCurFolder()?);
        ensure!(!current.0.is_null(), "资源管理器视图尚未就绪。");
        // 只在目标本身或它的任意下级目录导航，禁止打开新窗口或触碰其他位置。
        if ILIsEqual(target.0, current.0).as_bool()
            || ILIsParent(target.0, current.0, false).as_bool()
        {
            browser.BrowseObject(parent.0, SBSP_SAMEBROWSER | SBSP_ABSOLUTE)?;
        }
    }
    Ok(())
}

/// 仅由同一 UI 线程上已调用过系统回收的重试入口使用。Shell 操作失败不替代实际回收结果。
pub(crate) fn leave_instance(path: &Path) -> Result<()> {
    let target = FolderId::from_path(path)?;
    let parent = FolderId::from_path(path.parent().context("无法定位实例库。")?)?;
    // SAFETY: 上次回收已在当前线程初始化 COM，接口在离开本函数时释放，不跨线程传递。
    let windows: IShellWindows =
        unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)? };
    // SAFETY: 获取当前列表长度，窗口随时可能关闭，因此逐项处理失效的视图。
    let count = unsafe { windows.Count()? };
    for index in 0..count {
        if let Err(error) = leave_view(&windows, index, &target, &parent) {
            eprintln!("跳过不可访问的资源管理器视图，{error:#}");
        }
    }
    Ok(())
}
