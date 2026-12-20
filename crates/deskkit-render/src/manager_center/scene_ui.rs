//! 管理中心「外觀與螢幕」的「情境」群組（`R-27` / C6）：列出情境、一鍵切換、改名、刪除（可復原），
//! 以及版面的匯出與匯入（匯入前以視窗內的工作表確認，取代桌面後可復原）。
//!
//! 清單與堆疊群組一樣以版本號向宿主查詢（[`super::ManagerHostEvent::QueryScenes`]）：清單沒變時宿主
//! 不複製內容。所有變更經 [`super::ManagerHostEvent::SceneCommand`] 交給宿主，宿主在桌面靜止後套用，
//! 結果（成功、錯誤、可復原的刪除或匯入）以一則帶識別碼的訊息回報，管理中心只顯示一次。

#![allow(unsafe_code)] // Direct2D 繪圖邊界

use std::path::PathBuf;
use std::time::Instant;

use deskkit_common::{ThemeMode, ui_copy};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_ROUNDED_RECT, ID2D1DeviceContext};
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows_numerics::Vector2;

use super::{
    ButtonKind, CARD_PAD, CONTROL_H, CollapsibleGroup, GROUP_GAP, HitId, HitZone, InlineEditState,
    MANAGER_RADIUS_DIP, ManagerColors, ManagerHostEvent, ManagerUiState, PageCtx, PendingModal,
    ROW_H, ROW_H_CAPTION, SHEET_FOOTER_H, SHEET_MARGIN_Y, SHEET_PAD, SHEET_W, SheetGeom,
    TextPromptRequest, TextStyle, UNDO_REMOVAL_WINDOW, WindowRuntime, a11y, button_width,
    draw_mac_button, draw_ui_paragraph, draw_ui_text, draw_ui_text_in, gallery_paint, inline_field,
    measure_wrapped_lines, paint_sheet_backdrop, solid, stroke_inset_rounded,
};
use crate::RenderError;

/// 一個情境（管理中心顯示用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerSceneRow {
    /// 情境 ID
    pub id: String,
    /// 名稱
    pub name: String,
    /// 包含幾個小工具
    pub widget_count: usize,
    /// 是否為目前作用中的情境
    pub active: bool,
}

/// 等待使用者確認的匯入（視窗內工作表）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerImportPrompt {
    /// 識別（確認時原樣送回；宿主只接受目前這一個）
    pub id: u64,
    /// 版面名稱
    pub name: String,
    /// 包含幾個小工具
    pub widget_count: usize,
    /// 確認前要讓使用者知道的事（會移除哪些、哪些尚未安裝、哪些放不下；每項一句）
    pub details: Vec<String>,
}

/// 宿主回報、管理中心顯示一次的訊息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerSceneMessage {
    /// 一般結果或錯誤（狀態橫幅）
    Banner(String),
    /// 已刪除情境（橫幅附「復原」）
    Deleted {
        /// 被刪除的情境名稱
        name: String,
    },
    /// 已以匯入的版面取代桌面（橫幅附「復原」；`detail` 為未安裝或放不下的補充說明）
    Imported {
        /// 補充說明（沒有時為空字串）
        detail: String,
    },
}

/// 宿主回報的最新「情境」清單（版本與管理中心看過的不同時才有）。
#[allow(clippy::struct_excessive_bools)] // 各自獨立的狀態旗標（可新增、忙碌、兩種復原）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerScenesView {
    /// 清單版本（下次查詢時送回）
    pub revision: u64,
    /// 情境（依建立順序）
    pub scenes: Vec<ManagerSceneRow>,
    /// 還能新增情境（未達上限）
    pub can_add: bool,
    /// 正在匯出或匯入（按鈕暫時停用）
    pub busy: bool,
    /// 等待確認的匯入
    pub import_prompt: Option<ManagerImportPrompt>,
    /// 一則訊息與它的識別（同一則只顯示一次）
    pub message: Option<(u64, ManagerSceneMessage)>,
    /// 桌面被情境切換、匯入或復原改寫的次數（改變時管理中心重新整理小工具清單）
    pub desktop_revision: u64,
    /// 宿主還能復原剛刪除的情境（逾時或已被新的變更取代時為 `false`，膠囊隨之收起）
    pub can_undo_delete: bool,
    /// 宿主還能復原剛剛的匯入（逾時或桌面已再變更時為 `false`）
    pub can_undo_import: bool,
}

/// 使用者在匯入工作表的選擇。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ManagerImportChoice {
    /// 取消
    Cancel,
    /// 加入為情境（桌面不變）
    AddAsScene,
    /// 取代目前的桌面（可復原）
    ReplaceDesktop,
}

/// 管理中心對情境的操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerSceneCommand {
    /// 切換到情境（不需確認）
    Switch(String),
    /// 把目前的桌面儲存為新情境（並設為作用中）
    Add {
        /// 名稱（宿主清理並檢查是否重複）
        name: String,
    },
    /// 改名
    Rename {
        /// 情境 ID
        id: String,
        /// 新名稱
        name: String,
    },
    /// 刪除（不需確認；可復原）
    Delete(String),
    /// 復原剛剛的刪除
    UndoDelete,
    /// 把目前的版面匯出到使用者在「另存新檔」選的檔案（宿主在背景寫入）
    Export {
        /// 目標檔案
        path: PathBuf,
    },
    /// 匯入使用者選的版面檔（宿主在背景讀取並驗證，之後以匯入工作表確認）
    Import {
        /// 來源檔案
        path: PathBuf,
    },
    /// 匯入工作表的選擇
    ConfirmImport {
        /// [`ManagerImportPrompt::id`]
        id: u64,
        /// 選擇
        choice: ManagerImportChoice,
    },
    /// 復原剛剛的「取代目前的桌面」
    UndoImport,
}

