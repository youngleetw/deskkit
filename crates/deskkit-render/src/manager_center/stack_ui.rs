//! 管理中心「外觀與螢幕」的「堆疊」群組（`FP-70`）：列出桌面上的每個 Smart Stack 與其成員，
//! 可調整順序、指定目前顯示哪一個、切換自動輪替與解散堆疊。變更與其他設定一樣即時套用到桌面
//! （經 [`super::ManagerHostEvent::LiveChange`]，宿主排入與右鍵選單相同的堆疊操作佇列）。
//!
//! 每個變更都帶著**面板當時看到的成員清單**：宿主只在桌面上的堆疊成員與它完全相同時才套用
//! （期間桌面上移出、解散或堆疊 ID 被重用時拒絕，並把最新的清單推回面板，見
//! [`super::ManagerHostEvent::QueryStacks`]；清單有版本號，沒變時宿主不複製內容）。
//!
//! 解散後，宿主**確認解散成功**才回報可復原的操作（`op_id`）：卡片原位換成 40 DIP 的
//! 「已解散堆疊 · 復原」，6 秒後高度收合並淡出（200 ms）。「復原」帶著 `op_id`，宿主只復原那一個操作。

#![allow(unsafe_code)] // Direct2D 繪圖邊界

use std::time::{Duration, Instant};

use deskkit_common::ui_copy;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_ELLIPSE, D2D1_ROUNDED_RECT};
use windows_numerics::Vector2;

use super::{
    ButtonKind, CARD_PAD, CollapsibleGroup, GROUP_GAP, HitId, HitZone, ManagerUiState, PageCtx,
    ROW_H, ROW_H_CAPTION, draw_icon_badge, draw_ui_text, instances, measure_ui_text, solid,
};
use crate::RenderError;

/// 「已解散堆疊 · 復原」停留的時間。
pub(super) const UNDO_BANNER_LIFETIME: Duration = Duration::from_secs(6);
/// 到期後收合並淡出的時間。
pub(super) const UNDO_BANNER_COLLAPSE: Duration = Duration::from_millis(200);
/// 標題列高度 (DIP)。
const HEADER_H: f32 = 48.0;
/// 「順序」小標列高度 (DIP)。
const ORDER_CAPTION_H: f32 = 24.0;
/// 成員圖示 (DIP)。
const ICON: f32 = 20.0;
/// 標題列疊在一起的圖示彼此的位移 (DIP；放不下時縮小，見 [`fan_step`])。
const ICON_OVERLAP_STEP: f32 = 14.0;
/// 後面的圖示縮小與淡化（前面的那個才是目前顯示的成員）。
const BACK_ICON_SCALE: f32 = 0.9;
/// 後面的圖示的不透明度（以卡片底色覆蓋模擬，不需要圖層）。
const BACK_ICON_OPACITY: f32 = 0.85;
/// 前面的圖示外圍的卡片底色細環 (DIP)：與後面的圖示分開。
const ICON_RING: f32 = 1.5;
/// 成員列的控制項高度 (DIP)：上移／下移圖示按鈕（正方形）與「設為目前顯示」等高、上下緣對齊。
const MEMBER_CONTROL_H: f32 = 28.0;
/// 上移／下移的圖示按鈕 (DIP)。
const CHEVRON_BTN: f32 = MEMBER_CONTROL_H;
/// 兩個圖示按鈕之間的間距 (DIP)。
const CHEVRON_GAP: f32 = 6.0;
/// 文字按鈕與最近的可見控制項的間距 (DIP)。
const CONTROL_GAP: f32 = 8.0;
/// 目前顯示的成員前的圓點直徑 (DIP)。
const CURRENT_DOT: f32 = 6.0;
/// 圓點欄寬（圓點＋與圖示的間距；所有成員列都保留，名稱對齊）。
const DOT_SLOT: f32 = 14.0;
/// 圖示與名稱的間距 (DIP)。
const ICON_GAP: f32 = 10.0;
/// 名稱（成員列與標題列）相對卡片內距的起點：圓點欄＋圖示＋間距。
const NAME_LEFT: f32 = DOT_SLOT + ICON + ICON_GAP;
/// 橫幅高度 (DIP)。
const BANNER_H: f32 = 40.0;

/// 堆疊中的一個成員（管理中心顯示用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerStackMember {
    /// 實例鍵
    pub key: String,
    /// 顯示名稱（同一小工具的第二個以後帶編號）
    pub name: String,
    /// 目前可以顯示（安全模式暫停中、載入失敗的為 `false`）
    pub available: bool,
    /// 無法顯示時宿主知道的原因（「載入失敗」等；`None` 時只說「目前無法顯示」）
    pub reason: Option<&'static str>,
}

/// 一個 Smart Stack（管理中心顯示用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerStackView {
    /// 堆疊 ID（只供顯示與除錯；變更以成員清單比對）
    pub stack_id: String,
    /// 成員（依堆疊順序）
    pub members: Vec<ManagerStackMember>,
    /// 目前顯示的成員索引
    pub active: usize,
    /// 自動輪替
    pub auto_rotate: bool,
}

impl ManagerStackView {
    /// 成員實例鍵（依順序）。
    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        self.members.iter().map(|m| m.key.clone()).collect()
    }
}

