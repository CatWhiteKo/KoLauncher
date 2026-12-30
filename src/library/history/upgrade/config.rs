//! 只根据安装时的作者基线进行三方比较。字段用分段键定位，包含点号的字面键不等同于嵌套路径。
use super::*;
use std::ops::Range;

mod object;
mod tables;

pub(super) const MAX_FILE: usize = 512 * 1024;
const MAX_FIELDS: usize = 4096;
type Key = Vec<String>;

pub(super) fn supported(path: &str) -> bool {
    path.starts_with(".minecraft/config/")
        && path.rsplit_once('.').is_some_and(|(_, ext)| {
            ext.eq_ignore_ascii_case("json") || ext.eq_ignore_ascii_case("toml")
        })
}

/// 只在内存里保留当前两侧的原文和字节位置。JSON 对象有子键，数组则作为一个不可拆分的值。
struct Slot {
    member: usize,
    span: Range<usize>,
    digest: String,
    object: bool,
}

struct Document {
    body: String,
    bom: bool,
    json: bool,
    fields: BTreeMap<Key, Slot>,
    // TOML 节没有可独立替换的值区间。节摘要同时区分整节删除、空节和只有另一侧修改结构的情况。
    tables: BTreeMap<Key, String>,
    // 深层公共前缀会放大内存占用；不仅限制字段数，还限制展开后的总键长。
    weight: usize,
}

impl Document {
    fn parse(path: &str, source: &[u8]) -> Result<Self> {
        ensure!(
            source.len() <= MAX_FILE && supported(path),
            "不支持自动合并的配置。"
        );
        let text = std::str::from_utf8(source)?;
        let body = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut doc = Self {
            body: body.into(),
            bom: body.len() != text.len(),
            json: path.to_ascii_lowercase().ends_with(".json"),
            fields: BTreeMap::new(),
            tables: BTreeMap::new(),
            weight: body.len(),
        };
        if doc.json {
            object::collect(&mut doc, body)?;
        } else {
            tables::collect(&mut doc, body)?;
        }
        Ok(doc)
    }

    /// TOML 空节和隐式父节也占用展开空间，不能依靠只限制叶子值绕过文件预算。
    fn charge(&mut self, key: &Key) -> Result<()> {
        let length = key.iter().map(String::len).sum::<usize>();
        self.weight += length + key.len() * 32 + 128;
        ensure!(
            key.len() <= 32
                && length <= 1024
                && self.fields.len() + self.tables.len() < MAX_FIELDS
                && self.weight <= 2 * 1024 * 1024,
            "配置字段数量或嵌套层数过大。"
        );
        Ok(())
    }

    /// 文件摘要约束原始字节；字段摘要只比较值，不把键旁的缩进、空白和行尾注释当成玩家改值。
    fn insert(&mut self, key: Key, member: usize, span: Range<usize>, object: bool) -> Result<()> {
        self.charge(&key)?;
        let raw = self.body.get(span.clone()).context("配置字段位置无效。")?;
        let mut digest = hex::encode(Sha256::digest(raw.as_bytes()));
        if object {
            // 只在两端仍是对象时递归；删除整个子树或把对象换成标量时按一个冲突处理。
            digest.insert(0, ':');
        }
        let slot = Slot {
            member,
            span,
            digest,
            object,
        };
        ensure!(self.fields.insert(key, slot).is_none(), "配置键重复。");
        Ok(())
    }

    fn value(&self, key: &Key) -> Option<&str> {
        self.fields
            .get(key)
            .map(|slot| &self.body[slot.span.clone()])
    }

    /// 冲突面板仅展示短标量。敏感键、容器和过长字符串不进入提示文本或日志。
    fn preview(&self, key: &Key) -> String {
        let en = crate::locale::english();
        let Some(raw) = self.value(key) else {
            return if en { "Absent" } else { "不存在" }.into();
        };
        let name = key.join(".").to_lowercase();
        if [
            "token",
            "password",
            "passwd",
            "secret",
            "credential",
            "auth",
            "key",
            "session",
            "cookie",
            "address",
            "email",
            "account",
            "user",
            "密码",
            "密钥",
            "令牌",
        ]
        .iter()
        .any(|word| name.contains(*word))
        {
            return if en { "Hidden" } else { "已隐藏" }.into();
        }
        if raw.starts_with(['[', '{']) || raw.len() > 128 || raw.contains(char::is_control) {
            return format!("{} B", raw.len());
        }
        raw.to_owned()
    }
}

