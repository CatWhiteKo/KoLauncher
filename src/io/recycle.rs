//! 所有回收入口共用一层系统错误翻译。原始路径、系统诊断只交给日志，
//! 即使批量操作把整条错误链拼成字符串，界面也只会得到中文说明。
use anyhow::Result;
use std::{fmt, path::Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecycleIssue {
    Access,
    Busy,
    TooLarge,
    TooLong,
    Unavailable,
    Other,
}

impl RecycleIssue {
    /// 只识别系统明确返回的状态，不能把所有拒绝访问都断定为游戏正在运行。
    fn classify(error: &trash::Error) -> Self {
        #[cfg(windows)]
        if let trash::Error::Os { code, .. } = error {
            use windows::{
                Win32::{Foundation::*, UI::Shell::*},
                core::HRESULT,
            };
            // Shell 的复制引擎和文件系统可能分别返回两种 HRESULT，不能只看低位。
            return match HRESULT(*code) {
                COPYENGINE_E_ACCESS_DENIED_SRC | E_ACCESSDENIED => Self::Access,
                COPYENGINE_E_SHARING_VIOLATION_SRC => Self::Busy,
                hr if hr == HRESULT::from_win32(ERROR_SHARING_VIOLATION.0)
                    || hr == HRESULT::from_win32(ERROR_LOCK_VIOLATION.0) =>
                {
                    Self::Busy
                }
                COPYENGINE_E_RECYCLE_SIZE_TOO_BIG => Self::TooLarge,
                COPYENGINE_E_RECYCLE_PATH_TOO_LONG | COPYENGINE_E_PATH_TOO_DEEP_SRC => {
                    Self::TooLong
                }
                COPYENGINE_E_RECYCLE_BIN_NOT_FOUND | COPYENGINE_E_RECYCLE_FORCE_NUKE => {
                    Self::Unavailable
                }
                _ => Self::Other,
            };
        }
        #[cfg(not(windows))]
        let _ = error;
        Self::Other
    }

    /// 只允许对可能随占用解除而恢复的错误重试。空间、路径等问题需要用户处理。
    pub(crate) fn retryable(self) -> bool {
        matches!(self, Self::Access | Self::Busy)
    }
}

impl fmt::Display for RecycleIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Access => "系统拒绝访问。请关闭正在使用该目录的程序，并检查文件权限。",
            Self::Busy => "文件正在使用中。请关闭相关程序和文件夹窗口后重试。",
            Self::TooLarge => "文件大小超过回收站容量。请调大该磁盘的回收站容量后重试。",
            Self::TooLong => "文件路径过长。请缩短文件夹或文件名后重试。",
            Self::Unavailable => "此磁盘的回收站不可用。请检查回收站设置。",
            Self::Other => "无法移到回收站。请检查文件权限和回收站设置。",
        })
    }
}

/// 每次只提交一个已由调用方验证的目标。系统拒绝回收时绝不切换到永久删除。
pub(crate) fn recycle(path: &Path) -> Result<()> {
    trash::delete(path).map_err(|error| {
        eprintln!("移到回收站失败，{}，{error:#}", path.display());
        anyhow::Error::msg(RecycleIssue::classify(&error))
    })
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn recycle_windows_error_is_actionable_and_private() {
        // 直接注入截图中的错误码，不操作任何真实回收站或实例。
        let issue = RecycleIssue::classify(&trash::Error::Os {
            code: 0x80270021_u32 as i32,
            description: r"windows error: C:\Users\private".into(),
        });
        assert_eq!(issue, RecycleIssue::Access);
        assert!(issue.retryable());
        let message = format!("{:#}", anyhow::Error::msg(issue));
        assert!(
            message.contains("权限") && !message.contains("private") && !message.contains("0x")
        );
        assert!(!RecycleIssue::TooLarge.retryable());
    }
}