/// 管理中心對堆疊的變更。`members` 為面板操作當下看到的成員順序；宿主找不到成員完全相同的
/// 堆疊時拒絕這個變更。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerStackEdit {
    /// 調整成員順序：`key` 移到第 `to` 個
    Move {
        /// 面板看到的成員順序
        members: Vec<String>,
        /// 要移動的成員
        key: String,
        /// 新位置
        to: usize,
    },
    /// 指定目前顯示哪一個
    ShowOnTop {
        /// 面板看到的成員順序
        members: Vec<String>,
        /// 成員實例鍵
        key: String,
    },
    /// 切換自動輪替
    SetAutoRotate {
        /// 面板看到的成員順序
        members: Vec<String>,
        /// 開啟
        on: bool,
    },
    /// 解散堆疊（與右鍵「解散堆疊」相同，可一步復原）
    Dissolve {
        /// 面板看到的成員順序
        members: Vec<String>,
    },
    /// 「已解散堆疊 · 復原」：復原指定的操作（宿主確認它是最後一個、而且之後沒有其他變更）
    Undo {
        /// 宿主回報的操作識別
        op_id: u64,
    },
}

/// 宿主確認、可在管理中心復原的解散。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerStackUndo {
    /// 操作識別（「復原」原樣送回）
    pub op_id: u64,
    /// 被解散的堆疊原本在清單中的位置（「已解散「…」等 N 個 · 復原」就畫在這裡）
    pub position: usize,
    /// 解散前顯示中的小工具名稱
    pub name: String,
    /// 成員數
    pub count: usize,
}

impl ManagerStackUndo {
    /// 被解散的堆疊原位的說明（`Z5`）。
    #[must_use]
    pub fn message(&self) -> String {
        ui_copy::with_name(ui_copy::MANAGER_STACK_DISSOLVED, &self.name)
            .replace("{count}", &self.count.to_string())
    }
}

/// 管理中心發起的堆疊操作沒有完成的原因（`X2`：管理中心在前景時桌面上不顯示提示，改在群組內說明）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerStackNoticeKind {
    /// 解散時桌面上沒有空位
    DissolveNoRoom,
    /// 復原時桌面上沒有空位（部分成員沒有回到桌面）
    UndoNoRoom,
    /// 桌面上的堆疊已改變（清單已更新）或已不能復原
    Stale,
}

/// 宿主回報的一則說明。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagerStackNotice {
    /// 識別（同一則只顯示一次）
    pub id: u64,
    /// 顯示在清單中的位置
    pub position: usize,
    /// 原因
    pub kind: ManagerStackNoticeKind,
}

impl ManagerStackNoticeKind {
    /// 說明文字。
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::DissolveNoRoom => ui_copy::MANAGER_STACK_NOTICE_NO_ROOM,
            Self::UndoNoRoom => ui_copy::TOAST_UNDO_NO_ROOM,
            Self::Stale => ui_copy::MANAGER_STACK_NOTICE_STALE,
        }
    }
}

/// 宿主回報的最新「堆疊」清單（版本與管理中心看過的不同時才有）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerStacksUpdate {
    /// 清單版本（下次查詢時送回；沒變時宿主不回報）
    pub revision: u64,
    /// 桌面上的堆疊
    pub stacks: Vec<ManagerStackView>,
    /// 由管理中心解散、仍可復原的操作
    pub undo: Option<ManagerStackUndo>,
    /// 管理中心發起、沒有完成的操作的說明
    pub notice: Option<ManagerStackNotice>,
}

/// 管理中心顯示中的群組內橫幅：「已解散「…」等 N 個 · 復原」或一則說明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StackUndoBanner {
    /// 可復原的操作（「已解散「…」等 N 個 · 復原」）
    pub undo: Option<u64>,
    /// 可復原時的說明文字
    pub undo_message: String,
    /// 說明（沒有「復原」按鈕）
    pub notice: Option<ManagerStackNoticeKind>,
    /// 在清單中的位置（每次清單更新時夾在清單長度內）
    pub position: usize,
    /// 出現的時間
    pub shown_at: Instant,
    /// 開始收合的時間（到期或宿主表示已不能復原）
    pub collapsing_from: Option<Instant>,
}

/// 已顯示過的橫幅（可復原的操作、說明各自的識別；同一個只顯示一次）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct BannerSeen {
    undo: Option<u64>,
    notice: Option<u64>,
}

impl BannerSeen {
    /// 管理中心開啟時已顯示的「已解散堆疊 · 復原」。
    pub(super) fn with_undo(undo: Option<&ManagerStackUndo>) -> Self {
        Self {
            undo: undo.map(|u| u.op_id),
            notice: None,
        }
    }
}

impl StackUndoBanner {
    /// 收合進度（0 = 完整、1 = 已收起）。
    pub(super) fn collapse(&self, now: Instant) -> f32 {
        self.collapsing_from.map_or(0.0, |from| {
            (now.saturating_duration_since(from).as_secs_f32() / UNDO_BANNER_COLLAPSE.as_secs_f32())
                .clamp(0.0, 1.0)
        })
    }

    /// 剛出現的「已解散堆疊 · 復原」（管理中心開啟時宿主帶入的也用它）。
    pub(super) fn for_undo(undo: &ManagerStackUndo, seen: &mut BannerSeen, now: Instant) -> Self {
        seen.undo = Some(undo.op_id);
        Self {
            undo: Some(undo.op_id),
            undo_message: undo.message(),
            notice: None,
            position: undo.position,
            shown_at: now,
            collapsing_from: None,
        }
    }
}

