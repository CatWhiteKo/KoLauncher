//! 单独定义允许分享的偏好字段，导入导出均不接触账号、任意文本和实例级别设置。
use super::{Instance, Library, directory, folders};
use crate::{io, java, job::Job, locale::Language};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// 固定格式的完整快照。只有新增的显式字段能参与设置交换，不会意外引入后续扩展的敏感字段。
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Preferences {
    format: u8,
    pub language: Language,
    pub width: u16,
    pub height: u16,
    pub maximize: bool,
    pub hide_launcher: bool,
    pub quit_launcher: bool,
    pub show_console: bool,
    pub crash_console: bool,
    pub hide_console: bool,
    pub show_time: bool,
    pub record_time: bool,
    pub show_total: bool,
    pub hours_only: bool,
    #[serde(rename = "memoryMiB")]
    pub memory_mib: u32,
    pub mirror: crate::game::DownloadSources,
    pub parallelism: usize,
}

impl Preferences {
    fn validate(&self) -> Result<()> {
        ensure!(self.format == 1, "不支持这份设置的格式版本。");
        ensure!(
            self.width > 0 && self.height > 0,
            "游戏窗口尺寸必须大于零。"
        );
        ensure!(
            (1..=io::MAX_DOWNLOAD_PARALLELISM).contains(&self.parallelism),
            "下载并发数超出范围。"
        );
        java::Memory {
            mib: self.memory_mib,
        }
        .validate()
    }

    pub(crate) fn load(path: &Path) -> Result<Self> {
        // 限制真实读取量，拒绝链接、位置数组和额外字段，错误中也不回显外部文件里的内容。
        let bytes =
            io::read_limited(path, 16 * 1024).context("请选择不超过 16 KiB 的普通设置文件。")?;
        ensure!(
            bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{'),
            "请选择 KoLauncher 导出的 JSON 设置。"
        );
        let value: Self = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("格式无效，请选择 KoLauncher 导出的 JSON 设置。"))?;
        value.validate()?;
        Ok(value)
    }

    pub(crate) fn export(&self, path: &Path, job: &Job) -> Result<()> {
        self.validate()?;
        ensure!(
            path.extension()
                .is_some_and(|v| v.eq_ignore_ascii_case("json")),
            "请使用 .json 扩展名。"
        );
        ensure!(
            !path
                .file_name()
                .is_some_and(|v| v.eq_ignore_ascii_case("launcher.json")),
            "请勿将导出文件命名为 launcher.json。"
        );
        // 在同一磁盘暂存。即使选择器返回后目标才出现，也不会覆盖配置、存档或其他文件。
        let mut stage =
            tempfile::NamedTempFile::new_in(path.parent().context("无效的导出目录。")?)?;
        stage.write_all(&serde_json::to_vec_pretty(self)?)?;
        stage.as_file().sync_all()?;
        job.commit()?;
        stage
            .persist_noclobber(path)
            .map_err(|e| e.error)
            .context("无法导出，请选择可写目录和未使用的文件名。")?;
        Ok(())
    }
}

impl Library {
    /// 从当前有效值生成快照。跨线程只传递可分享字段。
    pub(crate) fn preferences(&self) -> Result<Preferences> {
        let game = self.global();
        Ok(Preferences {
            format: 1,
            language: self.language(),
            width: game.width,
            height: game.height,
            maximize: game.maximize,
            hide_launcher: game.hide_launcher,
            quit_launcher: game.quit_launcher,
            show_console: game.show_console,
            crash_console: game.crash_console,
            hide_console: game.hide_console,
            show_time: game.show_time,
            record_time: game.record_time,
            show_total: game.show_total,
            hours_only: game.hours_only,
            memory_mib: self.jvm("")?.memory.unwrap_or_default().mib,
            mirror: self.download_sources(),
            parallelism: self.download_parallelism(),
        })
    }

