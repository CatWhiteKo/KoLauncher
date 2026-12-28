//! 账号中心拥有独立的试穿状态。只有收到 Minecraft 验证过的资料才会更新启动身份和头像。
mod dialog;
mod local;
mod model;
mod stage;
mod view;

use super::*;
use crate::account::profile::{self, Action, NameChange, Profile};
use image::RgbaImage;
use local::{Look, Shelf};

/// 真实穿戴和当前试穿分别存储。离开披风页会还原披风，不会把未提交的选择混入皮肤上传。
struct Cloak {
    id: String,
    name: String,
    pixels: Option<RgbaImage>,
}

#[derive(Default)]
struct Person {
    owner: Option<Account>,
    // 保存服务端核实后的外观，UI 不再复制或长期持有另一份访问令牌。
    worn: Option<Look>,
    extra: Vec<Look>,
    capes: Vec<Cloak>,
    active_cape: Option<String>,
    change: Option<NameChange>,
    verified: bool,
    warning: Option<String>,
    error: Option<String>,
    needs_authorization: bool,
    // 以单独的通道接收本次操作，异步结果只能更新发起操作的账号。
    request: Option<Task<Profile>>,
    writing: bool,
    // 改名和更换披风成功后继续保留本地试穿，只有更换或重置皮肤才应切回实际穿戴。
    updating_skin: bool,
    // 仅这几个字段属于当前试穿，不会写入启动参数。
    draft: Option<Look>,
    cloak: Option<String>,
    cape_tab: bool,
    dialog: Option<dialog::Prompt>,
}

impl Person {
    fn set_cape_tab(&mut self, stage: &mut stage::Stage, cape: bool) {
        if self.cape_tab != cape {
            self.cape_tab = cape;
            self.cloak.clone_from(&self.active_cape);
            if cape {
                stage.model.back();
            } else {
                stage.model.reset();
            }
        }
    }

    fn selected<'a>(&'a self, courier: &'a Look) -> &'a Look {
        self.draft
            .as_ref()
            .or(self.worn.as_ref())
            .unwrap_or(courier)
    }

    fn equipped(&self, look: &Look) -> bool {
        self.worn
            .as_ref()
            .is_some_and(|w| w.id == look.id && w.slim == look.slim)
    }

    fn can_write(&self) -> bool {
        self.request.is_none() && self.verified && self.error.is_none()
    }
}

pub(super) struct Wardrobe {
    pub open: bool,
    shelf: Shelf,
    person: Person,
    courier: Option<Look>,
    stage: stage::Stage,
    tiles: HashMap<String, TextureHandle>,
}

impl Wardrobe {
    pub fn new(ctx: &Context, root: &Path) -> Self {
        Self {
            open: false,
            shelf: Shelf::open(ctx, root),
            person: Person::default(),
            courier: None,
            stage: stage::Stage::default(),
            tiles: HashMap::new(),
        }
    }

    /// 顶栏与账号列表读同一份头像，不向导航组件暴露本机收藏的存储细节。
    pub fn portrait(&self, ui: &Ui, area: Rect, uuid: &str) {
        self.shelf.portrait(ui, area, uuid);
    }

    pub fn writing(&self) -> bool {
        self.person.writing
    }

    pub fn confirming(&self) -> bool {
        self.open && self.person.dialog.is_some()
    }

    /// 完成微软登录后丢弃之前的读取通道。下一帧在新身份下刷新，包括同一个账号重新授权的情形。
    pub fn logged_in(&mut self) {
        self.person = Person::default();
    }

    fn change_owner(&mut self, user: &Account) {
        self.person = Person {
            owner: Some(user.clone()),
            ..Person::default()
        };
        self.stage.model.reset();
        self.tiles.clear();
    }

