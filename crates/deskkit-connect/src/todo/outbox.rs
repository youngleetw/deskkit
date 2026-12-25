//! 還沒存回帳號的待辦修改：使用者改了文字或到期日之後，先記在這裡，服務確認後才算完成。
//!
//! 每個小工具的每個帳號一份，以 DPAPI 加密保存（`todo-edits-google--<編碼後 ID>` 等），重新啟動後
//! 仍在；內容不進入設定檔、記錄或版面檔。
//!
//! 修改只屬於當時登入的帳號：登出時捨棄；沒有登出就重新登入時改為等使用者確認
//! （[`Stage::Held`]），因為重新登入的可能是另一個帳號。
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use deskkit_common::todo_wire::escape;
use serde::{Deserialize, Serialize};

use super::Src;
use crate::calendar::oauth::{self, Provider};
use crate::secret_store::{self, Claim, Missing};

/// 自動重試的第一次間隔（秒）；之後每次加倍。
const FIRST_RETRY_SECS: i64 = 60;
/// 自動重試的最長間隔（秒）。
const MAX_RETRY_SECS: i64 = 3_600;
/// 服務要求等待（`Retry-After`）時最多照做多久（秒）。
const MAX_RETRY_AFTER_SECS: i64 = 86_400;

/// 送出修改的卡片已經移除時，其他卡片同步這麼多次之後代為移除標示。
const ABANDONED_SYNCS: u64 = 10;

/// 待辦可以在卡片上修改的內容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Fields {
    /// 完整標題
    pub(super) title: String,
    /// 到期日（`YYYYMMDD`）
    pub(super) due: Option<String>,
}

/// 一筆修改目前的狀態。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Stage {
    /// 正在存或排隊中
    Waiting,
    /// 沒有存成功，時間到會再試
    Failed,
    /// 服務不接受這個內容
    Refused,
    /// 重複的工作不從這裡改日期
    Repeats,
    /// 重新登入之後還沒確認要不要存
    Held,
    /// 服務上的內容也被改過
    Conflict(Fields),
    /// 服務上已經沒有這個項目
    Gone,
    /// 服務已確認；等下一次同步取回新內容後移除。`by` 為送出的實例，`mark` 為確認的先後
    #[serde(skip)]
    Saved { by: String, mark: u64 },
}

/// 一筆還沒完成的修改。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Edit {
    /// 項目代碼（`<清單>|<項目>`，兩段皆已 percent-encode）
    pub(super) handle: String,
    /// 修改時是否已完成（清單上沒有這個項目時顯示用）
    pub(super) done: bool,
    /// 修改前看到的內容
    pub(super) base: Fields,
    /// 使用者要的內容
    pub(super) mine: Fields,
    pub(super) stage: Stage,
    /// 連續失敗的次數
    pub(super) attempts: u32,
    /// 最早什麼時候再試（UNIX 秒）
    pub(super) next_at: i64,
    /// 服務要求在這之前不要再送（UNIX 秒；沒有要求時為 0）
    #[serde(default)]
    pub(super) not_before: i64,
}

impl Edit {
    pub(super) fn title_changed(&self) -> bool {
        self.mine.title != self.base.title
    }

    pub(super) fn due_changed(&self) -> bool {
        self.mine.due != self.base.due
    }

    /// 以服務目前的內容為準：使用者沒有改的欄位跟著服務，改過的保留。
    fn rebase(&mut self, remote: &Fields) {
        if !self.title_changed() {
            self.mine.title.clone_from(&remote.title);
        }
        if !self.due_changed() {
            self.mine.due.clone_from(&remote.due);
        }
        self.base = remote.clone();
    }

    fn due_to_send(&self, now: i64) -> bool {
        match self.stage {
            Stage::Waiting => true,
            Stage::Failed => self.next_at <= now,
            _ => false,
        }
    }
}

/// 使用者對一筆沒有存成功的修改的決定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    /// 再試一次
    Retry,
    /// 蓋過服務上的內容
    Mine,
    /// 捨棄這筆修改
    Drop,
}

/// 送出一筆修改的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Outcome {
    /// 服務已存下；內容為服務現在的樣子
    Saved(Fields),
    /// 暫時失敗；`retry_after` 為服務要求等待的秒數
    Failed {
        retry_after: Option<i64>,
    },
    Refused,
    Repeats,
    Conflict(Fields),
    Gone,
}