    /// 预览后别处可能修改并发等设置，确认时核对旧值，写入时仍由 edit 检查磁盘快照并原子替换。
    pub(crate) fn apply_preferences(
        &mut self,
        old: &Preferences,
        next: &Preferences,
    ) -> Result<()> {
        next.validate()?;
        ensure!(
            self.preferences()? == *old,
            "当前偏好已变化，请重新选择设置文件。"
        );
        self.edit(|config| {
            config.language = next.language;
            config.mirror = next.mirror;
            config.download_parallelism = next.parallelism;
            let game = &mut config.game;
            game.width = next.width;
            game.height = next.height;
            game.maximize = next.maximize;
            game.hide_launcher = next.hide_launcher;
            game.quit_launcher = next.quit_launcher;
            game.show_console = next.show_console;
            game.crash_console = next.crash_console;
            game.hide_console = next.hide_console;
            game.show_time = next.show_time;
            game.record_time = next.record_time;
            game.show_total = next.show_total;
            game.hours_only = next.hours_only;
            // preferences 已确认全局内存容器类型。只写分配值，不重建已有参数或扩展字段。
            if next.memory_mib != old.memory_mib {
                config.jvm["global"]["memory"]["maximumMiB"] = json!(next.memory_mib);
            }
        })?;
        self.downloads.send_replace(next.parallelism);
        crate::locale::set_language(self.language());
        Ok(())
    }
}

/// 后台检查仅持有待核对的路径和提示，不向后台复制命令、环境变量、账号或启动参数原文。
pub(crate) struct Migration {
    data: PathBuf,
    config: PathBuf,
    configured: bool,
    paths: Vec<(String, PathBuf)>,
    custom: bool,
    online: bool,
}

impl Library {
    pub(crate) fn migration_plan(&self) -> Migration {
        let mut plan = Migration {
            data: self.root.clone(),
            config: self.config_dir.clone(),
            configured: self.saved.is_some(),
            paths: vec![],
            custom: false,
            online: self.accounts.iter().any(|account| !account.offline()),
        };
        let options = self.options();
        if !options.directory.as_os_str().is_empty() {
            plan.paths.push(("CurseForge".into(), options.directory));
        }
        // 用户选定的公共目录是本机绝对路径。搬迁报告列明它们，分享偏好时仍不导出。
        let paths = self.folders();
        for (label, path) in [
            ("实例目录", &paths.instances),
            ("实例模板", &paths.template),
            ("实例图标", &paths.icons),
            ("Mod 快速访问", &paths.mods),
            ("受管 Java", &paths.java),
            ("皮肤", &paths.skins),
        ] {
            if !path.as_os_str().is_empty() {
                plan.paths.push((label.to_owned(), path.clone()));
            }
        }
        for path in &paths.extra {
            plan.paths.push(("额外实例目录".to_owned(), path.clone()));
        }
        for scope in std::iter::once("").chain(self.instances.iter().map(|item| item.id.as_str())) {
            let label = if scope.is_empty() {
                crate::locale::tr("全局设置")
            } else {
                scope
            };
            if let Some(java) = self.choice(scope) {
                plan.paths
                    .push((format!("{label} · Java"), java.to_owned()));
            }
            // 实例只列出独立启用或修改的库，避免重复展示全局继承项。
            let game = self.game_options(scope);
            let global = self.global();
            for (name, library, parent) in [
                ("GLFW", &game.glfw, &global.glfw),
                ("OpenAL", &game.openal, &global.openal),
                ("SDL", &game.sdl, &global.sdl),
            ] {
                if library.enabled && (scope.is_empty() || library != parent) {
                    if library.path.is_empty() {
                        plan.custom = true;
                    } else {
                        plan.paths
                            .push((format!("{label} · {name}"), PathBuf::from(&library.path)));
                    }
                }
            }
            plan.custom |= [
                &game.pre_load,
                &game.pre_launch,
                &game.wrapper,
                &game.post_exit,
            ]
            .iter()
            .any(|s| !s.is_empty())
                || game.environment.iter().any(|v| v.enabled)
                || self
                    .jvm(scope)
                    .map_or(true, |j| j.arguments.is_some_and(|s| !s.is_empty()));
        }
        plan
    }
}

pub(crate) struct Report {
    pub instances: usize,
    pub java: bool,
    pub warnings: Vec<String>,
}

