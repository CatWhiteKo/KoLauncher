//! Java 版磁盘 NBT 采用大端字节序和修改版 UTF-8。按标签边界读取，不把整份存档展开到内存树中。
//! 编辑区块或服务器时仅改动指定字段或列表顺序，其余载荷（包括未知模组标签）逐字节保留。
use anyhow::{Context, Result, bail, ensure};
use simd_cesu8::mutf8;

// 沿用世界数据的解压上限。大量短字段还会占用额外的切片索引空间，因此单独限制直接成员数。
const MAX_NBT_BYTES: usize = 32 * 1024 * 1024;
const MAX_COMPOUND_FIELDS: usize = 65_536;

/// 每次解析只借用已限制大小的缓冲。元素数量不可信，不能据此分配大块空间。
struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n).context("NBT 文件内容不完整。")?;
        self.0 = tail;
        Ok(head)
    }

    fn bytes<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().context("NBT 数字长度无效。")
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.bytes::<1>()?[0])
    }
    fn count(&mut self) -> Result<usize> {
        usize::try_from(i32::from_be_bytes(self.bytes()?)).context("NBT 列表长度无效。")
    }

    fn string(&mut self) -> Result<&'a [u8]> {
        let n = u16::from_be_bytes(self.bytes()?) as usize;
        self.take(n)
    }

    /// 不解析无需展示的标签值。对变长序列逐个验证，深度上限防止畸形的世界数据耗尽线程栈。
    fn skip(&mut self, kind: u8, depth: u8) -> Result<()> {
        ensure!(depth < 96, "NBT 嵌套过深。");
        match kind {
            1..=6 => {
                self.take([0, 1, 2, 4, 8, 4, 8][kind as usize])?;
            }
            7 | 11 | 12 => {
                let unit = match kind {
                    7 => 1,
                    11 => 4,
                    _ => 8,
                };
                let n = self
                    .count()?
                    .checked_mul(unit)
                    .context("NBT 数组长度溢出。")?;
                self.take(n)?;
            }
            8 => {
                self.string()?;
            }
            9 => {
                let element = self.byte()?;
                let count = self.count()?;
                ensure!(
                    count <= self.0.len() && element <= 12,
                    "NBT 列表类型或长度无效。"
                );
                for _ in 0..count {
                    self.skip(element, depth + 1)?;
                }
            }
            10 => loop {
                let t = self.byte()?;
                if t == 0 {
                    break;
                }
                self.string()?;
                self.skip(t, depth + 1)?;
            },
            _ => bail!("不支持的 NBT 标签类型 {kind}。"),
        }
        Ok(())
    }
}

/// 查找完整复合标签中的命名成员，返回原始载荷切片，名称始终用 ASCII 常量匹配。
#[derive(Clone, Copy)]
pub(super) struct Tag<'a> {
    kind: u8,
    data: &'a [u8],
}

impl<'a> Tag<'a> {
    pub fn root(bytes: &'a [u8]) -> Result<Self> {
        let mut input = Cursor(bytes);
        ensure!(input.byte()? == 10, "NBT 根标签不是复合类型。");
        input.string()?;
        let data = input.0;
        input.skip(10, 0)?;
        ensure!(input.0.is_empty(), "NBT 根标签之后有额外数据。");
        Ok(Self { kind: 10, data })
    }

    fn visit(&self, mut field: impl FnMut(&'a [u8], Self, &'a [u8]) -> Result<()>) -> Result<()> {
        ensure!(self.kind == 10, "NBT 字段不是复合类型。");
        let mut input = Cursor(self.data);
        loop {
            let start = input.0;
            let kind = input.byte()?;
            if kind == 0 {
                break;
            }
            let name = input.string()?;
            let payload = input.0;
            input.skip(kind, 0)?;
            let tag = Self {
                kind,
                data: &payload[..payload.len() - input.0.len()],
            };
            field(name, tag, &start[..start.len() - input.0.len()])?;
        }
        Ok(())
    }

    pub fn get(&self, name: &str) -> Result<Option<Self>> {
        let mut found = None;
        self.visit(|key, tag, _| {
            if key == name.as_bytes() {
                ensure!(found.is_none(), "NBT 中的 {name} 重复。");
                found = Some(tag);
            }
            Ok(())
        })?;
        Ok(found)
    }