    /// 同一账号的照片、改名资料和披风在同一帧发布，杜绝加载到一半混用不同的在线档案。
    fn accept(&mut self, ctx: &Context, root: &Path, data: Profile) -> Player {
        let p = &mut self.person;
        let mut warnings = data.warning.into_iter().collect::<Vec<_>>();
        let mut worn = None;
        p.extra.clear();
        for (i, skin) in data.skins.into_iter().enumerate() {
            let Some(bytes) = skin.png else { continue };
            let name = if skin.active {
                format!("{} 的皮肤", data.player.account.name)
            } else {
                format!("在线皮肤 {}", i + 1)
            };
            match Look::read(&bytes, name, Some(skin.slim)) {
                Ok(mut look) if skin.active => {
                    // 优先使用本地已有的皮肤名称，收藏后不把“当前穿戴”误当成永久名称。
                    if let Some(saved) = self
                        .courier
                        .iter()
                        .chain(&self.shelf.looks)
                        .chain(&p.draft)
                        .find(|candidate| candidate.id == look.id)
                    {
                        look.name.clone_from(&saved.name);
                    }
                    worn = Some(look);
                }
                Ok(look) => p.extra.push(look),
                Err(e) => {
                    eprintln!("皮肤 {} 解码失败，{e:#}", skin.id);
                    warnings.push("部分皮肤无法预览。".into());
                }
            }
        }
        // 下载失败时保留上次的头像缓存，绝不把示例角色当作玩家的真实头像。
        if let Some(look) = &worn
            && let Err(e) = self
                .shelf
                .cache_face(ctx, root, &data.player.account.uuid, Some(look))
        {
            eprintln!("无法更新本机头像，{e:#}");
            warnings.push("本机头像缓存写入失败。".into());
        }
        p.worn = worn;
        p.capes.clear();
        p.active_cape = None;
        for cape in data.capes {
            if cape.active {
                p.active_cape = Some(cape.id.clone());
            }
            let pixels = cape.png.as_deref().and_then(|bytes| {
                local::cape(bytes)
                    .map_err(|e| {
                        eprintln!("披风解码失败，{e:#}");
                        warnings.push("部分披风无法预览。".into());
                    })
                    .ok()
            });
            p.capes.push(Cloak {
                id: cape.id,
                name: cape.alias,
                pixels,
            });
        }
        p.cloak.clone_from(&p.active_cape);
        p.owner = Some(data.player.account.clone());
        p.change = data.change;
        p.verified = true;
        p.error = None;
        p.warning = (!warnings.is_empty()).then(|| warnings.join(" "));
        self.tiles.clear();
        data.player
    }
}

impl Launcher {
    pub(super) fn open_wardrobe(&mut self) {
        self.leave_transfer();
        self.wardrobe.open = true;
        self.wardrobe.courier.get_or_insert_with(Look::courier);
        // 保留原页面、滚动位置与下载任务。每次进入均刷新线上状态，避免显示过时的改名资格。
        self.sync_person();
        if self.wardrobe.person.request.is_none() {
            self.profile_request(Action::Refresh);
        }
        self.ctx.request_repaint();
    }

    pub(super) fn close_wardrobe(&mut self) {
        if self.wardrobe.writing() || self.wardrobe.confirming() {
            return;
        }
        // 关闭时只丢弃预览和显存，未完成的资料读取仍可更新真实头像。
        self.wardrobe.open = false;
        self.wardrobe.tiles.clear();
        let p = &mut self.wardrobe.person;
        p.draft = None;
        p.cape_tab = false;
        p.cloak.clone_from(&p.active_cape);
        self.wardrobe.stage = stage::Stage::default();
        self.ctx.request_repaint();
    }

    fn sync_person(&mut self) {
        let Some(active) = self.lib.accounts.first() else {
            return;
        };
        if self.wardrobe.person.owner.as_ref() != Some(active) {
            self.wardrobe.change_owner(active);
            // 已登记的正版角色静默更新头像。凭据失效只在账号中心展示重登入口，不打断首页。
            self.profile_request(Action::Refresh);
        }
    }

    fn profile_request(&mut self, action: Action) {
        let p = &mut self.wardrobe.person;
        let Some(user) = self.lib.accounts.first().cloned() else {
            return;
        };
        if user.offline() || p.request.is_some() || p.owner.as_ref() != Some(&user) {
            return;
        }
        let writing = !matches!(action, Action::Refresh);
        if writing && !p.can_write() {
            return;
        }
        p.writing = writing;
        p.updating_skin = matches!(action, Action::Upload { .. } | Action::Reset);
        p.error = None;
        p.needs_authorization = false;
        p.warning = None;
        let cached = self.sessions.get(&user).cloned();
        p.request = Some(Task::start(&self.ctx, "同步角色资料", move |job| {
            profile::run(user, cached, action, job)
        }));
    }

