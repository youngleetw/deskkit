//! 小工具庫的搜尋欄：原生 `EDIT` 子視窗（輸入法、剪貼簿、選取與螢幕閱讀器的文字模式都由系統處理）。
//!
//! - 管理中心的內容畫在 `Windows.UI.Composition` 的視覺物件上，視覺物件位於子視窗**下方**；父視窗是
//!   `WS_EX_NOREDIRECTIONBITMAP`，一般子視窗沒有可畫的表面，因此搜尋欄是**分層子視窗**
//!   （`WS_EX_LAYERED`，不透明度 255），擁有自己的重導向表面。
//! - 外框、圓角、放大鏡與焦點外框由管理中心自繪；`EDIT` 本身無邊框，只佔文字區，底色與自繪的欄位底色一致
//!   （`WM_CTLCOLOREDIT`）。字型為 `Microsoft JhengHei UI`，依視窗 DPI 換算像素高度。
//! - 子類別化只攔截 Tab／Shift+Tab、Esc、Enter 與 ↓：轉成 [`WM_APP_SEARCH_KEY`] 交給管理中心處理
//!   （移動焦點、清除搜尋），其餘按鍵與輸入法訊息全部交給系統。

#![allow(unsafe_code)]

use deskkit_common::ColorRgba;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush,
    DEFAULT_CHARSET, DRAW_TEXT_FORMAT, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteObject,
    DrawTextW, EndPaint, FF_DONTCARE, FW_NORMAL, FillRect, GetDC, GetTextMetricsW, HBRUSH, HDC,
    HFONT, HGDIOBJ, InvalidateRect, OUT_DEFAULT_PRECIS, PAINTSTRUCT, ReleaseDC, SelectObject,
    SetBkColor, SetBkMode, SetTextColor, TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{
    CLSID_AccPropServices, IAccPropServices, IRawElementProviderSimple, PROPID_ACC_NAME,
    UiaReturnRawElementProvider, UiaRootObjectId,
};
use windows::Win32::UI::Input::Ime::{
    GCS_COMPSTR, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, SetFocus, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    BS_FLAT, CreateWindowExW, DestroyWindow, ES_AUTOHSCROLL, GWLP_USERDATA, GetClientRect,
    GetQueueStatus, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, HMENU, LWA_ALPHA,
    PostMessageW, QS_INPUT, SW_HIDE, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SendMessageW, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    ShowWindow, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CHAR, WM_ERASEBKGND, WM_GETOBJECT,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_PAINT, WM_SETFONT, WS_CHILD, WS_EX_LAYERED,
};
use windows::core::{HSTRING, PCWSTR, w};

/// 搜尋欄攔截的按鍵轉給管理中心的訊息（`wParam` = 虛擬鍵碼，`lParam` = 是否按住 Shift）。
pub const WM_APP_SEARCH_KEY: u32 = WM_APP + 0x0152;
/// 搜尋欄收到 UI Automation 的 `WM_GETOBJECT` 時轉給管理中心（`wParam` 原樣，`lParam` = 搜尋欄視窗代碼）；
/// 回傳 0 表示管理中心沒有接手。
pub const WM_APP_SEARCH_GETOBJECT: u32 = WM_APP + 0x0153;
/// `EDIT` 的通知碼（`WM_COMMAND` 的高位字）。
pub const EN_SETFOCUS: u32 = 0x0100;
/// 失去焦點。
pub const EN_KILLFOCUS: u32 = 0x0200;
/// 內容改變。
pub const EN_CHANGE: u32 = 0x0300;
/// `WM_CTLCOLOREDIT`：父視窗決定 `EDIT` 的文字與底色。
pub const WM_CTLCOLOREDIT: u32 = 0x0133;
/// `EM_SETCUEBANNER`（Common Controls 6）：空白時的提示文字。
const EM_SETCUEBANNER: u32 = 0x1501;
/// `EM_SETMARGINS` 與左右邊界旗標。
const EM_SETMARGINS: u32 = 0x00D3;
const EC_LEFTMARGIN_RIGHTMARGIN: usize = 0x0001 | 0x0002;
/// `EM_SETSEL`：選取範圍（0, -1 = 全選）。
const EM_SETSEL: u32 = 0x00B1;
/// 子視窗識別碼（`WM_COMMAND` 的低位字）。
const SEARCH_CONTROL_ID: usize = 0x05EA;
/// 子類別化識別碼。
const SUBCLASS_ID: usize = 0x05EA;
/// 清除按鈕的子類別化識別碼（與搜尋欄的 0x05EA 錯開）。
const CLEAR_SUBCLASS_ID: usize = 0x05EC;
/// 清除按鈕的字形：`×`（U+00D7）的 UTF-16 NUL 終止序列。
const CLEAR_GLYPH: [u16; 2] = [0x00D7, 0];