/// 套用宿主的最新清單到橫幅狀態（純函式）：新的可復原解散或說明出現時顯示（同一個只顯示一次），
/// 宿主表示已不能復原時開始收合；顯示 6 秒後開始收合，收合完成後移除。位置每次夾在清單長度內。
/// 回傳是否需要重畫。
pub(super) fn advance_banner(
    banner: &mut Option<StackUndoBanner>,
    seen: &mut BannerSeen,
    reported: Option<&ManagerStacksUpdate>,
    now: Instant,
) -> bool {
    let mut changed = false;
    if let Some(update) = reported {
        if let Some(b) = banner.as_mut() {
            b.position = b.position.min(update.stacks.len());
        }
        if let Some(u) = update.undo.as_ref().filter(|u| seen.undo != Some(u.op_id)) {
            let mut b = StackUndoBanner::for_undo(u, seen, now);
            b.position = b.position.min(update.stacks.len());
            *banner = Some(b);
            changed = true;
        } else if let Some(n) = update.notice.filter(|n| seen.notice != Some(n.id)) {
            seen.notice = Some(n.id);
            *banner = Some(StackUndoBanner {
                undo: None,
                undo_message: String::new(),
                notice: Some(n.kind),
                position: n.position.min(update.stacks.len()),
                shown_at: now,
                collapsing_from: None,
            });
            changed = true;
        } else if let Some(b) = banner.as_mut() {
            if update.undo.is_none() && b.undo.is_some() && b.collapsing_from.is_none() {
                b.collapsing_from = Some(now);
                changed = true;
            }
        }
    }
    if let Some(b) = banner.as_mut() {
        if b.collapsing_from.is_none()
            && now.saturating_duration_since(b.shown_at) >= UNDO_BANNER_LIFETIME
        {
            b.collapsing_from = Some(now);
        }
        if b.collapsing_from.is_some() {
            changed = true;
            if b.collapse(now) >= 1.0 {
                *banner = None;
            }
        }
    }
    changed
}

/// 把變更套用到管理中心自己的清單（宿主在桌面靜止後才套用；畫面先反映使用者的操作）。
/// 回傳要送給宿主的變更（無效或沒有改變時 `None`）。
pub(super) fn apply_local(
    stacks: &mut [ManagerStackView],
    hit: &HitId,
) -> Option<ManagerStackEdit> {
    match *hit {
        HitId::StackMoveUp(s, m) | HitId::StackMoveDown(s, m) => {
            let stack = stacks.get_mut(s)?;
            let to = if matches!(hit, HitId::StackMoveUp(..)) {
                m.checked_sub(1)?
            } else {
                m + 1
            };
            if m >= stack.members.len() || to >= stack.members.len() {
                return None;
            }
            let members = stack.keys();
            let active_key = stack.members.get(stack.active).map(|x| x.key.clone());
            let member = stack.members.remove(m);
            let key = member.key.clone();
            stack.members.insert(to, member);
            if let Some(active) = active_key {
                stack.active = stack
                    .members
                    .iter()
                    .position(|x| x.key == active)
                    .unwrap_or(0);
            }
            Some(ManagerStackEdit::Move { members, key, to })
        }
        HitId::StackShowOnTop(s, m) => {
            let stack = stacks.get_mut(s)?;
            let member = stack.members.get(m)?;
            if m == stack.active || !member.available {
                return None;
            }
            let key = member.key.clone();
            let members = stack.keys();
            stack.active = m;
            Some(ManagerStackEdit::ShowOnTop { members, key })
        }
        HitId::StackAutoRotate(s) => {
            let stack = stacks.get_mut(s)?;
            stack.auto_rotate = !stack.auto_rotate;
            Some(ManagerStackEdit::SetAutoRotate {
                members: stack.keys(),
                on: stack.auto_rotate,
            })
        }
        HitId::StackDissolve(s) => {
            // 卡片留著，等宿主確認解散成功後才換成「已解散堆疊 · 復原」（被拒絕時清單不變）
            let stack = stacks.get(s)?;
            Some(ManagerStackEdit::Dissolve {
                members: stack.keys(),
            })
        }
        _ => None,
    }
}

/// 堆疊標題（「天氣預報 · 共 3 個」）：以**順序中的第一個**成員稱呼這個堆疊，自動輪替時標題不變
/// （`G2`；目前顯示的成員由最前面的圖示與藍點標示）。
pub(super) fn stack_heading(stack: &ManagerStackView) -> String {
    let name = stack.members.first().map_or("", |m| m.name.as_str());
    ui_copy::with_name(ui_copy::MANAGER_STACK_HEADING, name)
        .replace("{count}", &stack.members.len().to_string())
}

/// 成員列右側的灰色標記（`G4`）：無法顯示時的原因（宿主知道時，`G5`），否則「目前無法顯示」；
/// 可以顯示時空字串（目前顯示的成員只以藍點標示）。
fn member_trailing_label(stack: &ManagerStackView, m: usize) -> &'static str {
    match stack.members.get(m) {
        Some(member) if !member.available => {
            member.reason.unwrap_or(ui_copy::MANAGER_STACK_UNAVAILABLE)
        }
        _ => "",
    }
}