/// 可復原的情境操作（管理中心底部膠囊的「復原」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SceneUndoKind {
    /// 刪除情境
    Delete,
    /// 以匯入取代桌面
    Import,
}

/// 管理中心顯示中的「復原」（與其他復原共用底部膠囊）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PendingSceneUndo {
    pub kind: SceneUndoKind,
    pub origin_tab: usize,
    pub left_origin: bool,
    pub until: Instant,
}

/// 管理中心的情境狀態。
#[derive(Debug, Clone, Default)]
pub(super) struct SceneUiState {
    /// 宿主最新的清單
    pub view: ManagerScenesView,
    /// 看過的清單版本
    pub revision: u64,
    /// 已顯示過的訊息識別
    pub seen_message: u64,
    /// 匯入工作表（開啟中）
    pub sheet: Option<ManagerImportPrompt>,
    /// 可復原的操作
    pub undo: Option<PendingSceneUndo>,
}

impl Default for ManagerScenesView {
    /// 還沒有任何情境：可以新增（不是「已達上限」）。
    fn default() -> Self {
        Self {
            revision: 0,
            scenes: Vec::new(),
            can_add: true,
            busy: false,
            import_prompt: None,
            message: None,
            desktop_revision: 0,
            can_undo_delete: false,
            can_undo_import: false,
        }
    }
}

impl ManagerScenesView {
    /// 情境的「N 個小工具」說明。
    #[must_use]
    pub fn count_caption(count: usize) -> String {
        ui_copy::SCENE_WIDGET_COUNT.replace("{count}", &count.to_string())
    }
}

/// 套用宿主的最新清單（純函式）：版本更新、匯入工作表開啟或關閉、新的訊息轉成狀態橫幅與復原。
/// 回傳 `(是否需要重畫, 要顯示的橫幅)`。
pub(super) fn absorb_view(
    state: &mut SceneUiState,
    update: ManagerScenesView,
    tab: usize,
    now: Instant,
) -> (bool, Option<String>) {
    state.revision = update.revision;
    let mut banner = None;
    // 宿主有新的匯入時開啟工作表；宿主不再等待確認（已處理或取消）時關閉
    match (&update.import_prompt, &state.sheet) {
        (Some(p), Some(open)) if p.id == open.id => {}
        (Some(p), _) => state.sheet = Some(p.clone()),
        (None, _) => state.sheet = None,
    }
    if let Some((id, message)) = update.message.as_ref() {
        if *id != state.seen_message {
            state.seen_message = *id;
            let undo_kind = match message {
                ManagerSceneMessage::Banner(text) => {
                    banner = Some(text.clone());
                    None
                }
                ManagerSceneMessage::Deleted { name } => {
                    banner = Some(ui_copy::with_name(ui_copy::SCENE_DELETED_NAMED, name));
                    Some(SceneUndoKind::Delete)
                }
                ManagerSceneMessage::Imported { detail } => {
                    banner = Some(if detail.is_empty() {
                        ui_copy::SCENE_IMPORTED.to_string()
                    } else {
                        format!("{}。{detail}", ui_copy::SCENE_IMPORTED)
                    });
                    Some(SceneUndoKind::Import)
                }
            };
            state.undo = undo_kind.map(|kind| PendingSceneUndo {
                kind,
                origin_tab: tab,
                left_origin: false,
                until: now + UNDO_REMOVAL_WINDOW,
            });
        }
    }
    // 宿主已不能復原（逾時、桌面又變了）：收起膠囊，按了也不會把之後的變更一起清掉
    let still_valid = |kind: SceneUndoKind| match kind {
        SceneUndoKind::Delete => update.can_undo_delete,
        SceneUndoKind::Import => update.can_undo_import,
    };
    if state.undo.is_some_and(|u| !still_valid(u.kind)) {
        state.undo = None;
    }
    state.view = update;
    (true, banner)
}

/// 匯入工作表的按鈕（由右到左：取代目前的桌面（預設）、加入為情境、取消）。
pub(super) const SHEET_CHOICES: [ManagerImportChoice; 3] = [
    ManagerImportChoice::ReplaceDesktop,
    ManagerImportChoice::AddAsScene,
    ManagerImportChoice::Cancel,
];

impl ManagerImportChoice {
    /// 按鈕文字。
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Cancel => ui_copy::LAYOUT_IMPORT_CANCEL,
            Self::AddAsScene => ui_copy::LAYOUT_IMPORT_AS_SCENE,
            Self::ReplaceDesktop => ui_copy::LAYOUT_IMPORT_REPLACE,
        }
    }
}

/// 工作表標題（「要匯入「名稱」嗎？」）。標題可以換成兩行，名稱完整顯示到情境名稱的上限（24 字）。
pub(super) fn sheet_title(prompt: &ManagerImportPrompt) -> String {
    ui_copy::LAYOUT_IMPORT_SHEET_TITLE.replace(
        "{name}",
        &ui_copy::shorten_name(&prompt.name, SHEET_TITLE_NAME_MAX_CHARS),
    )
}

/// 工作表標題中名稱的上限（與情境名稱的上限相同）。
const SHEET_TITLE_NAME_MAX_CHARS: usize = 24;

