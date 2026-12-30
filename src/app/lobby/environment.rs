//! 访客只在本机比较环境。比较不访问平台；创建独立实例必须由玩家主动触发，成功后仍由原有入口启动。
use super::*;
use room::{Completion, Difference, Matches, Missing, Row, Side};

#[derive(Default)]
pub(super) struct Panel {
    pub(super) manifest: Option<Arc<Manifest>>,
    pub(super) scan: Option<Task<Matches>>,
    pub(super) pinned: bool,
    matches: Option<Matches>,
    // 一轮邀请只允许远端触发一次本机比较，后续反复推送快照不会反复占用用户磁盘。
    attempted: bool,
    current_publication: bool,
    unknown: Option<bool>,
    missing: Vec<Missing>,
    selected: HashMap<usize, PathBuf>,
    message: String,
}

impl Panel {
    pub(super) fn invalidate(&mut self) {
        self.matches = None;
        self.scan = None;
    }

    fn replace(&mut self, manifest: Option<Arc<Manifest>>) {
        self.invalidate();
        self.manifest = manifest;
        self.unknown = None;
        self.current_publication = false;
        self.selected.clear();
        self.missing.clear();
        self.message.clear();
    }

    pub(super) fn recommended(&self, item: &Instance) -> bool {
        self.matches.as_ref().and_then(Matches::recommendation) == Some(item)
    }
}

impl Launcher {
    fn scan_environment(&mut self, ctx: &Context) {
        let Some(host) = self.lobby.environment.manifest.clone() else {
            return;
        };
        let candidates: Vec<_> = self
            .lib
            .instances
            .iter()
            .filter(|item| {
                !item.sleeping()
                    && !self.instance_busy(item)
                    && item.version == host.mc
                    && item.loader == host.loader
            })
            .cloned()
            .collect();
        let preferred = if self.lobby.instance.is_empty() {
            self.lib
                .instance(&self.current)
                .map(|item| item.uuid.clone())
                .unwrap_or_default()
        } else {
            self.lobby.instance.clone()
        };
        let root = self.lib.root.clone();
        let panel = &mut self.lobby.environment;
        panel.attempted = true;
        panel.message.clear();
        panel.matches = None;
        panel.scan = Some(Task::start(
            ctx,
            t("比较联机环境", "Comparing instances"),
            move |job| Matches::scan(&root, &host, candidates, &preferred, job),
        ));
    }

    pub(super) fn poll_environment(&mut self, ctx: &Context, host: Option<&Arc<Manifest>>) {
        // 同房间的选路状态每秒刷新，但未换快照时复用同一份 Arc，绝不随重绘重新枚举文件。
        let changed = match (self.lobby.environment.manifest.as_ref(), host) {
            (Some(current), Some(next)) => !Arc::ptr_eq(current, next),
            (None, None) => false,
            _ => true,
        };
        if changed {
            if let Some(job) = self.lobby.publish_job() {
                job.cancel();
            }
            self.lobby.environment.replace(host.cloned());
            if host.is_some() && !self.lobby.environment.attempted {
                self.scan_environment(ctx);
            }
        }
        let cancelled = self
            .lobby
            .environment
            .scan
            .as_ref()
            .is_some_and(|task| task.job.cancelled());
        let Some(result) = Task::take(&mut self.lobby.environment.scan) else {
            return;
        };
        if cancelled {
            return;
        }
        match result {
            Ok(report) => {
                // 只要玩家手动选过实例，异步推荐就不再抢走选择。目录身份和元数据必须仍属于这轮候选。
                if !self.lobby.environment.pinned
                    && let Some(best) = report.recommendation()
                    && self.lib.instance(&best.id) == Some(best)
                    && self.can_launch(best)
                {
                    self.lobby.instance = best.uuid.clone();
                }
                self.lobby.environment.matches = Some(report);
            }
            Err(error) => {
                eprintln!("联机实例核对失败，{error:#}");
                self.lobby.environment.message =
                    t("核对失败，请刷新。", "Comparison failed. Retry.").into();
            }
        }
    }