thread_local! {
    /// 清除按鈕字形共用的 GDI 字型控制代碼（`apply_style` 寫入、子類別程序 `WM_PAINT` 讀取）。
    static CLEAR_FONT: std::cell::RefCell<Option<HFONT>> = const { std::cell::RefCell::new(None) };
}
/// `OBJID_CLIENT` 與 `CHILDID_SELF`（`IAccPropServices` 註記用）。
const OBJID_CLIENT: u32 = 0xFFFF_FFFC;
const CHILDID_SELF: u32 = 0;

/// `ColorRgba`（不透明）→ GDI 的 `COLORREF`（0x00BBGGRR）。
fn to_colorref(c: ColorRgba) -> COLORREF {
    let ch = |v: f32| -> u32 {
        // 0..=255 範圍內，轉型不會截斷或變號
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let b = (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        b
    };
    COLORREF(ch(c.r) | (ch(c.g) << 8) | (ch(c.b) << 16))
}

/// 文字色先與底色混合（`EDIT` 不支援半透明文字）。
fn flatten(text: ColorRgba, background: ColorRgba) -> ColorRgba {
    let a = text.a.clamp(0.0, 1.0);
    ColorRgba::new(
        text.r * a + background.r * (1.0 - a),
        text.g * a + background.g * (1.0 - a),
        text.b * a + background.b * (1.0 - a),
        1.0,
    )
}

/// 外觀（字級、底色、文字色）；改變時才重建 GDI 物件。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SearchStyle {
    /// 字型像素高度（em 高度，負值傳給 `CreateFontW`）
    pub font_px: i32,
    /// 底色（不透明）
    pub background: ColorRgba,
    /// 文字色
    pub text: ColorRgba,
}

/// 原生搜尋欄。
pub struct SearchField {
    hwnd: HWND,
    /// 清除按鈕（M02-⑤）：欄位有文字時顯示，點擊即清空並觸發 `EN_CHANGE`。
    clear_btn: HWND,
    font: HFONT,
    brush: HBRUSH,
    style: Option<SearchStyle>,
    text_color: COLORREF,
    back_color: COLORREF,
    line_px: i32,
    visible: bool,
}