/// 工作表說明（「包含 N 個小工具。」）。
pub(super) fn sheet_body(prompt: &ManagerImportPrompt) -> String {
    ui_copy::LAYOUT_IMPORT_SHEET_BODY.replace("{count}", &prompt.widget_count.to_string())
}

/// 工作表上確認前要知道的事（會移除、尚未安裝、放不下）；以主要文字色獨立成段。
pub(super) fn sheet_details(prompt: &ManagerImportPrompt) -> String {
    prompt.details.concat()
}

/// 不與既有情境重複的預設名稱（「情境 N」）。
pub(super) fn default_scene_name(scenes: &[ManagerSceneRow]) -> String {
    let taken = |name: &str| scenes.iter().any(|s| s.name.eq_ignore_ascii_case(name));
    let mut n = scenes.len() + 1;
    loop {
        let name = ui_copy::SCENE_DEFAULT_NAME.replace("{n}", &n.to_string());
        if !taken(&name) || n > scenes.len() + 64 {
            return name;
        }
        n += 1;
    }
}

/// 第 `i` 列的改名與刪除按鈕是否顯示：滑鼠在這一列上，或鍵盤焦點在這一列（含它的按鈕）。
fn row_controls_visible(ui: &ManagerUiState, i: usize) -> bool {
    let hovered = matches!(
        ui.hovered,
        Some(HitId::SceneSwitch(r) | HitId::SceneRename(r) | HitId::SceneDelete(r)) if r == i
    );
    let row_key = format!("scene{i}");
    let focused = ui.focus.visible
        && ui.focus.current.as_deref().is_some_and(|k| {
            k == row_key
                || k.strip_prefix(row_key.as_str())
                    .is_some_and(|rest| rest.starts_with(':'))
        });
    hovered || focused
}

/// 繪製「情境」群組（`R-27`），回傳群組底端（含群組間距）的 Y 座標。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D 繪製階段。
pub(super) unsafe fn paint_scenes_group(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
) -> Result<f32, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let top =
            page.collapsible_header(ui_copy::SCENES_TITLE, CollapsibleGroup::Scenes, y, ui)?;
        if ui.collapsed.collapsed(CollapsibleGroup::Scenes) {
            return Ok(top + GROUP_GAP);
        }
        let scenes = ui.scenes.view.scenes.clone();
        #[allow(clippy::cast_precision_loss)]
        let list_h = ROW_H_CAPTION * scenes.len().max(1) as f32;
        page.card(top, list_h + ROW_H)?;
        if scenes.is_empty() {
            page.row_label(
                top,
                ROW_H_CAPTION,
                page.x1 - CARD_PAD,
                ui_copy::SCENES_EMPTY_TITLE,
                ui_copy::SCENES_EMPTY_BODY,
                page.colors.text_secondary,
            )?;
        }
        for (i, row) in scenes.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let row_top = top + ROW_H_CAPTION * i as f32;
            if i > 0 {
                page.divider(row_top)?;
            }
            paint_scene_row(page, ui, i, row, row_top)?;
        }
        let footer = top + list_h;
        page.divider(footer)?;
        paint_scene_footer(page, ui, footer)?;
        Ok(footer + ROW_H + GROUP_GAP)
    }
}

/// 作用中情境打勾欄的寬度。
const CHECK_COL: f32 = 22.0;

/// 這一列是否正在列內改名。
fn renaming_row(ui: &ManagerUiState, row: &ManagerSceneRow) -> bool {
    ui.inline_edit
        .as_ref()
        .and_then(|e| e.scene.as_deref())
        .is_some_and(|id| id == row.id)
}

/// 一個情境：作用中的打勾、名稱與「N 個小工具」；滑過或聚焦時右側出現「重新命名」與「刪除」。
/// 改名中時名稱換成輸入框，右側是「儲存」與「取消」（Enter／Esc）。
unsafe fn paint_scene_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    i: usize,
    row: &ManagerSceneRow,
    top: f32,
) -> Result<(), RenderError> {
    let h = ROW_H_CAPTION;
    if renaming_row(ui, row) {
        // SAFETY: 呼叫端確保位於有效繪製階段。
        return unsafe {
            if row.active {
                paint_check(page, page.x0 + CARD_PAD, top + h * 0.5)?;
            }
            paint_rename_field(page, ui, top, h)
        };
    }
    // 整列都能點（切換）；之後加入的按鈕優先命中
    let row_rect = D2D_RECT_F {
        left: page.x0,
        top,
        right: page.x1,
        bottom: top + h,
    };
    ui.hits.push(HitZone {
        id: HitId::SceneSwitch(i),
        rect: row_rect,
    });
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if !row.active && ui.hovered == Some(HitId::SceneSwitch(i)) {
            paint_row_hover(page, row_rect)?;
        }
        if row.active {
            paint_check(page, page.x0 + CARD_PAD, top + h * 0.5)?;
        }
        let mut right = page.x1 - CARD_PAD;
        if row_controls_visible(ui, i) {
            let delete = page.button_right(
                right,
                top,
                h,
                ui_copy::SCENE_DELETE,
                ButtonKind::Destructive,
                ui.hovered == Some(HitId::SceneDelete(i)),
            )?;
            let rename = page.button_right(
                delete.left - 8.0,
                top,
                h,
                ui_copy::SCENE_RENAME,
                ButtonKind::Normal,
                ui.hovered == Some(HitId::SceneRename(i)),
            )?;
            ui.hits.push(HitZone {
                id: HitId::SceneRename(i),
                rect: rename,
            });
            ui.hits.push(HitZone {
                id: HitId::SceneDelete(i),
                rect: delete,
            });
            right = rename.left - 12.0;
        }
        page.row_label_from(
            page.x0 + CARD_PAD + CHECK_COL,
            (top, h, right),
            &row.name,
            &ManagerScenesView::count_caption(row.widget_count),
            page.colors.text_secondary,
        )
    }
}

