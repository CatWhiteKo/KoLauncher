//! 公共图标。物件使用独立配色，角色场景中的界面符号沿用首页线稿和控件前景色。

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

/// 仅供角色场景模式使用。先按原始用途选图，再交给原有的纹理缓存，避免覆盖经典模式的同名资源。
pub(super) fn scene_key(key: &str) -> &str {
    match key {
        // 顶栏和设置共用首页图形。网络与联机、实例偏好与全局设置各有自己的标记。
        "nav-library" => "line-library",
        "nav-add" | "add" => "line-add",
        "nav-server" | "server" => "line-server",
        "nav-rooms" => "line-users",
        "globe" => "line-globe",
        "gear" | "nav-settings" => "line-settings",
        "settings" | "kit-settings" => "line-sliders",
        "minimize" | "nav-minimize" => "line-minimize",
        "maximize" | "nav-maximize" => "line-maximize",
        "nav-restore" => "line-restore",
        "exit" | "nav-close" | "close" => "line-close",

        // 设置侧栏、命令面板和实例菜单有的直接使用工具键，有的传入短名。两者共用同一张线图。
        "screen" | "kit-screen" => "line-screen",
        "java" | "kit-java" => "line-java",
        "memory" | "kit-memory" => "line-memory",
        "mods" | "kit-mods" => "line-mods",
        "folder" | "kit-folder" => "line-folder",
        "terminal" | "kit-terminal" => "line-terminal",
        "clock" | "kit-clock" => "line-clock",
        "grid" => "line-grid",
        "shield" => "line-shield",
        "brush" => "line-brush",
        "prism" => "line-prism",
        "photo" => "line-scene",
        "camera" => "line-camera",
        "moon" => "line-moon",
        "sunrise" => "line-sunrise",
        "world-map" => "line-world",
        "notes" => "line-notes",
        "log" => "line-log",

        // 试衣台的动作、视角与穿戴状态。账号只替换身份小标，头像和登录提供方仍用自己的图像。
        "walk" => "line-walk",
        "run" => "line-run",
        "turn" => "line-turn",
        "focus" => "line-focus",
        "mountain" => "line-mountain",
        "shirt" => "line-shirt",
        "cape" => "line-cape",
        "unwear" => "line-unwear",
        "user" => "line-user",
        "signout" => "line-signout",
        "favorite" => "line-favorite",
        "favorited" => "line-favorited",
        "play" => "line-play",
        "pause" => "line-pause",
        "stop" => "line-stop",

        // 菜单、搜索和列表。树节点只用短折角，翻页用长柄箭头，右侧详情栏保留边界线。
        "search" => "line-search",
        "sort" => "line-sort",
        "pushpin" => "line-pin",
        "more" => "line-more",
        "up" => "line-up",
        "down" => "line-down",
        "tree-right" => "line-right",
        "back" => "line-back",
        "forward" => "line-forward",
        "open" => "line-open",
        "fold-versions" => "line-fold",
        "show-versions" => "line-expand",
        "multiply" => "line-multiply",

        // 无框的勾、横线和备选圆环独立使用；带框三态在相同位置绘制边界，切换时不改变外形。
        "check" | "switch-check" => "line-check",
        "partial" => "line-minus",
        "choice" => "line-choice",
        "box-empty" => "line-box-empty",
        "box-full" => "line-box-full",
        "box-partial" => "line-box-partial",

        // 文件与常用操作。恢复隐藏项目和还原窗口是不同动作，不能先合并为同一个像素键。
        "folderAdd" => "line-folder-add",
        "download" => "line-download",
        "upload" => "line-upload",
        "copy" => "line-copy",
        "edit" => "line-edit",
        "trash" => "line-trash",
        "refresh" => "line-refresh",
        "restore" | "reset" => "line-reset",
        "history" => "line-history",
        "update" => "line-update",
        "repair" => "line-repair",
        "inspect" => "line-inspect",
        "notice" => "line-notice",
        "bell" => "line-bell",
        "link" => "line-link",
        "share" => "line-share",
        "send" => "line-send",
        "translate" => "line-translate",

        // 实例配置、依赖关系和联机状态。锁定与解锁、单端与双端即使在单色菜单里也可区分。
        "variable" => "line-variable",
        "automatic" => "line-automatic",
        "inherit" => "line-inherit",
        "tag" => "line-tag",
        "relations" => "line-relations",
        "nested" => "line-nested",
        "mod-lock" => "line-lock",
        "mod-unlock" => "line-unlock",
        "both-sides" => "line-both-sides",
        "unknown-side" => "line-unknown",
        "signal" => "line-signal",
        "lan-broadcast" => "line-broadcast",

        // 不按前缀改写内容资源。版本方块、世界缩略图、来源品牌和加载器继续保留原色；
        // 版本与世界设置入口单独传 line-cube 和 line-world，已有的线图键也直接透传。
        _ => canonical(key),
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
            key.starts_with("line-") || matches!(key, $($tint)|*)
        }

        // 离线校验只读当前构建实际使用的图标，避免维护第二份键名表。
        #[cfg(test)]
        pub(super) const ALL: &[&str] = &[$($color,)* $($tint,)*];
    };
}

