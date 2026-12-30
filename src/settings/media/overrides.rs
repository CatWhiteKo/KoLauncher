//! 仅在用户打开覆盖预览后读取已启用的本地资源包。优先级草稿只保存索引，调序不重复解压。
mod storage;
mod view;
pub(super) use storage::archive;
pub(super) use view::{Action, Page};

use super::{Config, Entry, Kind, config::OptionsBase};
use crate::{
    job::Job,
    library::{Instance, identify_directory},
    settings::game_ui::{OptionsFile, write},
};
use anyhow::{Context as _, Result, ensure};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

pub(super) fn t(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Category {
    Texture,
    Model,
    Language,
}

impl Category {
    fn icon(self) -> &'static str {
        match self {
            Self::Texture => "photo",
            Self::Model => "cube",
            Self::Language => "translate",
        }
    }

    /// 只索引 assets 命名空间中的基础资源。绝不把包名、翻译键或模型引用当作本机相对路径。
    fn of(path: &str) -> Option<Self> {
        if path.len() > 768
            || !path.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-/".contains(&byte)
            })
        {
            return None;
        }
        let rest = path.strip_prefix("assets/")?;
        let (namespace, rest) = rest.split_once('/')?;
        if namespace.is_empty() || path.split('/').any(|part| matches!(part, "" | "." | "..")) {
            return None;
        }
        let (folder, file) = rest.split_once('/')?;
        match folder {
            "textures" if file.ends_with(".png") && file.len() > 4 => Some(Self::Texture),
            "models" if file.ends_with(".json") && file.len() > 5 => Some(Self::Model),
            "lang" if !file.contains('/') && file.ends_with(".json") && file.len() > 5 => {
                Some(Self::Language)
            }
            _ => None,
        }
    }
}

#[derive(PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Asset {
    category: Category,
    // 纹理、模型以完整命名空间路径标识，翻译最终进入按语言代码划分的键表。
    id: Arc<str>,
}

struct Source {
    pack: usize,
    path: Arc<str>,
    phrase: Option<String>,
}

struct Conflict {
    asset: Asset,
    // 第一个来源始终是原顺序的最高层；不随草稿调序而丢失原始比较基线。
    sources: Vec<Source>,
    ambiguous: bool,
}

impl Conflict {
    fn winner(&self, ranks: &[usize]) -> Option<usize> {
        if self.ambiguous {
            return None;
        }
        self.sources
            .iter()
            .enumerate()
            .min_by_key(|(_, source)| ranks[source.pack])
            .map(|(index, _)| index)
    }

    fn changed(&self, ranks: &[usize]) -> bool {
        self.winner(ranks).is_some_and(|index| index != 0)
    }
}

#[derive(Default)]
struct Builder {
    index: HashMap<Asset, Vec<Source>>,
    records: usize,
    text: usize,
    dynamic: bool,
}

impl Builder {
    fn insert(&mut self, asset: Asset, source: Source) -> Result<()> {
        // 同时限制来源数量与所有驻留文本。超限整次停止，不能把截断结果当成“没有冲突”。
        self.records += 1;
        self.text += asset.id.len() + source.phrase.as_ref().map_or(0, String::len);
        ensure!(
            self.records <= 240_000 && self.text <= 40 * 1024 * 1024,
            "{}",
            t(
                "覆盖索引过大，请减少启用的包。",
                "Index too large. Enable fewer packs."
            )
        );
        self.index.entry(asset).or_default().push(source);
        Ok(())
    }

