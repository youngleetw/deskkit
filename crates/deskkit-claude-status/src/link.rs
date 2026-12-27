//! 開啟與還原：狀態檔記下原本的 `statusLine` 與我們寫進去的內容；只有目前的內容仍是我們寫的才會還原。

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::command::{self, Shell};
use crate::settings_file::{self, Refusal};
use crate::settings_text::{Settings, TextFault};

const STATE_FILE: &str = "state.json";
const MAX_STATE: u64 = 1024 * 1024;
/// 備份的資料夾；只留最近幾份。
const BACKUPS: &str = "backups";
const KEEP_BACKUPS: usize = 4;

/// 開啟時記下的內容。只留在 `DeskKit` 的資料夾。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// 改了哪一個設定檔
    pub settings: PathBuf,
    /// 寫進去的小程式位置
    pub helper: PathBuf,
    /// 寫進去的指令用哪一種 shell
    pub shell: Shell,
    /// 原本的 `statusLine`（JSON 文字）；原本沒有時為 `None`
    pub original: Option<String>,
    /// 原本的指令
    pub original_command: Option<String>,
    /// 我們寫進去的 `statusLine`（JSON 文字）
    written: String,
    /// 設定檔是我們建立的
    created: bool,
}

/// 狀態檔的位置；它存在就表示開啟過、還沒有關閉。
#[must_use]
pub fn state_path(folder: &Path) -> PathBuf {
    folder.join(STATE_FILE)
}

/// 讀取狀態檔。
#[must_use]
pub fn state(folder: &Path) -> Option<State> {
    let path = state_path(folder);
    if fs::metadata(&path).ok()?.len() > MAX_STATE {
        return None;
    }
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// 目前的狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// 沒有開啟
    Off,
    /// 使用中
    On,
    /// 開啟之後，狀態列被別人改過
    Changed,
}

fn same(a: &str, b: &str) -> bool {
    a == b
        || matches!(
            (serde_json::from_str::<Value>(a), serde_json::from_str::<Value>(b)),
            (Ok(a), Ok(b)) if a == b
        )
}

const fn text_fault(fault: TextFault) -> Refusal {
    match fault {
        TextFault::Invalid | TextFault::Repeated => Refusal::Invalid,
    }
}

fn command_of(raw: &str) -> Option<String> {
    let value: Value = serde_json::from_str(raw).ok()?;
    if value.get("type")?.as_str()? != "command" {
        return None;
    }
    let command = value.get("command")?.as_str()?;
    (!command.trim().is_empty()).then(|| command.to_string())
}

/// 查看目前的狀態；讀不到設定檔時以狀態檔為準（還沒有證據說被改過）。
#[must_use]
pub fn status(folder: &Path) -> Status {
    let Some(state) = state(folder) else {
        return Status::Off;
    };
    let Ok(text) = settings_file::read(&state.settings) else {
        return Status::On;
    };
    let current = text
        .as_deref()
        .and_then(|t| Settings::parse(t).ok())
        .and_then(|s| s.status_line());
    match (current, state.original.as_deref()) {
        (Some(now), _) if same(now, &state.written) => Status::On,
        // 使用者自己改回原本的樣子
        (Some(now), Some(original)) if same(now, original) => Status::Off,
        (None, None) => Status::Off,
        _ => Status::Changed,
    }
}

/// 準備好、等使用者確認的更動。
#[derive(Clone, PartialEq, Eq)]
pub struct Plan {
    /// 要改的設定檔
    pub settings: PathBuf,
    /// 目前的指令；沒有狀態列時為 `None`
    pub before: Option<String>,
    /// 之後的指令
    pub after: String,
    current: Option<String>,
    new: String,
    state: State,
}

