//! 名单保留原始数组与对象布局，仅替换被编辑字段。新增管理员必须明确指定权限。
use super::*;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    ops::Range,
};
use uuid::Uuid;

/// 本地像素伙伴只参与绘制，不代表游戏皮肤，也不随名单写回。
#[derive(Clone, Copy)]
pub(super) struct Buddy {
    animal: usize,
    scarf: usize,
}

impl Buddy {
    pub(super) fn paint(self, ui: &Ui, area: Rect) {
        // 名单和详情共用同一张纹理。缓存键只取五种面纹与七种围巾，数量不随服务器和人数增长。
        items::paint(ui, area, Color32::WHITE, || {
            let id = Id::new(("server-member-art", self.animal, self.scarf));
            let ctx = ui.ctx();
            if let Some(handle) = ctx.data(|data| data.get_temp::<TextureHandle>(id)) {
                return handle;
            }
            let handle = ctx.load_texture("server-member", self.pixels(), TextureOptions::NEAREST);
            ctx.data_mut(|data| data.insert_temp(id, handle.clone()));
            handle
        });
    }

    fn pixels(self) -> ColorImage {
        // 只描述半张脸，沿鼻尖镜像。每行八格，轮廓、眉斑、眼睛高光及耳廓各用独立色阶。
        // 狸猫的横向眼罩、赤狐的黑耳尖、白狐的冰蓝眼、熊猫的圆耳和小猫的虎斑各有独立剪影。
        let (face, fur, shade, mark, cheek, eye) = match self.animal {
            0 => (
                [
                    "..kkk...", ".kdddk..", ".kdppkkk", ".kddffff", ".kffffss", "kffccccf",
                    "kfcddddc", "kddheddc", "kddeeddc", "ksddddcc", ".kccccce", "..kccccc",
                    "...kksss",
                ],
                0xc88a59,
                0x975636,
                0x58363a,
                0xffdfa7,
                0x181827,
            ),
            1 => (
                [
                    "kk......", "kdk.....", "kddk....", "kfppk.kk", "kfcpfkff", "kfffffff",
                    "ksfffffc", "kffheffc", "kcceefcc", "kccccccc", ".kccccce", "..kccccc",
                    "...kksss",
                ],
                0xf28736,
                0xc45225,
                0x573338,
                0xffeac2,
                0x322036,
            ),
            2 => (
                [
                    "...kk...", "..kffk..", ".kfsffkk", ".kfppfff", ".kfsffff", ".kffffff",
                    "kffffsff", "kffhedff", "ksfeedfc", "kccddccc", ".kccccce", "..kscccc",
                    "...kksss",
                ],
                0xecf6ff,
                0xadcbea,
                0x739dc8,
                0xffffff,
                0x254c88,
            ),
            3 => (
                [
                    ".kkkk...", "kddddk..", "kdddddkk", "kddkffff", ".kkfffff", ".kffffff",
                    "kffddfff", "kfdhedff", "kfdeedff", "kfdddffc", "kffpffce", ".kffffcc",
                    "..kkssss",
                ],
                0xfffcf2,
                0xc3cfdb,
                0x353449,
                0xebe1cd,
                0x101423,
            ),
            _ => (
                [
                    ".kk.....", ".kfk....", ".kpfkkkk", ".kppfsfd", ".kfffsfd", ".kffffff",
                    ".kdfffff", "kffhefff", "kdfeefcc", ".kfddccp", "ddkccccc", ".ddkcccd",
                    "...kksss",
                ],
                0xa5a2cd,
                0x7775a5,
                0x49476d,
                0xffefde,
                0x24223c,
            ),
        };
        // 围巾用亮边、暗面和一侧垂下的围结，深蓝与初雪主题均保留动物本身的颜色。
        let rgb = |hex: u32| {
            let [_, r, g, b] = hex.to_be_bytes();
            Color32::from_rgb(r, g, b)
        };
        let scarves = [
            0xff6364, 0x409dfa, 0x24c69b, 0xffad3c, 0xbd80fa, 0x27c3df, 0xf471ac,
        ];
        let fabric = rgb(scarves[self.scarf]);
        let colors = [0x302739, fur, shade, mark, cheek, eye, 0xffffff, 0xff9694].map(rgb);
        // 将面纹和围巾写入一张透明像素图，滚动名单时只需为每个可见头像绘制一个矩形。
        let mut image = ColorImage::filled([16, 16], Color32::TRANSPARENT);
        let mut pixel = |x: usize, y: usize, color: Color32| image[(x, y)] = color;
        for (y, row) in face.iter().enumerate() {
            for (x, symbol) in row.bytes().enumerate() {
                if let Some(i) = b"kfsdcehp".iter().position(|&s| s == symbol) {
                    pixel(x, y, colors[i]);
                    pixel(15 - x, y, colors[i]);
                }
            }
        }
        let highlight = fabric.lerp_to_gamma(Color32::WHITE, 0.24);
        let shadow = fabric.lerp_to_gamma(colors[0], 0.36);
        for x in 3..13 {
            pixel(x, 13, highlight);
            pixel(x, 14, if x == 9 || x == 3 { shadow } else { fabric });
        }
        for x in 4..12 {
            pixel(x, 15, shadow);
        }
        pixel(12, 15, fabric);
        pixel(13, 15, shadow);
        image
    }
}

