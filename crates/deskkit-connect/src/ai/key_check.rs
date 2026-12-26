//! 加入與更換 API 金鑰：先以同一個唯讀查詢檢查，可以使用才保存。
//!
//! 新的金鑰被拒絕時，原本保存的金鑰不受影響。結果只有服務識別碼與固定的說明，不含金鑰內容。

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use deskkit_common::SecretText;

use super::keys::{self, KeyService};
use super::{BACKOFF, Fault, Link, System, UsageSnapshot, World, begin, keep};

/// 檢查一把金鑰的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyState {
    /// 正在向服務讀取一次用量
    Checking,
    /// 可以使用，已經保存
    Added,
    /// 沒有保存的原因
    Refused(String),
}

/// 最近一次檢查：識別碼、服務與結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCheck {
    /// 識別碼（新的檢查一定比較大）
    pub id: u64,
    /// 服務識別碼
    pub service: &'static str,
    /// 結果
    pub state: KeyState,
}

static LAST: Mutex<Option<KeyCheck>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(1);

/// 等其他用量工作結束的上限。
const TURN_TIMEOUT: Duration = Duration::from_secs(60);

fn last() -> std::sync::MutexGuard<'static, Option<KeyCheck>> {
    LAST.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 最近一次檢查的結果。
pub(in crate::ai_login) fn current() -> Option<KeyCheck> {
    last().clone()
}

/// 開始一次檢查；取代還沒完成的上一次。
pub(in crate::ai_login) fn start(service: &'static str) -> u64 {
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    *last() = Some(KeyCheck {
        id,
        service,
        state: KeyState::Checking,
    });
    crate::accounts::touch();
    id
}

/// 還是最新的一次，而且沒有被取消。
pub(in crate::ai_login) fn wanted(id: u64) -> bool {
    let last = last();
    let current = last.as_ref().filter(|c| c.id == id);
    current.is_some_and(|c| c.state == KeyState::Checking)
}

pub(in crate::ai_login) fn finish(id: u64, state: KeyState) {
    if let Some(check) = last().as_mut().filter(|c| c.id == id) {
        check.state = state;
    }
    crate::accounts::touch();
}

/// 放棄還在檢查的金鑰：之後的結果不保存。
pub(in crate::ai_login) fn cancel(service: &str) {
    let mut last = last();
    if last
        .as_ref()
        .is_some_and(|c| c.service == service && c.state == KeyState::Checking)
    {
        *last = None;
    }
    drop(last);
    crate::accounts::touch();
}

/// 等到輪到自己；逾時或被取消時為 `false`。
pub(in crate::ai_login) fn wait_turn<T>(id: u64, take: impl Fn() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + TURN_TIMEOUT;
    loop {
        if !wanted(id) {
            return None;
        }
        if let Some(turn) = take() {
            return Some(turn);
        }
        if Instant::now() >= deadline {
            let text = "正在更新其他服務的用量，請稍後再試。";
            finish(id, KeyState::Refused(text.to_string()));
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 檢查並保存。
pub(in crate::ai_login) fn check(
    id: u64,
    service: &'static str,
    secret: &SecretText,
    data_dir: &Path,
) -> Option<UsageSnapshot> {
    check_with(&System, id, service, secret, data_dir)
}

pub(super) fn check_with(
    world: &dyn World,
    id: u64,
    service: &'static str,
    secret: &SecretText,
    data_dir: &Path,
) -> Option<UsageSnapshot> {
    let found = keys::find(service)?;
    match try_key(world, id, found, secret, data_dir) {
        Ok(snapshot) => Some(snapshot),
        Err(text) => {
            finish(id, KeyState::Refused(text));
            None
        }
    }
}

fn try_key(
    world: &dyn World,
    id: u64,
    found: &'static KeyService,
    secret: &SecretText,
    data_dir: &Path,
) -> Result<UsageSnapshot, String> {
    let service = super::Connector::id(found);
    let name = deskkit_common::account_services::groups()
        .iter()
        .find_map(|g| g.service(service))
        .map_or(service, |s| s.name);
    let key = found.clean(secret.expose())?;
    // 檢查途中移除或解除安裝時，不會又把金鑰寫回去
    let claim = begin(service, data_dir)?;
    let link = Link::requests(world, super::Connector::hosts(found));
    let snapshot = found.ask(&link, key).map_err(|fault| match fault {
        Fault::Expired | Fault::KeyRefused => {
            format!("{name} 不接受這個金鑰。請確認複製完整，而且沒有停用。")
        }
        Fault::Refused => format!("{name} 接受了連線，但這個金鑰沒有讀取用量的權限。"),
        fault if fault.is_rate_limit() => {
            format!("{name} 說要求太頻繁，請過幾分鐘再試一次。")
        }
        Fault::Failed(text) if text == keys::NO_DATA => {
            format!("{name} 收到了金鑰，但沒有回報用量。這個帳號可能沒有對應的方案。")
        }
        _ => format!("現在連不到 {name}，請稍後再試一次。"),
    })?;
    if !wanted(id) {
        return Err(String::new());
    }
    keep(claim, service, &keys::session_of(key), None)?;
    BACKOFF.clear(service);
    Ok(snapshot)
}
