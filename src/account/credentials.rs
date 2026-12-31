//! 微软刷新凭据和 Minecraft 会话仅交给系统密钥环。写入失败时暂存于进程内，供下次验证重试。
use super::{Account, Job, Player, Validity};
use anyhow::{Result, anyhow, ensure};
use keyring::{Entry, Error};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Mutex};

const SERVICE: &str = "KoLauncher";
pub(super) const WARNING: &str = "未能保存微软登录。请启用并解锁系统密钥环，然后在账号中心刷新资料，否则重启后可能需要重新登录。";

// 移除和最后一次取消检查在同一临界区，避免已取消的账号任务写回凭据。
static PENDING: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

fn key(account: &Account) -> String {
    format!("{}/{}", account.client_id, account.uuid).to_ascii_lowercase()
}

// Windows 单条凭据容量有限，两种令牌分开保存。该结构只在密钥环边界使用，绝不写入配置。
#[derive(Serialize, Deserialize)]
struct GameSecret {
    owner: String,
    access_token: String,
    xuid: String,
    validity: Validity,
}

impl GameSecret {
    fn restore(self, account: &Account) -> Option<Player> {
        // 校验条目归属和字段后才允许交给网络层。昵称沿用当前账号，避免覆盖已完成的改名。
        if self.owner != key(account)
            || self.access_token.is_empty()
            || self.access_token == "0"
            || self.access_token.contains(char::is_control)
            || !self.xuid.parse::<u64>().is_ok_and(|id| id != 0)
        {
            return None;
        }
        Some(Player {
            account: account.clone(),
            access_token: self.access_token,
            xuid: self.xuid,
            validity: Some(self.validity),
        })
    }
}

#[cfg(not(target_os = "linux"))]
fn entry(key: &str) -> keyring::Result<Entry> {
    Entry::new(SERVICE, key)
}

