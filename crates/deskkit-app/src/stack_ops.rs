//! 堆疊操作佇列（`FP-78`）：移出、解散、從桌面移除、復原與管理中心的變更排隊，等桌面靜止
//! （沒有轉場、滑移、拖移或待處理的換成員要求）才依序執行；期間收到的變更不會被丟掉。
//!
//! **復原識別**：每個完成的操作讓**版面世代**前進，快照帶著操作後的世代（`op_id`）。提示與管理中心的
//! 「復原」都帶著 `op_id`，宿主只復原「最後一個、而且之後沒有任何變更」的那一個操作：
//! - 之後又有佇列中的操作完成、復原已執行、或某個操作失敗或被拒絕：世代前進，舊的 `op_id` 失效；
//! - 佇列以外的變更（再放一個、從管理中心加入或移除、拖移、改尺寸…）改變了**這個操作涉及的範圍**
//!   （成員與共用套件的啟用項目、所在堆疊、位置與尺寸）：同樣失效（`K8`／`K9`：只看相關的部分，
//!   其他小工具的變化不影響）。
//!
//! 這裡只有純資料，桌面行為在 `stack_desktop.rs`。

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use deskkit_desktop::{RectI32, SmartStackGroup, Win32Hwnd};
use deskkit_render::{ManagerStackEdit, ManagerStackNotice, ManagerStackNoticeKind};

use crate::smart_stack::{self, StackSnapshot};

/// 提示消失後，管理中心「復原」仍可使用上一個堆疊操作的時間。
pub(super) const LAST_UNDO_WINDOW: Duration = Duration::from_secs(60);

/// 等桌面靜止後才執行的堆疊操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum QueuedStackOp {
    /// 右鍵「移出堆疊」
    Unstack(String),
    /// 右鍵「解散堆疊」
    Dissolve(String),
    /// 右鍵「從桌面移除」堆疊中的成員
    Remove(String),
    /// 提示或管理中心的「復原」：要復原的操作識別
    Undo(u64),
    /// 管理中心「堆疊」群組的變更（`FP-70`）
    Manager(ManagerStackEdit),
}

/// 提示要出現在哪張卡片旁。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NoticeAnchor {
    /// 卡片的螢幕矩形（實體像素）
    pub rect: RectI32,
    /// 卡片所在的螢幕
    pub device: String,
    /// 卡片的視窗（`None` = 不追蹤）：換成員時視窗不變；卡片被拖移、移動或關閉時提示淡出
    pub window: Option<Win32Hwnd>,
}

/// 堆疊操作的結果，交給宿主提示使用者。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum StackNotice {
    /// 已完成、可一步復原
    Done {
        /// 操作前的快照（[`StackOps::notify`] 填入 `op_id`）
        snapshot: StackSnapshot,
        /// 提示的位置
        anchor: NoticeAnchor,
        /// 從桌面移除時被移除的小工具名稱
        name: Option<String>,
        /// 由管理中心解散：堆疊原本在清單中的位置（管理中心以卡片內的「復原」取代桌面提示）
        manager_position: Option<usize>,
        /// 從桌面移除後，接手的成員因為沒有空位而沒有顯示（提示附上說明）
        takeover_failed: bool,
    },
    /// 桌面上沒有空位，沒有移出（`dissolve` 為解散堆疊）
    NoRoom {
        /// 解散堆疊（否則為移出堆疊）
        dissolve: bool,
        /// 提示的位置
        anchor: NoticeAnchor,
    },
    /// 復原後有成員因為沒有空位而沒有回到桌面
    UndoNoRoom(NoticeAnchor),
    /// 不是最後一個操作、已過期或之後桌面上有其他變更，不再復原（沒有位置時沿用上一則提示的位置）
    UndoStale(Option<NoticeAnchor>),
    /// 與堆疊無關、只顯示文字的提示（例如啟動器的項目無法開啟）：沒有復原，版面世代不前進
    Info {
        /// 主文字
        message: String,
        /// 第二行說明
        detail: Option<String>,
        /// 提示的位置
        anchor: NoticeAnchor,
    },
}

/// 右鍵選單與系統匣可以復原的上一個操作（[`StackOps::last_undo_entry`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LastUndo {
    /// 操作識別
    pub op_id: u64,
    /// 操作種類（選單文字）
    pub kind: smart_stack::StackOpKind,
    /// 到期時間
    pub expires: Instant,
}

/// 復原的選單文字（右鍵選單與系統匣，`FP-95`）。
pub(super) const fn undo_label(kind: smart_stack::StackOpKind) -> &'static str {
    use deskkit_common::ui_copy;
    use smart_stack::StackOpKind;
    match kind {
        StackOpKind::Stacked | StackOpKind::Joined => ui_copy::LABEL_UNDO_STACKED,
        StackOpKind::Unstacked => ui_copy::LABEL_UNDO_UNSTACKED,
        StackOpKind::Dissolved => ui_copy::LABEL_UNDO_DISSOLVED,
        StackOpKind::Removed => ui_copy::LABEL_UNDO_REMOVED,
        StackOpKind::Rearranged => ui_copy::LABEL_UNDO_REARRANGED,
    }
}

/// 卡片的右鍵選單要不要列出「復原…」（純函式，`FP-95`）：只在能復原時列出；卡片在堆疊中，或是這個
/// 操作涉及的成員（`involved`，見 [`StackOps::watched_members`]；例如剛解散、移出的卡片）時才列出，
/// 與這個操作無關的單獨卡片不列。
pub(super) fn menu_undo_label(
    last: Option<LastUndo>,
    stacked: bool,
    involved: bool,
) -> Option<&'static str> {
    last.filter(|_| stacked || involved)
        .map(|e| undo_label(e.kind))
}

/// 最後一個可復原的操作。
#[derive(Debug, Clone)]
struct UndoEntry {
    snapshot: StackSnapshot,
    at: Instant,
    /// 操作後涉及範圍的摘要（第一次觀察時記下，見 [`scope_fingerprint`]）
    scope: Option<u64>,
    manager_position: Option<usize>,
}

