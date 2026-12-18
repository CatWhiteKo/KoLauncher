//! 实例库仅在本机记录展示顺序和账号引用，不向整合包或快捷方式写入玩家资料。
use super::*;
use crate::locale::tr;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Placement {
    pub group: String,
    pub pinned: bool,
    pub account: Option<String>,
    // 未手动定位的新实例沿用扫描顺序，排在已经定位的同组实例之后。
    pub rank: Option<usize>,
    pub played: Option<i64>,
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
        match &self.placement(item).account {
            Some(id) => self
                .accounts
                .iter()
                .find(|a| a.uuid.eq_ignore_ascii_case(id))
                .context(tr("绑定账号不可用，请重新绑定。")),
            None => self.accounts.first().context(tr("请先选择账号。")),
        }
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
        if next.account != self.placement(item).account
            && let Some(id) = &next.account
        {
            ensure!(
                self.accounts.iter().any(|a| a.valid() && &a.uuid == id),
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
