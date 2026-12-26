//! 管理中心列內就地文字編輯欄位（`FP-22` / Wave 4 A3）：
//!
//! 沿用 `search_field` 已驗證的「分層原生 `EDIT` 子視窗（`WS_EX_LAYERED`）」模式：
//! - 完整支援 Windows IME（注音、倉頡）、剪貼簿、選取與高 DPI 縮放，零模態訊息迴圈（輸入期間桌面小工具持續運作）；
//! - 機密設定（API 金鑰、私人訂閱網址等）支援 `EM_SETPASSWORDCHAR` 遮罩顯示與即時明文切換；
//! - 攔截 Enter（儲存）、Esc（取消）與 Tab（切換焦點），透過 [`WM_APP_INLINE_KEY`] 轉交管理中心處理。

#![allow(unsafe_code)]

use deskkit_common::ColorRgba;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DeleteObject, FF_DONTCARE, FW_NORMAL, GetDC, GetTextMetricsW, HBRUSH, HDC, HFONT, HGDIOBJ,
    InvalidateRect, OUT_DEFAULT_PRECIS, ReleaseDC, SelectObject, SetBkColor, SetTextColor,
    TEXTMETRICW,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{CLSID_AccPropServices, IAccPropServices, PROPID_ACC_NAME};
use windows::Win32::UI::Input::Ime::{
    GCS_COMPSTR, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, ES_AUTOHSCROLL, GetWindowTextLengthW, GetWindowTextW, HMENU,
    LWA_ALPHA, PostMessageW, SW_HIDE, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SendMessageW,
    SetLayeredWindowAttributes, SetWindowPos, SetWindowTextW, ShowWindow, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_APP, WM_CHAR, WM_KEYDOWN, WM_SETFONT, WS_CHILD, WS_EX_LAYERED,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::search_field::SearchStyle;
use crate::focus::FocusRect;

/// 列內輸入欄攔截的按鍵（Enter / Esc / Tab）轉給管理中心的訊息（`wParam` = 虛擬鍵碼，`lParam` = Shift）。
pub const WM_APP_INLINE_KEY: u32 = WM_APP + 0x0154;
/// `EM_SETPASSWORDCHAR`：設定密碼遮罩字元（0 = 顯示明文）。
const EM_SETPASSWORDCHAR: u32 = 0x00CC;
/// `EM_SETCUEBANNER`：空白提示文字。
const EM_SETCUEBANNER: u32 = 0x1501;
/// `EM_SETMARGINS` 與左右邊界旗標。
const EM_SETMARGINS: u32 = 0x00D3;
const EC_LEFTMARGIN_RIGHTMARGIN: usize = 0x0001 | 0x0002;
/// `EM_SETSEL`：選取範圍（0, -1 = 全選）。
const EM_SETSEL: u32 = 0x00B1;
/// 分層子視窗。系統只允許資訊清單宣告支援 Windows 8 以上的程式建立；測試執行檔沒有資訊清單，改用一般子視窗。
pub(super) const LAYERED_CHILD: WINDOW_EX_STYLE = if cfg!(test) {
    WINDOW_EX_STYLE(0)
} else {
    WS_EX_LAYERED
};
/// `EM_LIMITTEXT`：可輸入的字數上限。
const EM_LIMITTEXT: u32 = 0x00C5;
/// 預設遮罩字元（Unicode Bullet `•`）。
const PASSWORD_MASK_CHAR: usize = 0x2022;
/// 子視窗與子類別化識別碼（與搜尋欄 `0x05EA` 區隔）。
const INLINE_CONTROL_ID: usize = 0x05EB;
const SUBCLASS_ID: usize = 0x05EB;
const OBJID_CLIENT: u32 = 0xFFFF_FFFC;
const CHILDID_SELF: u32 = 0;

/// 列內輸入框文字區左右內距（DIP）。
pub const INLINE_TEXT_INSET_X: f32 = 8.0;

/// 計算原生 `EDIT` 在自繪圓角輸入框內的 DIP 幾何（垂直置中且不超出欄位）。
#[must_use]
pub fn inline_edit_text_rect(field: FocusRect, line_dip: f32) -> FocusRect {
    let field_h = (field.bottom - field.top).max(1.0);
    let h = line_dip.clamp(10.0, field_h);
    let top = field.top + (field_h - h) * 0.5;
    FocusRect::new(
        field.left + INLINE_TEXT_INSET_X,
        top,
        (field.right - INLINE_TEXT_INSET_X).max(field.left + INLINE_TEXT_INSET_X + 8.0),
        top + h,
    )
}

fn to_colorref(c: ColorRgba) -> COLORREF {
    let ch = |v: f32| -> u32 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let b = (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        b
    };
    COLORREF(ch(c.r) | (ch(c.g) << 8) | (ch(c.b) << 16))
}

fn flatten(text: ColorRgba, background: ColorRgba) -> ColorRgba {
    let a = text.a.clamp(0.0, 1.0);
    ColorRgba::new(
        text.r * a + background.r * (1.0 - a),
        text.g * a + background.g * (1.0 - a),
        text.b * a + background.b * (1.0 - a),
        1.0,
    )
}

unsafe extern "system" fn inline_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    parent: usize,
) -> LRESULT {
    let vk = u16::try_from(wparam.0).unwrap_or(0);
    let intercepted = [VK_RETURN.0, VK_ESCAPE.0, VK_TAB.0];
    // SAFETY: 由系統以有效的視窗代碼呼叫；`parent` 為建立時傳入的管理中心視窗代碼；
    // `himc` 由 `ImmGetContext` 取得並在同區塊以 `ImmReleaseContext` 釋放配對。
    unsafe {
        if msg == WM_KEYDOWN && intercepted.contains(&vk) {
            // IME 組字中（注音／倉頡）：Enter／Esc／Tab 是組字確認／取消鍵，
            // 攔截會使 EDIT 不轉金鑰給 IME（跳過 ImmGenerateMessage），
            // 組字字元來不及提交到輸入欄。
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
                WM_APP_INLINE_KEY,
                wparam,
                LPARAM(isize::from(shift)),
            );
            return LRESULT(0);
        }
        // 避免 \r、Esc、\t 觸發系統提示音
        if msg == WM_CHAR && matches!(wparam.0, 0x09 | 0x1B | 0x0D) {
            return LRESULT(0);
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }
}

