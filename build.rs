//! 通过 Cargo 直接构建时也校验公开登录配置，并在 Windows 嵌入应用图标。
use std::env;

// 和界面读取同一份机位表，构建时按各自的用途生成显示副本。
macro_rules! locations {
    ($($place:ident => ($cover:literal, $plate:literal)),+ $(,)?) => {
        const SHOTS: &[(&str, bool)] = &[$(($cover, false), ($plate, true),)+];
    };
}
include!("src/design/shots.rs");

/// 缩略图跟随当前构建写入 Cargo 的输出目录。程序只从可执行文件读取，无需用户安装资源包。
fn scenery_previews() {
    let output = std::path::PathBuf::from(env::var_os("OUT_DIR").expect("找不到构建输出目录"));
    // 封面只制作缩略图。角色机位另外生成清晰选图、柔焦边缘和适配窗口大小的两档底图。
    println!("cargo:rerun-if-changed=src/design/shots.rs");
    for &(key, portrait) in SHOTS {
        let source = format!("assets/{key}.png");
        println!("cargo:rerun-if-changed={source}");
        let original =
            image::open(&source).unwrap_or_else(|e| panic!("无法读取内置风景 {source}，{e}"));
        // 全景解码器按不透明 RGB8 读图，在生成可执行文件之前拦住格式错误。
        assert_eq!(
            original.color(),
            image::ColorType::Rgb8,
            "内置风景 {source} 必须是 RGB8 PNG"
        );
        let preview = if portrait {
            original.thumbnail(288, 180)
        } else {
            original.thumbnail(480, 240)
        };
        preview
            .save(output.join(format!("scene-{key}.png")))
            .unwrap_or_else(|e| panic!("无法生成风景缩略图 {key}，{e}"));
        if !portrait {
            continue;
        }
        // 选图面板使用清晰小图，柔焦副本只叠在同一张原片的边缘，二者不会互相污染。
        preview
            .blur(1.7)
            .into_rgb8()
            .save(output.join(format!("soft-{key}.png")))
            .unwrap_or_else(|e| panic!("无法生成场景柔焦图 {key}，{e}"));
        // 仓库保存逐像素核对过的原片。只嵌入高质量副本，小窗口直接读半幅，避免常驻十张大图。
        let encode = |name: &str, image: &image::DynamicImage| {
            let path = output.join(format!("{name}-{key}.jpg"));
            let file = std::fs::File::create(&path).expect("无法创建角色场景副本");
            let mut stream = std::io::BufWriter::new(file);
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut stream, 96)
                .encode_image(image)
                .unwrap_or_else(|e| panic!("无法编码角色场景 {key}，{e}"));
            std::io::Write::flush(&mut stream).expect("无法写入角色场景副本");
        };
        encode("full", &original);
        encode("half", &original.thumbnail(1120, 700));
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
