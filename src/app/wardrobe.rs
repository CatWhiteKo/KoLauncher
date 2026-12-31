//! 账号中心拥有独立的试穿状态。只有收到 Minecraft 验证过的资料才会更新启动身份和头像。
mod dialog;
mod local;
pub(super) mod model;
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
    // 是否需要在登录页退出后重新拉取资料，与本地试穿归属分开，不能用清空 owner 表示。
    refresh_pending: bool,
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

    // 仅衣柜试穿区允许草稿优先；离线角色没有线上穿戴，回到其本机首页外观。
    fn selected<'a>(&'a self, fallback: &'a Look) -> &'a Look {
        self.draft
            .as_ref()
            .or(self.worn.as_ref())
            .unwrap_or(fallback)
    }

    /// 返程终点和日常首页共用同一份穿戴规则，不能把刚预览的草稿当成已确认的外观。
    fn home<'a>(&'a self, shelf: &'a Shelf, account: &Account) -> (Option<&'a Look>, Option<&'a RgbaImage>) {
        if account.offline() {
            // 离线选择按 UUID 独立存放，重启后无需先打开衣柜，也绝不继承线上披风。
            (shelf.offline_home(account), None)
        } else if self.owner.as_ref() == Some(account) {
            // 仅复用该账号最近一次同步确认的穿戴；换人到资料到达之间不能借用上一位玩家。
            (self.worn.as_ref(), self.cape_pixels(self.active_cape.as_deref()))
        } else {
            (None, None)
        }
    }

    fn equipped(&self, look: &Look) -> bool {
        self.worn.as_ref().is_some_and(|worn| worn.same_style(look))
    }

    // 调用方明确传入已穿戴或试穿的披风编号；无图时不借用其他披风。
    fn cape_pixels(&self, id: Option<&str>) -> Option<&RgbaImage> {
        let id = id?;
        self.capes
            .iter()
            .find(|cape| cape.id == id)?
            .pixels
            .as_ref()
    }

    /// 已穿戴的图片仍排在首格，但点回这一格应试穿玩家收藏的模型，不能改写服务器确认的穿戴记录。
    fn worn_tile<'a>(&'a self, shelf: &'a Shelf) -> Option<&'a Look> {
        let worn = self.worn.as_ref()?;
        Some(shelf.looks.iter().find(|saved| saved.id == worn.id).unwrap_or(worn))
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
    pub fn portrait(&self, ui: &Ui, area: Rect, account: &Account) {
        self.shelf.portrait(ui, area, account);
    }

    /// 首页只借用已确认的外观，不触发同步，也不读取试穿皮肤或试穿披风。
    pub(super) fn home_skin<'a>(
        &'a mut self,
        account: &Account,
    ) -> (&'a RgbaImage, bool, Option<&'a RgbaImage>) {
        let (skin, cape) = self.person.home(&self.shelf, account);
        // 无可用贴图时才解码内置皮肤，保留该账号独立确认且可用的披风。
        let look = match skin {
            Some(look) => look,
            None => self.courier.get_or_insert_with(Look::courier),
        };
        (&look.pixels, look.slim, cape)
    }

    pub fn writing(&self) -> bool {
        self.person.writing
    }

    pub fn confirming(&self) -> bool {
        self.open && self.person.dialog.is_some()
    }

    /// 续权可能带回新昵称，草稿归属只认同类型角色的 UUID，不沿用旧的授权状态或资料请求。
    pub(super) fn change_owner(&mut self, user: &Account) {
        let same_player = self.person.owner.as_ref().is_some_and(|owner| {
            owner.offline() == user.offline() && owner.uuid.eq_ignore_ascii_case(&user.uuid)
        });
        // 整体移交未收藏的图片和手臂模型，切换角色则随旧档案一并丢弃，绝不跨账号试穿。
        let draft = if same_player { self.person.draft.take() } else { None };
        self.person = Person {
            owner: Some(user.clone()),
            draft,
            refresh_pending: true,
            ..Person::default()
        };
        self.stage.model.reset();
        self.tiles.clear();
    }

    pub(super) fn signed_in(&mut self, ctx: &Context, auth: account::Authorized) {
        // 使用登录任务已取得的档案，替代切换角色时的自动恢复任务，两者不能同时发起。
        self.change_owner(&auth.player.account);
        self.person.refresh_pending = false;
        self.person.request = Some(Task::start(ctx, "同步角色资料", move |job| {
            profile::from_login(auth, job)
        }));
    }

    /// 同一账号的照片、改名资料和披风在同一帧发布，杜绝加载到一半混用不同的在线档案。
    fn accept(&mut self, ctx: &Context, root: &Path, data: Profile) -> Player {
        let p = &mut self.person;
        let mut warnings = data.warning.clone().into_iter().collect::<Vec<_>>();
        let mut worn = None;
        p.extra.clear();
        for (i, skin) in data.skins.iter().enumerate() {
            let Some(bytes) = &skin.png else { continue };
            let name = if skin.active {
                format!("{} 的皮肤", data.player.account.name)
            } else {
                format!("在线皮肤 {}", i + 1)
            };
            match Look::read(bytes, name, Some(skin.slim)) {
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
        // 没有自定义皮肤也要记录档案，避免把默认皮肤误当成尚未同步。
        if let Err(error) = self.shelf.cache_profile(ctx, root, &data, worn.as_ref()) {
            eprintln!("无法缓存本机角色资料，{error:#}");
            warnings.push("本机角色资料缓存写入失败。".into());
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
        // 打开页面只同步当前身份，不能把导航当成用户主动刷新。
        self.sync_person();
        self.ctx.request_repaint();
    }

    /// 只响应用户主动返回。移除账号、快捷启动和命令面板切页仍然直接关闭，不绕道角色首页。
    pub(super) fn back_from_wardrobe(&mut self, ui: &Ui, body: Rect) {
        if self.wardrobe.writing() || self.wardrobe.confirming() {
            return;
        }
        if self.page == Page::Library
            && self.lib.activity().look.home == theme::HomeLayout::Character
            && !self.lib.accounts.is_empty()
            && ui.style().animation_time > 0.
        {
            // 暂不清空试衣台，保留真实的走跑相位、暂停状态以及玩家手动调整的镜头。
            self.sidebar.expedition.return_home(ui, body);
        } else {
            self.close_wardrobe();
        }
    }

    /// 在锁定本帧页面之前处理返回。抵达首页的这一帧也由共享转场接管，避免再叠一次整页动画。
    pub(super) fn wardrobe_motion(&mut self, ui: &mut Ui, body: Rect, active: bool) -> bool {
        if active && self.palette.is_none() && accepts_shortcuts(ui)
            && !self.wardrobe.writing() && !self.wardrobe.confirming()
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.back_from_wardrobe(ui, body);
        }
        let returning = self.sidebar.expedition.returning();
        let active = active && self.wardrobe.open && !self.lib.accounts.is_empty();
        if self.sidebar.expedition.advance_arrival(ui, body, active) {
            if returning {
                self.prepare_home_return(ui, body);
            }
            return true;
        }
        // 到达终点、失焦或临时关闭动效，都要完成用户已经请求的返回，不能留在衣柜。
        if returning && self.wardrobe.open {
            self.close_wardrobe();
            return active;
        }
        false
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
        }
        let person = &mut self.wardrobe.person;
        if active.offline() || self.lib.account_removal_pending(active) || person.request.is_some() {
            return;
        }
        // 只在首次恢复、换人、登录返回或当前票据临期时发起一项任务。
        // 失败后不在每帧或反复进页时重试，保留 F5 和手动重新授权入口。
        if std::mem::take(&mut person.refresh_pending) {
            self.profile_request(self.wardrobe.shelf.restore(active));
            return;
        }
        if !person.verified || person.error.is_some() {
            return;
        }
        let Some(player) = self.sessions.get(active) else { return };
        let delay = player.refresh_in();
        if delay.is_zero() {
            // 已进入续期窗口的会话无需复制旧快照，直接在后台检查是否已有其他任务完成续期。
            self.profile_request(Action::Refresh);
        } else {
            // 界面事件可能提前唤醒并消耗原定时器，每帧只声明剩余等待时间，不轮询服务器。
            self.ctx.request_repaint_after(delay);
        }
    }

    fn profile_request(&mut self, action: Action) {
        let p = &mut self.wardrobe.person;
        let Some(user) = self.lib.accounts.first().cloned() else {
            return;
        };
        // 重新进入衣柜、切换角色及按 F5 都不能重新获取尚待移除账号的会话。
        if user.offline()
            || self.lib.account_removal_pending(&user)
            || p.request.is_some()
            || p.owner.as_ref() != Some(&user)
        {
            return;
        }
        let writing = action.writing();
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
                // 从添加页取消返回时也要恢复被打断的资料读取，但保留草稿的真实归属。
                self.wardrobe.person.refresh_pending = true;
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
                    // 首帧接收任务后即使没有新的界面事件，也要在临期时唤醒。
                    self.ctx.request_repaint_after(player.refresh_in());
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
        let result = self.lib.choose(account.clone());
        if self.report(result).is_some() {
            // 即刻丢弃旧角色的资料请求。下一帧由 poll_wardrobe 读取新角色自己的会话。
            self.wardrobe.change_owner(&account);
            self.ctx.request_repaint();
        }
    }

    fn forget_user(&mut self, user: &Account) -> Result<()> {
        self.forget_user_with(user, account::forget)
    }

    fn forget_user_with(
        &mut self,
        user: &Account,
        forget_credentials: impl FnOnce(&Account) -> Result<()>,
    ) -> Result<()> {
        ensure!(
            !self.wardrobe.writing() && self.lib.accounts.first() == Some(user),
            "当前账号已变化或仍在更新。"
        );
        // 待移除标记写盘成功后再取消读取，避免配置冲突打断正常会话。取消先于密钥环清理，
        // 让旧任务在凭据锁内的最后一次取消检查生效，不能在清理后写回刷新凭据。
        let mut interrupted = false;
        let result = self.lib.forget_account(user, || {
            interrupted = self.wardrobe.person.request.take().is_some();
            forget_credentials(user)
        });
        if let Err(error) = result {
            if self.lib.account_removal_pending(user) {
                // 凭据可能已清除，必须同时撤下旧会话、已验证标记和线上写入口，保留本机条目供重试。
                self.sessions.remove(user);
                self.wardrobe.change_owner(user);
            } else if interrupted {
                // 密钥环拒绝移除且配置已回退时，继续此前被打断的读取，原有可用会话不受影响。
                self.wardrobe.person.refresh_pending = true;
            }
            return Err(error);
        }

        // 两处都已完成才切换到下一位玩家，不影响已启动的游戏。
        self.sessions.remove(user);
        self.wardrobe.person = Person::default();
        if self.lib.accounts.is_empty() {
            self.close_wardrobe();
            self.login = Some(Login::default());
        } else {
            self.sync_person();
        }
        // 账号移除成功后才清理它的头像与离线首页副本，公共收藏始终保留。
        self.wardrobe.shelf.forget_account(&self.lib.root, user).context(
            if crate::locale::english() {
                "Account removed, but its local appearance data could not be cleared."
            } else {
                "账号已移除，但本机外观数据清理失败。"
            },
        )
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
fn reauthorization_keeps_only_same_player_draft() -> Result<()> {
    // 仅模拟登录完成后的身份交接，不启动资料请求，也不访问微软账号或系统密钥环。
    let temp = tempfile::tempdir()?;
    let mut wardrobe = Wardrobe::new(&Context::default(), temp.path());
    let mut user = Account {
        name: "Original".into(),
        uuid: uuid::Uuid::new_v4().simple().to_string(),
        client_id: account::client_id().to_owned(),
    };
    wardrobe.change_owner(&user);
    let mut draft = Look::courier();
    draft.slim = !draft.slim;
    wardrobe.person.draft = Some(draft.clone());
    wardrobe.person.worn = Some(Look::courier());
    wardrobe.person.verified = true;
    wardrobe.person.refresh_pending = false;
    wardrobe.person.needs_authorization = true;

    // 同一 UUID 续权允许昵称与字母大小写变化。草稿图片和手臂模型不变，线上状态必须重新核验。
    user.name = "Renamed".into();
    user.uuid.make_ascii_uppercase();
    wardrobe.change_owner(&user);
    let preview = wardrobe.person.draft.as_ref().unwrap();
    assert_eq!((&preview.png, preview.slim), (&draft.png, draft.slim));
    assert!(wardrobe.person.worn.is_none() && !wardrobe.person.can_write());
    assert!(wardrobe.person.refresh_pending && !wardrobe.person.needs_authorization);

    // 同名但不同 UUID 是真正换人，不能把上位玩家的试穿内容交给新账号。
    user.uuid = uuid::Uuid::new_v4().simple().to_string();
    wardrobe.change_owner(&user);
    assert!(wardrobe.person.draft.is_none());
    Ok(())
}

#[test]
fn reopening_account_page_does_not_start_a_sync() -> Result<()> {
    // 用临时账号和本地模拟的登录结果打开页面，测试过程不登录真实账号。
    let temp = tempfile::tempdir()?;
    let mut lib = Library::open_portable(temp.path())?;
    let user = Account {
        name: "Test_Player".into(),
        uuid: uuid::Uuid::new_v4().simple().to_string(),
        client_id: account::client_id().into(),
    };
    lib.choose(user.clone())?;
    let mut app = Launcher::new(Context::default(), lib, None);
    let validity = account::Validity::from_login(
        &json!({"expires_in": 3600}),
        jiff::Timestamp::now().as_second(),
    )?;
    app.sessions.remember(Player {
        account: user.clone(),
        access_token: "test-only-access".into(),
        xuid: "123".into(),
        validity: Some(validity),
    });
    app.wardrobe.change_owner(&user);
    app.wardrobe.person.refresh_pending = false;
    app.wardrobe.person.verified = true;
    // 已同步的账号反复打开不查服务器；上次同步失败也不能把每次导航变成自动重试。
    for _ in 0..2 {
        app.open_wardrobe();
        assert!(app.wardrobe.person.request.is_none());
        app.close_wardrobe();
    }
    app.wardrobe.person.verified = false;
    app.wardrobe.person.error = Some("模拟断网".into());
    app.open_wardrobe();
    assert!(app.wardrobe.person.request.is_none());
    Ok(())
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
            validity: None,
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

#[test]
fn account_removal_recovers_from_config_and_keyring_failures() -> Result<()> {
    // 仅使用临时配置和注入的清理操作，不接触真实密钥环或微软服务。
    let temp = tempfile::tempdir()?;
    let mut lib = Library::open_portable(temp.path())?;
    let user = Account {
        name: "Test_Player".into(),
        uuid: uuid::Uuid::new_v4().simple().to_string(),
        client_id: account::client_id().to_owned(),
    };
    lib.choose(user.clone())?;
    let mut app = Launcher::new(Context::default(), lib, None);
    app.wardrobe.change_owner(&user);
    app.wardrobe.person.verified = true;
    app.sessions.remember(Player {
        account: user.clone(),
        access_token: "test-session".into(),
        xuid: "123".into(),
        validity: None,
    });

    // 标记写入前发现配置冲突，绝不能提前清除凭据或让已验证会话失效。
    let path = temp.path().join("config/launcher.json");
    let original = crate::io::read_json(&path)?;
    let external_change = || -> Result<()> {
        let mut document = crate::io::read_json(&path)?;
        document["external"] = json!(true);
        crate::io::write_json(&path, &document)
    };
    external_change()?;
    let conflict = app.forget_user_with(&user, |_| panic!("配置冲突时不应操作密钥环"));
    assert!(conflict.is_err() && !app.lib.account_removal_pending(&user));
    assert!(app.sessions.get(&user).is_some() && app.wardrobe.person.can_write());

    // 只有密钥环失败时应回退本次标记，仍能使用原账号并再次发起移除。
    crate::io::write_json(&path, &original)?;
    let locked = app.forget_user_with(&user, |_| anyhow::bail!("模拟密钥环锁定"));
    assert!(locked.is_err() && crate::io::read_json(&path)? == original);
    assert!(app.sessions.get(&user).is_some() && app.wardrobe.person.can_write());

    // 清除凭据之后才发生配置冲突：条目保留用于重试，但不能继续显示已验证或接受线上写入。
    assert!(app.forget_user_with(&user, |_| external_change()).is_err());
    assert!(app.lib.accounts.first() == Some(&user) && app.lib.account_removal_pending(&user));
    assert!(app.sessions.get(&user).is_none() && !app.wardrobe.person.verified);
    drop(app);

    // 重启后不会自动恢复会话；用户确认重试且密钥环已无条目时，应能完成最后一个账号的移除。
    let lib = Library::open_portable(temp.path())?;
    assert!(lib.account_removal_pending(&user));
    let mut app = Launcher::new(Context::default(), lib, None);
    app.poll_wardrobe();
    assert!(app.wardrobe.person.request.is_none() && !app.wardrobe.person.can_write());
    app.forget_user_with(&user, |_| Ok(()))?;
    assert!(app.lib.accounts.is_empty() && !app.lib.account_removal_pending(&user));
    assert!(app.login.is_some() && crate::io::read_json(&path)?["external"] == true);
    Ok(())
}

#[cfg(test)]
fn test_look(slim: bool) -> Result<Look> {
    // 在内存生成与内置示例不同的合法皮肤，不读取玩家文件。
    let mut png = std::io::Cursor::new(Vec::new());
    RgbaImage::new(64, 64).write_to(&mut png, image::ImageFormat::Png)?;
    Look::read(png.get_ref(), "测试皮肤".into(), Some(slim))
}

#[test]
fn home_skin_ignores_previews_and_other_owners() -> Result<()> {
    // 模拟已确认的正版穿戴，同时试穿山谷信使和隐藏披风，首页仍应显示原外观。
    let temp = tempfile::tempdir()?;
    let mut wardrobe = Wardrobe::new(&Context::default(), temp.path());
    let owner = Account {
        name: "Player".into(),
        uuid: uuid::Uuid::new_v4().simple().to_string(),
        client_id: account::client_id().to_owned(),
    };
    let worn = test_look(true)?;
    let courier = Look::courier();
    let cape = RgbaImage::new(64, 32);
    wardrobe.change_owner(&owner);
    wardrobe.person.verified = true;
    wardrobe.person.worn = Some(worn.clone());
    wardrobe.person.draft = Some(courier.clone());
    wardrobe.person.active_cape = Some("active".into());
    wardrobe.person.capes.push(Cloak {
        id: "active".into(),
        name: "已穿戴披风".into(),
        pixels: Some(cape.clone()),
    });
    assert_eq!(wardrobe.home_skin(&owner), (&worn.pixels, true, Some(&cape)));

    // 换到同名的另一账号，资料尚未同步时皮肤与披风都不能沿用。
    let other = Account { uuid: uuid::Uuid::new_v4().simple().to_string(), ..owner };
    assert_eq!(wardrobe.home_skin(&other), (&courier.pixels, false, None));
    Ok(())
}

#[test]
fn offline_home_is_independent_of_favorites_and_other_accounts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let ctx = Context::default();
    let mut wardrobe = Wardrobe::new(&ctx, root);
    let first = Account::local("Local_A")?;
    let second = Account::local("Local_B")?;
    let courier = Look::courier();
    let imported = test_look(true)?;
    let favorite = Look { slim: false, ..imported.clone() };

    // 第一位直接使用导入图，第二位使用同图的经典收藏；取消收藏不能丢失任何选择。
    wardrobe.shelf.set_offline_home(root, &first, &imported, &courier)?;
    wardrobe.shelf.favorite(root, &favorite, true)?;
    wardrobe.shelf.set_offline_home(root, &second, &favorite, &courier)?;
    wardrobe.shelf.favorite(root, &favorite, false)?;
    let mut reopened = Wardrobe::new(&ctx, root);
    assert_eq!(reopened.home_skin(&first), (&imported.pixels, true, None));
    assert_eq!(reopened.home_skin(&second), (&imported.pixels, false, None));

    // 新窗口恢复默认后，旧窗口的写入应因摘要冲突失败，不能提前替换内存中的外观。
    reopened.shelf.set_offline_home(root, &first, &courier, &courier)?;
    assert_eq!(reopened.home_skin(&first), (&courier.pixels, false, None));
    assert!(wardrobe.shelf.set_offline_home(root, &second, &courier, &courier).is_err());
    assert_eq!(wardrobe.home_skin(&second), (&imported.pixels, false, None));

    // 没有头像的账号也要清掉首页副本，重启后两位都不再有覆盖项。
    assert_eq!(reopened.home_skin(&second), (&imported.pixels, false, None));
    reopened.shelf.forget_account(root, &second)?;
    let shelf = Shelf::open(&ctx, root);
    assert!(!shelf.unavailable() && shelf.offline_home(&first).is_none());
    assert!(shelf.offline_home(&second).is_none());
    Ok(())
}

#[test]
fn worn_skin_keeps_favorite_model_for_try_on() -> Result<()> {
    // 同一张非内置图片，线上是经典模型，本机收藏的是纤细模型。
    let worn = test_look(false)?;
    let mut shelf = Shelf::default();
    shelf.looks.push(Look { slim: true, ..worn.clone() });
    let mut person = Person { worn: Some(worn), ..Person::default() };
    let courier = Look::courier();
    assert!(person.equipped(person.selected(&courier)));

    // 切到其他皮肤再点回首格，恢复收藏模型；不能把本机试穿误标为线上穿戴。
    person.draft = Some(courier.clone());
    person.draft = person.worn_tile(&shelf).cloned();
    let preview = person.selected(&courier);
    assert!(preview.slim && !person.equipped(preview));
    assert!(!person.worn.as_ref().unwrap().slim);
    Ok(())
}