#[derive(Clone, Default, PartialEq)]
struct Form {
    name: String,
    uuid: String,
    level: Option<u8>,
    bypass: Option<bool>,
}

impl Form {
    fn validate(&self, ops: bool) -> Result<Uuid> {
        ensure!(
            (1..=16).contains(&self.name.len())
                && self
                    .name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_'),
            "玩家名限 1 至 16 个英文字母、数字或下划线。"
        );
        let uuid = Uuid::parse_str(&self.uuid).context("请输入完整 UUID。")?;
        ensure!(
            !uuid.is_nil() && matches!(self.uuid.len(), 32 | 36),
            "请输入有效的玩家 UUID。"
        );
        if ops {
            ensure!(matches!(self.level, Some(1..=4)), "请选择 1 至 4 级权限。");
            ensure!(self.bypass.is_some(), "请选择是否允许满员时加入。");
        }
        Ok(uuid)
    }

    // 只有用户改动或新增的字段才采用规范格式，原来的大小写和转义不受影响。
    fn values(&self, ops: bool) -> Result<BTreeMap<&'static str, Value>> {
        let uuid = self.validate(ops)?;
        let mut values = BTreeMap::from([
            ("name", Value::from(self.name.as_str())),
            ("uuid", Value::from(uuid.hyphenated().to_string())),
        ]);
        if ops {
            values.insert("level", Value::from(self.level));
            values.insert("bypassesPlayerLimit", Value::from(self.bypass));
        }
        Ok(values)
    }
}

struct Record {
    span: Range<usize>,
    fields: BTreeMap<String, Range<usize>>,
    original: Form,
    draft: Form,
}

#[derive(Default)]
pub(super) struct Players {
    ops: bool,
    records: Vec<Record>,
    selected: Option<usize>,
    new: Form,
    filter: String,
    confirm: bool,
    error: String,
    generation: u64,
}

/// 先验证完整 JSON，再借助流式解析器提取每个值的精确边界。字符串内的逗号和嵌套对象不会干扰定位。
fn skip(source: &str, at: &mut usize) {
    *at = source.len()
        - source[*at..]
            .trim_start_matches([' ', '\r', '\t', '\n'])
            .len();
}

fn token(source: &str, at: &mut usize) -> Result<Range<usize>> {
    skip(source, at);
    let start = *at;
    let mut input =
        serde_json::Deserializer::from_str(&source[start..]).into_iter::<serde::de::IgnoredAny>();
    input.next().context("名单 JSON 缺少字段。")??;
    *at += input.byte_offset();
    Ok(start..*at)
}

impl FileModel for Players {
    fn has_draft(&self) -> bool {
        // 新玩家表单切回已有成员后仍然保留，待确认的权限也属于尚未落盘的输入。
        self.new != Form::default()
            || self.records.iter().any(|record| record.draft != record.original)
    }
}

