//! 键位表仅以目标实例真实注册的动作建模。编辑的是下一次启动用的实例偏好，不在线改写游戏文件。
mod board;
mod view;

use super::{
    Options, OptionsFile, OptionsVersion, PendingWrite, Profile, Store, field, fields::Group,
    options_path, supports_chords, t, write,
};
use crate::{
    job::Job,
    library::{DirectoryId, Instance, identify_directory},
};
use anyhow::{Context as _, Result, ensure};
use std::{collections::HashMap, path::Path};

pub(super) use view::Editor;

const UNKNOWN: &str = "key.keyboard.unknown";
const MAX_BINDINGS: usize = 8192;

type Version = (DirectoryId, OptionsVersion);

// 点选或录入完成时就交接动作名和值，不再把列表序号和当前窗口当作后续写入凭据。
pub(super) struct Edit {
    pub(super) key: String,
    pub(super) value: Option<String>,
    pub(super) version: Option<Version>,
}

pub(super) fn submit(
    ctx: &egui::Context,
    root: &Path,
    item: &Instance,
    expected: Option<Version>,
    mut store: Store,
    draft: Profile,
) -> Result<PendingWrite<Store>> {
    // 在产生操作的当帧固定库、实例和原始偏好。工作线程绝不从随后选中的实例重新取目标。
    let expected = expected.context(t("请先刷新游戏键位。", "Reload bindings first."))?;
    let root = root.to_owned();
    let item = item.clone();
    PendingWrite::start(
        ctx,
        t("核对游戏键位", "Checking bindings"),
        move |job| {
            write::check(job)?;
            // 固定实例和游戏目录；Windows 再持有禁止写入、移动的只读文件句柄直到偏好落盘。
            let _instance = item.cover_guard()?;
            let (_game, directory) = identify_directory(&item.game_dir())?;
            let path = options_path(&root, &item)?;
            let _options = crate::packs::open_local(&path)?;
            store.save_checked(&root, Some(&item), draft, || {
                // 耗时的整库解析、验证和序列化完成后再核对原文；等长改写或同名替换均不能接管旧操作。
                write::check(job)?;
                let current = OptionsFile::read(&path)?.map(|file| file.version());
                ensure!(
                    directory == expected.0 && current == Some(expected.1),
                    "{}",
                    t(
                        "游戏选项已经变化，请刷新后重新绑定。",
                        "Options changed. Reload before rebinding."
                    )
                );
                // 只让最后一次原子保存不可取消，避免点击停止后仍提交尚在校验的编辑。
                write::commit(job)
            })?;
            Ok(store)
        },
    )
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
enum Modifier {
    #[default]
    Plain,
    Shift,
    Ctrl,
    Alt,
}

impl Modifier {
    fn suffix(self) -> &'static str {
        match self {
            Self::Plain => "NONE",
            Self::Shift => "SHIFT",
            Self::Ctrl => "CONTROL",
            Self::Alt => "ALT",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Plain => t("单键", "Single"),
            Self::Shift => "Shift",
            Self::Ctrl => "Ctrl",
            Self::Alt => "Alt",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Chord {
    base: String,
    modifier: Modifier,
}

impl Chord {
    /// NONE 与无后缀在冲突比较时是同一按键；写回时才恢复目标行使用的格式。
    fn parse(value: &str) -> Self {
        let (base, suffix) = value.split_once(':').unwrap_or((value, ""));
        let modifier = match suffix {
            "CONTROL" => Modifier::Ctrl,
            "SHIFT" => Modifier::Shift,
            "ALT" => Modifier::Alt,
            _ => Modifier::Plain,
        };
        Self {
            base: base.to_owned(),
            modifier,
        }
    }

    fn encode(&self, original: &str, chords: bool) -> Result<String> {
        let modifier = if self.base == UNKNOWN {
            Modifier::Plain
        } else {
            self.modifier
        };
        ensure!(
            modifier == Modifier::Plain || chords,
            "{}",
            t(
                "目标实例不支持组合键。",
                "This instance does not support chords."
            )
        );
        // 修饰键本身只能作为单键，不能生成游戏会自行抹掉的 Ctrl + Ctrl 等组合。
        let repeated = match modifier {
            Modifier::Plain => false,
            Modifier::Shift => self.base.ends_with(".shift"),
            Modifier::Ctrl => self.base.ends_with(".control"),
            Modifier::Alt => self.base.ends_with(".alt"),
        };
        ensure!(
            !repeated,
            "{}",
            t("请勿重复使用同一修饰键。", "Choose a different modifier.")
        );
        // 切换加载器后旧行可能仍带 Forge 后缀。目标不支持组合键时，改绑和取消分配都只写裸键名。
        Ok(
            if modifier == Modifier::Plain && (!chords || !original.contains(':')) {
                self.base.clone()
            } else {
                format!("{}:{}", self.base, modifier.suffix())
            },
        )
    }

    fn label(&self) -> String {
        let name = match self.base.as_str() {
            UNKNOWN => return t("未分配", "Unbound").to_owned(),
            "key.mouse.left" => t("鼠标左键", "Mouse 1").to_owned(),
            "key.mouse.right" => t("鼠标右键", "Mouse 2").to_owned(),
            "key.mouse.middle" => t("鼠标中键", "Mouse 3").to_owned(),
            base if base.starts_with("key.mouse.") => {
                format!("{} {}", t("鼠标", "Mouse"), &base[10..])
            }
            base => base
                .trim_start_matches("key.keyboard.")
                .replace('.', " ")
                .to_ascii_uppercase(),
        };
        if self.modifier == Modifier::Plain {
            name
        } else {
            format!("{} + {name}", self.modifier.label())
        }
    }
}

/// options.txt 不包含模组运行时注册的 KeyConflictContext。未知上下文只作可能重叠提示。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Game,
    Creative,
    Spectator,
    Unknown,
}

impl Scope {
    fn of(key: &str, group: Group) -> Self {
        match key {
            "key_key.saveToolbarActivator" | "key_key.loadToolbarActivator" => Self::Creative,
            "key_key.spectatorOutlines" => Self::Spectator,
            _ if group == Group::ModKeys => Self::Unknown,
            _ => Self::Game,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Game => t("游戏内", "In-game"),
            Self::Creative => t("创造模式", "Creative"),
            Self::Spectator => t("旁观模式", "Spectator"),
            Self::Unknown => t("模组 · 上下文未知", "Mod · unknown context"),
        }
    }

    fn overlaps(self, other: Self) -> bool {
        !matches!(
            (self, other),
            (Self::Creative, Self::Spectator) | (Self::Spectator, Self::Creative)
        )
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Risk {
    #[default]
    None,
    Possible,
    Duplicate,
}

struct Binding {
    key: String,
    title: String,
    disk: String,
    chord: Chord,
    label: String,
    scope: Scope,
    risk: Risk,
    search: String,
    pinned: bool,
    applied: bool,
}

#[derive(Default)]
struct Cap {
    count: usize,
    risk: Risk,
    tip: String,
}

struct Sheet {
    version: Option<Version>,
    rows: Vec<Binding>,
    caps: HashMap<String, Cap>,
    blocked: usize,
    chords: bool,
    enabled: bool,
}

impl Sheet {
    /// 同时锚定游戏目录和文件。写偏好前复核，防止对已被替换的同名动作执行延迟操作。
    fn snapshot(root: &Path, item: &Instance) -> Result<Option<(DirectoryId, OptionsFile)>> {
        let _instance = item.cover_guard()?;
        let path = options_path(root, item)?;
        if !item.game_dir().try_exists()? {
            return Ok(None);
        }
        let (_game, directory) = identify_directory(&item.game_dir())?;
        Ok(OptionsFile::read(&path)?.map(|snapshot| (directory, snapshot)))
    }

    fn load(
        root: &Path,
        item: &Instance,
        profile: &Profile,
        local: &Profile,
        job: &Job,
    ) -> Result<Self> {
        job.check()?;
        let snapshot = Self::snapshot(root, item)?;
        let text = std::str::from_utf8(
            snapshot
                .as_ref()
                .map_or(&[][..], |(_, file)| file.bytes.as_slice()),
        )
        .context(t(
            "游戏选项不是 UTF-8 文本。",
            "Game options are not UTF-8.",
        ))?;
        // 先计数再分配动作索引；合并仍沿用完整白名单，不把搜索输入或界面文字当作字段名。
        let mut count = 0;
        let mut unsupported = 0;
        for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            if index % 512 == 0 {
                job.check()?;
            }
            if line.starts_with("key_") {
                count += 1;
                if line
                    .split_once(':')
                    .is_none_or(|(key, _)| field(key).is_none())
                {
                    unsupported += 1;
                }
                ensure!(
                    count <= MAX_BINDINGS,
                    "{}",
                    t("键位记录过多。", "Too many key bindings.")
                );
            }
        }
        let options = Options::parse(text, supports_chords(item));
        job.check()?;
        let mut sheet = Self::build(&options, profile, local);
        sheet.blocked += unsupported;
        sheet.version = snapshot.map(|(directory, file)| (directory, file.version()));
        job.check()?;
        Ok(sheet)
    }

    fn build(options: &Options, profile: &Profile, local: &Profile) -> Self {
        let enabled = profile.enabled == Some(true);
        let mut rows = Vec::new();
        let mut groups = HashMap::<Chord, [usize; 4]>::new();
        for (key, disk) in &options.values {
            let Some(info) =
                field(key).filter(|info| matches!(info.group, Group::Keys | Group::ModKeys))
            else {
                continue;
            };
            // 只叠加实际会参与本轮启动合并的选项，关闭总开关或禁用某一项时按磁盘原值展示。
            let overlay = profile
                .fields
                .get(key)
                .filter(|entry| enabled && entry.enabled && options.applicable(key, &entry.value));
            let value = overlay.map_or(disk, |entry| &entry.value);
            let chord = Chord::parse(value);
            let scope = Scope::of(key, info.group);
            if chord.base != UNKNOWN {
                groups.entry(chord.clone()).or_default()[scope as usize] += 1;
            }
            let label = chord.label();
            let title = if let Some(slot) = key.strip_prefix("key_key.hotbar.") {
                format!("{} {slot}", t("快捷栏", "Hotbar"))
            } else {
                info.title.to_owned()
            };
            // 同时索引配置名、界面名和无空格的组合键，Ctrl+G 不要求按显示间距输入。
            let compact = label.replace(" + ", "+");
            let search = format!(
                "{title}\n{key}\n{value}\n{label}\n{compact}\n{}",
                scope.label()
            )
            .to_lowercase();
            rows.push(Binding {
                key: key.clone(),
                title,
                disk: disk.clone(),
                chord,
                label,
                scope,
                search,
                risk: Risk::None,
                pinned: local.fields.contains_key(key),
                applied: overlay.is_some(),
            });
        }
        // 大量动作共用同一键也只遍历四种上下文，避免两两比对或复制完整冲突列表。
        let mut caps = HashMap::<String, Cap>::new();
        for row in &mut rows {
            let Some(counts) = groups.get(&row.chord) else {
                continue;
            };
            for scope in [
                Scope::Game,
                Scope::Creative,
                Scope::Spectator,
                Scope::Unknown,
            ] {
                if counts[scope as usize] > usize::from(scope == row.scope)
                    && row.scope.overlaps(scope)
                {
                    row.risk =
                        row.risk
                            .max(if scope == Scope::Unknown || row.scope == Scope::Unknown {
                                Risk::Possible
                            } else {
                                Risk::Duplicate
                            });
                }
            }
            let cap = caps.entry(row.chord.base.clone()).or_default();
            cap.count += 1;
            cap.risk = cap.risk.max(row.risk);
            if cap.count <= 6 {
                cap.tip
                    .push_str(&format!("\n{}   ·   {}", row.title, row.label));
            }
        }
        let blocked = options
            .blocked
            .iter()
            .filter(|key| key.starts_with("key_"))
            .count();
        Self {
            version: None,
            rows,
            caps,
            blocked,
            chords: options.chords,
            enabled,
        }
    }
}

#[test]
fn single_key_replaces_foreign_modifier_without_copying_suffix() -> Result<()> {
    // 从 Forge 换到单键客户端后，旧行仍能被修正，但不能再生成 NONE 或导入实际修饰键。
    let line = "key_key.jump:key.keyboard.g:SHIFT";
    let old = "key.keyboard.g:SHIFT";
    let single = Chord::parse("key.keyboard.space");
    assert_eq!(single.encode(old, false)?, "key.keyboard.space");
    assert_eq!(Chord::parse(UNKNOWN).encode(old, false)?, UNKNOWN);
    assert_eq!(single.encode(old, true)?, "key.keyboard.space:NONE");
    let mut profile = Profile {
        enabled: Some(true),
        ..Profile::default()
    };
    for value in [
        "key.keyboard.space:CONTROL",
        "key.keyboard.space:NONE",
        "key.keyboard.space",
    ] {
        profile.fields.insert(
            "key_key.jump".into(),
            super::Entry {
                enabled: true,
                value: value.into(),
            },
        );
        // 最终启动合并也必须执行同一约束，绕开录入层的全局提取值不能越过它。
        let output = super::merge(line, &profile, false);
        if value.contains(':') {
            assert!(output.is_none());
        } else {
            assert_eq!(output.as_deref(), Some("key_key.jump:key.keyboard.space"));
        }
    }
    Ok(())
}

#[test]
fn key_chords_contexts_and_launch_merge() -> Result<()> {
    // 模组上下文只能警示。无后缀与 NONE 归一比较，创造/旁观互斥，未知键不计作冲突。
    let before = concat!(
        "\u{feff}key_key.jump:key.keyboard.g\r\nkey_key.forward:key.keyboard.g:NONE\r\n",
        "key_key.mod:key.keyboard.g:CONTROL\nkey_key.mod2:key.keyboard.g:CONTROL\n",
        "key_key.saveToolbarActivator:key.mouse.4\nkey_key.spectatorOutlines:key.mouse.4\n",
        "key_key.use:key.keyboard.unknown\nkey_key.drop:key.keyboard.unknown:NONE\n",
        "key_key.dup:key.keyboard.a\nkey_key.dup:key.keyboard.b\nlang:zh_cn"
    );
    let current = Options::parse(before, true);
    let mut profile = Profile {
        enabled: Some(true),
        ..Profile::default()
    };
    let sheet = Sheet::build(&current, &profile, &profile);
    assert_eq!(sheet.blocked, 1);
    assert_eq!(
        sheet
            .rows
            .iter()
            .filter(|row| row.risk == Risk::Duplicate)
            .count(),
        2
    );
    assert_eq!(
        sheet
            .rows
            .iter()
            .filter(|row| row.risk == Risk::Possible)
            .count(),
        2
    );
    assert!(!sheet.caps.contains_key(UNKNOWN));
    // 用相同的编码器绑定组合键，原版不接纳额外后缀，Forge 只改目标行。
    let chord = Chord::parse("key.mouse.5:SHIFT");
    assert!(chord.encode("key.keyboard.g", false).is_err());
    profile.fields.insert(
        "key_key.jump".into(),
        super::Entry {
            enabled: true,
            value: chord.encode("key.keyboard.g", true)?,
        },
    );
    assert_eq!(super::merge(before, &profile, false), None);
    assert_eq!(
        super::merge(before, &profile, true),
        Some(before.replacen("key.keyboard.g", "key.mouse.5:SHIFT", 1))
    );
    let updated = Sheet::build(&current, &profile, &profile);
    assert!(updated.rows.iter().all(|row| row.risk != Risk::Duplicate));
    Ok(())
}