/// 列內改名：輸入框（原生 `EDIT` 疊在上面）與「儲存」「取消」。原生輸入框不在時（離屏預覽）
/// 直接畫出草稿文字。
unsafe fn paint_rename_field(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    top: f32,
    h: f32,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let cancel = page.button_right(
            page.x1 - CARD_PAD,
            top,
            h,
            ui_copy::SCENE_RENAME_CANCEL,
            ButtonKind::Normal,
            ui.hovered == Some(HitId::InlineEditCancel),
        )?;
        let save = page.button_right(
            cancel.left - 8.0,
            top,
            h,
            ui_copy::SCENE_RENAME_SAVE,
            ButtonKind::Primary,
            ui.hovered == Some(HitId::InlineEditCommit),
        )?;
        ui.hits.push(HitZone {
            id: HitId::InlineEditCancel,
            rect: cancel,
        });
        ui.hits.push(HitZone {
            id: HitId::InlineEditCommit,
            rect: save,
        });
        let left = page.x0 + CARD_PAD + CHECK_COL;
        let field = D2D_RECT_F {
            left,
            top: save.top,
            right: (save.left - 12.0).max(left + 90.0),
            bottom: save.bottom,
        };
        let rr = D2D1_ROUNDED_RECT {
            rect: field,
            radiusX: 7.0,
            radiusY: 7.0,
        };
        page.ctx.FillRoundedRectangle(
            &raw const rr,
            &solid(page.ctx, gallery_paint::search_fill(page.colors))?,
        );
        stroke_inset_rounded(page.ctx, field, 7.0, page.colors.accent_ui, 1.5)?;
        let draft = ui
            .inline_edit
            .as_mut()
            .map(|edit| {
                edit.field_rect = Some(crate::focus::FocusRect::new(
                    field.left,
                    field.top,
                    field.right,
                    field.bottom,
                ));
                edit.draft.clone()
            })
            .unwrap_or_default();
        if ui.inline_hwnd == 0 || !ui.inline_visible {
            let (text, color) = if draft.is_empty() {
                (ui_copy::SCENE_RENAME_PLACEHOLDER, page.colors.text_muted)
            } else {
                (draft.as_str(), page.colors.text_primary)
            };
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                text,
                13.0,
                400,
                D2D_RECT_F {
                    left: field.left + inline_field::INLINE_TEXT_INSET_X,
                    right: field.right - inline_field::INLINE_TEXT_INSET_X,
                    ..field
                },
                color,
                0,
            )?;
        }
    }
    Ok(())
}

/// 滑過一列（整列都能點）：列內淡淡的圓角底色；高對比時改為外框。
unsafe fn paint_row_hover(page: &PageCtx<'_>, row: D2D_RECT_F) -> Result<(), RenderError> {
    let rect = D2D_RECT_F {
        left: row.left + 6.0,
        top: row.top + 4.0,
        right: row.right - 6.0,
        bottom: row.bottom - 4.0,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if page.colors.high_contrast {
            return stroke_inset_rounded(page.ctx, rect, 8.0, page.colors.text_primary, 1.0);
        }
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: 8.0,
            radiusY: 8.0,
        };
        page.ctx
            .FillRoundedRectangle(&raw const rr, &solid(page.ctx, page.colors.seg_track)?);
    }
    Ok(())
}

/// 作用中情境的打勾（強調色的元件版本：跟隨系統強調色時對卡片至少 3:1，`FP-23`；與 macOS 選單的勾選一致）。
unsafe fn paint_check(page: &PageCtx<'_>, left: f32, mid_y: f32) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let brush = solid(page.ctx, page.colors.accent_ui)?;
        let a = Vector2 {
            X: left + 1.0,
            Y: mid_y,
        };
        let b = Vector2 {
            X: left + 5.0,
            Y: mid_y + 4.0,
        };
        let c = Vector2 {
            X: left + 12.0,
            Y: mid_y - 4.5,
        };
        page.ctx.DrawLine(a, b, &brush, 2.0, page.stroke);
        page.ctx.DrawLine(b, c, &brush, 2.0, page.stroke);
    }
    Ok(())
}