    /// 只提取规则表的直接成员，保留原始大小写、命名空间及 disable 类规则的原始方向。
    pub(super) fn game_rules(self, typed: bool) -> Result<std::collections::HashMap<String, String>> {
        let mut rules = std::collections::HashMap::new();
        self.visit(|key, tag, _| {
            // 沿用数据包列表的条目上限，防止大量短标签在构造哈希表时放大内存占用。
            ensure!(rules.len() < 16_384, "游戏规则条目过多。");
            let name = mutf8::decode(key)
                .map_err(|_| anyhow::anyhow!("游戏规则名称编码无效。"))?
                .into_owned();
            ensure!(!name.is_empty(), "游戏规则名称为空。");

            // 1.21.1 的字符串逐字保留。新版按标签区分布尔和整数，整数 0、1 仍是数值。
            let value = match (typed, tag.kind) {
                (false, 8) => tag.text()?,
                (true, 1) => match tag.number()? {
                    0 => "false".to_owned(),
                    1 => "true".to_owned(),
                    _ => bail!("游戏规则 {name} 的布尔值无效。"),
                },
                (true, 3) => tag.number()?.to_string(),
                _ => bail!("游戏规则 {name} 的存档类型无效。"),
            };

            // 同名成员不能静默覆盖。缺失的规则不写入表中，由界面保留未知状态。
            ensure!(rules.insert(name, value).is_none(), "存档中有重复的游戏规则。");
            Ok(())
        })?;
        Ok(rules)
    }

    pub fn text(self) -> Result<String> {
        ensure!(self.kind == 8, "NBT 文字类型无效。");
        Ok(mutf8::decode(Cursor(self.data).string()?)
            .map_err(|_| anyhow::anyhow!("NBT 文字编码无效。"))?
            .into_owned())
    }

    pub fn number(self) -> Result<i64> {
        let mut input = Cursor(self.data);
        Ok(match self.kind {
            1 => input.byte()? as i8 as i64,
            2 => i16::from_be_bytes(input.bytes()?) as i64,
            3 => i32::from_be_bytes(input.bytes()?) as i64,
            4 => i64::from_be_bytes(input.bytes()?),
            _ => bail!("NBT 数值类型无效。"),
        })
    }
}

/// 只编辑 Data.DataPacks 中两张字符串表。原版和加载器的标识一并读出，
/// 调用方只修改明确选中的 file/ 项，不能用磁盘目录的枚举结果重建整张表。
#[derive(Clone, PartialEq, Eq)]
pub(super) struct DataPacks {
    pub enabled: Vec<String>,
    pub disabled: Vec<String>,
}

impl DataPacks {
    fn section(bytes: &[u8]) -> Result<Tag<'_>> {
        Tag::root(bytes)?
            .get("Data")?
            .context("存档缺少 Data 标签。")?
            .get("DataPacks")?
            .context("存档还没有数据包记录，请先用目标版本进入世界并退出。")
    }

    /// Java 允许空列表使用 TAG_End，非空列表则必须逐项按修改版 UTF-8 解码。
    fn strings(list: Tag<'_>) -> Result<Vec<String>> {
        ensure!(list.kind == 9, "存档中的数据包列表类型无效。");
        let mut input = Cursor(list.data);
        let kind = input.byte()?;
        let count = input.count()?;
        ensure!(
            (kind == 8 || kind == 0 && count == 0) && count <= 16_384,
            "存档中的数据包条目类型或数量异常。"
        );
        let mut names = Vec::with_capacity(count);
        for _ in 0..count {
            names.push(
                mutf8::decode(input.string()?)
                    .map_err(|_| anyhow::anyhow!("数据包名称编码无效。"))?
                    .into_owned(),
            );
        }
        Ok(names)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let section = Self::section(bytes)?;
        let enabled = Self::strings(
            section.get("Enabled")?.context("存档缺少已启用数据包列表。")?,
        )?;
        let disabled = section
            .get("Disabled")?
            .map(Self::strings)
            .transpose()?
            .unwrap_or_default();
        Ok(Self { enabled, disabled })
    }

    /// 保留根名称、Data 及 DataPacks 的所有扩展字段。完成后再读回一次，
    /// 防止标签边界或列表编码错误传入最终的原子写入步骤。
    pub fn encode(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        let section = Self::section(bytes)?;
        let start = section.data.as_ptr() as usize - bytes.as_ptr() as usize;
        let mut out = bytes[..start].to_vec();
        section.visit(|key, _, raw| {
            if !matches!(key, b"Enabled" | b"Disabled") {
                out.extend_from_slice(raw);
            }
            Ok(())
        })?;
        for (key, names) in [("Enabled", &self.enabled), ("Disabled", &self.disabled)] {
            ensure!(names.len() <= 16_384, "数据包列表过长。");
            out.push(9);
            string(&mut out, key)?;
            out.push(8);
            out.extend((names.len() as i32).to_be_bytes());
            for name in names {
                string(&mut out, name).context("无法编码数据包名称。")?;
            }
        }
        out.push(0);
        out.extend_from_slice(&bytes[start + section.data.len()..]);
        ensure!(Self::parse(&out)? == *self, "数据包列表写入校验失败。");
        Ok(out)
    }
}