/// 成員在 UI Automation 名稱中的狀態（「目前顯示」「目前無法顯示：載入失敗」；沒有時 `None`）。
pub(super) fn member_status(stack: &ManagerStackView, m: usize) -> Option<String> {
    let member = stack.members.get(m)?;
    if !member.available {
        return Some(member.reason.map_or_else(
            || ui_copy::MANAGER_STACK_UNAVAILABLE.to_string(),
            |r| format!("{}：{r}", ui_copy::MANAGER_STACK_UNAVAILABLE),
        ));
    }
    (m == stack.active).then(|| ui_copy::MANAGER_STACK_ON_TOP.to_string())
}

/// 一個堆疊卡片的高度：標題列、「順序」小標、每個成員一列（一律 40 DIP，`G4`）、自動輪替一列。
fn stack_card_height(stack: &ManagerStackView) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let members = ROW_H * stack.members.len() as f32;
    HEADER_H + ORDER_CAPTION_H + members + ROW_H
}

/// 繪製「堆疊」群組，回傳群組底端（含群組間距）的 Y 座標。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D 繪製階段。
pub(super) unsafe fn paint_stacks_group(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
) -> Result<f32, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let mut y = page.collapsible_header(
            ui_copy::MANAGER_STACKS_TITLE,
            CollapsibleGroup::Stacks,
            y,
            ui,
        )?;
        if ui.collapsed.collapsed(CollapsibleGroup::Stacks) {
            return Ok(y + GROUP_GAP);
        }
        let banner = ui.stack_banner.clone();
        let now = Instant::now();
        if ui.stacks.is_empty() && banner.is_none() {
            page.card(y, ROW_H_CAPTION)?;
            page.row_label(
                y,
                ROW_H_CAPTION,
                page.x1 - CARD_PAD,
                ui_copy::MANAGER_STACKS_TITLE,
                ui_copy::MANAGER_STACKS_EMPTY,
                page.colors.text_secondary,
            )?;
            return Ok(y + ROW_H_CAPTION + GROUP_GAP);
        }
        let stacks = ui.stacks.clone();
        // 被解散的堆疊原位顯示「已解散堆疊 · 復原」（位置超出清單時畫在最後）
        let banner_at = banner.as_ref().map(|b| b.position.min(stacks.len()));
        for s in 0..=stacks.len() {
            if banner_at == Some(s) {
                if let Some(b) = banner.as_ref() {
                    let collapse = b.collapse(now);
                    y = paint_undo_banner(page, ui, y, (b.notice, &b.undo_message, collapse))?;
                }
            }
            let Some(stack) = stacks.get(s) else {
                break;
            };
            y = paint_stack_card(page, ui, s, stack, y)? + 12.0;
        }
        Ok(y - 12.0 + GROUP_GAP)
    }
}

/// 一個堆疊卡片，回傳卡片底端的 Y 座標。
unsafe fn paint_stack_card(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    s: usize,
    stack: &ManagerStackView,
    y: f32,
) -> Result<f32, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.card(y, stack_card_height(stack))?;
        let mut y = paint_stack_header(page, ui, s, stack, y)?;
        page.divider(y)?;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            ui_copy::MANAGER_STACK_ORDER,
            13.0,
            400,
            D2D_RECT_F {
                left: page.x0 + CARD_PAD,
                top: y + 6.0,
                right: page.x1 - CARD_PAD,
                bottom: y + ORDER_CAPTION_H,
            },
            page.colors.text_secondary,
            0,
        )?;
        y += ORDER_CAPTION_H;
        for m in 0..stack.members.len() {
            if m > 0 {
                page.divider(y)?;
            }
            y = paint_member_row(page, ui, s, stack, m, y)?;
        }
        page.divider(y)?;
        let anim = if stack.auto_rotate { 1.0 } else { 0.0 };
        let h = page.toggle_row(
            y,
            ui_copy::LABEL_AUTO_ROTATE_STACK,
            "",
            page.colors.text_secondary,
            anim,
        )?;
        ui.hits.push(HitZone {
            id: HitId::StackAutoRotate(s),
            rect: row_rect(page, y, h),
        });
        Ok(y + h)
    }
}

/// 「已解散堆疊 · 復原」（被解散的卡片原位、40 DIP）或一則說明（沒有按鈕）；`collapse` > 0 時高度
/// 收合並淡出、不接受點擊。回傳下一張卡片的 Y 座標（含間距，收合時一併縮小）。
unsafe fn paint_undo_banner(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
    (notice, undo_message, collapse): (Option<ManagerStackNoticeKind>, &str, f32),
) -> Result<f32, RenderError> {
    let keep = 1.0 - collapse;
    let h = BANNER_H * keep;
    if h < 0.5 {
        return Ok(y);
    }
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let banner = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: page.x0,
                top: y,
                right: page.x1,
                bottom: y + h,
            },
            radiusX: 10.0_f32.min(h * 0.5),
            radiusY: 10.0_f32.min(h * 0.5),
        };
        let fade = |c: deskkit_common::ColorRgba| deskkit_common::ColorRgba { a: c.a * keep, ..c };
        page.ctx.FillRoundedRectangle(
            &raw const banner,
            &solid(page.ctx, fade(page.colors.control_bg))?,
        );
        page.ctx.DrawRoundedRectangle(
            &raw const banner,
            &solid(page.ctx, fade(page.colors.card_border))?,
            1.0,
            None,
        );
        if let (Some(kind), true) = (notice, collapse <= 0.0) {
            page.row_label(
                y,
                BANNER_H,
                page.x1 - CARD_PAD,
                kind.message(),
                "",
                page.colors.text_secondary,
            )?;
        } else if collapse <= 0.0 {
            // 「復原」是無框的系統藍文字按鈕（與桌面提示一致，`Z5`）
            let btn = page.text_button_right(
                page.x1 - CARD_PAD,
                (y, BANNER_H),
                ui_copy::TOAST_UNDO,
                // 字形右緣對齊內容邊緣，點擊範圍延伸到橫幅內距之內（`G1`）
                (ui.hovered == Some(HitId::StackUndo), CARD_PAD * 0.5),
            )?;
            ui.hits.push(HitZone {
                id: HitId::StackUndo,
                rect: btn,
            });
            page.row_label(
                y,
                BANNER_H,
                btn.left - 12.0,
                undo_message,
                "",
                page.colors.text_secondary,
            )?;
        }
    }
    Ok(y + h + 12.0 * keep)
}

