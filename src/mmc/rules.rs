//! 安装、修复和启动按同一套规则选择依赖与命令行参数。
use regex::Regex;
use serde_json::Value;
use std::{env::consts, sync::LazyLock};

/// Windows 的系统营销名称和实际内核号不同，使用真实的主版本、次版本和构建号。
#[cfg(windows)]
fn kernel_version() -> Option<String> {
    use windows_sys::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::System::SystemInformation::OSVERSIONINFOW,
    };
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: 结构已完整初始化并声明实际大小，系统调用同步写入，返回后不保留指针。
    let status = unsafe { RtlGetVersion(&mut version) };
    if status < 0 {
        eprintln!("无法读取 Windows 内核版本，状态码 {status:#x}。");
        return None;
    }
    Some(format!(
        "{}.{}.{}",
        version.dwMajorVersion, version.dwMinorVersion, version.dwBuildNumber
    ))
}

/// Linux、macOS 和 FreeBSD 使用 uname 返回的 release，保留供正则匹配的发行版后缀。
#[cfg(unix)]
fn kernel_version() -> Option<String> {
    use std::{ffi::CStr, mem::MaybeUninit};
    let mut info = MaybeUninit::<libc::utsname>::uninit();
    // SAFETY: 提供完整的可写结构，uname 成功后才读取其中以 NUL 结尾的 release。
    if unsafe { libc::uname(info.as_mut_ptr()) } != 0 {
        eprintln!("无法读取内核版本，{}。", std::io::Error::last_os_error());
        return None;
    }
    let info = unsafe { info.assume_init() };
    let release = unsafe { CStr::from_ptr(info.release.as_ptr()) };
    Some(release.to_string_lossy().into_owned())
}

/// 区间比较逐段解析数字，6.10 高于 6.9，内核版本末尾的发行版标记不参与比较。
fn version_number(value: &str) -> Option<Vec<u32>> {
    let prefix = value
        .split(|ch: char| !ch.is_ascii_digit() && ch != '.')
        .next()?;
    prefix.split('.').map(|n| n.parse().ok()).collect()
}

fn version_matches(os: &Value, kernel: &str) -> bool {
    // version 是正则表达式，语法错误或条件类型错误都不能视作无条件匹配。
    if let Some(pattern) = os.get("version")
        && !pattern
            .as_str()
            .is_some_and(|s| Regex::new(s).is_ok_and(|re| re.is_match(kernel)))
    {
        return false;
    }
    // versionRange 是左闭右开区间，可以单独指定任一端点，同时存在正则时两项都要通过。
    let Some(range) = os.get("versionRange") else {
        return true;
    };
    let (Some(range), Some(current)) = (range.as_object(), version_number(kernel)) else {
        return false;
    };
    let number = |v: &Value| v.as_str().and_then(version_number);
    range
        .get("min")
        .is_none_or(|v| number(v).is_some_and(|min| current >= min))
        && range
            .get("max")
            .is_none_or(|v| number(v).is_some_and(|max| current < max))
}

fn os_matches(os: &Value) -> bool {
    // 只把目标系统转换为清单约定的名字，绝不把未知平台自动归为 Linux。
    let platform = match consts::OS {
        "macos" => "osx",
        other => other,
    };
    if !os.is_object() || os.get("name").is_some_and(|v| v != platform) {
        return false;
    }
    // 使用当前进程的编译架构，同时接受清单中常见的两组别名。
    if let Some(arch) = os.get("arch")
        && arch != consts::ARCH
        && !matches!(
            (consts::ARCH, arch.as_str()),
            ("x86_64", Some("amd64")) | ("aarch64", Some("arm64"))
        )
    {
        return false;
    }
    // 大部分条目不限制内核，仅在遇到第一条版本条件时查询一次系统。
    if os.get("version").is_none() && os.get("versionRange").is_none() {
        return true;
    }
    static KERNEL: LazyLock<Option<String>> = LazyLock::new(kernel_version);
    KERNEL
        .as_deref()
        .is_some_and(|kernel| version_matches(os, kernel))
}

pub fn rules_allow(entry: &Value) -> bool {
    // 非对象不是有效的条目。缺失 rules 表示允许，显式空表或错误类型则没有允许项。
    if !entry.is_object() {
        return false;
    }
    let Some(rules) = entry.get("rules") else {
        return true;
    };
    let Some(rules) = rules.as_array() else {
        return false;
    };
    // 从末尾寻找第一条命中的有效规则，等价于按原顺序让最后一次命中覆盖前面的结果。
    for rule in rules.iter().rev() {
        let allow = match rule["action"].as_str() {
            Some("allow") => true,
            Some("disallow") => false,
            _ => continue,
        };
        if rule.get("os").is_some_and(|os| !os_matches(os)) {
            continue;
        }
        // 当前不传试玩和 Quick Play 模板参数，窗口尺寸另行追加。所有特性均须明确匹配 false。
        if let Some(features) = rule.get("features")
            && !features
                .as_object()
                .is_some_and(|f| f.values().all(|v| v == false))
        {
            continue;
        }
        return allow;
    }
    false
}

#[test]
fn mmc_rules_respect_version_limits_and_valid_conditions() {
    use serde_json::json;
    // 同一版本可以命中下界，不能命中上界。内核字符串保留后缀用于正则匹配。
    let os = json!({"version":r"^6\.", "versionRange":{"min":"6.9","max":"6.11"}});
    assert!(version_matches(&os, "6.9"));
    assert!(version_matches(&os, "6.10.2-arch1"));
    assert!(!version_matches(&os, "6.11"));
    // 畸形或未启用的条件不覆盖已命中的结果，无条件放行只适用于没有 rules 字段的对象。
    assert!(rules_allow(&json!({"rules":[
        {"action":"allow"}, {"action":"disallow","features":{"is_demo_user":true}},
        {"action":"disallow","os":null}, {"action":"later"}
    ]})));
    assert!(!rules_allow(&json!({"rules":[]})));
}
