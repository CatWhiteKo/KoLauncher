//! 实例库仅在本机记录展示顺序和账号引用，不向整合包或快捷方式写入玩家资料。
use super::*;
use crate::locale::tr;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Placement {
    pub group: String,
    pub pinned: bool,
    // 只有显式绑定才保存玩家 UUID。移除账号后清掉 UUID，用独立标记区别于主动选择“跟随当前账号”。
    account: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    account_removed: bool,
    // 未手动定位的新实例沿用扫描顺序，排在已经定位的同组实例之后。
    pub rank: Option<usize>,
    pub played: Option<i64>,
}

impl Placement {
    /// 封面和选择框必须按同一规则识别跟随状态，失效绑定仍需保留封面上的重绑入口。
    pub(crate) fn follows_current_account(&self) -> bool {
        !self.account_removed && self.account.is_none()
    }

    pub(crate) fn bound_to(&self, user: &Account) -> bool {
        !self.account_removed
            && self.account.as_ref().is_some_and(|id| id.eq_ignore_ascii_case(&user.uuid))
    }

    /// 只有用户在绑定面板明确选定角色或选择跟随时，才解除失效状态。
    pub(crate) fn bind_account(&mut self, uuid: Option<String>) {
        self.account = uuid;
        self.account_removed = false;
    }

    /// 清除旧引用，防止同名离线角色或再次登录的微软角色凭相同 UUID 自动恢复关联。
    pub(super) fn invalidate_account(&mut self, user: &Account) {
        if self.bound_to(user) {
            self.account = None;
            self.account_removed = true;
        }
    }
}

impl Library {
    pub(crate) fn placement(&self, item: &Instance) -> &Placement {
        static EMPTY: std::sync::LazyLock<Placement> = std::sync::LazyLock::new(Placement::default);
        self.config.shelf.get(&item.uuid).unwrap_or(&EMPTY)
    }

    pub(crate) fn shelf_sort(&self) -> usize {
        self.config.shelf_sort
    }
    pub(crate) fn set_sort(&mut self, n: usize) -> Result<()> {
        ensure!(n <= 4, "排序方式无效。");
        self.edit(|c| c.shelf_sort = n)
    }

    // 失效的绑定明确报错，不能悄悄使用另一个玩家进入世界。
    pub(crate) fn launch_account(&self, item: &Instance) -> Result<&Account> {
        let placement = self.placement(item);
        let unavailable = tr("绑定账号不可用，请重新绑定。");
        ensure!(!placement.account_removed, unavailable);
        let account = match &placement.account {
            Some(id) => self
                .accounts
                .iter()
                .find(|a| a.uuid.eq_ignore_ascii_case(id))
                .context(unavailable),
            None => self.accounts.first().context(tr("请先选择账号。")),
        }?;
        // 正在等待清理的微软角色只能在账号中心重试移除，不能从普通启动、快捷方式或联机恢复会话。
        if self.account_removal_pending(account) {
            anyhow::bail!(if crate::locale::english() {
                "Account removal incomplete. Retry in the account center."
            } else {
                "账号移除未完成，请在账号中心重试移除。"
            });
        }
        Ok(account)
    }

    pub(crate) fn place(
        &mut self,
        item: &Instance,
        change: impl FnOnce(&mut Placement),
    ) -> Result<()> {
        let _guard = item.cover_guard()?;
        ensure!(
            self.instance(&item.id)
                .is_some_and(|v| v.same_directory(item))
                && identity::valid(&item.uuid),
            "实例已变化，请刷新后重试。"
        );
        let mut next = self.placement(item).clone();
        change(&mut next);
        ensure!(
            next.group.trim() == next.group
                && next.group.chars().count() <= 32
                && !next.group.contains(char::is_control),
            "分组名称无效。"
        );
        if (next.account != self.placement(item).account
            || next.account_removed != self.placement(item).account_removed)
            && let Some(id) = &next.account
        {
            ensure!(
                self.accounts.iter().any(|a| {
                    a.valid() && a.uuid.eq_ignore_ascii_case(id) && !self.account_removal_pending(a)
                }),
                "账号已变化，请刷新后重试。"
            );
        }
        self.edit(|c| {
            c.shelf.insert(item.uuid.clone(), next);
        })
    }