/// 缓存每个服务器的完整复合标签，普通排序不需要重新编码任何字符串。
#[derive(Clone, Default)]
pub(super) struct Entry {
    pub name: String,
    pub address: String,
    pub textures: Option<bool>,
    pub hidden: bool,
    pub icon: Option<String>,
    raw: Vec<u8>,
}

fn string(out: &mut Vec<u8>, s: &str) -> Result<()> {
    let encoded = mutf8::encode(s);
    let len = u16::try_from(encoded.len()).context("服务器名称或地址过长。")?;
    out.extend(len.to_be_bytes());
    out.extend_from_slice(&encoded);
    Ok(())
}
impl Entry {
    /// 修改地址时不能让客户端把旧服务器的资源包许可及行为准则授权沿用到新地址。
    pub fn update(
        &mut self,
        name: &str,
        address: &str,
        textures: Option<bool>,
        hidden: bool,
    ) -> Result<()> {
        let mut out = Vec::new();
        let changed = self.address != address;
        if !self.raw.is_empty() {
            Tag {
                kind: 10,
                data: &self.raw,
            }
            .visit(|key, _, full| {
                let replace = matches!(key, b"name" | b"ip" | b"hidden" | b"acceptTextures");
                if !(replace || changed && matches!(key, b"icon" | b"acceptedCodeOfConduct")) {
                    out.extend_from_slice(full);
                }
                Ok(())
            })?;
        }
        for (key, value) in [("name", name), ("ip", address)] {
            out.push(8);
            string(&mut out, key)?;
            string(&mut out, value)?;
        }
        for (key, value) in [
            ("hidden", hidden.then_some(true)),
            ("acceptTextures", textures),
        ] {
            if let Some(on) = value {
                out.push(1);
                string(&mut out, key)?;
                out.push(on as u8);
            }
        }
        out.push(0);
        self.raw = out;
        self.name = name.to_owned();
        self.address = address.to_owned();
        self.textures = textures;
        self.hidden = hidden;
        if changed {
            self.icon = None;
        }
        Ok(())
    }
}

/// 保留根名称和列表前后的附加字段。首次创建只写标准无名复合根和 servers 列表。
pub(super) struct List {
    prefix: Vec<u8>,
    suffix: Vec<u8>,
    pub entries: Vec<Entry>,
}
impl List {
    pub fn parse(bytes: Option<&[u8]>) -> Result<Self> {
        let data = bytes.unwrap_or(b"\x0a\0\0\x09\0\x07servers\x0a\0\0\0\0\0");
        let list = Tag::root(data)?
            .get("servers")?
            .context("找不到服务器列表。")?;
        ensure!(list.kind == 9, "服务器列表格式无效。");
        let start = list.data.as_ptr() as usize - data.as_ptr() as usize;
        let mut input = Cursor(list.data);
        let kind = input.byte()?;
        let count = input.count()?;
        ensure!(
            (kind == 10 || kind == 0 && count == 0) && count <= 16_384,
            "服务器列表类型或长度无效。"
        );
        let mut entries = Vec::new();
        for _ in 0..count {
            let record = input.0;
            input.skip(10, 0)?;
            let tag = Tag {
                kind: 10,
                data: &record[..record.len() - input.0.len()],
            };
            entries.push(Entry {
                name: tag.get("name")?.context("服务器没有名称。")?.text()?,
                address: tag.get("ip")?.context("服务器没有地址。")?.text()?,
                textures: tag
                    .get("acceptTextures")?
                    .map(Tag::number)
                    .transpose()?
                    .map(|v| v != 0),
                hidden: tag
                    .get("hidden")?
                    .map(Tag::number)
                    .transpose()?
                    .is_some_and(|v| v != 0),
                icon: tag.get("icon")?.and_then(|v| v.text().ok()),
                raw: tag.data.to_vec(),
            });
        }
        Ok(Self {
            prefix: data[..start].to_vec(),
            suffix: data[start + list.data.len()..].to_vec(),
            entries,
        })
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        ensure!(self.entries.len() <= 16_384, "服务器列表过长。");
        let mut out = self.prefix.clone();
        out.push(10);
        out.extend((self.entries.len() as i32).to_be_bytes());
        for row in &self.entries {
            out.extend_from_slice(&row.raw);
        }
        out.extend_from_slice(&self.suffix);
        Ok(out)
    }
}

