//! 官方小工具解除安裝後，刪除它自己的資料。
//!
//! 「復原」時限真正過了才刪。等待期間記在 [`PENDING_FILE`]：DeskKit 在這段時間結束、當機或更新時，
//! 下次啟動再接著刪；要**同時**符合「有紀錄」與「版面仍記為已移除」才會刪，所以復原過的一定留著。
//!
//! 不在小工具自己資料裡、但屬於它的內容（待辦還沒寫回帳號的修改）由 [`Extra`] 處理：等待期間暫停
//! 送出，復原後恢復，時限過了刪除。只有它在用的帳號登入由 [`deskkit_connect::sign_ins`] 刪除，刪除後
//! 進行中的同步不能再寫回來。暫停只在記憶體，所以 [`resume`] 必須在小工具載入、帳號同步之前執行。
//!
//! 刪除的範圍只有 [`deskkit_common::widget_data`] 列出的內容：隔離資料夾、設定檔裡的內容鍵（外觀與
//! 選項留著）與專屬資料夾，以及 DeskKit 自己的備份裡的副本。每個位置都先確認真的在資料資料夾裡。

#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use deskkit_common::InstanceKey;
use deskkit_common::atomic_file::{backup_path, write_atomic};
use deskkit_common::widget_config::{
    StoredConfigFile, read_stored_config, stored_config_bytes, widget_config_path,
};
use deskkit_common::widget_data::{
    MODE_KEY, UninstallFacts, WidgetData, backup_owner, current_config_key, data_of,
};
use deskkit_connect::sign_ins;
use serde::{Deserialize, Serialize};

use crate::{package_migration, persist};

/// 等待刪除的紀錄（資料資料夾最上層；只有套件 ID，沒有內容）。
pub const PENDING_FILE: &str = "removed-widget-data.json";
/// 版本更新保留的設定副本。
const UPDATE_COPIES: [&str; 2] = ["updates/data-snapshot", "updates/data-snapshot.tmp"];

/// 一個等待刪除的小工具。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Pending {
    id: String,
    /// `false`：使用中的資料已刪，只剩備份裡的副本
    #[serde(default = "yes")]
    live: bool,
}

const fn yes() -> bool {
    true
}

/// 解除安裝時要一併處理的其他內容。只在整個小工具解除安裝時使用，從桌面移除一張卡片不會用到。
struct Extra {
    /// 套件 ID
    package: &'static str,
    /// 暫停（`true`）或恢復送出；內容都保留
    pause: fn(&str, &Path, bool),
    /// 刪除並恢復送出；失敗時內容留著，可以再試
    discard: fn(&str, &Path) -> Result<(), String>,
    /// 現在有沒有還沒送出的內容
    unsent: fn(&str, &Path) -> bool,
}

const EXTRAS: &[Extra] = &[Extra {
    package: "com.deskkit.focus",
    pause: todo_edits::pause_todo_edits,
    discard: todo_edits::discard_unsaved_todo_edits,
    unsent: todo_edits::has_unsaved_todo_edits,
}];

impl Extra {
    fn pause(&self, data_dir: &Path, paused: bool) {
        (self.pause)(self.package, data_dir, paused);
    }

    /// 刪除；刪不掉時確定仍暫停送出（重新啟動後記憶體裡沒有暫停）。
    fn discard(&self, data_dir: &Path) -> bool {
        let result = (self.discard)(self.package, data_dir);
        if let Err(err) = &result {
            self.pause(data_dir, true);
            tracing::warn!(id = %self.package, error = %err, "刪除還沒送出的修改失敗");
        }
        result.is_ok()
    }
}

fn extra_of(id: &str) -> Option<&'static Extra> {
    EXTRAS.iter().find(|extra| extra.package == id)
}

#[cfg(not(test))]
use deskkit_connect::accounts as todo_edits;
// 測試同樣呼叫真正的函式，只多記下目前是否暫停
#[cfg(test)]
use tests::todo_edits;

/// 這個小工具解除安裝時會一併刪除的帳號內容（確認文字要說明）。
pub fn uninstall_facts(
    data_dir: &Path,
    id: &str,
    is_removed: &dyn Fn(&str) -> bool,
) -> UninstallFacts {
    let pending = load(data_dir);
    UninstallFacts {
        unsent: extra_of(id).is_some_and(|extra| (extra.unsent)(id, data_dir)),
        sign_ins: sign_ins::names(id, data_dir, &|other| in_use(&pending, other, is_removed))
            .into_iter()
            .map(str::to_string)
            .collect(),
        local_programs: deskkit_connect::accounts::uses_local_programs(id, data_dir),
        status_line: deskkit_connect::accounts::uses_status_line(id, data_dir),
    }
}