    fn record(
        &mut self,
        pack: usize,
        path: Arc<str>,
        data: Option<Vec<u8>>,
        job: &Job,
    ) -> Result<()> {
        // 基础层之外的版本叠加或过滤规则需要游戏运行时解析，明确标识范围，不伪造最终覆盖结论。
        if path.as_ref() == "pack.mcmeta" {
            let bytes = data.context("缺少 pack.mcmeta。")?;
            let meta: serde_json::Value = serde_json::from_slice(&bytes)?;
            ensure!(meta["pack"].is_object(), "无效的 pack.mcmeta。");
            self.dynamic |= meta.get("overlays").is_some() || meta.get("filter").is_some();
            return Ok(());
        }
        let Some(category) = Category::of(&path) else {
            return Ok(());
        };
        if category != Category::Language {
            return self.insert(
                Asset {
                    category,
                    id: path.clone(),
                },
                Source {
                    pack,
                    path,
                    phrase: None,
                },
            );
        }
        let language = path
            .rsplit('/')
            .next()
            .and_then(|name| name.strip_suffix(".json"))
            .context("语言文件名无效。")?;
        let bytes = data.context("缺少语言文件内容。")?;
        let document = std::str::from_utf8(&bytes)?.trim_start_matches('\u{feff}');
        // 只接收字符串键值；语言文件不会作为整体被覆盖，两个文件中的不同键可以同时生效。
        let phrases: BTreeMap<String, String> = serde_json::from_str(document)
            .context(t("语言文件不是有效的字符串表。", "Invalid language table."))?;
        for (index, (key, value)) in phrases.into_iter().enumerate() {
            if index % 256 == 0 {
                job.check()?;
            }
            ensure!(
                !key.is_empty() && key.len() <= 768 && !key.contains(char::is_control),
                "{}",
                t(
                    "语言键为空、过长或含控制字符。",
                    "Invalid or oversized translation key."
                )
            );
            let phrase = preview_text(&value);
            self.insert(
                Asset {
                    category,
                    id: format!("{language}  ·  {key}").into(),
                },
                Source {
                    pack,
                    path: path.clone(),
                    phrase: Some(phrase),
                },
            )?;
        }
        Ok(())
    }

    fn finish(self, job: &Job) -> Result<Vec<Conflict>> {
        let mut conflicts = Vec::new();
        for (index, (asset, sources)) in self.index.into_iter().enumerate() {
            if index % 512 == 0 {
                job.check()?;
            }
            if sources.len() < 2 {
                continue;
            }
            // 同语言的跨命名空间键也列出来；游戏遍历命名空间的先后无法由包排序单独确定。
            let ambiguous = asset.category == Category::Language
                && sources.iter().any(|source| source.path != sources[0].path);
            conflicts.push(Conflict {
                asset,
                sources,
                ambiguous,
            });
        }
        conflicts.sort_unstable_by(|left, right| left.asset.cmp(&right.asset));
        job.check()?;
        Ok(conflicts)
    }
}

fn preview_text(value: &str) -> String {
    // 只呈现有限的本地纯文本，不渲染富文本、方向控制符或来自包内的链接。
    let mut chars = value.chars().map(|character| {
        if character.is_control()
            || matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            ' '
        } else {
            character
        }
    });
    let mut text: String = chars.by_ref().take(240).collect();
    if chars.next().is_some() {
        text.push('…');
    }
    text
}

struct Report {
    // 预览只授权这一份游戏文件，列表重新扫描后不能把旧顺序套在同名的新配置上。
    basis: OptionsBase,
    packs: Vec<storage::Pack>,
    conflicts: Vec<Conflict>,
    dynamic: bool,
    missing: usize,
}

impl Report {
    fn scan(
        item: &Instance,
        kind: Kind,
        basis: OptionsBase,
        rows: Vec<Entry>,
        missing: usize,
        job: &Job,
    ) -> Result<Self> {
        let _guard = item.cover_guard()?;
        basis.verify(item)?;
        let mut builder = Builder::default();
        let mut budget = storage::Budget::default();
        let mut packs = Vec::with_capacity(rows.len());
        let total = rows.len();
        for (index, entry) in rows.into_iter().enumerate() {
            job.check()?;
            job.progress(t("分析资源包", "Inspecting packs"), index, total);
            let name = entry.name.clone();
            let pack =
                storage::Pack::inspect(item, kind, entry, index, &mut builder, &mut budget, job)
                    .with_context(|| format!("{} · {name}", t("无法分析", "Cannot inspect")))?;
            packs.push(pack);
        }
        let dynamic = builder.dynamic;
        let conflicts = builder.finish(job)?;
        basis.verify(item)?;
        job.progress(t("分析资源包", "Inspecting packs"), total, total);
        Ok(Self {
            basis,
            packs,
            conflicts,
            dynamic,
            missing,
        })
    }

    /// 每轮单独限制成员总量。预检和发布后的复核都必须比较完整的目录成员，而不仅是目录时间。
    fn verify(&self, item: &Instance, kind: Kind, job: &Job) -> Result<()> {
        let mut budget = storage::Budget::default();
        for (index, pack) in self.packs.iter().enumerate() {
            write::check(job)?;
            job.progress(t("核对资源包", "Checking packs"), index, self.packs.len());
            pack.verify(item, kind, &mut budget, job)?;
        }
        write::check(job)
    }

