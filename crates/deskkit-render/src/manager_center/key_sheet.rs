//! 貼上 API 金鑰的工作表：服務名稱、一個遮罩的輸入欄、「在瀏覽器建立金鑰」、需要的最小權限與「加入」。
//!
//! 金鑰只存在原生輸入欄裡：畫面狀態只記得有幾個字，送出時直接交給宿主（[`SecretText`]），關閉時清空。
//! 檢查與保存都由宿主進行；加入之後不再顯示，只能更換或移除。

#![allow(unsafe_code)] // Direct2D 繪圖邊界

use deskkit_common::account_services::{self, AccountService};
use deskkit_common::{SecretText, ThemeMode};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::ID2D1DeviceContext;
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;

use super::accounts::{
    self, AccountHit, AccountRow, CONFIRM_W, FIELD_BOX_H, ManagerAccountAction, ManagerKeyCheck,
    ManagerKeyState,
};
use super::{
    ButtonKind, CAPTION_LINE_H, CONTROL_H, HitId, HitZone, InlineEditState,
    MANAGER_FIRST_WIDGET_TAB, MANAGER_RADIUS_DIP, ManagerColors, ManagerUiState, SHEET_FOOTER_H,
    SHEET_MARGIN_Y, SHEET_PAD, SheetGeom, WindowRuntime, a11y, button_width, draw_mac_button,
    draw_ui_paragraph_top, measure_paragraph_lines, paint_sheet_backdrop, search_field,
};
use crate::RenderError;

/// 輸入欄的識別碼。
const KEY_EDIT: &str = "account:key";
/// 金鑰的長度上限；更長的內容一定不是金鑰。
const MAX_KEY_CHARS: usize = 512;
/// 畫面上最多畫幾個點。
const MAX_DOTS: usize = 40;

const FIELD_LABEL: &str = "API 金鑰";
const FIELD_HINT: &str = "貼上 API 金鑰";
const CREATE_KEY: &str = "在瀏覽器建立金鑰";
const CHECKING: &str = "正在檢查金鑰…";

/// 工作表進行到哪裡。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    /// 等使用者貼上
    Enter,
    Checking,
    /// 沒有加入的原因
    Refused(String),
}

/// 顯示中的金鑰工作表。
#[derive(Debug, Clone)]
pub(super) struct KeySheet {
    instance_key: String,
    service: &'static AccountService,
    /// 已經有金鑰：這次是更換
    replace: bool,
    phase: Phase,
    /// 關閉後焦點回到哪裡
    origin: AccountHit,
    /// 開啟時已經有的檢查結果，不屬於這一次
    seen: u64,
}

impl KeySheet {
    /// 輸入欄可以使用（檢查進行中不能改）。
    pub(super) fn accepts_input(&self) -> bool {
        self.phase != Phase::Checking
    }

    pub(super) fn is_checking(&self) -> bool {
        self.phase == Phase::Checking
    }

    fn title(&self) -> String {
        let name = self.service.name;
        if self.replace {
            format!("更換 {name} 的金鑰")
        } else {
            format!("加入 {name}")
        }
    }

    const fn intro(&self) -> &'static str {
        if self.replace {
            "新的金鑰檢查通過後，才會取代目前保存的金鑰。"
        } else {
            "DeskKit 只用金鑰讀取用量。它會加密保存在這台電腦，之後不會再顯示。"
        }
    }

    const fn accept_label(&self) -> &'static str {
        if self.replace { "更換" } else { "加入" }
    }

    /// 輸入欄下方的一行：檢查結果，平常是這個服務有沒有實測過。
    fn note(&self) -> &str {
        match &self.phase {
            Phase::Enter if self.service.untested => account_services::UNTESTED,
            Phase::Enter => "",
            Phase::Checking => CHECKING,
            Phase::Refused(text) => text,
        }
    }

    fn advice(&self) -> &'static str {
        self.service.key.map_or("", |key| key.advice)
    }

    /// 朗讀用的說明。
    pub(super) fn spoken(&self) -> (String, String) {
        let help = [self.intro(), self.advice(), self.note()];
        (self.title(), help.join("\n"))
    }
}

/// 列內編輯是否為金鑰。
pub(super) fn is_key_edit(edit: &InlineEditState) -> bool {
    edit.key == KEY_EDIT
}

/// 畫面狀態只留下字數，不留內容。
pub(super) fn dots(text: &str) -> String {
    "•".repeat(text.trim().chars().count().min(MAX_DOTS))
}