    fn create_room_instance(&mut self) {
        let panel = &self.lobby.environment;
        let Some(host) = panel.manifest.clone() else {
            return;
        };
        if self.closing || self.lobby.publication.is_some() || panel.scan.is_some() {
            return;
        }
        if self.downloads_busy() || self.settings.active() || self.history_change.is_some() {
            self.lobby.environment.message = t(
                "请等待当前文件操作完成。",
                "Wait for the current file operation.",
            )
            .into();
            return;
        }
        if panel.unknown.is_none() && host.mods.iter().any(|entry| entry.side == Side::Unknown) {
            self.lobby.environment.message = t(
                "请先选择是否包含运行侧未知的模组。",
                "Choose how to handle unknown sides.",
            )
            .into();
            return;
        }
        let available = self
            .lib
            .instances
            .iter()
            .filter(|item| !item.sleeping() && !self.instance_busy(item))
            .cloned()
            .collect();
        let request = room::Request::new(
            host,
            panel.matches.as_ref(),
            panel.selected.clone(),
            panel.unknown == Some(true),
            self.lib.options().preferences.track_metadata,
            available,
        );
        let root = self.lib.root.clone();
        // 首个请求前就订阅全局连接与速率限制，之后由主窗口统一调度。
        let job = self.download_job(t("创建联机实例", "Creating room instance"), &self.settings);
        self.lobby.environment.message.clear();
        self.lobby.environment.current_publication = true;
        self.lobby.publication = Some(Task::spawn(job, move |job| request.publish(&root, job)));
    }

    pub(super) fn finish_room_publication(&mut self) {
        let cancelled = self.lobby.publish_job().is_some_and(Job::cancelled);
        let Some(result) = Task::take(&mut self.lobby.publication) else {
            return;
        };
        let current = std::mem::take(&mut self.lobby.environment.current_publication);
        if cancelled {
            return;
        }
        match result {
            Ok(Completion::Published { id, uuid }) => {
                if let Err(error) = self.lib.scan() {
                    self.warn(error.context(t(
                        "实例已创建，请刷新实例库。",
                        "Instance created. Refresh the library.",
                    )));
                    return;
                }
                self.instances_changed();
                // 发布后按目录和新 UUID 双重确认。已经离开的房间、不再相同的清单一律不能接管选择。
                if self.closing
                    || !current
                    || !self.lib.instance(&id).is_some_and(|item| item.uuid == uuid)
                {
                    return;
                }
                self.lobby.instance = uuid;
                let panel = &mut self.lobby.environment;
                panel.pinned = true;
                panel.missing.clear();
                panel.selected.clear();
                panel.message.clear();
                self.lobby.joinable = None;
                let ctx = self.ctx.clone();
                self.scan_environment(&ctx);
            }
            Ok(Completion::Manual(items)) if current => {
                // 拒绝的手选文件必须重新指定，不得让原文件名遮住不匹配提示。
                for item in &items {
                    self.lobby.environment.selected.remove(&item.index);
                }
                self.lobby.environment.missing = items;
            }
            Err(error) if current => {
                eprintln!("联机实例创建失败，{error:#}");
                self.lobby.environment.message = if crate::locale::english() {
                    format!("Could not prepare the room instance. {error}")
                } else {
                    format!("无法创建联机实例：{error}")
                };
            }
            _ => (),
        }
    }

