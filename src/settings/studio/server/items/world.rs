#[rustfmt::skip]
pub(super) const ICONS: &[(&str, [&[u8; 16]; 16])] = &[
    // 火焰蔓延半径：橙红双焰从金环中央升起，环后缘埋在火下，前缘以亮黄弧面标出范围。
    ("fire_spread_radius_around_player", [
        b".......##.......", b"......#oR#......", b"......#Go#..#...", b"...#.#yGoR##o#..",
        b"..#o#GyGGoRoR#..", b"..#oGyyGyGooR#..", b"..#GGyYYyGGoR#..", b"..#oyYWWYyGoR#..",
        b".##oGYWWYyGRr##.", b"#yG#oGYYyGoR#Gg#", b"#Gg.#oGGGoR#.gd#", b"#yG#.##rr##.#Gg#",
        b".#Yy##....##yG#.", b"..#YYyyyyyyGG#..", b"...##GGGGgg##...", b".....######.....",
    ]),
    // 积雪上限：三层雪台逐级向右退进，冷蓝夹层压出厚度，左上方飘下一片冰晶。
    ("max_snow_accumulation_height", [
        b"...S............", b"..SWS....#####..", b".SWWWS..#WWWWI#.", b"..SIS..#WIWIIS#.",
        b"...s...#ISSssB#.", b"....####ssBBBs#.", b"...#WWWWWWIIII#.", b"...#WIIIIIISSS#.",
        b"...#SSsssSSssB#.", b".###ssBBBBBBBs#.", b"#WWWWIWWIIIIIIS#", b"#WIIIIIIISSSSSs#",
        b"#IISSSSSssSsssB#", b"#sssBBssBBBBBBb#", b".##############.", b"................",
    ]),
    // 水源转化：饱满的蓝水滴下坠，左肩留出白色反光，底部的青色涟漪向两侧溅起。
    ("water_source_conversion", [
        b".......##.......", b"......#FE#......", b"......#Ee#......", b".....#FEEe#.....",
        b"....#FWEeeJ#....", b"...#FWIEeeeJ#...", b"...#EWEeeeJJ#...", b".#.#EEeeeJJJ#.#.",
        b"#F##EeeeJJJe##E#", b"#Ee#eeJJJJEe#eJ#", b".#Jj#JJJeEe#jJ#.", b"..#eE#####jEE#..",
        b".#FEeeJJJjeeEe#.", b"#eEEFFEEEEeeJJj#", b".##eJJJJJJJjj##.", b"...##########...",
    ]),
    // 熔岩源转化：银铁桶口托住翻滚的金红熔岩，右侧溢出一股长浆，桶底映出暗红余光。
    ("lava_source_conversion", [
        b"....##.....#....", b"...#yG#...#o#...", b"....##..#..#....", b"..######G####...",
        b".#IS#yYYyyGo#s#.", b"#WIyYGyyGGoGoRs#", b"#SsoGGooRGyyGoB#", b"#BssRRrSS#GGoR#.",
        b".#WISsssB#GoR#..", b".#SIISsBB#GoR#..", b".#sISssBB#oRr#..", b"..#SSssBBb##b#..",
        b"..#sSssBBBbb#...", b"..#BsssBBbrx#...", b"...#Bbbbbrx#....", b"....#######.....",
    ]),
    // 藤蔓生长：粗木横枝垂下两条长短不同的藤蔓，黄绿嫩叶交替向外展开，末端卷回。
    ("spread_vines", [
        b".##############.", b"#cPPpPccPppPppd#", b"#PpdNnppdppNndx#", b"#ddnNnddxdtNnxx#",
        b".##hN#####nNn##.", b"##hNn###.#hNnh##", b"#HNn#hhN##NnNhN#", b"#Nnt#NNn##nt#nn#",
        b".##Nn##t#Nn#.##.", b".#hNn#..#NnhN#..", b"#hNn#..#hntNn#..", b"#Nnt#..#nt###...",
        b".##Nn##.##......", b"..#nNhN#........", b"...#nNn#........", b"....###.........",
    ]),
    // 方块掉落：铁镐的弧形镐头从左上探出，木柄斜向左下，右下留出一块带金矿脉的掉落物。
    ("block_drops", [
        b".....#####......", b"...##IWIII##....", b"..#ISSSSSsSp#...", b".#sB####sPpS#...",
        b".##....#Pp#Ss#..", b"......#Pp#.#S#..", b".....#Pp#..#s#..", b"....#Pp#....#...",
        b"...#Pp#..#######", b"..#Pp#..#ISSSsB#", b".#Pp#...#SYysGB#", b"#cp#....#sGgsBB#",
        b"#px#....#sBsYyB#", b".##.....#ByBGgb#", b"........#BbBBbb#", b".........#######",
    ]),
    // 实体掉落：一根孔雀蓝羽毛斜落，羽片开出缺口，浅金羽轴一直伸出羽根，左侧点缀经验光粒。
    ("entity_drops", [
        b"...........####.", b".........##AFEM#", b"...y....#AFFEMm#", b"..yYy..#AFEEMmT#",
        b"...G..#AFEFMmT#.", b".....#AFFYMm##..", b".....#FEYyMTmt#.", b"....#FEYyMmmT#..",
        b"..#.#EYyMmT##...", b"..#FEYyMmT#..H..", b"..#MYyMT##..HhH.", b"..#YymT#.....N..",
        b"..#yg##.........", b".#yg#...........", b"#Gg#............", b".##.............",
    ]),
    // 旁观者加载区块：淡紫幽灵悬在浮空草方块上，两只深色眼窝与参差的裙边勾出半空的身影。
    ("spectators_generate_chunks", [
        b".....######.....", b"....#WIIILL#....", b"...#WIILLlll#...", b"...#ILuuLuuV#...",
        b"...#LLuuLuuV#...", b"...#LlLLllVV#...", b"...#llVVlVVv#...", b"...#V#..#v#.#...",
        b"....#.##.#......", b"....##Hh##......", b"..##HhNNNh##....", b".#HhNNNNNNnn#...",
        b".#nNNhNnnnnt#...", b".#pnnNnndddx#...", b"..##pppdxx##....", b"....######......",
    ]),
    // 出生区块半径：摊开的折页地图用浅蓝河道分隔草地，猩红定位钉的尖端落在中央折痕。
    ("spawn_chunk_radius", [
        b"......####......", b".....#OOoo#.....", b"....#OWooRR#....", b"....#Oo##oR#....",
        b"....#oo##Rr#....", b"..###RoRRrr#.##.", b".#fCc#RRrr#c#Cc#", b"#fHhhP#rr#cChhP#",
        b"#ChNNcP##PEENnP#", b"#cNNhCPpPEEhhhP#", b"#cHhhcPEEePChNP#", b"#cchhEEePpPcCcp#",
        b"#PcEEePccpPpPPp#", b"#PccPPPccPp##pp#", b"#pp##ppPP##..##.", b".##..####.......",
    ]),
    // 弹射物破坏方块：白羽箭从左上斜穿冰蓝玻璃，撞点留白，右缘崩开并飞出两枚亮色碎片。
    ("projectiles_can_break_blocks", [
        b"###.............", b"#WI#............", b"#IIS#...........", b".#Spd#.#######..",
        b"..##pd#WIFEEE#..", b"...##pd#E##Ee#..", b"...#F#pd#W#e#...", b"...#EF#pWIs#..#.",
        b"...#EF#WISs#.#F#", b"...#E#WISsB#.#e#", b"...#Ee##ssB#..#.", b"...#eF#E###..#..",
        b"...#e#EE#Fe#.#E#", b"...#eeEJ#JeJ#.##", b"...#JJjj#JJj#...", b"....####.###....",
    ]),
    // 方块爆炸掉落衰减：石砖墙右上角被金色爆闪咬掉，灰蓝色砖屑沿缺口向右下散开。
    ("block_explosion_drop_decay", [
        b"..........#.....", b"......##.#y#..#.", b"......#G#yY##y#.", b".......#yWWYy#..",
        b".#######YWWYG##.", b"#ISSssB#GyYGg#..", b"#SsssBB##G#G#...", b"#BBBBbb#.#.#..#.",
        b"#b#######....#S#", b"#SsB#ISsB#....#.", b"#sBB#SsBB#..#...", b"##########.#s#..",
        b"#SsSsB#sB#..#.#.", b"#sBBbB#Bb#...#B#", b".########.##..#.", b"..........##....",
    ]),
    // 炸药爆炸掉落衰减：一捆红色炸药棒被引线火花点燃，束带右端炸开，露出零散的红色断节。
    ("tnt_explosion_drop_decay", [
        b"......#..y......", b".....#s#yWy.....", b".....#B##G......", b"..####b##....##.",
        b".#OfO#OfO#..#oR#", b".#ooR#ooR#...##.", b".#oRo#oRr#.#....", b".#oRR#oRr##o#...",
        b".#IIISSSB#Rr#...", b".#ssBBBb#.#...#.", b".#oRR#oRr#...#R#", b".#oRr#Rr#.#...#.",
        b".#oRr#r#.#o#.##.", b".#Rrr##..#r##or#", b"..###.....#..##.", b"................",
    ]),
    // 全局音效：黄铜号角朝右张开，喇叭口用深褐内膛衬出金边，下方卷管与上方的响音分离。
    ("global_sound_events", [
        b"..........##....", b".........#Yg#...", b"........#Yyd#..y", b".......#Yygx#.yG",
        b".##..##yGGdx#...", b"#IS##YyGGgdx#...", b"#SYyyGGGggdx#.YG", b"#sgGGgggggdx#.Gg",
        b".##dg###ggdx#...", b"..#Gg#..#Ggd#.yg", b"..#yg#..#yGg#..G", b"..#yy####g###...",
        b"...#YyyGGg#.....", b"....#GGgg#......", b".....####.......", b"................",
    ]),
    // 火焰更新：黄铜怀表的表冠嵌在顶端，象牙表盘上立着两根深色指针，右下角蹿出火苗。
    ("fire_tick", [
        b".....####.......", b".....#Gg#.......", b"...##YyyG##.....", b"..#YyGGGGgg#....",
        b".#YgffC#fCcg#...", b"#Ygffff#fCccg#..", b"#ygffff#fCCpg#..", b"#Gg#fCC####pg#..",
        b"#GgCCCcccp#R#...", b"#ggcCCpc##oG#...", b".#gpcCc#o#yGo##.", b"..#gggp#oGyYGoR#",
        b"...####RoGYYyGo#", b".......#RGYyGor#", b"........#Roor##.", b".........####...",
    ]),
    // 远离玩家的火焰更新：弯月下的篝火架在交叉木柴上，外焰向左倾斜，金色火心映亮两端年轮。
    ("allow_fire_ticks_away_from_player", [
        b"...........###..", b".....#....#YY#..", b"....#o#..#YY#...", b"....#Go#.#Yy#...",
        b".#..#yGo##yy#.#.", b"#o##GyGoR#GyY#y#", b"#oGGyyGooR#GyyG#", b"#RoGyYyGoR#####.",
        b".#oGYYyyGo#.....", b".#RoGYYyGR#..##.", b"..#RoGGoR###pcP#", b".####rr##PcPpPd#",
        b"#CPpPccPpdddx##.", b"#PpdpxxdPpPPpd#.", b".###....##ppdx#.", b"..........####..",
    ]),
    // 炸药爆炸：方形炸药箱顶部露出弯曲的黑引线，白纸封条横跨红色药柱，正面印有深色 TNT 字样。
    ("tnt_explodes", [
        b"...........y....", b".......##.yYy...", b"......#sB#Gyg...", b"......#b##.g....",
        b".#####b########.", b"#OOooOOooOOoooR#", b"#ooRrooRrooRrRr#", b"#oRRroRRroRRrRr#",
        b"#WIIIWIIIIIISSS#", b"#I###I#SS#S###s#", b"#II#II##S#SS#Ss#", b"#IS#SS#S##SS#ss#",
        b"#SS#SS#SS#ss#ss#", b"#oRRroRRroRRrRr#", b"#RRrrRRrrRRrrrx#", b".##############.",
    ]),
    // 下界传送门：厚重的黑曜石门框错落嵌入蓝紫切面，门内亮紫漩涡回卷，紫色粒子逸出两侧。
    ("allow_entering_nether_using_portals", [
        b"..############..", b".#BbvbuBbbvubb#.", b".#buuvbbuuubbv#.", b".#ubVVllVVvvub#.",
        b".#buVllLLlVvub#.", b".#bvlLVVVllVub#l", b"v#ubllVvvVlVvb#.", b"L#uvlVvlvVlVbu#.",
        b".#bulVvllVlVub#.", b".#vbVlVVVllvub#.", b".#bvVllLllVvbu#V", b".#ubvVVVVvvvub#.",
        b".#bubvubububvb#.", b".#ubbbvubvubuu#.", b"..############..", b"................",
    ]),
];