/// 復原被拒絕的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UndoRefused {
    /// 不是最後一個操作、已復原過、已過期，或之後涉及的範圍有其他變更
    Stale,
}

/// 管理中心變更被拒絕的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EditRejected {
    /// 面板看到的成員與桌面上的堆疊不同（期間有其他變更）
    Stale,
    /// 變更本身無效或沒有改變（例如移到原位、成員不在清單中）
    Invalid,
}

/// 驗證過、可直接套用的管理中心變更（[`validate_edit`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ValidEdit {
    /// 調整順序
    Move {
        /// 堆疊 ID
        stack_id: String,
        /// 原位置
        from: usize,
        /// 新位置
        to: usize,
    },
    /// 指定目前顯示的成員
    ShowOnTop {
        /// 成員實例鍵
        key: String,
    },
    /// 切換自動輪替
    AutoRotate {
        /// 堆疊 ID
        stack_id: String,
        /// 開啟
        on: bool,
    },
    /// 解散（與右鍵相同的路徑）：堆疊在清單中的位置與用來指定它的成員
    Dissolve {
        /// 堆疊在清單中的位置
        position: usize,
        /// 堆疊的第一個成員
        key: String,
    },
    /// 復原指定的操作
    Undo(u64),
}

/// 變更帶著的成員清單（復原沒有）。
pub(super) fn edit_members(edit: &ManagerStackEdit) -> &[String] {
    match edit {
        ManagerStackEdit::Move { members, .. }
        | ManagerStackEdit::ShowOnTop { members, .. }
        | ManagerStackEdit::SetAutoRotate { members, .. }
        | ManagerStackEdit::Dissolve { members } => members,
        ManagerStackEdit::Undo { .. } => &[],
    }
}

/// 以面板看到的成員比對桌面上的堆疊並驗證變更（純函式）。
pub(super) fn validate_edit(
    stacks: &[SmartStackGroup],
    edit: &ManagerStackEdit,
) -> Result<ValidEdit, EditRejected> {
    let members = match edit {
        ManagerStackEdit::Undo { op_id } => return Ok(ValidEdit::Undo(*op_id)),
        ManagerStackEdit::Move { members, .. }
        | ManagerStackEdit::ShowOnTop { members, .. }
        | ManagerStackEdit::SetAutoRotate { members, .. }
        | ManagerStackEdit::Dissolve { members } => members,
    };
    let position = smart_stack::find_by_members(stacks, members).ok_or(EditRejected::Stale)?;
    let stack = &stacks[position];
    match edit {
        ManagerStackEdit::Move { key, to, .. } => {
            let from = members
                .iter()
                .position(|k| k == key)
                .ok_or(EditRejected::Invalid)?;
            if *to >= members.len() || *to == from {
                return Err(EditRejected::Invalid);
            }
            Ok(ValidEdit::Move {
                stack_id: stack.stack_id.clone(),
                from,
                to: *to,
            })
        }
        ManagerStackEdit::ShowOnTop { key, .. } => {
            if !members.contains(key) {
                return Err(EditRejected::Invalid);
            }
            Ok(ValidEdit::ShowOnTop { key: key.clone() })
        }
        ManagerStackEdit::SetAutoRotate { on, .. } => {
            if stack.auto_rotate == *on {
                return Err(EditRejected::Invalid);
            }
            Ok(ValidEdit::AutoRotate {
                stack_id: stack.stack_id.clone(),
                on: *on,
            })
        }
        ManagerStackEdit::Dissolve { .. } => Ok(ValidEdit::Dissolve {
            position,
            key: members.first().cloned().ok_or(EditRejected::Invalid)?,
        }),
        ManagerStackEdit::Undo { .. } => Err(EditRejected::Invalid),
    }
}

/// 一個操作涉及範圍的摘要（`K8`／`K9`）：成員各自的啟用項目、**與成員共用套件**的啟用項目
/// （序號被新的實例重用時會變）、所在堆疊的成員、目前的位置與尺寸。換成員（顯示的是哪一個）不算。
/// `slot_of(key)` 為 `(位置, 尺寸)`：在桌面上的取已確定的落點，被疊住的取它所在堆疊顯示中的卡片。
pub(super) fn scope_fingerprint<S: Hash>(
    members: &[String],
    enabled: &[String],
    stacks: &[SmartStackGroup],
    slot_of: &impl Fn(&str) -> Option<((i32, i32, i32, i32), S)>,
) -> u64 {
    let mut h = DefaultHasher::new();
    for key in members {
        key.hash(&mut h);
        let package = deskkit_common::package_of(key);
        // 同一個套件的實例依啟用順序（不含在整個清單中的位置：前面加入或移除其他小工具不影響）。
        // 被移除的實例序號又被新的實例重用時，這個子序列會不同
        for entry in enabled {
            if deskkit_common::package_of(entry) == package {
                entry.hash(&mut h);
            }
        }
        match smart_stack::stack_index_of(stacks, key) {
            Some(i) => stacks[i].widget_ids.hash(&mut h),
            None => 0u8.hash(&mut h),
        }
        slot_of(key).hash(&mut h);
    }
    h.finish()
}

/// 堆疊操作佇列與待提示的結果（主迴圈與管理中心開啟時的 `DesktopTick` 共用）。
#[derive(Debug)]
pub(super) struct StackOps {
    pending: VecDeque<QueuedStackOp>,
    notices: Vec<StackNotice>,
    /// 版面世代：操作完成、復原執行、操作失敗或被拒絕、涉及範圍有外部變更時前進
    generation: u64,
    /// 最後一個可復原的操作
    last: Option<UndoEntry>,
    /// 已執行復原：桌面上的提示收起
    undo_ran: bool,
    /// 上一次計算頁碼左右時的桌面狀態（沒變就不重算）
    dot_sides_key: Option<u64>,
    /// 附上第一次說明的那個疊放操作（它被復原時說明再出現一次）
    tip_op: Option<u64>,
    /// 管理中心「堆疊」清單的版本（內容改變時前進，`K4`）
    view_revision: u64,
    /// 上一次清單內容的摘要
    view_key: Option<u64>,
    /// 管理中心發起、沒有完成的操作的說明（`X2`）與它的時間：送達一次或過期（[`MANAGER_NOTICE_TTL`]）
    /// 後清掉，重新開啟管理中心時不重播（`Y2`）
    manager_notice: Option<(ManagerStackNotice, Instant)>,
    /// 上一則說明的識別（遞增）
    manager_notice_id: u64,
}