/// 套件是否還用得到它的登入：已安裝，或解除安裝了但還可能復原。
fn in_use(pending: &[Pending], id: &str, is_removed: &dyn Fn(&str) -> bool) -> bool {
    !is_removed(id) || pending.iter().any(|p| p.id == id && p.live)
}

/// 一次刪除的結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// 沒有要刪的，或全部刪完
    Done,
    /// 整併或更新還沒收尾，現在不能動；之後的啟動再刪
    Later,
    /// 有檔案刪不掉（使用中、沒有權限）；之後的啟動再試
    Failed,
}

/// 開始「復原」時限：暫停送出它還沒送出的內容，並記下這個官方小工具等待刪除。沒有自己資料的不必記。
/// 要在卸下它的卡片之前呼叫。
pub fn note_removed(data_dir: &Path, id: &str) {
    if let Some(extra) = extra_of(id) {
        extra.pause(data_dir, true);
    }
    if data_of(id).is_none() {
        return;
    }
    let mut list = load(data_dir);
    list.retain(|p| p.id != id);
    list.push(Pending {
        id: id.to_string(),
        live: true,
    });
    if let Err(err) = save(data_dir, &list) {
        tracing::warn!(id = %id, error = %err, "記錄等待刪除的小工具資料失敗");
    }
}

/// 是否還有沒刪完的資料。
pub fn is_pending(data_dir: &Path, id: &str) -> bool {
    load(data_dir).iter().any(|p| p.id == id && p.live)
}

/// 使用者復原或在時限內重新安裝：資料留著。
///
/// # Errors
/// 紀錄改不掉。版面同時記為已安裝，所以下次啟動仍不會刪除。
pub fn keep(data_dir: &Path, id: &str) -> io::Result<()> {
    if let Some(extra) = extra_of(id) {
        extra.pause(data_dir, false);
    }
    sign_ins::reopen(id, data_dir);
    let mut list = load(data_dir);
    let before = list.len();
    // 只剩備份副本的那一筆照舊：使用中的資料早已刪除，復原與它無關
    list.retain(|p| p.id != id || !p.live);
    if list.len() == before {
        return Ok(());
    }
    save(data_dir, &list)
}

/// 時限已過：刪除 `id` 的資料並更新紀錄。`is_removed` 回答版面目前是否把一個套件記為已移除。
pub fn delete(data_dir: &Path, id: &str, is_removed: &dyn Fn(&str) -> bool) -> Outcome {
    let Some(data) = data_of(id) else {
        return Outcome::Done;
    };
    let mut list = load(data_dir);
    // 沒有紀錄（寫入失敗過）時仍照使用者的決定刪除
    let live = list.iter().find(|p| p.id == id).is_none_or(|p| p.live);
    let extra = extra_of(id);
    let (outcome, live_left) = if live && is_removed(id) {
        // 不等整併或更新收尾：說好要刪的修改與登入不能留到之後又使用
        let mut discarded = extra.is_none_or(|extra| extra.discard(data_dir));
        let used = |other: &str| in_use(&list, other, is_removed);
        if let Err(err) = sign_ins::forget(id, data_dir, &used) {
            tracing::warn!(id = %id, error = %err, "刪除帳號登入失敗");
            discarded = false;
        }
        let first = match delete_live(data_dir, data) {
            Outcome::Done if !discarded => Outcome::Failed,
            outcome => outcome,
        };
        if first == Outcome::Done {
            (delete_copies(data_dir, data), false)
        } else {
            (first, true)
        }
    } else if live {
        // 復原過或已重新安裝
        if let Some(extra) = extra {
            extra.pause(data_dir, false);
        }
        (Outcome::Done, false)
    } else {
        (delete_copies(data_dir, data), false)
    };
    list.retain(|p| p.id != id);
    if outcome != Outcome::Done {
        list.push(Pending {
            id: id.to_string(),
            live: live_left,
        });
    }
    if let Err(err) = save(data_dir, &list) {
        tracing::warn!(id = %id, error = %err, "更新等待刪除的小工具資料失敗");
    }
    tracing::info!(id = %id, ?outcome, "刪除已解除安裝的小工具資料");
    outcome
}

/// 啟動時接著刪除上次還沒刪完的；要在小工具載入與帳號同步之前呼叫。回傳仍刪不掉的套件 ID。
pub fn resume(data_dir: &Path, is_removed: &dyn Fn(&str) -> bool) -> Vec<String> {
    load(data_dir)
        .into_iter()
        .filter(|p| delete(data_dir, &p.id, is_removed) == Outcome::Failed)
        .map(|p| p.id)
        .collect()
}

/// 刪不掉時告訴使用者的話。
pub fn failure_text(name: &str) -> String {
    format!(
        "「{name}」已解除安裝，但有些資料刪不掉，可能正在使用中。下次啟動 DeskKit 時會再試一次。"
    )
}

