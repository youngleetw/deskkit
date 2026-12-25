//! 小工具解除安裝時，它自己的帳號登入要跟著刪除。
//!
//! 每個服務的登入存在哪一個憑證檔由 [`credential_of`] 決定，解除安裝時拿它和其他仍在使用的小工具比對：
//! 有別的小工具用同一份登入時留著，等最後一個使用它的小工具解除安裝才刪。
//!
//! 只刪除這台電腦上的內容，不向服務撤銷授權。刪除之後憑證「封存」：進行中的同步、換發或登入都不能
//! 再寫回來，直到使用者重新安裝。

#![forbid(unsafe_code)]

use std::path::Path;

use deskkit_common::account_services;

use crate::accounts::{self, Account};
use crate::calendar::oauth::{self, Provider};
use crate::{ai_login, credential_files, secret_store, todo};

/// 一個服務的登入存放的地方。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Credential {
    /// 憑證名稱
    name: String,
    /// 依小工具分開存放的憑證：檔名前綴（整併前的舊名稱也用它找）
    prefix: Option<&'static str>,
    provider: Option<Provider>,
}

fn credential_of(account: Account, package: &str) -> Option<Credential> {
    let oauth = |provider: Provider| {
        Some(Credential {
            name: provider.secret_name(package)?,
            prefix: Some(provider.legacy_secret_name()),
            provider: Some(provider),
        })
    };
    match account {
        Account::CalendarGoogle => oauth(Provider::Google),
        Account::CalendarMicrosoft => oauth(Provider::Microsoft),
        Account::TodoGoogle => oauth(Provider::GoogleTasks),
        Account::TodoMicrosoft => oauth(Provider::MicrosoftTodo),
        Account::TodoApple => Some(Credential {
            name: todo::apple_secret_name(package)?,
            prefix: Some(todo::APPLE_SECRET_PREFIX),
            provider: None,
        }),
        Account::Ai(id) => Some(Credential {
            name: ai_login::secret_name(id),
            prefix: None,
            provider: None,
        }),
    }
}

/// 這個套件可以連結的服務：顯示名稱、帳號與存放的地方。
fn sign_ins_of(package: &str) -> Vec<(&'static str, Account, Credential)> {
    account_services::groups()
        .iter()
        .filter(|group| group.package == package)
        .flat_map(|group| group.services)
        .filter_map(|service| {
            let account = Account::from_service(service.id)?;
            Some((service.name, account, credential_of(account, package)?))
        })
        .collect()
}

/// 只有這個套件在用的登入。`in_use` 回答另一個套件是不是還在使用（已安裝，或還可以復原）。
fn own_sign_ins(
    package: &str,
    in_use: &dyn Fn(&str) -> bool,
) -> Vec<(&'static str, Account, Credential)> {
    let others: Vec<String> = account_services::groups()
        .iter()
        .filter(|group| group.package != package && in_use(group.package))
        .flat_map(|group| sign_ins_of(group.package))
        .map(|(_, _, credential)| credential.name)
        .collect();
    let mut own = sign_ins_of(package);
    own.retain(|(_, _, credential)| !others.contains(&credential.name));
    own
}

/// 解除安裝這個套件會一併移除的登入（服務名稱）；沒有登入時為空。檔案現在讀不到也算有。
#[must_use]
pub fn names(package: &str, data_dir: &Path, in_use: &dyn Fn(&str) -> bool) -> Vec<&'static str> {
    own_sign_ins(package, in_use)
        .into_iter()
        .filter(|(_, _, credential)| secret_store::exists(data_dir, &credential.name))
        .map(|(name, ..)| name)
        .collect()
}

/// 刪除只有這個套件在用的登入，連同 `DeskKit` 備份裡的副本，以及 AI 用量自己的快取。
///
/// 只動 `DeskKit` 資料資料夾裡的檔案；官方程式（例如 Claude Code）自己的登入不在這裡。
///
/// # Errors
/// 有檔案刪不掉。這些登入仍維持封存，不會再使用或寫回；可以再呼叫一次。
pub fn forget(package: &str, data_dir: &Path, in_use: &dyn Fn(&str) -> bool) -> Result<(), String> {
    let own = own_sign_ins(package, in_use);
    if own.is_empty() {
        return Ok(());
    }
    // 先封存：進行中的工作從這一刻起就寫不回來
    for (_, account, credential) in &own {
        secret_store::set_closed(data_dir, &credential.name, true);
        let _ = accounts::cancel(*account, package);
    }
    accounts::forget_package(package);
    credential_files::secrets_stay_inside(data_dir)?;
    let mut result = Ok(());
    for (_, account, credential) in &own {
        let deleted = match credential.prefix {
            // 舊名稱先刪：接手舊權杖的流程才不會在主檔刪除之後又寫回來
            Some(prefix) => credential_files::forget_everywhere(data_dir, prefix, package)
                .and(secret_store::delete(data_dir, &credential.name)),
            None => credential_files::forget_secret(data_dir, &credential.name),
        };
        if let Some(provider) = credential.provider {
            oauth::clear_cached_token(package, provider);
        }
        if let Account::Ai(id) = account {
            ai_login::forget_backoff(id);
        }
        if deleted.is_err() {
            result = deleted;
        }
    }
    if own.iter().any(|(_, account, _)| account.is_ai()) {
        result = result.and(ai_login::forget_local(data_dir));
    }
    result
}

/// 使用者復原或重新安裝：可以再登入。還在的登入照常使用。
pub fn reopen(package: &str, data_dir: &Path) {
    let all = sign_ins_of(package);
    if all.is_empty() {
        return;
    }
    accounts::forget_notices(package);
    for (_, _, credential) in all {
        secret_store::set_closed(data_dir, &credential.name, false);
    }
}

#[cfg(test)]
#[path = "sign_ins_tests.rs"]
mod tests;