/// 群組底部：「新增情境」在左，「匯入版面…」「匯出版面…」在右。處理中時匯出與匯入停用。
unsafe fn paint_scene_footer(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    top: f32,
) -> Result<(), RenderError> {
    let busy = ui.scenes.view.busy;
    let can_add = ui.scenes.view.can_add;
    let kind = |enabled: bool| {
        if enabled {
            ButtonKind::Normal
        } else {
            ButtonKind::Disabled
        }
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let export = page.button_right(
            page.x1 - CARD_PAD,
            top,
            ROW_H,
            ui_copy::SCENE_EXPORT,
            kind(!busy),
            ui.hovered == Some(HitId::SceneExport),
        )?;
        let import = page.button_right(
            export.left - 8.0,
            top,
            ROW_H,
            ui_copy::SCENE_IMPORT,
            kind(!busy),
            ui.hovered == Some(HitId::SceneImport),
        )?;
        let add_w = button_width(page.dwrite(), ui_copy::SCENE_ADD);
        let add_left = page.x0 + CARD_PAD;
        let add = page.button_right(
            add_left + add_w,
            top,
            ROW_H,
            ui_copy::SCENE_ADD,
            kind(can_add),
            ui.hovered == Some(HitId::SceneAdd),
        )?;
        if can_add {
            ui.hits.push(HitZone {
                id: HitId::SceneAdd,
                rect: add,
            });
        } else {
            // 已達上限：停用的按鈕旁說明原因
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                ui_copy::SCENE_LIMIT_CAPTION,
                12.0,
                400,
                D2D_RECT_F {
                    left: add.right + 10.0,
                    top: add.top,
                    right: import.left - 10.0,
                    bottom: add.bottom,
                },
                page.colors.text_secondary,
                0,
            )?;
        }
        if !busy {
            ui.hits.push(HitZone {
                id: HitId::SceneImport,
                rect: import,
            });
            ui.hits.push(HitZone {
                id: HitId::SceneExport,
                rect: export,
            });
        }
    }
    Ok(())
}

/// 匯入工作表的版面：標題、說明、附註與底部按鈕。
fn sheet_geom(
    dwrite: &IDWriteFactory,
    prompt: &ManagerImportPrompt,
    win_w: f32,
    win_h: f32,
) -> SheetGeom {
    let text_w = SHEET_W - 2.0 * SHEET_PAD;
    let title_lines =
        measure_wrapped_lines(dwrite, &sheet_title(prompt), 15.0, 600, text_w).clamp(1, 2);
    let note_lines =
        measure_wrapped_lines(dwrite, ui_copy::LAYOUT_IMPORT_SHEET_NOTE, 12.0, 400, text_w)
            .clamp(1, 3);
    #[allow(clippy::cast_precision_loss)]
    let body_h = 20.0
        + 22.0 * title_lines as f32
        + 6.0
        + 18.0
        + 10.0
        + details_height(dwrite, prompt, text_w)
        + 17.0 * note_lines as f32
        + 8.0;
    let sheet_h = (body_h + SHEET_FOOTER_H).min(win_h - 2.0 * SHEET_MARGIN_Y);
    let left = (win_w - SHEET_W) * 0.5;
    let top = ((win_h - sheet_h) * 0.5).max(SHEET_MARGIN_Y);
    SheetGeom {
        left,
        right: left + SHEET_W,
        top,
        bottom: top + sheet_h,
        text_l: left + SHEET_PAD,
        text_r: left + SHEET_W - SHEET_PAD,
        list_view: 0.0,
        list_full: 0.0,
    }
}

/// 「確認前要知道的事」段落的高度（沒有時為 0；含與附註的間距）。
fn details_height(dwrite: &IDWriteFactory, prompt: &ManagerImportPrompt, text_w: f32) -> f32 {
    let details = sheet_details(prompt);
    if details.is_empty() {
        return 0.0;
    }
    let lines = measure_wrapped_lines(dwrite, &details, 13.0, 400, text_w).clamp(1, 4);
    #[allow(clippy::cast_precision_loss)]
    let h = 19.0 * lines as f32 + 8.0;
    h
}

/// 繪製匯入工作表（與安裝同意面板相同的遮罩與卡片）。繪製後點擊範圍只剩工作表上的按鈕。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw`/`EndDraw` 區間。
pub(super) unsafe fn paint_import_sheet(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    colors: &ManagerColors,
    ui: &mut ManagerUiState,
) -> Result<(), RenderError> {
    let Some(prompt) = ui.scenes.sheet.clone() else {
        return Ok(());
    };
    let geom = sheet_geom(dwrite, &prompt, ui.window_width_dip, ui.window_height_dip);
    let corner_r = if ui.window_maximized {
        0.0
    } else {
        MANAGER_RADIUS_DIP
    };
    let light = matches!(ui.theme, ThemeMode::Light);
    let text = |y: f32, h: f32| D2D_RECT_F {
        left: geom.text_l,
        top: y,
        right: geom.text_r,
        bottom: y + h,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        paint_sheet_backdrop(
            ctx,
            &geom,
            ui.window_width_dip,
            ui.window_height_dip,
            corner_r,
            light,
            colors,
        )?;
        let text_w = geom.text_r - geom.text_l;
        let title = sheet_title(&prompt);
        let title_lines = measure_wrapped_lines(dwrite, &title, 15.0, 600, text_w).clamp(1, 2);
        #[allow(clippy::cast_precision_loss)]
        let title_h = 22.0 * title_lines as f32;
        let mut y = geom.top + 20.0;
        // 名稱最長 24 字：標題最多兩行，不截斷成刪節號
        draw_ui_text_in(
            ctx,
            dwrite,
            &title,
            TextStyle {
                size: 15.0,
                weight: 600,
                align: 0,
                wrap: true,
                top: false,
            },
            text(y, title_h),
            colors.text_primary,
        )?;
        y += title_h + 6.0;
        draw_ui_text(
            ctx,
            dwrite,
            &sheet_body(&prompt),
            13.0,
            400,
            text(y, 18.0),
            colors.text_primary,
            0,
        )?;
        y += 28.0;
        let details_h = details_height(dwrite, &prompt, text_w);
        if details_h > 0.0 {
            draw_ui_paragraph(
                ctx,
                dwrite,
                &sheet_details(&prompt),
                13.0,
                text(y, details_h - 8.0),
                colors.text_primary,
            )?;
            y += details_h;
        }
        draw_ui_paragraph(
            ctx,
            dwrite,
            ui_copy::LAYOUT_IMPORT_SHEET_NOTE,
            12.0,
            D2D_RECT_F {
                bottom: geom.bottom - SHEET_FOOTER_H,
                ..text(y, 0.0)
            },
            colors.text_secondary,
        )?;
        ui.hits.clear();
        paint_sheet_buttons(ctx, dwrite, colors, ui, &geom)?;
        ui.info_zones = a11y::scene_sheet_info_zones(
            &title,
            &format!("{}{}", sheet_body(&prompt), prompt.details.concat()),
            crate::focus::FocusRect::new(geom.left, geom.top, geom.right, geom.bottom),
        );
    }
    Ok(())
}

