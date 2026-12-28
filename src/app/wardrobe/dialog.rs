//! 有外部影响的重置和改名、移除本地资料都需要明确确认。试穿与文件选择不执行写操作。
use crate::locale::tr;
use super::*;
use crate::app::dialogs::{heading, modal};

pub(super) enum Prompt {
    Forget,
    Reset,
    Unstar(Look),
    Rename(Rename),
}

#[derive(Default)]
pub(super) struct Rename {
    value: String,
    focused: bool,
    checking: Option<Task<()>>,
    available: Option<String>,
    error: Option<String>,
}

impl Launcher {
    pub(in crate::app) fn wardrobe_dialog(&mut self, ctx: &Context) {
        let Some(mut prompt) = self.wardrobe.person.dialog.take() else {
            return;
        };
        let Some(user) = self.lib.accounts.first().cloned() else {
            return;
        };
        // 账户发生变化后，不得把已打开的确认框转给新角色。
        if self.wardrobe.person.owner.as_ref() != Some(&user) {
            return;
        }
        let mut cancel = false;
        let mut submit = false;
        let result = modal("wardrobe-dialog").show(ctx, |ui| {
            ui.set_width(372.);
            if let Prompt::Rename(form) = &mut prompt {
                form.show(ui, &user, self.sessions.get(&user), &mut cancel, &mut submit);
                return;
            }
            let (key, title, description, action) = match &prompt {
                Prompt::Forget => (
                    "signout",
                    tr("从本机移除账号"),
                    if user.offline() {
                        format!("将移除离线角色 {}。存档与本机收藏会保留。", user.name)
                    } else {
                        format!(
                            "将移除 {} 的本机登录记录和刷新凭据。微软账号、存档与本机收藏会保留。",
                            user.name
                        )
                    },
                    tr("移除"),
                ),
                Prompt::Reset => (
                    "reset",
                    tr("恢复默认皮肤"),
                    format!(
                        "{} 的正版皮肤将恢复为游戏默认外观。要保留当前皮肤，请先将它收藏到本机。",
                        user.name
                    ),
                    tr("恢复默认"),
                ),
                Prompt::Unstar(look) => (
                    "favorite",
                    tr("取消收藏"),
                    format!(
                        "将从本机衣柜移除「{}」的收藏副本。原始 PNG 和线上穿戴不受影响。",
                        look.name
                    ),
                    tr("取消收藏"),
                ),
                Prompt::Rename(_) => unreachable!(),
            };
            heading(ui, key, title, AMBER);
            ui.add(Label::new(description).wrap());
            ui.add_space(7.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                submit = button(ui, "", action, true).clicked();
                cancel = button(ui, "", tr("返回"), false).clicked();
            });
        });
        if cancel || result.should_close() {
            return;
        }
        if !submit {
            self.wardrobe.person.dialog = Some(prompt);
            return;
        }
        // 各操作只从确认按钮发出一次。提交期间其余账号控件会暂时禁用。
        match prompt {
            Prompt::Forget => {
                let result = self.forget_user(&user);
                self.report(result);
            }
            Prompt::Unstar(look) => {
                let result = self.wardrobe.shelf.favorite(&self.lib.root, &look, false);
                if self.report(result).is_some() {
                    self.wardrobe.tiles.clear();
                    self.wardrobe.person.draft = None;
                }
            }
            Prompt::Reset => self.profile_request(Action::Reset),
            Prompt::Rename(form) if form.available.as_ref() == Some(&form.value) => {
                self.profile_request(Action::Rename(form.value));
            }
            Prompt::Rename(_) => {}
        }
    }
}

impl Rename {
    fn show(
        &mut self,
        ui: &mut Ui,
        user: &Account,
        player: Option<&Player>,
        cancel: &mut bool,
        submit: &mut bool,
    ) {
        heading(ui, "edit", tr("更改 Java 版玩家名"), MINT);
        ui.label(format!(
            "当前玩家名为 {}，改名后需等待 30 天才能再次更改。",
            user.name
        ));
        let edit = ui.add_sized(
            vec2(ui.available_width(), 36.),
            TextEdit::singleline(&mut self.value)
                .hint_text(tr("3–16 位英文字母、数字或下划线"))
                .vertical_align(Align::Center)
                .margin(Margin::symmetric(10, 6)),
        );
        if !self.focused {
            edit.request_focus();
            self.focused = true;
        }
        if edit.changed() {
            // 任何一个字符改变都会使之前的检查失效，旧请求不会将新输入标为可用。
            self.checking = None;
            self.available = None;
            self.error = None;
        }
        if let Some(result) = Task::take(&mut self.checking) {
            match result {
                Ok(()) => self.available = Some(self.value.clone()),
                Err(e) => self.error = Some(format!("{e:#}")),
            }
        }
        let verified = self.available.as_ref() == Some(&self.value);
        let valid = account::valid_name(&self.value) && self.value != user.name;
        let ready =
            valid && self.checking.is_none() && player.is_some_and(|p| p.account.uuid == user.uuid);
        if let Some(error) = &self.error {
            ui.colored_label(ERROR, error);
        } else if verified {
            ui.colored_label(
                MINT,
                format!("{} 可用。确认将正版玩家名改为此名称？", self.value),
            );
        } else if self.checking.is_some() {
            ui.colored_label(MUTED, tr("正在检查玩家名…"));
        } else if !self.value.is_empty() && !valid {
            ui.colored_label(
                ERROR,
                if self.value == user.name {
                    tr("请输入不同的玩家名。")
                } else {
                    tr("请检查长度和字符。")
                },
            );
        } else {
            ui.add_space(22.);
        }
        // 回车只用于主动检查，不会在网络响应到来时自动提交不可立即撤销的改名请求。
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        ui.add_space(5.);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_enabled_ui(ready, |ui| {
                if verified {
                    *submit = button(ui, "", tr("确认改名"), true).clicked();
                } else if (button(ui, "", tr("检查可用性"), true).clicked() || enter)
                    && ready
                    && let Some(player) = player.cloned()
                {
                    self.error = None;
                    let name = self.value.clone();
                    self.checking = Some(Task::start(ui.ctx(), "检查玩家名", move |job| {
                        profile::check_name(&player, &name, job)
                    }));
                }
            });
            *cancel = button(ui, "", tr("取消"), false).clicked();
        });
    }
}