/// 成員的圖示（與側邊欄相同）；找不到對應的小工具時不畫。
unsafe fn paint_member_icon(
    page: &PageCtx<'_>,
    ui: &ManagerUiState,
    key: &str,
    left: f32,
    top: f32,
    size: f32,
) -> Result<(), RenderError> {
    let package = deskkit_common::package_of(key);
    let Some(entry) = ui
        .widgets
        .iter()
        .find(|w| w.instance_key == key)
        .or_else(|| ui.widgets.iter().find(|w| w.manifest.widget.id == package))
    else {
        return Ok(());
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_icon_badge(
            page.ctx,
            page.gpu,
            page.stroke,
            instances::entry_icon(entry),
            D2D_RECT_F {
                left,
                top,
                right: left + size,
                bottom: top + size,
            },
            page.colors,
            false,
        )
    }
}

/// 標題列圖示扇形的位移：最左邊（後面、縮小）的圖示不超出卡片內距（`Z1`）。前面的圖示固定在
/// 成員列圖示那一欄（內距＋[`DOT_SLOT`]），`shown` 個圖示時最多往左錯開 `shown - 1` 次。
fn fan_step(shown: usize) -> f32 {
    if shown < 2 {
        return 0.0;
    }
    // 前面圖示中心到內距的距離，扣掉後面圖示的半寬
    let room = DOT_SLOT + ICON * 0.5 - ICON * BACK_ICON_SCALE * 0.5;
    #[allow(clippy::cast_precision_loss)]
    let fit = room / (shown - 1) as f32;
    ICON_OVERLAP_STEP.min(fit)
}

/// 成員列右側控制項的位置（`Z2`）：下移、上移兩個圖示按鈕固定靠右對齊（停用的不畫但保留位置，
/// 各列的欄位對齊）；回傳 `(下移, 上移, 文字按鈕的右緣)`，文字按鈕與最近的**可見**控制項相距
/// [`CONTROL_GAP`]。`mid` 為列的垂直中線。
fn member_controls(
    right: f32,
    mid: f32,
    (up, down): (bool, bool),
) -> (Option<D2D_RECT_F>, Option<D2D_RECT_F>, f32) {
    let slot = |r: f32| D2D_RECT_F {
        left: r - CHEVRON_BTN,
        top: mid - MEMBER_CONTROL_H * 0.5,
        right: r,
        bottom: mid + MEMBER_CONTROL_H * 0.5,
    };
    let down_rect = slot(right);
    let up_rect = slot(down_rect.left - CHEVRON_GAP);
    let leftmost = if up {
        up_rect.left
    } else if down {
        down_rect.left
    } else {
        right + CONTROL_GAP
    };
    (
        down.then_some(down_rect),
        up.then_some(up_rect),
        leftmost - CONTROL_GAP,
    )
}

