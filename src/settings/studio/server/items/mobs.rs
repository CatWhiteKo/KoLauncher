#[rustfmt::skip]
pub(super) const ICONS: &[(&str, [&[u8; 16]; 16])] = &[
    // 宽恕死亡玩家：金色光环中间留空，白翼向两侧展开，红心从左上反光逐渐收至暗红心尖。
    ("forgive_dead_players", [
        b"....########....", b"...#YyyGGGGg#...", b"...#g######d#...", b"....#YyGGGg#....",
        b"##...######...##", b"#W##.##..##.##I#", b"#IWI#OO##Oo#WIS#", b"#SI#OWoooooR#IS#",
        b".#I#OOooooRr#I#.", b"#WI#ooRRRRrr#IS#", b"#ISs#RRRRrr#SsB#", b".##IS#RRRr#Ss##.",
        b"..#SsB#Rr#sBB#..", b"...###.##.###...", b"................", b"................",
    ]),
    // 全域愤怒：灰狼双耳竖起，黑眉向鼻梁压低，两颗白牙从暗红口腔两侧露出。
    ("universal_anger", [
        b".####......####.", b"#ISsB#....#SsBB#", b"#SOps######spOB#", b"#sppSIIISSSsppB#",
        b"#BSIISSSSSSSSsB#", b"#S###SSSSss###s#", b"#sOY###ss###Yos#", b"#sRRoR#ss#RoRRB#",
        b"#BsxxSIIIIssxsB#", b".#sSIW####ISSB#.", b".#SIIS#bb#SSss#.", b".#BsW######WsB#.",
        b"..#BWrxrrxrWB#..", b"...#bxRooRxb#...", b"....#BssssB#....", b".....######.....",
    ]),
    // 生物掉落：烤肉斜搭在象牙色骨柄上，焦皮包住橙红肉面，右下角留一颗发光的经验球。
    ("mob_drops", [
        b"........#####...", b"......##OooRg#..", b".....#OWOOoRgG#.", b"....#OOooodRRGg#",
        b"....#OooRdgRRrd#", b"...#goRdgGRRrrx#", b"...#GgdgGRRrrx#.", b"...#gGgRRrrxx#..",
        b"....#dRrrxx##...", b"..##fc#xx##.##..", b".#WfcP###..#hN#.", b"#WfcP#....#HWhN#",
        b"#fcCc#....#hhNn#", b".##Wf#.....#Nn#.", b"..#Cc#......##..", b"...##...........",
    ]),
    // 生成生物：粉色斑点刷怪蛋上窄下宽，蛋壳中央嵌一张猪脸，浅粉鼻盘突出两格深色鼻孔。
    ("spawn_mobs", [
        b"......####......", b".....#fCOO#.....", b"....#fWCOoo#....", b"...#OfCOOrrR#...",
        b"..#OoOOOORrRo#..", b"..#ooOOOOOOOo#..", b".#OOW#OOOO#WOo#.", b".#OOI#OOOO#IOo#.",
        b".#OOOOrrrrOOoo#.", b"#OOOoOCCCCOoooR#", b"#oRooOxOOxOooRR#", b"#RrRooOOOOooRrR#",
        b"#RrRoorrrrooRrr#", b".#RoooRRooRRrr#.", b"..##RRRrrrxx##..", b"....########....",
    ]),
    // 生成怪物：僵尸方头以黄绿碎斑表现腐皮，眼窝下沉，青蓝破领在下巴两侧露出。
    ("spawn_monsters", [
        b"..############..", b".#HhhNNhhNNNnn#.", b".#hhNNNNNnnNnn#.", b".#NNhnNNnnNNnt#.",
        b".#hNNNNNNNNnnt#.", b".#NNnnnNNnnnnt#.", b".#N####NN####n#.", b".#n#bb#nn#bb#t#.",
        b".#Nnnnnttnnnnt#.", b".#NNNnttttnnnt#.", b".#nNnt###ttnnt#.", b".#nnntttttnnnt#.",
        b"..##nnnnnttt##..", b".#FE########eJ#.", b"#EEeeJttttJeeJJ#", b"################",
    ]),
    // 生成幻翼：靛蓝翼膜沿银蓝翼骨向下分叉，中央亮绿双眼朝前，细长尾尖从两翼间垂下。
    ("spawn_phantoms", [
        b".#............#.", b"#S#..........#S#", b"#IS##......##Ss#", b"#sSSe######eSsB#",
        b"#BseeJSSSSJeeJB#", b"#JeJJjBBBBjJJeJ#", b"#JeJj######jJeJ#", b"#jJjb#bbbb#bjJj#",
        b"#j#j#Hh##hH#j#j#", b"#B#B#nn##nn#B#B#", b"#s##.#bssb#.##s#", b"##....#BB#....##",
        b"......#sB#......", b"......#eJ#......", b".......#j#......", b"........#.......",
    ]),
    // 生成巡逻队：不祥旗挂在铜头横杆上，青灰旗面织出灾厄村民的连眉、碧眼和长鼻，底边破开。
    ("spawn_patrols", [
        b"......####......", b".....#YyGg#.....", b".#####Gggd#####.", b"#YyGcPPPPPPpGyg#",
        b"#gd##########dg#", b".##FSEEEEEesB##.", b"..#SbbSSSSbbB#..", b"..#Sb######bB#..",
        b"..#sbAmssmAbB#..", b"..#sBBIIsBBBB#..", b"..#SBbSSsbbBs#..", b"..#SsBssBBBBs#..",
        b"..#EBbbbbbbBJ#..", b"..#eJJj##jJJe#..", b"..#Jj##..##jJ#..", b"..###......###..",
    ]),
    // 生成流浪商人：宝蓝兜帽绕一圈金边，帽檐压住绿眼，棕色长鼻垂在红围巾前。
    ("spawn_wandering_traders", [
        b".....######.....", b"....#EeJJJJ#....", b"...#EeJJjjjJ#...", b"..#SeJJJJJJjJ#..",
        b"..#eyyyyGGGgj#..", b".#eGgcPPPPpgGJ#.", b".#JGp######pGJ#.", b".#JgAmcPPcmAgJ#.",
        b".#JgPPccccPpgj#.", b".#jgppcPPpppdj#.", b".#jjxdcPPpdxjj#.", b"..#RoocPPpRRr#..",
        b".#e#RRpPPdrr#J#.", b"#eJG#rddddr#GJj#", b"#JJjg##rr##gjjj#", b".##############.",
    ]),
    // 生成监守者：两侧青色触须逐级弯入深靛头颅，无眼面孔下张开黑口，胸骨包围发光的灵魂。
    ("spawn_wardens", [
        b".##..........##.", b"#AF#........#FA#", b"#Em#..####..#mE#", b"#Tm###TmmT###mT#",
        b".#EmTttttttTmE#.", b"##TmttbbbbttmT##", b"#FETtb####btTEF#", b".##tt######tt##.",
        b"..#bt######tb#..", b"..#bbt####tbb#..", b".##bbbttttbbb##.", b"#sIB##bbbb##BIs#",
        b"#bSIStmFFmtSISb#", b"#tbbSTFAAFtSbbt#", b".#bIStmEEmtSIb#.", b"..############..",
    ]),
    // 袭击：弯曲的号角从右下卷回左侧，朱红束带箍住镶金喇叭口，三簇金色声芒向外迸开。
    ("raids", [
        b"........y...##..", b".....G..G..#Yy#.", b"....gyG...#YgGg#", b"........##yGggd#",
        b"....gG.#fC#Ggdd#", b"......#fCcP#gd#.", b".....#oOCcPp##..", b".....#RooCPpx#..",
        b".##..#CrRopd#...", b"#f#..#ccrRdx#...", b"#C###fCcPxx#....", b"#cCffCcPpd#.....",
        b".#cCcPPpd#......", b"..#PPpdx#.......", b"...#####........", b"................",
    ]),
    // 实体挤压上限：白羊与金羊从后排左右探头，粉羊挤在正前方，三层羊毛用冷暖色错开。
    ("max_entity_cramming", [
        b"..####....####..", b".#WWII#..#YyyG#.", b"#WffffI##YGyyGG#", b"#IfcccS##ycccfg#",
        b"#I#cc#S##y#cc#g#", b"#ScOOpS##GcOOpd#", b"#sSppS####gppgd#", b".#sS##COOO##gd#.",
        b"..##OCOOOOoo##..", b"..#OOOffffOoo#..", b"..#OoCccccCoo#..", b"..#oO#CccC#oR#..",
        b"..#RoCOOOOcoR#..", b"...#RoPppPoR#...", b"....#RrrrrR#....", b".....######.....",
    ]),
    // 生物爆炸掉落衰减：橙黄爆焰托起一颗崩裂的青钻，右半切面逐级碎成悬空的晶屑。
    ("mob_explosion_drop_decay", [
        b"......##........", b"..##..#y#...##..", b"..#o###Yy#.#G#..", b"..#RGyYWW##yg#..",
        b"...#GYWWWYyG#...", b"###gYWWfWWYGg###", b"#oGyYW###fYyyGo#", b".#rGY#AFF#fGgr#.",
        b"..#y#WFEE#Y#E#..", b".#G#AFFEe##.##..", b"#og#EEeeJ#..#F#.", b"###.#eJe#.#E##..",
        b".....#JJ#..#..e.", b"......#j#...J...", b".......#..e.....", b"................",
    ]),
    // 刷怪笼生效：蓝钢笼顶开出透光方孔，四根立柱把跃动的金橙火苗围在笼内，底座以铆钉压边。
    ("spawner_blocks_work", [
        b"...##########...", b"..#SsBBsBBsBs#..", b".#Is##sB##sB#B#.", b"#SIsssSSssSSssB#",
        b"#s##BB#####BB#B#", b"#B#.sB..#.sB.#B#", b"#s#.B#.#y#B#.#s#", b"#B#.sB#YG#sB.#B#",
        b"#s#GB#GYygB#G#s#", b"#B#gB#yWYysBg#B#", b"#s#rB#gYyGB#r#s#", b"#B#oB#oGgosBo#B#",
        b"#s##B##rr#BB##s#", b"#ISssSssssSssSs#", b"#BbbbbBBBBbbbbB#", b".##############.",
    ]),
];