    // 松开时以 UUID 定位，跨组拖动沿用目标行的分组和置顶状态。只重排目标分区，其他组原序不变。
    pub(crate) fn reorder(&mut self, from: &str, to: &Instance, after: bool) -> Result<()> {
        let source = self
            .instances
            .iter()
            .find(|v| v.uuid == from)
            .context("拖动的实例已变化。")?;
        let _source = source.cover_guard()?;
        let _target = to.cover_guard()?;
        ensure!(
            self.instance(&to.id) == Some(to) && from != to.uuid,
            "拖动目标已变化。"
        );
        let target = self.placement(to).clone();
        let mut rows: Vec<_> = self
            .instances
            .iter()
            .filter(|v| {
                let p = self.placement(v);
                v.uuid != from && p.group == target.group && p.pinned == target.pinned
            })
            .collect();
        rows.sort_by_key(|v| self.placement(v).rank.unwrap_or(usize::MAX));
        let i = rows
            .iter()
            .position(|v| v.uuid == to.uuid)
            .context("分组已变化。")?;
        rows.insert(i + usize::from(after), source);
        let ids: Vec<_> = rows.into_iter().map(|v| v.uuid.clone()).collect();
        self.edit(|c| {
            c.shelf_sort = 0;
            for (rank, id) in ids.into_iter().enumerate() {
                let p = c.shelf.entry(id).or_default();
                p.group.clone_from(&target.group);
                p.pinned = target.pinned;
                p.rank = Some(rank);
            }
        })
    }

    // 绑定账号续期只刷新对应资料，避免启动副账号的实例后全局账号也跟着切换。
    pub(crate) fn refresh_bound(&mut self, account: &Account) -> Result<()> {
        let i = self
            .accounts
            .iter()
            .position(|a| a.uuid.eq_ignore_ascii_case(&account.uuid))
            .context("绑定账号已移除。")?;
        ensure!(account.valid() && !account.offline(), "账号资料无效。");
        let fields = serde_json::to_value(account)?;
        self.edit(|c| {
            for row in &mut c.accounts {
                if row["uuid"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&account.uuid))
                    && let Some(map) = row.as_object_mut()
                {
                    map.extend(fields.as_object().expect("账号序列化为对象").clone());
                }
            }
        })?;
        self.accounts[i] = account.clone();
        Ok(())
    }
}

#[test]
fn removed_binding_requires_explicit_selection_after_recreation() -> Result<()> {
    // 使用真实的临时实例和配置，确保重启后仍能区分失效绑定和跟随当前账号。
    let temp = tempfile::tempdir()?;
    let dir = temp.path().join("data/instances/world");
    fs::create_dir_all(dir.join(".minecraft"))?;
    io::write_json(&dir.join("version.json"), &json!({"id":"1.21.1"}))?;
    stage_instance(&dir, "world", "1.21.1")?;
    let mut lib = Library::open_portable(temp.path())?;
    let item = lib.instance("world").unwrap().clone();
    let first = Account::local("Player_A")?;
    let second = Account::local("Player_B")?;
    lib.choose(first.clone())?;
    lib.place(&item, |placement| placement.bind_account(Some(first.uuid.clone())))?;
    lib.forget_account(&first, || panic!("离线角色不应操作密钥环"))?;
    lib.choose(Account::local("Player_A")?)?;
    lib.choose(second.clone())?;
    drop(lib);

    // 同 UUID 重建、切换当前账号以及单独置顶都不能悄悄解除失效标记。
    let mut lib = Library::open_portable(temp.path())?;
    let item = lib.instance("world").unwrap().clone();
    lib.place(&item, |placement| placement.pinned = true)?;
    assert!(!lib.placement(&item).follows_current_account());
    assert!(!lib.placement(&item).bound_to(&first) && lib.launch_account(&item).is_err());

    // 明确重绑同一个 UUID 或主动选择跟随均可恢复启动，不改变其他展示偏好。
    lib.place(&item, |placement| placement.bind_account(Some(first.uuid.clone())))?;
    assert!(lib.launch_account(&item)? == &first);
    lib.choose(first.clone())?;
    lib.forget_account(&first, || panic!("离线角色不应操作密钥环"))?;
    lib.place(&item, |placement| placement.bind_account(None))?;
    assert!(lib.placement(&item).pinned && lib.launch_account(&item)? == &second);
    Ok(())
}