/// 保存到磁碟的內容。
#[derive(Default, Serialize, Deserialize)]
struct File {
    /// 正在登入時寫入：登入途中程式結束，下次一樣要使用者確認
    #[serde(default)]
    held: bool,
    #[serde(default)]
    edits: Vec<Edit>,
}

#[derive(Default)]
struct Slot {
    edits: Vec<Edit>,
    /// 磁碟上的內容已經讀進來
    loaded: bool,
    /// 進行中的登入與登出數：期間不送出
    changing: u32,
    /// 小工具已移除、還可以復原：期間不送出
    paused: bool,
    /// 登入狀態改變的次數
    epoch: u64,
    /// 每次修改遞增
    serial: u64,
    /// 每次同步遞增：區分修改是在抓取之前還是之後確認的
    clock: u64,
}

impl Slot {
    const fn sendable(&self) -> bool {
        self.changing == 0 && !self.paused
    }

    fn load(&mut self, data_dir: &Path, name: &str) {
        if self.loaded {
            return;
        }
        let text = match Claim::open(data_dir, name) {
            Ok((text, _)) => text,
            // 檔案一時打不開：之後再讀，這段期間也不寫，才不會蓋掉
            Err(Missing::Unreadable) => return,
            Err(Missing::Absent | Missing::Damaged) => String::new(),
        };
        self.loaded = true;
        let file: File = serde_json::from_str(&text).unwrap_or_default();
        for mut edit in file.edits {
            if self.edits.iter().any(|e| e.handle == edit.handle) {
                continue;
            }
            if file.held {
                hold(&mut edit);
            }
            self.edits.push(edit);
        }
    }
}

fn hold(edit: &mut Edit) {
    // 服務上沒有的項目不會再送出，維持原樣
    if edit.stage != Stage::Gone {
        edit.stage = Stage::Held;
    }
}

type Key = (PathBuf, String);

static SLOTS: Mutex<BTreeMap<Key, Slot>> = Mutex::new(BTreeMap::new());
/// 寫檔依序進行；寫檔時不持有 [`SLOTS`]，介面執行緒不必等磁碟。
static WRITING: Mutex<()> = Mutex::new(());

fn lock<T>(mutex: &'static Mutex<T>) -> MutexGuard<'static, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 憑證名稱的前綴（之後接 `--<編碼後的套件 ID>`）；不是待辦帳號時為 `None`。
const fn prefix(provider: Provider) -> Option<&'static str> {
    match provider {
        Provider::GoogleTasks => Some("todo-edits-google"),
        Provider::MicrosoftTodo => Some("todo-edits-microsoft"),
        Provider::Google | Provider::Microsoft => None,
    }
}

const fn wire_char(provider: Provider) -> char {
    match provider {
        Provider::MicrosoftTodo => Src::Microsoft.wire_char(),
        _ => Src::Google.wire_char(),
    }
}

/// 取出要送的一筆時的登入狀態與修改序號。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ticket {
    epoch: u64,
    pub(super) edit: Edit,
}

/// 一個小工具在一個帳號的待存修改。
#[derive(Clone)]
pub(super) struct Outbox {
    data_dir: PathBuf,
    widget_id: String,
    prefix: &'static str,
    name: String,
    provider: Provider,
}

impl Outbox {
    pub(super) fn new(data_dir: &Path, widget_id: &str, provider: Provider) -> Option<Self> {
        let prefix = prefix(provider)?;
        let suffix = oauth::encode_widget_id_suffix(widget_id)?;
        Some(Self {
            data_dir: data_dir.to_path_buf(),
            widget_id: widget_id.to_string(),
            prefix,
            name: format!("{prefix}--{suffix}"),
            provider,
        })
    }

    fn with<T>(&self, run: impl FnOnce(&mut Slot) -> T) -> T {
        let mut slots = lock(&SLOTS);
        let slot = slots
            .entry((self.data_dir.clone(), self.name.clone()))
            .or_default();
        slot.load(&self.data_dir, &self.name);
        run(slot)
    }

