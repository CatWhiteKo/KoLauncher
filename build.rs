//! 只处理平台链接、公开配置和系统资源。MMC 本体由 CMake 使用本机 Qt 工具链编译。
use std::env;

fn main() {
    // 声明所有影响二进制的外部变量，切换应用注册或服务地址时触发 Cargo 增量重编译。
    for key in ["KO_MMC_LIB_DIR", "KO_CLIENT_ID", "KO_CURSEFORGE_PROXY_URL"] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    println!("cargo:rerun-if-changed=build.rs");
    let client = env::var("KO_CLIENT_ID").unwrap_or_default().to_lowercase();
    let client = if client.is_empty() {
        "07381f10-d65c-4d3e-bf29-39d9fe065616"
    } else {
        &client
    };
    // 只允许完整的非零 GUID，避免用户凭据在不同客户端注册之间串用。
    assert!(
        client.len() == 36
            && client.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
            && client.bytes().any(|b| b != b'0' && b != b'-'),
        "KO_CLIENT_ID 不是有效的应用程序 ID"
    );
    println!("cargo:rustc-env=KO_CLIENT_ID={client}");

    // Windows 可直接通过 DLL 名链接。其他平台在构建时查找共享库，运行时使用相对路径。
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/ko.ico");
        winresource::WindowsResource::new()
            .set_language(0x0804)
            .set_icon("assets/ko.ico")
            .set("ProductName", "KoLauncher")
            .set("FileDescription", "KoLauncher")
            .compile()
            .expect("无法生成 Windows 应用图标");
    }
    #[cfg(not(windows))]
    {
        if let Ok(dir) = env::var("KO_MMC_LIB_DIR") {
            println!("cargo:rustc-link-search=native={dir}");
        }
        if cfg!(target_os = "macos") {
            println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path");
            println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Frameworks");
        } else {
            println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN:$ORIGIN/../lib/kolauncher");
        }
    }
}