/// 準備更動：只讀取，不寫任何東西。
///
/// # Errors
/// 不能安全更動的原因。
pub fn plan(settings: &Path, folder: &Path, helper: &Path, shell: Shell) -> Result<Plan, Refusal> {
    let current = settings_file::read(settings)?;
    let text = current.as_deref().unwrap_or("{}");
    let parsed = Settings::parse(text).map_err(text_fault)?;
    if parsed.value.get("disableAllHooks") == Some(&Value::Bool(true)) {
        return Err(Refusal::Disabled);
    }
    let raw = parsed.status_line();
    let before = raw
        .map(|raw| command_of(raw).ok_or(Refusal::Unknown))
        .transpose()?;
    // 上次沒有還原到（例如資料夾被刪掉）：從我們自己寫的指令取回原本的，不再多包一層
    let ours = before.as_deref().and_then(command::unwrap);
    if ours.is_none()
        && before
            .as_deref()
            .is_some_and(|b| b.contains(crate::HELPER_EXE))
    {
        return Err(Refusal::Unknown);
    }
    let original_command = ours.clone().unwrap_or_else(|| before.clone());
    let original = match (&ours, raw) {
        (None, raw) => raw.map(str::to_string),
        (Some(None), _) => None,
        (Some(Some(inner)), _) => Some(parsed.with_command(inner).ok_or(Refusal::Unknown)?),
    };
    let after = command::build(
        shell,
        helper,
        &state_path(folder),
        original_command.as_deref(),
    )
    .ok_or(Refusal::Unknown)?;
    let written = if raw.is_some() {
        parsed.with_command(&after).ok_or(Refusal::Unknown)?
    } else {
        let text = serde_json::to_string(&after).map_err(|_| Refusal::Unknown)?;
        format!("{{\"type\": \"command\", \"command\": {text}}}")
    };
    let mut new = parsed.replaced(Some(&written)).ok_or(Refusal::Unknown)?;
    if current.is_none() {
        new.push('\n');
    }
    // 寫之前再確認一次：新內容有效，而且除了 statusLine 以外完全相同
    let check = Settings::parse(&new).map_err(text_fault)?;
    if without_status_line(&check.value) != without_status_line(&parsed.value) {
        return Err(Refusal::Unknown);
    }
    Ok(Plan {
        settings: settings.to_path_buf(),
        before: original_command.clone(),
        after,
        state: State {
            settings: settings.to_path_buf(),
            helper: helper.to_path_buf(),
            shell,
            original,
            original_command,
            written,
            created: current.is_none(),
        },
        new,
        current,
    })
}

fn without_status_line(value: &Value) -> Value {
    let mut value = value.clone();
    if let Some(object) = value.as_object_mut() {
        object.remove("statusLine");
    }
    value
}

/// 使用者確認之後：備份、記下原本的內容，再寫入。
///
/// # Errors
/// 設定檔在預覽之後被改過，或寫不進去；這時設定檔維持原樣。
pub fn apply(plan: &Plan, folder: &Path) -> Result<(), Refusal> {
    if settings_file::read(&plan.settings)? != plan.current {
        return Err(Refusal::ChangedSince);
    }
    if let Some(current) = &plan.current {
        back_up(folder, current)?;
    }
    let previous = fs::read(state_path(folder)).ok();
    save_state(folder, &plan.state)?;
    settings_file::replace(&plan.settings, plan.current.as_deref(), Some(&plan.new)).inspect_err(
        |_| {
            let path = state_path(folder);
            let _ = match previous {
                Some(bytes) => fs::write(path, bytes),
                None => fs::remove_file(path),
            };
        },
    )
}

fn save_state(folder: &Path, state: &State) -> Result<(), Refusal> {
    let bytes = serde_json::to_vec_pretty(state).map_err(|_| Refusal::NoBackup)?;
    let path = state_path(folder);
    let tmp = folder.join("state.json.tmp");
    fs::create_dir_all(folder)
        .and_then(|()| fs::write(&tmp, bytes))
        .and_then(|()| fs::rename(&tmp, path))
        .map_err(|_| Refusal::NoBackup)
}

/// 還原的結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Undone {
    /// 沒有東西要還原
    Nothing,
    /// 已還原成原本的狀態列
    Restored,
    /// 狀態列已經被別人改過，沒有更動
    LeftAlone,
}