    /// 記下使用者的修改，回傳這次的序號；內容要另外以 [`Self::flush`] 寫入磁碟。
    pub(super) fn put(&self, handle: &str, done: bool, base: Fields, mine: Fields) -> u64 {
        self.with(|slot| {
            slot.serial += 1;
            if let Some(edit) = slot.edits.iter_mut().find(|e| e.handle == handle) {
                // 服務剛確認過的內容才是新的起點；其餘保留第一次修改前看到的內容
                if matches!(edit.stage, Stage::Saved { .. }) {
                    edit.base = edit.mine.clone();
                }
                // 衝突與消失的項目要先由使用者決定
                if !matches!(edit.stage, Stage::Conflict(_) | Stage::Gone) {
                    edit.mine = mine;
                    edit.done = done;
                    edit.stage = Stage::Waiting;
                    edit.attempts = 0;
                    edit.next_at = 0;
                }
            } else {
                slot.edits.push(Edit {
                    handle: handle.to_string(),
                    done,
                    base,
                    mine,
                    stage: Stage::Waiting,
                    attempts: 0,
                    next_at: 0,
                    not_before: 0,
                });
            }
            slot.serial
        })
    }

    pub(super) fn resolve(&self, handle: &str, choice: Choice) -> u64 {
        self.with(|slot| {
            slot.serial += 1;
            if choice == Choice::Drop {
                slot.edits.retain(|e| e.handle != handle);
                return slot.serial;
            }
            let Some(edit) = slot.edits.iter_mut().find(|e| e.handle == handle) else {
                return slot.serial;
            };
            match (&edit.stage, choice) {
                (Stage::Conflict(remote), Choice::Mine) => {
                    // 只蓋過使用者看到的那個版本：之後又有人改，會再問一次
                    let remote = remote.clone();
                    edit.rebase(&remote);
                }
                (Stage::Failed | Stage::Refused | Stage::Repeats | Stage::Held, Choice::Retry) => {}
                _ => return slot.serial,
            }
            edit.stage = Stage::Waiting;
            edit.attempts = 0;
            edit.next_at = 0;
            slot.serial
        })
    }

    /// 這個序號之後沒有新的修改。
    pub(super) fn is_latest(&self, serial: u64) -> bool {
        self.with(|slot| slot.serial == serial)
    }

    /// 使用者按了「立即更新」：沒存成功的不必等自動重試的間隔，但服務要求的等待照做。
    /// 等使用者決定的修改不受影響。
    pub(super) fn retry_now(&self, now: i64) {
        self.with(|slot| {
            for edit in &mut slot.edits {
                if edit.stage == Stage::Failed {
                    edit.next_at = edit.next_at.min(edit.not_before.max(now));
                }
            }
        });
    }

    /// 暫停或恢復送出；只在記憶體，修改都保留，恢復後由下一次同步送出。
    pub(super) fn pause(&self, paused: bool) {
        self.with(|slot| slot.paused = paused);
    }

    /// 目前的登入狀態；要在取得權杖**之前**讀取，再交給 [`Self::next`] 核對。
    pub(super) fn epoch(&self) -> u64 {
        self.with(|slot| slot.epoch)
    }

    /// 現在有沒有要送出的修改。
    pub(super) fn has_due(&self, now: i64) -> bool {
        self.with(|slot| slot.sendable() && slot.edits.iter().any(|e| e.due_to_send(now)))
    }

    /// 下一筆要送出的修改；取得權杖之後登入狀態變過就不送（權杖與修改可能屬於不同帳號）。
    pub(super) fn next(&self, epoch: u64, now: i64) -> Option<Ticket> {
        self.with(|slot| {
            if !slot.sendable() || slot.epoch != epoch {
                return None;
            }
            // 改回原樣：沒有要存的內容
            slot.edits
                .retain(|e| e.stage != Stage::Waiting || e.title_changed() || e.due_changed());
            let edit = slot.edits.iter().find(|e| e.due_to_send(now))?.clone();
            Some(Ticket { epoch, edit })
        })
    }