/// 管理中心說明的有效時間：這段時間內管理中心沒有來拿就作廢。
pub(super) const MANAGER_NOTICE_TTL: Duration = Duration::from_secs(10);

impl Default for StackOps {
    fn default() -> Self {
        Self {
            pending: VecDeque::new(),
            notices: Vec::new(),
            generation: 0,
            last: None,
            undo_ran: false,
            dot_sides_key: None,
            tip_op: None,
            // 管理中心開啟時看過的版本為 0：第一次查詢一定拿到內容
            view_revision: 1,
            view_key: None,
            manager_notice: None,
            manager_notice_id: 0,
        }
    }
}

impl StackOps {
    /// 排入一個操作（下一次桌面靜止時依序執行）。已在佇列中的同一個復原不重複排入：連按兩次
    /// Ctrl+Z、或同一輪按了「復原」又按 Ctrl+Z 時，第二次不會變成「無法復原」蓋掉成功的回饋。
    pub(super) fn push(&mut self, op: QueuedStackOp) {
        if matches!(op, QueuedStackOp::Undo(_)) && self.pending.contains(&op) {
            return;
        }
        self.pending.push_back(op);
    }

    /// 下一個可以執行的操作：桌面還在動（`settled == false`）時不取出，保持原順序。
    pub(super) fn next_ready(&mut self, settled: bool) -> Option<QueuedStackOp> {
        if settled {
            self.pending.pop_front()
        } else {
            None
        }
    }

    /// 有排隊中的操作（主迴圈不進入長時間等待；管理中心暫不同步清單）。
    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// 記下一則結果。完成的操作讓世代前進、快照帶上新的世代作為 `op_id`，並成為「最後一個操作」。
    pub(super) fn notify(&mut self, mut notice: StackNotice) {
        if let StackNotice::Done {
            snapshot,
            manager_position,
            ..
        } = &mut notice
        {
            self.generation += 1;
            snapshot.op_id = self.generation;
            self.last = Some(UndoEntry {
                snapshot: snapshot.clone(),
                at: Instant::now(),
                scope: None,
                manager_position: *manager_position,
            });
        }
        self.notices.push(notice);
    }

    /// 操作失敗或被拒絕（`K1`／`X5`）：它涉及的實例（`keys`）與最後一個操作的範圍重疊時，
    /// 那個操作的復原失效；不相關的失敗（例如無效、沒有改變的變更）不影響。
    pub(super) fn fail_touching(&mut self, keys: &[String]) {
        let touched = self
            .last
            .as_ref()
            .is_some_and(|e| e.snapshot.members.iter().any(|m| keys.contains(m)));
        if touched {
            self.invalidate();
        }
    }

    /// 最後一個操作的復原失效（世代前進，顯示中的提示淡出）。
    fn invalidate(&mut self) {
        self.generation += 1;
        self.last = None;
    }

    /// 切換情境或匯入取代桌面（`R-27`）：先前的堆疊操作不能再復原，管理中心的堆疊清單重新同步。
    pub(super) fn clear_undo(&mut self) {
        self.invalidate();
        self.force_view_refresh();
    }

    /// 讓管理中心下次查詢一定拿到最新的清單（變更被拒絕後面板與桌面不同步，`X1`）。
    pub(super) fn force_view_refresh(&mut self) {
        self.view_key = None;
        self.view_revision += 1;
    }

    /// 管理中心發起的操作沒有完成：在「堆疊」群組內說明（`X2`），並讓清單重新同步。
    pub(super) fn notify_manager(&mut self, kind: ManagerStackNoticeKind, position: usize) {
        self.notify_manager_at(kind, position, Instant::now());
    }

    fn notify_manager_at(&mut self, kind: ManagerStackNoticeKind, position: usize, now: Instant) {
        self.manager_notice_id += 1;
        let notice = ManagerStackNotice {
            id: self.manager_notice_id,
            position,
            kind,
        };
        self.manager_notice = Some((notice, now));
        self.force_view_refresh();
    }

    /// 取走待送給管理中心的說明（只送一次；超過 [`MANAGER_NOTICE_TTL`] 的作廢）。
    pub(super) fn take_manager_notice(&mut self, now: Instant) -> Option<ManagerStackNotice> {
        let (notice, at) = self.manager_notice.take()?;
        (now.saturating_duration_since(at) < MANAGER_NOTICE_TTL).then_some(notice)
    }

    /// 取走待提示的結果。
    pub(super) fn take_notices(&mut self) -> Vec<StackNotice> {
        std::mem::take(&mut self.notices)
    }

    /// 目前的版面世代。
    pub(super) const fn generation(&self) -> u64 {
        self.generation
    }

    /// 取出要復原的快照：必須是最後一個操作、在 [`LAST_UNDO_WINDOW`] 內、之後沒有任何變更。
    /// 是最後一個操作但已過期或失效時一併放掉；不是最後一個（舊的提示）時不影響最後一個操作。
    pub(super) fn take_undo(
        &mut self,
        op_id: u64,
        now: Instant,
    ) -> Result<StackSnapshot, UndoRefused> {
        let valid = self.last.as_ref().is_some_and(|e| {
            e.snapshot.op_id == op_id
                && e.snapshot.op_id == self.generation
                && now.saturating_duration_since(e.at) <= LAST_UNDO_WINDOW
        });
        if valid {
            if let Some(e) = self.last.take() {
                return Ok(e.snapshot);
            }
        }
        if self
            .last
            .as_ref()
            .is_some_and(|e| e.snapshot.op_id == op_id)
        {
            self.invalidate();
        }
        Err(UndoRefused::Stale)
    }