fn new_edit(w_idx: usize, draft: String) -> InlineEditState {
    InlineEditState {
        w_idx,
        key: KEY_EDIT.to_string(),
        sensitive: true,
        revealed: false,
        draft,
        field_rect: None,
        scene: None,
    }
}

fn new_sheet(
    ui: &ManagerUiState,
    w_idx: usize,
    service: &'static AccountService,
    origin: AccountHit,
) -> Option<KeySheet> {
    let entry = ui.widgets.get(w_idx)?;
    let package = &entry.manifest.widget.id;
    Some(KeySheet {
        instance_key: entry.instance_key.clone(),
        service,
        replace: ui.accounts.is_linked(package, service.id),
        phase: Phase::Enter,
        origin,
        seen: ui.accounts.key_check().map_or(0, |check| check.id),
    })
}

impl WindowRuntime<'_, '_> {
    /// 開啟貼上金鑰的工作表。
    pub(super) fn open_key_sheet(
        &mut self,
        hwnd: HWND,
        w_idx: usize,
        service: &'static AccountService,
        origin: AccountHit,
    ) {
        let Some(sheet) = new_sheet(&self.ui, w_idx, service, origin) else {
            return;
        };
        self.cancel_inline_edit(hwnd);
        self.ui.accounts.key = Some(sheet);
        self.open_key_field(hwnd);
    }

    pub(super) fn open_key_field(&mut self, hwnd: HWND) {
        let Some(w_idx) = self.key_widget() else {
            return;
        };
        if self.ui.inline_edit.as_ref().is_some_and(is_key_edit) {
            // 還在編輯：保留已經貼上的內容，只把鍵盤焦點放回去
            self.redraw(hwnd);
            if let Some(field) = self
                .inline_field
                .as_ref()
                .filter(|_| self.ui.inline_visible)
            {
                field.focus();
                field.select_all();
            }
            return;
        }
        self.begin_inline_edit(
            hwnd,
            new_edit(w_idx, String::new()),
            FIELD_LABEL,
            FIELD_HINT,
        );
        if let Some(field) = self.inline_field.as_ref() {
            field.set_max_chars(MAX_KEY_CHARS);
        }
    }

    fn key_widget(&self) -> Option<usize> {
        let sheet = self.ui.accounts.key.as_ref()?;
        let mut widgets = self.ui.widgets.iter();
        widgets.position(|w| w.instance_key == sheet.instance_key)
    }

    /// 「加入」或在輸入欄按 Enter：交給宿主檢查。
    pub(super) fn submit_key(&mut self, hwnd: HWND) {
        let Some(w_idx) = self.key_widget() else {
            return;
        };
        let secret = match (self.inline_field.as_ref(), self.ui.inline_edit.as_ref()) {
            (Some(field), _) => SecretText::new(field.text()),
            (None, Some(edit)) => SecretText::new(edit.draft.clone()),
            (None, None) => return,
        };
        let Some(sheet) = self.ui.accounts.key.as_mut() else {
            return;
        };
        if secret.is_blank() || sheet.phase == Phase::Checking {
            return;
        }
        sheet.phase = Phase::Checking;
        let service = sheet.service.id;
        search_field::focus_window(hwnd);
        self.send_key(w_idx, service, secret);
        let _ = self.poll_accounts(hwnd);
    }

    /// 「在瀏覽器建立金鑰」：由宿主開啟服務自己的頁面。
    pub(super) fn open_key_page(&mut self) {
        if let (Some(w_idx), Some(sheet)) = (self.key_widget(), self.ui.accounts.key.as_ref()) {
            let service = sheet.service.id;
            self.send_account(w_idx, Some(service), ManagerAccountAction::OpenKeyPage);
        }
    }

    /// 關閉工作表並清空輸入欄；檢查還在進行時一併放棄。
    pub(super) fn close_key_sheet(&mut self, hwnd: HWND, focus: Option<AccountHit>) {
        let w_idx = self.key_widget();
        let Some(sheet) = self.ui.accounts.key.take() else {
            return;
        };
        if self.ui.inline_edit.as_ref().is_some_and(is_key_edit) {
            self.ui.inline_edit = None;
        }
        if let Some(field) = self.inline_field.as_mut() {
            field.set_text("");
            field.set_max_chars(0);
            field.hide();
        }
        self.ui.inline_visible = false;
        search_field::focus_window(hwnd);
        let Some(w_idx) = w_idx else { return };
        if sheet.phase == Phase::Checking {
            let service = sheet.service.id;
            self.send_account(w_idx, Some(service), ManagerAccountAction::CancelKey);
        }
        let hit = focus.unwrap_or(sheet.origin);
        let key = a11y::hit_key(&HitId::Account(w_idx, hit));
        self.ui.focus.set(Some(key));
    }