/// 子類別程序：攔截焦點移動與清除用的按鍵，轉給父視窗；其餘交給 `EDIT`。
unsafe extern "system" fn search_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    parent: usize,
) -> LRESULT {
    let vk = u16::try_from(wparam.0).unwrap_or(0);
    let intercepted = [VK_TAB.0, VK_ESCAPE.0, VK_RETURN.0, VK_DOWN.0];
    // SAFETY: 由系統以有效的視窗代碼呼叫；`parent` 為建立時傳入的管理中心視窗代碼；
    // `himc` 由 `ImmGetContext` 取得並在同區塊以 `ImmReleaseContext` 釋放配對。
    unsafe {
        if msg == WM_KEYDOWN && intercepted.contains(&vk) {
            // IME 組字中（注音／倉頡）：Enter／Esc／Tab／↓ 是組字確認／取消鍵，
            // 攔截會使 EDIT 不轉金鑰給 IME（跳過 ImmGenerateMessage），
            // 組字字元來不及提交到搜尋欄。
            let himc = ImmGetContext(hwnd);
            if !himc.is_invalid() {
                let composing = ImmGetCompositionStringW(himc, GCS_COMPSTR, None, 0) > 0;
                let _ = ImmReleaseContext(hwnd, himc);
                if composing {
                    return DefSubclassProc(hwnd, msg, wparam, lparam);
                }
            }
            let shift = GetKeyState(i32::from(VK_SHIFT.0)) < 0;
            let _ = PostMessageW(
                Some(HWND(parent as *mut _)),
                WM_APP_SEARCH_KEY,
                wparam,
                LPARAM(isize::from(shift)),
            );
            return LRESULT(0);
        }
        // UI Automation 查詢這個子視窗：交給管理中心回傳代管它的節點（同一個元素，不重複出現）
        #[allow(clippy::cast_possible_truncation)]
        if msg == WM_GETOBJECT && lparam.0 as i32 == UiaRootObjectId {
            let answered = SendMessageW(
                HWND(parent as *mut _),
                WM_APP_SEARCH_GETOBJECT,
                Some(wparam),
                Some(LPARAM(hwnd.0 as isize)),
            );
            if answered.0 != 0 {
                return answered;
            }
        }
        // 對應的 WM_CHAR（\t、Esc、\r）不交給 EDIT：否則會發出提示音
        if msg == WM_CHAR && matches!(wparam.0, 0x09 | 0x1B | 0x0D) {
            return LRESULT(0);
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }
}

/// 清除按鈕的子類別程序：點擊時清空搜尋欄（`SetWindowTextW` 觸發 `EN_CHANGE`，
/// 管理中心隨之更新並重新排版）；自行繪製 `×` 字形。`parent` 為搜尋欄
/// `EDIT` 的視窗代碼（建立時經 dwRefData 傳入）。
///
/// # Safety
/// 由系統以有效的視窗代碼於分派程序階段呼叫。
unsafe extern "system" fn clear_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    parent: usize,
) -> LRESULT {
    // SAFETY: `hwnd`/`parent` 為有效視窗代碼；`wparam`/`lparam` 由系統依訊息帶入。
    unsafe {
        if msg == WM_LBUTTONDOWN {
            let _ = SetWindowTextW(HWND(parent as *mut _), w!(""));
            return LRESULT(0);
        }
        if msg == WM_ERASEBKGND {
            return LRESULT(1);
        }
        if msg == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &raw mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &raw mut rc);
            // 字形與底色由 `apply_style` 打包進 GWLP_USERDATA（低 32 位元＝字形、高 32 位元＝底色）。
            let packed = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            let mask = 0x00FF_FFFF;
            let glyph = COLORREF(u32::try_from(packed & mask).unwrap_or(0));
            let back = COLORREF(u32::try_from((packed >> 32) & mask).unwrap_or(0));
            let brush = CreateSolidBrush(back);
            if !brush.is_invalid() {
                let _ = FillRect(hdc, &raw const rc, brush);
                let _ = DeleteObject(HGDIOBJ(brush.0));
            }
            let _ = SetBkMode(hdc, TRANSPARENT);
            let _ = SetTextColor(hdc, glyph);
            if let Some(font) = CLEAR_FONT.with(|cell| *cell.borrow()) {
                let _ = SelectObject(hdc, HGDIOBJ(font.0));
            }
            let mut glyph_text = CLEAR_GLYPH;
            let _ = DrawTextW(
                hdc,
                &mut glyph_text,
                &raw mut rc,
                DRAW_TEXT_FORMAT(DT_CENTER.0 | DT_VCENTER.0 | DT_SINGLELINE.0),
            );
            let _ = EndPaint(hwnd, &raw const ps);
            return LRESULT(0);
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }
}