    /// `op_id` 那個管理中心發起的操作在「堆疊」清單中的位置（即使已不能復原；說明顯示在那裡）。
    pub(super) fn manager_position_of(&self, op_id: u64) -> Option<usize> {
        self.last
            .as_ref()
            .filter(|e| e.snapshot.op_id == op_id)
            .and_then(|e| e.manager_position)
    }

    /// 最後一個操作前的堆疊內容（管理中心在被解散的堆疊原位說明「已解散「…」等 N 個」）。
    pub(super) fn last_group(&self) -> Option<&SmartStackGroup> {
        self.last
            .as_ref()
            .and_then(|e| e.snapshot.groups.first())
            .map(|(_, g)| g)
    }

    /// 已執行復原：世代前進（同一個快照不能再用），桌面上的提示收起。
    pub(super) fn mark_undo_ran(&mut self) {
        self.generation += 1;
        self.last = None;
        self.undo_ran = true;
    }

    /// 取走「已執行復原」（提示據此收起）。
    pub(super) fn take_undo_ran(&mut self) -> bool {
        std::mem::take(&mut self.undo_ran)
    }

    /// 最後一個操作涉及的成員（宿主據此計算 [`scope_fingerprint`]；沒有時 `None`）。
    pub(super) fn watched_members(&self) -> Option<&[String]> {
        self.last.as_ref().map(|e| e.snapshot.members.as_slice())
    }

    /// 比對最後一個操作涉及範圍的摘要：第一次記下，之後不同（外部變更）時讓它失效並回傳 `true`。
    /// 過期（[`LAST_UNDO_WINDOW`]）的一併放掉。
    pub(super) fn observe_scope(&mut self, scope: u64, now: Instant) -> bool {
        let Some(entry) = self.last.as_mut() else {
            return false;
        };
        if now.saturating_duration_since(entry.at) > LAST_UNDO_WINDOW {
            self.last = None;
            return false;
        }
        match entry.scope {
            None => {
                entry.scope = Some(scope);
                false
            }
            Some(before) if before != scope => {
                self.invalidate();
                true
            }
            Some(_) => false,
        }
    }

    /// 管理中心可顯示的「已解散堆疊 · 復原」：最後一個操作是由管理中心解散、仍然有效時
    /// 回傳 `(op_id, 堆疊原本在清單中的位置)`（宿主確認解散成功後才有，`K1`）。
    pub(super) fn manager_undo(&self, now: Instant) -> Option<(u64, usize)> {
        let e = self.last.as_ref()?;
        let position = e.manager_position?;
        (e.snapshot.op_id == self.generation
            && now.saturating_duration_since(e.at) <= LAST_UNDO_WINDOW)
            .then_some((e.snapshot.op_id, position))
    }

    /// 右鍵選單、系統匣與 Ctrl+Z 可以復原的操作（`FP-95`、`FP-91`）：最後一個操作仍在
    /// [`LAST_UNDO_WINDOW`] 內、之後沒有任何變更時回傳它（與 [`Self::take_undo`] 相同的條件）。
    pub(super) fn last_undo_entry(&self, now: Instant) -> Option<LastUndo> {
        let e = self.last.as_ref()?;
        (e.snapshot.op_id == self.generation
            && now.saturating_duration_since(e.at) <= LAST_UNDO_WINDOW)
            .then(|| LastUndo {
                op_id: e.snapshot.op_id,
                kind: e.snapshot.kind,
                expires: e.at + LAST_UNDO_WINDOW,
            })
    }

    /// [`Self::last_undo_entry`] 的操作識別。
    pub(super) fn last_undo(&self, now: Instant) -> Option<u64> {
        self.last_undo_entry(now).map(|e| e.op_id)
    }

    /// 管理中心「堆疊」清單的版本：`key` 為清單內容的摘要，與上次不同時版本前進（`K4`）。
    pub(super) fn view_revision(&mut self, key: u64) -> u64 {
        if self.view_key != Some(key) {
            if self.view_key.is_some() {
                self.view_revision += 1;
            }
            self.view_key = Some(key);
        }
        self.view_revision
    }

    /// 記下附上第一次說明的疊放操作。
    pub(super) const fn set_tip_op(&mut self, op_id: Option<u64>) {
        self.tip_op = op_id;
    }

    /// 取走附上第一次說明的疊放操作。
    pub(super) const fn take_tip_op(&mut self) -> Option<u64> {
        self.tip_op.take()
    }

    /// 頁碼左右需要重算嗎：`key` 為目前桌面狀態的摘要，與上次相同時不重算。
    pub(super) fn dot_sides_due(&mut self, key: u64) -> bool {
        let due = self.dot_sides_key != Some(key);
        self.dot_sides_key = Some(key);
        due
    }
}

/// 管理中心的變更涉及的堆疊在清單中的位置（說明顯示在它旁邊；找不到時是第一個）。
pub(super) fn stack_position_of(stacks: &[SmartStackGroup], members: &[String]) -> usize {
    stacks
        .iter()
        .position(|g| g.widget_ids.iter().any(|k| members.contains(k)))
        .unwrap_or(0)
}

/// 依序替每個項目找位置（找到的位置隨即視為佔用）；全部都找得到才回傳 `true`（純函式，
/// 復原前的空位檢查用：`place` 傳入目前已佔用的矩形，回傳找到的位置）。
pub(super) fn all_fit<T>(
    items: &[T],
    mut occupied: Vec<RectI32>,
    place: impl Fn(&T, &[RectI32]) -> Option<RectI32>,
) -> bool {
    for item in items {
        match place(item, &occupied) {
            Some(rect) => occupied.push(rect),
            None => return false,
        }
    }
    true
}

