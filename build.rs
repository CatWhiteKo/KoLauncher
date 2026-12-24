//! 通过 Cargo 直接构建时也校验公开登录配置，并在 Windows 嵌入应用图标。
use std::env;

/// 缩略图跟随当前构建写入 Cargo 的输出目录。程序只从可执行文件读取，无需用户安装资源包。
fn scenery_previews() {
    let output = std::path::PathBuf::from(env::var_os("OUT_DIR").expect("找不到构建输出目录"));
    // 资源名单由画面键与文件名共同确定。只在插画或构建脚本改变时才重新生成。
    for key in [
        "starlight", "valley", "sky", "relay", "blossom", "aurora", "mesa", "windmill",
    ] {
        let source = format!("assets/{key}.png");
        println!("cargo:rerun-if-changed={source}");
        let original = image::open(&source).unwrap_or_else(|e| panic!("无法读取插画 {source}，{e}"));
        // 小图与正文都走 RGB8 解码。保留完整构图，实际展示时再根据卡片宽高取景。
        let picture = original.thumbnail(480, 240).into_rgb8();
        picture
            .save(output.join(format!("scene-{key}.png")))
            .unwrap_or_else(|e| panic!("无法生成插画缩略图 {key}，{e}"));
    }
}

fn main() {
    scenery_previews();

    // 发布公钥只能由构建环境指定，绝不接受下载目录中的密钥。开发版允许留空并禁用验签。
    println!("cargo:rerun-if-env-changed=KO_UPDATE_PUBLIC_KEY");
    let public = env::var("KO_UPDATE_PUBLIC_KEY").unwrap_or_default();
    assert!(
        public.is_empty()
            || (public.len() == 64
                && public.bytes().all(|b| b.is_ascii_hexdigit())
                && public.bytes().any(|b| b != b'0')),
        "KO_UPDATE_PUBLIC_KEY 必须是 32 字节 Ed25519 公钥的十六进制表示"
    );
    println!("cargo:rustc-env=KO_UPDATE_PUBLIC_KEY={public}");

    // 应用标识或构建脚本发生变化时，通知 Cargo 重新校验并生成编译环境变量。
    println!("cargo:rerun-if-env-changed=KO_CLIENT_ID");
    println!("cargo:rerun-if-changed=build.rs");
    // 桌面端是 OAuth 公共客户端。只嵌入应用标识，浏览器登录用每次随机生成的 PKCE 验证串。
    // 这里不读取应用机密，也不能通过编译环境将应用机密、玩家令牌或密码写进可执行文件。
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

    // 由 Windows 资源编译器把图标和产品名称嵌入主程序，图标替换后也能增量更新。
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
}