/// 堆疊卡片的標題列：最多三個成員圖示疊在一起、「天氣預報 · 共 3 個」與「解散堆疊」。
unsafe fn paint_stack_header(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    s: usize,
    stack: &ManagerStackView,
    y: f32,
) -> Result<f32, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let left = page.x0 + CARD_PAD;
        let mid = y + HEADER_H * 0.5;
        // 目前顯示的成員在最前面，與成員列的圖示同一欄；後面的（最多兩個）往左錯開（不超出內距，
        // 見 `fan_step`）、縮小到 0.9 並淡化，前面的圖示外圍一圈卡片底色
        let front_left = left + DOT_SLOT;
        let mut order: Vec<usize> = (0..stack.members.len())
            .filter(|&m| m != stack.active)
            .take(2)
            .collect();
        order.reverse();
        order.push(stack.active.min(stack.members.len().saturating_sub(1)));
        let shown = order.len();
        let step = fan_step(shown);
        for (i, &m) in order.iter().enumerate() {
            let Some(member) = stack.members.get(m) else {
                continue;
            };
            let front = i + 1 == shown;
            #[allow(clippy::cast_precision_loss)]
            let center_x = front_left + ICON * 0.5 - step * (shown - 1 - i) as f32;
            let size = if front { ICON } else { ICON * BACK_ICON_SCALE };
            let rect = D2D_RECT_F {
                left: center_x - size * 0.5,
                top: mid - size * 0.5,
                right: center_x + size * 0.5,
                bottom: mid + size * 0.5,
            };
            if i > 0 {
                let ring = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: rect.left - ICON_RING,
                        top: rect.top - ICON_RING,
                        right: rect.right + ICON_RING,
                        bottom: rect.bottom + ICON_RING,
                    },
                    radiusX: size * 0.25 + ICON_RING,
                    radiusY: size * 0.25 + ICON_RING,
                };
                page.ctx
                    .FillRoundedRectangle(&raw const ring, &solid(page.ctx, page.colors.card_bg)?);
            }
            paint_member_icon(page, ui, &member.key, rect.left, rect.top, size)?;
            if !front {
                let veil = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: size * 0.25,
                    radiusY: size * 0.25,
                };
                let bg = page.colors.card_bg;
                page.ctx.FillRoundedRectangle(
                    &raw const veil,
                    &solid(
                        page.ctx,
                        deskkit_common::ColorRgba {
                            a: 1.0 - BACK_ICON_OPACITY,
                            ..bg
                        },
                    )?,
                );
            }
        }
        let btn = page.button_right(
            page.x1 - CARD_PAD,
            y,
            HEADER_H,
            ui_copy::MANAGER_STACK_DISSOLVE,
            ButtonKind::Destructive,
            ui.hovered == Some(HitId::StackDissolve(s)),
        )?;
        ui.hits.push(HitZone {
            id: HitId::StackDissolve(s),
            rect: btn,
        });
        // 標題與成員名稱同一欄（`NAME_LEFT`），半粗體
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &stack_heading(stack),
            13.0,
            600,
            D2D_RECT_F {
                left: left + NAME_LEFT,
                top: y,
                right: btn.left - 12.0,
                bottom: y + HEADER_H,
            },
            page.colors.text_primary,
            0,
        )?;
    }
    Ok(y + HEADER_H)
}

/// 一個成員列：目前顯示的圓點、圖示、名稱（下方說明「目前顯示」或「目前無法顯示」）在左，
/// 「設為目前顯示」與上移／下移圖示按鈕在右（停用的圖示按鈕不畫但保留位置，欄位對齊）。
unsafe fn paint_member_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    s: usize,
    stack: &ManagerStackView,
    m: usize,
    y: f32,
) -> Result<f32, RenderError> {
    let Some(member) = stack.members.get(m) else {
        return Ok(y);
    };
    let row_h = ROW_H;
    let last = stack.members.len().saturating_sub(1);
    let current = m == stack.active;
    let mid = y + row_h * 0.5;
    let (down_rect, up_rect, mut right) =
        member_controls(page.x1 - CARD_PAD, mid, (m > 0, m < last));
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        // 由右到左：下移、上移（圖示按鈕）
        for (id, down, rect) in [
            (HitId::StackMoveDown(s, m), true, down_rect),
            (HitId::StackMoveUp(s, m), false, up_rect),
        ] {
            if let Some(rect) = rect {
                paint_chevron_button(page, rect, down, ui.hovered.as_ref() == Some(&id))?;
                ui.hits.push(HitZone { id, rect });
            }
        }
        if !current && member.available {
            let id = HitId::StackShowOnTop(s, m);
            // 與圖示按鈕等高、上下緣對齊（`Z2`）
            let rect = page.button_right_sized(
                right,
                (y, row_h, MEMBER_CONTROL_H),
                ui_copy::MANAGER_STACK_SHOW_ON_TOP,
                ButtonKind::Normal,
                ui.hovered.as_ref() == Some(&id),
            )?;
            ui.hits.push(HitZone { id, rect });
            right = rect.left - CONTROL_GAP;
        }
        let left = page.x0 + CARD_PAD;
        if current {
            // 目前顯示：名稱前的系統藍圓點，下方再以文字說明（不只靠顏色）
            let r = CURRENT_DOT * 0.5;
            let dot = D2D1_ELLIPSE {
                point: Vector2 {
                    X: left + r,
                    Y: mid,
                },
                radiusX: r,
                radiusY: r,
            };
            // 圓點旁沒有底色可依靠：用對卡片至少 3:1 的強調色（`FP-23`）
            page.ctx
                .FillEllipse(&raw const dot, &solid(page.ctx, page.colors.accent_ui)?);
        }
        let icon_left = left + DOT_SLOT;
        paint_member_icon(page, ui, &member.key, icon_left, mid - ICON * 0.5, ICON)?;
        // 無法顯示：控制項前的灰色標記（與名稱同一行）
        let trailing = member_trailing_label(stack, m);
        if !trailing.is_empty() {
            let w = measure_ui_text(page.dwrite(), trailing, 12.0, 400).ceil();
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                trailing,
                12.0,
                400,
                D2D_RECT_F {
                    left: right - w,
                    top: y,
                    right,
                    bottom: y + row_h,
                },
                page.colors.text_secondary,
                2,
            )?;
            right -= w + CONTROL_GAP;
        }
        page.row_label_from(
            left + NAME_LEFT,
            (y, row_h, right - 4.0),
            &member.name,
            "",
            page.colors.text_secondary,
        )?;
    }
    Ok(y + row_h)
}