    pub(super) fn poll_wardrobe(&mut self) {
        // 登录页独占凭据交互。已放弃的只读请求即使晚到也不能改变接下来登录的账号。
        if self.login.is_some() {
            if !self.wardrobe.writing() && self.wardrobe.person.request.take().is_some() {
                // 从添加页取消返回时也要恢复被打断的资料读取。
                self.wardrobe.person.owner = None;
            }
            return;
        }
        self.sync_person();
        let p = &mut self.wardrobe.person;
        if let Some(result) = Task::take(&mut p.request) {
            let writing = std::mem::take(&mut p.writing);
            let updating_skin = std::mem::take(&mut p.updating_skin);
            match result {
                Ok(data)
                    if self.lib.accounts.first().is_some_and(|a| {
                        a.uuid == data.player.account.uuid
                            && a.client_id == data.player.account.client_id
                    }) =>
                {
                    // 完成皮肤写入后以服务器实际回复替换试穿，刷新或改名时保留本地草稿。
                    let player = self.wardrobe.accept(&self.ctx, &self.lib.root, data);
                    if updating_skin && self.wardrobe.person.worn.is_some() {
                        self.wardrobe.person.draft = None;
                    }
                    if self.lib.accounts.first() != Some(&player.account)
                        && let Err(e) = self.lib.choose(player.account.clone())
                    {
                        self.warn(format!("云端角色已更新，本机资料无法写入。{e:#}"));
                        self.wardrobe.person.owner = self.lib.accounts.first().cloned();
                    }
                    self.sessions.remember(player);
                }
                Ok(_) => self.warn("返回的角色与当前账号不一致，未更新本机资料。"),
                Err(e) => {
                    let message = format!("{e:#}");
                    eprintln!("同步 Minecraft 角色失败，{message}");
                    p.needs_authorization = e.is::<account::AuthorizationRequired>();
                    p.error = Some(message.clone());
                    p.verified = false;
                    if writing {
                        self.warn(message);
                    }
                }
            }
        }
    }

    fn switch_user(&mut self, account: Account) {
        if self.wardrobe.writing() || self.lib.accounts.first() == Some(&account) {
            return;
        }
        let result = self.lib.choose(account);
        if self.report(result).is_some() {
            // 即刻丢弃旧角色的资料请求。下一帧由 poll_wardrobe 读取新角色自己的会话。
            self.wardrobe.logged_in();
            self.ctx.request_repaint();
        }
    }

    fn forget_user(&mut self, user: &Account) -> Result<()> {
        ensure!(
            !self.wardrobe.writing() && self.lib.accounts.first() == Some(user),
            "当前账号已变化或仍在更新。"
        );
        self.wardrobe.person.request = None;
        // 凭据清除失败时保留本机条目供重试。不会注销微软账号，也不影响正在运行的实例。
        account::forget(user)?;
        self.sessions.remove(user);
        self.lib.forget_account(user)?;
        self.wardrobe.person = Person::default();
        if self.lib.accounts.is_empty() {
            self.close_wardrobe();
            self.login = Some(Login::default());
        } else {
            self.sync_person();
        }
        self.wardrobe
            .shelf
            .cache_face(&self.ctx, &self.lib.root, &user.uuid, None)
    }

    pub(super) fn wardrobe_drop(&mut self, paths: &[PathBuf]) {
        if self.wardrobe.confirming() || self.wardrobe.writing() {
            return;
        }
        let [path] = paths else {
            self.warn("请一次选择一张 PNG 皮肤。");
            return;
        };
        if let Some(look) = self.report(Look::import(path)) {
            let w = &mut self.wardrobe;
            w.person.set_cape_tab(&mut w.stage, false);
            w.person.draft = Some(look);
            w.stage.model.reset();
            self.ctx.request_repaint();
        }
    }
}

#[test]
fn switch_accounts_reuses_each_session() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut lib = Library::open_portable(temp.path())?;
    let account = |name: &str| Account {
        name: name.to_owned(),
        uuid: uuid::Uuid::new_v4().simple().to_string(),
        client_id: account::client_id().to_owned(),
    };
    let a = account("Player_A");
    let b = account("Player_B");
    let offline = Account::local("Local_Test")?;
    for user in [&offline, &b, &a] {
        lib.choose(user.clone())?;
    }
    let mut app = Launcher::new(Context::default(), lib, None);
    for (user, xuid) in [(&a, "123"), (&b, "456")] {
        app.sessions.remember(Player {
            account: user.clone(),
            access_token: format!("test-session-{xuid}"),
            xuid: xuid.to_owned(),
        });
    }

    // 在下一帧的后台资料查询发起前检查切换结果，不访问微软或系统凭据。
    for (user, expected) in [(&b, Some("456")), (&offline, None), (&a, Some("123"))] {
        app.switch_user(user.clone());
        assert!(app.login.is_none() && app.lib.accounts.first() == Some(user));
        assert_eq!(app.sessions.get(user).map(|p| p.xuid.as_str()), expected);
    }
    let mut renamed = b.clone();
    renamed.name = "Renamed".into();
    assert_eq!(app.sessions.get(&renamed).unwrap().xuid, "456");
    renamed.client_id = uuid::Uuid::new_v4().to_string();
    assert!(app.sessions.get(&renamed).is_none());
    app.sessions.remove(&a);
    assert!(app.sessions.get(&a).is_none() && app.sessions.get(&b).is_some());
    Ok(())
}
