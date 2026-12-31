//! 服务端工作区的页签和规则物件。只绘制透明图案，交互、选中状态和背景交给外层。
use super::*;
mod commands;
mod mobs;
mod player;
mod world;
use std::sync::{Arc, OnceLock};

// 画布宽高和每一行的字节数都由类型约束，增减像素时编译器会直接指出不等宽的行。
const SIDE: usize = 24;
type Sprite = [&'static [u8; SIDE]; SIDE];

// 配置：银蓝开口扳手斜压在黄铜齿轮上，钳口与轮轴留空。
const WRENCH: Sprite = [
    b"..........#######.......",
    b".........#IWWII#........",
    b"........#IWSss#.........",
    b".......#IWSsB#.....##...",
    b".......#WSsBb#....#I#...",
    b".......#ISsBB#...#IS#...",
    b".......#ISssBb###ISs#...",
    b".......#SSssSSIIISsB#...",
    // 钳口底部的镜面反光折向握柄。
    b"......#ISssSSSSssB###...",
    b".....#IWSBsssBBb###yG#..",
    b"....#ISsBsBBBb#dGGyGg#..",
    b"...#ISsBsB#####ggGGg#...",
    b"..#ISsBsB#YYGx####gg#...",
    b".#IWSBsB#yYGx##..##GG##.",
    b"#IWSSsB#YyGgd#....#Gyg#.",
    b"#ISBBsB#yGGgd#....#GGd#.",
    // 握柄尾孔与齿轮的内缘分别收暗。
    b"#Ss##SB##gGgg##..##Gg##.",
    b"#Bs##sB#.#GyGg####yg#...",
    b"#BsSsBb#.#dGyGYYyyGg#...",
    b".#BBBB#.#yGGdgGGggGyg#..",
    b"..####..#Gg###Gg###Gd#..",
    b".........##..#Gg#..##...",
    b".............####.......",
    b"........................",
];

// 白名单：羊皮纸上下反向卷起，薄荷绿勾号越过纸张右缘。
const PASS: Sprite = [
    b"........................",
    b".....##############.....",
    b"....#fWWWWfffffCCcc#....",
    b"...#fCCCCCCCCCCcPppP#...",
    b"...#CcccPccccccpCxxp#...",
    b"...#cPPppppppppp###tt#..",
    b"...#cCccccccccccP#tAaM#.",
    b"...#CfCCCCCCCCCcPtAaMm#.",
    // 勾号内弯处只保留一格纸色，让小尺寸下的转折依然清楚。
    b"...#CfPpppPCCCCctAaMmT#.",
    b"...#CfCCCCCCCCCtaMMmT#..",
    b"...#CfCttCCCcctaMMmT#...",
    b"...#CCtAatCCCtaMMmT#....",
    b"...#CtaMMMtctaMMmT#.....",
    b"...#c#tMMMMaMMMmT##.....",
    b"...#cC#tMMMMMMmT#p#.....",
    b"...#ccP#tMMMMmT#Pp#.....",
    // 底部卷轴遮住纸尾，右端露出背光的卷芯。
    b"...#cCcc#tMMmT#cPp#.....",
    b"...#######tmm#ccPp#.....",
    b"..#fWWffff###Cc#Pp#.....",
    b".#fCCCCCCCCCCCc#pp#.....",
    b".#cPcccccccccPpCxd#.....",
    b".#PpgPPPPPPPPpgdg#......",
    b"..###############.......",
    b"........................",
];

// 管理员：三尖金冠的中峰最高，两侧冠尖向外展开。
const CROWN: Sprite = [
    b"........................",
    b"........................",
    b"...........##...........",
    b"..........#YY#..........",
    b".........#YWyG#.........",
    b".........#yYGg#.........",
    b"..##......#Gg#......##..",
    b".#WY#....#yYyG#....#yG#.",
    // 冠尖的光面沿斜边延伸，暗金棱线汇向中央镶座。
    b".#yYG#...#YyGG#...#YGg#.",
    b".#gGGg#.#YyGGGg#.#yGGd#.",
    b"..#YyGg#YyGGgGGg#yGGd#..",
    b"..#YGGggGGyYYyGggGGgd#..",
    b"..#yGggdGyYxxYygdgGgd#..",
    b"...#gyyYYyxOoxYyyyyg#...",
    b"...#YyyggxOWoRxggyyG#...",
    b"...#gdddxOoRoRrxdddg#...",
    // 红宝石的两个切面亮度不同，底沿用整条金边收束。
    b"...#GYygxooRRrrxGyyg#...",
    b"...#ygdggxRRroxGggdd#...",
    b"...#WYYyyYxrrxYyyGGg#...",
    b"...#yGGGgGgxxGGGGggd#...",
    b"....#ddgggggggggddd#....",
    b".....##############.....",
    b"........................",
    b"........................",
];

// 游戏规则：展开的紫皮书带黄铜包角，左右页沿书脊向内下沉。
const BOOK: Sprite = [
    b"........................",
    b"........................",
    b"....#####......#####....",
    b"...#Wffff##..##ffffC#...",
    b"..#WfCCCCff##ffCCCCCc#..",
    b".##fCCCCCCCxpCCCCCCCc##.",
    b"#yG#CCCvCCCxpCcccccc#Gg#",
    b"#lV#CCCVCCCxpCCCCCCC#Vv#",
    // 左页嵌入四角星芒，右页用浅色压纹给书签留出对比。
    b"#Vv#CCVlVCCxpCPPPPPc#Vv#",
    b"#Vv#CvLWLvCxpCcCCCCC#Vv#",
    b"#Vv#CCVlVCCxpCPPPPcc#Vv#",
    b"#Vv#CCCVCCCxpCcccCCC#Vv#",
    b"#Vv#CCCvCCCxpCcrrrcc#Vv#",
    b"#Vv#WffCCCCxpCxoRrxW#Vv#",
    b"#Vv#ccCffCCxpCxoRrxc#Vv#",
    b"#lV#PpcCCfCxpfxoRrxP#Vv#",
    // 露出层叠的纸边与紫色硬封皮，书签末端剪出燕尾。
    b"#yG##pPccCfppcxoRrx##Gg#",
    b"#Ggll##pPccppcxoRrxlVgd#",
    b".##vVll##Ppppp#oRr#Vu##.",
    b"...##uvVV######oRr###...",
    b".....###uvVVvu#oRr#.....",
    b"........#######R#R#.....",
    b"..............##.##.....",
    b"........................",
];

// 九个小物件按原生 16×16 逐格绘制，每行源码依次放四行像素。固定数组同时约束行数和列数。
#[rustfmt::skip]
const SYMBOLS: [(&str, [&[u8; 16]; 16]); 9] = [
    // 重生：高光压在左心瓣，右下沿向内收一圈深红，心尖单独留两格。
    ("history", [
        b"................", b"...####..####...", b"..#OOOO##Oooo#..", b".#OWWooooooRRr#.",
        b"#OOWooooooRRRrr#", b"#OoooooooRRRRrr#", b"#oooooooRRRRror#", b"#oRoooRRRRRroor#",
        b".#RRRRRRRRRror#.", b"..#RRRRRRRrrr#..", b"...#RRRRRrrr#...", b"....#RRRrrr#....",
        b".....#Rrrr#.....", b"......#rr#......", b".......##.......", b"................",
    ]),
    // 对战：银色包边沿盾尖逐级收窄，蓝钢两面以竖脊和金色铆钉相接。
    ("shield", [
        b".......##.......", b".....##WI##.....", b"..###IISSsS###..", b".#WISssBBBsISI#.",
        b".#ISJeeSBjjjBs#.", b".#IsJeeSBjjjBs#.", b".#IsJeIYyjJjBs#.", b".#SsJIYYYGJjBB#.",
        b".#SsJJeGgjjjBB#.", b"..#SsJeSBjjBB#..", b"..#SsJJSBjjBB#..", b"...#SSsSBjBB#...",
        b"....#SSsBss#....", b".....##Ss##.....", b".......##.......", b"................",
    ]),
    // 睡眠：红枕靠着木床头，浅色床单从被面翻下，两条床腿之间留空。
    ("pause", [
        b"................", b"................", b".##.............", b"#yG#............",
        b"#Pp#####........", b"#Pp#OOoo#.......", b"#PdoooRRr#####..", b"#PpRRRrrxWWIII##",
        b"#PpIIIIIISSSS#G#", b"#PpSSSSSssBBB#p#", b"#cPPPPPPPPPPPPp#", b"#Ppddddddddddpp#",
        b"#pd##########pd#", b".##..........##.", b"................", b"................",
    ]),
    // 昼夜：八束金光与日轮之间留出间隙，日轮从左上亮黄过渡到橙色。
    ("clock", [
        b".......gg.......", b".......Yy.......", b"..Yg...yG...yG..", b"..gy..####..Gg..",
        b"....##YyyG##....", b"....#YWYyGG#....", b"...#YWYyyGGg#...", b"gYy#YYyyGGgg#yGg",
        b"gyG#yyyGGGgg#Ggg", b"...#yGGGGggd#...", b"....#GGgggd#....", b"....##ggdd##....",
        b"..yG..####..Gg..", b"..Gg...yG...gg..", b".......Gg.......", b".......gg.......",
    ]),
    // 天气：云顶用冷白分出两层，蓝色雨线避开中央折回的金色闪电。
    ("automatic", [
        b"................", b".....#####......", b"....#IWIIS#.....", b"..##IWISSs###...",
        b".#IIISSsssSSs#..", b"#ISSsssssBBBsB#.", b"#SsssBBByyGBBBb#", b"#sBBBbbyyGgbbbB#",
        b".#####yYGg#####.", b"...E.#YYGGG#..E.", b"..e..#gggy#..e..", b"..J.E..#yG#..J..",
        b"...e..#yG#..E...", b"...J..#G#..e....", b"......g#...J....", b"................",
    ]),
    // 生长：新叶一高一低，浅色叶脉向枝干汇合，根部托一小块泥土。
    ("signal", [
        b"................", b"..........#####.", b"........##HhNN#.", b".......#HhNNNn#.",
        b".####..#hNNhnn#.", b".#Hhh###NNhNnt#.", b".#hhNNh#NhNnt#..", b".#NNhNN#nnt##...",
        b"..#nNhN#nt#.....", b"...##nnhn#......", b".....##hN#......", b"......#Nn#......",
        b"....##pnpd##....", b"...#Pppdddx#....", b"...#########....", b"................",
    ]),
    // 破坏：草皮和泥土用不同明度区分朝向，裂口在顶面转折后延伸到正面。
    ("cube", [
        b".......##.......", b".....##HH##.....", b"...##HhhhNh##...", b".##Hhhh##hNhh##.",
        b"#Hhhhhhh#hhhNNh#", b"#NhHh###hhNNnnn#", b"#nNN#hhHhNnnnnt#", b"#nNhN#NNnnnndnt#",
        b"#ppnN#hNnNnddxd#", b"#PpN##nNnnppddx#", b"#pP#pPnpdndpdxx#", b"#dp##pdPdxddxdx#",
        b".##p#pPpdxdxx##.", b"...##ppPdxx##...", b".....##pd##.....", b".......##.......",
    ]),
    // 信标：透明间隙隔开蓝晶和阶梯底座，晶棱向上下尖端汇聚。
    ("lan-broadcast", [
        b".......##.......", b"......#WE#......", b"..E..#WEFe#.....", b".EWE#WEFFee#....",
        b"..E.#IFEFee#....", b"....#IEFEeJ#....", b"....#IEFEeJ#..E.", b"....#SEFeeJ#.EWE",
        b".....#eFeJ#...E.", b"......#Ee#......", b"....##.##.##....", b"...#SSEEEEes#...",
        b"..#IBBseesBBs#..", b".#SSssBBBBBBsB#.", b".#BbjjjjjjjjbB#.", b"..############..",
    ]),
    // 命令：倒角机壳内嵌绿磷屏，用亮色折角、短光标和电源灯表现待机。
    ("terminal", [
        b"................", b"..############..", b".#IWIIIIIISSSs#.", b"#ISbbbbbbbbbbBs#",
        b"#S#tTTTTTTTTt#B#", b"#S#tAaTTTTTTt#B#", b"#S#tTaMTTTTTt#B#", b"#S#tTTaATTTTt#B#",
        b"#s#tTaMTTTTTt#B#", b"#s#tAaTTaaaTt#B#", b"#s#tttttttttt#B#", b"#sB##########Bb#",
        b".#sSSsssBBBbMb#.", b"..####sBBb####..", b"....#SSsssB#....", b"....########....",
    ]),
];

/// 每个字节只代表一个网格点。句点保持完全透明，实色不做插值或半透明描边。
fn color(key: u8) -> Color32 {
    let rgb: u32 = match key {
        b'.' => return Color32::TRANSPARENT,
        // 底色与轮廓共用冷色调，最亮的白点留给抛光面、宝石反光和纸页卷边。
        b'#' => 0x13182f,
        b'W' => 0xfcffff,
        // 银蓝钢从背光凹槽过渡到冷白镜面，握柄中间单独留一条深色压槽。
        b'b' => 0x263656,
        b'B' => 0x426399,
        b's' => 0x709cd0,
        b'S' => 0xa4d6fa,
        b'I' => 0xd7f3ff,
        // 黄铜和黄金共用暖色阶，齿隙偏褐，齿面偏橙，王冠的亮边偏浅黄。
        b'x' => 0x612d40,
        b'd' => 0xa3522f,
        b'g' => 0xd98128,
        b'G' => 0xffb735,
        b'y' => 0xffe36b,
        b'Y' => 0xfff6af,
        // 旧纸的背光层偏棕，朝光面依次过渡到柔和的象牙白。
        b'p' => 0xad6e50,
        b'P' => 0xd69d65,
        b'c' => 0xefc487,
        b'C' => 0xffe4ad,
        b'f' => 0xfff6d6,
        // 通行勾的暗边带一点青色，与下方的暖色纸张分开。
        b't' => 0x103b46,
        b'T' => 0x08695f,
        b'm' => 0x10a87b,
        b'M' => 0x33e099,
        b'a' => 0x8dffc0,
        b'A' => 0xdcffe2,
        // 红宝石采用四阶切面，书签沿用同组红色，但保留纵向的织物亮边。
        b'r' => 0x88183e,
        b'R' => 0xd92541,
        b'o' => 0xff5352,
        b'O' => 0xffa18e,
        // 紫色书皮的内侧压暗，外侧留出亮边，星芒中心另用浅紫提亮。
        b'u' => 0x3b2366,
        b'v' => 0x60369b,
        b'V' => 0x9252d6,
        b'l' => 0xc78cff,
        b'L' => 0xf3caff,
        // 蓝盾、雨线和晶体共用冷蓝色阶，最亮的青色留给晶棱与反光。
        b'j' => 0x203875,
        b'J' => 0x285fc1,
        b'e' => 0x259deb,
        b'E' => 0x34e3ff,
        b'F' => 0xa0fff6,
        // 叶片和草皮比薄荷绿偏黄，在深色界面里也能看清叶脉和方块转角。
        b'n' => 0x338649,
        b'N' => 0x71c844,
        b'h' => 0xb5eb59,
        b'H' => 0xeeffa0,
        _ => unreachable!("服务端像素物件含未定义的色码：{key}"),
    };
    // 按高位到低位取出红、绿、蓝三个通道，不依赖平台字节序。
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

/// 每种物件只展开一次像素。多个窗口可以共享原图，各自持有对应绘制上下文的纹理。
fn texture<const N: usize>(
    ctx: &Context,
    id: Id,
    sprite: &[&[u8; N]; N],
    cache: &OnceLock<Arc<ColorImage>>,
) -> TextureHandle {
    // 先查当前上下文。缓存键与服务端数量、控件尺寸和系统缩放无关。
    if let Some(handle) = ctx.data(|data| data.get_temp::<TextureHandle>(id)) {
        return handle;
    }

    // 从字节网格推导原图边长，两种尺寸共用解码器，不把小物件预先放大。
    let image = cache.get_or_init(|| {
        let mut image = ColorImage::filled([N, N], Color32::TRANSPARENT);
        // 按行从左上角填写原图，透明槽位和外轮廓都是网格的一部分。
        for (y, row) in sprite.iter().enumerate() {
            for (x, &key) in row.iter().enumerate() {
                image[(x, y)] = color(key);
            }
        }
        Arc::new(image)
    });

    // 在上下文的数据锁之外上传，放大和缩小时均使用最近邻采样，保留像素台阶。
    let handle = ctx.load_texture(
        "server-workspace-item",
        Arc::clone(image),
        TextureOptions::NEAREST,
    );
    ctx.data_mut(|data| data.insert_temp(id, handle.clone()));
    handle
}

/// 外层传入可用矩形。控制台和未定义页签不绘制物件，也不分配纹理。
pub(super) fn draw(ui: &Ui, area: Rect, tab: usize) {
    static IMAGES: [OnceLock<Arc<ColorImage>>; 4] = [const { OnceLock::new() }; 4];
    let sprite = match tab {
        1 => &WRENCH,
        2 => &PASS,
        3 => &CROWN,
        4 => &BOOK,
        _ => return,
    };
    // 沿用原来的页签缓存键，四件大图保持原色。
    paint(ui, area, Color32::WHITE, || {
        let id = Id::new(("server-workspace-item", tab));
        texture(ui.ctx(), id, sprite, &IMAGES[tab - 1])
    });
}

type Item = [&'static [u8; 16]; 16];

// 搜索框的清空图案用红色晶体切面，待定状态用黄铜沙漏。都保留像素外沿和透明角。
#[rustfmt::skip]
const DECORATIONS: &[(&str, Item)] = &[
    ("clear_rule", [
        b"................", b"..###......###..", b".#Ooo#....#Ooo#.", b".#WooR#..#OooR#.",
        b".#ooRoR##OooRr#.", b"..#oRRoOOooRr#..", b"...#oRRoooRr#...", b"....#oRRRRr#....",
        b"....#oRRRRr#....", b"...#OooRRRRr#...", b"..#OooRrrRRRr#..", b".#OooRr##rRRRr#.",
        b".#ooRr#..#rRRr#.", b".#RRr#....#rrr#.", b"..###......###..", b"................",
    ]),
    ("waiting_rule", [
        b"..############..", b".#YYyyyyyGGGGg#.", b"..#gggggggggd#..", b"...#WFIISSSs#...",
        b"...#IFYyyyyB#...", b"....#IyGGgB#....", b".....#IygB#.....", b"......#ys#......",
        b"......#Gs#......", b".....#IygB#.....", b"....#WFySSB#....", b"...#WFIYGGSB#...",
        b"...#IYyyyGGg#...", b"..#GyyyyyGGGg#..", b".#YyGGGGGggggd#.", b"..############..",
    ]),
];

/// 规则页使用独立的像素图词典。按完整规则 ID 选图，不因为两个规则曾共用一个线条图标而混用物件。
pub(super) fn rule(ui: &Ui, key: &str, area: Rect) {
    // 规则内容的独立图案用于辨认具体条目；通用搜索、分组和等待控件在角色模式改走统一线图。
    if glass::active() {
        let icon = match key {
            "find_rule" => "search",
            "clear_rule" => "close",
            "waiting_rule" => "clock",
            "group_common" => "line-sliders",
            "group_player" => "line-users",
            "group_world" => "globe",
            "group_mobs" => "cube",
            "group_commands" => "terminal",
            "custom_rule" => "add",
            _ => "",
        };
        if !icon.is_empty() {
            return glyph(ui, icon, centered(area.center(), area.width().min(22.)), TEXT);
        }
    }
    // 保留已有物件的原始配色和像素，供配置页与规则页共用纹理。
    let known = match key {
        "immediate_respawn" => "history",
        "pvp" => "shield",
        "players_sleeping_percentage" => "pause",
        "advance_time" => "clock",
        "advance_weather" => "automatic",
        "random_tick_speed" => "signal",
        "mob_griefing" => "cube",
        "command_block_output" => "terminal",
        _ => "",
    };
    if !known.is_empty() {
        // 规则网格保留与相邻条目相同的原版物件风格，不把内容缩略图混作工具栏图标。
        return pixel_symbol(ui, known, area, Color32::WHITE);
    }
    // 按需构建索引，整页只创建一份原图缓存；不同渲染上下文独立上传纹理。
    type Art = (&'static Item, OnceLock<Arc<ColorImage>>);
    static ICONS: OnceLock<HashMap<&'static str, Art>> = OnceLock::new();
    let icons = ICONS.get_or_init(|| {
        [
            player::ICONS,
            world::ICONS,
            mobs::ICONS,
            commands::ICONS,
            DECORATIONS,
        ]
        .into_iter()
        .flatten()
        .map(|(name, sprite)| (*name, (sprite, OnceLock::new())))
        .collect()
    });
    let (sprite, cache) = icons.get(key).expect("游戏规则缺少对应的像素物件");
    paint(ui, area, Color32::WHITE, || {
        texture(ui.ctx(), Id::new(("server-rule-art", key)), sprite, cache)
    });
}

/// 配置页的小物件。未收录的键原样交给项目图标库，保留其主题着色。
pub(super) fn symbol(ui: &Ui, key: &str, area: Rect, tint: Color32) {
    if glass::active() {
        // 经典分区用插画代指功能。玻璃中直接按功能选取已有图标，不额外生成纹理资源。
        let icon = match key {
            "book" => "notes",
            "fox" => "line-users",
            "world" => "globe",
            "camera" => "focus",
            "release" => "cube",
            "chest" => "package",
            other => other,
        };
        return glyph(ui, icon, area, tint);
    }
    pixel_symbol(ui, key, area, tint);
}

fn pixel_symbol(ui: &Ui, key: &str, area: Rect, tint: Color32) {
    static IMAGES: [OnceLock<Arc<ColorImage>>; SYMBOLS.len()] =
        [const { OnceLock::new() }; SYMBOLS.len()];
    let Some(index) = SYMBOLS.iter().position(|(name, _)| *name == key) else {
        return glyph(ui, key, area, tint);
    };
    // 彩色物件只继承透明度，避免选中颜色把红心、草叶和金属统一染蓝。
    paint(ui, area, Color32::from_white_alpha(tint.a()), || {
        let id = Id::new(("server-workspace-symbol", key));
        texture(ui.ctx(), id, &SYMBOLS[index].1, &IMAGES[index])
    });
}

/// 共用像素对齐和裁切规则，只有当前可见的物件才请求纹理。
pub(super) fn paint(ui: &Ui, area: Rect, tint: Color32, load: impl FnOnce() -> TextureHandle) {
    // 滚出可见区域或尚未分配布局时，跳过纹理查询。
    if !area.is_positive() || !ui.is_rect_visible(area) {
        return;
    }

    // 先把矩形内缘对齐到完整的物理像素。非整数 DPI 下也不让图案越过传入边界。
    let scale = ui.ctx().pixels_per_point();
    let min = (area.min * scale).ceil();
    let max = (area.max * scale).floor();
    let side = (max - min).min_elem();
    if side < 1. {
        return;
    }

    // 按短边等比放大，在长边两侧均分留白。奇数余量只允许两侧相差一个物理像素。
    let size = Vec2::splat(side);
    let origin = min + ((max - min - size) * 0.5).round();
    let target = Rect::from_min_size(origin / scale, size / scale);
    // 采样整张透明图，不注册额外的鼠标命中区。
    let handle = load();
    ui.painter()
        .image(handle.id(), target, rect(0., 0., 1., 1.), tint);
}