#[cfg(target_os = "linux")]
fn linux_default_collection() -> Result<bool, dbus::Error> {
    use dbus::blocking::Connection;
    use std::time::Duration;

    const BUS: &str = "org.freedesktop.DBus";
    const SECRETS: &str = "org.freedesktop.secrets";
    const KDE: &str = "org.kde.secretservicecompat";
    let connection = Connection::new_session()?;
    let timeout = Duration::from_secs(5);
    let bus = connection.with_proxy(BUS, "/org/freedesktop/DBus", timeout);
    let (active,): (bool,) = bus.method_call(BUS, "NameHasOwner", (SECRETS,))?;
    if !active {
        // 非 Plasma 桌面上 KWallet 可能只注册兼容入口。优先保留桌面已有的服务和自动启动项。
        let (names,): (Vec<String>,) = bus.method_call(BUS, "ListActivatableNames", ())?;
        if !names.iter().any(|n| n == SECRETS) && names.iter().any(|n| n == KDE) {
            let _: (u32,) = bus.method_call(BUS, "StartServiceByName", (KDE, 0u32))?;
        }
    }
    let secrets = connection.with_proxy(SECRETS, "/org/freedesktop/secrets", timeout);
    let (path,): (dbus::Path<'static>,) =
        secrets.method_call("org.freedesktop.Secret.Service", "ReadAlias", ("default",))?;
    Ok(&*path != "/")
}

#[cfg(target_os = "linux")]
fn entry(key: &str) -> keyring::Result<Entry> {
    let has_default =
        linux_default_collection().map_err(|e| Error::PlatformFailure(Box::new(e)))?;
    // 先按服务和账号找回已有条目，即使后来设置了默认钱包，也能更新或删除原来的凭据。
    let lookup = keyring::secret_service::SsCredential::new_with_no_target(SERVICE, key)?;
    match lookup.new_from_matching_item() {
        Ok(existing) => Ok(Entry::new_with_credential(Box::new(existing))),
        Err(Error::NoEntry) if has_default => Entry::new(SERVICE, key),
        // 空钱包没有 default 别名。指定持久集合后由系统在首次写入时提示创建。
        Err(Error::NoEntry) => Entry::new_with_target(SERVICE, SERVICE, key),
        Err(err) => Err(err),
    }
}

fn read(result: keyring::Result<Vec<u8>>) -> Result<Option<String>> {
    let bytes = match result {
        Ok(bytes) => bytes,
        Err(Error::NoEntry) => return Ok(None),
        Err(_) => {
            return Err(anyhow!(
                "无法读取微软登录凭据，请启用并解锁系统密钥环后重试。"
            ));
        }
    };
    // 旧版 Windows set_password 使用 UTF-16LE。新写入统一用 UTF-8，避免长令牌超出凭据大小限制。
    let token = if bytes.len().is_multiple_of(2) && bytes.get(1) == Some(&0) {
        let words: Vec<_> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        String::from_utf16(&words).ok()
    } else {
        String::from_utf8(bytes).ok()
    };
    Ok(token.filter(|s| !s.is_empty() && !s.contains(char::is_control)))
}

fn load_key(key: &str) -> Result<Option<String>> {
    if let Some(secret) = PENDING.lock().expect("凭据写入锁异常").get(key) {
        return Ok(Some(secret.clone()));
    }
    read(entry(key).and_then(|e| e.get_secret()))
}

pub(super) fn load(account: &Account) -> Result<Option<String>> {
    load_key(&key(account))
}

pub(super) fn game(account: &Account) -> Result<Option<Player>> {
    // 缺失或损坏的游戏票据不能作为登录依据，仍可用独立保存的微软凭据重新换取。
    let Some(secret) = load_key(&format!("game/{}", key(account)))? else {
        return Ok(None);
    };
    Ok(serde_json::from_str::<GameSecret>(&secret)
        .ok()
        .and_then(|stored| stored.restore(account)))
}

fn flush(
    pending: &mut BTreeMap<String, String>,
    key: &str,
    write: impl FnOnce(&[u8]) -> keyring::Result<()>,
) -> bool {
    let Some(secret) = pending.get(key) else {
        return true;
    };
    if write(secret.as_bytes()).is_err() {
        return false;
    }
    pending.remove(key);
    true
}

pub(super) fn save(player: &Player, refresh: Option<&str>, job: &Job) -> Result<bool> {
    let mut pending = PENDING.lock().expect("凭据写入锁异常");
    job.check()?;
    let key = key(&player.account);
    let game_key = format!("game/{key}");
    if let Some(secret) = refresh {
        // 只有成功换票才替换两份凭据。普通复用只重试上一次未能保存的条目。
        let game = GameSecret {
            owner: key.clone(),
            access_token: player.access_token.clone(),
            xuid: player.xuid.clone(),
            validity: player.validity.expect("在线游戏会话缺少有效期"),
        };
        pending.insert(game_key.clone(), serde_json::to_string(&game)?);
        pending.insert(key.clone(), secret.to_owned());
    }
    // 两次独立尝试，不能因其中一个条目写入失败而丢弃另一个。
    let saved_refresh = flush(&mut pending, &key, |bytes| entry(&key)?.set_secret(bytes));
    let saved_game = flush(&mut pending, &game_key, |bytes| {
        entry(&game_key)?.set_secret(bytes)
    });
    Ok(saved_refresh && saved_game)
}

pub fn forget(account: &Account) -> Result<()> {
    if account.offline() {
        return Ok(());
    }
    ensure!(account.valid(), "账号资料无效，无法确定要移除的凭据。");
    let mut pending = PENDING.lock().expect("凭据写入锁异常");
    let key = key(account);
    // 先移除短期会话，再移除刷新凭据。中途失败允许按原流程重试，不影响其他账号。
    for target in [format!("game/{key}"), key] {
        match entry(&target).and_then(|entry| entry.delete_credential()) {
            Ok(()) | Err(Error::NoEntry) => {
                pending.remove(&target);
            }
            Err(_) => {
                return Err(anyhow!(
                    "无法从系统密钥环移除微软凭据，请解锁密钥环后重试。"
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyring::mock::MockCredential;

    #[test]
    fn game_session_restores_matching_profile_without_network() -> Result<()> {
        use super::super::{
            Method, authenticate,
            profile::{self, Action, Profile, Snapshot},
        };
        // 仅使用模拟密钥环和随机账号。模拟重启后没有进程会话，只有两份独立保存的数据。
        let account = Account {
            name: "Test_Player".into(),
            uuid: uuid::Uuid::new_v4().simple().to_string(),
            client_id: super::super::client_id().into(),
        };
        let secret = GameSecret {
            owner: key(&account),
            access_token: "test-only-access".into(),
            xuid: "12345".into(),
            validity: Validity::from_login(
                &serde_json::json!({"expires_in": 3600}),
                jiff::Timestamp::now().as_second(),
            )?,
        };
        let store = Entry::new_with_credential(Box::<MockCredential>::default());
        store.set_secret(&serde_json::to_vec(&secret)?)?;
        let mut other = account.clone();
        other.uuid = uuid::Uuid::new_v4().simple().to_string();
        assert!(secret.restore(&other).is_none());
        let saved = read(store.get_secret())?.unwrap();
        let player = serde_json::from_str::<GameSecret>(&saved)?
            .restore(&account)
            .unwrap();
        let snapshot = Snapshot::capture(&Profile {
            player,
            skins: Vec::new(),
            capes: Vec::new(),
            change: None,
            warning: None,
        });
        let json = serde_json::to_string(&snapshot)?;
        assert!(!json.contains("test-only-access") && !json.contains("xuid"));

        // 用待写入区代替系统密钥环；恢复不需要微软刷新令牌，也不发起许可、档案或纹理请求。
        let target = format!("game/{}", key(&account));
        PENDING.lock().unwrap().insert(target.clone(), saved);
        let job = Job::new(&egui::Context::default(), "恢复账号");
        // 模拟重启后直接启动绑定账号的实例。没有内存会话和微软刷新凭据，也应能复用游戏令牌。
        let launched = authenticate(
            Method::Resume,
            Some(account.clone()),
            None,
            |_| panic!("有效会话不应触发交互授权"),
            &job,
        );
        let action = Action::Restore(Some(serde_json::from_str(&json)?));
        let restored = profile::run(account, None, action, &job);
        PENDING.lock().unwrap().remove(&target);
        let launched = launched?;
        assert!(!launched.has_profile());
        assert_eq!(launched.player.access_token, "test-only-access");
        assert_eq!(restored?.player.access_token, "test-only-access");
        Ok(())
    }

    #[test]
    fn read_distinguishes_missing_locked_and_legacy() -> Result<()> {
        assert!(read(Err(Error::NoEntry))?.is_none());
        let err = read(Err(Error::NoStorageAccess("private detail".into()))).unwrap_err();
        assert!(!format!("{err:#}").contains("private detail"));
        let legacy = "old-refresh"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(read(Ok(legacy))?.as_deref(), Some("old-refresh"));
        assert!(read(Ok(b"bad\nvalue".to_vec()))?.is_none());
        Ok(())
    }

    #[test]
    fn failed_write_retries_latest_secret_for_correct_account() -> Result<()> {
        let store = Entry::new_with_credential(Box::<MockCredential>::default());
        let write = |bytes: &[u8]| store.set_secret(bytes);
        let mut pending = BTreeMap::from([
            ("one".to_string(), "old".to_string()),
            ("two".to_string(), "different".to_string()),
        ]);
        store
            .get_credential()
            .downcast_ref::<MockCredential>()
            .unwrap()
            .set_error(Error::NoStorageAccess("locked".into()));
        assert!(!flush(&mut pending, "one", write));
        assert_eq!(pending["one"], "old");
        let rotated = "r".repeat(1800);
        pending.insert("one".into(), rotated.clone());
        assert!(flush(&mut pending, "one", write));
        assert!(!pending.contains_key("one"));
        assert_eq!(pending["two"], "different");
        drop(pending);
        assert_eq!(read(store.get_secret())?, Some(rotated));
        store.delete_credential()?;
        assert!(read(store.get_secret())?.is_none());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "仅在临时 HOME 和独立 dbus-run-session 中测试空 KWallet"]
    fn isolated_kwallet() -> Result<()> {
        ensure!(
            std::env::var("KO_TEST_EMPTY_WALLET").as_deref() == Ok("1"),
            "需要隔离测试环境"
        );
        assert!(!linux_default_collection()?);
        let key = uuid::Uuid::new_v4().to_string();
        let e = entry(&key)?;
        assert!(read(e.get_secret())?.is_none());
        Ok(())
    }
}