/// 原生分層列內文字輸入欄（支援密碼遮罩切換）。
pub struct InlineTextField {
    hwnd: HWND,
    font: HFONT,
    brush: HBRUSH,
    style: Option<SearchStyle>,
    text_color: COLORREF,
    back_color: COLORREF,
    line_px: i32,
    visible: bool,
    masked: bool,
}

impl InlineTextField {
    /// 在 `parent` 內建立隱藏的原生 `EDIT` 子視窗。
    pub fn create(parent: HWND) -> Option<Self> {
        // SAFETY: `parent` 為存活中的管理中心視窗；建立的子視窗在 `Drop` 時銷毀。
        unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            let hwnd = CreateWindowExW(
                LAYERED_CHILD,
                w!("EDIT"),
                PCWSTR::null(),
                WS_CHILD | WINDOW_STYLE(u32::try_from(ES_AUTOHSCROLL).unwrap_or(0x80)),
                0,
                0,
                10,
                10,
                Some(parent),
                Some(HMENU(INLINE_CONTROL_ID as *mut _)),
                Some(instance.into()),
                None,
            )
            .ok()?;
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            let _ = SetWindowSubclass(
                hwnd,
                Some(inline_subclass_proc),
                SUBCLASS_ID,
                parent.0 as usize,
            );
            let _ = SendMessageW(
                hwnd,
                EM_SETMARGINS,
                Some(WPARAM(EC_LEFTMARGIN_RIGHTMARGIN)),
                Some(LPARAM(0)),
            );
            Some(Self {
                hwnd,
                font: HFONT::default(),
                brush: HBRUSH::default(),
                style: None,
                text_color: COLORREF(0),
                back_color: COLORREF(0x00FF_FFFF),
                line_px: 18,
                visible: false,
                masked: false,
            })
        }
    }

    /// 設定原生 `EDIT` 的無障礙名稱（供螢幕閱讀器與 UIA 代理辨識目前編輯的設定欄位，對應 P1-5）。
    pub fn set_accessible_name(&self, name: &str) {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: COM 由管理中心執行緒初始化（失敗時靜默略過）；`wide` 於呼叫期間有效。
        unsafe {
            let Ok(services) = CoCreateInstance::<_, IAccPropServices>(
                &CLSID_AccPropServices,
                None,
                CLSCTX_INPROC_SERVER,
            ) else {
                return;
            };
            let _ = services.SetHwndPropStr(
                self.hwnd,
                OBJID_CLIENT,
                CHILDID_SELF,
                PROPID_ACC_NAME,
                PCWSTR(wide.as_ptr()),
            );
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

    /// 視窗代碼。
    #[must_use]
    pub fn hwnd_value(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// 是否為本輸入欄的視窗代碼。
    #[must_use]
    pub fn is(&self, hwnd_value: isize) -> bool {
        self.hwnd_value() == hwnd_value
    }

    /// 套用字級與配色（變更時才重建 GDI 字型與筆刷）。
    pub fn apply_style(&mut self, style: SearchStyle) {
        if self.style == Some(style) {
            return;
        }
        // SAFETY: 舊 GDI 物件於換上新物件後刪除；`self.hwnd` 有效。
        unsafe {
            if self.style.map(|s| s.font_px) != Some(style.font_px) {
                // M02-⑤：與 D2D 字族選擇統一 —— 內嵌輸入欄文字為 13 DIP，
                // scale 將 font_px 換算回 DIP 後查詢共用字體系統的字族。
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
            let _ = InvalidateRect(Some(self.hwnd), None, true);
        }
        self.style = Some(style);
    }

    /// 一行文字像素高度。
    #[must_use]
    pub const fn line_px(&self) -> i32 {
        self.line_px
    }

    /// 切換密碼遮罩（`true` = 以 `•` 遮罩；`false` = 顯示明文）。
    pub fn set_masked(&mut self, masked: bool) {
        if self.masked == masked {
            return;
        }
        self.masked = masked;
        let ch = if masked { PASSWORD_MASK_CHAR } else { 0 };
        // SAFETY: `self.hwnd` 為有效原生 `EDIT` 控制項。
        unsafe {
            let _ = SendMessageW(
                self.hwnd,
                EM_SETPASSWORDCHAR,
                Some(WPARAM(ch)),
                Some(LPARAM(0)),
            );
            let _ = InvalidateRect(Some(self.hwnd), None, true);
        }
    }

    /// 設定提示文字。
    pub fn set_placeholder(&self, placeholder: &str) {
        let cue: Vec<u16> = placeholder
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `self.hwnd` 有效且 `cue` 以 NUL 結尾存活至 `SendMessageW` 返回。
        unsafe {
            let _ = SendMessageW(
                self.hwnd,
                EM_SETCUEBANNER,
                Some(WPARAM(1)),
                Some(LPARAM(cue.as_ptr() as isize)),
            );
        }
    }

    /// 不透明度（0 時仍可輸入，由底下自繪的欄位顯示文字）。
    pub fn set_opacity(&self, alpha: u8) {
        // SAFETY: `self.hwnd` 為有效的分層子視窗。
        unsafe {
            let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), alpha, LWA_ALPHA);
        }
    }

    /// 最多可輸入幾個字。
    pub fn set_max_chars(&self, max: usize) {
        // SAFETY: `self.hwnd` 為有效的 `EDIT`。
        unsafe {
            let _ = SendMessageW(self.hwnd, EM_LIMITTEXT, Some(WPARAM(max)), Some(LPARAM(0)));
        }
    }

    /// 填入文字並可選擇全選。
    pub fn set_text(&self, text: &str) {
        let wide = HSTRING::from(text);
        // SAFETY: `self.hwnd` 有效，`wide` 為有效 NUL 結尾字串。
        unsafe {
            let _ = SetWindowTextW(self.hwnd, &wide);
        }
    }

    /// 取得目前內容。
    #[must_use]
    pub fn text(&self) -> String {
        // SAFETY: 緩衝區大小為長度 + 1（NUL）。
        unsafe {
            let len = usize::try_from(GetWindowTextLengthW(self.hwnd)).unwrap_or(0);
            let mut buf = vec![0u16; len + 1];
            let copied = usize::try_from(GetWindowTextW(self.hwnd, &mut buf)).unwrap_or(0);
            let text = String::from_utf16_lossy(buf.get(..copied).unwrap_or_default());
            // 內容可能是金鑰或密碼：不在用過的緩衝區留下副本
            buf.fill(0);
            std::hint::black_box(&buf);
            text
        }
    }

    /// 全選內容。
    pub fn select_all(&self) {
        // SAFETY: `self.hwnd` 有效。
        unsafe {
            let _ = SendMessageW(self.hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
    }

    /// 取得鍵盤焦點。
    pub fn focus(&self) {
        // SAFETY: `self.hwnd` 有效且同執行緒。
        unsafe {
            let _ = SetFocus(Some(self.hwnd));
        }
    }

    /// 定位並顯示。
    pub fn place(&mut self, rect: RECT) {
        // SAFETY: `self.hwnd` 有效。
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
        }
        self.visible = true;
    }

    /// 隱藏輸入欄。
    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        // SAFETY: `self.hwnd` 有效。
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.visible = false;
    }

    /// 回應 `WM_CTLCOLOREDIT`。
    #[must_use]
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

impl Drop for InlineTextField {
    fn drop(&mut self) {
        // SAFETY: 移除子類別化並銷毀視窗後釋放 GDI 字型與筆刷。
        unsafe {
            let _ = RemoveWindowSubclass(self.hwnd, Some(inline_subclass_proc), SUBCLASS_ID);
            let _ = DestroyWindow(self.hwnd);
            if !self.font.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.font.0));
            }
            if !self.brush.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.brush.0));
            }
        }
    }
}

fn measure_line_px(hwnd: HWND, font: HFONT) -> Option<i32> {
    // SAFETY: 取得 DC 後還原字型並釋放。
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_text_rect_centers_vertically_and_clamps_to_field() {
        let field = FocusRect::new(40.0, 100.0, 320.0, 130.0);
        let r = inline_edit_text_rect(field, 16.0);
        assert!((r.left - 48.0).abs() < 0.01);
        assert!((r.right - 312.0).abs() < 0.01);
        assert!(((r.top - field.top) - (field.bottom - r.bottom)).abs() < 0.01);

        let tall = inline_edit_text_rect(field, 50.0);
        assert!(tall.top >= field.top && tall.bottom <= field.bottom);
    }
}
