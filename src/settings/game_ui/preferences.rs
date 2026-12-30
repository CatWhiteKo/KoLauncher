//! 游戏内偏好保存字段快照，来源实例改名、被移走或继续游玩都不会改变已经提取的值。
//! 启动前再读目标文件并逐行合并，设置窗口永远不会直接写入正在游玩的实例。
mod bindings;
mod fields;
mod launch;
mod panel;
pub(in crate::settings) mod write;
pub(crate) use launch::GamePreferences;
pub(in crate::settings) use launch::{OptionsVersion, Snapshot as OptionsFile};
use write::PendingWrite;
pub(super) use panel::View;

use crate::{game, io, library::Instance};
use anyhow::{Context as _, Result, ensure};
use fields::field;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

fn t(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

pub(super) fn title() -> &'static str {
    t("游戏内设置", "In-game")
}

pub(super) fn launcher_reset_title() -> &'static str {
    t("启动选项恢复跟随全局", "Reset launch options to global")
}

pub(super) fn launcher_reset_tip() -> &'static str {
    t(
        "重置常规、微调、自定义命令和环境变量。保留游戏内设置、Java 和 JVM 设置。",
        "Reset General, Tweaks, Commands and Environment. Keep in-game, Java and JVM preferences.",
    )
}

/// 开关与原值一起存储。暂时停用某个字段后，重新打开不需要再访问来源实例。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    enabled: bool,
    value: String,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    // 未选定全局开关时不改游戏文件。实例的 None 表示跟随全局，明确的 false 可以独立拒绝。
    enabled: Option<bool>,
    fields: BTreeMap<String, Entry>,
}

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Store {
    global: Profile,
    // 与实例库相同，按持久 UUID 关联，防止同名目录重建后误用旧实例偏好。
    instances: BTreeMap<String, Profile>,
}

impl Profile {
    /// 点击启动时只固定选中的字段，不打开游戏文件。唤醒、登录和安装不会改变本次目标值。
    pub(crate) fn capture(root: &Path, instance: &Instance) -> Result<Self> {
        Ok(Store::load(root)?.resolve(Some(&instance.uuid)))
    }
}

// 仅用于通知同进程已打开的其他设置窗口重新读取，不改变已经派发的启动快照。
static REVISION: AtomicU64 = AtomicU64::new(0);

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(_) => io::read_limited(path, io::MAX_CONFIG)
            .map(Some)
            .with_context(|| format!("无法读取 {}。", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("无法检查 {}。", path.display())),
    }
}

impl Store {
    fn path(root: &Path) -> Result<PathBuf> {
        game::checked_path(root, "game-preferences.json", false)
    }

    fn load(root: &Path) -> Result<Self> {
        let Some(bytes) = read(&Self::path(root)?)? else {
            return Ok(Self::default());
        };
        let store: Self =
            serde_json::from_slice(&bytes).context("无法解析 game-preferences.json。")?;
        // 配置可由外部改写，应用前重新验证字段白名单和单行值，防止插入未授权的选项。
        for profile in std::iter::once(&store.global).chain(store.instances.values()) {
            for (key, entry) in &profile.fields {
                ensure!(
                    field(key).is_some_and(|f| f.accepts(&entry.value)),
                    "游戏内偏好字段无效，请检查 game-preferences.json。"
                );
            }
        }
        Ok(store)
    }

    fn resolve(&self, uuid: Option<&str>) -> Profile {
        let mut result = self.global.clone();
        if let Some(local) = uuid.and_then(|id| self.instances.get(id)) {
            result.enabled = local.enabled.or(result.enabled);
            // 只覆盖用户主动独立的字段，其他值继续跟随全局。禁用项也要参与覆盖。
            result.fields.extend(local.fields.clone());
        }
        result
    }

    fn save(&mut self, root: &Path, target: Option<&Instance>, profile: Profile) -> Result<()> {
        self.save_checked(root, target, profile, || Ok(()))
    }