    /// 宿主檢查完了：加入成功就關閉，沒有加入就說明原因並讓使用者改。
    pub(super) fn follow_key_check(&mut self, hwnd: HWND) -> bool {
        let Some(sheet) = self.ui.accounts.key.as_ref().filter(|s| !s.accepts_input()) else {
            return false;
        };
        let seen = sheet.seen;
        let service = sheet.service.id;
        let check = self.ui.accounts.key_check();
        let Some(ManagerKeyCheck { id, state, .. }) = check
            .filter(|c| c.id > seen && c.service == service)
            .cloned()
        else {
            return false;
        };
        match state {
            ManagerKeyState::Checking => return false,
            ManagerKeyState::Added => {
                // 已經結束，不必再取消
                if let Some(sheet) = self.ui.accounts.key.as_mut() {
                    sheet.phase = Phase::Enter;
                }
                let row = AccountRow::Service(service.to_string());
                self.close_key_sheet(hwnd, Some(AccountHit::More(row)));
            }
            ManagerKeyState::Refused(text) => {
                if let Some(sheet) = self.ui.accounts.key.as_mut() {
                    sheet.phase = Phase::Refused(text);
                    sheet.seen = id;
                }
                self.open_key_field(hwnd);
            }
        }
        true
    }

    /// 在輸入欄按 Tab：移到旁邊的按鈕。
    pub(super) fn tab_key_field(&mut self, hwnd: HWND, backward: bool) {
        search_field::focus_window(hwnd);
        let field = a11y::hit_key(&HitId::Account(0, AccountHit::KeyField));
        self.ui.focus.set(Some(field));
        self.handle_nav_key(hwnd, super::NavKey::Tab { shift: backward }, false);
    }
}

/// 預覽：工作表的一種狀態。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerPreviewKey {
    /// 服務識別碼
    pub service: String,
    /// 已經貼上的字數
    pub typed: usize,
    /// 檢查中，或沒有加入的原因
    pub state: Option<ManagerKeyState>,
}

pub(super) fn apply_preview(ui: &mut ManagerUiState, w_idx: usize, preview: &ManagerPreviewKey) {
    let service = ui
        .widgets
        .get(w_idx)
        .and_then(|entry| accounts::group_of(entry)?.service(&preview.service));
    let Some(mut sheet) = service.and_then(|s| new_sheet(ui, w_idx, s, AccountHit::Add)) else {
        return;
    };
    sheet.phase = match preview.state.clone() {
        Some(ManagerKeyState::Checking) => Phase::Checking,
        Some(ManagerKeyState::Refused(text)) => Phase::Refused(text),
        _ => Phase::Enter,
    };
    ui.inline_edit = Some(new_edit(w_idx, dots(&"x".repeat(preview.typed))));
    ui.accounts.key = Some(sheet);
}