/// 時限已過、還沒刪完的資料趁重新安裝前刪完。回傳現在能不能安裝；只剩備份副本時可以。
pub fn ready_to_reinstall(data_dir: &Path, id: &str, is_removed: &dyn Fn(&str) -> bool) -> bool {
    if is_pending(data_dir, id) {
        let _ = delete(data_dir, id, is_removed);
    }
    !is_pending(data_dir, id)
}

/// 刪不完而沒有重新安裝時告訴使用者的話。
pub fn reinstall_text(name: &str) -> String {
    format!(
        "「{name}」沒有安裝：上次解除安裝的資料還沒刪完，可能正在使用中。請重新啟動 DeskKit 後再試。"
    )
}

fn load(data_dir: &Path) -> Vec<Pending> {
    let path = data_dir.join(PENDING_FILE);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) => {
            if err.kind() != io::ErrorKind::NotFound {
                tracing::warn!(error = %err, "讀取等待刪除的小工具資料失敗");
            }
            return Vec::new();
        }
    };
    let list: Vec<Pending> = serde_json::from_slice(&bytes).unwrap_or_else(|err| {
        tracing::warn!(error = %err, "等待刪除的小工具清單讀不懂");
        Vec::new()
    });
    // 檔案內容不可信：只留認得的官方套件
    list.into_iter()
        .filter(|p| data_of(&p.id).is_some())
        .collect()
}

fn save(data_dir: &Path, list: &[Pending]) -> io::Result<()> {
    let path = data_dir.join(PENDING_FILE);
    if list.is_empty() {
        return remove_file(&path);
    }
    write_atomic(&path, &serde_json::to_vec(list)?, false).map(|_| ())
}

/// 使用中的資料：資料資料夾最上層的 `configs`、`widget-data` 與專屬資料夾。
fn delete_live(data_dir: &Path, data: &WidgetData) -> Outcome {
    if package_migration::is_unfinished(data_dir) {
        return Outcome::Later;
    }
    persist::forget_all();
    let owns = |key: &str, _: Option<&str>| deskkit_common::package_of(key) == data.package;
    outcome_of(delete_in(data_dir, data_dir, data, &owns))
}

/// DeskKit 自己的備份裡的副本。
fn delete_copies(data_dir: &Path, data: &WidgetData) -> Outcome {
    // 更新或整併收尾前要靠備份才能退回，不可更動
    if package_migration::is_unfinished(data_dir)
        || UPDATE_COPIES.iter().any(|dir| data_dir.join(dir).exists())
    {
        return Outcome::Later;
    }
    let owns = |key: &str, mode: Option<&str>| backup_owner(key, mode) == data.package;
    let mut done = delete_leftover_files(data_dir, data);
    for backup in folders_in(&data_dir.join("backups")) {
        let superseded = folders_in(&backup.join("superseded"));
        for base in std::iter::once(backup).chain(superseded) {
            done &= delete_in(data_dir, &base, data, &owns);
        }
    }
    outcome_of(done)
}

const fn outcome_of(done: bool) -> Outcome {
    if done { Outcome::Done } else { Outcome::Failed }
}

/// 刪除 `base`（資料資料夾或一份備份）裡屬於 `data` 的內容；一項失敗時仍繼續其餘的。
fn delete_in(
    data_dir: &Path,
    base: &Path,
    data: &WidgetData,
    owns: &dyn Fn(&str, Option<&str>) -> bool,
) -> bool {
    let configs = base.join("configs");
    let widget_data = base.join("widget-data");
    let mut done = listable(&widget_data) && (data.config_keys.is_empty() || listable(&configs));
    // 資料夾名稱與設定檔名都是實例鍵：先列出再處理，不以 ID 拼出猜測的路徑
    for folder in entries_in(&widget_data) {
        let Some(key) = key_of(&folder) else { continue };
        let mode = stored_mode(&configs, &key);
        if owns(&key, mode.as_deref()) {
            done &= report(&folder, &delete_folder(data_dir, &folder));
        }
    }
    if !data.config_keys.is_empty() {
        let mut keys: Vec<String> = entries_in(&configs)
            .iter()
            .filter_map(|path| config_key_of(path))
            .collect();
        keys.sort();
        keys.dedup();
        for key in keys {
            let mode = stored_mode(&configs, &key);
            if owns(&key, mode.as_deref()) {
                done &= strip_config(data_dir, &configs, &key, data);
            }
        }
    }
    for name in data.folders {
        let folder = base.join(name);
        if fs::symlink_metadata(&folder).is_ok() {
            done &= report(&folder, &delete_folder(data_dir, &folder));
        }
    }
    done
}

