//! 按当前实例生效的原生库偏好设置 LWJGL。启动器只检查文件，不加载用户的动态库。

use super::{Console, launch::native, plan::Artifact};
use crate::global::Global;
use anyhow::{Result, ensure};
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

/// 只依据已按平台、架构筛选并完成哈希校验的文件判断游戏是否附带对应的原生库。
pub(super) fn apply(
    options: &Global,
    files: &[Artifact],
    args: &mut Vec<String>,
    console: &Console,
) -> Result<()> {
    apply_with_lookup(options, files, args, console, system_library)
}

/// 单独传入系统库查找方法，便于在不改动系统环境的情况下复现缺库场景。
fn apply_with_lookup(
    options: &Global,
    files: &[Artifact],
    args: &mut Vec<String>,
    console: &Console,
    lookup: impl Fn(&[&str]) -> Option<PathBuf>,
) -> Result<()> {
    for (title, module, setting, names) in [
        ("GLFW", "glfw", &options.glfw, NAMES.glfw),
        ("OpenAL", "openal", &options.openal, NAMES.openal),
        ("SDL", "sdl", &options.sdl, NAMES.sdl),
    ] {
        if !setting.enabled {
            continue;
        }
        // 只使用 SDL 的版本无需查找 GLFW，反之亦然。普通 Java 绑定包不能当作原生库。
        let prefix = format!("libraries/org/lwjgl/lwjgl-{module}/");
        let mut jars = files
            .iter()
            .filter_map(|file| file.path.strip_prefix(&prefix))
            .peekable();
        if jars.peek().is_none() {
            continue;
        }

        // 手动指定路径的优先级最高。选择的文件已移动时直接告知用户，不能静默换成别的库。
        let path = if setting.path.trim().is_empty() {
            let Some(path) = lookup(names) else {
                // 自动查找失败时保留 LWJGL 自带的加载流程，不写入空路径，也不改变用户偏好。
                ensure!(
                    jars.any(|jar| jar.split_once('/').is_some_and(|(version, name)| {
                        name.starts_with(&format!("lwjgl-{module}-{version}-natives-"))
                            && name.ends_with(".jar")
                    })),
                    "找不到系统 {title} 库，游戏也未提供对应的原生库。请在「实例设置 → 设置 → 微调」中指定 {title} 库文件。"
                );
                console.push(
                    &format!("未找到系统 {title} 库，本次使用游戏附带的 {title} 库。"),
                    false,
                );
                continue;
            };
            path
        } else {
            let file = PathBuf::from(setting.path.trim());
            ensure!(
                file.is_absolute() && file.is_file(),
                "指定的 {title} 库文件无效，请在「实例设置 → 设置 → 微调」中重新选择文件，或关闭「使用系统 {title}」。"
            );
            file
        };

        // LWJGL 只在收到绝对路径时直接加载指定文件。每个属性独占一个参数，保留路径中的空格。
        let property = format!("-Dorg.lwjgl.{module}.libname");
        ensure!(
            !args
                .iter()
                .any(|arg| arg.split('=').next() == Some(property.as_str())),
            "{title} 库路径已由「微调」管理，请移除重复的 JVM 参数。"
        );
        args.push(format!("{property}={}", native(&path)?));
    }
    Ok(())
}

#[test]
fn missing_system_glfw_uses_bundled_native() -> Result<()> {
    // 模拟 1.21.1 的依赖计划，不依赖测试机已安装的库，也不启动游戏。
    let mut options = Global::default();
    options.glfw.enabled = true;
    let jar = |suffix: &str| Artifact {
        path: format!("libraries/org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3{suffix}.jar"),
        url: url::Url::parse("https://libraries.minecraft.net/").unwrap(),
        sha1: String::new(),
        size: None,
    };
    let files = [jar(""), jar("-natives-windows")];
    let console = Console::default();
    let mut args = Vec::new();
    // 缺少系统库时允许 LWJGL 自行加载，不能注入无效的路径属性。
    apply_with_lookup(&options, &files, &mut args, &console, |_| None)?;
    assert!(args.is_empty() && console.lines()[0].2.contains("游戏附带的 GLFW"));
    // 只有 Java 绑定包时继续报告缺库，明确填写的无效路径也必须提示用户。
    assert!(apply_with_lookup(&options, &files[..1], &mut args, &console, |_| None).is_err());
    options.glfw.path = "invalid-relative-path.dll".into();
    assert!(apply_with_lookup(&options, &files, &mut args, &console, |_| unreachable!()).is_err());
    Ok(())
}