/// 工作表底部的按鈕（由右到左，預設按鈕在最右側），並加入點擊範圍。
unsafe fn paint_sheet_buttons(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    colors: &ManagerColors,
    ui: &mut ManagerUiState,
    geom: &SheetGeom,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let btn_y = geom.bottom - SHEET_FOOTER_H + (SHEET_FOOTER_H - CONTROL_H) * 0.5;
        let mut right = geom.text_r;
        for choice in SHEET_CHOICES {
            let label = choice.label();
            let w = button_width(dwrite, label).max(76.0);
            let rect = D2D_RECT_F {
                left: right - w,
                top: btn_y,
                right,
                bottom: btn_y + CONTROL_H,
            };
            let kind = if choice == ManagerImportChoice::ReplaceDesktop {
                ButtonKind::Primary
            } else {
                ButtonKind::Normal
            };
            let hit = HitId::SceneSheet(choice);
            draw_mac_button(
                ctx,
                dwrite,
                rect,
                label,
                kind,
                ui.hovered == Some(hit.clone()),
                colors,
            )?;
            ui.hits.push(HitZone { id: hit, rect });
            right = rect.left - 10.0;
        }
    }
    Ok(())
}

impl WindowRuntime<'_, '_> {
    /// 「情境」群組與宿主同步：清單、匯入工作表與一次性的訊息（橫幅與「復原」）。回傳是否需要重畫。
    pub(super) fn poll_scenes(&mut self, now: Instant) -> bool {
        let mut fresh: Option<ManagerScenesView> = None;
        let _ = (self.on_event)(ManagerHostEvent::QueryScenes(
            self.ui.scenes.revision,
            &mut fresh,
        ));
        let Some(update) = fresh else {
            return false;
        };
        let desktop_changed = update.desktop_revision != self.ui.scenes.view.desktop_revision
            && self.ui.scenes.revision != 0;
        let had_undo = self.ui.scenes.undo.is_some();
        let (_, banner) = absorb_view(&mut self.ui.scenes, update, self.ui.active_tab, now);
        let renaming = self
            .ui
            .inline_edit
            .as_ref()
            .and_then(|e| e.scene.as_deref());
        if renaming.is_some_and(|id| !self.ui.scenes.view.scenes.iter().any(|s| s.id == id)) {
            // 改名中的情境已被刪除：收起輸入框（下次重畫時隱藏原生 `EDIT`）
            self.ui.inline_edit = None;
        }
        if self.ui.scenes.undo.is_some() && !had_undo {
            // 只保留最新一筆可復原的操作
            let scene_undo = self.ui.scenes.undo.take();
            self.clear_all_undos();
            self.ui.scenes.undo = scene_undo;
        }
        if desktop_changed {
            // 情境切換、匯入或復原改了桌面：小工具清單與外觀換成宿主的最新狀態
            self.refresh_from_host();
        }
        if let Some(text) = banner {
            self.ui.status_banner = Some(text.clone());
            // 伴隨情境復原的橫幅：只有復原到期且橫幅未被其後動作改寫時才收回。
            self.ui.undo_banner = Some(text);
        }
        true
    }

    /// 「情境」群組與匯入工作表的點擊。
    pub(super) fn handle_scene_click(&mut self, hit: &HitId) {
        let send = |rt: &mut Self, cmd: ManagerSceneCommand| {
            let _ = (rt.on_event)(ManagerHostEvent::SceneCommand(cmd));
        };
        match hit {
            HitId::SceneSwitch(i) => {
                if let Some(row) = self.ui.scenes.view.scenes.get(*i).filter(|r| !r.active) {
                    let id = row.id.clone();
                    send(self, ManagerSceneCommand::Switch(id));
                }
            }
            HitId::SceneDelete(i) => {
                if let Some(row) = self.ui.scenes.view.scenes.get(*i) {
                    let id = row.id.clone();
                    send(self, ManagerSceneCommand::Delete(id));
                }
            }
            HitId::SceneAdd => {
                self.pending_modal = Some(PendingModal::AddScene {
                    name: default_scene_name(&self.ui.scenes.view.scenes),
                });
            }
            HitId::SceneExport => {
                self.pending_modal = Some(PendingModal::PickLayout { save: true });
            }
            HitId::SceneImport => {
                self.pending_modal = Some(PendingModal::PickLayout { save: false });
            }
            HitId::SceneSheet(choice) => self.close_import_sheet(*choice),
            HitId::SceneUndo => {
                let Some(undo) = self.ui.scenes.undo.take() else {
                    return;
                };
                self.ui.status_banner = None;
                let cmd = match undo.kind {
                    SceneUndoKind::Delete => ManagerSceneCommand::UndoDelete,
                    SceneUndoKind::Import => ManagerSceneCommand::UndoImport,
                };
                send(self, cmd);
            }
            _ => {}
        }
    }

