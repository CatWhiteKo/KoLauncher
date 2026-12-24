#[rustfmt::skip]
pub(super) const ICONS: &[(&str, [&[u8;16];16])] = &[
    // 精简调试信息：银蓝显示器左侧保留两排青色数据，右下角的红色减号徽章盖住屏幕一角。
    ("reduced_debug_info", [
        b"................", b".##############.", b"#WIIISSSSSSSSSs#", b"#SbjjjjjjjjjjjB#",
        b"#SbjFFEEjEjEEjB#", b"#SbjjeejjjjjjjB#", b"#SbjEEjEe####jb#", b"#sbjjjjj#Ooor#b#",
        b"#sbbbbb#OoooRR##", b"#BSSSS#OooooRRr#", b".####B#oWWWWWWr#", b"....#s#oRRRRRrr#",
        b"...#ISs#Rrrrxx#.", b"..#ISSSs######..", b"..#########.....", b"................",
    ]),
    // 指令反馈：薄荷色对话气泡向左下伸出短尾，三颗白色消息点下方各压一格暗影。
    ("send_command_feedback", [
        b"................", b"...##########...", b"..#AAAAaaaaaM#..", b".#AaMMMMMMMMMm#.",
        b"#AaMMMMMMMMMMmm#", b"#aMWWMMWWMMWWmm#", b"#aMWWMMWWMMWWmm#", b"#MMmmMMmmMMmmmm#",
        b"#MMMMMMMMMMMMmm#", b"#mmmmmmmmmmmmTT#", b".#mMmTTTTTTTTt#.", b"..#MMm########..",
        b"..#Mm#..........", b".#mm#...........", b".###............", b"................",
    ]),
    // 命令方块：橙铜顶面嵌入彩色触点，正面瓷板刻出指令箭头，右侧铆钉沉入暗面。
    ("command_blocks_work", [
        b"......####......", b"...###YyyG###...", b".##YYGGggGGGg##.", b"#YYGGGaoVGGgggd#",
        b"#GyyGGGGGggdpdd#", b"#yGGyyyyyygppxd#", b"#yggggggggdpxgd#", b"#yGfffCCpgdxggd#",
        b"#GGCbfCCpgdxpgd#", b"#GGCcbCCpgdppxd#", b"#GGCbfCCpgdpxdx#", b"#GgccccPpgdxgx#.",
        b"#gGgddddggddx#..", b"#ggGGGGgggdx#...", b".##ddddddx##....", b"...#######......",
    ]),
    // 管理员日志：绯红硬皮册包着浅金纸页，封面压印三尖金冠，右缘扣住银锁。
    ("log_admin_commands", [
        b"...###########..", b"..#fWWfffffCcP#.", b".#fCcccccccPPp#.", b"#OoooooooooRRr#.",
        b"#orrrrrrrrrrrx#.", b"#oRRoRRYRRoRrx#.", b"#oRRYRYYYRYRrx#.", b"#oRRyYYYYYyR###.",
        b"#oRRRGGGGGR#WIs#", b"#oRRRgggggR#sbs#", b"#oRRRRRRRRR#ssB#", b"#oRrrrrrrrrr###.",
        b"#oRRRRRRRRRrrx#.", b"#Rrrrrrrrrrrxx#.", b".#############..", b"................",
    ]),
    // 方块修改上限：一枚草方块叠在两块石砖上，草皮垂向泥层，砖缝分开冷暖两面。
    ("max_block_modifications", [
        b"......####......", b"....##HhhN##....", b"...#hhNNNNnn#...", b"...#NNhhNnmn#...",
        b"...#NhNNNnTn#...", b"...#pNNpPndx#...", b"...#cPpPPdxx#...", b"..##Ppppddxx##..",
        b".#SI##dddx##sB#.", b"#WISss####sssBB#", b"#SssSsBB#SSssBb#", b"#SssBBsB#SssBBb#",
        b"#sBsBssb#ssBsBb#", b"#BssBBbb#BsBBbb#", b".##############.", b"................",
    ]),
    // 指令链长度：金色中环斜穿两端的蓝钢链节，内孔透底，交接处压暗以区分前后。
    ("max_command_sequence_length", [
        b"..........#####.", b".........#WISss#", b"........#IS##sB#", b".......#IS#.#sB#",
        b".......#Ss##sBB#", b"......##ByGgBB#.", b".....#YyG##gd#..", b"....#Yy#..#gd#..",
        b"...#Yy#..#gd#...", b"..#sGg###gd#....", b".#WI#gGGgd#.....", b"#WI###dd##......",
        b"#IS#.#sB#.......", b"#Ss##sB#........", b"#sBsBB#.........", b".#####..........",
    ]),
    // 指令分支上限：紫晶法杖分出三股金色杖枝，各自托起一簇青蓝水晶。
    ("max_command_forks", [
        b".......##.......", b"......#WF#......", b"..#..#FEEe#..#..", b".#F#.#EEej#.#F#.",
        b"#WEe#.#ej#.#WEe#", b"#Eej#.#yG#.#Eej#", b".#J#..#Gg#..#J#.", b".#yG#.#yG#.#Gg#.",
        b"..#yG##yG##Gg#..", b"...#yGGyGGGg#...", b"....##Gyyg##....", b"......#Ll#......",
        b"......#lV#......", b"......#Vv#......", b"......#Gg#......", b".......##.......",
    ]),
    // 自定义规则：靛紫羽片朝右上舒展，羽缘剪出缺口，亮色羽轴过渡到左下角的金笔尖。
    ("custom_rule", [
        b"...........#####", b".........##LLWl#", b"........#LLWllV#", b".......#LlWllVv#",
        b"......#LlWlVVv#.", b".....#LlWlVv##..", b".....#lWlVVvv#..", b"....#lWlVVv##...",
        b"....#WlVv##.....", b"...#Yy###.......", b"..#YGG#.........", b".#Yygg#.........",
        b".#y#gd#.........", b"#YGgd#..........", b"#G###...........", b"##..............",
    ]),
    // 常用：五角金星的浅黄上棱汇入亮心，左右星尖分别用蜂蜜金和琥珀色切面收边。
    ("group_common", [
        b".......##.......", b"......#WY#......", b"......#Yy#......", b".....#YYyG#.....",
        b".####YyyGGg####.", b"#WYYYyyyGGGGGyg#", b".#YyyYYYGggggg#.", b"..#yGGYYGgggd#..",
        b"...#gGyGgggd#...", b"....#yyGggd#....", b"...#YyGGgggd#...", b"...#yGGgdGGg#...",
        b"..#yGgd##dgGg#..", b"..#gd##..##dg#..", b"..###......###..", b"................",
    ]),
    // 玩家：冒险家戴着带铜扣的皮帽和蓝色护目镜，额前露出卷发，下巴围着红领巾。
    ("group_player", [
        b".....######.....", b"...##ccPPpp##...", b"..#cPPpppppdd#..", b".#Pppddggdddx#..",
        b".#d####gg####d#.", b"#x#WFEe##FEeJ#x#", b"#x#EeJJggEeJj#x#", b".#x####pp####x#.",
        b".#xpPCcccccPdx#.", b".#dCbbCcccbbPd#.", b".#pCbECcccbePp#.", b"..#CccPPPPccP#..",
        b"..#PcCcppccPp#..", b"...#oRPccPrr#...", b"..#RooRRRrrrx#..", b"..############..",
    ]),
    // 世界：球面左上铺开浅海和嫩绿大陆，右侧岛链穿过深蓝洋面，南极留出冰帽。
    ("group_world", [
        b"......####......", b"....##WFFS##....", b"..##aHhhNEEe##..", b".#FhHhhNNNEeeJ#.",
        b".#EhhNNNnEEeNJ#.", b"#FENNNnnEEeNNnJ#", b"#EENnEEEEEhNNnj#", b"#EeeNNEEehNNnnj#",
        b"#eehNNNneeeNnjj#", b"#JeNNNNnneeeJjj#", b"#JeenNNnJeJJjBj#", b".#JeenNeJJJJjj#.",
        b".#jJeeneJJjsBj#.", b"..##jJeeJSsB##..", b"....##SSsB##....", b"......####......",
    ]),
    // 生物：一对象牙弯角包住棕色兽首，厚眉下嵌琥珀眼，宽鼻吻上挂着金鼻环。
    ("group_mobs", [
        b".#............#.", b"#W#..........#W#", b"#fC#........#Cf#", b"#Cc#..####..#cP#",
        b"#cP###PccP###Pp#", b".#cPpPcpPPppPp#.", b"..#pppPpppppd#..", b".#dxddppppddxd#.",
        b"#pdYyxddddxyYdd#", b"#xdggxddxdxggdx#", b".##ddPccccPdd##.", b"..#dpCxbbxCPd#..",
        b"..#xpP#pp#Ppx#..", b"...##xy##Gx##...", b".....#yGGg#.....", b"......####......",
    ]),
    // 指令：羊皮卷两端露出金轴，纸面中央浮着紫色四芒星，底部垂下一枚紫晶封印。
    ("group_commands", [
        b"..#############.", b".#YyWffffffCCcc#", b"#yGgCCccccccPgp#", b"#Gd#########Ppd#",
        b".##fCCCVCCCc###.", b"..#CCCVlVCCc#...", b"..#CCVlWlVCc#...", b"..#CVlWWWlVc#...",
        b"..#CCVlWlVCc#...", b"..#CcCVlVCcc#...", b"..#cccCVccPP##..", b".######vv####g#.",
        b"#yYfCClLlVCCcGg#", b"#GgccclVVvccPgd#", b".#####vvu#####..", b"......##........",
    ]),
    // 查找规则：银框放大镜包住青蓝凸透镜，左上留两处反光，黄铜接环连着斜向木柄。
    ("find_rule", [
        b"...#####........", b".##WIISs##......", b".#IsBBBSs#......", b"#IsEFFFEBS#.....",
        b"#WsFWWEeBs#.....", b"#IsWFEEeBs#.....", b"#SsEEEeeBs#.....", b"#sBEeeJjBs#.....",
        b".#sBJJjBss#.....", b".##sssssByG#....", b"...#####yYgp#...", b"........#Gpcp#..",
        b".........#pcPp#.", b"..........#pPPd#", b"...........#pdd#", b"............###.",
    ]),
];