    /// 首轮核验结束并在主线程重新确认占用后才进入此处。发布与可能的回退始终在同一工作线程执行。
    fn publish(
        &self,
        item: &Instance,
        kind: Kind,
        config: &Config,
        order: &[usize],
        job: &Job,
    ) -> Result<()> {
        write::check(job)?;
        let stale = t(
            "资源包或游戏配置已变化，请刷新。",
            "Packs or game options changed. Rescan first.",
        );
        ensure!(
            config.basis()? == self.basis && order.len() == self.packs.len(),
            "{stale}"
        );
        // 只从本轮已验证的清单解析名称；重复槽位和非启用项仍由 Config::reorder 拒绝。
        let names = order
            .iter()
            .map(|&index| {
                self.packs
                    .get(index)
                    .map(|pack| pack.entry.name.as_str())
                    .context(stale)
            })
            .collect::<Result<Vec<_>>>()?;
        let _instance = item.cover_guard()?;
        let game = item.game_dir();
        let _game = identify_directory(&game)?;
        let _packs = identify_directory(&game.join(kind.folder()))?;
        let check_roots = || -> Result<()> {
            // 较早完成核对的 ZIP 或包根在检查其他包期间也可能被替换，发布两端均再次核对。
            for pack in &self.packs {
                write::check(job)?;
                pack.check_root(item, kind)?;
            }
            write::check(job)
        };
        config.reorder(item, &names, &check_roots, || {
            // 仍在 OptionsFile::publish 的恢复区间内。Windows 持有共享只读句柄，其他系统再核对完整版本。
            write::check(job)?;
            let path = game.join("options.txt");
            let _options = crate::packs::open_local(&path)?;
            let published = OptionsFile::read(&path)?.context(stale)?.version();
            // 目录 mtime 看不到深层纹理、模型、翻译的增删或替换。任何差异或取消都须先恢复再结束。
            let check = job.batch_item(2, 2, t("复核发布结果", "Verifying published order"));
            self.verify(item, kind, &check)?;
            check_roots()?;
            self.basis.verify_published(item, published)?;
            // 最后才与取消争夺提交权；退出本闭包会先释放选项句柄，避免它反过来阻塞恢复。
            write::commit(job)
        })
    }
}

