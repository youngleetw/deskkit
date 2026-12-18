//! 拖移小工具時的 Apple 風格半透明圓角網格落點預覽框（對應 `P1-02` / `SC-12`）。
//!
//! 特性：
//! - 逐像素 Alpha 分層視窗（`UpdateLayeredWindow` + 預乘 32bpp DIB）：圓角邊緣完整反鋸齒，
//!   取代 `SetWindowRgn` 的鋸齒硬邊。
//! - 淡入淡出與臨界阻尼彈簧位移：落點於網格間切換時平滑滑動而非瞬移。
//! - 僅於使用者主動拖移小工具期間顯示；淡出完成即隱藏視窗，靜止時零 GPU/CPU 開銷。
//! - `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`，100% 不攔截點擊且不搶焦點。

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::time::Instant;

use deskkit_common::CARD_CORNER_RADIUS_DIP;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC,
    HGDIOBJ, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_HWNDPARENT, HWND_BOTTOM, HWND_NOTOPMOST,
    HWND_TOPMOST, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::grid::RectI32;

pub(crate) const DROP_PREVIEW_CLASS: PCWSTR = w!("DeskKitDropPreviewClass");
/// 拖移落點預覽視窗的類別名稱（前景判斷用，見 `occlusion::classify_foreground`）。
pub const DROP_PREVIEW_CLASS_NAME: &str = "DeskKitDropPreviewClass";
/// 落點框內部填色不透明度（中性白，於深淺桌布皆可辨識）。
const FILL_ALPHA: f32 = 0.16;
/// 落點框內緣亮邊不透明度。
const STROKE_ALPHA: f32 = 0.62;
/// 落點框外緣暗色髮絲線不透明度（亮色桌布上維持輪廓）。
const OUTLINE_ALPHA: f32 = 0.20;
/// 位移彈簧角頻率（約 180ms 收斂，跟手不拖沓）。
const MOVE_OMEGA: f32 = 26.0;
/// 淡入淡出彈簧角頻率。
const FADE_OMEGA: f32 = 30.0;

/// 單軸解析式臨界阻尼彈簧（零過衝，任意 `dt` 數值穩定）。
#[derive(Debug, Clone, Copy)]
struct Spring {
    value: f32,
    velocity: f32,
    target: f32,
}

impl Spring {
    const fn at(value: f32) -> Self {
        Self {
            value,
            velocity: 0.0,
            target: value,
        }
    }

    /// 直接落在目標值（系統關閉動畫效果時）。
    const fn settle(&mut self) {
        self.value = self.target;
        self.velocity = 0.0;
    }