impl Players {
    pub(super) fn parse(source: &str, ops: bool) -> Result<Self> {
        let json = source.strip_prefix('\u{feff}').unwrap_or(source);
        serde_json::from_str::<serde::de::IgnoredAny>(json).context("名单 JSON 结构无效。")?;
        let mut at = source.len() - json.len();
        skip(source, &mut at);
        ensure!(source[at..].starts_with('['), "名单必须为 JSON 数组。");
        at += 1;
        skip(source, &mut at);
        let mut records = Vec::new();
        let mut names = HashSet::new();
        let mut ids = HashSet::new();
        while !source[at..].starts_with(']') {
            let start = at;
            ensure!(source[at..].starts_with('{'), "名单条目必须为对象。");
            at += 1;
            skip(source, &mut at);
            let mut fields = BTreeMap::new();
            while !source[at..].starts_with('}') {
                let key: String = serde_json::from_str(&source[token(source, &mut at)?])?;
                skip(source, &mut at);
                ensure!(source[at..].starts_with(':'), "名单字段缺少冒号。");
                at += 1;
                let span = token(source, &mut at)?;
                ensure!(fields.insert(key, span).is_none(), "名单条目含有重复字段。");
                skip(source, &mut at);
                if source[at..].starts_with(',') {
                    at += 1;
                    skip(source, &mut at);
                }
            }
            at += 1;
            let raw = |key: &str| -> Result<&str> {
                let span = fields
                    .get(key)
                    .with_context(|| format!("第 {} 项缺少 {key}。", records.len() + 1))?;
                Ok(&source[span.clone()])
            };
            let original = Form {
                name: serde_json::from_str(raw("name")?)?,
                uuid: serde_json::from_str(raw("uuid")?)?,
                level: if ops {
                    Some(serde_json::from_str(raw("level")?)?)
                } else {
                    None
                },
                bypass: if ops {
                    Some(serde_json::from_str(raw("bypassesPlayerLimit")?)?)
                } else {
                    None
                },
            };
            // 名字忽略大小写，UUID 按解析后的 128 位值比较，防止重复身份绕过检查。
            let uuid = original.validate(ops)?;
            ensure!(
                ids.insert(uuid) && names.insert(original.name.to_ascii_lowercase()),
                "玩家 {} 与名单中其他条目的名字或 UUID 重复。",
                original.name
            );
            records.push(Record {
                span: start..at,
                fields,
                draft: original.clone(),
                original,
            });
            skip(source, &mut at);
            if source[at..].starts_with(',') {
                at += 1;
                skip(source, &mut at);
            }
        }
        Ok(Self {
            ops,
            selected: (!records.is_empty()).then_some(0),
            records,
            ..Self::default()
        })
    }

    fn update(
        &mut self,
        file: &mut storage::Snapshot,
        remove: bool,
        running_dirs: &[library::DirectoryId],
    ) -> Result<()> {
        let mut next = file.source().to_owned();
        let selected = if let Some(i) = self.selected {
            let record = &self.records[i];
            if remove {
                // 移除一个对象和相邻的一个分隔符，剩余对象保持逐字节不变。
                let span = if let Some(after) = self.records.get(i + 1) {
                    record.span.start..after.span.start
                } else if i > 0 {
                    self.records[i - 1].span.end..record.span.end
                } else {
                    record.span.clone()
                };
                next.replace_range(span, "");
                i.min(self.records.len().saturating_sub(2))
            } else {
                // 由后至前替换，先修改长字符串也不会让靠前字段的偏移失效。
                let mut patches = Vec::new();
                for (key, value) in record.draft.values(self.ops)? {
                    let span = record.fields[key].clone();
                    if key == "uuid" && record.original.uuid == record.draft.uuid {
                        continue;
                    }
                    if serde_json::from_str::<Value>(&next[span.clone()])? != value {
                        patches.push((span, value.to_string()));
                    }
                }
                patches.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
                for (span, value) in patches {
                    next.replace_range(span, &value);
                }
                i
            }
        } else {
            let object = serde_json::to_string(&self.new.values(self.ops)?)?;
            if let Some(last) = self.records.last() {
                let before = &next[..last.span.start];
                let indent = before
                    .rsplit_once('\n')
                    .map(|(_, s)| s)
                    .filter(|s| s.trim().is_empty());
                let newline = if before.contains("\r\n") {
                    "\r\n"
                } else {
                    "\n"
                };
                let spacing = indent.map_or_else(String::new, |s| format!("{newline}{s}"));
                next.insert_str(last.span.end, &format!(",{spacing}{object}"));
            } else {
                let start = next.find('[').context("名单缺少数组。")? + 1;
                next.insert_str(start, &object);
            }
            self.records.len()
        };
        // 完整复验成功后才发布。冲突和验证失败时保留输入，允许修正或显式重新读取。
        let mut parsed = Self::parse(&next, self.ops)?;
        // 写入前再查本帧的目录占用；进程变动只在主线程的帧边界处理，提交内部还会重验磁盘身份。
        ensure!(
            !file.in_use(running_dirs),
            "请先停止该目录中的服务端再编辑名单。"
        );
        file.commit(next)?;
        parsed.selected = (!parsed.records.is_empty()).then_some(selected);
        // 原位修改保留控件 ID，用户按 Tab 后能在下一栏连续输入。增删会重排索引，必须隔离旧撤销栈。
        parsed.generation = if remove || self.selected.is_none() {
            self.generation.wrapping_add(1)
        } else {
            self.generation
        };
        parsed.filter = std::mem::take(&mut self.filter);
        if self.selected.is_some() {
            parsed.new = std::mem::take(&mut self.new);
        }
        *self = parsed;
        Ok(())
    }