#[test]
fn overrides_group_by_resource_and_language_key() -> Result<()> {
    let job = Job::new(&egui::Context::default(), "覆盖预览");
    let mut index = Builder::default();
    for pack in 0..2 {
        // 同名不同命名空间纹理不冲突；同一语言文件中的独有键和其他语种也不会相互覆盖。
        index.record(pack, "assets/demo/textures/block/a.png".into(), None, &job)?;
        index.record(pack, "assets/demo/models/item/a.json".into(), None, &job)?;
        let text = format!(r#"{{"shared":"{pack}","single.{pack}":"ok"}}"#);
        index.record(
            pack,
            "assets/demo/lang/en_us.json".into(),
            Some(text.into_bytes()),
            &job,
        )?;
    }
    index.record(1, "assets/other/textures/block/a.png".into(), None, &job)?;
    index.record(
        1,
        "assets/demo/lang/zh_cn.json".into(),
        Some(br#"{"shared":"other"}"#.to_vec()),
        &job,
    )?;
    index.record(
        0,
        "assets/other/lang/en_us.json".into(),
        Some(br#"{"cross":"a"}"#.to_vec()),
        &job,
    )?;
    index.record(
        1,
        "assets/demo/lang/en_us.json".into(),
        Some(br#"{"cross":"b"}"#.to_vec()),
        &job,
    )?;
    let results = index.finish(&job)?;
    assert_eq!(results.len(), 4);
    assert_eq!(
        results.iter().filter(|item| item.changed(&[1, 0])).count(),
        3
    );
    assert!(results.iter().all(|item| !item.changed(&[0, 1])));
    assert_eq!(results.iter().filter(|item| item.ambiguous).count(), 1);
    assert!(Category::of("assets/demo/textures/../other.png").is_none());
    Ok(())
}

#[test]
fn overrides_zip_folder_and_transaction() -> Result<()> {
    use std::{fs, io::Write};
    // 通过现有媒体入口读取真实的临时目录包与 ZIP，预览期间不动原配置。
    let sandbox = tempfile::tempdir()?;
    let folder = sandbox.path().canonicalize()?.join("instances/priority");
    let game = folder.join(".minecraft");
    let packs = game.join("resourcepacks");
    let local = packs.join("local");
    fs::create_dir_all(local.join("assets/demo/lang"))?;
    let components = crate::library::component_index("1.21.1", "", "")?;
    let item = crate::library::stage_mmc(&folder, "覆盖测试", &components)?;
    let manifest = br#"{"pack":{"pack_format":34,"description":"demo"}}"#;
    let language = "assets/demo/lang/zh_cn.json";
    fs::write(local.join("pack.mcmeta"), manifest)?;
    fs::write(
        local.join(language),
        br#"{"demo":"folder","extra":"only here"}"#,
    )?;
    let mut zip = zip::ZipWriter::new(fs::File::create(packs.join("top.zip"))?);
    zip.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())?;
    zip.write_all(manifest)?;
    zip.start_file(language, zip::write::SimpleFileOptions::default())?;
    zip.write_all(br#"{"demo":"zip"}"#)?;
    drop(zip.finish()?);
    let path = game.join("options.txt");
    let before = "\u{feff}key_key.jump:key.keyboard.space\r\nresourcePacks:[\"vanilla\",\"file/local\",\"mod:id\",\"file/top.zip\"]";
    fs::write(&path, before)?;
    let kind = Kind::Pack(super::Format::Prefix);
    let job = Job::new(&egui::Context::default(), "核对优先级");
    let inventory = super::files::scan(&item, kind, &job)?;
    let config = inventory.config.first().context("未读取测试配置。")?;
    let (entries, missing) = config.layers(&inventory.rows)?;
    let report = Report::scan(&item, kind, config.basis()?, entries, missing, &job)?;
    assert_eq!(report.conflicts.len(), 1);
    assert_eq!(
        report.conflicts[0].sources[0].phrase.as_deref(),
        Some("zip")
    );
    assert!(report.conflicts[0].changed(&[1, 0]));
    assert_eq!(fs::read_to_string(&path)?, before);
    report.verify(&item, kind, &job)?;

    // 在新顺序已写入、复核还没取得提交权的瞬间取消。必须恢复原件及其身份，不能只丢弃完成通知。
    let cancelled = Job::new(&egui::Context::default(), "取消调序");
    let interrupted = config.reorder(
        &item,
        &["local", "top.zip"],
        || Ok(()),
        || {
            assert_ne!(fs::read_to_string(&path)?, before);
            cancelled.cancel();
            write::commit(&cancelled)
        },
    );
    assert!(interrupted.is_err() && cancelled.cancelled());
    assert_eq!(fs::read_to_string(&path)?, before);
    config.basis()?.verify(&item)?;

    // 首轮核验之后只改目录深处的翻译。包根仍然匹配，必须由发布后的逐成员复核发现并撤回。
    let changed = br#"{"demo":"external change"}"#;
    fs::write(local.join(language), changed)?;
    report.packs[1].check_root(&item, kind)?;
    let order = [1, 0];
    let error = report
        .publish(&item, kind, config, &order, &job)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        t(
            "资源包内容已变化，请刷新。",
            "Pack contents changed. Rescan the packs."
        )
    );
    assert_eq!(fs::read_to_string(&path)?, before);
    assert_eq!(fs::read(local.join(language))?.as_slice(), changed);

    // 以外部更改后的新快照再次应用。内置槽位、其他字段、行尾和 BOM 均不变。
    let job = Job::new(&egui::Context::default(), "重新核对优先级");
    let inventory = super::files::scan(&item, kind, &job)?;
    let config = inventory.config.first().context("未重新读取测试配置。")?;
    let (entries, missing) = config.layers(&inventory.rows)?;
    let report = Report::scan(&item, kind, config.basis()?, entries, missing, &job)?;
    report.verify(&item, kind, &job)?;
    report.publish(&item, kind, config, &order, &job)?;
    assert_eq!(
        fs::read_to_string(&path)?,
        before.replace(
            "\"file/local\",\"mod:id\",\"file/top.zip\"",
            "\"file/top.zip\",\"mod:id\",\"file/local\""
        )
    );
    // 不能让已失效的预览覆盖新顺序；使用独立任务，排除重复提交同一任务导致的假阳性。
    let retry = Job::new(&egui::Context::default(), "旧预览");
    assert!(report.publish(&item, kind, config, &order, &retry).is_err());
    Ok(())
}