/// 設定檔旁邊另存的副本：損毀另存、還原舊版前另存與暫存檔。
fn delete_leftover_files(data_dir: &Path, data: &WidgetData) -> bool {
    if data.config_keys.is_empty() {
        return true;
    }
    let mut done = true;
    for path in entries_in(&data_dir.join("configs")) {
        let copy = path
            .file_name()
            .and_then(|name| name.to_str()?.rsplit_once(".toml"))
            .is_some_and(|(_, rest)| {
                rest.starts_with(".corrupt-")
                    || [".pre-rollback", ".restore-tmp", ".tmp"]
                        .iter()
                        .any(|suffix| rest.ends_with(suffix))
            });
        let own = config_key_of(&path)
            .is_some_and(|key| deskkit_common::package_of(&key) == data.package);
        if copy && own {
            done &= report(&path, &delete_file(data_dir, &path));
        }
    }
    done
}

/// 從一份設定檔去掉內容鍵，其餘（外觀與選項）照舊。讀不懂的檔案本來就載入不了，整個刪除。
fn strip_config(data_dir: &Path, configs: &Path, key: &str, data: &WidgetData) -> bool {
    let path = widget_config_path(configs, key);
    let backup = backup_path(&path);
    let result = inside(data_dir, &path).and_then(|()| {
        persist::write_through(
            &path,
            || match read_stored_config(configs, key)? {
                StoredConfigFile::Readable(mut config) => {
                    let keep = |name: &str| !data.owns_config_key(current_config_key(key, name));
                    let before = config.values.len() + config.user_set.len();
                    config.values.retain(|name, _| keep(name));
                    config.user_set.retain(|name| keep(name));
                    let bytes = stored_config_bytes(&config).map_err(io::Error::other)?;
                    if before != config.values.len() + config.user_set.len() {
                        write_atomic(&path, &bytes, false)?;
                    }
                    if backup.exists() {
                        write_atomic(&backup, &bytes, false)?;
                    }
                    Ok(())
                }
                StoredConfigFile::Unreadable | StoredConfigFile::Missing => {
                    remove_file(&path)?;
                    remove_file(&backup)
                }
            },
            Result::is_ok,
        )
    });
    report(&path, &result)
}

/// 備份或目前設定裡記錄的模式（讀不到時當成沒有）。
fn stored_mode(configs: &Path, key: &str) -> Option<String> {
    match read_stored_config(configs, key) {
        Ok(StoredConfigFile::Readable(config)) => config.values.get(MODE_KEY).cloned(),
        _ => None,
    }
}

fn key_of(path: &Path) -> Option<String> {
    let key = InstanceKey::parse(path.file_name()?.to_str()?)?;
    Some(key.to_string())
}

/// 設定檔（或它旁邊的副本）屬於哪個實例。套件 ID 本身可能含有 `.toml` 字樣，取最後一個。
fn config_key_of(path: &Path) -> Option<String> {
    let (key, _) = path.file_name()?.to_str()?.rsplit_once(".toml")?;
    InstanceKey::parse(key).map(|key| key.to_string())
}

/// `path` 的上層資料夾解析連結之後仍在資料資料夾裡；資料夾本身可能被換成指向別處的連結。
fn inside(data_dir: &Path, path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let root = fs::canonicalize(data_dir)?;
    match fs::canonicalize(parent) {
        Ok(real) if real.starts_with(&root) => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the folder leads outside the DeskKit data folder",
        )),
        Err(err) => Err(err),
    }
}

fn delete_folder(data_dir: &Path, folder: &Path) -> io::Result<()> {
    inside(data_dir, folder)?;
    let kind = fs::symlink_metadata(folder)?.file_type();
    if kind.is_symlink() {
        // 只移除連結本身，不碰它指向的地方
        return fs::remove_dir(folder);
    }
    if kind.is_dir() {
        return fs::remove_dir_all(folder);
    }
    Ok(())
}

fn delete_file(data_dir: &Path, path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path).is_err_and(|err| err.kind() == io::ErrorKind::NotFound) {
        return Ok(());
    }
    inside(data_dir, path)?;
    remove_file(path)
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

fn report(path: &Path, result: &io::Result<()>) -> bool {
    if let Err(err) = result {
        tracing::warn!(path = %path.display(), error = %err, "刪除小工具資料失敗");
    }
    result.is_ok()
}

/// 資料夾不存在，或讀得到內容；讀不到時不能當成裡面沒有東西。
fn listable(dir: &Path) -> bool {
    match fs::read_dir(dir) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => report(dir, &Err(err)),
        _ => true,
    }
}

fn entries_in(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect()
}

/// `dir` 裡真正的子資料夾（連結不算）。
fn folders_in(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect()
}

#[cfg(test)]
mod tests;