/// 提示能不能顯示的條件（[`should_show_notice`]）。管理中心發起的操作在這之前就已略過
/// （管理中心以群組內的橫幅回饋）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct NoticeGate {
    /// 有可依附的卡片位置
    pub has_anchor: bool,
    /// Peek 模式中
    pub peeking: bool,
    /// 隱藏全部、全螢幕、管理中心在前景或其他程式蓋住卡片
    pub blocked: bool,
}

/// 是否顯示桌面提示（純函式）。
pub(super) const fn should_show_notice(gate: NoticeGate) -> bool {
    gate.has_anchor && !gate.peeking && !gate.blocked
}

/// 第一次的說明是否記為「已顯示」：真的顯示了才記（被擋下或顯示失敗時下次再出現）。
pub(super) const fn record_tip(tip_wanted: bool, shown: bool) -> bool {
    tip_wanted && shown
}

/// 桌面是否靜止：每張卡片的 (滑移中, 拖移中, 換成員轉場中, 有待處理的換成員要求) 都是 `false`。
pub(super) fn motion_settled(states: impl IntoIterator<Item = (bool, bool, bool, bool)>) -> bool {
    states
        .into_iter()
        .all(|(glide, drag, transition, request)| !(glide || drag || transition || request))
}

/// 復原或移除後重新掛載是否完整：應顯示（`should_show`）的成員都已在桌面上（`mounted`）。
pub(super) fn remount_complete(
    members: &[String],
    should_show: &impl Fn(&str) -> bool,
    mounted: &impl Fn(&str) -> bool,
) -> bool {
    members.iter().all(|k| !should_show(k) || mounted(k))
}

/// Ctrl+Z（卡片或提示有鍵盤焦點時，`FP-91`）要復原哪一個操作（純函式）：提示正顯示可復原的操作
/// （`toast_op`）時復原它；否則復原 60 秒內、之後沒有變更的上一個操作（`last`，見
/// [`StackOps::last_undo`]）；都沒有、或版面鎖定（`allowed == false`）時不做事（不攔截、不提示）。
pub(super) const fn route_undo_key(
    pressed: bool,
    allowed: bool,
    toast_op: Option<u64>,
    last: Option<u64>,
) -> Option<u64> {
    if !pressed || !allowed {
        return None;
    }
    match toast_op {
        Some(op) => Some(op),
        None => last,
    }
}