    /// 推進一步；回傳是否尚未收斂。
    fn step(&mut self, dt: f32, omega: f32, epsilon: f32) -> bool {
        let delta = self.value - self.target;
        let decay = (-omega * dt).exp();
        let coeff = self.velocity + omega * delta;
        self.value = self.target + (delta + coeff * dt) * decay;
        self.velocity = (self.velocity - coeff * omega * dt) * decay;
        if (self.value - self.target).abs() < epsilon && self.velocity.abs() < epsilon * 20.0 {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

/// 預先繪製好的落點框位圖（選入記憶體 DC 供 `UpdateLayeredWindow` 重複使用）。
struct PreviewBitmap {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    width: i32,
    height: i32,
}

impl Drop for PreviewBitmap {
    fn drop(&mut self) {
        // SAFETY: 先還原 DC 原選入物件，再依序釋放位圖與記憶體 DC，確保無 GDI 物件洩漏。
        unsafe {
            let _ = SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// 拖移磁吸落點預覽視窗（RAII 自動銷毀視窗與 GDI 資源，零洩漏）。
#[allow(clippy::struct_excessive_bools)]
pub struct DropPreviewWindow {
    hwnd: HWND,
    bitmap: Option<PreviewBitmap>,
    shown: bool,
    wanted: bool,
    /// 目前固定插在其正下方的被拖移卡片視窗代碼（`None` 表示壓回 `HWND_BOTTOM`）
    insert_after: Option<HWND>,
    /// 目前是否處於 Peek 置頂階層（需先升至 `HWND_TOPMOST` 才能緊插於置頂卡片正下方，對應 P1-4）
    peeking: bool,
    /// 目前位圖是否為「疊放」樣式
    stack_style: bool,
    x: Spring,
    y: Spring,
    alpha: Spring,
    last_tick: Instant,
    animating: bool,
    /// 系統關閉「動畫效果」時為真（於每段動畫開始時更新）
    reduce_motion: bool,
}

impl DropPreviewWindow {
    /// 建立隱藏狀態的拖移落點預覽視窗（若環境不支援則回傳 `None`，不影響拖移功能）。
    #[must_use]
    pub fn try_create() -> Option<Self> {
        // SAFETY: 建立隱藏且不可點擊之分層輔助視窗；HWND 於 `Drop` 釋放。
        unsafe {
            let hinstance = GetModuleHandleW(PCWSTR::null()).ok()?;
            let wc = WNDCLASSEXW {
                cbSize: u32::try_from(std::mem::size_of::<WNDCLASSEXW>()).unwrap_or(0),
                lpfnWndProc: Some(drop_preview_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: DROP_PREVIEW_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&raw const wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                DROP_PREVIEW_CLASS,
                w!("DeskKit Drop Preview"),
                WS_POPUP,
                0,
                0,
                160,
                160,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
            .ok()?;

            if hwnd.0.is_null() {
                return None;
            }

            Some(Self {
                hwnd,
                bitmap: None,
                shown: false,
                wanted: false,
                insert_after: None,
                peeking: false,
                stack_style: false,
                x: Spring::at(0.0),
                y: Spring::at(0.0),
                alpha: Spring::at(0.0),
                last_tick: Instant::now(),
                animating: false,
                reduce_motion: false,
            })
        }
    }

    /// 將預覽視窗掛載到與桌面小工具相同的桌面宿主 Owner，使兩者位於同一 Win32 Z-Order 群組。
    pub fn attach_desktop_owner(&self, owner: HWND) {
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效，`owner` 來自最新 `locate_desktop_shell()`。
        unsafe {
            let _ = SetWindowLongPtrW(self.hwnd, GWLP_HWNDPARENT, owner.0 as isize);
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    /// 立即將落點預覽框固定插在被拖移卡片的正下方（`SetWindowPos` 以該卡片為插入點）。
    /// Peek 模式下會先升入 `HWND_TOPMOST` 帶再插入被拖移卡片正下方，避免被一般視窗與其他 Peek 卡片遮住。
    pub fn place_below(&mut self, dragged_hwnd: HWND, peeking: bool) {
        self.insert_after = Some(dragged_hwnd);
        let was_peeking = self.peeking;
        self.peeking = peeking;
        // SAFETY: `self.hwnd` 有效，`dragged_hwnd` 為當前存活的小工具視窗控制代碼。
        unsafe {
            if peeking {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            } else if was_peeking {
                // 拖移途中若關閉 Peek 模式，先從置頂帶降回一般層再插到被拖移卡片正下方
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            let _ = SetWindowPos(
                self.hwnd,
                Some(dragged_hwnd),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    /// 將落點預覽框退回一般非置頂層並壓回桌面底層（拖移結束或淡出完成時呼叫）。
    pub fn send_to_bottom(&mut self) {
        self.insert_after = None;
        let was_peeking = std::mem::take(&mut self.peeking);
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效。
        unsafe {
            if was_peeking {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    /// 指定落點預覽框的目標磁吸網格矩形與應緊隨其後的被拖移卡片：
    /// 首次出現時原地淡入並固定於被拖移卡片正下方，之後於網格間以彈簧平滑滑動。
    /// `stack_style` 為 `true` 時改用強調色的「疊放」樣式（放開會疊成 Smart Stack）。
    #[allow(clippy::cast_precision_loss)]
    pub fn show_at(
        &mut self,
        rect: RectI32,
        dpi_scale: f32,
        below_hwnd: Option<HWND>,
        peeking: bool,
        stack_style: bool,
    ) {
        if let Some(target_hwnd) = below_hwnd {
            let changed = self.insert_after != Some(target_hwnd) || self.peeking != peeking;
            if changed && self.shown {
                self.place_below(target_hwnd, peeking);
            } else {
                self.insert_after = Some(target_hwnd);
                self.peeking = peeking;
            }
        }
        let size_changed = self
            .bitmap
            .as_ref()
            .is_none_or(|b| b.width != rect.width || b.height != rect.height);
        if size_changed || self.stack_style != stack_style {
            self.bitmap = render_preview_bitmap(rect.width, rect.height, dpi_scale, stack_style);
            self.stack_style = stack_style;
        }

        let (tx, ty) = (rect.x as f32, rect.y as f32);
        let fresh = !self.wanted && self.alpha.value <= 0.01;
        if fresh || size_changed {
            // 新一輪拖移或尺寸改變：直接定位，不從舊位置飛入
            self.x = Spring::at(tx);
            self.y = Spring::at(ty);
        } else {
            self.x.target = tx;
            self.y.target = ty;
        }
        self.wanted = true;
        self.alpha.target = 1.0;
        self.wake();
    }

    /// 要求隱藏落點預覽框（淡出完成後才真正隱藏視窗）。
    pub fn hide(&mut self) {
        if !self.wanted {
            return;
        }
        self.wanted = false;
        self.alpha.target = 0.0;
        self.wake();
    }

    /// 是否仍有進行中的淡入淡出或位移動畫（宿主據此維持逐幀節拍）。
    #[must_use]
    pub const fn is_animating(&self) -> bool {
        self.animating
    }

    /// 推進動畫一幀並呈現；回傳是否仍需下一幀。
    pub fn tick(&mut self, now: Instant) -> bool {
        if !self.animating {
            return false;
        }
        let dt = now
            .saturating_duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(0.001, 0.05);
        self.last_tick = now;

        // 系統關閉「動畫效果」：落點框直接移到目標位置（透明度仍短暫淡入淡出，避免閃爍）
        if self.reduce_motion {
            self.x.settle();
            self.y.settle();
        }
        let mut active = self.x.step(dt, MOVE_OMEGA, 0.3);
        active |= self.y.step(dt, MOVE_OMEGA, 0.3);
        active |= self.alpha.step(dt, FADE_OMEGA, 0.004);
        self.animating = active;
        self.present();
        active
    }

    fn wake(&mut self) {
        if !self.animating {
            self.last_tick = Instant::now();
            // 每段動畫開始時讀一次系統設定，執行中切換「動畫效果」也會生效
            self.reduce_motion = !crate::host::client_area_animations_enabled();
        }
        self.animating = true;
    }

    /// 以目前彈簧狀態更新分層視窗位置與整體透明度。
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn present(&mut self) {
        let Some(bitmap) = self.bitmap.as_ref() else {
            return;
        };
        let opacity = self.alpha.value.clamp(0.0, 1.0);
        // SAFETY: `self.hwnd` 與 `bitmap.dc` 於 `Self` 存活期間有效；傳入之結構皆為有效堆疊變數。
        unsafe {
            if opacity <= 0.004 && !self.wanted {
                if self.shown {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                    if std::mem::take(&mut self.peeking) {
                        let _ = SetWindowPos(
                            self.hwnd,
                            Some(HWND_NOTOPMOST),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(HWND_BOTTOM),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                    self.shown = false;
                }
                self.insert_after = None;
                return;
            }
            let dst = POINT {
                x: self.x.value.round() as i32,
                y: self.y.value.round() as i32,
            };
            let size = SIZE {
                cx: bitmap.width,
                cy: bitmap.height,
            };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: (opacity * 255.0).round() as u8,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&raw const dst),
                Some(&raw const size),
                Some(bitmap.dc),
                Some(&raw const src),
                COLORREF(0),
                Some(&raw const blend),
                ULW_ALPHA,
            );
            if !self.shown {
                if self.peeking {
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
                let z_after = self.insert_after.unwrap_or(HWND_BOTTOM);
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(z_after),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.shown = true;
            }
        }
    }
}

impl Drop for DropPreviewWindow {
    fn drop(&mut self) {
        // SAFETY: 先銷毀視窗；位圖資源由 `PreviewBitmap::drop` 釋放。
        unsafe {
            if !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
                self.hwnd = HWND::default();
            }
        }
    }
}

/// 超橢圓轉角相對於標稱圓角半徑的延伸倍率。
const SQUIRCLE_REACH: f32 = 1.28;
/// 超橢圓指數（2 為正圓；越大越方）。
const SQUIRCLE_EXPONENT: f32 = 2.6;

/// 像素到落點外形邊緣的有號距離（內部為負）。一般與疊放兩種樣式共用，每個像素只算一次。
fn squircle_dist(px: f32, py: f32, width: f32, height: f32, radius: f32) -> f32 {
    // 形狀向內縮 1px，讓外緣髮絲線與反鋸齒留在視窗範圍內
    let half_w = width * 0.5 - 1.0;
    let half_h = height * 0.5 - 1.0;
    // 連續曲率圓角（超橢圓近似）：轉角起點比正圓更早（1.28 倍半徑）、指數 2.6，
    // 對角線內縮量與半徑 `radius` 的正圓一致，外形與卡片本體的 squircle 吻合
    let r = (radius * SQUIRCLE_REACH).clamp(0.0, half_w.min(half_h).max(0.0));
    let qx = (px - width * 0.5).abs() - (half_w - r);
    let qy = (py - height * 0.5).abs() - (half_h - r);
    let outside = (qx.max(0.0).powf(SQUIRCLE_EXPONENT) + qy.max(0.0).powf(SQUIRCLE_EXPONENT))
        .powf(1.0 / SQUIRCLE_EXPONENT);
    outside + qx.max(qy).min(0.0) - r
}

/// 以圓角矩形有號距離場計算單一像素的預乘 BGRA 值（純函式，供位圖繪製與單元測試共用）。
///
/// 由外而內依序為：1px 暗色外緣髮絲線、1.5 DIP 亮色內緣描邊、半透明白色填充。
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn preview_pixel(
    px: f32,
    py: f32,
    width: f32,
    height: f32,
    radius: f32,
    stroke: f32,
) -> [u8; 4] {
    let dist = squircle_dist(px, py, width, height, radius);
    let (inside, outline, stroke_cov) = coverages(dist, stroke);
    let white = inside * FILL_ALPHA + stroke_cov * (STROKE_ALPHA - FILL_ALPHA);
    let black = outline * OUTLINE_ALPHA;
    let alpha = (white + black).clamp(0.0, 1.0);
    let premultiplied_white = (white.clamp(0.0, 1.0) * 255.0).round() as u8;
    [
        premultiplied_white,
        premultiplied_white,
        premultiplied_white,
        (alpha * 255.0).round() as u8,
    ]
}

/// 由有號距離計算 (內部, 外緣髮絲線, 內緣描邊) 的覆蓋率。
fn coverages(dist: f32, stroke: f32) -> (f32, f32, f32) {
    let coverage = |edge: f32| (0.5 - edge).clamp(0.0, 1.0);
    let band = |from: f32, to: f32| (coverage(dist - to) - coverage(dist - from)).max(0.0);
    (coverage(dist), band(0.0, 1.0), band(-stroke, 0.0))
}

/// 疊放落點（Smart Stack，`FP-31`）的強調色：系統藍。
const STACK_ACCENT: (f32, f32, f32) = (10.0 / 255.0, 132.0 / 255.0, 1.0);
/// 疊放落點的填色不透明度。
const STACK_FILL_ALPHA: f32 = 0.14;
/// 疊放落點的描邊不透明度。
const STACK_STROKE_ALPHA: f32 = 0.95;

/// 疊放落點樣式的單一像素（強調色填色與 2 DIP 強調色描邊，與一般落點一眼可分）。
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn stack_preview_pixel(
    px: f32,
    py: f32,
    width: f32,
    height: f32,
    radius: f32,
    stroke: f32,
) -> [u8; 4] {
    // 與一般落點共用外形（距離只算一次）；只換顏色
    let dist = squircle_dist(px, py, width, height, radius);
    let (inside, outline, stroke_cov) = coverages(dist, stroke);
    let accent = (inside * STACK_FILL_ALPHA + stroke_cov * (STACK_STROKE_ALPHA - STACK_FILL_ALPHA))
        .clamp(0.0, 1.0);
    let black = outline * OUTLINE_ALPHA;
    let alpha = (accent + black).clamp(0.0, 1.0);
    let channel = |c: f32| (c * accent * 255.0).round() as u8;
    [
        channel(STACK_ACCENT.2),
        channel(STACK_ACCENT.1),
        channel(STACK_ACCENT.0),
        (alpha * 255.0).round() as u8,
    ]
}

/// 建立並繪製落點框之預乘 32bpp DIB 位圖。
#[allow(clippy::cast_precision_loss)]
fn render_preview_bitmap(
    width: i32,
    height: i32,
    dpi_scale: f32,
    stack: bool,
) -> Option<PreviewBitmap> {
    if width < 4 || height < 4 {
        return None;
    }
    let scale = dpi_scale.max(0.5);
    let radius = CARD_CORNER_RADIUS_DIP * scale - 1.0;
    let stroke = if stack {
        (2.0 * scale).max(1.0)
    } else {
        (1.5 * scale).max(1.0)
    };
    let pixel = if stack {
        stack_preview_pixel
    } else {
        preview_pixel
    };

    // SAFETY: 建立由上而下的 32bpp DIB Section；`bits` 指向 `width * height * 4` 位元組、
    // 與位圖同生命週期的像素緩衝區，僅於本函式內寫入一次。
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: u32::try_from(std::mem::size_of::<BITMAPINFOHEADER>()).unwrap_or(0),
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(
            Some(dc),
            &raw const info,
            DIB_RGB_COLORS,
            &raw mut bits,
            None,
            0,
        ) else {
            let _ = DeleteDC(dc);
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            return None;
        }

        let w = usize::try_from(width).unwrap_or(0);
        let h = usize::try_from(height).unwrap_or(0);
        let pixels = std::slice::from_raw_parts_mut(bits.cast::<u8>(), w * h * 4);
        for (row, line) in pixels.chunks_exact_mut(w * 4).enumerate() {
            for (col, px) in line.chunks_exact_mut(4).enumerate() {
                px.copy_from_slice(&pixel(
                    col as f32 + 0.5,
                    row as f32 + 0.5,
                    width as f32,
                    height as f32,
                    radius,
                    stroke,
                ));
            }
        }

        let previous = SelectObject(dc, bitmap.into());
        Some(PreviewBitmap {
            dc,
            bitmap,
            previous,
            width,
            height,
        })
    }
}

unsafe extern "system" fn drop_preview_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 標準預設視窗訊息轉交。
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_pixels_are_transparent_outside_and_antialiased_at_corners() {
        // 角落頂點落在圓角外：完全透明
        assert_eq!(preview_pixel(0.5, 0.5, 240.0, 240.0, 35.0, 2.0)[3], 0);
        // 中心為低不透明度填充
        let center = preview_pixel(120.0, 120.0, 240.0, 240.0, 35.0, 2.0);
        assert!(
            center[3] > 20 && center[3] < 80,
            "center alpha={}",
            center[3]
        );
        // 邊緣描邊明顯亮於內部填充
        let edge = preview_pixel(120.0, 2.0, 240.0, 240.0, 35.0, 2.0);
        assert!(edge[3] > center[3]);
        // 預乘色彩不得超過 Alpha
        for sample in [center, edge] {
            assert!(sample[0] <= sample[3]);
        }
    }

    #[test]
    fn spring_converges_without_overshoot() {
        let mut spring = Spring::at(0.0);
        spring.target = 100.0;
        let mut peak = 0.0_f32;
        let mut steps = 0;
        while spring.step(1.0 / 120.0, MOVE_OMEGA, 0.3) && steps < 600 {
            peak = peak.max(spring.value);
            steps += 1;
        }
        assert!(steps < 600, "spring failed to settle");
        assert!(peak <= 100.0 + f32::EPSILON, "overshoot: {peak}");
        assert!((spring.value - 100.0).abs() < f32::EPSILON);
    }
}