impl Migration {
    /// 按实际并列目录做只读检查。跳过缓存和大型存档，检查实例入口和游戏目录，不加载或执行程序。
    pub(crate) fn inspect(self, job: &Job) -> Result<Report> {
        let base = self.data.parent().context("无法确定便携目录。")?;
        ensure!(
            self.config == base.join("config")
                && self.data == base.join("data")
                && directory(&self.data)
                && directory(&self.config),
            "请检查启动器同级的 data 和 config 目录，不能使用链接。"
        );
        let mut java = super::folders::active(&self.data).java;
        if java.as_os_str().is_empty() {
            java = base.join("java");
        }
        let mut report = Report {
            instances: 0,
            java: directory(&java),
            warnings: vec![],
        };
        if java.try_exists()? && !report.java {
            report
                .warnings
                .push("java 目录无效或为链接，请重新核对运行环境。".into());
        }
        // 首次启动时配置文件与实例目录都可以不存在。已有配置的消失则应当明确提示。
        if super::read_config(&self.config.join("launcher.json"))?.is_none() && self.configured {
            report
                .warnings
                .push("配置文件已丢失，请核对 config/launcher.json。".into());
        }
        for folder in folders::roots(&self.data) {
            // 与日常扫描采用相同的库边界。离线盘和误关联的备份只影响自己的报告。
            let entries = match folders::read_root(&self.data, &folder) {
                Ok(Some(entries)) => entries,
                Ok(None) => continue,
                Err(error) => {
                    report.warnings.push(folders::scan_warning(&folder, error));
                    continue;
                }
            };
            for entry in entries {
                job.check()?;
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        report.warnings.push(folders::scan_warning(&folder, error));
                        continue;
                    }
                };
                let path = entry.path();
                let result = folders::instance_directory(&entry, &path).and_then(|candidate| {
                    if candidate {
                        Instance::load(path.clone())?;
                    }
                    Ok(candidate)
                });
                match result {
                    Ok(true) => report.instances += 1,
                    Ok(false) => (),
                    Err(error) => report.warnings.push(folders::scan_warning(&path, error)),
                }
            }
        }
        // 报告可能失效的绝对路径，即使现在有效，盘符变化后仍需重新选择，绝不猜测并覆盖原路径。
        let base = fs::canonicalize(base)?;
        for (label, path) in self.paths {
            job.check()?;
            let note = if !path.is_absolute() {
                "请检查相对路径"
            } else if let Ok(actual) = fs::canonicalize(&path) {
                if actual.starts_with(&base) {
                    "移动后请重新选择绝对路径"
                } else {
                    "位于便携目录之外"
                }
            } else {
                "路径不存在或不可访问"
            };
            report
                .warnings
                .push(format!("{label} · {note} · {}", path.display()));
        }
        if self.custom {
            report
                .warnings
                .push("请在目标电脑核对自定义命令、环境变量、JVM 参数或系统库。".into());
        }
        if self.online {
            report.warnings.push("换电脑后需重新登录微软账号。".into());
        }
        Ok(report)
    }
}

#[cfg(test)]
#[test]
fn portable_preferences_preserve_local_fields() -> Result<()> {
    // 测试仅操作一套临时便携目录，检查白名单、越界输入、覆盖保护与导入后的即时更新。
    let temp = tempfile::tempdir()?;
    let mut lib = Library::open_portable(temp.path())?;
    lib.edit(|config| {
        config.game.pre_launch = "private-command".into();
        config.jvm = json!({"global":{"arguments":"-Dkey=private-value"}});
        config.accounts.push(json!({"name":"private-name"}));
    })?;
    let old = lib.preferences()?;
    let job = || Job::new(&egui::Context::default(), "便携设置");
    let file = temp.path().join("settings.json");
    old.export(&file, &job())?;
    assert!(old.export(&file, &job()).is_err());
    assert!(!fs::read_to_string(&file)?.contains("private-"));
    let mut invalid = serde_json::to_value(&old)?;
    invalid["preLaunch"] = json!("bad");
    let other = temp.path().join("invalid.json");
    io::write_json(&other, &invalid)?;
    assert!(Preferences::load(&other).is_err());
    let mut next = Preferences::load(&file)?;
    next.parallelism = 0;
    assert!(lib.apply_preferences(&old, &next).is_err());
    next.parallelism = 3;
    next.memory_mib = 2048;
    lib.apply_preferences(&old, &next)?;
    assert!(lib.preferences()? == next);
    assert_eq!(lib.global().pre_launch, "private-command");
    assert_eq!(lib.config.accounts[0]["name"], "private-name");
    assert_eq!(lib.config.jvm["global"]["arguments"], "-Dkey=private-value");
    assert!(lib.migration_plan().inspect(&job())?.warnings.len() == 1);
    Ok(())
}