    fn save_checked(
        &mut self,
        root: &Path,
        target: Option<&Instance>,
        profile: Profile,
        commit: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        // 只在实际操作时复核磁盘快照。发生并发改动时放弃本次写入，让用户刷新后再选。
        let mut next = Self::load(root)?;
        ensure!(&next == self, "游戏内偏好已变化，请刷新后重试。");
        if let Some(item) = target {
            item.check_repair_target(root)?;
            ensure!(!item.uuid.is_empty(), "实例尚未登记身份。");
            if profile == Profile::default() {
                next.instances.remove(&item.uuid);
            } else {
                next.instances.insert(item.uuid.clone(), profile);
            }
        } else {
            next.global = profile;
        }
        let bytes = serde_json::to_vec(&next)?;
        ensure!(
            bytes.len() as u64 <= io::MAX_CONFIG,
            "游戏内偏好超过配置大小上限。"
        );
        // 改绑在完成解析和序列化后再确认原动作版本并取得提交权；一般偏好沿用即时保存。
        let path = Self::path(root)?;
        commit()?;
        io::write_atomic(&path, &bytes).context("无法保存游戏内偏好。")?;
        *self = next;
        REVISION.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

#[derive(Default)]
struct Options {
    values: BTreeMap<String, String>,
    // Forge 的无修饰键可以没有冒号；不能仅根据上一行的字符串判断能否新建组合键。
    chords: bool,
    // 有歧义或当前不支持的值不参与提取，也不能被当成缺失字段追加第二行。
    blocked: BTreeSet<String>,
}

impl Options {
    fn parse(text: &str, chords: bool) -> Self {
        let mut options = Self { chords, ..Self::default() };
        for line in text.trim_start_matches('\u{feff}').lines() {
            // 仅切开第一个冒号，避免截断附加修饰键。未知行、注释、空行无需解析。
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let Some(info) = field(key) else { continue };
            if !info.accepts(value) || options.values.contains_key(key) {
                options.values.remove(key);
                options.blocked.insert(key.to_owned());
            } else if !options.blocked.contains(key) {
                options.values.insert(key.to_owned(), value.to_owned());
            }
        }
        options
    }

    fn preview(root: &Path, item: &Instance) -> Result<Self> {
        let path = options_path(root, item)?;
        let text = read(&path)?.unwrap_or_default();
        Ok(Self::parse(
            std::str::from_utf8(&text).context("options.txt 不是有效的 UTF-8 文本。")?,
            supports_chords(item),
        ))
    }

    fn applicable(&self, key: &str, value: &str) -> bool {
        !self.blocked.contains(key)
            && field(key)
                .is_some_and(|f| f.applicable(self.values.get(key).map(String::as_str), value, self.chords))
    }
}

fn supports_chords(item: &Instance) -> bool {
    matches!(item.loader.as_str(), "forge" | "neoforge")
}

fn options_path(root: &Path, item: &Instance) -> Result<PathBuf> {
    // 附加实例库同样走实例路径校验，禁止目录联接或符号链接把读写带出所选实例。
    item.check_repair_target(root)?;
    game::checked_path(&item.game_dir(), "options.txt", false)
}

/// 从原文复制未触及的每一行。保持 BOM、混合换行、空白和最后一行是否带换行的原始状态。
fn merge(original: &str, profile: &Profile, chords: bool) -> Option<String> {
    let current = Options::parse(original, chords);
    let mut edits: BTreeMap<&str, &str> = profile
        .fields
        .iter()
        .filter(|(key, entry)| {
            entry.enabled
                && current.applicable(key, &entry.value)
                && current.values.get(*key) != Some(&entry.value)
        })
        .map(|(key, entry)| (key.as_str(), entry.value.as_str()))
        .collect();
    if edits.is_empty() {
        return None;
    }
    let text = original.trim_start_matches('\u{feff}');
    let mut output = String::with_capacity(original.len());
    output.push_str(&original[..original.len() - text.len()]);
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        if let Some((key, _)) = body.split_once(':')
            && let Some(value) = edits.remove(key)
        {
            output.push_str(key);
            output.push(':');
            output.push_str(value);
            output.push_str(&line[body.len()..]);
        } else {
            output.push_str(line);
        }
    }
    // 只为新实例或尚未生成该字段的实例追加已选原版选项，绝不复制来源的版本号或资源包列表。
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let separated = text.is_empty() || text.ends_with('\n');
    for (key, value) in edits {
        if !separated {
            output.push_str(newline);
        }
        output.push_str(key);
        output.push(':');
        output.push_str(value);
        if separated {
            output.push_str(newline);
        }
    }
    Some(output)
}

#[test]
fn merge_selected_game_fields() {
    // 更新原版视距时，资源包列表、未知字段、换行和未安装模组的键位不能受到影响。
    let mut profile = Profile::default();
    for (key, value) in [
        ("renderDistance", "8"),
        ("key_key.unknown.action", "key.keyboard.u"),
    ] {
        profile.fields.insert(
            key.into(),
            Entry {
                enabled: true,
                value: value.into(),
            },
        );
    }
    let before = "\u{feff}renderDistance:12\r\nresourcePacks:[\"vanilla\"]\r\ncustom:a:b";
    let expected = before.replacen(":12", ":8", 1);
    assert_eq!(merge(before, &profile, false), Some(expected.clone()));
    assert_eq!(merge(&expected, &profile, false), None);
}

#[test]
fn game_preferences_commit_and_rollback() -> Result<()> {
    // 在临时实例中走真实的偏好解析和文件提交，进程创建由闭包模拟，不启动任何外部程序。
    let sandbox = tempfile::tempdir()?;
    let root = sandbox.path().canonicalize()?;
    let folder = root.join("instances/preferences");
    fs::create_dir_all(folder.join(".minecraft"))?;
    let index = crate::library::component_index("1.21.1", "", "")?;
    let instance = crate::library::stage_mmc(&folder, "偏好测试", &index)?;
    let path = instance.game_dir().join("options.txt");
    let mut profile = Profile { enabled: Some(true), ..Profile::default() };
    profile.fields.insert("renderDistance".into(), Entry { enabled: true, value: "8".into() });
    Store::default().save(&root, None, profile)?;
    // 点击后更新启动器偏好只影响下一轮。原本选定的字段仍与启动脚本留下的最新文本合并。
    let selected = Profile::capture(&root, &instance)?;
    Store::load(&root)?.save(&root, None, Profile::default())?;
    let prepare = || GamePreferences::prepare(&root, &instance, &selected);
    let failed = || -> Result<()> { anyhow::bail!("模拟进程创建失败") };

    // 取消时只丢弃准备结果。原文件不存在时，进程失败也不能留下一份空配置或预写文件。
    drop(prepare()?);
    assert!(!path.try_exists()?);
    let error = prepare()?.with_spawn(failed).unwrap_err();
    assert_eq!(error.to_string(), "模拟进程创建失败");
    assert!(!path.try_exists()?);

    // 原始文件的换行、其他字段和内容必须在失败后完整恢复，成功时则保留已合并的配置。
    let before = b"renderDistance:12\r\ncustom:keep";
    let after = b"renderDistance:8\r\ncustom:keep";
    fs::write(&path, before)?;
    let pending = prepare()?;
    assert_eq!(fs::read(&path)?, before);
    let error = pending.with_spawn(|| {
        assert_eq!(fs::read(&path)?, after);
        failed()
    }).unwrap_err();
    assert_eq!(error.to_string(), "模拟进程创建失败");
    assert_eq!(fs::read(&path)?, before);

    // 脚本已完成并生成合并结果后，其他程序又改写了配置，不能拿旧快照覆盖新值。
    let pending = prepare()?;
    fs::write(&path, b"renderDistance:16")?;
    assert!(pending.with_spawn::<()>(|| unreachable!()).is_err());
    assert_eq!(fs::read(&path)?, b"renderDistance:16");

    // 进程创建期间即使被等内容的新文件替换，回退也必须识别身份变化并保留外部文件。
    let error = prepare()?.with_spawn(|| {
        io::write_atomic(&path, &fs::read(&path)?)?;
        failed()
    }).unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains("未能安全恢复 options.txt") && message.contains("模拟进程创建失败"));
    assert_eq!(fs::read(&path)?, b"renderDistance:8");

    // 正常交付后不再回退，模拟游戏立即写回的内容也应保留。
    fs::write(&path, before)?;
    prepare()?.with_spawn(|| {
        assert_eq!(fs::read(&path)?, after);
        fs::write(&path, b"renderDistance:10")?;
        Ok(())
    })?;
    assert_eq!(fs::read(&path)?, b"renderDistance:10");
    Ok(())
}