    /// 只使用已经通过解析校验的原 UUID。按原名单每五人就近避重，筛选与换页不参与分配。
    fn buddy(&self, index: usize) -> Buddy {
        let mut used = [false; 5];
        let mut buddy = Buddy {
            animal: 0,
            scarf: 0,
        };
        for record in &self.records[index - index % 5..=index] {
            // 逐字节混合完整 UUID，连字符和十六进制大小写不影响结果。
            let id = Uuid::parse_str(&record.original.uuid).expect("名单 UUID 已在读取时校验");
            let seed = id.as_bytes().iter().fold(0_u32, |s, &b| {
                s.rotate_left(5).wrapping_mul(31).wrapping_add(u32::from(b))
            });
            let mut animal = (seed % 5) as usize;
            while used[animal] {
                animal = (animal + 1) % 5;
            }
            used[animal] = true;
            buddy = Buddy {
                animal,
                scarf: ((seed ^ (seed >> 8)) % 7) as usize,
            };
        }
        buddy
    }

    /// 画廊仅渲染当前页的真实成员。根据视口高度决定排数，保留外层唯一的纵向滚动区。
    fn gallery(&self, ui: &mut Ui, reset: bool) -> Option<usize> {
        let query = self.filter.trim().to_ascii_lowercase();
        let matched = (!query.is_empty()).then(|| {
            self.records
                .iter()
                .enumerate()
                .filter_map(|(i, record)| {
                    let player = &record.original;
                    (player.name.to_ascii_lowercase().contains(&query)
                        || player.uuid.to_ascii_lowercase().contains(&query))
                    .then_some(i)
                })
                .collect::<Vec<_>>()
        });
        let count = matched.as_ref().map_or(self.records.len(), Vec::len);
        if count == 0 {
            let empty = row(ui, 34.);
            line(
                ui,
                empty,
                t("无匹配玩家", "No matching players"),
                14.,
                false,
                MUTED,
                Align::Center,
            );
            return None;
        }
        // 矮窗只占一排，普通窗口允许两排。仅在需要翻页时为左右箭头留出独立的操作区。
        let width = ui.available_width();
        let viewport = ui.clip_rect().height();
        let roomy = width >= 580. && viewport >= 350.;
        let pitch = if roomy { 116. } else { 86. };
        let two_rows = if self.ops { 455. } else { 365. };
        let rows = if viewport >= two_rows { 2 } else { 1 };
        let paged = count > (width / pitch).floor() as usize * rows;
        let span = if paged { width - 76. } else { width };
        let columns = ((span / pitch).floor() as usize).max(1);
        let capacity = columns * rows;
        let last = (count - 1) / capacity;
        // 增删重排后用选中对象定位；有筛选时从第一项开始。页码不进入名单文件。
        let id = ui.id().with(("gallery", self.generation));
        let selected = self.selected.and_then(|i| match &matched {
            Some(indices) => indices.binary_search(&i).ok(),
            None => Some(i),
        });
        // 调整窗口后优先保留本页选中的伙伴。若用户正在浏览其他页，就保留原页首成员。
        let previous = ui.data(|data| data.get_temp::<(usize, usize)>(id));
        let anchor = match previous {
            _ if reset && matched.is_some() => 0,
            Some((start, len)) if !reset => selected
                .filter(|i| (start..start + len).contains(i))
                .unwrap_or(start),
            _ => selected.unwrap_or(0),
        };
        let mut page = (anchor / capacity).min(last);
        // 宽窗把空间分给伙伴和姓名，双排时收紧高度，给下方权限区留出位置。
        let height = if viewport < 240. {
            70.
        } else if roomy {
            let limit = if rows > 1 && count > columns {
                110.
            } else {
                144.
            };
            (viewport * 0.28).clamp(104., limit)
        } else {
            88.
        };
        if roomy {
            ui.add_space(12.);
        }
        let block = row(ui, count.div_ceil(columns).min(rows) as f32 * height);
        if paged {
            for (back, key, tip) in [
                (true, "back", t("上一页", "Previous page")),
                (false, "forward", t("下一页", "Next page")),
            ] {
                let center = if back {
                    block.left_center() + vec2(17., 0.)
                } else {
                    block.right_center() - vec2(17., 0.)
                };
                let enabled = if back { page > 0 } else { page < last };
                let hint = format!("{tip}  ·  {}/{}", page + 1, last + 1);
                if widgets::tool(ui, centered(center, 34.), key, &hint, Tone::Tab, enabled) {
                    page = if back { page - 1 } else { page + 1 };
                    ui.ctx().request_repaint();
                }
            }
        }
        ui.data_mut(|data| data.insert_temp(id, (page * capacity, capacity)));
        let slot = (span / columns.min(count) as f32).min(if roomy { 156. } else { 112. });
        let size = (height - 34.)
            .min(slot - 20.)
            .min(if roomy { 88. } else { 52. });
        let shown = capacity.min(count - page * capacity);
        // 翻页维持箭头和资料区的位置。末页按实际行数垂直居中，末行单独计算起点。
        let top = block.center().y - shown.div_ceil(columns) as f32 * height * 0.5;
        let mut next = None;
        for n in 0..shown {
            let index = page * capacity + n;
            let i = matched.as_ref().map_or(index, |indices| indices[index]);
            let player = &self.records[i].original;
            let row_len = (shown - n / columns * columns).min(columns);
            let x = block.center().x + ((n % columns) as f32 - row_len as f32 * 0.5) * slot;
            let area = rect(x, top + (n / columns) as f32 * height, slot, height);
            if !ui.is_rect_visible(area) {
                continue;
            }
            // 只用已落盘的 UUID 决定头像。编辑中的半截 UUID 不会改变名单中的标识。
            let tip = format!("{}\n{}", player.name, player.uuid);
            let response = tile(
                ui,
                area,
                ("member", self.generation, i),
                &player.name,
                &tip,
                Some(i) == self.selected,
                |center, _| self.buddy(i).paint(ui, centered(center, size)),
            );
            if response.clicked() {
                next = Some(i);
            }
        }
        if roomy {
            ui.add_space(10.);
        }
        next
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        mut bar: Rect,
        file: &mut storage::Snapshot,
        running_dirs: &[library::DirectoryId],
    ) -> Result<()> {
        // 名单归整个服务端目录，不归此处选中的某一个启动入口。
        let running = file.in_use(running_dirs);
        if running && self.records.is_empty() {
            // 停服才能编辑。空名单使用无人物的雪岛与只读提示。
            let area = row(ui, (ui.clip_rect().height() - 68.).clamp(80., 180.));
            stage(ui, area, None, if self.ops { "shield" } else { "user" });
            let caption = row(ui, 24.);
            line(
                ui,
                caption,
                t("名单为空", "Empty list"),
                14.,
                false,
                MUTED,
                Align::Center,
            );
            return Ok(());
        }
        // 新建和删除分两个阶段：先进入草稿或确认状态，再由用户明确加入或移除。
        // 全部按钮占用固定工具位，确认时不改变下方表单的高度，避免误点正在编辑的行。
        let mut add = false;
        let mut remove = false;
        let mut new_player = false;
        // 确认期间用原始姓名替换搜索框，筛选掉当前成员时也能核对真正要移除的对象。
        let confirming = self.confirm && !running && self.selected.is_some();
        if !running {
            if self.selected.is_none() {
                add = btn(
                    ui,
                    take_right(&mut bar, 34.),
                    "check",
                    "",
                    t("将此玩家加入名单", "Add this player"),
                    Tone::Primary,
                )
                .clicked();
            } else if let Some(index) = self.selected.filter(|_| confirming) {
                let cancel = take_right(&mut bar, 34.);
                let confirm = take_right(&mut bar, 34.);
                let player = &self.records[index].original;
                let question = format!("{} {}?", t("确认移除", "Remove"), player.name);
                middle_line(ui, bar, &question, 14., true, AMBER);
                ui.interact(bar, ui.id().with("removing-member"), Sense::hover())
                    .on_hover_text(format!("{question}\n{}", player.uuid));
                remove = btn(
                    ui,
                    confirm,
                    "check",
                    "",
                    t("确认移除", "Confirm removal"),
                    Tone::Stop,
                )
                .clicked();
                if btn(ui, cancel, "close", "", t("取消", "Cancel"), Tone::Tab).clicked() {
                    self.confirm = false;
                    ui.ctx().request_repaint();
                }
            } else {
                let trash = take_right(&mut bar, 34.);
                new_player = btn(
                    ui,
                    take_right(&mut bar, 34.),
                    "add",
                    "",
                    t("新增玩家", "New player"),
                    Tone::Primary,
                )
                .clicked();
                if btn(
                    ui,
                    trash,
                    "trash",
                    "",
                    t("从名单移除", "Remove from list"),
                    Tone::Tab,
                )
                .clicked()
                {
                    self.confirm = true;
                    ui.ctx().request_repaint();
                }
            }
        }
        // 只有一人时直接展示其可操作资料；新增模式下仍能点回原成员，保留未完成的新草稿。
        let mut target = self.selected;
        if self.records.len() > 1 || !self.filter.is_empty() {
            let search_box = bar.with_max_x(bar.right().min(bar.left() + 410.));
            let changed = !confirming
                && search_field(
                    ui,
                    search_box,
                    "filter",
                    &mut self.filter,
                    t("玩家名或 UUID", "Name or UUID"),
                    true,
                )
                .changed();
            if let Some(index) = self.gallery(ui, changed) {
                target = Some(index);
            }
        } else if self.selected.is_none() {
            let label = if self.ops {
                t("新增管理员", "New operator")
            } else {
                t("新增玩家", "New player")
            };
            line(ui, bar, label, 15., true, TEXT, Align::Min);
            if !self.records.is_empty() {
                target = self.gallery(ui, false);
            }
        }
        if new_player {
            target = None;
        }
        let ops = self.ops;
        let selected = self.selected;
        // 详情跟随实际选中项，校验未通过时仍展示原伙伴。新增草稿不分配头像。
        let buddy = selected.map(|i| self.buddy(i));
        let (draft, original) = if let Some(i) = selected {
            let record = &mut self.records[i];
            (&mut record.draft, Some(&record.original))
        } else {
            (&mut self.new, None)
        };
        // 同一玩家原位写回时使用稳定 ID，增删后的撤销记录继续由 generation 隔离。
        let profile = ui.push_id((selected, self.generation), |ui| {
            draft.draw(ui, buddy, ops, running)
        });
        let mut submit = profile.inner;

        // 已有管理员的权限变动先留在草稿中。确认前阻止切换触发自动写回，取消只撤回权限字段。
        if !running
            && !remove
            && let Some(old) = original
            && (old.level != draft.level || old.bypass != draft.bypass)
        {
            self.confirm = false;
            let mut area = row(ui, 34.);
            let accept = take_right(&mut area, 38.);
            let cancel = take_right(&mut area, 34.);
            line(
                ui,
                area,
                t("确认更改权限？", "Change permissions?"),
                14.,
                true,
                AMBER,
                Align::Max,
            );
            let revert = btn(
                ui,
                cancel,
                "close",
                "",
                t("撤销权限更改", "Discard permission changes"),
                Tone::Tab,
            );
            let apply = btn(
                ui,
                accept,
                "check",
                "",
                t("确认更改权限", "Confirm permission changes"),
                Tone::Primary,
            );
            if revert.clicked() {
                draft.level = old.level;
                draft.bypass = old.bypass;
                submit = true;
            } else if apply.clicked() {
                submit = true;
            } else {
                if submit || target != selected {
                    ui.scroll_to_rect(accept, None);
                }
                target = selected;
                submit = false;
            }
        }
        if !self.error.is_empty() {
            ui.add(
                Label::new(RichText::new(&self.error).color(ERROR))
                    .wrap()
                    .selectable(true),
            );
        }
        if !running {
            // 首次校验失败后输入框可能已失焦。每次切换都重新检查当前记录，
            // 先以原下标完成校验和写入，避免下一条记录写回时重建名单并丢掉原草稿。
            let edited = (submit || target != self.selected)
                && self
                    .selected
                    .is_some_and(|i| self.records[i].draft != self.records[i].original);
            if add || remove || edited {
                ui.ctx().request_repaint();
                if let Err(error) = self.update(file, remove, running_dirs) {
                    // 本次切换请求到此结束。保留错误、原下标和全部字段，修正后再操作。
                    self.error = format!("{error:#}");
                    ui.scroll_to_cursor(Some(Align::Max));
                    return Ok(());
                }
                if add || remove {
                    return Ok(());
                }
            } else if submit && self.selected.is_some() && !self.error.is_empty() {
                // 手动还原为原记录时无需写盘，也不再展示此前的校验错误。
                self.error.clear();
                ui.ctx().request_repaint();
            }
        }
        if target != self.selected {
            // 点击矮窗里可见的头像时，让资料区进入视口；键入或翻页不自动移动外层滚动位置。
            ui.scroll_to_rect(profile.response.rect, None);
            self.selected = target;
            self.confirm = false;
            self.error.clear();
            ui.ctx().request_repaint();
        }

        Ok(())
    }
}