impl SearchField {
    /// 在 `parent` 內建立（先隱藏，由 [`Self::place`] 定位並顯示）。失敗時回傳 `None`（小工具庫仍可瀏覽，只是不能搜尋）。
    pub fn create(parent: HWND, accessible_name: &str) -> Option<Self> {
        // SAFETY: `parent` 為存活中的管理中心視窗；建立的子視窗在 `Drop` 時銷毀。
        unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WINDOW_EX_STYLE(0),
                w!("EDIT"),
                PCWSTR::null(),
                WS_CHILD | WINDOW_STYLE(u32::try_from(ES_AUTOHSCROLL).unwrap_or(0x80)),
                0,
                0,
                10,
                10,
                Some(parent),
                Some(HMENU(SEARCH_CONTROL_ID as *mut _)),
                Some(instance.into()),
                None,
            )
            .ok()?;
            // 分層子視窗：完全不透明，有自己的重導向表面（父視窗沒有）
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            let _ = SetWindowSubclass(
                hwnd,
                Some(search_subclass_proc),
                SUBCLASS_ID,
                parent.0 as usize,
            );
            let cue: Vec<u16> = "搜尋".encode_utf16().chain(std::iter::once(0)).collect();
            // wParam = TRUE：擁有焦點時仍顯示提示（macOS 慣例）
            let _ = SendMessageW(
                hwnd,
                EM_SETCUEBANNER,
                Some(WPARAM(1)),
                Some(LPARAM(cue.as_ptr() as isize)),
            );
            let _ = SendMessageW(
                hwnd,
                EM_SETMARGINS,
                Some(WPARAM(EC_LEFTMARGIN_RIGHTMARGIN)),
                Some(LPARAM(0)),
            );
            set_accessible_name(hwnd, accessible_name);
            // 清除按鈕（M02-⑤）：扁平樣式、分層（與 EDIT 相同重導向表面）、
            // 子類別化時以 dwRefData 帶入 EDIT 的視窗代碼（子類別程序的 `parent`）。
            let clear_btn = CreateWindowExW(
                WS_EX_LAYERED | WINDOW_EX_STYLE(0),
                w!("BUTTON"),
                PCWSTR::null(),
                WS_CHILD | WINDOW_STYLE(u32::try_from(BS_FLAT).unwrap_or(0x8000)),
                0,
                0,
                10,
                10,
                Some(parent),
                None,
                Some(instance.into()),
                None,
            )
            .ok()?;
            let _ = SetLayeredWindowAttributes(clear_btn, COLORREF(0), 255, LWA_ALPHA);
            let _ = SetWindowSubclass(
                clear_btn,
                Some(clear_subclass_proc),
                CLEAR_SUBCLASS_ID,
                hwnd.0 as usize,
            );
            set_accessible_name(clear_btn, "清除搜尋");
            Some(Self {
                hwnd,
                clear_btn,
                font: HFONT::default(),
                brush: HBRUSH::default(),
                style: None,
                text_color: COLORREF(0),
                back_color: COLORREF(0x00FF_FFFF),
                line_px: 18,
                visible: false,
            })
        }
    }

    /// 供父視窗無鎖回應 `WM_CTLCOLOREDIT` 使用的唯讀色彩快照 `(hwnd, text_color, back_color, brush)`（對應 P0-2）。
    #[must_use]
    pub fn color_snapshot(&self) -> (isize, u32, u32, isize) {
        (
            self.hwnd_value(),
            self.text_color.0,
            self.back_color.0,
            self.brush.0 as isize,
        )
    }

    /// 視窗代碼（UI Automation 代管與比對 `WM_COMMAND` 來源用）。
    pub fn hwnd_value(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// 是否為這個搜尋欄的視窗代碼。
    pub fn is(&self, hwnd_value: isize) -> bool {
        self.hwnd_value() == hwnd_value
    }

    /// 套用外觀（字級或顏色改變時重建字型與筆刷）。
    pub fn apply_style(&mut self, style: SearchStyle) {
        if self.style == Some(style) {
            return;
        }
        // SAFETY: 舊的 GDI 物件在換上新物件後才刪除；`self.hwnd` 有效。
        unsafe {
            if self.style.map(|s| s.font_px) != Some(style.font_px) {
                // M02-⑤：與 D2D 字族選擇統一 —— 13 DIP 換算回字體系統的 DIP 後查詢共用字族；
                // 查詢不到（字體系統未初始化）時沿用原字族。
                #[allow(clippy::cast_precision_loss)]
                let scale = style.font_px as f32 / 13.0;
                let family = super::ui_family_for_font_px(style.font_px, scale)
                    .unwrap_or_else(|| "Microsoft JhengHei UI".to_string());
                let family_w = HSTRING::from(family.as_str());
                let font = CreateFontW(
                    -style.font_px.max(6),
                    0,
                    0,
                    0,
                    i32::try_from(FW_NORMAL.0).unwrap_or(400),
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    u32::from(FF_DONTCARE.0),
                    PCWSTR(family_w.as_ptr()),
                );
                if !font.is_invalid() {
                    let _ = SendMessageW(
                        self.hwnd,
                        WM_SETFONT,
                        Some(WPARAM(font.0 as usize)),
                        Some(LPARAM(1)),
                    );
                    // 清除按鈕共用同一字型（M02-⑤）。
                    CLEAR_FONT.with(|cell| cell.borrow_mut().replace(font));
                    let _ = SendMessageW(
                        self.clear_btn,
                        WM_SETFONT,
                        Some(WPARAM(font.0 as usize)),
                        Some(LPARAM(1)),
                    );
                    let old = std::mem::replace(&mut self.font, font);
                    if !old.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ(old.0));
                    }
                    self.line_px =
                        measure_line_px(self.hwnd, self.font).unwrap_or(style.font_px + 6);
                }
            }
            let background = ColorRgba::new(
                style.background.r,
                style.background.g,
                style.background.b,
                1.0,
            );
            self.back_color = to_colorref(background);
            self.text_color = to_colorref(flatten(style.text, background));
            let brush = CreateSolidBrush(self.back_color);
            if !brush.is_invalid() {
                let old = std::mem::replace(&mut self.brush, brush);
                if !old.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(old.0));
                }
            }
            // 清除按鈕的字形/底色打包進 GWLP_USERDATA（低 32 位元＝字形、高 32 位元＝底色）；
            // 字形色為文字色 35% 不透明混合（Quiet Glass 的次要層級）。
            let glyph = to_colorref(flatten(
                ColorRgba::new(style.text.r, style.text.g, style.text.b, 0.35),
                background,
            ));
            let packed = isize::try_from(glyph.0).unwrap_or(0)
                | (isize::try_from(self.back_color.0).unwrap_or(0) << 32);
            let _ = SetWindowLongPtrW(self.clear_btn, GWLP_USERDATA, packed);
            let _ = InvalidateRect(Some(self.clear_btn), None, true);
            let _ = InvalidateRect(Some(self.hwnd), None, true);
        }
        self.style = Some(style);
    }

    /// 一行文字的像素高度（`EDIT` 的高度依此決定，再垂直置中於自繪的欄位內）。
    pub const fn line_px(&self) -> i32 {
        self.line_px
    }

    /// 定位（父視窗用戶區實體像素）並顯示；有文字時顯示清除按鈕並保留右側邊界。
    pub fn place(&mut self, rect: RECT) {
        // SAFETY: `self.hwnd` 與 `self.clear_btn` 有效。
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                rect.left,
                rect.top,
                (rect.right - rect.left).max(1),
                (rect.bottom - rect.top).max(1),
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            // 清除按鈕為邊長約 62% 控制高度的正方形（最小 14 px），右緣留約 28% 高度的間距（M02-⑤）。
            let h = (rect.bottom - rect.top).max(1);
            let w = (rect.right - rect.left).max(1);
            let btn = ((h * 62) / 100).max(14);
            let gap = (h * 28) / 100;
            if GetWindowTextLengthW(self.hwnd) > 0 {
                let _ = SetWindowPos(
                    self.clear_btn,
                    Some(self.hwnd),
                    rect.right - gap - btn,
                    rect.top + (h - btn) / 2,
                    btn,
                    btn,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                let _ = SendMessageW(
                    self.hwnd,
                    EM_SETMARGINS,
                    Some(WPARAM(EC_LEFTMARGIN_RIGHTMARGIN)),
                    Some(LPARAM((w as isize) << 16)),
                );
            } else {
                let _ = SetWindowPos(
                    self.clear_btn,
                    Some(self.hwnd),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_HIDEWINDOW,
                );
                let _ = SendMessageW(
                    self.hwnd,
                    EM_SETMARGINS,
                    Some(WPARAM(EC_LEFTMARGIN_RIGHTMARGIN)),
                    Some(LPARAM(0)),
                );
            }
        }
        self.visible = true;
    }

    /// 隱藏（切到其他分頁或同意面板開啟時）。
    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        // SAFETY: `self.hwnd` 與 `self.clear_btn` 有效。
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            let _ = ShowWindow(self.clear_btn, SW_HIDE);
        }
        self.visible = false;
    }

    /// 是否顯示中。
    pub const fn visible(&self) -> bool {
        self.visible
    }

    /// 是否擁有鍵盤焦點。
    pub fn has_focus(&self) -> bool {
        // SAFETY: 純查詢。
        unsafe { GetFocus() == self.hwnd }
    }

    /// 取得鍵盤焦點。
    pub fn focus(&self) {
        // SAFETY: `self.hwnd` 有效且與呼叫端同一執行緒。
        unsafe {
            let _ = SetFocus(Some(self.hwnd));
        }
    }

    /// 全選內容（以鍵盤進入時，直接輸入即取代原本的搜尋）。
    pub fn select_all(&self) {
        // SAFETY: `self.hwnd` 有效。
        unsafe {
            let _ = SendMessageW(self.hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
    }

    /// 目前內容。
    pub fn text(&self) -> String {
        // SAFETY: 緩衝區長度為文字長度 + 1（結尾 NUL）。
        unsafe {
            let len = usize::try_from(GetWindowTextLengthW(self.hwnd)).unwrap_or(0);
            let mut buf = vec![0u16; len + 1];
            let copied = usize::try_from(GetWindowTextW(self.hwnd, &mut buf)).unwrap_or(0);
            String::from_utf16_lossy(buf.get(..copied).unwrap_or_default())
        }
    }

    /// 清除內容（會送出 `EN_CHANGE`）。
    pub fn clear(&self) {
        // SAFETY: `self.hwnd` 有效；空字串以 NUL 結尾。
        unsafe {
            let _ = SetWindowTextW(self.hwnd, w!(""));
        }
    }

    /// 把在管理中心按下的字元轉給搜尋欄（直接打字即開始搜尋）。
    pub fn forward_char(&self, wparam: WPARAM, lparam: LPARAM) {
        // SAFETY: `self.hwnd` 有效。
        unsafe {
            let _ = SendMessageW(self.hwnd, WM_CHAR, Some(wparam), Some(lparam));
        }
    }

    /// 回應 `WM_CTLCOLOREDIT`：來源是本欄位時設定文字與底色並回傳底色筆刷。
    pub fn ctl_color(&self, hdc: WPARAM, source: LPARAM) -> Option<LRESULT> {
        if source.0 != self.hwnd_value() || self.brush.is_invalid() {
            return None;
        }
        let hdc = HDC(hdc.0 as *mut _);
        // SAFETY: `hdc` 為系統在 `WM_CTLCOLOREDIT` 傳入的有效裝置內容。
        unsafe {
            let _ = SetTextColor(hdc, self.text_color);
            let _ = SetBkColor(hdc, self.back_color);
        }
        Some(LRESULT(self.brush.0 as isize))
    }
}

impl Drop for SearchField {
    fn drop(&mut self) {
        // SAFETY: 先通知 UI Automation 釋放這個子視窗的提供者參考、移除子類別化並銷毀視窗，
        // 再刪除它使用的字型與筆刷。
        unsafe {
            let _ = UiaReturnRawElementProvider(
                self.hwnd,
                WPARAM(0),
                LPARAM(0),
                None::<&IRawElementProviderSimple>,
            );
            let _ = RemoveWindowSubclass(self.hwnd, Some(search_subclass_proc), SUBCLASS_ID);
            let _ = DestroyWindow(self.hwnd);
            let _ =
                RemoveWindowSubclass(self.clear_btn, Some(clear_subclass_proc), CLEAR_SUBCLASS_ID);
            let _ = DestroyWindow(self.clear_btn);
            if !self.font.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.font.0));
            }
            if !self.brush.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.brush.0));
            }
        }
    }
}

