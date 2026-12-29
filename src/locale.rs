//! 启动器界面语言。只在固定文案的调用处查询，不对渲染结果做全局替换，
//! 因而同名实例、账号、用户输入、控制台和在线项目原文都能原样显示。
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

/// 配置文件使用独立于显示名称的语言标识。首次启动沿用简体中文界面。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Language {
    #[default]
    #[serde(rename = "zh-CN")]
    ZhCn,
    #[serde(rename = "en")]
    En,
}

// 窗口与文件选择器共享一个偏好；此标志不保护其他内存，切换无需阻塞工作线程。
static ENGLISH: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_language(language: Language) {
    ENGLISH.store(language == Language::En, Ordering::Relaxed);
}

pub(crate) fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

/// 中文直接使用源文本。英文使用内嵌词条，不访问网络或依赖外部资源文件。
/// 加入新界面时，尚未收录的固定文案仍显示中文，避免产生不可操作的空白按钮。
pub(crate) fn tr(source: &'static str) -> &'static str {
    if !english() {
        return source;
    }
    match source {
        // 实例分组、快捷进入与安装来源核验共用的固定文案。用户自定名称保留原文。
        "置顶实例" => "Pin instance",
        "取消置顶" => "Unpin instance",
        "移到分组" => "Move to group",
        "新建分组" => "New group",
        "未分组" => "Ungrouped",
        "绑定账号" => "Link account",
        "跟随当前账号" => "Use current account",
        "绑定账号不可用，请重新绑定。" => "Linked account unavailable. Please link another account.",
        "离线账号" => "Offline account",
        "请先选择账号。" => "Select an account first.",
        "最近游玩" => "Recently played",
        "最近世界" => "Recent worlds",
        "管理存档" => "Manage worlds",
        "导入与管理存档" => "Import or manage worlds",
        "打开存档目录" => "Open saves folder",
        "存档目录已变化，请刷新后重试。" => "The world folder changed. Refresh and try again.",
        "存档内容已变化，请刷新后重试。" => "The world data changed. Refresh and try again.",
        "无法读取存档" => "Cannot read saves",
        "刚刚" => "Just now",
        "近 7 天" => "Last 7 days",
        "查看游玩日历" => "View play calendar",
        "未记录" => "Not recorded",
        "生存" => "Survival",
        "创造" => "Creative",
        "极限" => "Hardcore",
        "旁观" => "Spectator",
        "常用工具" => "Quick access",
        "右键打开目录" => "Right-click to open folder",
        "拖动排序" => "Drag to reorder",
        "创建桌面快捷方式" => "Create desktop shortcut",
        "已创建桌面快捷方式" => "Desktop shortcut created",
        "快捷方式指向的实例已不存在。" => "The instance linked to this shortcut is missing.",
        "请先完成当前登录或启动操作。" => "Finish signing in or launching first.",
        "检查整合包更新" => "Check modpack updates",
        "此实例缺少可核验的整合包来源。" => "No verifiable modpack source for this instance.",
        "缺少原始文件清单，无法安全更新。" => "Original file list missing. A safe update is unavailable.",
        "平台未列出当前版本，无法安全判断更新。" => "The installed release is no longer listed. Updates cannot be verified.",
        "未发现更新版本。" => "No newer releases found.",
        "测试版" => "Beta",
        "快速加入服务器" => "Join server",
        "直接进入世界" => "Play world",
        "查询服务器状态" => "Check server status",
        "状态查询失败" => "Status unavailable",
        "无法连接服务器。" => "Cannot reach the server.",
        "请输入有效的服务器地址和端口。" => "Enter a valid server address and port.",
        "该版本不支持快速进入，请从游戏内打开。" => "Quick Play is unavailable in this version. Open the world or server in-game.",
        // 快照原因同时用于实例历史和全局备份中心。
        "切换版本前" => "Before version change",
        "批量更新模组前" => "Before bulk mod updates",
        "游戏退出后" => "After playing",
        "降级保护" => "Downgrade protection",
        // 设置页标题和启动器二级分类。
        "游戏偏好" => "Game preferences",
        "下载与网络" => "Downloads & network",
        "启动器设置" => "Launcher settings",
        "工具箱" => "Toolbox",
        "关于 KoLauncher" => "About KoLauncher",
        "维护" => "Maintenance",
        "配置管理" => "Preferences",
        // 导航与全局设置
        "工具" => "Tools",
        "启动器" => "Launcher",
        "界面语言" => "Language",
        "关闭设置  Esc" => "Close settings  Esc",
        "运行中的实例" => "Running instances",
        "实例历史" => "History",
        "创建快照" => "Create snapshot",
        "复制实例" => "Duplicate",
        "备份到…" => "Back up to…",
        "从备份恢复…" => "Restore backup…",
        "恢复" => "Restore",
        "更新整合包" => "Update modpack",
        "手动快照" => "Manual snapshot",
        "恢复前" => "Before restore",
        "整合包更新前" => "Before pack update",
        "备份" => "Backup",
        "打开目录" => "Open folder",
        "全部" => "All",
        "已启用" => "Active",
        "已禁用" => "Off",
        "需检查" => "Issues",
        "已锁定" => "Locked",
        "可更新" => "Updates",
        "补齐依赖与二分排错" => "Resolve dependencies or bisect mods",
        "补齐依赖" => "Resolve dependencies",
        "模组排错" => "Mod diagnostics",
        "二分排错" => "Mod bisection",
        "取消任务" => "Cancel task",
        "确认后将安装以下 Modrinth 发布及平台声明的必需依赖。请仅安装可信模组。" => "These Modrinth releases and their required dependencies will be installed. Only install mods you trust.",
        "优先启用本地已有文件。完成后可再次检查其余缺失项。" => "Enable existing files first. Check again afterwards for any remaining dependencies.",
        "未发现缺失的顶层必需依赖。" => "No missing top-level dependencies found.",
        "未补齐，请核对禁用项、内嵌依赖、来源和版本范围。" => "Unresolved dependencies. Check disabled mods, bundled components, sources and version ranges.",
        "本轮是否复现了原来的故障？若遇到其他错误，请重试或结束排错。" => "Did the same issue occur? Retry or close the tool if a different problem occurred.",
        "先用全部模组复测，退出游戏后再反馈结果。" => "Start with all mods and report the result after exiting the game.",
        "本轮自动保留所选模组声明的必需依赖。" => "Required dependencies are included in this round.",
        "先检查已禁用的模组。联网时向 Modrinth 提交缺失依赖的父模组 SHA-1，并下载候选到缓存核对，确认后才修改实例。" => "Check disabled mods first. To identify missing dependencies, the launcher sends parent mod SHA-1 hashes to Modrinth and verifies cached downloads. Changes require your confirmation.",
        "创建独立测试实例，只复制游戏组件清单与已启用的模组。不会复制存档或个人配置，结束后保留副本。至少需要两个模组。" => "Create a separate instance with only the component list and active mods. Worlds and personal settings are excluded. The copy is kept after testing. Requires at least two mods.",
        "确认安装" => "Install",
        "确认启用" => "Enable",
        "已复现" => "Reproduced",
        "未复现" => "Not reproduced",
        "启动测试" => "Start test",
        "检查依赖" => "Check dependencies",
        "创建测试副本" => "Create test copy",
        "全量副本未复现，请检查原实例的配置、存档或间歇性问题。" => "The issue did not occur with all mods. Check original settings, worlds or intermittent failures.",
        "子集未能独立复现，可能存在组合冲突。请检查以下最后复现的模组。" => "The smaller sets did not reproduce the issue. Check this last failing set for interactions.",
        "以下模组单独启用时仍能复现，请核对版本或联系作者。" => "The issue persists with only this mod. Check its version or contact its author.",
        "依赖相互关联，无法再安全拆分。请检查以下模组组合。" => "Required dependencies prevent further splitting. Check these mods together.",
        "检查缺失依赖" => "Checking missing dependencies",
        "创建隔离副本" => "Creating test instance",
        "准备测试模组" => "Preparing test mods",
        "核对依赖发布" => "Verifying dependency releases",
        "复制测试模组" => "Copying test mods",
        "检查更新" => "Check",
        "停止检查" => "Stop",
        "选择更新版本" => "Select update",
        "模组、文件名或版本" => "Mod, file or version",
        "全选" => "Select all",
        "禁用" => "Disable",
        "全部更新" => "Update all",
        "锁定当前版本" => "Lock current version",
        "解除版本锁" => "Unlock version",
        "查看依赖与冲突" => "View dependencies and conflicts",
        "依赖与冲突" => "Dependencies and conflicts",
        "请先解除版本锁" => "Unlock this version first",
        "没有可识别的依赖声明。" => "No known dependencies declared.",
        "仅检查顶层模组声明。内嵌依赖和动态条件由加载器判断。" => {
            "Only top-level declarations are checked. Your loader resolves nested and conditional dependencies."
        }
        "删除模组" => "Remove mod",
        "更新模组" => "Update mod",
        "本地模组" => "Local mod",
        "启用模组" => "Enable mod",
        "禁用模组" => "Disable mod",
        "打开 mods 目录" => "Open mods folder",
        "跳过锁定项，未登记的模组按 SHA-1 在 Modrinth 上识别" => {
            "Skip locked mods. Use SHA-1 to identify local files on Modrinth."
        }
        "更新整个实例的兼容模组，跳过版本锁并保留启用状态" => {
            "Update compatible mods, skipping locked files and keeping enabled states."
        }
        "文件差异" => "File changes",
        "游戏" => "Game",
        "内存与 JVM" => "Memory & JVM",
        "下载" => "Downloads",
        "关于" => "About",
        "Java 运行环境" => "Java runtime",
        "全局设置" => "Global settings",
        "实例设置" => "Instance settings",
        "实例目录" => "Instance folder",
        "游戏数据" => "Game data",
        "下载并发数" => "Parallel downloads",
        "下载限速" => "Download speed limit",
        "所有任务共享上限，0 表示不限速。" => "Shared by all tasks. 0 means unlimited.",
        "不限速" => "Unlimited",
        "恢复不限速" => "Remove speed limit",
        "拖动或点击数值输入，单位为 KiB/s" => "Drag or click to enter a limit in KiB/s",
        "立即生效，设为 1 路可关闭并行下载。" => {
            "Applies immediately. Set to 1 to turn off parallel downloads."
        }
        " 路" => " at once",
        "拖动或点击数字输入，分段下载也计入并发上限" => {
            "Drag or edit the number. Each parallel segment counts toward the limit."
        }
        "CurseForge · 文件下载与补齐" => "CurseForge · Missing downloads",
        "用于 CurseForge 整合包、单独安装的资源和 FTB 引用的文件。" => {
            "Applies to CurseForge packs, individual resources and FTB dependencies."
        }
        "在 Modrinth 查找同一文件" => "Look for matching files on Modrinth",
        "分流大文件并补齐缺件，仅发送 SHA-1。" => {
            "Fetch large or missing files. Only SHA-1 hashes are sent."
        }
        "自动识别本地文件" => "Detect local files",
        "仅在等待补齐时检查下载目录。关闭后仍可拖入文件。" => {
            "Checks Downloads only while waiting for files. Drag and drop works either way."
        }
        "选择目录" => "Choose folder",
        "下载目录" => "Download folder",
        "选择下载目录" => "Choose download folder",
        "恢复系统下载目录" => "Use system Downloads folder",
        "收起提示" => "Dismiss",
        "游戏下载" => "Minecraft",
        "FTB 官方" => "FTB",
        "正在同步，请稍候" => "Syncing…",
        "返回上一页  Esc" => "Back  Esc",
        "账号中心" => "Accounts",
        "最小化" => "Minimize",
        "还原" => "Restore",
        "最大化" => "Maximize",
        "关闭" => "Close",
        "实例库" => "Library",
        "个性化" => "Personalize",
        "实例管理" => "Manage instance",
        "选择左侧实例" => "Select an instance from the list",
        "清除筛选" => "Clear filters",
        "日志目录" => "Log folder",
        "此实例尚未安装模组" => "No mods installed for this instance",
        "刷新本地模组" => "Refresh local mods",
        "正在读取模组…" => "Reading mods…",
        "添加实例" => "Add new",
        "正在取消" => "Cancelling",
        "取消当前任务" => "Cancel task",
        "清空" => "Clear",
        "返回游戏版本列表" => "Back to versions",
        "请在左侧选择游戏版本" => "Choose a game version on the left",
        // 实例库与游戏版本
        "正式版" => "Release",
        "快照版" => "Snapshot",
        "原版" => "Vanilla",
        "Minecraft Java 版" => "Minecraft: Java Edition",
        "导入实例" => "Import",
        "选择 .zip、.mrpack 或 MMC 实例配置，也可直接拖入实例目录" => {
            "Select a .zip, .mrpack or MMC configuration, or drop an instance folder here."
        }
        "官方源" => "Official",
        "下载源" => "Download source",
        "BMCLAPI 优先，失败回退官方" => "BMCLAPI with official fallback",
        "按类别选源" => "By file type",
        "测速并自动选源" => "Benchmark and select sources",
        "比较四类文件的实际下载速度" => "Compare download speeds for four file types",
        "当前下载源" => "Current download source",
        "版本清单" => "Version lists",
        "客户端文件" => "Client files",
        "Maven 依赖" => "Maven libraries",
        "音效、贴图等资源" => "Game assets",
        "校验与下载" => "Verify and download",
        "游戏文件按网络调整，上限立即生效。" => "Game downloads adapt to the connection within this limit.",
        "暂缓请求" => "Cooling down",
        "手动测速" => "Benchmark",
        "近期下载速度" => "Recent download speed",
        "下载源限流，请稍后重试" => "Download source rate limited. Retry in",
        "仅使用官方源" => "Official only",
        "刷新版本" => "Refresh versions",
        "搜索游戏版本" => "Search versions",
        "正在获取版本列表…" => "Loading versions…",
        "暂无可用版本" => "No versions available",
        "没有匹配的版本" => "No matching versions",
        "游戏版本" => "Game version",
        "发布日期" => "Release date",
        "最新" => "Latest",
        "选择版本" => "Select",
        "启动游戏" => "Play",
        // 唤醒与启动是两个独立操作，主按钮和菜单使用同一组短文案。
        "休眠实例" => "Hibernate instance",
        "仅唤醒" => "Wake only",
        "唤醒并启动" => "Wake & play",
        "唤醒并启动  Enter" => "Wake & play  Enter",
        "已休眠" => "Hibernating",
        "已节省" => "Saved",
        "压缩前" => "Original size",
        "压缩后" => "Compressed size",
        "模组管理" => "Mods",
        "实时日志" => "Live log",
        "打开游戏目录" => "Open game folder",
        "重命名" => "Rename",
        "校验并修复" => "Verify and repair",
        "导出整合包" => "Export pack",
        "删除实例" => "Delete instance",
        "自选文件和文件夹，存档与设置默认不勾选。" => {
            "Choose files and folders. Saves and settings are excluded by default."
        }
        "实例或相关任务正在使用中" => "Instance is busy",
        "排序" => "Sort",
        "默认顺序" => "Default",
        "名称" => "Name",
        "游戏时长" => "Playtime",
        "运行中优先" => "Running first",
        "刷新实例  F5" => "Refresh instances  F5",
        "搜索实例、版本" => "Search instances",
        "所有实例的游戏总时长" => "Total playtime across all instances",
        "暂无实例" => "No instances",
        "没有匹配的实例" => "No matching instances",
        "创建第一个实例" => "Create your first instance",
        "游戏目录" => "Game folder",
        "请先关闭正在运行的实例" => "Close the running instance first",
        "更多实例操作" => "More actions",
        "重命名  F2" => "Rename  F2",
        "查看实时日志" => "View live log",
        "离线启动" => "Play offline",
        "启动游戏  Enter" => "Play  Enter",
        "运行配置" => "Launch settings",
        "指定路径" => "Custom path",
        "自动选择" => "Auto",
        "自动分配" => "Auto",
        "检查配置" => "Check settings",
        "检测中…" => "Checking…",
        "启动时检测" => "On launch",
        "待选择" => "Select",
        "内存分配" => "Memory",
        "游戏窗口" => "Game window",
        "选择 Java" => "Select Java",
        "快捷目录" => "Folders",
        "存档" => "Saves",
        "资源包" => "Resources",
        "截图" => "Screenshots",
        "日志" => "Logs",
        "更换实例图标" => "Change instance icon",
        "选择实例图标" => "Choose instance icon",
        "恢复默认图标" => "Restore default icon",
        "更换实例封面" => "Change cover",
        "选择实例封面" => "Choose cover",
        "恢复自动封面" => "Use default cover",
        "重新读取封面" => "Reload cover",
        "图片" => "Images",
        "停止游戏" => "Stop",
        "强制结束" => "Force quit",
        "重试停止" => "Retry stop",
        "退出处理中" => "Finishing",
        "游戏运行中" => "Running",
        "正在停止…" => "Stopping…",
        "等待退出" => "Waiting for exit",
        "等待 Java…" => "Waiting for Java…",
        "校验" => "Verify",
        "校验文件…" => "Verifying…",
        "正在启动…" => "Starting…",
        // 确认、安装与日志
        "操作提示" => "Notice",
        "确定" => "OK",
        "强制结束游戏？" => "Force quit the game?",
        "游戏可能还在保存世界。强制结束会丢失未保存的进度，也可能损坏存档。" => {
            "Minecraft may still be saving your world. Forcing it to quit can lose progress or corrupt your save."
        }
        "继续等待" => "Keep waiting",
        "松开以试穿 PNG 皮肤" => "Drop a PNG to preview the skin",
        "松开以预览整合包" => "Drop to preview the modpack",
        "重命名实例" => "Rename instance",
        "取消" => "Cancel",
        "下载并预览" => "Download and preview",
        "同时安装此模组所需的依赖。" => {
            "Required dependencies will also be installed."
        }
        "光影需在游戏中通过兼容的渲染模组启用。" => {
            "Enable shaders in the game with a compatible rendering mod."
        }
        "首次启动时下载所需的原版游戏文件。" => {
            "Game files will download on first launch."
        }
        "首次启动时下载原版游戏文件并安装加载器。" => {
            "Game files and the loader will install on first launch."
        }
        "模组和加载器可以运行第三方代码，请确认来源可信。" => {
            "Mods and loaders run third-party code. Only install them from trusted sources."
        }
        "导入为新实例" => "Import as new",
        "安装为新实例" => "Install as new",
        "安装" => "Install",
        "补齐缺失文件" => "Missing files",
        "取消安装" => "Cancel installation",
        "打开下一组未匹配的下载页，每次最多五个" => {
            "Open the next group of up to five download pages"
        }
        "点击文件前往 CurseForge 下载，全部匹配后自动继续。" => {
            "Click a file to download it from CurseForge. Setup resumes when all files match."
        }
        "拖入文件或点击选择" => "Drop files or click to select",
        "临时添加下载目录" => "Add a download folder for this task",
        "获取可选文件" => "Load optional files",
        "取消全选" => "Deselect all",
        "全选可用文件" => "Select all available files",
        "重试" => "Retry",
        "移到回收站" => "Move to trash",
        "存档、模组和配置将随整个实例移到系统回收站。其他实例和共享游戏文件不受影响。" => {
            "The entire instance, including worlds, mods and settings, will move to the trash. Other instances and shared files are unaffected."
        }
        "正在重试…" => "Retrying…",
        "已结束" => "Finished",
        "未启动" => "Not started",
        "取消退出后命令" => "Cancel exit command",
        "取消启动" => "Cancel launch",
        "筛选日志" => "Filter log",
        "继续显示" => "Resume",
        "暂停显示" => "Pause",
        "清空内存日志" => "Clear live log",
        "警告和错误" => "Warnings and errors",
        "仅显示警告和错误" => "Show only warnings and errors",
        "复制筛选结果" => "Copy filtered log",
        "暂无输出" => "No output yet",
        "启动游戏后，输出会显示在这里" => "Start the game to see output here",
        "没有匹配的日志" => "No matching entries",
        "返回加载器列表" => "Back to loaders",
        "创建实例" => "Create",
        "不安装模组加载器" => "No mod loader",
        "纯原版" => "Vanilla",
        "安装原版" => "Install vanilla",
        "正在移除 Java，请稍后再试" => "Removing Java. Try again later.",
        "推荐" => "Recommended",
        "预览版" => "Preview",
        "获取失败" => "Load failed",
        "暂无兼容版本" => "No compatible versions",
        "正在移除 Java" => "Removing Java",
        "选择加载器版本" => "Select loader version",
        "仅预览版" => "Preview only",
        "预览" => "Preview",
        "指定" => "Select",
        "选择模组加载器" => "Choose a mod loader",
        "浏览兼容模组" => "Browse mods",
        "返回实例库" => "Back to library",
        "更换加载器" => "Change loader",
        "已安装" => "Installed",
        // 便携目录与游戏偏好
        "导入设置" => "Import settings",
        "导出设置" => "Export settings",
        "便携目录检查" => "Portable folder check",
        "检查便携目录" => "Check portable folder",
        "预览差异后再导入" => "Review changes before importing",
        "语言、窗口、控制台、时长显示、内存和下载偏好" => {
            "Language, window, console, playtime, memory and download preferences"
        }
        "检查目录、实例和依赖路径" => "Check folders, instances and dependencies",
        "正在检查便携目录…" => "Checking portable folder…",
        "当前值" => "Current",
        "导入值" => "Imported",
        "确认导入" => "Import",
        "设置相同，无需导入" => "No changes to import",
        "正在等待选择文件…" => "Waiting for file selection…",
        "开启" => "On",
        "已开启" => "On",
        "已关闭" => "Off",
        "镜像下载" => "Use mirror",
        "常规" => "General",
        "微调" => "Tweaks",
        "自定义命令" => "Commands",
        "环境变量" => "Environment",
        "跟随全局" => "Use global",
        "直接修改任意一项，即可单独设置此实例" => {
            "Edit a field to override it for this instance"
        }
        "独立设置" => "Custom",
        "恢复此实例的游戏设置" => "Reset game settings",
        "全部游戏设置恢复跟随全局" => "Use global game settings",
        "仅清除此实例在四个游戏页签的独立设置，包括自定义命令和环境变量。保留游戏时长、Java 和 JVM 设置。" => {
            "Resets game preferences, commands and environment variables for this instance. Keeps playtime, Java and JVM settings."
        }
        "窗口大小" => "Window size",
        "宽度（像素）" => "Width (px)",
        "高度（像素）" => "Height (px)",
        "启动时最大化游戏窗口" => "Maximize on launch",
        "macOS 不支持自动最大化" => "Unavailable on macOS",
        "需要 X11 或 XWayland" => "Requires X11 or XWayland",
        "还原后使用上方窗口大小" => "Restores to the size above",
        "游戏窗口出现时隐藏启动器" => "Hide launcher when the game opens",
        "游戏结束后恢复启动器" => "Show launcher again when the game exits",
        "游戏关闭时退出启动器" => "Quit launcher when the game closes",
        "最后一个游戏正常结束并完成退出后命令后自动退出，崩溃时保留诊断" => {
            "Quit after the last normal exit and post-exit commands. Stay open after a crash."
        }
        "控制台" => "Console",
        "游戏启动时显示控制台" => "Show console on launch",
        "自动打开该实例的实时日志" => "Open the live log for this instance",
        "游戏崩溃时显示控制台" => "Show console on crash",
        "崩溃时优先保留诊断日志" => "Keep diagnostic logs visible after a crash",
        "游戏退出时隐藏控制台" => "Hide console on exit",
        "只关闭对应实例的日志窗口" => "Only closes the log for this instance",
        "显示此实例的游戏时长" => "Show playtime for this instance",
        "显示单个实例的游戏时长" => "Show playtime per instance",
        "记录此实例的游戏时长" => "Track playtime for this instance",
        "记录每个实例的游戏时长" => "Track playtime per instance",
        "关闭后保留已有记录，下次启动起生效" => {
            "Applies on next launch. Existing records are kept."
        }
        "显示所有实例的总时长" => "Show total playtime",
        "选中此实例时，显示整个实例库的总时长" => {
            "Show library playtime when this instance is selected"
        }
        "包含实例库中的所有实例" => "Includes all instances in the library",
        "始终以小时为单位显示" => "Always show hours",
        "小时数保留两位小数" => "Round to two decimal places",
        "旧版服务" => "Legacy services",
        "模拟旧版在线服务" => "Emulate legacy online services",
        "只应用于使用早期在线服务的客户端" => "Only applies to older clients",
        "实验性" => "Experimental",
        "首次使用会下载 LegacyFix，用于旧版皮肤、披风和服务器登录。" => {
            "Downloads LegacyFix on first use for legacy skins, capes and server login."
        }
        "本地库" => "Native libraries",
        "路径留空时优先查找系统库，找不到时使用游戏附带的库" => {
            "Leave blank to try system libraries first, then the bundled library."
        }
        "关闭时使用游戏附带的库" => "Use the bundled library when disabled",
        "选择本地库" => "Choose library",
        "动态库" => "Dynamic libraries",
        "所有文件" => "All files",
        "此实例不执行该命令" => "Skip for this instance",
        "填写程序路径和参数，含空格的路径用引号括起" => {
            "Enter the program and arguments. Quote paths that contain spaces."
        }
        "加载前命令" => "Before loading",
        "读取实例元数据之前运行" => "Runs before reading instance metadata",
        "启动前命令" => "Before launch",
        "Java 和游戏文件就绪后运行" => "Runs when Java and game files are ready",
        "包装器命令" => "Wrapper",
        "无法运行包装器，请检查「实例设置 → 游戏 → 自定义命令 → 包装器命令」。" => {
            "Cannot run the wrapper. Check Instance settings → Game → Custom commands → Wrapper."
        }
        "无法运行包装器，请检查「全局设置 → 游戏 → 自定义命令 → 包装器命令」。" => {
            "Cannot run the wrapper. Check Global settings → Game → Custom commands → Wrapper."
        }
        "程序及参数后自动追加 Java 路径和游戏参数" => {
            "Appends the Java path and game arguments automatically"
        }
        "退出后命令" => "After exit",
        "游戏正常退出或崩溃后运行" => "Runs on exit or crash",
        "命令变量" => "Command variables",
        "点击变量名复制" => "Click a variable to copy",
        "实例名称" => "Instance name",
        "实例目录名" => "Instance folder name",
        "实例绝对路径" => "Instance path",
        "游戏绝对路径" => "Game path",
        "Java 程序路径" => "Java executable",
        "已脱敏的启动参数" => "Redacted arguments",
        "复制为独立命令参数" => "Copy as a separate argument",
        "加载前仅提供已设的 JVM 参数，Java 路径尚未确定。包装器在游戏目录运行。" => {
            "Before loading, only custom JVM arguments are available. The wrapper runs in the game folder."
        }
        "其余命令的工作目录" => "Working folder for other commands",
        "自定义变量" => "Custom variables",
        "停用继承的变量仅对此实例生效" => {
            "Inherited variables are disabled for this instance only"
        }
        "仅传给游戏与自定义命令，不修改系统环境" => {
            "Only affects the game and custom commands"
        }
        "变量名" => "Variable",
        "值" => "Value",
        "停用变量" => "Disable variable",
        "启用变量" => "Enable variable",
        "添加变量" => "Add variable",
        "输入变量值" => "Enter value",
        "变量值保存在本机配置文件中，请勿填写密码或访问令牌。" => {
            "Values are stored locally. Do not enter passwords or access tokens."
        }
        // Java 与内存
        "全局" => "Global",
        "输入 MiB" => "Enter MiB",
        "自动" => "Auto",
        "留空由 JVM 自动分配" => "Leave blank to let the JVM decide",
        "由 JVM 自动分配内存" => "Let the JVM allocate memory",
        "切换为独立设置后可调整内存" => "Select Custom to change memory",
        "所设内存已达到或超过物理内存，请为系统和其他程序预留空间。" => {
            "This value reaches or exceeds physical RAM. Leave memory for the system and other applications."
        }
        "JVM 参数" => "JVM arguments",
        "全局未添加参数" => "No global arguments",
        "用空格或换行分隔参数，例如 -XX:+UseG1GC" => {
            "Separate arguments with spaces or new lines, e.g. -XX:+UseG1GC"
        }
        "含空格的值用引号括起" => "Quote values containing spaces",
        "首次启动时自动检测推荐的 Java 版本" => {
            "The recommended Java version will be detected on first launch"
        }
        "无法确认此实例推荐的 Java 版本" => "Cannot determine the recommended Java version",
        "修复后重新检查" => "Check again after repair",
        "选择要安装的 Java 小版本" => "Choose a Java build",
        "取消本次操作" => "Cancel",
        "返回本机 Java" => "Back to local Java",
        "刷新可下载的版本" => "Refresh available builds",
        "下载 Java" => "Get Java",
        "选择并安装 Java 版本" => "Choose and install Java",
        "请先等待当前 Java 任务结束" => "Wait for the current Java task to finish",
        "重新查找本机 Java" => "Scan for Java",
        "指定本机 Java 路径" => "Set Java path",
        "本机 Java" => "Local Java",
        "输入 Java 目录或程序路径，按回车确认" => {
            "Enter a Java folder or executable path and press Enter"
        }
        "选择 Java 可执行文件" => "Select Java executable",
        "取消 Java 下载" => "Cancel Java download",
        "自动匹配" => "Auto",
        "正在检查全局配置…" => "Checking global settings…",
        "全局路径不可用，启动时自动匹配" => {
            "Global path unavailable. Java will be selected on launch."
        }
        "依次尝试推荐版、最接近的更高版、最接近的更低版" => {
            "Recommended first, then next higher, then next lower"
        }
        "正在检查已选 Java…" => "Checking selected Java…",
        "已选 Java 不可用" => "Selected Java unavailable",
        "游戏、启动或安装任务正在使用 Java" => "Java is in use",
        "请等待 Java 安装完成" => "Wait for Java installation to finish",
        "未找到可用的 Java 运行环境" => "No usable Java runtimes found",
        "筛选小版本或构建号" => "Filter by version or build",
        "正在获取可用版本…" => "Loading available builds…",
        "官方暂未提供适合本机的 Java 运行环境" => {
            "No official Java runtime available for this system"
        }
        "没有匹配的小版本" => "No matching builds",
        "正在移到回收站" => "Moving to trash",
        "需要 Java 8 或更高版本" => "Requires Java 8 or later",
        "处理器架构不匹配" => "Incompatible processor architecture",
        "启动器目录" => "Launcher folder",
        "选用时检查此便携运行环境" => "Check this portable runtime when selected",
        "便携 Java 的实际主版本与列表不符，请重新查找。" => {
            "The portable Java runtime's major version differs from the listing. Scan again."
        }
        "正在移到回收站…" => "Moving to trash…",
        // 账号与登录
        "我的实例" => "Instances",
        "总时长" => "Total",
        "账号中心与角色衣柜" => "Accounts and wardrobe",
        "登录微软" => "Sign in with Microsoft",
        "返回启动器" => "Back to launcher",
        "重试自动登录" => "Retry sign-in",
        "未能保存微软登录。请启用并解锁系统密钥环，然后在账号中心刷新资料，否则重启后可能需要重新登录。" => "Microsoft sign-in could not be saved. Enable and unlock your system keyring, then refresh your account. Otherwise you may need to sign in again after restarting.",
        "验证微软账号" => "Verify account",
        "添加账号" => "Add account",
        "登录游戏" => "Sign in",
        "微软账号" => "Microsoft",
        "离线角色" => "Offline",
        "可用于单人游戏和支持离线登录的服务器。" => {
            "For singleplayer and offline-mode servers."
        }
        "正在验证游戏许可…" => "Checking license…",
        "设备码已复制，请在微软验证页粘贴。" => {
            "Code copied. Paste it on the Microsoft page."
        }
        "请点击设备码重试复制，或手动输入。" => {
            "Click the code to copy or enter it manually."
        }
        "请在浏览器中登录，授权后会自动继续。" => {
            "Sign in through your browser to continue."
        }
        "正在获取设备代码…" => "Getting device code…",
        "正在打开微软登录页…" => "Opening Microsoft sign-in…",
        "请使用拥有 Minecraft Java 版的账号。" => {
            "Use an account that owns Minecraft: Java Edition."
        }
        "玩家名，3–16 位字母、数字或下划线" => {
            "Name: 3–16 letters, digits or underscores"
        }
        "使用此角色" => "Use profile",
        "复制设备代码" => "Copy code",
        "打开浏览器" => "Open browser",
        "取消验证" => "Cancel",
        "在浏览器中登录" => "Sign in with browser",
        "改用设备码登录" => "Use a device code instead",
        "使用设备码登录" => "Use a device code",
        "在其他设备上验证" => "Verify on another device",
        "示例皮肤" => "Sample skin",
        "试穿皮肤" => "Preview skin",
        "PNG 皮肤" => "PNG skins",
        "我的账号" => "Accounts",
        "角色资料" => "Profile",
        "从本机移除此账号" => "Remove account from this device",
        "刷新资料  F5" => "Refresh profile  F5",
        "授权账号" => "Authorize account",
        "此账号没有可用的微软授权。" => "No valid Microsoft authorization is available for this account.",
        "Java 版许可已验证" => "Java Edition verified",
        "更改玩家名" => "Rename",
        "请刷新改名资格" => "Refresh profile",
        "暂不可改名" => "Name change unavailable",
        "角色衣柜" => "Wardrobe",
        "恢复正版默认皮肤" => "Reset to default skin",
        "皮肤" => "Skins",
        "披风" => "Capes",
        "登录微软账号后可查看披风" => "Sign in with Microsoft to see capes",
        "正在读取披风…" => "Loading capes…",
        "请刷新角色资料" => "Refresh profile",
        "此角色还没有披风" => "No capes yet",
        "穿戴披风" => "Wear cape",
        "隐藏披风" => "Hide cape",
        "经典" => "Classic",
        "纤细" => "Slim",
        "四像素手臂" => "4 px arms",
        "三像素手臂" => "3 px arms",
        "用当前手臂模型更新收藏" => "Save this arm model to favorites",
        "取消收藏" => "Unfavorite",
        "收藏到本机" => "Favorite locally",
        "本机衣柜读取失败，原文件已保留" => {
            "Cannot read wardrobe. Original file preserved."
        }
        "离线角色仅可试穿和收藏" => "Offline: preview and favorites only",
        "穿戴皮肤" => "Wear skin",
        "将当前皮肤和模型上传到所选正版账号" => {
            "Upload this skin and model to your selected account"
        }
        "无披风" => "No cape",
        "导入皮肤" => "Import",
        "选择或拖入 PNG 皮肤试穿" => "Select or drop a PNG skin to try it on",
        "披风图片加载失败，请刷新角色资料" => {
            "Could not load cape. Refresh profile to retry."
        }
        "当前穿戴" => "Equipped",
        "站立" => "Stand",
        "行走" => "Walk",
        "跑步" => "Run",
        "继续动作" => "Resume animation",
        "暂停动作" => "Pause animation",
        "查看正面或背面" => "View front or back",
        "复位视角 · 拖动旋转，滚轮缩放，右键平移" => {
            "Reset view · Drag to rotate, scroll to zoom, right-drag to pan"
        }
        "切换山谷或纯色背景" => "Toggle background",
        "从本机移除账号" => "Remove local account",
        "移除" => "Remove",
        "恢复默认皮肤" => "Reset skin",
        "恢复默认" => "Reset",
        "返回" => "Back",
        "更改 Java 版玩家名" => "Change Java Edition name",
        "3–16 位英文字母、数字或下划线" => "3–16 letters, numbers or underscores",
        "正在检查玩家名…" => "Checking name…",
        "请输入不同的玩家名。" => "Enter a different name.",
        "请检查长度和字符。" => "Check length and characters.",
        "确认改名" => "Confirm",
        "检查可用性" => "Check availability",
        // 实例设置和关于
        "Minecraft 日志" => "Game log",
        "版本" => "Version",
        "光影包" => "Shaders",
        "备注" => "Notes",
        "世界" => "Worlds",
        "服务器" => "Servers",
        "设置" => "Settings",
        "其他日志" => "Other logs",
        "查看本地文件" => "View local files",
        "从 Modrinth 直接下载并安装" => "Install from Modrinth",
        "从 CurseForge 直接下载并安装" => "Install from CurseForge",
        "下载模组" => "Get mods",
        "浏览可下载的项目" => "Browse downloads",
        "返回关于" => "Back to About",
        "查看发布版本" => "View releases",
        "验证更新包" => "Verify update",
        "此构建未配置发布公钥，无法验证签名。" => {
            "No release key configured in this build. Signature verification unavailable."
        }
        "等待选择或验证文件…" => "Waiting for file or verifying…",
        "验证 Ed25519 签名与 SHA-256" => "Verify Ed25519 and SHA-256",
        "签名与 SHA-256 校验通过" => "Signature and SHA-256 verified",
        "将 SHA256SUMS 和 SHA256SUMS.sig 放在发布包旁，再选择发布包。" => {
            "Place SHA256SUMS and SHA256SUMS.sig beside the package before selecting it."
        }
        "选择 KoLauncher 发布包" => "Choose a KoLauncher release package",
        "启动器崩溃报告" => "Launcher crash reports",
        "仅保存在本机 · data/launcher-crashes" => "Stored locally · data/launcher-crashes",
        "暂无启动器崩溃报告。" => "No launcher crash reports.",
        "隐私说明" => "Privacy",
        "本机数据、联网服务和信息分享" => "Local data, network services and sharing",
        "项目许可" => "Project license",
        "AGPL-3.0-only · 品牌与原创素材授权" => "AGPL-3.0-only · Branding and original artwork",
        "查看 AGPLv3 英文全文" => "Read the full GNU AGPL v3",
        "第三方许可" => "Third-party licenses",
        "开源依赖与资源来源" => "Open-source libraries and assets",
        // 浏览项目与管理本地文件
        "热门推荐" => "Popular",
        "最多下载" => "Downloads",
        "最近更新" => "Updated",
        "最新发布" => "Newest",
        "相关性" => "Relevance",
        "最多关注" => "Followers",
        "最新创建" => "Newest",
        "最受欢迎" => "Popular",
        "名称 A–Z" => "Name A–Z",
        "排序方式" => "Sort by",
        "拖动调整版本栏宽度，双击恢复自动布局" => {
            "Drag to resize, double-click to reset"
        }
        "返回项目列表" => "Back to projects",
        "打开项目主页" => "Project website",
        "展开版本列表" => "Show versions",
        "收起版本列表，展开介绍" => "Show description",
        "筛选版本" => "Filter versions",
        "筛选版本或加载器" => "Version or loader",
        "模组" => "Mods",
        "整合包" => "Modpacks",
        "在官网查看当前筛选结果" => "Open results on website",
        "刷新列表" => "Refresh",
        "正在核对版本…" => "Checking versions…",
        "正在获取目录…" => "Loading projects…",
        "没有匹配的结果" => "No matches",
        "指定此版本加入待安装列表" => "Queue this version",
        "选择最新兼容正式版 · Shift 连选 · Ctrl+A 全选本页" => {
            "Queue latest compatible release · Shift for range · Ctrl+A for this page"
        }
        "查看版本详情" => "Version details",
        "上一页 · Page Up" => "Previous · Page Up",
        "下一页 · Page Down" => "Next · Page Down",
        "选择 .zip、.mrpack、instance.cfg 或 mmc-pack.json" => {
            "Choose .zip, .mrpack, instance.cfg or mmc-pack.json"
        }
        "整合包与实例配置" => "Modpacks and instance settings",
        "搜索" => "Search",
        "安装加载器" => "Install loader",
        "使用系统" => "Use system",
        "库路径" => "Library path",
        "实例组件" => "Components",
        "已安装组件" => "Installed components",
        "立即准备游戏文件与加载器" => "Prepare game files and loader now",
        "校验并修复游戏文件与加载器" => "Verify and repair game files and loader",
        "重新读取组件清单" => "Refresh components",
        "打开实例组件目录" => "Open components folder",
        "查看切换前的组件清单备份" => "View previous component manifest",
        "模组加载器" => "Mod loader",
        "未安装" => "Not installed",
        "首次启动时确认" => "On first launch",
        "更换 Minecraft 版本" => "Change Minecraft version",
        "选择加载器与构建版本" => "Choose loader and build",
        "推荐运行环境" => "Recommended runtime",
        "管理此实例的 Java" => "Manage Java for this instance",
        "首次启动时自动下载游戏文件并准备加载器" => {
            "Game files and loader will be prepared on first launch"
        }
        "搜索文件或组件" => "Find file or component",
        "没有匹配的依赖库" => "No matching libraries",
        "文件缺失" => "Missing",
        "选择日志文件" => "Choose log",
        "读取日志目录…" => "Reading logs…",
        "暂无日志文件" => "No logs",
        "打开所选日志的目录" => "Open log folder",
        "刷新日志文件" => "Refresh logs",
        "搜索当前日志" => "Search log",
        "仅查看警告和错误" => "Only warnings and errors",
        "复制筛选后的日志" => "Copy filtered log",
        "正在读取…" => "Reading…",
        "此实例还没有游戏日志或崩溃报告" => {
            "No logs or crash reports for this instance"
        }
        "暂无可预览的内容" => "Nothing to preview",
        "纯文本" => "Plain text",
        "复制全部备注" => "Copy all notes",
        "从文件重新读取" => "Reload from file",
        "记录这个实例的安装说明、联机约定或待办事项…" => {
            "Write installation notes, multiplayer rules or tasks…"
        }
        "材质包" => "Textures",
        "没有匹配的文件" => "No matching files",
        "重新扫描" => "Rescan",
        "导入压缩包" => "Import archive",
        "选择光影加载器配置" => "Select shader loader settings",
        "未检测到加载器" => "No loader found",
        "安装 Iris、Oculus 或 OptiFine 并启动一次游戏后，可在此切换光影包。" => {
            "Install Iris, Oculus or OptiFine and run the game once to manage shaders here."
        }
        "请先退出游戏" => "Close the game first",
        "停用" => "Disable",
        "当前没有可用配置" => "No configuration available",
        "启用" => "Enable",
        "提高优先级" => "Raise priority",
        "降低优先级" => "Lower priority",
        "查看包目录" => "Open pack folder",
        "另存压缩包" => "Save archive as",
        "请先在对应配置中停用" => "Disable in settings first",
        "返回截图列表  Esc" => "Back to screenshots  Esc",
        "使用系统应用打开" => "Open with system app",
        "复制原图" => "Copy image",
        "另存图片" => "Save image as",
        "上一张" => "Previous",
        "下一张" => "Next",
        "另存为" => "Save as",
        "该文件夹及其所有内容都将一起移动。" => {
            "This folder and all its contents will be moved."
        }
        // 筛选词与安装
        "冒险" => "Adventure",
        "挑战" => "Challenging",
        "战斗" => "Combat",
        "大杂烩" => "Kitchen sink",
        "轻量" => "Lightweight",
        "魔法" => "Magic",
        "多人游戏" => "Multiplayer",
        "性能优化" => "Optimization",
        "任务" => "Quests",
        "科技" => "Tech",
        "冒险与角色扮演" => "Adventure & RPG",
        "战斗与 PvP" => "Combat & PvP",
        "专家" => "Expert",
        "探索" => "Exploration",
        "超大型" => "Extra large",
        "极限生存" => "Hardcore",
        "恐怖" => "Horror",
        "地图驱动" => "Map based",
        "小游戏" => "Minigames",
        "科幻" => "Sci-fi",
        "空岛" => "Skyblock",
        "小型与轻量" => "Small & light",
        "原版增强" => "Vanilla+",
        "AI 生成内容" => "AI content",
        "生成式 AI 功能" => "Generative AI",
        "广告" => "Ads",
        "光敏刺激" => "Epilepsy triggers",
        "外部系统交互" => "System access",
        "遥测" => "Telemetry",
        "付费功能" => "Paid features",
        "已归档" => "Archived",
        "显示全部版本" => "Show all versions",
        "全部版本" => "All versions",
        "搜索要包含的模组、资源包或光影" => {
            "Find mods, resources or shaders to include"
        }
        "没有匹配的内容" => "No matches",
        "运行环境与许可" => "Environment and license",
        "客户端" => "Client",
        "服务端" => "Server",
        "仅开源" => "Open source",
        "排除以下内容" => "Exclude",
        "包含内容" => "Include",
        "分类" => "Category",
        "全部分类" => "Categories",
        "全部加载器" => "Loaders",
        "更多" => "More",
        "更多筛选" => "More filters",
        "重置筛选和排序" => "Reset filters and sort order",
        "查看待安装列表" => "View queue",
        "可选" => "Optional",
        "获取失败，点击重试" => "Couldn't load. Retry",
        "从 OptiFine 官网下载并作为 Forge 模组安装" => "Download from OptiFine and install as a Forge mod",
        "显示官网标注的 Forge 版本，橙色表示与所选构建不同，可能不兼容。" => {
            "Orange means the Forge build listed by OptiFine differs from your selection and may be incompatible."
        }
        "最新兼容正式版" => "Latest release",
        "移出待安装列表" => "Remove from queue",
        "清空选择 · Esc" => "Clear selection · Esc",
        "请先唤醒目标实例。" => "Wake the target instance first.",
        "请等待当前实例的文件操作完成。" => {
            "Wait for file operations on this instance to finish."
        }
        "请先退出目标实例，再更新整合包。" => {
            "Close the game before updating the modpack."
        }
        "首次安装模组加载器需要修改实例组件，请先退出游戏。" => {
            "Close the game before installing a mod loader for the first time."
        }
        "按游戏版本安装所选光影包，需自行启用并配置光影加载器" => {
            "Install compatible shaders. Enable and configure the shader loader separately."
        }
        "按游戏版本安装所选资源包，保留当前启用顺序" => {
            "Install compatible packs without changing the current order"
        }
        "安装已选模组和必需依赖，未指定版本时使用最新兼容正式版" => {
            "Install selected mods and required dependencies. Defaults to the latest compatible release."
        }
        "一键安装" => "Install",
        "读取可导出文件" => "Reading files",
        "正在读取可导出文件" => "Reading files…",
        "读取失败，重新扫描" => "Scan failed. Try again.",
        "整合包版本号" => "Pack version",
        "必填" => "Required",
        "作者" => "Author",
        "选填" => "Optional",
        "仅向 Modrinth 发送已选模组和资源的文件摘要，未匹配的文件随包附带。" => {
            "Only selected file hashes are sent to Modrinth. Unmatched files are bundled."
        }
        "未匹配到 CurseForge 安装记录的已选文件会随包附带。" => {
            "Files without matching CurseForge records are bundled."
        }
        "分享前请核对分发许可和所选文件中的个人信息。" => {
            "Check redistribution rights and private data before sharing."
        }
        "选择保存位置" => "Choose destination",
        "请等待实例空闲。" => "Wait for the instance to become idle.",
        "请先完成文件扫描。" => "Wait for the scan to finish.",
        _ => source,
    }
}