    pub(super) fn room_environment(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        route: Option<Route>,
        item: Option<&Instance>,
    ) {
        let Some(host) = self.lobby.environment.manifest.clone() else {
            return;
        };
        let detail = format!(
            "{}  ·  {} {}",
            route_text(route),
            host.mods.len(),
            t("个模组", "mods")
        );
        let body = pane::heading(ui, area, "starlight", &host.description(), &detail);
        let controls = body.with_min_y(body.bottom() - 38.);
        let content = body.with_max_y(controls.top() - 6.);
        let panel = &mut self.lobby.environment;
        let report = panel.matches.as_ref();
        let selected = item.and_then(|item| report.and_then(|report| report.get(item)));
        let rows = selected.map(|entry| entry.rows.as_slice());
        let heading = content.with_max_y(content.top() + 28.);
        let (summary, color) = if !panel.message.is_empty() {
            (panel.message.clone(), ERROR)
        } else if !panel.missing.is_empty() {
            (
                format!(
                    "{}  ·  {}",
                    t("手动补齐", "Choose local files"),
                    panel.missing.len()
                ),
                AMBER,
            )
        } else if let Some(selected) = selected {
            let recommended =
                report.and_then(Matches::recommendation) == Some(selected.item.as_ref());
            let label = if recommended {
                t("推荐", "Recommended")
            } else {
                t("比较", "Comparison")
            };
            let loader = if selected.item.loader_version != host.build {
                format!(
                    "  ·  {} {}",
                    t("本机加载器", "Local loader"),
                    selected.item.loader_version
                )
            } else {
                String::new()
            };
            let text = format!(
                "{label}  ·  {} {}  ·  {} {}{loader}",
                selected.changed,
                t("项差异", "differences"),
                selected.unknown,
                t("项未知", "unknown")
            );
            (
                text,
                if selected.changed == 0 && loader.is_empty() {
                    MINT
                } else {
                    AMBER
                },
            )
        } else if let Some(item) =
            item.filter(|item| item.version != host.mc || item.loader != host.loader)
        {
            let loader = if item.loader.is_empty() {
                t("原版", "Vanilla")
            } else {
                &item.loader
            };
            (
                format!(
                    "{}  ·  {} {}",
                    t("版本或加载器不同", "Game or loader differs"),
                    item.version,
                    loader
                ),
                AMBER,
            )
        } else {
            (
                t("尚无已核验的本机环境", "No verified local match").into(),
                MUTED,
            )
        };
        let status = if report.is_some_and(|report| report.skipped > 0) {
            format!("{summary}  ·  {}", t("部分未核验", "Some unchecked"))
        } else {
            summary
        };
        if content.height() > 30. {
            pane::caption(ui, heading, &status, color, true);
        }
        let list = content.with_min_y(heading.bottom() + 2.);
        if !panel.missing.is_empty() {
            panel.manual(ui, list, &host);
        } else {
            differences(
                ui,
                list,
                &host,
                rows,
                item.map(|item| item.uuid.as_str()).unwrap_or(""),
            );
        }
        if let Some(task) = &self.lobby.publication {
            pane::progress(
                ui,
                controls,
                &task.job,
                t("创建联机实例", "Creating room instance"),
            );
            return;
        }
        if let Some(task) = &panel.scan {
            pane::progress(
                ui,
                controls,
                &task.job,
                t("匹配本机实例", "Matching instances"),
            );
            return;
        }
        let refresh = controls.with_max_x(controls.left() + 38.);
        let action = controls
            .with_min_x(controls.right() - if controls.width() < 430. { 138. } else { 194. });
        let option = controls
            .with_min_x(refresh.right() + 8.)
            .with_max_x(action.left() - 8.);
        let recheck = btn(
            ui,
            refresh,
            "refresh",
            "",
            t(
                "重新比较，优先当前实例",
                "Compare again, starting with selection",
            ),
            Tone::Plain,
        )
        .clicked();
        let unknown = host
            .mods
            .iter()
            .filter(|entry| entry.side == Side::Unknown)
            .count();
        if unknown > 0 {
            // 运行侧不可判定时必须让玩家选择，不默认漏装 Forge 模组，也不默认把它们都装到客户端。
            let prompt = format!("{} ({unknown})", t("未知运行侧", "Unknown sides"));
            let choices = [
                (false, t("只补齐双端模组", "Both sides only").to_owned()),
                (
                    true,
                    format!("{} ({unknown})", t("也补齐未知模组", "Include unknown")),
                ),
            ];
            let previous = panel.unknown;
            picker(
                ui,
                option,
                "unknown-side",
                &prompt,
                &choices,
                &mut panel.unknown,
            );
            if previous != panel.unknown {
                panel.message.clear();
                panel.missing.clear();
                panel.selected.clear();
            }
        } else if let Some(best) = panel.matches.as_ref().and_then(Matches::recommendation)
            && Some(best) != item
            && self.lib.instance(&best.id) == Some(best)
        {
            let label = format!("{}  ·  {}", t("推荐", "Suggested"), best.label());
            if btn(ui, option, "choice", &label, &label, Tone::Tab).clicked() {
                self.lobby.instance = best.uuid.clone();
                panel.pinned = true;
            }
        }
        // 只创建，不替换当前实例，也不自动启动新下载的代码。文件和账号操作继续走正常入口。
        let title = if panel.missing.is_empty() {
            t("创建联机实例", "Create room instance")
        } else {
            t("继续补齐", "Retry")
        };
        let create = btn(ui, action, "download", title,
            t("独立新建；仅向平台查询摘要和发布编号，复用已核验的本机文件。不复制配置，不自动启动。",
              "New instance only. Check hashes and IDs with platforms and reuse verified files. No settings or auto-launch."),
            Tone::Primary).clicked();
        if recheck {
            self.scan_environment(ui.ctx());
        }
        if create {
            self.create_room_instance();
        }
    }
}

