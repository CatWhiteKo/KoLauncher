//! 已授权世界的列表与人工复核。界面从不回填系统密钥环中的登录信息。
use super::*;

impl Panel {
    pub(in crate::settings::studio::sync) fn subscriptions(
        &mut self,
        ui: &mut Ui,
        lib: &Library,
        busy: bool,
    ) -> Result<bool> {
        let revision = REVISION.load(Ordering::Acquire);
        if self
            .rules
            .as_ref()
            .is_none_or(|(stamp, _)| *stamp != revision)
        {
            self.rules = Some((revision, Rules::load(&lib.root)?));
        }
        let Some((_, rules)) = &self.rules else {
            return Ok(false);
        };
        if rules.0.is_empty() {
            return Ok(false);
        }
        ui.strong(t("自动同步", "Auto sync"));
        for rule in &rules.0 {
            let instance = lib.instances.iter().find(|item| item.uuid == rule.instance);
            let label = instance
                .map(Instance::label)
                .unwrap_or(t("实例已移走", "Instance missing"));
            let state = if rule.paused && !busy {
                t("待核对 · ", "Review · ")
            } else {
                ""
            };
            let summary = format!("{state}{}   /   {}   ·   {}", label, rule.world, rule.host);
            let (disable, inspect) = ui
                .horizontal(|ui| {
                    let remove = ui
                        .add_enabled_ui(!busy, |ui| {
                            icon(
                                ui,
                                "close",
                                t("停用并清除同步凭据", "Disable and forget credentials"),
                            )
                            .clicked()
                        })
                        .inner;
                    let inspect = ui
                        .add_enabled_ui(
                            !busy && instance.is_some_and(|item| !item.sleeping()),
                            |ui| {
                                icon(
                                    ui,
                                    "inspect",
                                    t(
                                        "核对本机和已授权的远端版本",
                                        "Review local and remote versions",
                                    ),
                                )
                                .clicked()
                            },
                        )
                        .inner;
                    clipped(ui, &summary);
                    (remove, inspect)
                })
                .inner;
            if inspect && let Some(item) = instance.cloned() {
                // 对比复用用户明确选择的凭据，绝不把密码还原到文本框，也不自动覆盖两端的进度。
                let selected = rule.clone();
                let root = lib.root.clone();
                self.instance = item.id.clone();
                self.world = selected.world.clone();
                self.notice.clear();
                self.task = Some(Task::start(
                    ui.ctx(),
                    t("比较世界文件", "Comparing world files"),
                    move |job| {
                        ensure!(
                            item.read_target(&root)? == item
                                && Rules::load(&root)?.0.contains(&selected),
                            "同步登记已变化。"
                        );
                        let access = selected.access(&root)?;
                        let endpoint = Endpoint::Dav {
                            url: checked_url(&access.url, &access.user, &access.password)?,
                            user: access.user,
                            password: access.password,
                        };
                        let mut state = compare(item, selected.world.clone(), endpoint, job)?;
                        if let State::Compared(plan) = &mut state {
                            plan.subscription = Some(selected);
                        }
                        Ok(state)
                    },
                ));
                return Ok(true);
            }
            if disable {
                let selected = rule.clone();
                let root = lib.root.clone();
                self.instance = instance.map(|item| item.id.clone()).unwrap_or_default();
                self.task = Some(Task::start(
                    ui.ctx(),
                    t("停用自动同步", "Disable auto sync"),
                    move |job| {
                        let _edit = EDIT.lock().expect("同步设置锁异常");
                        let mut rules = Rules::load(&root)?;
                        ensure!(rules.0.contains(&selected), "同步登记已变化。");
                        job.commit()?;
                        selected.revoke()?;
                        rules.0.retain(|rule| *rule != selected);
                        rules.save(&root)?;
                        Ok(State::Complete(
                            t("已停用自动同步", "Auto sync disabled").into(),
                        ))
                    },
                ));
                return Ok(true);
            }
        }
        ui.separator();
        Ok(false)
    }
}