/// 還原成原本的狀態列，並停止記錄。`fallback` 是沒有狀態檔時要查看的設定檔。
///
/// # Errors
/// 設定檔現在不能更動；功能仍是開啟的，可以再試一次。
pub fn undo(folder: &Path, fallback: Option<&Path>) -> Result<Undone, Refusal> {
    let state = state(folder);
    let settings = match (&state, fallback) {
        (Some(state), _) => state.settings.as_path(),
        (None, Some(path)) => path,
        (None, None) => return Ok(Undone::Nothing),
    };
    let undone = match settings_file::read(settings) {
        Ok(Some(text)) => restore(settings, &text, state.as_ref(), folder)?,
        // 設定檔或整個資料夾已經不在：沒有東西要還原
        Ok(None) | Err(Refusal::NoFolder) => Undone::Nothing,
        Err(refusal) if state.is_some() => return Err(refusal),
        Err(_) => Undone::Nothing,
    };
    let _ = fs::remove_file(state_path(folder));
    let _ = fs::remove_file(crate::record::path(folder));
    Ok(undone)
}

fn restore(
    path: &Path,
    text: &str,
    state: Option<&State>,
    folder: &Path,
) -> Result<Undone, Refusal> {
    let parsed = match Settings::parse(text) {
        Ok(parsed) => parsed,
        Err(fault) if state.is_some() => return Err(text_fault(fault)),
        Err(_) => return Ok(Undone::Nothing),
    };
    let current = parsed.status_line();
    let (original, created) = if let Some(state) = state {
        if current == state.original.as_deref() {
            return Ok(Undone::Nothing);
        }
        if !current.is_some_and(|now| same(now, &state.written)) {
            return Ok(Undone::LeftAlone);
        }
        (state.original.clone(), state.created)
    } else {
        // 沒有狀態檔：只處理整段都是我們寫法的指令
        let Some(inner) = current
            .and_then(command_of)
            .as_deref()
            .and_then(command::unwrap)
        else {
            return Ok(Undone::Nothing);
        };
        let original = match inner {
            None => None,
            Some(inner) => Some(parsed.with_command(&inner).ok_or(Refusal::Unknown)?),
        };
        (original, false)
    };
    let new = parsed
        .replaced(original.as_deref())
        .ok_or(Refusal::Unknown)?;
    let empty = created
        && Settings::parse(&new)
            .is_ok_and(|s| s.value.as_object().is_some_and(serde_json::Map::is_empty));
    back_up(folder, text)?;
    settings_file::replace(path, Some(text), (!empty).then_some(new.as_str()))?;
    Ok(Undone::Restored)
}

/// 把整份設定檔備份到 `DeskKit` 的資料夾，檔名有時間（UTC）。
fn back_up(folder: &Path, text: &str) -> Result<(), Refusal> {
    let dir = folder.join(BACKUPS);
    fs::create_dir_all(&dir).map_err(|_| Refusal::NoBackup)?;
    let stamp = stamp(crate::now_unix());
    let saved = (0..100).any(|n| {
        let name = if n == 0 {
            format!("settings-{stamp}.json")
        } else {
            format!("settings-{stamp}-{n:02}.json")
        };
        let Ok(mut file) = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(name))
        else {
            return false;
        };
        std::io::Write::write_all(&mut file, text.as_bytes()).is_ok() && file.sync_all().is_ok()
    });
    if !saved {
        return Err(Refusal::NoBackup);
    }
    let mut names: Vec<PathBuf> = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("settings-"))
        })
        .collect();
    names.sort();
    let extra = names.len().saturating_sub(KEEP_BACKUPS);
    for old in names.iter().take(extra) {
        let _ = fs::remove_file(old);
    }
    Ok(())
}

/// `20261227T153000Z`。
fn stamp(unix: u64) -> String {
    let (days, secs) = (unix / 86_400, unix % 86_400);
    // Howard Hinnant 的 civil_from_days（只用在 1970 年之後）
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn backup_names_carry_the_utc_time() {
        assert_eq!(super::stamp(1_798_387_200), "20261227T160000Z");
        assert_eq!(super::stamp(951_782_400), "20000229T000000Z");
    }
}