/// 首页导航和浮动操作使用同一套 24 格线图。统一外框可以让笔画、端点和留白保持一致。
pub(super) fn outline(key: &str) -> String {
    // 图案以白色绘制，实际前景由 glyph 按交互状态和当前主题着色。
    let symbol = match key {
        "line-library" => r#"<path d="M3 4h4v16H3zM10.2 4v16M14 5.4l4-1 3.7 14.9-4 1z"/>"#,
        "line-add" => r#"<path d="M5 12h14M12 5v14"/>"#,
        // 取景框里的日光和山脊用于切换背景，人物高度由相邻的纵向标尺表示。
        "line-scene" => r#"<rect x="2.3" y="3.6" width="19.4" height="16.8" rx="3"/><circle cx="8.3" cy="9.4" r="1.8"/><path d="m3.3 18.7 4.6-4.4 2.8 2.6 5.6-6.4 5 5.5"/>"#,
        "line-height" => r#"<path d="M3.5 3h17M3.5 21h17M12 6v12m-3-9 3-3 3 3m-6 6 3 3 3-3"/>"#,
        "line-server" => r#"<rect x="2.5" y="3.5" width="19" height="7" rx="2.1"/><rect x="2.5" y="13.5" width="19" height="7" rx="2.1"/><path d="M6.1 7h.4m-.4 10h.4m10-10h1.7m-1.7 10h1.7"/>"#,
        "line-globe" => r#"<circle cx="12" cy="12" r="9.3"/><ellipse cx="12" cy="12" rx="4.2" ry="9.3"/><path d="M3 12h18"/>"#,
        "line-users" => r#"<circle cx="9" cy="8" r="3.5"/><path d="M2 20v-1.4C2 16 5.1 14 9 14s7 2 7 4.6V20M16 4.6a3.4 3.4 0 0 1 0 6.5m2 3c2.5.8 4 2.4 4 4.4V20"/>"#,
        "line-settings" => r#"<path d="m9.4 4 .5-2h4.2l.5 2 2.5 1.4 2.1-.5 2 3.5-1.5 1.5v4.2l1.5 1.5-2 3.5-2.1-.5-2.5 1.4-.5 2H9.9l-.5-2-2.5-1.4-2.1.5-2-3.5 1.5-1.5V9.9L2.8 8.4l2-3.5 2.1.5z"/><circle cx="12" cy="12" r="3.25"/>"#,
        "line-minimize" => r#"<path d="M4.5 12h15"/>"#,
        "line-maximize" => r#"<rect x="5" y="5" width="14" height="14" rx="1"/>"#,
        "line-restore" => r#"<path d="M8.5 8.5H20V20H8.5zM5.5 15.5H4V4h11.5v1.5"/>"#,
        "line-close" => r#"<path d="M4.7 4.7 19.3 19.3M4.7 19.3 19.3 4.7"/>"#,
        "line-down" => r#"<path d="m6 9 6 6 6-6"/>"#,
        "line-sort" => r#"<path d="M3 5h11M3 11h8M3 17h5M18 4v16m-3.8-4 3.8 4 3.8-4"/>"#,
        "line-refresh" => r#"<path d="M20.5 10A8.7 8.7 0 0 0 5.1 6.8L3 10m0-5v5h5m-4.5 4a8.7 8.7 0 0 0 15.4 3.2L21 14m-5 0h5v5"/>"#,
        "line-search" => r#"<circle cx="10.5" cy="10.5" r="7.2"/><path d="m15.8 15.8 5.3 5.3"/>"#,
        "line-pin" => r#"<path d="M15 2.7 21.3 9l-4 1-4 4-.6 4.6-7.3-7.3 4.6-.6 4-4zM8.8 15.2 3 21"/>"#,
        "line-swap" => r#"<path d="M3.5 7h16m-4-4 4 4-4 4M20.5 17h-16m4-4-4 4 4 4"/>"#,
        "line-check" => r#"<path d="m4.5 12.5 5 5 10-11"/>"#,
        "line-folder" => r#"<path d="M2.5 7a2.5 2.5 0 0 1 2.5-2.5h4l2.5 2.8H19a2.5 2.5 0 0 1 2.5 2.5v7.7A2.5 2.5 0 0 1 19 20H5a2.5 2.5 0 0 1-2.5-2.5zM3 10.5h18"/>"#,
        "line-sliders" => r#"<path d="M3 7h4m5 0h9M3 17h9m5 0h4"/><circle cx="9.5" cy="7" r="2.5"/><circle cx="14.5" cy="17" r="2.5"/>"#,
        "line-mods" => r#"<path d="M4 4.7h5.7a2.8 2.8 0 1 1 5.5 0H20v5.1a2.8 2.8 0 1 0 0 5.4V20h-5a2.8 2.8 0 1 0-5.4 0H4v-5.4a2.8 2.8 0 1 1 0-5.4Z"/>"#,
        "line-more" => r#"<g fill="white" stroke="none"><circle cx="4.5" cy="12" r="1.9"/><circle cx="12" cy="12" r="1.9"/><circle cx="19.5" cy="12" r="1.9"/></g>"#,
        "line-clock" => r#"<circle cx="12" cy="12" r="9.3"/><path d="M12 6.6V12l3.8 2.3"/>"#,
        "line-gamepad" => r#"<path d="M8 5.5h8c3.6 0 4.8 3.9 5.8 9.7.8 4.8-3.1 5.3-5.4 2.5l-1.7-2H9.3l-1.7 2c-2.3 2.8-6.2 2.3-5.4-2.5 1-5.8 2.2-9.7 5.8-9.7zM6 10.7h4m-2-2v4m7-1.2h.3m2-2.5h.3"/>"#,
        "line-play" => r#"<path d="M5.8 4.8c0-1.45 1.22-2.17 2.46-1.44l12.25 7.19c1.22.71 1.22 2.19 0 2.9L8.26 20.64c-1.24.73-2.46.01-2.46-1.44z" stroke="none" fill="white"/>"#,
        "line-java" => r#"<path d="M3 9.5h14V13a6 6 0 0 1-6 6H9a6 6 0 0 1-6-6zm14 0h2a2.8 2.8 0 0 1 0 5.6h-2.4M2.5 21.5h16M6 3v3m4-4v4m4-3v3"/>"#,
        "line-memory" => r#"<rect x="2" y="5" width="20" height="12.5" rx="2"/><path d="M2.5 14.5h19M6 9v2m4-2v2m4-2v2m4-2v2M6 18v2m4-2v2m4-2v2m4-2v2"/>"#,
        "line-screen" => r#"<rect x="2.3" y="3.8" width="19.4" height="13.2" rx="2.2"/><path d="M12 17v3.5m-5 0h10"/>"#,
        "line-right" => r#"<path d="m9 5 7 7-7 7"/>"#,

        // 设置与实例内容：工具箱是四枚独立方格，版本是等轴方块，世界用折叠地图区别于网络地球。
        "line-grid" => r#"<rect x="3" y="3" width="7" height="7" rx="1.8"/><rect x="14" y="3" width="7" height="7" rx="1.8"/><rect x="3" y="14" width="7" height="7" rx="1.8"/><rect x="14" y="14" width="7" height="7" rx="1.8"/>"#,
        "line-cube" => r#"<path d="m12 2 9 5v10l-9 5-9-5V7zM3.3 7.2 12 12l8.7-4.8M12 12v9.7"/>"#,
        "line-world" => r#"<path d="m2.5 5.5 6.3-3 6.4 3 6.3-3v16l-6.3 3-6.4-3-6.3 3zM8.8 2.7v15.6m6.4-12.6v15.6"/>"#,
        "line-shield" => r#"<path d="M12 2.2c2.5 1.8 5.3 2.8 8 3.4v5.3c0 5.3-3 8.7-8 11-5-2.3-8-5.7-8-11V5.6c2.7-.6 5.5-1.6 8-3.4zM8.5 11.6l2.4 2.5 4.9-5"/>"#,
        "line-terminal" => r#"<rect x="2.3" y="4" width="19.4" height="16" rx="2.8"/><path d="m6.5 8.5 3.7 3.4-3.7 3.4M13 15.3h4.5"/>"#,
        // 画笔、三棱镜与纸页在窄栏里用不同的外轮廓；备注有折角，日志是带行首的清单。
        "line-brush" => r#"<path d="M8.6 13.6C10.5 10.2 16.3 4.1 19 2.8c1.7-.8 3 .5 2.2 2.2-1.3 2.7-7.4 8.5-10.8 10.4M5 16.8a3.2 3.2 0 1 1 6.4 0c0 3.5-3.5 5.1-9 4 1.9-1 2.6-2.3 2.6-4z"/>"#,
        "line-prism" => r#"<path d="m10.5 3 8 16H2.5zM2 12h4l6-2.3 2 .8M16.5 8l4.8-2M18 11h4m-2.4 3 2.1.9"/>"#,
        "line-notes" => r#"<path d="M6 2.8h12A2.2 2.2 0 0 1 20.2 5v9.5l-6.7 6.7H6A2.2 2.2 0 0 1 3.8 19V5A2.2 2.2 0 0 1 6 2.8zM13.5 21v-4.3a2.2 2.2 0 0 1 2.2-2.2H20M8 8h8m-8 4h4"/>"#,
        "line-log" => r#"<rect x="3.5" y="2.5" width="17" height="19" rx="2.7"/><path d="M7.5 7.5h.3m3.4 0h5.3m-9 4.5h.3m3.4 0h5.3m-9 4.5h.3m3.4 0h5.3"/>"#,

        // 试衣台：行走时重心直立，跑步时躯干前倾、后脚离地。两种动作朝向一致，缩小仍能分清。
        "line-walk" => r#"<circle cx="13.4" cy="4" r="2.1" fill="white" stroke="none"/><path d="m5.4 13 1.5-4 5.3-1.2-1.5 6.6 4.2 2.4 1.2 4.7M12.2 7.8l3.4 4.2 3.5.8M10.7 14.4l-2.2 4.8-3.7 2.3"/>"#,
        "line-run" => r#"<circle cx="16.6" cy="4.2" r="2.1" fill="white" stroke="none"/><path d="m5 10 3.5-3 5.4 1.3-4.2 5.6 5.4 1.5 2.9 5.5M13.9 8.3l3 3.7 4.6-1M9.7 13.9l-3.2 4.3-4-1.5"/>"#,
        // 横向环绕箭头表示翻看背面，四角取景表示复位视角，双峰表示背景而不是打开图片。
        "line-turn" => r#"<path d="M8 7.1C4.5 8 2.2 9.9 2.2 12.4c0 3.2 4.4 5.8 9.8 5.8s9.8-2.6 9.8-5.8c0-2.5-2.4-4.5-6.6-5.5m3.7-2.8-3.8 2.8 2.6 3.7M12 3v10.5"/>"#,
        "line-focus" => r#"<path d="M3 8V5a2 2 0 0 1 2-2h3m8 0h3a2 2 0 0 1 2 2v3m0 8v3a2 2 0 0 1-2 2h-3m-8 0H5a2 2 0 0 1-2-2v-3"/><circle cx="12" cy="12" r="3.7"/>"#,
        "line-mountain" => r#"<path d="m2 19.7 7.3-14 5.8 10.8m-2.2-4.1 3.4-5 5.7 12.3H2"/><circle cx="16.8" cy="4" r="1.7" fill="white" stroke="none"/>"#,
        // 短袖用凹领与袖口，披风用肩扣、扩开的下摆与两道褶线。卸下沿用斜杠禁用标记。
        "line-shirt" => r#"<path d="m8.5 3-4 1.7L2 10l4 1.9 1-2.1V21h10V9.8l1 2.1 4-1.9-2.5-5.3-4-1.7a3.5 3.5 0 0 1-7 0z"/>"#,
        "line-cape" => r#"<path d="M8.2 3h7.6l2.9 2.3c-.1 4.4.6 9.6 2.7 14.4a28 28 0 0 1-18.8 0C4.7 14.9 5.4 9.7 5.3 5.3zM8.2 3C8.8 8 15.2 8 15.8 3M9.4 11l-1.3 6m6.5-6 1.3 6"/>"#,
        "line-unwear" => r#"<circle cx="12" cy="12" r="9.4"/><path d="m5.4 5.4 13.2 13.2"/>"#,
        "line-user" => r#"<circle cx="12" cy="7.1" r="4.1"/><path d="M4 21v-1.6c0-3.2 3.5-5.3 8-5.3s8 2.1 8 5.3V21"/>"#,
        "line-signout" => r#"<path d="M10 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h5m-1-9h12m-4.5-4.5L21 12l-4.5 4.5"/>"#,
        // 收藏两态共用同一枚星形，选中时只填充内部。播放、暂停和停止统一使用实心轮廓。
        "line-favorite" | "line-favorited" => r#"<path d="m12 2 3 6.4 7 .9-5.1 4.9 1.3 7L12 18l-6.2 3.2 1.3-7L2 9.3l7-.9z"/>"#,
        "line-pause" => r#"<g fill="white" stroke="none"><rect x="5.5" y="4" width="4.3" height="16" rx="1.4"/><rect x="14.2" y="4" width="4.3" height="16" rx="1.4"/></g>"#,
        "line-stop" => r#"<rect x="4.5" y="4.5" width="15" height="15" rx="2.6" fill="white" stroke="none"/>"#,

        // 方向、面板与输入框。右栏展开和收起时边线始终在右侧，折角只反转方向。
        "line-up" => r#"<path d="m6 15 6-6 6 6"/>"#,
        "line-back" => r#"<path d="M20.5 12h-17m7-7-7 7 7 7"/>"#,
        "line-forward" => r#"<path d="M3.5 12h17m-7-7 7 7-7 7"/>"#,
        "line-open" => r#"<path d="M5 19 19 5M6.5 5H19v12.5"/>"#,
        "line-fold" => r#"<path d="M19.5 3v18M6 5l7 7-7 7"/>"#,
        "line-expand" => r#"<path d="M19.5 3v18M13 5l-7 7 7 7"/>"#,
        "line-multiply" => r#"<path d="m6.5 6.5 11 11m-11 0 11-11"/>"#,
        "line-minus" => r#"<path d="M5 12h14"/>"#,
        "line-choice" => r#"<circle cx="12" cy="12" r="9.2"/>"#,
        "line-box-empty" => r#"<rect x="2.8" y="2.8" width="18.4" height="18.4" rx="3.6"/>"#,
        "line-box-full" => r#"<rect x="2.8" y="2.8" width="18.4" height="18.4" rx="3.6"/><path d="m6.9 12.1 3.4 3.5 6.9-7.2"/>"#,
        "line-box-partial" => r#"<rect x="2.8" y="2.8" width="18.4" height="18.4" rx="3.6"/><path d="M7 12h10"/>"#,
        // 轨道会被拉宽到约三倍，横向圆角预先收窄。滑钮和勾仍以同一个正方形中心定位。

        // 文件与编辑。新建目录保留文件夹的上沿，上传、下载共用下方托盘，只反转箭头。
        "line-folder-add" => r#"<path d="M2.5 7A2.5 2.5 0 0 1 5 4.5h4l2.5 2.8H19a2.5 2.5 0 0 1 2.5 2.5v7.7A2.5 2.5 0 0 1 19 20H5a2.5 2.5 0 0 1-2.5-2.5zM12 10.5v6.3m-3.2-3.1h6.4"/>"#,
        "line-download" => r#"<path d="M12 2.8v12.4m-5-5 5 5 5-5M3 15.5v3a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-3"/>"#,
        "line-upload" => r#"<path d="M12 15.2V2.8m-5 5 5-5 5 5M3 15.5v3a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-3"/>"#,
        "line-copy" => r#"<rect x="8" y="8" width="13.2" height="13.2" rx="2.6"/><path d="M15.7 5V4.8a2 2 0 0 0-2-2H5.2a2.4 2.4 0 0 0-2.4 2.4v8.5a2 2 0 0 0 2 2H5"/>"#,
        "line-edit" => r#"<path d="m3 21 1.1-5.1L16.6 3.4a2 2 0 0 1 2.8 0l1.2 1.2a2 2 0 0 1 0 2.8L8.1 19.9zM14.3 5.7l4 4"/>"#,
        "line-trash" => r#"<path d="M3 6h18M9 6V4a1.5 1.5 0 0 1 1.5-1.5h3A1.5 1.5 0 0 1 15 4v2M5.5 6l.9 13.2a2 2 0 0 0 2 1.8h7.2a2 2 0 0 0 2-1.8L18.5 6M10 10v7m4-7v7"/>"#,

        // 快捷搜索中的截图、休眠与唤醒使用和工作区相同的细线，状态不依靠颜色区分。
        "line-camera" => r#"<path d="M4.3 6.5h3l1.6-2.8h6.2l1.6 2.8h3a2.3 2.3 0 0 1 2.3 2.3v9a2.3 2.3 0 0 1-2.3 2.3H4.3A2.3 2.3 0 0 1 2 17.8v-9a2.3 2.3 0 0 1 2.3-2.3z"/><circle cx="12" cy="13" r="4"/>"#,
        "line-moon" => r#"<path d="M20.8 14.4A9.5 9.5 0 1 1 9.6 3.2 8.2 8.2 0 0 0 20.8 14.4Z"/><path d="M17.4 2.7v5.8m-2.9-2.9h5.8"/>"#,
        "line-sunrise" => r#"<path d="M2 17h20M5 20.5h14M6.5 16.9a5.5 5.5 0 0 1 11 0M12 8V2m-3.1 3.1L12 2l3.1 3.1M3.5 9l2 2m15-2-2 2"/>"#,

        // 重置用单向回转，历史带表针，更新用环内上箭头，和首页双箭头刷新区分开。
        "line-reset" => r#"<path d="M3.3 4v5.8h5.8M3.4 9.6a8.9 8.9 0 1 1 .6 6.1"/>"#,
        "line-history" => r#"<path d="M2.5 4.5v5H7.6m-5-.2a9.3 9.3 0 1 1 1.1 7.8M12 7v5l3.3 2.3"/>"#,
        "line-update" => r#"<circle cx="12" cy="12" r="9.4"/><path d="M12 16.8V7.2m-4 4 4-4 4 4"/>"#,
        "line-repair" => r#"<path d="M21 7.2a6.1 6.1 0 0 1-7.9 7.2l-6.4 6.4a2.5 2.5 0 0 1-3.5-3.5l6.4-6.4A6.1 6.1 0 0 1 16.8 3l-4 4 .8 3.4 3.4.8z"/>"#,
        "line-inspect" => r#"<path d="M2 12s3.4-7 10-7 10 7 10 7-3.4 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3.2"/>"#,
        "line-notice" => r#"<path d="M10.2 4.2a2.1 2.1 0 0 1 3.6 0l8 13.9a1.9 1.9 0 0 1-1.7 2.8H3.9a1.9 1.9 0 0 1-1.7-2.8zM12 9v4.2m0 3.7v.1"/>"#,
        "line-bell" => r#"<path d="M5.5 10a6.5 6.5 0 0 1 13 0c0 3.3.8 5 2.2 6.2.6.6.2 1.5-.6 1.5H3.9c-.8 0-1.2-.9-.6-1.5C4.7 15 5.5 13.3 5.5 10zM12 2v1.5m-2.4 17a3.3 3.3 0 0 0 4.8 0"/>"#,

        // 链接、分享和发送分别使用链环、分支和纸飞机。翻译用路径勾出两种文字，不依赖系统字体。
        "line-link" => r#"<path d="M10 13.9a4.8 4.8 0 0 1 0-6.8l3.1-3.1a4.9 4.9 0 0 1 6.9 6.9l-2 2M14 10.1a4.8 4.8 0 0 1 0 6.8L10.9 20A4.9 4.9 0 0 1 4 13.1l2-2"/>"#,
        "line-share" => r#"<circle cx="5.2" cy="12" r="2.9"/><circle cx="18.3" cy="5.3" r="2.9"/><circle cx="18.3" cy="18.7" r="2.9"/><path d="m7.8 10.7 7.9-4.1m-7.9 6.7 7.9 4.1"/>"#,
        "line-send" => r#"<path d="M21.6 2.4 15.1 21l-4-8.1L3 8.9zM11.1 12.9 21.6 2.4"/>"#,
        "line-translate" => r#"<path d="M2.3 5.5h12M8.3 2.3v3.2m3.5 0C10.9 11 7 15 2.8 16.8M5.2 9a16 16 0 0 0 5.5 6M12 21l4.9-12 4.9 12m-8-3.6H20"/>"#,

        // 偏好和模组。变量用花括号，跟随全局用从上级折入的箭头，自动选择用星芒与魔杖。
        "line-variable" => r#"<path d="M8 3H7a2 2 0 0 0-2 2v4a3 3 0 0 1-3 3 3 3 0 0 1 3 3v4a2 2 0 0 0 2 2h1m8-18h1a2 2 0 0 1 2 2v4a3 3 0 0 0 3 3 3 3 0 0 0-3 3v4a2 2 0 0 1-2 2h-1M10 10l4 4m0-4-4 4"/>"#,
        "line-inherit" => r#"<path d="M4 3v10a3 3 0 0 0 3 3h13m-5-5 5 5-5 5M10 4h10"/>"#,
        "line-automatic" => r#"<path d="m3 18 11-11 3 3L6 21zM11 10l3 3M6 3v5M3.5 5.5h5M19 2v4m-2-2h4m-2.5 10v5M16 16.5h5"/>"#,
        "line-tag" => r#"<path d="M3 4.6A1.6 1.6 0 0 1 4.6 3h7l9.2 9.2a1.9 1.9 0 0 1 0 2.7l-5.9 5.9a1.9 1.9 0 0 1-2.7 0L3 11.6z"/><circle cx="7.8" cy="7.8" r="1.5" fill="white" stroke="none"/>"#,
        "line-relations" => r#"<rect x="9" y="2.5" width="6" height="5.5" rx="1.4"/><rect x="2.5" y="16" width="6" height="5.5" rx="1.4"/><rect x="15.5" y="16" width="6" height="5.5" rx="1.4"/><path d="M12 8v4m-6.5 4v-4h13v4"/>"#,
        "line-nested" => r#"<path d="m12 2.7 10 5.1-10 5.1L2 7.8zM2 12.1l10 5.1 10-5.1M2 16.4l10 5.1 10-5.1"/>"#,
        "line-lock" => r#"<rect x="4" y="10" width="16" height="11.2" rx="2.6"/><path d="M7.5 10V7a4.5 4.5 0 0 1 9 0v3M12 14.2v2.9"/>"#,
        "line-unlock" => r#"<rect x="4" y="10" width="16" height="11.2" rx="2.6"/><path d="M7.5 10V7a4.5 4.5 0 0 1 9 0M12 14.2v2.9"/>"#,

        // 环境和网络。双端并列显示屏幕与主机，广播从中心向外发散，与逐级增强的信号条区分。
        "line-both-sides" => r#"<rect x="2" y="4.5" width="12.5" height="10" rx="1.8"/><path d="M8.2 14.5v4m-3.5 0h7"/><rect x="17.5" y="4.5" width="4.5" height="14" rx="1.4"/><path d="M19.7 15.6h.1"/>"#,
        "line-unknown" => r#"<circle cx="12" cy="12" r="9.4"/><path d="M8.8 9a3.2 3.2 0 0 1 6.3.7c0 2.4-3.1 2.5-3.1 4.6m0 3.2v.1"/>"#,
        "line-signal" => r#"<path d="M3.5 19v-3m5.7 3v-7m5.6 7V8m5.7 11V4" stroke-width="2.7"/>"#,
        "line-broadcast" => r#"<circle cx="12" cy="11" r="2" fill="white" stroke="none"/><path d="M12 13v8M8 7a5.7 5.7 0 0 0 0 8m8-8a5.7 5.7 0 0 1 0 8M5 4a9.9 9.9 0 0 0 0 14M19 4a9.9 9.9 0 0 1 0 14"/>"#,
        _ => panic!("缺少首页图标：{key}"),
    };
    // 窗口控制比主要操作稍细，减轻一排小图标紧挨时的视觉重量。
    let weight = match key {
        "line-minimize" | "line-maximize" | "line-close" | "line-restore" => 1.55,
        _ => 1.9,
    };
    let fill = if key == "line-favorited" { "white" } else { "none" };
    format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='{fill}' stroke='white' stroke-width='{weight}' stroke-linecap='round' stroke-linejoin='round'>{symbol}</svg>")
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