/// 上移／下移的 28×28 圖示按鈕（與一般按鈕同底色，中間一個 V 形箭頭）。
unsafe fn paint_chevron_button(
    page: &PageCtx<'_>,
    rect: D2D_RECT_F,
    down: bool,
    hovered: bool,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        super::draw_mac_button(
            page.ctx,
            page.dwrite(),
            rect,
            "",
            ButtonKind::Normal,
            hovered,
            page.colors,
        )?;
        let (cx, cy) = (
            f32::midpoint(rect.left, rect.right),
            f32::midpoint(rect.top, rect.bottom),
        );
        let (w, h) = (4.5, 2.5);
        let dir = if down { 1.0 } else { -1.0 };
        let brush = solid(page.ctx, page.colors.text_primary)?;
        let tip = Vector2 {
            X: cx,
            Y: cy + h * dir,
        };
        for side in [-1.0, 1.0] {
            page.ctx.DrawLine(
                Vector2 {
                    X: cx + w * side,
                    Y: cy - h * dir,
                },
                tip,
                &brush,
                1.6,
                page.stroke,
            );
        }
    }
    Ok(())
}

/// 整列的命中區。
fn row_rect(page: &PageCtx<'_>, y: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: page.x0,
        top: y,
        right: page.x1,
        bottom: y + h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_icon_fan_stays_inside_the_card_padding() {
        // `Z1`：最左邊（縮小的）圖示的左緣不超出內距（相對內距的座標 ≥ 0）
        for shown in 1..=3 {
            #[allow(clippy::cast_precision_loss)]
            let leftmost_center = DOT_SLOT + ICON * 0.5 - fan_step(shown) * (shown - 1) as f32;
            let half = if shown == 1 {
                ICON
            } else {
                ICON * BACK_ICON_SCALE
            } * 0.5;
            assert!(leftmost_center - half >= -0.01, "{shown} 個圖示超出內距");
        }
        assert!(
            (fan_step(2) - ICON_OVERLAP_STEP).abs() < f32::EPSILON,
            "放得下時不縮"
        );
    }

    #[test]
    fn member_controls_share_one_height_and_keep_their_gap() {
        // `Z2`：圖示按鈕靠右、等高；文字按鈕與最近的可見控制項相距 8 DIP
        let (down, up, text_right) = member_controls(300.0, 50.0, (true, true));
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        assert!(down.is_some_and(|d| near(d.right, 300.0)));
        assert!(down.is_some_and(|d| near(d.bottom - d.top, MEMBER_CONTROL_H)));
        assert!(
            up.zip(down).is_some_and(|(u, d)| near(u.top, d.top)),
            "上下緣對齊"
        );
        assert!(up.is_some_and(|u| near(u.left - CONTROL_GAP, text_right)));
        // 第一列（不能上移）：文字按鈕貼著下移按鈕，不留空的上移欄
        let (down, up, text_right) = member_controls(300.0, 50.0, (false, true));
        assert!(up.is_none());
        assert!(down.is_some_and(|d| near(d.left - CONTROL_GAP, text_right)));
        // 最後一列（不能下移）：上移留在自己的欄位（各列對齊）
        let (down, up, _) = member_controls(300.0, 50.0, (true, false));
        assert!(down.is_none());
        assert!(up.is_some_and(|u| (u.right - (300.0 - CHEVRON_BTN - CHEVRON_GAP)).abs() < 0.01));
    }

    fn stack() -> Vec<ManagerStackView> {
        let member = |key: &str, available: bool| ManagerStackMember {
            key: key.to_string(),
            name: key.to_string(),
            available,
            reason: None,
        };
        vec![ManagerStackView {
            stack_id: "stack-1".to_string(),
            members: vec![member("a", true), member("b", true), member("c", false)],
            active: 1,
            auto_rotate: false,
        }]
    }

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|k| (*k).to_string()).collect()
    }

    #[test]
    fn edits_carry_the_member_list_the_panel_showed() {
        let mut stacks = stack();
        let edit = apply_local(&mut stacks, &HitId::StackMoveUp(0, 1));
        assert_eq!(
            edit,
            Some(ManagerStackEdit::Move {
                members: keys(&["a", "b", "c"]),
                key: "b".to_string(),
                to: 0
            })
        );
        assert_eq!(stacks[0].members[0].key, "b");
        assert_eq!(stacks[0].active, 0, "目前顯示的仍是 b");
        assert_eq!(apply_local(&mut stacks, &HitId::StackMoveUp(0, 0)), None);
        assert_eq!(apply_local(&mut stacks, &HitId::StackMoveDown(0, 2)), None);
        // 下一個變更帶的是移動後的順序
        assert_eq!(
            apply_local(&mut stacks, &HitId::StackDissolve(0)),
            Some(ManagerStackEdit::Dissolve {
                members: keys(&["b", "a", "c"])
            })
        );
    }

    #[test]
    fn unavailable_members_cannot_become_current() {
        let mut stacks = stack();
        assert_eq!(apply_local(&mut stacks, &HitId::StackShowOnTop(0, 2)), None);
        assert_eq!(
            apply_local(&mut stacks, &HitId::StackShowOnTop(0, 1)),
            None,
            "已是目前顯示"
        );
        assert!(apply_local(&mut stacks, &HitId::StackShowOnTop(0, 0)).is_some());
        assert_eq!(stacks[0].active, 0);
    }

    #[test]
    fn toggling_and_dissolving_update_the_list() {
        let mut stacks = stack();
        assert_eq!(
            apply_local(&mut stacks, &HitId::StackAutoRotate(0)),
            Some(ManagerStackEdit::SetAutoRotate {
                members: keys(&["a", "b", "c"]),
                on: true
            })
        );
        assert!(stacks[0].auto_rotate);
        // 以順序中的第一個稱呼（目前顯示的是 b，自動輪替時標題不變）
        assert_eq!(stack_heading(&stacks[0]), "a · 共 3 個");
        assert!(apply_local(&mut stacks, &HitId::StackDissolve(0)).is_some());
        assert_eq!(
            stacks.len(),
            1,
            "等宿主確認解散成功才換成「已解散堆疊 · 復原」"
        );
        // 目前顯示只以藍點標示（UI Automation 名稱仍說明）；無法顯示的在控制項前標記
        assert_eq!(member_trailing_label(&stacks[0], 1), "");
        assert_eq!(
            member_status(&stacks[0], 1).as_deref(),
            Some(ui_copy::MANAGER_STACK_ON_TOP)
        );
        assert_eq!(
            member_trailing_label(&stacks[0], 2),
            ui_copy::MANAGER_STACK_UNAVAILABLE
        );
        stacks[0].members[2].reason = Some(ui_copy::MANAGER_STACK_REASON_LOAD_FAILED);
        assert_eq!(
            member_trailing_label(&stacks[0], 2),
            ui_copy::MANAGER_STACK_REASON_LOAD_FAILED
        );
        assert_eq!(
            member_status(&stacks[0], 2).as_deref(),
            Some("目前無法顯示：載入失敗")
        );
        assert_eq!(member_status(&stacks[0], 0), None);
    }

    #[test]
    fn the_undo_banner_appears_only_after_the_host_confirms_and_then_collapses() {
        let t0 = Instant::now();
        let mut banner = None;
        let mut seen = BannerSeen::default();
        let report = |undo: Option<ManagerStackUndo>| ManagerStacksUpdate {
            revision: 1,
            stacks: Vec::new(),
            undo,
            notice: None,
        };
        // 宿主沒有回報可復原的解散（被拒絕或沒有空位）：不顯示
        assert!(!advance_banner(
            &mut banner,
            &mut seen,
            Some(&report(None)),
            t0
        ));
        assert!(banner.is_none());
        let undo = ManagerStackUndo {
            op_id: 4,
            position: 1,
            name: "天氣".to_string(),
            count: 3,
        };
        assert_eq!(undo.message(), "已解散「天氣」等 3 個");
        assert!(advance_banner(
            &mut banner,
            &mut seen,
            Some(&report(Some(undo.clone()))),
            t0
        ));
        assert_eq!(
            banner.as_ref().map(|b| (b.undo, b.position)),
            Some((Some(4), 0)),
            "位置夾在清單長度內"
        );
        // 6 秒後開始收合，200 ms 後移除；同一個操作不會再出現
        let later = t0 + UNDO_BANNER_LIFETIME;
        assert!(advance_banner(&mut banner, &mut seen, None, later));
        assert!(banner.as_ref().is_some_and(|b| b.collapse(later) < 0.01));
        let gone = later + UNDO_BANNER_COLLAPSE;
        assert!(advance_banner(
            &mut banner,
            &mut seen,
            Some(&report(Some(undo.clone()))),
            gone
        ));
        assert!(banner.is_none());
        assert!(!advance_banner(
            &mut banner,
            &mut seen,
            Some(&report(Some(undo.clone()))),
            gone
        ));
        assert!(banner.is_none());
    }

    #[test]
    fn the_banner_collapses_when_the_host_withdraws_the_undo() {
        let t0 = Instant::now();
        let mut banner = None;
        let mut seen = BannerSeen::default();
        let report = |undo: Option<ManagerStackUndo>| ManagerStacksUpdate {
            revision: 1,
            stacks: Vec::new(),
            undo,
            notice: None,
        };
        let undo = ManagerStackUndo {
            op_id: 9,
            position: 0,
            name: String::new(),
            count: 2,
        };
        advance_banner(
            &mut banner,
            &mut seen,
            Some(&report(Some(undo.clone()))),
            t0,
        );
        advance_banner(&mut banner, &mut seen, Some(&report(None)), t0);
        assert!(banner.as_ref().is_some_and(|b| b.collapsing_from.is_some()));
    }

    #[test]
    fn failed_manager_actions_show_an_inline_notice_once() {
        let t0 = Instant::now();
        let mut banner = None;
        let mut seen = BannerSeen::default();
        let update = ManagerStacksUpdate {
            revision: 2,
            stacks: stack(),
            undo: None,
            notice: Some(ManagerStackNotice {
                id: 1,
                position: 5,
                kind: ManagerStackNoticeKind::DissolveNoRoom,
            }),
        };
        assert!(advance_banner(&mut banner, &mut seen, Some(&update), t0));
        assert_eq!(
            banner.as_ref().map(|b| (b.notice, b.undo, b.position)),
            Some((Some(ManagerStackNoticeKind::DissolveNoRoom), None, 1))
        );
        // 說明不會因為「沒有可復原的操作」而收起；6 秒後才收起，之後不再出現
        assert!(!advance_banner(&mut banner, &mut seen, Some(&update), t0));
        let gone = t0 + UNDO_BANNER_LIFETIME + UNDO_BANNER_COLLAPSE;
        advance_banner(&mut banner, &mut seen, None, t0 + UNDO_BANNER_LIFETIME);
        advance_banner(&mut banner, &mut seen, Some(&update), gone);
        assert!(banner.is_none());
    }
}