    /// 在第 `i` 列開啟列內改名（與小工具文字設定共用原生 `EDIT`；Enter 儲存、Esc 取消）。
    pub(super) fn open_scene_rename(&mut self, hwnd: HWND, i: usize) {
        let Some(row) = self.ui.scenes.view.scenes.get(i) else {
            return;
        };
        let (id, name) = (row.id.clone(), row.name.clone());
        self.ui.inline_edit = Some(InlineEditState {
            w_idx: usize::MAX,
            key: String::new(),
            sensitive: false,
            revealed: false,
            draft: name.clone(),
            field_rect: None,
            scene: Some(id),
        });
        if self.inline_field.is_none() {
            self.inline_field = inline_field::InlineTextField::create(hwnd);
        }
        if let Some(field) = self.inline_field.as_mut() {
            self.ui.inline_hwnd = field.hwnd_value();
            field.set_accessible_name(ui_copy::SCENE_RENAME_FIELD);
            field.set_masked(false);
            field.set_placeholder(ui_copy::SCENE_RENAME_PLACEHOLDER);
            field.set_text(&name);
        }
        self.redraw(hwnd);
        if self.ui.inline_visible {
            if let Some(field) = self.inline_field.as_ref() {
                field.focus();
                field.select_all();
            }
        }
    }

    /// 列內改名送出：名稱空白或沒變時不做任何事（宿主清理名稱並檢查是否重複）。
    pub(super) fn commit_scene_rename(&mut self, id: String, raw: &str) {
        let name = raw.trim();
        let unchanged = self
            .ui
            .scenes
            .view
            .scenes
            .iter()
            .any(|s| s.id == id && s.name == name);
        if name.is_empty() || unchanged {
            return;
        }
        let _ = (self.on_event)(ManagerHostEvent::SceneCommand(
            ManagerSceneCommand::Rename {
                id,
                name: name.to_string(),
            },
        ));
    }

    /// 關閉匯入工作表並把選擇告訴宿主（Esc、關閉視窗都是「取消」）。
    pub(super) fn close_import_sheet(&mut self, choice: ManagerImportChoice) {
        let Some(prompt) = self.ui.scenes.sheet.take() else {
            return;
        };
        let _ = (self.on_event)(ManagerHostEvent::SceneCommand(
            ManagerSceneCommand::ConfirmImport {
                id: prompt.id,
                choice,
            },
        ));
    }

    /// 原生對話框（在 `WndProc` 外執行）的結果：新增的情境名稱或選好的版面檔。
    pub(super) fn apply_scene_modal(&mut self, modal: SceneModalResult) {
        let cmd = match modal {
            SceneModalResult::Add(name) => ManagerSceneCommand::Add { name },
            SceneModalResult::Export(path) => ManagerSceneCommand::Export { path },
            SceneModalResult::Import(path) => ManagerSceneCommand::Import { path },
        };
        let _ = (self.on_event)(ManagerHostEvent::SceneCommand(cmd));
    }
}

