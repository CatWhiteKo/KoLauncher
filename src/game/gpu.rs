//! Windows 图形偏好按当前用户和可执行文件路径生效。只在游戏初始化期间借用该路径，
//! 不把请求的功耗模式当作实际显卡，也不为 Java 探测、安装器或启动前命令设置偏好。

use super::Console;
use crate::{global::GpuPreference, java, job::Job};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashMap,
    io::{self, ErrorKind},
    path::Path,
    sync::{LazyLock, Mutex},
    thread,
    time::Duration,
};
use winreg::{
    RegKey, RegValue,
    enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ},
    types::{FromRegValue, ToRegValue},
};

// 系统默认的多个启动可以并行。只有要临时改写同一路径的启动才需要独占，其他 Java 不受阻。
static STARTING: LazyLock<Mutex<HashMap<String, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 保存原始类型和字节，确保退出时连同 Windows 的其他图形选项一起精确还原。
struct Change {
    key: RegKey,
    original: Option<RegValue<'static>>,
    applied: String,
}

/// Java 进程创建失败、等待过程提前返回和正常初始化完成都经过同一条释放路径。
pub(super) struct Startup {
    // 路径比较沿用 Java 子系统的大小写规则，实际写入保留玩家路径的原始拼写。
    identity: String,
    path: String,
    preference: GpuPreference,
    change: Option<Change>,
    console: Console,
}

/// 仅将缺少该应用的值视作首次设置。权限错误等情况不能当作空值覆盖。
fn read(key: &RegKey, path: &str) -> io::Result<Option<RegValue<'static>>> {
    match key.get_raw_value(path) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

impl Startup {
    /// 在不可取消的进程创建阶段之前等候。锁只保护计数，暂停任务或休眠时不持锁。
    pub(super) fn reserve(
        program: &Path,
        preference: GpuPreference,
        job: &Job,
        console: &Console,
    ) -> Result<Self> {
        // 使用实际传给 CreateProcess 的 Java 入口。注册表值名不区分大小写，去掉扩展路径前缀。
        let native = super::launch::native(program)?;
        let path = if let Some(unc) = native.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else {
            native.strip_prefix(r"\\?\").unwrap_or(&native).to_owned()
        };
        let identity = java::path_key(program);
        let shared = preference == GpuPreference::System;
        loop {
            job.check()?;
            let mut active = STARTING.lock().expect("显卡偏好启动队列锁异常");
            // 零表示独占，正数表示有多少个沿用系统的实例仍在初始化。
            match active.get_mut(&identity) {
                None => {
                    active.insert(identity.clone(), if shared { 1 } else { 0 });
                    break;
                }
                Some(count) if shared && *count > 0 => {
                    *count += 1;
                    break;
                }
                Some(_) => {}
            }
            drop(active);
            job.progress("等待同一 Java 的显卡初始化", 0, 0);
            thread::sleep(Duration::from_millis(150));
        }
        Ok(Self {
            identity,
            path,
            preference,
            change: None,
            console: console.clone(),
        })
    }

    /// 仅在用户明确选择节能或高性能且准备创建进程时写入。沿用系统时连注册表键也不打开。
    pub(super) fn apply(&mut self) -> Result<()> {
        let (mode, label) = match self.preference {
            GpuPreference::System => return Ok(()),
            GpuPreference::PowerSaving => (1, "节能"),
            GpuPreference::HighPerformance => (2, "高性能"),
        };
        // UserGpuPreferences 是 Windows 设置使用的应用级存储，并非强制切换 GPU 的公开接口。
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey_with_flags(
            r"Software\Microsoft\DirectX\UserGpuPreferences",
            KEY_QUERY_VALUE | KEY_SET_VALUE,
        )?;
        let original = read(&key, &self.path)?;
        let mut applied = String::new();
        if let Some(raw) = &original {
            // 拒绝无法无损往返的值，避免替换未知类型、损坏的 UTF-16 或内嵌的结束符。
            ensure!(raw.vtype == REG_SZ, "Java 的图形偏好类型异常，已保留原值。");
            let text = String::from_reg_value(raw)?;
            ensure!(
                !text.contains('\0') && &text.to_reg_value() == raw,
                "Java 的图形偏好格式异常，已保留原值。"
            );
            // 仅替换功耗选项，保留窗口优化、自动 HDR 以及系统后续新增的字段。
            for part in text.split_inclusive(';') {
                if !part
                    .split_once('=')
                    .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case("GpuPreference"))
                {
                    applied.push_str(part);
                }
            }
            if !applied.is_empty() && !applied.ends_with(';') {
                applied.push(';');
            }
        }
        applied.push_str(&format!("GpuPreference={mode};"));
        // 原值相同则不取得写入所有权。写入前再次核对，尽量避免覆盖设置页刚做的更改。
        if original.as_ref() != Some(&applied.to_reg_value()) {
            ensure!(
                read(&key, &self.path)? == original,
                "Windows 图形偏好已发生变化。"
            );
            key.set_value(&self.path, &applied)?;
            self.change = Some(Change {
                key,
                original,
                applied,
            });
        }
        self.console.push(
            &format!("已请求 Windows 显卡偏好「{label}」，实际显卡以游戏渲染日志为准。"),
            false,
        );
        Ok(())
    }

    /// 初始化期间用户可能在 Windows 设置中自行调整偏好。当前值有任何变化都让用户的修改优先。
    fn restore(&self, change: &Change) -> Result<()> {
        if read(&change.key, &self.path)?.as_ref() != Some(&change.applied.to_reg_value()) {
            self.console
                .push("Windows 图形偏好已被其他程序修改，保留最新值。", false);
            return Ok(());
        }
        match &change.original {
            Some(value) => change.key.set_raw_value(&self.path, value),
            // 原先不存在时仅撤销本轮创建的 Java 值，绝不移除共享的图形设置键。
            None => change.key.delete_value(&self.path),
        }
        .context("无法还原 Java 的显卡偏好，请检查 Windows 设置中的系统、显示、图形。")
    }
}

impl Drop for Startup {
    fn drop(&mut self) {
        // 先恢复系统，再让下一个实例读取当前值。析构失败也必须给出诊断并释放队列。
        if let Some(change) = &self.change
            && let Err(error) = self.restore(change)
        {
            eprintln!("{} 的显卡偏好恢复失败，{error:#}", self.path);
            self.console.push(&format!("{error:#}"), true);
        }
        let mut active = STARTING.lock().expect("显卡偏好启动队列锁异常");
        if let Some(count) = active.get_mut(&self.identity) {
            if *count > 1 {
                *count -= 1;
            } else {
                active.remove(&self.identity);
            }
        }
    }
}