/// 安装记录不保存配置原文、键名或旧值；长度前缀使分段不同的键不发生路径拼接歧义。
fn key_digest(key: &Key) -> String {
    let mut state = Sha256::new();
    for part in key {
        state.update((part.len() as u64).to_le_bytes());
        state.update(part.as_bytes());
    }
    hex::encode(state.finalize())
}

#[derive(Serialize, Deserialize)]
pub(super) struct Baseline {
    file: String,
    values: BTreeMap<String, String>,
}

impl Baseline {
    pub(super) fn capture(path: &str, bytes: &[u8], remaining: &mut usize) -> Option<Self> {
        let doc = Document::parse(path, bytes).ok()?;
        // 必须整份采集，不能把未采集的键误认作作者新增。
        *remaining = remaining.checked_sub(doc.fields.len() + doc.tables.len())?;
        // 节标记与普通值的十六进制摘要互斥。只保存分段路径的摘要，不在基线中保留配置名或原文。
        let values = doc
            .fields
            .into_iter()
            .map(|(key, slot)| (key_digest(&key), slot.digest))
            .chain(
                doc.tables
                    .into_iter()
                    .map(|(key, digest)| (key_digest(&key), digest)),
            )
            .collect();
        Some(Self {
            file: hex::encode(Sha256::digest(bytes)),
            values,
        })
    }
}

pub(super) struct Conflict {
    key: Key,
    pub title: String,
    pub local: String,
    pub incoming: String,
    pub take_pack: Option<bool>,
}

