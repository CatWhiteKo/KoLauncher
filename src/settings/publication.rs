//! 游戏内选项和实例对比共用的单文件发布。新建始终独占，替换时在同卷暂存区留下原件。
use crate::{
    library::identify_directory,
    packs::{managed::move_new, open_local},
};
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};

/// 调用方持有暂存目录并校验具体实例、策略与文件内容。回退受阻时必须保留整个暂存目录。
pub(super) struct Publication {
    target: PathBuf,
    next: PathBuf,
    previous: Option<PathBuf>,
    published: bool,
}

impl Publication {
    pub(super) fn new(target: &Path, next: &Path) -> Self {
        Self {
            target: target.to_owned(),
            next: next.to_owned(),
            previous: None,
            published: false,
        }
    }

    pub(super) fn target(&self) -> &Path {
        &self.target
    }

    pub(super) fn original(&self) -> Option<&Path> {
        self.previous.as_deref()
    }

    /// 添加时不允许覆盖抢先出现的同名文件。替换时旧件必须存在，不在两次独立移动之间留下空档。
    pub(super) fn apply(&mut self, replace: bool) -> Result<()> {
        ensure!(
            !self.published && self.previous.is_none(),
            "文件已经发布过。"
        );
        if replace {
            // Windows 对父目录持有禁止移动的句柄；两个平台都拒绝指向链接和特殊文件的路径。
            let _parent = identify_directory(self.target.parent().context("缺少目标目录。")?)?;
            let _stage = identify_directory(self.next.parent().context("缺少暂存目录。")?)?;
            open_local(&self.target)?;
            open_local(&self.next)?;
            self.exchange()?;
        } else {
            move_new(&self.next, &self.target)?;
        }
        self.published = true;
        Ok(())
    }

    #[cfg(windows)]
    fn exchange(&mut self) -> Result<()> {
        use std::{fs, os::windows::ffi::OsStrExt, ptr};
        use windows_sys::Win32::{
            Foundation::ERROR_UNABLE_TO_MOVE_REPLACEMENT_2, Storage::FileSystem::ReplaceFileW,
        };

        // 备份名只在本次独占暂存区生成，不使用目标旁可能已存在的用户 .bak 文件。
        let backup = self.next.with_added_extension("previous");
        ensure!(
            matches!(fs::symlink_metadata(&backup), Err(error) if error.kind() == std::io::ErrorKind::NotFound),
            "原件暂存位置已被占用。"
        );
        let wide = |path: &Path| -> Result<Vec<u16>> {
            let parent = fs::canonicalize(path.parent().context("文件缺少父目录。")?)?;
            let absolute = parent.join(path.file_name().context("文件名无效。")?);
            Ok(absolute.as_os_str().encode_wide().chain([0]).collect())
        };
        let target = wide(&self.target)?;
        let next = wide(&self.next)?;
        let saved = wide(&backup)?;
        // SAFETY: 三个以零结尾的 UTF-16 缓冲区在整个调用期间有效；保留原有权限，不忽略合并错误。
        let success = unsafe {
            ReplaceFileW(
                target.as_ptr(),
                next.as_ptr(),
                saved.as_ptr(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if success == 0 {
            let error = std::io::Error::last_os_error();
            // 1177 表示原件已移到备份名，但新件尚未就位。登记实际移动，交由同一套回退流程处理。
            if error.raw_os_error() == Some(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 as i32) {
                self.previous = Some(backup);
            }
            return Err(error.into());
        }
        self.previous = Some(backup);
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn exchange(&mut self) -> Result<()> {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};

        // 交换两个已存在的目录项。文件系统不支持时保留原状，不退化成覆盖式 rename。
        let target = CString::new(self.target.as_os_str().as_bytes())?;
        let next = CString::new(self.next.as_os_str().as_bytes())?;
        #[cfg(target_os = "linux")]
        // SAFETY: 两个绝对路径均不含内部零字节，交换只修改文件名，不保存传入的指针。
        let result = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                target.as_ptr(),
                libc::AT_FDCWD,
                next.as_ptr(),
                libc::RENAME_EXCHANGE,
            )
        };
        #[cfg(target_os = "macos")]
        // SAFETY: CString 持有两份路径直到交换返回，RENAME_SWAP 要求两个文件都存在。
        let result = unsafe { libc::renamex_np(target.as_ptr(), next.as_ptr(), libc::RENAME_SWAP) };
        if result != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        self.previous = Some(self.next.clone());
        Ok(())
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    fn exchange(&mut self) -> Result<()> {
        anyhow::bail!("此平台不支持保留原件的文件交换。")
    }

    /// 对照物理编号和内容，仅撤回本轮新件。外部改动阻止回退时由上层保留原件和错误详情。
    pub(super) fn restore(
        &self,
        check_previous: impl Fn(&Path) -> Result<()>,
        check_new: impl Fn(&Path) -> Result<()>,
    ) -> Result<()> {
        if let Some(previous) = self.original() {
            check_previous(previous)?;
            if !self.published {
                // 系统只完成了第一步，此时若有人占用目标名，独占移动会失败而非覆盖。
                move_new(previous, &self.target)?;
            } else {
                check_new(&self.target)?;
                let mut reversal = Self::new(&self.target, previous);
                reversal.apply(true)?;
                let withdrawn = reversal.original().context("未能定位撤回的文件。")?;
                if let Err(conflict) = check_new(withdrawn) {
                    // 交换瞬间目标被替换时，把实际取走的外部文件放回；原件仍保留在暂存区。
                    check_previous(&self.target)?;
                    Self::new(&self.target, withdrawn).apply(true)?;
                    return Err(conflict);
                }
            }
            check_previous(&self.target)?;
        } else if self.published {
            // 本次新增没有原件，只能撤回到它自己的独占暂存名。
            check_new(&self.target)?;
            move_new(&self.target, &self.next)?;
            if let Err(conflict) = check_new(&self.next) {
                move_new(&self.next, &self.target)?;
                return Err(conflict);
            }
        }
        Ok(())
    }
}