/// 字型的行高（像素）。
fn measure_line_px(hwnd: HWND, font: HFONT) -> Option<i32> {
    // SAFETY: 取得的 DC 在函式結束前釋放；選入的字型隨後換回原本的物件。
    unsafe {
        let hdc = GetDC(Some(hwnd));
        if hdc.is_invalid() {
            return None;
        }
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        let mut tm = TEXTMETRICW::default();
        let ok = GetTextMetricsW(hdc, &raw mut tm).as_bool();
        let _ = SelectObject(hdc, old);
        let _ = ReleaseDC(Some(hwnd), hdc);
        ok.then_some(tm.tmHeight)
    }
}

/// 以 `IAccPropServices` 為原生欄位註記名稱（MSAA／UIA 代理讀得到；UIA 另由管理中心的提供者代管）。
fn set_accessible_name(hwnd: HWND, name: &str) {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: COM 由管理中心的執行緒初始化（失敗時略過）；`wide` 在呼叫期間有效。
    unsafe {
        let Ok(services) = CoCreateInstance::<_, IAccPropServices>(
            &CLSID_AccPropServices,
            None,
            CLSCTX_INPROC_SERVER,
        ) else {
            return;
        };
        let _ = services.SetHwndPropStr(
            hwnd,
            OBJID_CLIENT,
            CHILDID_SELF,
            PROPID_ACC_NAME,
            PCWSTR(wide.as_ptr()),
        );
    }
}

/// 把鍵盤焦點還給管理中心視窗（焦點離開搜尋欄時）。
pub fn focus_window(hwnd: HWND) {
    // SAFETY: `hwnd` 為存活中的管理中心視窗。
    unsafe {
        let _ = SetFocus(Some(hwnd));
    }
}

/// 訊息佇列中是否有尚未處理的輸入（產生縮圖的批次之間據此讓出）。
pub fn input_pending() -> bool {
    // SAFETY: 純查詢。
    let status = unsafe { GetQueueStatus(QS_INPUT) };
    (status >> 16) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_convert_to_bgr_colorref_and_flatten_alpha() {
        assert_eq!(
            to_colorref(ColorRgba::new(1.0, 0.0, 0.0, 1.0)).0,
            0x0000_00FF
        );
        assert_eq!(
            to_colorref(ColorRgba::new(0.0, 0.0, 1.0, 1.0)).0,
            0x00FF_0000
        );
        let mixed = flatten(
            ColorRgba::new(0.0, 0.0, 0.0, 0.5),
            ColorRgba::new(1.0, 1.0, 1.0, 1.0),
        );
        assert!((mixed.r - 0.5).abs() < 1e-6 && (mixed.a - 1.0).abs() < f32::EPSILON);
    }
}