#[cfg(test)]
#[test]
fn server_list_retains_custom_tags() -> Result<()> {
    // 覆盖 Java 补充平面字符、未知字段、隐藏服务器与截断输入，测试全程在内存中进行。
    let mut list = List::parse(None)?;
    let mut row = Entry::default();
    row.update("星球🌏", "localhost:25565", Some(false), true)?;
    row.raw.splice(0..0, *b"\x03\0\x03mod\0\0\0\x01");
    list.entries.push(row);
    let data = list.encode()?;
    assert!(List::parse(Some(&data[..data.len() - 1])).is_err());
    let mut list = List::parse(Some(&data))?;
    assert!(list.entries[0].name == "星球🌏" && list.entries[0].hidden);
    list.entries[0].update("世界", "localhost:25565", None, false)?;
    assert!(
        list.encode()?
            .windows(10)
            .any(|chunk| chunk == b"\x03\0\x03mod\0\0\0\x01")
    );
    Ok(())
}

/// 替换根复合的完整载荷。根名称可能含修改版 UTF-8，连同类型和长度前缀一起原样保留。
pub(in crate::settings::saves) fn with_root(bytes: &[u8], payload: &[u8]) -> Result<Vec<u8>> {
    // 先验证原根的边界，再从已验证的载荷长度反推头部长度，避免误把原字段当成根名的一部分。
    ensure!(bytes.len() <= MAX_NBT_BYTES, "原始 NBT 超过 32 MiB。");
    let root = Tag::root(bytes)?;
    let header = &bytes[..bytes.len() - root.payload().len()];
    ensure!(
        payload.len() <= MAX_NBT_BYTES - header.len(),
        "改写后的 NBT 超过 32 MiB。"
    );

    // 只分配一次。按完整文件重新验证嵌套深度、结束标签和尾部，不能把多条记录拼成一个根。
    let mut out = Vec::with_capacity(header.len() + payload.len());
    out.extend_from_slice(header);
    out.extend_from_slice(payload);
    Tag::root(&out)?;
    Ok(out)
}

/// 地图只借用一次解压缓冲中的切片，不为每个区段展开完整的方块树。
impl<'a> Tag<'a> {
    /// 返回磁盘上的标签类型，便于区分区块调色板、索引数组和复合记录。
    pub(in crate::settings::saves) fn kind(self) -> u8 {
        self.kind
    }