/// 金鑰工作表。
///
/// # Safety
/// 呼叫端確保位於有效 Direct2D `BeginDraw`/`EndDraw` 期間。
#[allow(clippy::cast_precision_loss, clippy::too_many_lines)] // 依序畫標題、輸入欄、說明與按鈕
pub(super) unsafe fn paint(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    colors: &ManagerColors,
    ui: &mut ManagerUiState,
) -> Result<(), RenderError> {
    let Some(sheet) = ui.accounts.key.clone() else {
        return Ok(());
    };
    let (win_w, win_h) = (ui.window_width_dip, ui.window_height_dip);
    let width = CONFIRM_W.min(win_w - 32.0);
    let text_w = width - 2.0 * SHEET_PAD;
    let title = sheet.title();
    let title_h =
        22.0 * super::measure_wrapped_lines(dwrite, &title, 15.0, 600, text_w).clamp(1, 2) as f32;
    let height_of =
        |text: &str| CAPTION_LINE_H * measure_paragraph_lines(dwrite, text, 12.0, text_w) as f32;
    let (intro, note, advice) = (sheet.intro(), sheet.note(), sheet.advice());
    let (intro_h, note_h, advice_h) = (
        height_of(intro),
        height_of(note).max(CAPTION_LINE_H),
        height_of(advice),
    );
    let height = 20.0
        + title_h
        + 2.0
        + intro_h
        + 12.0
        + FIELD_BOX_H
        + 6.0
        + note_h
        + 8.0
        + advice_h
        + 10.0
        + SHEET_FOOTER_H;
    let left = (win_w - width) * 0.5;
    let top = ((win_h - height) * 0.5).max(SHEET_MARGIN_Y);
    let geom = SheetGeom {
        left,
        right: left + width,
        top,
        bottom: top + height,
        text_l: left + SHEET_PAD,
        text_r: left + width - SHEET_PAD,
        list_view: 0.0,
        list_full: 0.0,
    };
    let corner = if ui.window_maximized {
        0.0
    } else {
        MANAGER_RADIUS_DIP
    };
    let light = matches!(ui.theme, ThemeMode::Light);
    let block = |y: f32, h: f32| D2D_RECT_F {
        left: geom.text_l,
        top: y,
        right: geom.text_r,
        bottom: y + h,
    };
    let w_idx = ui.active_tab.saturating_sub(MANAGER_FIRST_WIDGET_TAB);
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        paint_sheet_backdrop(ctx, &geom, win_w, win_h, corner, light, colors)?;
        ui.hits.clear();
        let mut y = top + 20.0;
        super::draw_ui_text_in(
            ctx,
            dwrite,
            &title,
            super::TextStyle {
                size: 15.0,
                weight: 600,
                align: 0,
                wrap: true,
                top: false,
            },
            block(y, title_h),
            colors.text_primary,
        )?;
        let title_rect = block(y, title_h);
        y += title_h + 2.0;
        let muted = colors.text_secondary;
        draw_ui_paragraph_top(ctx, dwrite, intro, 12.0, block(y, intro_h + 2.0), muted)?;
        y += intro_h + 12.0;
        let field = block(y, FIELD_BOX_H);
        accounts::paint_field_box(
            (ctx, dwrite, colors),
            ui,
            HitId::Account(w_idx, AccountHit::KeyField),
            ("", FIELD_HINT),
            field,
        )?;
        y += FIELD_BOX_H + 6.0;
        let refused = matches!(sheet.phase, Phase::Refused(_));
        let ink = if refused { colors.danger_text } else { muted };
        draw_ui_paragraph_top(ctx, dwrite, note, 12.0, block(y, note_h + 2.0), ink)?;
        let note_rect = block(y, note_h);
        y += note_h + 8.0;
        draw_ui_paragraph_top(
            ctx,
            dwrite,
            advice,
            12.0,
            block(y, advice_h + 2.0),
            colors.text_primary,
        )?;
        let btn_top = geom.bottom - SHEET_FOOTER_H + (SHEET_FOOTER_H - CONTROL_H) * 0.5;
        let typed = ui.inline_edit.as_ref();
        let ready =
            sheet.accepts_input() && typed.is_some_and(|e| is_key_edit(e) && !e.draft.is_empty());
        let mut right = geom.text_r;
        let accept = if ready {
            ButtonKind::Primary
        } else {
            ButtonKind::Disabled
        };
        for (hit, label, kind) in [
            (AccountHit::Confirm(true), sheet.accept_label(), accept),
            (AccountHit::Confirm(false), "取消", ButtonKind::Normal),
        ] {
            let w = button_width(dwrite, label).max(76.0);
            let rect = D2D_RECT_F {
                left: right - w,
                top: btn_top,
                right,
                bottom: btn_top + CONTROL_H,
            };
            let id = HitId::Account(w_idx, hit);
            let hovered = ui.hovered.as_ref() == Some(&id);
            draw_mac_button(ctx, dwrite, rect, label, kind, hovered, colors)?;
            if kind != ButtonKind::Disabled {
                ui.hits.push(HitZone { id, rect });
            }
            right = rect.left - 10.0;
        }
        let rect = D2D_RECT_F {
            left: geom.text_l,
            top: btn_top,
            right: geom.text_l + button_width(dwrite, CREATE_KEY),
            bottom: btn_top + CONTROL_H,
        };
        let id = HitId::Account(w_idx, AccountHit::KeyPage);
        let hovered = ui.hovered.as_ref() == Some(&id);
        draw_mac_button(
            ctx,
            dwrite,
            rect,
            CREATE_KEY,
            ButtonKind::Normal,
            hovered,
            colors,
        )?;
        ui.hits.push(HitZone { id, rect });
        ui.info_zones = vec![a11y::InfoZone {
            key: "account-sheet:title".to_string(),
            name: title,
            help: format!("{intro}\n{advice}"),
            rect: accounts::to_focus(title_rect),
            live: false,
        }];
        if !note.is_empty() {
            ui.info_zones.push(a11y::InfoZone {
                key: "account-sheet:note".to_string(),
                name: note.to_string(),
                help: String::new(),
                rect: accounts::to_focus(note_rect),
                live: true,
            });
        }
    }
    Ok(())
}