    /// 記下送出的結果；送出期間登入狀態變過就不理會。
    pub(super) fn settle(&self, ticket: &Ticket, outcome: Outcome, instance: &str, now: i64) {
        self.with(|slot| {
            if slot.epoch != ticket.epoch {
                return;
            }
            let mark = slot.clock;
            let Some(edit) = slot
                .edits
                .iter_mut()
                .find(|e| e.handle == ticket.edit.handle)
            else {
                return;
            };
            let newer = edit.mine != ticket.edit.mine;
            match outcome {
                Outcome::Saved(remote) if newer => {
                    // 送出期間又改了：以剛存好的內容為起點，下一輪再送
                    let wanted = edit.mine.clone();
                    let sent = &ticket.edit.mine;
                    if wanted.title == sent.title {
                        edit.mine.title.clone_from(&remote.title);
                    }
                    if wanted.due == sent.due {
                        edit.mine.due.clone_from(&remote.due);
                    }
                    edit.base = remote;
                    edit.attempts = 0;
                }
                Outcome::Saved(remote) => {
                    edit.mine = remote;
                    edit.attempts = 0;
                    edit.stage = Stage::Saved {
                        by: instance.to_string(),
                        mark,
                    };
                }
                Outcome::Failed { retry_after } => {
                    edit.attempts = edit.attempts.saturating_add(1);
                    let wait = FIRST_RETRY_SECS
                        .saturating_mul(1_i64 << (edit.attempts - 1).min(10))
                        .min(MAX_RETRY_SECS);
                    let asked = retry_after.map(|secs| secs.clamp(0, MAX_RETRY_AFTER_SECS));
                    edit.not_before = asked.map_or(0, |secs| now.saturating_add(secs));
                    edit.next_at = now.saturating_add(wait).max(edit.not_before);
                    edit.stage = Stage::Failed;
                }
                Outcome::Refused if !newer => edit.stage = Stage::Refused,
                Outcome::Repeats if !newer => edit.stage = Stage::Repeats,
                Outcome::Conflict(remote) => edit.stage = Stage::Conflict(remote),
                Outcome::Gone => edit.stage = Stage::Gone,
                // 送出期間改成別的內容：再試一次新的
                Outcome::Refused | Outcome::Repeats => {}
            }
        });
    }

    /// 同步開始抓取之前的位置，交給 [`Self::forget_saved`]。
    pub(super) fn mark(&self) -> u64 {
        self.with(|slot| {
            slot.clock += 1;
            slot.clock
        })
    }

    /// `instance` 已取得 `mark` 之後的內容：在那之前確認過的修改不必再蓋在上面。
    pub(super) fn forget_saved(&self, instance: &str, before: u64) {
        self.with(|slot| {
            slot.edits.retain(|e| {
                !matches!(&e.stage, Stage::Saved { by, mark }
                    if *mark < before && (by == instance || before - *mark > ABANDONED_SYNCS))
            });
        });
    }

    /// 登入或登出開始：期間不送出。登入可能換成另一個帳號，磁碟上先記為要確認。
    pub(super) fn begin_change(&self) {
        self.with(|slot| {
            slot.changing += 1;
            slot.epoch += 1;
        });
        self.flush();
    }

    /// 登入結束；`signed_in` 時留下的修改要由使用者確認才會送出。
    pub(super) fn end_sign_in(&self, signed_in: bool) {
        self.with(|slot| {
            slot.changing = slot.changing.saturating_sub(1);
            slot.epoch += 1;
            if signed_in {
                slot.edits
                    .retain(|e| !matches!(e.stage, Stage::Saved { .. }));
                slot.edits.iter_mut().for_each(hold);
            }
        });
        self.flush();
    }

    /// 登出結束；`signed_out` 時捨棄全部修改，回傳捨棄了幾項。
    pub(super) fn end_sign_out(&self, signed_out: bool) -> usize {
        let dropped = self.with(|slot| {
            slot.changing = slot.changing.saturating_sub(1);
            slot.epoch += 1;
            if !signed_out {
                return 0;
            }
            // 讀不到的檔案也要刪除
            slot.loaded = true;
            let count = unsaved(&slot.edits);
            slot.edits.clear();
            count
        });
        self.flush();
        if signed_out {
            // 整併備份裡的副本也一併刪除
            let _ = crate::credential_files::forget_everywhere(
                &self.data_dir,
                self.prefix,
                &self.widget_id,
            );
        }
        dropped
    }