/// 提示依附的卡片是否「不見了」：視窗已關閉、正在拖移，或已確定的位置與提示顯示時不同。
/// 換成員不算（視窗與位置不變）。`cards` 為 `(視窗, 已確定的位置, 拖移中)`。
pub(super) fn anchor_lost(
    window: Win32Hwnd,
    rect: RectI32,
    mut cards: impl Iterator<Item = (Win32Hwnd, RectI32, bool)>,
) -> bool {
    cards
        .find(|(w, _, _)| *w == window)
        .is_none_or(|(_, now, dragging)| dragging || now != rect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smart_stack::{StackOp, snapshot_before};

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|k| (*k).to_string()).collect()
    }

    fn group(members: &[&str]) -> SmartStackGroup {
        SmartStackGroup {
            stack_id: "stack-1".to_string(),
            widget_ids: keys(members),
            active_index: 0,
            auto_rotate: false,
        }
    }

    fn anchor() -> NoticeAnchor {
        NoticeAnchor {
            rect: RectI32::new(0, 0, 100, 100),
            device: String::new(),
            window: None,
        }
    }

    /// 記下一個完成的操作，回傳它的 `op_id`。
    fn done(ops: &mut StackOps, stacks: &[SmartStackGroup], manager: Option<usize>) -> u64 {
        let snap = snapshot_before(
            &StackOp::Dissolve(stacks[0].widget_ids[0].clone()),
            stacks,
            &[],
            &|_| None,
        );
        ops.notify(StackNotice::Done {
            snapshot: snap,
            anchor: anchor(),
            name: None,
            manager_position: manager,
            takeover_failed: false,
        });
        match ops.take_notices().pop() {
            Some(StackNotice::Done { snapshot, .. }) => snapshot.op_id,
            _ => 0,
        }
    }

    fn no_slot(_: &str) -> Option<((i32, i32, i32, i32), u8)> {
        None
    }

    #[test]
    fn queued_ops_wait_for_the_desktop_to_settle_and_keep_their_order() {
        let mut ops = StackOps::default();
        ops.push(QueuedStackOp::Unstack("a".into()));
        ops.push(QueuedStackOp::Dissolve("b".into()));
        assert_eq!(ops.next_ready(false), None, "轉場中不取出");
        assert!(ops.has_pending(), "也不會被丟掉");
        assert_eq!(
            ops.next_ready(true),
            Some(QueuedStackOp::Unstack("a".into()))
        );
        assert_eq!(
            ops.next_ready(true),
            Some(QueuedStackOp::Dissolve("b".into()))
        );
        assert_eq!(ops.next_ready(true), None);
    }

    #[test]
    fn any_moving_card_keeps_the_desktop_unsettled() {
        assert!(motion_settled([(false, false, false, false); 3]));
        assert!(motion_settled(std::iter::empty()));
        for moving in [
            (true, false, false, false),
            (false, true, false, false),
            (false, false, true, false),
            (false, false, false, true),
        ] {
            assert!(!motion_settled([(false, false, false, false), moving]));
        }
    }

    #[test]
    fn undo_is_refused_after_an_instance_key_was_reused() {
        let mut ops = StackOps::default();
        let stacks = vec![group(&["w", "w#2"])];
        let id = done(&mut ops, &stacks, None);
        // 操作後：w#2 已移除
        let mut enabled = keys(&["w", "x"]);
        let scope =
            |enabled: &[String]| scope_fingerprint(&keys(&["w", "w#2"]), enabled, &[], &no_slot);
        assert!(!ops.observe_scope(scope(&enabled), Instant::now()));
        // 其他小工具的變化不影響（`K8`）
        enabled.push("y".into());
        assert!(!ops.observe_scope(scope(&enabled), Instant::now()));
        // 6 秒內又「再放一個」：序號 2 被重用（佇列以外的變更）
        enabled.push("w#2".into());
        assert!(ops.observe_scope(scope(&enabled), Instant::now()));
        assert_eq!(ops.take_undo(id, Instant::now()), Err(UndoRefused::Stale));
    }

    #[test]
    fn moved_or_resized_members_make_the_undo_stale() {
        let mut ops = StackOps::default();
        let stacks = vec![group(&["a", "b"])];
        let _ = done(&mut ops, &stacks, None);
        let members = keys(&["a", "b"]);
        let at = |x: i32, size: u8| move |k: &str| (k == "a").then_some(((x, 0, 100, 100), size));
        let now = Instant::now();
        assert!(!ops.observe_scope(scope_fingerprint(&members, &[], &[], &at(0, 1)), now));
        assert!(!ops.observe_scope(scope_fingerprint(&members, &[], &[], &at(0, 1)), now));
        assert!(
            ops.observe_scope(scope_fingerprint(&members, &[], &[], &at(0, 2)), now),
            "改尺寸"
        );
        let mut ops = StackOps::default();
        let _ = done(&mut ops, &stacks, None);
        assert!(!ops.observe_scope(scope_fingerprint(&members, &[], &[], &at(0, 1)), now));
        assert!(
            ops.observe_scope(scope_fingerprint(&members, &[], &[], &at(40, 1)), now),
            "移動"
        );
        assert!(ops.manager_undo(now).is_none());
    }

    #[test]
    fn the_last_undo_is_offered_for_sixty_seconds_until_something_changes() {
        // `FP-95`：右鍵選單的「復原上一個堆疊操作」
        let mut ops = StackOps::default();
        let now = Instant::now();
        assert_eq!(ops.last_undo(now), None);
        let stacks = vec![group(&["a", "b"])];
        let id = done(&mut ops, &stacks, None);
        assert_eq!(ops.last_undo(now), Some(id));
        assert_eq!(ops.last_undo(now + LAST_UNDO_WINDOW), Some(id));
        assert_eq!(
            ops.last_undo(now + LAST_UNDO_WINDOW + Duration::from_secs(1)),
            None,
            "超過 60 秒"
        );
        // 之後有不相關的失敗：仍可復原；涉及成員的失敗：失效
        ops.fail_touching(&keys(&["z"]));
        assert_eq!(ops.last_undo(now), Some(id));
        ops.fail_touching(&keys(&["a"]));
        assert_eq!(ops.last_undo(now), None);
        // 復原過一次就不再提供
        let id = done(&mut ops, &stacks, None);
        assert!(ops.take_undo(id, Instant::now()).is_ok());
        ops.mark_undo_ran();
        assert_eq!(ops.last_undo(Instant::now()), None);
    }

    #[test]
    fn ctrl_z_prefers_the_visible_toast_then_the_last_operation() {
        // `FP-91`
        assert_eq!(
            route_undo_key(false, true, Some(3), Some(3)),
            None,
            "沒有按"
        );
        assert_eq!(route_undo_key(true, true, Some(3), Some(3)), Some(3));
        // 提示上的操作已不是最後一個：仍交給它（宿主以 `take_undo` 拒絕並說明「無法復原」）
        assert_eq!(route_undo_key(true, true, Some(2), Some(3)), Some(2));
        // 提示已消失、60 秒內：復原上一個操作
        assert_eq!(route_undo_key(true, true, None, Some(3)), Some(3));
        // 都沒有：不做事
        assert_eq!(route_undo_key(true, true, None, None), None);
        // 版面鎖定：不做事
        assert_eq!(route_undo_key(true, false, Some(3), Some(3)), None);
    }

    #[test]
    fn a_second_undo_of_the_same_operation_is_not_queued_twice() {
        // `C1`：連按兩次 Ctrl+Z、或「復原」與 Ctrl+Z 同一輪
        let mut ops = StackOps::default();
        ops.push(QueuedStackOp::Undo(4));
        ops.push(QueuedStackOp::Undo(4));
        ops.push(QueuedStackOp::Unstack("a".into()));
        ops.push(QueuedStackOp::Unstack("a".into()));
        assert_eq!(ops.next_ready(true), Some(QueuedStackOp::Undo(4)));
        assert_eq!(
            ops.next_ready(true),
            Some(QueuedStackOp::Unstack("a".into()))
        );
        assert_eq!(
            ops.next_ready(true),
            Some(QueuedStackOp::Unstack("a".into())),
            "其他操作照常排入"
        );
        assert_eq!(ops.next_ready(true), None);
        // 已執行過之後再排入：照常（由 `take_undo` 判斷）
        ops.push(QueuedStackOp::Undo(4));
        assert!(ops.has_pending());
    }

    #[test]
    fn the_menu_offers_undo_by_kind_only_on_involved_cards() {
        use crate::smart_stack::StackOpKind;
        let mut ops = StackOps::default();
        let now = Instant::now();
        assert_eq!(menu_undo_label(ops.last_undo_entry(now), true, true), None);
        let stacks = vec![group(&["a", "b"])];
        let id = done(&mut ops, &stacks, None);
        let last = ops.last_undo_entry(now);
        assert_eq!(
            last.map(|e| (e.op_id, e.kind)),
            Some((id, StackOpKind::Dissolved))
        );
        assert!(last.is_some_and(|e| e.expires >= now + LAST_UNDO_WINDOW));
        assert_eq!(ops.last_undo_entry(now + LAST_UNDO_WINDOW * 2), None);
        assert_eq!(menu_undo_label(last, false, true), Some("復原解散堆疊"));
        assert_eq!(menu_undo_label(last, true, false), Some("復原解散堆疊"));
        assert_eq!(menu_undo_label(last, false, false), None, "無關的單獨卡片");
        assert_eq!(undo_label(StackOpKind::Stacked), "復原疊放");
        assert_eq!(undo_label(StackOpKind::Joined), "復原疊放");
        assert_eq!(undo_label(StackOpKind::Unstacked), "復原移出堆疊");
        assert_eq!(undo_label(StackOpKind::Removed), "復原移除");
        assert_eq!(undo_label(StackOpKind::Rearranged), "復原重新排列");
    }

    #[test]
    fn a_later_operation_invalidates_the_earlier_undo() {
        // `K2`：佇列中的 Undo(A) 在 B 完成後才執行
        let mut ops = StackOps::default();
        let stacks = vec![group(&["a", "b"])];
        let a = done(&mut ops, &stacks, None);
        let b = done(&mut ops, &stacks, None);
        assert_ne!(a, b);
        assert_eq!(ops.take_undo(a, Instant::now()), Err(UndoRefused::Stale));
        assert!(
            ops.take_undo(b, Instant::now()).is_ok(),
            "舊提示的復原被拒絕不影響最後一個操作"
        );
    }

    #[test]
    fn an_undo_runs_once_and_moves_the_generation() {
        let mut ops = StackOps::default();
        let stacks = vec![group(&["a", "b"])];
        let id = done(&mut ops, &stacks, None);
        assert!(ops.take_undo(id, Instant::now()).is_ok());
        let before = ops.generation();
        ops.mark_undo_ran();
        assert!(ops.generation() > before);
        assert!(ops.take_undo_ran());
        assert!(ops.take_undo(id, Instant::now()).is_err(), "只能用一次");
    }

    #[test]
    fn a_rejected_manager_dissolve_does_not_reuse_an_older_undo() {
        // `K1`：較早的操作仍在 60 秒內，管理中心的解散被拒絕（成員已改變）
        let mut ops = StackOps::default();
        let stacks = vec![group(&["a", "b"])];
        let older = done(&mut ops, &stacks, None);
        let edit = ManagerStackEdit::Dissolve {
            members: keys(&["b", "a"]),
        };
        assert_eq!(validate_edit(&stacks, &edit), Err(EditRejected::Stale));
        if let ManagerStackEdit::Dissolve { members } = &edit {
            ops.fail_touching(members);
        }
        assert_eq!(ops.manager_undo(Instant::now()), None, "管理中心不顯示復原");
        assert!(ops.take_undo(older, Instant::now()).is_err());
    }

    #[test]
    fn a_dissolve_without_room_does_not_offer_an_undo() {
        // `K1`：解散因為沒有空位而沒有做（NoRoom）
        let mut ops = StackOps::default();
        let stacks = vec![group(&["a", "b"])];
        let older = done(&mut ops, &stacks, None);
        ops.fail_touching(&keys(&["a", "b"]));
        ops.notify(StackNotice::NoRoom {
            dissolve: true,
            anchor: anchor(),
        });
        assert_eq!(ops.manager_undo(Instant::now()), None);
        assert!(ops.take_undo(older, Instant::now()).is_err());
    }

    #[test]
    fn an_unrelated_rejection_keeps_the_undo() {
        // `X5`：無效、沒有改變的變更（或其他堆疊的失敗）不讓復原失效
        let mut ops = StackOps::default();
        let stacks = vec![group(&["a", "b"])];
        let id = done(&mut ops, &stacks, None);
        ops.fail_touching(&keys(&["x", "y"]));
        assert!(ops.take_undo(id, Instant::now()).is_ok());
    }

    #[test]
    fn rejections_resync_the_manager_and_explain_why() {
        // `X1`／`X2`
        let mut ops = StackOps::default();
        let first = ops.view_revision(10);
        ops.force_view_refresh();
        assert_ne!(ops.view_revision(10), first, "內容沒變也要重送一次");
        let before = ops.view_revision(10);
        ops.notify_manager(ManagerStackNoticeKind::DissolveNoRoom, 1);
        assert_ne!(ops.view_revision(10), before);
        let notice = ops.take_manager_notice(Instant::now());
        assert_eq!(
            notice.map(|n| (n.kind, n.position)),
            Some((ManagerStackNoticeKind::DissolveNoRoom, 1))
        );
        ops.notify_manager(ManagerStackNoticeKind::Stale, 0);
        assert_ne!(
            ops.take_manager_notice(Instant::now()).map(|n| n.id),
            notice.map(|n| n.id),
            "每則有自己的識別"
        );
    }

    #[test]
    fn undo_is_refused_up_front_when_any_member_has_no_room() {
        // `F3`：一格寬的桌面（x = 0..3）；每個成員找第一個沒被佔用的格子
        let place = |_: &u8, occupied: &[RectI32]| {
            (0..3)
                .map(|x| RectI32::new(x, 0, 1, 1))
                .find(|r| !occupied.contains(r))
        };
        assert!(all_fit(&[1, 2], vec![RectI32::new(0, 0, 1, 1)], place));
        // 第三個成員沒有位置：整個拒絕（找到的位置隨即視為佔用，不會重複使用同一格）
        assert!(!all_fit(&[1, 2, 3], vec![RectI32::new(0, 0, 1, 1)], place));
        assert!(all_fit(&[] as &[u8], Vec::new(), place));
    }

    #[test]
    fn manager_notices_point_at_the_stack_they_are_about() {
        // `Y4`
        let stacks = vec![group(&["a", "b"]), group(&["c", "d"])];
        assert_eq!(stack_position_of(&stacks, &keys(&["d"])), 1);
        assert_eq!(stack_position_of(&stacks, &keys(&["a", "x"])), 0);
        assert_eq!(
            stack_position_of(&stacks, &keys(&["x"])),
            0,
            "找不到時第一個"
        );
    }

    #[test]
    fn manager_notices_are_not_replayed_when_the_panel_reopens() {
        // `Y2`：送達一次後清掉；重新開啟管理中心（看過的版本歸零）時不再出現
        let mut ops = StackOps::default();
        let t0 = Instant::now();
        ops.notify_manager_at(ManagerStackNoticeKind::Stale, 0, t0);
        assert!(ops.take_manager_notice(t0).is_some(), "第一次送達");
        assert_eq!(ops.take_manager_notice(t0), None, "重新開啟時不重播");
        // 沒有被拿走的說明過期後作廢
        ops.notify_manager_at(ManagerStackNoticeKind::UndoNoRoom, 0, t0);
        assert_eq!(ops.take_manager_notice(t0 + MANAGER_NOTICE_TTL), None);
    }

    #[test]
    fn unrelated_widgets_before_the_members_do_not_change_the_scope() {
        // `X3`：前面加入其他小工具只改變全域位置，不改變同套件實例的順序
        let members = keys(&["w", "w#2"]);
        let before = scope_fingerprint(&members, &keys(&["w", "x"]), &[], &no_slot);
        let after = scope_fingerprint(&members, &keys(&["y", "w", "x"]), &[], &no_slot);
        assert_eq!(before, after);
        let reused = scope_fingerprint(&members, &keys(&["y", "w", "x", "w#2"]), &[], &no_slot);
        assert_ne!(before, reused);
    }

    #[test]
    fn a_successful_manager_dissolve_offers_its_own_undo() {
        let mut ops = StackOps::default();
        let stacks = vec![group(&["a", "b"])];
        let _ = done(&mut ops, &stacks, None);
        let id = done(&mut ops, &stacks, Some(2));
        assert_eq!(ops.manager_undo(Instant::now()), Some((id, 2)));
        assert!(ops.take_undo(id, Instant::now()).is_ok());
    }

    #[test]
    fn manager_edits_are_validated_against_the_desktop() {
        let mut stacks = vec![group(&["a", "b", "c"])];
        let members = keys(&["a", "b", "c"]);
        let edit = |e: ManagerStackEdit| validate_edit(&stacks, &e);
        assert_eq!(
            edit(ManagerStackEdit::Move {
                members: members.clone(),
                key: "c".into(),
                to: 0
            }),
            Ok(ValidEdit::Move {
                stack_id: "stack-1".into(),
                from: 2,
                to: 0
            })
        );
        assert_eq!(
            edit(ManagerStackEdit::Move {
                members: members.clone(),
                key: "c".into(),
                to: 3
            }),
            Err(EditRejected::Invalid)
        );
        assert_eq!(
            edit(ManagerStackEdit::ShowOnTop {
                members: members.clone(),
                key: "z".into()
            }),
            Err(EditRejected::Invalid)
        );
        assert_eq!(
            edit(ManagerStackEdit::SetAutoRotate {
                members: members.clone(),
                on: false
            }),
            Err(EditRejected::Invalid),
            "沒有改變"
        );
        assert_eq!(
            edit(ManagerStackEdit::Dissolve {
                members: members.clone()
            }),
            Ok(ValidEdit::Dissolve {
                position: 0,
                key: "a".into()
            })
        );
        assert_eq!(
            edit(ManagerStackEdit::Undo { op_id: 7 }),
            Ok(ValidEdit::Undo(7))
        );
        // 期間桌面上移出了 c：面板看到的成員已過時
        stacks[0].widget_ids.pop();
        assert_eq!(
            validate_edit(
                &stacks,
                &ManagerStackEdit::SetAutoRotate { members, on: true }
            ),
            Err(EditRejected::Stale)
        );
    }

    #[test]
    fn the_view_revision_moves_only_when_the_content_changes() {
        let mut ops = StackOps::default();
        let first = ops.view_revision(10);
        assert!(first > 0, "管理中心第一次查詢一定拿到內容");
        assert_eq!(ops.view_revision(10), first);
        assert_eq!(ops.view_revision(11), first + 1);
    }

    #[test]
    fn remount_is_complete_when_every_shown_member_is_mounted() {
        let members = keys(&["a", "b", "c"]);
        let shown = |k: &str| k != "c";
        assert!(remount_complete(&members, &shown, &|k: &str| k != "c"));
        assert!(!remount_complete(&members, &shown, &|k: &str| k == "a"));
    }

    #[test]
    fn switching_members_keeps_the_toast_anchor() {
        // `V1`：換成員時視窗與位置不變；拖移、移動或關閉才算不見
        let rect = RectI32::new(0, 0, 100, 100);
        let card = Win32Hwnd(std::ptr::without_provenance_mut(0x10));
        let other = Win32Hwnd(std::ptr::without_provenance_mut(0x20));
        assert!(!anchor_lost(
            card,
            rect,
            [(other, rect, false), (card, rect, false)].into_iter()
        ));
        assert!(anchor_lost(card, rect, [(card, rect, true)].into_iter()));
        assert!(anchor_lost(
            card,
            rect,
            [(card, RectI32::new(40, 0, 100, 100), false)].into_iter()
        ));
        assert!(anchor_lost(card, rect, [(other, rect, false)].into_iter()));
    }

    #[test]
    fn notices_are_shown_only_beside_a_visible_card() {
        let ok = NoticeGate {
            has_anchor: true,
            peeking: false,
            blocked: false,
        };
        assert!(should_show_notice(ok));
        assert!(
            !should_show_notice(NoticeGate {
                blocked: true,
                ..ok
            }),
            "被擋下"
        );
        assert!(
            !should_show_notice(NoticeGate {
                has_anchor: false,
                ..ok
            }),
            "沒有卡片"
        );
        assert!(
            !should_show_notice(NoticeGate {
                peeking: true,
                ..ok
            }),
            "Peek 中"
        );
        // 說明只在真的顯示時記錄
        assert!(record_tip(true, true));
        assert!(!record_tip(true, false));
        assert!(!record_tip(false, true));
    }

    #[test]
    fn dot_sides_are_recomputed_only_when_the_desktop_changed() {
        let mut ops = StackOps::default();
        assert!(ops.dot_sides_due(1));
        assert!(!ops.dot_sides_due(1));
        assert!(ops.dot_sides_due(2));
    }
}
