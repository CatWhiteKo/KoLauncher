#[rustfmt::skip]
pub(super) const ICONS: &[(&str, [&[u8;16];16])] = &[
    // 保留物品：皮革背包顶端露出提手，翻盖下压着金锁，双侧小袋用暗褐色收边。
    ("keep_inventory", [
        b".....######.....", b"....#cPPppd#....", b"...##pd##dx##...", b"..#CccPPPPppd#..",
        b".#CccPPPPpppdd#.", b".#cPPpppppdddx#.", b".#Pppd####ddxx#.", b".##dd#YyyG#xx##.",
        b"#cp###y##g####p#", b"#Pp#p#Ggdg#dd#d#", b"#pd#pP####ppd#x#", b"#pd#PccPPpppd#x#",
        b"#dx#Ppppppddd#x#", b".###pdddddddx##.", b"...#xxxxxxxx#...", b"....########....",
    ]),
    // 死亡消息：蓝底对话气泡包住白骨骷髅，两侧眼窝挖深，下颌露出三颗牙齿。
    ("show_death_messages", [
        b"..############..", b".#sSSSSSsssssB#.", b"#sSB########BBb#", b"#SB#WWWWIIIS#Bb#",
        b"#s#WWIIIIISSs#b#", b"#s#WI##II##Ss#b#", b"#s#II##IS##Ss#b#", b"#sB#SII##ISs#Bb#",
        b"#sBb#SSSSSs#bBb#", b"#sBB#I#II#S#bbB#", b"#Bbbb######bbbB#", b".##sSssBBBBBBb#.",
        b"..#sBB########..", b"..#BB#..........", b"..#b#...........", b"..##............",
    ]),
    // 自然回血：鲜红心脏左瓣点出反光，右下叠一枚白芯薄荷绿治疗十字。
    ("natural_health_regeneration", [
        b"................", b"..####..####....", b".#Oooo##OOoo#...", b"#OWWoooooooRr#..",
        b"#OWooooooRRRr#..", b"#OooooooRRRrr#..", b"#ooooooRR####...", b"#oRoRRRR#AaMm#..",
        b".#RRRRrr#WaMm#..", b"..#RRr##AaMMMm##", b"...#R#AWaaaaMMm#", b"....##aMMMMMMmt#",
        b"......##mMMmt##.", b"........#mMmt#..", b"........#mmtT#..", b".........####...",
    ]),
    // 摔落伤害：铁砧的尖角朝左，厚重底座下方迸出两簇金色落地碎屑。
    ("fall_damage", [
        b"......#########.", b".....#WIIISSSsB#", b".#####ISSSsssBB#", b"#ISSssBBBBBBBbb#",
        b".#SBbbssssBBbb#.", b"..###bBBBBbbb#..", b".....##sBBb##...", b"......#sBBb#....",
        b".....#SSsBbb#...", b"....#ISsssBBb#..", b"...#ISSSsssBBb#.", b"...#BBBBBbbbbB#.",
        b".G..##########.y", b".yG....gg....Gy.", b"..gGg.yYYG.gGg..", b".gg..gg..gg..gg.",
    ]),
    // 火焰伤害：高低火舌围成一团，暗红外焰逐层过渡到橙黄内焰，焰心留白。
    ("fire_damage", [
        b".......##.......", b"......#oR#......", b".....#oGR#......", b".....#yGoR#.....",
        b"..##.#yGGo#..#..", b"..#o#GyGGoR##o#.", b".#oGGyGyGGo#Go#.", b".#oGyyYYyGoGGo#.",
        b"#RoGyYfYyyGGGoR#", b"#oGyYfWfYyGyGoR#", b"#oGyYWWfYYyyGor#", b"#RoGyYWWfYyGgor#",
        b".#RoGyYfYyyGor#.", b"..#Rogyyyygor#..", b"...##Roogor##...", b".....######.....",
    ]),
    // 溺水伤害：水滴从尖顶逐渐鼓圆，左侧映出长条白光，右下水泡带一圈深蓝折射。
    ("drowning_damage", [
        b".......##.......", b"......#FE#......", b"......#FE#......", b".....#IFEe#.....",
        b"....#IFEEee#....", b"...#IFEEEeeJ#...", b"..#IWFEEeeeJJ#..", b".#IWFEEeeejjjJ#.",
        b".#IWEEeeeJFEEj#.", b"#FFEEeeeJFWFEej#", b"#EFEeeeejEFEeej#", b"#EeeeeeJJjeeJjj#",
        b".#eeJJJJJjjjJe#.", b"..#JJJJjjjJeJ#..", b"...##jJeeJJ##...", b".....######.....",
    ]),
    // 冰冻伤害：蓝冰块顶面切出斜棱，明暗两面各垂下一根长度不同的尖冰柱。
    ("freeze_damage", [
        b"...##########...", b"..#WFFFFEEEFe#..", b".#WFFEEEEFFeeJ#.", b"#WIIIIIIIFEEeeJ#",
        b"#IFEEFEEFeJeEeJ#", b"#IFEFEEeeJJeEeJ#", b"#FFFFEeeJEEeeJJ#", b"#FEFEeeJEEeeJJj#",
        b"#EEEeeJEEeeJJjj#", b"#EeeeJEEeeJJjje#", b"#eeJJEeeeJJjj##.", b".##EFee###eJ#...",
        b"..#FEe#..#eJ#...", b"..#EeJ#...##....", b"...#e#..........", b"....#...........",
    ]),
    // 重生半径：红色定位针用象牙白圆心标记出生点，金色同心地环在针尖下展开。
    ("respawn_radius", [
        b".....######.....", b"...##OOooRR##...", b"..#OWooooooRr#..", b"..#Ooo####oRr#..",
        b"..#oo#WffC#Rr#..", b"..#oR#fCCc#Rr#..", b"..#oRR####Rrr#..", b"...#oRRRRRrr#...",
        b"....#oRRRrr#....", b"...###RRrr###...", b".##yyG#Rr#GyG##.", b"#yGgdxx##xxdgGg#",
        b"#Gd##.gYYg.##dg#", b"#gyGGg####gGGyg#", b".##dgGGyyGGgd##.", b"...##########...",
    ]),
    // 有限合成：工作台顶面嵌入九宫格，正面木纹前挂着带银色锁梁的黄铜锁。
    ("limited_crafting", [
        b".#############..", b"#CccxCCcxccPxP#.", b"#cPPxcPPxPPpxp#.", b"#xxxxxxxxxxxxx#.",
        b"#cPPxcPPxPPpxp#.", b"#xxxxxxxxxxxxx#.", b"#PPpxPPpxppdxd#.", b"#xxxxxxxx####x#.",
        b"#p#cPPpx#WIIS#..", b"#d#Ppppd#s##B#..", b"#p#pddp#######..", b"#d#Ppp#YyyyyyG#.",
        b"#d#pdp#yGG#GGg#.", b"#x#ddd#GG###Gg#.", b".#####xgggdggd#.", b".......#######..",
    ]),
    // 进度公告：金杯的双耳留空，杯身嵌一枚青绿宝石，短柄下接深色台座。
    ("show_advancement_messages", [
        b"..############..", b"..#WYYYYyyyyG#..", b"###yYYyyyyGGg###", b"#YG#YYyyyyGg#Gy#",
        b"#y##YyaAMmGg##G#", b"#G##YyMmmTGg##g#", b"#gy#yyGmTggg#Gg#", b".#gG#yGGggd#Gg#.",
        b"..###Ggggdd###..", b".....##gd##.....", b"......#yG#......", b".....#yYGg#.....",
        b"....#yGGggd#....", b"...##########...", b"..#ssBgyyGgbb#..", b"..############..",
    ]),
    // 鞘翅移动检查：一对向下展开的紫灰硬翅夹住银扣，翅尖分离，折面由浅紫压至靛蓝。
    ("elytra_movement_check", [
        b"......####......", b"....##IWSs##....", b"...#Ll#Ss#lL#...", b"..#LlV#Bb#Vll#..",
        b"..#llVv##vVVl#..", b".#LlVVv##vVVVl#.", b".#llVvV##VvVVl#.", b"#LlVVvV##VvVVVl#",
        b"#lVVvVl##lVvVVv#", b"#lVvVl#..#lVvVv#", b"#VVvVl#..#lVvVv#", b"#VvVl#....#lVvv#",
        b"#vvV#......#Vvu#", b"#vV#........#vu#", b"#v#..........#u#", b"##............##",
    ]),
    // 玩家移动检查：前倾的红跑鞋带两条浅色鞋带，后跟拖出金色速度残影，白底向鞋尖翘起。
    ("player_movement_check", [
        b".........#####..", b"........#ORRrr#.", b".......#Oo##rr#.", b"..gg...#oRrrr#..",
        b".gyyG.#OooRrr#..", b".....#OWIoRRr#..", b".Gg.#OooRRoRr#..", b"Gyg#OWIRRoOor#..",
        b"..#OoooRoOWIr#..", b".#OOoRRooISsr#..", b"#OooRRRRRrrr#...", b"#orrRrrrrrrs#...",
        b"#WIIIIIISSSs#...", b"#ISSSSssBBb#....", b".##########.....", b"................",
    ]),
    // 普通传送延迟：黑曜石横梁夹住透明沙漏，紫色颗粒穿过窄腰，在下瓶胆堆起亮峰。
    ("players_nether_portal_default_delay", [
        b".##############.", b"#VlvvuuVvvuuVvu#", b"#vuubbbuuuuubbu#", b".##############.",
        b"..#IFllllllvs#..", b"..#SEVllVVVvB#..", b"...#SEVllVvB#...", b"....##SlvB##....",
        b"......#lV#......", b"....##IlvB##....", b"...#IF.ll..B#...", b"..#IF.lLVV..B#..",
        b"..#SlLlVVVvvB#..", b".##############.", b"#VvuuVvuuuvVubu#", b".##############.",
    ]),
    // 创造传送延迟：斑驳的黑曜石门框内旋起紫色光涡，金色闪电从右上穿出门面。
    ("players_nether_portal_creative_delay", [
        b".#############..", b"#lVvuuVvuuVvvu#.", b"#vuubuuuuuubbu#.", b"#ub#vVVlllVv#v#.",
        b"#vu#VlLVVv##Y###", b"#Vu#lLVvv#YYyG#.", b"#vu#lVvv#YWyG#..", b"#ub#lVv#YWyG#u#.",
        b"#uv#Vl#YYYyGGG#.", b"#Vv#Vl###yyGg#.#", b"#uu#vVll#yGg#v#.", b"#bu#vvV#yGg#uu#.",
        b"#vu#vv#yGg#v#u#.", b"#ubuu#Gg#uuubu#.", b"#vVv#gg#uvvuuu#.", b".###.##.######..",
    ]),
    // 死亡时末影珍珠消失：翠色珠体左上保留月牙形亮斑，右侧缺口向外散成独立紫晶碎粒。
    ("ender_pearls_vanish_on_death", [
        b".....#####...Vl#", b"...##aAMMm#..vV#", b"..#aAAaMMmT#....", b".#aAWaMmmTT#.lV.",
        b".#AWaMmTTt#..vu.", b"#MaMMmTtt#..##..", b"#aMMmTttt#.#lv#.", b"#MMmTttTmM##vu#.",
        b"#MmTttTmMmT#..lv", b"#mTttTmMMmT#..vu", b".#TttmMMmTt#....", b".#ttmMMmTt#..lV#",
        b"..#tMmTTtt##.vu#", b"...##TtttTt#..v.", b".....######.....", b"................",
    ]),
    // 玩家定位栏：镶铜罗盘的红白磁针斜指右上，下方刻度槽中嵌入绿、黄、紫三枚玩家标记。
    ("locator_bar", [
        b"......####......", b"....##YyyG##....", b"...#YyGgggGg#...", b"..#yGbbbbbOrg#..",
        b"..#GbbSbbOorg#..", b"..#gbbbboRrbd#..", b"..#gbsbWrBsbx#..", b"..#gbbISbbbBx#..",
        b"..#dbISbbSbbg#..", b"...#gSbbbbBg#...", b"....##ggdg##....", b"..a...####...l..",
        b".#M#....y...#V#.", b"##m#####G####v##", b"#sMssBBByBBbblb#", b"################",
    ]),
];