    /// 刪除全部的修改，包括整併備份裡的副本。
    ///
    /// # Errors
    /// 有檔案刪不掉：修改都還在，可以再試一次。
    pub(super) fn discard(&self) -> Result<(), String> {
        let _writing = lock(&WRITING);
        secret_store::delete(&self.data_dir, &self.name).and(
            crate::credential_files::forget_everywhere(
                &self.data_dir,
                self.prefix,
                &self.widget_id,
            ),
        )?;
        self.with(|slot| {
            slot.loaded = true;
            // 已經在路上的一筆，結果不再記回來
            slot.epoch += 1;
            slot.edits.clear();
        });
        Ok(())
    }

    /// 是否有還沒存回帳號的修改；檔案讀不到、解不開或刪不掉時也算有。
    pub(super) fn has_unsaved(&self) -> bool {
        let file = self
            .data_dir
            .join(crate::credential_files::SECRETS_DIR)
            .join(format!("{}.bin", self.name));
        // 全部存好時檔案就會刪除
        self.unsaved() > 0 || file.try_exists().unwrap_or(true)
    }

    /// 還沒存回帳號的項目數。
    pub(super) fn unsaved(&self) -> usize {
        self.with(|slot| unsaved(&slot.edits))
    }

    /// 把目前的內容加密寫入磁碟；全部完成時刪除檔案。
    pub(super) fn flush(&self) {
        let _writing = lock(&WRITING);
        let file = self.with(|slot| {
            slot.loaded.then(|| File {
                held: slot.changing > 0,
                edits: slot
                    .edits
                    .iter()
                    .filter(|e| !matches!(e.stage, Stage::Saved { .. }))
                    .cloned()
                    .collect(),
            })
        });
        let Some(file) = file else {
            return;
        };
        let result = if file.edits.is_empty() {
            secret_store::delete(&self.data_dir, &self.name)
        } else {
            serde_json::to_string(&file)
                .map_err(|_| "內容無法序列化".to_string())
                .and_then(|text| secret_store::save(&self.data_dir, &self.name, &text))
        };
        if let Err(err) = result {
            tracing::warn!(error = %err, "還沒存回帳號的待辦修改沒有寫入磁碟");
        }
        // 登出前的確認要寫出還有幾項沒有存
        crate::accounts::touch();
    }

    /// 接上這個帳號的修改：
    /// `;e=<來源>~<代碼>~<狀態>~<完成>~<改了什麼>~<標題>~<到期日>[~<服務上的標題>~<服務上的到期日>]`。
    pub(super) fn write_wire(&self, wire: &mut String) {
        self.with(|slot| {
            for edit in &slot.edits {
                let (stage, theirs) = match &edit.stage {
                    Stage::Waiting => ('p', None),
                    Stage::Failed => ('f', None),
                    Stage::Refused => ('x', None),
                    Stage::Repeats => ('r', None),
                    Stage::Held => ('h', None),
                    Stage::Conflict(remote) => ('c', Some(remote)),
                    Stage::Gone => ('g', None),
                    Stage::Saved { .. } => ('s', None),
                };
                let mut changed = String::new();
                if edit.title_changed() {
                    changed.push('t');
                }
                if edit.due_changed() {
                    changed.push('d');
                }
                let day = |fields: &Fields| fields.due.clone().unwrap_or_default();
                let _ = write!(
                    wire,
                    ";e={}~{}~{stage}~{}~{changed}~{}~{}",
                    wire_char(self.provider),
                    edit.handle,
                    u8::from(edit.done),
                    escape(&edit.mine.title),
                    day(&edit.mine),
                );
                if let Some(remote) = theirs {
                    let _ = write!(wire, "~{}~{}", escape(&remote.title), day(remote));
                }
            }
        });
    }
}

fn unsaved(edits: &[Edit]) -> usize {
    edits
        .iter()
        .filter(|e| !matches!(e.stage, Stage::Saved { .. }))
        .count()
}

/// 測試用：忘記記憶體裡的內容，如同重新啟動。
#[cfg(test)]
pub(super) fn restart(data_dir: &Path) {
    lock(&SLOTS).retain(|(dir, _), _| dir != data_dir);
}
