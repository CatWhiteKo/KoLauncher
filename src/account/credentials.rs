//! 微软刷新凭据只交给系统密钥环。写入失败时暂存于进程内，供下次验证重试。
use super::{Account, Job};
use anyhow::{Result, anyhow, ensure};
use keyring::{Entry, Error};
use std::{collections::BTreeMap, sync::Mutex};

const SERVICE: &str = "KoLauncher";
pub(super) const WARNING: &str = "未能保存微软登录。请启用并解锁系统密钥环，然后在账号中心刷新资料，否则重启后可能需要重新登录。";

// 移除和最后一次取消检查在同一临界区，避免已取消的账号任务写回凭据。
static PENDING: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

fn key(account: &Account) -> String {
    format!("{}/{}", account.client_id, account.uuid).to_ascii_lowercase()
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

pub(super) fn load(account: &Account) -> Result<Option<String>> {
    let key = key(account);
    if let Some(secret) = PENDING.lock().expect("凭据写入锁异常").get(&key) {
        return Ok(Some(secret.clone()));
    }
    read(entry(&key).and_then(|e| e.get_secret()))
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

pub(super) fn save(account: &Account, refresh: Option<&str>, job: &Job) -> Result<bool> {
    let mut pending = PENDING.lock().expect("凭据写入锁异常");
    job.check()?;
    let key = key(account);
    if let Some(secret) = refresh {
        pending.insert(key.clone(), secret.to_owned());
    }
    Ok(flush(&mut pending, &key, |bytes| {
        entry(&key)?.set_secret(bytes)
    }))
}

pub fn forget(account: &Account) -> Result<()> {
    if account.offline() {
        return Ok(());
    }
    ensure!(account.valid(), "账号资料无效，无法确定要移除的凭据。");
    let mut pending = PENDING.lock().expect("凭据写入锁异常");
    let key = key(account);
    match entry(&key).and_then(|e| e.delete_credential()) {
        Ok(()) | Err(Error::NoEntry) => {
            pending.remove(&key);
            Ok(())
        }
        Err(_) => Err(anyhow!(
            "无法从系统密钥环移除微软凭据，请解锁密钥环后重试。"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyring::mock::MockCredential;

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