fn title(key: &Key) -> String {
    // 对点号、引号和控制字符进行转义，避免两条不同的键在确认页展示成同一名称。
    key.iter()
        .map(|part| {
            if part.is_empty() || part.contains(['.', '"', '\\']) || part.contains(char::is_control)
            {
                format!("{part:?}")
            } else {
                part.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

pub(super) struct Merge {
    local: Document,
    incoming: Document,
    automatic: BTreeSet<Key>,
    pub conflicts: Vec<Conflict>,
}

/// 能逐键取舍才持有两份原文。节与标量不可拆分的冲突沿用原有的整文件二选一入口。
pub(super) enum Resolution {
    Keys(Merge),
    FileConflict,
}

/// 预览一直持有两端的来源片段，因此同样限制整批文件的内存和冲突列表规模。
pub(super) struct Budget {
    bytes: usize,
    rows: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            bytes: 32 * 1024 * 1024,
            rows: 8192,
        }
    }
}

impl Merge {
    pub(super) fn prepare(
        path: &str,
        base: &Baseline,
        original: &str,
        local: (&Path, &str),
        incoming: (&Path, &str),
        budget: &mut Budget,
        job: &Job,
    ) -> Result<Option<Resolution>> {
        if base.file != original || budget.bytes == 0 || budget.rows == 0 || !supported(path) {
            return Ok(None);
        }
        let read = |(root, digest): (&Path, &str)| -> Result<Option<Document>> {
            job.check()?;
            let file = game::checked_path(root, path, false)?;
            if fs::metadata(&file)?.len() > MAX_FILE as u64 {
                return Ok(None);
            }
            let bytes = io::read_limited(&file, MAX_FILE as u64)?;
            ensure!(
                hex::encode(Sha256::digest(&bytes)) == digest,
                "比较期间配置文件已变化。"
            );
            // 不记录解析器的原文错误。语法不明、重复键或不支持的结构交由整文件选择。
            Ok(Document::parse(path, &bytes).ok())
        };
        let Some(current) = read(local)? else {
            return Ok(None);
        };
        let Some(next) = read(incoming)? else {
            return Ok(None);
        };
        let weight = current.weight + next.weight;
        let Some(remaining) = budget.bytes.checked_sub(weight) else {
            return Ok(None);
        };
        job.check()?;
        // 先检查三方结构，再比较叶子值；玩家删除的父键可能已从两侧的叶子集合中同时消失。
        if !current.json && tables::structural_conflict(&current, &next, base) {
            budget.rows -= 1;
            return Ok(Some(Resolution::FileConflict));
        }
        let Some(merge) = Self::compare(current, next, base) else {
            return Ok(None);
        };
        if merge.conflicts.len() > budget.rows {
            return Ok(None);
        }
        // 在显示为可合并前先试算自动修改和全部采纳两种边界，不能保真写出的结构保守退回整文件。
        if merge.render(path, Some(false)).is_err()
            || (!merge.conflicts.is_empty() && merge.render(path, Some(true)).is_err())
        {
            return Ok(None);
        }
        budget.bytes = remaining;
        budget.rows -= merge.conflicts.len();
        Ok(Some(Resolution::Keys(merge)))
    }

    fn compare(local: Document, incoming: Document, base: &Baseline) -> Option<Self> {
        let mut automatic = BTreeSet::new();
        let mut conflicts = Vec::new();
        let mut covered: Option<&Key> = None;
        // 路径字典序保证父级先于子级，同一个被整体取舍的对象不应再生成多条子项选择。
        let keys: BTreeSet<_> = local.fields.keys().chain(incoming.fields.keys()).collect();
        for key in keys {
            if covered.is_some_and(|parent| key.starts_with(parent)) {
                continue;
            }
            // TOML 一端是值、一端是节时，真正的结构分歧已经在上一步拦截。余下的是作者没改、
            // 玩家自行换了结构的子树，整体沿用玩家原文，不把新版旧节中的叶子当成新增键。
            if !local.json && (local.tables.contains_key(key) || incoming.tables.contains_key(key))
            {
                covered = Some(key);
                continue;
            }
            let left = local.fields.get(key);
            let right = incoming.fields.get(key);
            let original = base.values.get(&key_digest(key));
            if left.is_some_and(|slot| slot.object)
                && right.is_some_and(|slot| slot.object)
                && original.is_none_or(|hash| hash.starts_with(':'))
            {
                continue;
            }
            covered = Some(key);
            let current = left.map(|slot| &slot.digest);
            let next = right.map(|slot| &slot.digest);
            if current == next || next == original {
                // 两边收敛或仅玩家修改：保留玩家原文，包括本地删除。
                continue;
            }
            if current == original {
                // 仅作者修改，包含新增或删除。不存在与 JSON null 由 Option 明确区分。
                automatic.insert(key.clone());
            } else {
                conflicts.push(Conflict {
                    key: key.clone(),
                    title: title(key),
                    local: local.preview(key),
                    incoming: incoming.preview(key),
                    take_pack: None,
                });
            }
        }
        if automatic.is_empty() && conflicts.is_empty() {
            return None;
        }
        Some(Self {
            local,
            incoming,
            automatic,
            conflicts,
        })
    }

    pub(super) fn has_automatic(&self) -> bool {
        !self.automatic.is_empty()
    }

    pub(super) fn summary(&self) -> (usize, String) {
        let mut keys = self
            .automatic
            .iter()
            .take(12)
            .map(title)
            .collect::<Vec<_>>();
        if self.automatic.len() > keys.len() {
            keys.push("…".into());
        }
        (self.automatic.len(), keys.join("\n"))
    }

    fn render(&self, path: &str, preview: Option<bool>) -> Result<Vec<u8>> {
        let mut chosen = self.automatic.clone();
        for conflict in &self.conflicts {
            if preview
                .or(conflict.take_pack)
                .context("还有未决定的配置键。")?
            {
                chosen.insert(conflict.key.clone());
            }
        }
        let mut body = if self.local.json {
            object::render(&self.local, &self.incoming, &chosen)?
        } else {
            tables::render(&self.local, &self.incoming, &chosen)?
        };
        if self.local.bom {
            body.insert(0, '\u{feff}');
        }
        // 除语法有效外逐项验证最终键集合和值。未选项必须仍是本地值，不能误删相邻键或改变类型。
        let output = Document::parse(path, body.as_bytes())?;
        let keys: BTreeSet<_> = self
            .local
            .fields
            .keys()
            .chain(self.incoming.fields.keys())
            .chain(output.fields.keys())
            .collect();
        for key in keys {
            let adopted = (1..=key.len()).any(|len| chosen.contains(&key[..len]));
            let source = if adopted { &self.incoming } else { &self.local };
            let matches = match (source.fields.get(key), output.fields.get(key)) {
                (None, None) => true,
                (Some(before), Some(after)) => {
                    (before.object && after.object) || before.digest == after.digest
                }
                _ => false,
            };
            ensure!(matches, "配置合并后键值不一致。");
        }
        Ok(body.into_bytes())
    }

    /// 只改写已通过普通复制校验的临时文件，随后把最终摘要交回整树校验。原实例和安装基线均不修改。
    pub(super) fn write(&self, path: &str, stage: &Path, expected: &mut Tree) -> Result<()> {
        let bytes = self
            .render(path, None)
            .map_err(|_| anyhow::anyhow!("配置合并校验失败：{path}。"))?;
        let file = game::checked_path(stage, path, false)?;
        let digest = expected.get_mut(path).context("缺少配置原件。")?;
        ensure!(
            *digest == hex::encode(Sha256::digest(io::read_limited(&file, MAX_FILE as u64)?)),
            "配置暂存件在合并前已改变。"
        );
        io::space::require(stage, bytes.len() as u64)?;
        io::write_atomic(&file, &bytes)?;
        *digest = hex::encode(Sha256::digest(&bytes));
        Ok(())
    }
}