    /// 不含类型和名称。列表及数组保留自身的头部，复合保留末尾的 TAG_End。
    pub(in crate::settings::saves) fn payload(self) -> &'a [u8] {
        self.data
    }

    /// 按磁盘顺序借用直接成员。名称不解码、不去重，模组自定义名称也能逐字节传递。
    pub(in crate::settings::saves) fn entries(self) -> Result<Vec<(&'a [u8], Self)>> {
        ensure!(self.data.len() <= MAX_NBT_BYTES, "NBT 复合载荷过大。");
        let mut entries = Vec::new();
        self.visit(|name, tag, _| {
            // 只为实际遇到的成员增长索引，不按载荷长度预分配，也不复制字段内容。
            ensure!(entries.len() < MAX_COMPOUND_FIELDS, "NBT 复合成员过多。");
            entries.push((name, tag));
            Ok(())
        })?;
        Ok(entries)
    }

    /// 在原位置替换或移除命名字段，缺失的新字段按参数顺序追加。返回含 TAG_End 的无头复合载荷。
    pub(in crate::settings::saves) fn rewrite(
        self,
        fields: &[(&str, Option<(u8, &[u8])>)],
    ) -> Result<Vec<u8>> {
        ensure!(self.kind() == 10, "NBT 字段不是复合类型。");
        ensure!(self.data.len() <= MAX_NBT_BYTES, "NBT 复合载荷过大。");
        ensure!(fields.len() <= MAX_COMPOUND_FIELDS, "NBT 改写字段过多。");

        // 只索引调用方指定的名称。先限制累计长度，防止大量参数反复引用同一个长名称或大载荷。
        let mut targets = std::collections::HashMap::with_capacity(fields.len());
        let mut name_bytes = 0;
        let mut size = 1; // 为最终的 TAG_End 留一字节。
        let mut count = 0;
        for (i, &(name, change)) in fields.iter().enumerate() {
            // 名称直接写入。修改版 UTF-8 中的空字符占两个字节，不能当作单字节 ASCII 写入。
            ensure!(name.len() <= u16::MAX as usize, "NBT 字段名过长。");
            // 移除项的名称来自原文件，写入项的名称属于结果，两者各自最多占一份文件的空间。
            name_bytes += name.len();
            ensure!(name_bytes <= 2 * MAX_NBT_BYTES, "NBT 改写字段名总长过大。");
            let key = name.as_bytes();
            ensure!(
                key.is_ascii() && !key.contains(&0),
                "NBT 改写字段名必须是无空字符的 ASCII。"
            );
            ensure!(
                targets.insert(key, i).is_none(),
                "NBT 改写参数中的 {name} 重复。"
            );

            // 每个非删除参数恰好写出一次。先累计类型、名称长度、名称和载荷，再验证载荷本身。
            if let Some((kind, data)) = change {
                ensure!(data.len() <= MAX_NBT_BYTES, "NBT 字段载荷过大。");
                size += 3 + key.len() + data.len();
                ensure!(size <= MAX_NBT_BYTES, "改写后的 NBT 复合载荷过大。");
                count += 1;
                // 从直接子字段的深度开始，要求类型有效且恰好消耗一份载荷，禁止夹带相邻标签。
                let mut input = Cursor(data);
                input.skip(kind, 1)?;
                ensure!(input.0.is_empty(), "NBT 字段 {name} 的载荷有额外数据。");
            }
        }

        // 一次遍历只记录命中字段的完整字节区间。未命中的同名扩展字段照原样保留，不参与去重。
        let mut seen = vec![false; fields.len()];
        let mut edits = Vec::with_capacity(fields.len());
        let mut offset = 0;
        let mut original_count = 0;
        self.visit(|key, _, raw| {
            original_count += 1;
            ensure!(original_count <= MAX_COMPOUND_FIELDS, "NBT 复合成员过多。");
            let end = offset + raw.len();
            if let Some(&i) = targets.get(key) {
                ensure!(!seen[i], "NBT 中的 {} 重复。", fields[i].0);
                seen[i] = true;
                edits.push((offset..end, i));
            } else {
                // 新载荷已在上面计入，原字段仅对保留部分计数，避免误拒先扩后缩的合法修改。
                size += raw.len();
                count += 1;
            }
            offset = end;
            Ok(())
        })?;
        ensure!(size <= MAX_NBT_BYTES, "改写后的 NBT 复合载荷过大。");
        ensure!(count <= MAX_COMPOUND_FIELDS, "改写后的 NBT 复合成员过多。");

        // 缺失的新增字段都插在原 TAG_End 之前，零宽区间不消耗原字节。移除缺失字段无需操作。
        for (i, (_, change)) in fields.iter().enumerate() {
            if !seen[i] && change.is_some() {
                edits.push((offset..offset, i));
            }
        }

        // 区间已按原始位置排列。一次分配并顺序拼接，未指定的连续字段连同原始头部整段复制。
        let mut out = Vec::with_capacity(size);
        let mut from = 0;
        for (range, i) in edits {
            out.extend_from_slice(&self.data[from..range.start]);
            let (name, change) = fields[i];
            if let Some((kind, data)) = change {
                out.push(kind);
                out.extend_from_slice(&(name.len() as u16).to_be_bytes());
                out.extend_from_slice(name.as_bytes());
                out.extend_from_slice(data);
            }
            from = range.end;
        }
        // 最后一段包含原复合唯一的结束字节，即使所有字段都被移除也保留它。
        out.extend_from_slice(&self.data[from..]);
        Ok(out)
    }

    /// 区块根下还可能有很大的实体列表，一次遍历取齐所需字段，避免重复跳过这些载荷。
    pub(super) fn map_fields<const N: usize>(&self, names: [&str; N]) -> Result<[Option<Self>; N]> {
        let mut fields = [None; N];
        self.visit(|key, value, _| {
            if let Some(i) = names.iter().position(|name| name.as_bytes() == key) {
                ensure!(fields[i].replace(value).is_none(), "NBT 中的 {} 重复。", names[i]);
            }
            Ok(())
        })?;
        Ok(fields)
    }

    /// 区段和调色板都只接受复合元素，先限制条数，再按完整载荷边界拆分。
    pub(super) fn map_records(self, limit: usize) -> Result<Vec<Self>> {
        ensure!(self.kind == 9, "区块缺少有效的 NBT 列表。");
        let mut input = Cursor(self.data);
        let kind = input.byte()?;
        let count = input.count()?;
        ensure!(count <= limit && (kind == 10 || kind == 0 && count == 0), "区块列表异常。");
        let mut records = Vec::with_capacity(count);
        for _ in 0..count {
            let start = input.0;
            input.skip(10, 0)?;
            records.push(Self { kind, data: &start[..start.len() - input.0.len()] });
        }
        Ok(records)
    }

    /// 根解析已校验数组实际长度。这里再匹配元素类型，去掉四字节计数，保留磁盘大端序。
    pub(super) fn map_array(self, kind: u8) -> Result<&'a [u8]> {
        ensure!(matches!(kind, 7 | 11 | 12) && self.kind == kind, "区块数组类型不符。");
        self.data.get(4..).context("NBT 数组不完整。")
    }

    /// 出生点通常是整数数组，玩家位置是三个双精度数。保留小数以便正确投影负坐标。
    pub(super) fn map_position(self) -> Result<[f64; 3]> {
        let mut input = Cursor(self.data);
        let kind = match self.kind {
            11 => 3,
            9 => input.byte()?,
            _ => bail!("位置标签类型无效。"),
        };
        ensure!(input.count()? == 3, "位置坐标数量有误。");
        let mut pos = [0.0_f64; 3];
        for value in &mut pos {
            *value = match kind {
                3 => i32::from_be_bytes(input.bytes()?) as f64,
                5 => f32::from_be_bytes(input.bytes()?) as f64,
                6 => f64::from_be_bytes(input.bytes()?),
                _ => bail!("无法读取该位置坐标。"),
            };
            ensure!(value.is_finite(), "位置坐标不是有限数。");
        }
        Ok(pos)
    }
}

