//! 把全局原生库偏好转换为 LWJGL 独立的加载路径。启动器本身只检查文件，不加载用户的动态库。

use super::launch::native;
use crate::{global::Global, mmc};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{env, path::PathBuf};

/// 优先查找有明确 ABI 版本的系统文件，允许 Unix 包管理器提供的无版本号软链接。
/// SDL 只匹配 SDL3，避免把同机安装的 SDL2 交给不兼容的 Java 绑定。
struct Names {
    glfw: &'static [&'static str],
    openal: &'static [&'static str],
    sdl: &'static [&'static str],
}

#[cfg(windows)]
const NAMES: Names = Names {
    glfw: &["glfw3.dll", "glfw.dll"],
    openal: &["OpenAL32.dll", "soft_oal.dll", "OpenAL.dll"],
    sdl: &["SDL3.dll"],
};

#[cfg(target_os = "macos")]
const NAMES: Names = Names {
    glfw: &["libglfw.3.dylib", "libglfw.dylib"],
    openal: &["libopenal.1.dylib", "libopenal.dylib"],
    sdl: &["libSDL3.0.dylib", "libSDL3.dylib"],
};

#[cfg(not(any(windows, target_os = "macos")))]
const NAMES: Names = Names {
    glfw: &["libglfw.so.3", "libglfw.so"],
    openal: &["libopenal.so.1", "libopenal.so"],
    sdl: &["libSDL3.so.0", "libSDL3.so"],
};

/// 仅在启用且没有指定文件时查询启动器的系统环境。排除空目录和相对目录，
/// 避免搜索顺序依赖启动器工作目录，或误用游戏实例自行解压的同名文件。
fn system_library(names: &[&str]) -> Option<PathBuf> {
    let mut dirs = Vec::<PathBuf>::new();
    #[cfg(windows)]
    {
        // System32 是 64 位 Windows 的本机系统库目录。其他手动安装的库可能注册在 PATH 中。
        if let Some(root) = env::var_os("SystemRoot") {
            dirs.push(PathBuf::from(root).join("System32"));
        }
        dirs.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
    }
    #[cfg(target_os = "macos")]
    {
        // Homebrew 在 Apple Silicon 与 Intel 上使用不同的默认前缀，优先本机架构。
        dirs.extend(env::split_paths(
            &env::var_os("DYLD_LIBRARY_PATH").unwrap_or_default(),
        ));
        if cfg!(target_arch = "aarch64") {
            dirs.push("/opt/homebrew/lib".into());
        }
        dirs.extend(["/usr/local/lib", "/opt/local/lib", "/usr/lib"].map(PathBuf::from));
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        // 覆盖 Linux 上的自定义搜索路径、Debian 多架构目录及常见的 64 位发行版目录。
        dirs.extend(env::split_paths(
            &env::var_os("LD_LIBRARY_PATH").unwrap_or_default(),
        ));
        dirs.extend(
            [
                "/usr/local/lib64",
                "/usr/local/lib",
                "/usr/lib/x86_64-linux-gnu",
                "/lib/x86_64-linux-gnu",
                "/usr/lib64",
                "/lib64",
                "/usr/lib",
                "/lib",
            ]
            .map(PathBuf::from),
        );
    }
    dirs.into_iter()
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| {
            names
                .iter()
                .map(|name| dir.join(name))
                .find(|path| path.is_file())
        })
}

/// 在 JVM 参数组装完毕、添加主类之前调用。未启用的库仍走游戏内置的提取和校验流程。
pub(super) fn apply(options: &Global, metadata: &Value, args: &mut Vec<String>) -> Result<()> {
    for (title, module, setting, names) in [
        ("GLFW", "glfw", &options.glfw, NAMES.glfw),
        ("OpenAL", "openal", &options.openal, NAMES.openal),
        ("SDL", "sdl", &options.sdl, NAMES.sdl),
    ] {
        if !setting.enabled {
            continue;
        }
        // 不同版本使用的窗口库不同。只按实际生效的 Maven 依赖判断，
        // 避免只用 SDL 的版本因为找不到 GLFW 而无法启动，反之亦然。
        let prefix = format!("org.lwjgl:lwjgl-{module}:");
        let libraries = metadata["libraries"]
            .as_array()
            .context("缺少游戏依赖列表。")?;
        if !libraries.iter().any(|lib| {
            lib["name"]
                .as_str()
                .is_some_and(|name| name.starts_with(&prefix))
                && mmc::rules_allow(lib)
        }) {
            continue;
        }

        // 手动指定路径的优先级最高。选择的文件已移动时直接告知用户，不能静默换成别的库。
        let path = if setting.path.trim().is_empty() {
            system_library(names).with_context(|| {
                format!("找不到系统 {title} 库，请在全局设置的「微调」中指定库文件或关闭该选项。")
            })?
        } else {
            let file = PathBuf::from(setting.path.trim());
            ensure!(
                file.is_absolute() && file.is_file(),
                "请在全局设置的「微调」中填写有效的 {title} 库文件绝对路径。"
            );
            file
        };

        // LWJGL 只在收到绝对路径时直接加载指定文件。每个属性独占一个参数，保留路径中的空格。
        let property = format!("-Dorg.lwjgl.{module}.libname");
        ensure!(
            !args
                .iter()
                .any(|arg| arg.split('=').next() == Some(property.as_str())),
            "{title} 库路径已由全局设置管理，请移除重复的 JVM 参数。"
        );
        args.push(format!("{property}={}", native(&path)?));
    }
    Ok(())
}
