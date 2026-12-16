//! Java 版磁盘 NBT 采用大端字节序和修改版 UTF-8。按标签边界读取，不把整份存档展开到内存树中。
//! 编辑服务器时仅替换指定字段或调整列表顺序，其余载荷（包括未知模组标签）逐字节保留。
use anyhow::{Context, Result, bail, ensure};
use simd_cesu8::mutf8;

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