#[cfg(test)]
#[test]
fn roster_rejects_other_core_in_same_directory() -> Result<()> {
    let root = tempfile::tempdir()?;
    let other = tempfile::tempdir()?;
    let (_guard, occupied) = identify_directory(root.path())?;
    let (_unrelated, different) = identify_directory(other.path())?;
    // 模拟另一核心使用本目录；名单由独立快照打开，不能依靠当前登记项是否有进程判断。
    for (name, ops) in [("whitelist.json", false), ("ops.json", true)] {
        let mut file = storage::Snapshot::open(root.path(), name)?;
        let mut players = Players::parse(file.source(), ops)?;
        players.new = Form {
            name: "Alex".into(),
            uuid: Uuid::new_v4().to_string(),
            level: ops.then_some(2),
            bypass: ops.then_some(false),
        };
        assert!(players.update(&mut file, false, &[occupied]).is_err());
        assert!(!root.path().join(name).exists());
        // 另一目录独立运行不影响当前名单，同一个草稿应能正常写入。
        players.update(&mut file, false, &[different])?;
        assert!(root.path().join(name).is_file());
    }
    Ok(())
}

impl Form {
    fn draw(&mut self, ui: &mut Ui, buddy: Option<Buddy>, ops: bool, running: bool) -> bool {
        // 雪岛和两行资料共用一个水平区域。宽窗收拢到中央，窄窗优先保证 UUID 有足够输入空间。
        let viewport = ui.clip_rect().height();
        let roomy = buddy.is_some() && ui.available_width() >= 580. && viewport >= 350.;
        let height = if viewport < 240. {
            84.
        } else if roomy {
            (viewport * 0.32).clamp(136., 178.)
        } else {
            112.
        };
        let area = row(ui, height);
        let strip = Rect::from_center_size(area.center(), vec2(area.width().min(780.), height));
        // 姓名和 UUID 沿用同一块分组底，透出外层玻璃，不改变头像和输入区域的分配。
        ui.painter().rect_filled(strip, CORNER_RADIUS, group_fill(PANEL));
        let area = strip.shrink2(vec2(10., 0.));
        let image_width = if roomy {
            (area.width() * 0.31).min(236.)
        } else {
            (area.width() * 0.23).clamp(80., 150.)
        };
        let image = area.with_max_x(area.left() + image_width);
        stage(ui, image, buddy, if ops { "shield" } else { "user" });
        let left = image.right() + 6.;
        let offset = if roomy { 25. } else { 21. };
        // 运行时信息仍可一键复制，但不会生成编辑草稿。停服时让单行框自行水平滚动，保留完整输入。
        let inputs = [
            ("name", "user", t("玩家名", "Player name"), &mut self.name),
            ("uuid", "tag", "UUID", &mut self.uuid),
        ]
        .map(|(key, symbol, label, value)| {
            let y = area.center().y + if key == "name" { -offset } else { offset };
            let icon = centered(pos2(left + 10., y), 18.);
            glyph(ui, symbol, icon, MINT);
            ui.interact(icon, ui.id().with(("hint", key)), Sense::hover())
                .on_hover_text(label);
            let cell = rect(left + 27., y - 17., area.right() - left - 27., 34.);
            if running {
                let tip = format!("{}  {label}\n{value}", t("复制", "Copy"));
                let response = hit(ui, cell, key, &tip);
                row_highlight(ui, response.id, cell, response.hovered(), HOVER);
                if response.clicked() {
                    ui.ctx().copy_text(value.clone());
                }
                let name = key == "name";
                middle_line(
                    ui,
                    cell,
                    value,
                    if name { 17. } else { 14. },
                    name,
                    if name { TEXT } else { MUTED },
                );
                response
            } else {
                let id = ui.id().with(("member-field", key));
                let input = ui.place(
                    cell,
                    TextEdit::singleline(value)
                        .id(id)
                        .hint_text(label)
                        .min_size(vec2(0., 32.))
                        .vertical_align(Align::Center)
                        .desired_width(cell.width()),
                );
                let tip = if value.is_empty() {
                    label.to_owned()
                } else {
                    format!("{label}\n{value}")
                };
                input.on_hover_text(tip)
            }
        });
        let mut submit = false;
        if ops {
            // 四级权限都要明确选择；新玩家的满员豁免保持未配置，沿用原有独立校验。
            let mut body = ui.new_child(
                UiBuilder::new().id_salt("privileges").max_rect(
                    ui.available_rect_before_wrap()
                        .with_min_x(area.left())
                        .with_max_x(area.right()),
                ),
            );
            if running {
                body.disable();
            }
            field(
                &mut body,
                t("权限等级", "Permission level"),
                "level",
                |ui| {
                    let area = row(ui, 34.);
                    let width = (area.width() / 4.).min(57.);
                    for level in 1..=4u8 {
                        let x = area.left() + width * f32::from(level - 1);
                        let target = rect(x, area.top(), width - 3., 34.);
                        let active = self.level == Some(level);
                        let tip = format!("{} {level}", t("权限等级", "Permission level"));
                        let tone = if active { Tone::Active } else { Tone::Tab };
                        if btn(ui, target, "shield", &level.to_string(), &tip, tone).clicked()
                            && !active
                        {
                            self.level = Some(level);
                            submit = true;
                        }
                    }
                },
            );
            if let Some(value) = field(
                &mut body,
                t("满员时允许加入", "Bypass player limit"),
                "bypassesPlayerLimit",
                |ui| boolean(ui, self.bypass, t("满员时允许加入", "Bypass player limit")),
            ) {
                self.bypass = Some(value);
                submit = true;
            }
            ui.advance_cursor_after_rect(body.min_rect());
        }
        // 最后统一检查失焦；从玩家名直接点击 UUID，仍会在本帧捕获前一个输入的焦点变化。
        submit || inputs.iter().any(|input| input.lost_focus())
    }
}
