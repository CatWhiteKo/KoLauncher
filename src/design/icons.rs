//! 公共像素图标。物件使用独立配色，文字旁的操作符号继承主题明暗和控件状态。

/// 下列物件与顶栏、详情页采用同一幅画，统一到已有纹理键，避免同一张图重复解码。
pub(super) fn canonical(key: &str) -> &str {
    match key {
        "gear" => "nav-settings",
        "exit" => "nav-close",
        "minimize" => "nav-minimize",
        "maximize" => "nav-maximize",
        "restore" => "nav-restore",
        "server" => "nav-server",
        "globe" => "nav-rooms",
        "terminal" => "kit-terminal",
        "mods" => "kit-mods",
        "java" => "kit-java",
        "memory" => "kit-memory",
        "clock" => "kit-clock",
        "screen" => "kit-screen",
        _ => key,
    }
}

/// 编译时按语义键嵌入像素图。清单同时决定是否跟随前景色，避免增加图标后遗漏着色规则。
macro_rules! icons {
    (color: [$($color:literal),* $(,)?], tint: [$($tint:literal),* $(,)?]) => {
        pub(super) fn source(key: &str) -> Option<&'static str> {
            match key {
                $($color => Some(include_str!(concat!("../../assets/icons/", $color, ".svg"))),)*
                $($tint => Some(include_str!(concat!("../../assets/icons/", $tint, ".svg"))),)*
                _ => None,
            }
        }

        // 深色、浅色、选中、危险操作和主按钮的前景色不同，保留图案本身的亮暗层次。
        pub(super) fn tinted(key: &str) -> bool {
            matches!(key, $($tint)|*)
        }

        // 离线校验只读当前构建实际使用的图标，避免维护第二份键名表。
        #[cfg(test)]
        pub(super) const ALL: &[&str] = &[$($color,)* $($tint,)*];
    };
}

icons! {
    color: [
        "world-import",
        "world-map", "world-edit", "voxel-pointer", "voxel-place", "voxel-remove", "voxel-ortho", "voxel-perspective", "voxel-shortcuts", "area-select", "area-move", "area-fill", "area-swap", "area-pick", "area-undo", "area-redo", "area-eye", "area-frame", "world-stats", "share", "nested", "both-sides", "unknown-side", "bell", "moon", "sunrise", "pushpin", "signal", "mod-lock", "mod-unlock", "lan-broadcast", "relations", "shirt", "cape", "favorite", "walk", "run", "turn", "focus", "unwear", "upload", "shield", "signout", "sort", "variable", "grid", "package", "update", "inspect", "trash", "flame", "inherit", "send", "automatic", "folderAdd", "mountain", "photo", "log", "cube", "download", "settings", "user", "folder", "reset", "notes", "brush", "prism", "seed", "history", "tag", "fold-versions", "show-versions", "search", "edit", "refresh", "notice", "copy", "translate", "link", "repair", "favorited",
    ],
    tint: [
        "switch-track", "switch-thumb", "switch-check",
        "partial", "choice", "box-empty", "box-full", "box-partial", "area-pointer", "check", "play", "pause", "stop", "add", "more", "close", "down", "up", "tree-right", "open", "back", "forward",
    ]
}

#[cfg(test)]
#[test]
fn pixel_artwork() {
    // 新增资源缺失会在编译时报错。这里还验证渲染器能解析、主体非空且留有透明背景。
    for key in ALL {
        let image = super::svg(key);
        assert!(image.pixels.iter().any(|p| p.a() == 255), "{key}");
        assert!(image.pixels.iter().any(|p| p.a() == 0), "{key}");
    }
}