#[cfg(test)]
#[test]
fn chunk_rewrite_preserves_raw_fields_and_rejects_ambiguous_edits() -> Result<()> {
    // 根名使用修改版 UTF-8 的空字符，中间的模组数组使用非 ASCII 名称和任意二进制数据。
    let bytes = b"\x0a\0\x02\xc0\x80\x01\0\x01Y\xff\
                  \x07\0\x02\xc3\xa9\0\0\0\x02\0\xff\
                  \x01\0\x01x\x01\0";
    let root = Tag::root(bytes)?;
    let entries = root.entries()?;
    assert_eq!(entries[1].0, b"\xc3\xa9");
    assert_eq!(entries[1].1.kind(), 7);
    assert_eq!(entries[1].1.payload(), b"\0\0\0\x02\0\xff");

    // 打乱参数顺序，同时替换、移除和追加。逐字节比对根名、原字段位置、追加顺序和结束标记。
    let payload = root.rewrite(&[
        ("B", Some((10, b"\0"))),
        ("x", None),
        ("Y", Some((2, b"\0\x05"))),
        ("A", Some((1, b"\x03"))),
    ])?;
    assert_eq!(
        with_root(bytes, &payload)?.as_slice(),
        b"\x0a\0\x02\xc0\x80\x02\0\x01Y\0\x05\
          \x07\0\x02\xc3\xa9\0\0\0\x02\0\xff\
          \x0a\0\x01B\0\x01\0\x01A\x03\0"
    );

    // 目标重名、参数重复、类型非法、载荷夹带额外字节或根缺少结束标记时都不能写回。
    let duplicate = Tag::root(b"\x0a\0\0\x01\0\x01Y\0\x01\0\x01Y\x01\0")?;
    assert!(duplicate.rewrite(&[("Y", None)]).is_err());
    assert!(root.rewrite(&[("Y", None), ("Y", None)]).is_err());
    assert!(root.rewrite(&[("Y", Some((0, b"")))]).is_err());
    assert!(root.rewrite(&[("Y", Some((1, b"\0\0")))]).is_err());
    assert!(with_root(bytes, &payload[..payload.len() - 1]).is_err());
    Ok(())
}