/// 在 `WndProc` 外執行情境相關的原生對話框（新增情境的名稱、匯出與匯入的檔案對話框）。
/// 使用者取消或名稱空白時回傳 `None`。
pub(super) fn run_scene_modal(
    modal: PendingModal,
    (owner, dark_mode): (isize, bool),
    prompt_text: &mut dyn FnMut(&TextPromptRequest<'_>) -> Option<String>,
    pick_layout_file: &mut dyn FnMut(isize, bool) -> Option<PathBuf>,
) -> Option<SceneModalResult> {
    let mut ask = |title: &str, initial: &str| {
        prompt_text(&TextPromptRequest {
            owner_hwnd: owner,
            title,
            initial_text: initial,
            confirm_label: ui_copy::SCENE_NAME_CONFIRM,
            dark_mode,
        })
        .filter(|s| !s.trim().is_empty())
    };
    match modal {
        PendingModal::AddScene { name } => {
            ask(ui_copy::SCENE_NAME_PROMPT_TITLE, &name).map(SceneModalResult::Add)
        }
        PendingModal::PickLayout { save: true } => {
            pick_layout_file(owner, true).map(SceneModalResult::Export)
        }
        PendingModal::PickLayout { save: false } => {
            pick_layout_file(owner, false).map(SceneModalResult::Import)
        }
        _ => None,
    }
}

/// `--render-preview`：套用預覽的「情境」清單、訊息與滑過的列。
pub(super) fn apply_preview_overlay(
    ui: &mut ManagerUiState,
    overlay: &super::ManagerPreviewOverlay,
    tab: usize,
) {
    if let Some(view) = &overlay.scenes {
        let (_, banner) = absorb_view(&mut ui.scenes, view.clone(), tab, Instant::now());
        if banner.is_some() {
            ui.status_banner = banner;
        }
    }
    if let Some(i) = overlay.scene_hover_row {
        ui.hovered = Some(HitId::SceneSwitch(i));
    }
    if let Some(row) = overlay
        .scene_rename_row
        .and_then(|i| ui.scenes.view.scenes.get(i))
    {
        ui.inline_edit = Some(InlineEditState {
            w_idx: usize::MAX,
            key: String::new(),
            sensitive: false,
            revealed: false,
            draft: row.name.clone(),
            field_rect: None,
            scene: Some(row.id.clone()),
        });
    }
}

/// 情境相關原生對話框的結果。
pub(super) enum SceneModalResult {
    /// 新增情境的名稱
    Add(String),
    /// 匯出目標
    Export(PathBuf),
    /// 匯入來源
    Import(PathBuf),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, name: &str, active: bool) -> ManagerSceneRow {
        ManagerSceneRow {
            id: id.to_string(),
            name: name.to_string(),
            widget_count: 3,
            active,
        }
    }

    #[test]
    fn a_new_message_becomes_a_banner_once_and_arms_undo() {
        let mut state = SceneUiState::default();
        let now = Instant::now();
        let view = ManagerScenesView {
            revision: 2,
            scenes: vec![row("scene-1", "工作", true)],
            message: Some((
                1,
                ManagerSceneMessage::Deleted {
                    name: "居家".into(),
                },
            )),
            can_undo_delete: true,
            ..ManagerScenesView::default()
        };
        let (_, banner) = absorb_view(&mut state, view.clone(), 1, now);
        assert_eq!(banner.as_deref(), Some("已刪除情境「居家」"));
        assert_eq!(state.undo.map(|u| u.kind), Some(SceneUndoKind::Delete));
        // 同一則訊息不重複顯示
        state.undo = None;
        let (_, banner) = absorb_view(
            &mut state,
            ManagerScenesView {
                revision: 3,
                ..view
            },
            1,
            now,
        );
        assert!(banner.is_none());
        assert!(state.undo.is_none());
    }

    #[test]
    fn the_import_sheet_follows_the_host() {
        let mut state = SceneUiState::default();
        let now = Instant::now();
        let prompt = ManagerImportPrompt {
            id: 7,
            name: "工作".into(),
            widget_count: 4,
            details: vec!["取代後，目前桌面上的 2 個小工具會移除。".into()],
        };
        let view = ManagerScenesView {
            revision: 1,
            import_prompt: Some(prompt.clone()),
            ..ManagerScenesView::default()
        };
        absorb_view(&mut state, view, 0, now);
        assert_eq!(state.sheet.as_ref(), Some(&prompt));
        assert_eq!(sheet_title(&prompt), "要匯入「工作」嗎？");
        let long = ManagerImportPrompt {
            name: "週一早上的設計評審與產品規劃會議專用桌面版面配置".into(),
            ..prompt.clone()
        };
        assert_eq!(
            sheet_title(&long),
            "要匯入「週一早上的設計評審與產品規劃會議專用桌面版面配置」嗎？",
            "24 字的名稱完整顯示（標題換成兩行）"
        );
        assert_eq!(sheet_body(&prompt), "包含 4 個小工具。");
        assert_eq!(
            sheet_details(&prompt),
            "取代後，目前桌面上的 2 個小工具會移除。"
        );
        absorb_view(
            &mut state,
            ManagerScenesView {
                revision: 2,
                ..ManagerScenesView::default()
            },
            0,
            now,
        );
        assert!(state.sheet.is_none(), "宿主處理完後工作表關閉");
    }

    #[test]
    fn imported_banner_carries_the_detail() {
        let mut state = SceneUiState::default();
        let view = ManagerScenesView {
            revision: 1,
            message: Some((
                4,
                ManagerSceneMessage::Imported {
                    detail: "有 1 個小工具在這台電腦的螢幕上放不下。".into(),
                },
            )),
            can_undo_import: true,
            ..ManagerScenesView::default()
        };
        let (_, banner) = absorb_view(&mut state, view, 0, Instant::now());
        assert_eq!(
            banner.as_deref(),
            Some("已匯入版面。有 1 個小工具在這台電腦的螢幕上放不下。")
        );
        assert_eq!(state.undo.map(|u| u.kind), Some(SceneUndoKind::Import));
    }

    #[test]
    fn a_fresh_window_does_not_replay_or_keep_an_expired_undo() {
        // 管理中心每次開啟都是新的狀態：宿主已不能復原時，膠囊不會出現
        let mut state = SceneUiState::default();
        let view = ManagerScenesView {
            revision: 9,
            message: Some((
                3,
                ManagerSceneMessage::Imported {
                    detail: String::new(),
                },
            )),
            can_undo_import: false,
            ..ManagerScenesView::default()
        };
        absorb_view(&mut state, view, 1, Instant::now());
        assert!(state.undo.is_none());
        // 膠囊還在時宿主撤回（逾時或桌面又變了）：下一次同步就收起
        let mut state = SceneUiState::default();
        let armed = ManagerScenesView {
            revision: 1,
            message: Some((
                1,
                ManagerSceneMessage::Deleted {
                    name: "工作".into(),
                },
            )),
            can_undo_delete: true,
            ..ManagerScenesView::default()
        };
        absorb_view(&mut state, armed, 1, Instant::now());
        assert!(state.undo.is_some());
        let revoked = ManagerScenesView {
            revision: 2,
            ..ManagerScenesView::default()
        };
        absorb_view(&mut state, revoked, 1, Instant::now());
        assert!(state.undo.is_none());
    }

    #[test]
    fn default_names_skip_taken_ones() {
        assert_eq!(default_scene_name(&[]), "情境 1");
        let rows = vec![row("a", "情境 2", false)];
        assert_eq!(default_scene_name(&rows), "情境 3");
        assert_eq!(SHEET_CHOICES[0], ManagerImportChoice::ReplaceDesktop);
    }

    #[test]
    fn an_empty_view_can_add_a_scene() {
        let view = ManagerScenesView::default();
        assert!(view.scenes.is_empty() && view.can_add && !view.busy);
    }
}