impl Panel {
    fn manual(&mut self, ui: &mut Ui, area: Rect, host: &Manifest) {
        // 文件选择只在主动点击时打开，手选路径不发送给房主，也不留在跨会话偏好里。
        rows(ui, area, "manual", self.missing.len(), |ui, row, index| {
            let missing = &self.missing[index];
            let entry = &host.mods[missing.index];
            let action = row.with_min_x(row.right() - 40.);
            let label = row.with_max_x(action.left() - 8.);
            let chosen = self
                .selected
                .get(&missing.index)
                .and_then(|path| path.file_name())
                .and_then(|name| name.to_str());
            let info = chosen.unwrap_or(missing.reason);
            let name = format!("{}  ·  {}", entry.label(), &entry.sha512[..12]);
            pane::caption(ui, label.with_max_y(label.center().y), &name, TEXT, true);
            pane::caption(
                ui,
                label.with_min_y(label.center().y),
                info,
                if chosen.is_some() { MINT } else { AMBER },
                false,
            );
            if btn(
                ui,
                action,
                "folder",
                "",
                t("选择可信的同一份 JAR", "Choose a trusted matching JAR"),
                Tone::Tab,
            )
            .clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("JAR", &["jar"])
                    .pick_file()
            {
                self.selected.insert(missing.index, path);
            }
        });
    }
}

fn rows(ui: &mut Ui, area: Rect, key: &str, count: usize, mut draw: impl FnMut(&Ui, Rect, usize)) {
    if !area.is_positive() {
        return;
    }
    let mut body = ui.new_child(UiBuilder::new().id_salt(("room-diff", key)).max_rect(area));
    body.set_clip_rect(area.intersect(ui.clip_rect()));
    body.spacing_mut().item_spacing.y = 2.;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .max_height(area.height())
        .show_rows(&mut body, 42., count, |ui, range| {
            for index in range {
                let (_, row) = ui.allocate_space(vec2((ui.available_width() - 10.).max(1.), 42.));
                let controls = ui.new_child(UiBuilder::new().id_salt(index).max_rect(row));
                draw(&controls, row, index);
            }
        });
}

fn differences(ui: &mut Ui, area: Rect, host: &Manifest, comparison: Option<&[Row]>, key: &str) {
    let count = comparison.map_or(host.mods.len(), <[Row]>::len);
    if count == 0 && area.is_positive() {
        line(
            ui,
            area,
            t("没有启用的模组", "No enabled mods"),
            14.,
            false,
            MUTED,
            Align::Center,
        );
        return;
    }
    rows(ui, area, key, count, |ui, row, index| {
        let diff = comparison.map(|list| &list[index]);
        let module = if let Some(diff) = diff {
            diff.host.map(|pos| &host.mods[pos])
        } else {
            host.mods.get(index)
        };
        let status =
            diff.map(|row| row.difference)
                .unwrap_or_else(|| match host.mods[index].side {
                    Side::Client => Difference::Client,
                    Side::Server => Difference::Server,
                    _ => Difference::Unknown,
                });
        let (label, color) = match status {
            Difference::Missing => (t("缺少", "Missing"), AMBER),
            Difference::Changed => (t("文件不同", "Different file"), AMBER),
            Difference::Extra => (t("本机额外", "Local extra"), AMBER),
            Difference::Unknown if module.is_some_and(|entry| entry.side == Side::Both) => {
                (t("未比较", "Unchecked"), MUTED)
            }
            Difference::Unknown => (t("运行侧未知", "Unknown side"), MUTED),
            Difference::Client => (t("仅客户端", "Client only"), MINT),
            Difference::Server => (t("仅服务端", "Server only"), MUTED),
            Difference::Same => (t("文件一致", "Exact file"), MINT),
        };
        let local = diff.map(|row| row.local.as_str()).unwrap_or("");
        let name = module
            .map(|entry| entry.label())
            .unwrap_or_else(|| local.to_owned());
        let main = row.with_max_x(row.right() - 128.);
        let side = row.with_min_x(main.right() + 6.);
        line(ui, side, label, 13., true, color, Align::Max);
        if let Some(entry) = module {
            let summary = if local.is_empty() || status == Difference::Same {
                format!("{}  ·  {}", t("房主", "Host"), &entry.sha512[..12])
            } else {
                format!(
                    "{} {}   ·   {} {local}",
                    t("房主", "Host"),
                    &entry.sha512[..12],
                    t("本机", "Local")
                )
            };
            pane::caption(ui, main.with_max_y(row.center().y), &name, TEXT, true);
            pane::caption(ui, main.with_min_y(row.center().y), &summary, MUTED, false);
        } else {
            pane::caption(
                ui,
                main,
                &format!("{}  ·  {name}", t("本机", "Local")),
                TEXT,
                false,
            );
        }
    });
}
