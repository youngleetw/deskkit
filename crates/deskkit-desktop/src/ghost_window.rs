//! 從小工具庫拖出小工具時跟著游標的 1:1 分身視窗（`T3.1`）。
//!
//! - 視窗只有卡片（加上呼叫端提供的陰影外擴）那麼大，不是全螢幕覆蓋層；
//! - `WS_EX_TRANSPARENT` + `HTTRANSPARENT`：不攔截點擊；`WS_EX_NOACTIVATE`：不搶焦點；
//! - RAII：`Drop` 一定銷毀視窗與 GDI 物件。`HWND` 使本型別不能跨執行緒，建立與銷毀必在同一執行緒。
//!
//! 何時建立、移動與銷毀由 [`crate::gallery_drag::GalleryDrag`] 決定，[`apply_window_command`] 負責執行。

#![allow(unsafe_code)]

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HTTRANSPARENT, HWND_TOPMOST, MA_NOACTIVATE,
    RegisterClassExW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WINDOW_EX_STYLE, WM_CLOSE, WM_DPICHANGED,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::drop_preview::{DropPreviewWindow, LayeredBitmap};
use crate::gallery_drag::{DragCommand, DropState};
use crate::grid::RectI32;

const GHOST_CLASS: PCWSTR = w!("DeskKitGalleryGhostClass");
/// 分身視窗的類別名稱。
pub const GHOST_CLASS_NAME: &str = "DeskKitGalleryGhostClass";
const GHOST_EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(
    WS_EX_LAYERED.0
        | WS_EX_TRANSPARENT.0
        | WS_EX_TOPMOST.0
        | WS_EX_TOOLWINDOW.0
        | WS_EX_NOACTIVATE.0,
);
/// 不能放下時分身的不透明度。
const BLOCKED_ALPHA: u8 = 115;
/// 圖片單邊像素上限（遠大於 500% 縮放的最大卡片），避免錯誤的尺寸配置大量記憶體。
const MAX_PICTURE_PX: i32 = 8_192;

/// 分身圖片：由上而下、每列緊密排列（`stride = width * 4`）的**預乘** BGRA8。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhostPicture {
    width: i32,
    height: i32,
    outset: i32,
    bgra: Vec<u8>,
}

impl GhostPicture {
    /// 建立圖片。`width`/`height` 含四周各 `outset` 像素的陰影外擴（沒有陰影時為 0）；
    /// 尺寸不合理或 `bgra` 長度不等於 `width * height * 4` 時回傳 `None`。
    #[must_use]
    pub fn new(width: i32, height: i32, outset: i32, bgra: Vec<u8>) -> Option<Self> {
        let sane = |len: i32| (4..=MAX_PICTURE_PX).contains(&len) && len - 4 >= 2 * outset;
        if !(0..=MAX_PICTURE_PX).contains(&outset) || !sane(width) || !sane(height) {
            return None;
        }
        let len = usize::try_from(width).ok()? * usize::try_from(height).ok()? * 4;
        (bgra.len() == len).then_some(Self {
            width,
            height,
            outset,
            bgra,
        })
    }

    /// 卡片本體為 `card` 尺寸時，整張圖片（含外擴）的寬、高與外擴。
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn layout_for(&self, card: (i32, i32)) -> (i32, i32, i32) {
        let card_w = self.width - 2 * self.outset;
        let outset = (self.outset as f32 * card.0 as f32 / card_w as f32).round() as i32;
        (card.0 + 2 * outset, card.1 + 2 * outset, outset)
    }
}

/// 跟著游標的分身視窗。收到第一張圖片之前不顯示。
pub struct GhostWindow {
    hwnd: HWND,
    /// 卡片本體的螢幕矩形（不含陰影外擴）
    rect: RectI32,
    picture: Option<GhostPicture>,
    bitmap: Option<LayeredBitmap>,
    /// 目前位圖的陰影外擴
    outset: i32,
    blocked: bool,
    shown: bool,
}

impl GhostWindow {
    /// 建立隱藏的分身視窗；失敗時回傳 `None`（拖移仍可進行，只是沒有分身）。
    #[must_use]
    pub fn try_create(rect: RectI32) -> Option<Self> {
        // SAFETY: 類別名稱為靜態寬字串，視窗程序為本模組的函式；`hwnd` 由 `Drop` 銷毀。
        let hwnd = unsafe {
            let hinstance = GetModuleHandleW(PCWSTR::null()).ok()?;
            let wc = WNDCLASSEXW {
                cbSize: u32::try_from(std::mem::size_of::<WNDCLASSEXW>()).unwrap_or(0),
                lpfnWndProc: Some(ghost_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: GHOST_CLASS,
                ..Default::default()
            };
            // 重複註冊會失敗但無害：類別已存在
            let _ = RegisterClassExW(&raw const wc);
            CreateWindowExW(
                GHOST_EX_STYLE,
                GHOST_CLASS,
                PCWSTR::null(),
                WS_POPUP,
                rect.x,
                rect.y,
                rect.width.max(1),
                rect.height.max(1),
                None,
                None,
                Some(hinstance.into()),
                None,
            )
            .ok()?
        };
        Some(Self {
            hwnd,
            rect,
            picture: None,
            bitmap: None,
            outset: 0,
            blocked: false,
            shown: false,
        })
    }

    /// 底層視窗代碼（把落點框插在分身正下方時使用）。
    #[must_use]
    pub const fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 換上新的圖片（拖移中可隨時呼叫，用於即時預覽）。尺寸與目前卡片不符時自動縮放。
    pub fn set_picture(&mut self, picture: GhostPicture) {
        self.picture = Some(picture);
        self.rebuild();
    }

    /// 移動卡片本體到 `rect`。尺寸改變時（換到不同 DPI 的螢幕）先縮放現有圖片。
    pub fn set_rect(&mut self, rect: RectI32) {
        let resized = (rect.width, rect.height) != (self.rect.width, self.rect.height);
        self.rect = rect;
        if resized {
            self.rebuild();
        } else {
            // SAFETY: `self.hwnd` 於 `Self` 存活期間有效；只改位置，不改大小、層級與焦點。
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    rect.x - self.outset,
                    rect.y - self.outset,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }

    /// 設定目前位置是否不能放下（不能放下時分身變淡）。
    pub fn set_blocked(&mut self, blocked: bool) {
        if self.blocked != blocked {
            self.blocked = blocked;
            self.present();
        }
    }

    /// 依目前圖片與卡片尺寸重建位圖並呈現。
    fn rebuild(&mut self) {
        let Some(picture) = self.picture.as_ref() else {
            return;
        };
        let (width, height, outset) = picture.layout_for((self.rect.width, self.rect.height));
        if width > MAX_PICTURE_PX || height > MAX_PICTURE_PX {
            return;
        }
        let Some(bitmap) = LayeredBitmap::create(width, height, |pixels| {
            if (width, height) == (picture.width, picture.height) {
                pixels.copy_from_slice(&picture.bgra);
            } else {
                scale_bgra(picture, pixels, width, height);
            }
        }) else {
            return;
        };
        self.bitmap = Some(bitmap);
        self.outset = outset;
        self.present();
    }

    fn present(&mut self) {
        let Some(bitmap) = self.bitmap.as_ref() else {
            return;
        };
        let dst = POINT {
            x: self.rect.x - self.outset,
            y: self.rect.y - self.outset,
        };
        let size = SIZE {
            cx: bitmap.width,
            cy: bitmap.height,
        };
        let src = POINT { x: 0, y: 0 };
        #[allow(clippy::cast_possible_truncation)]
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: if self.blocked { BLOCKED_ALPHA } else { 255 },
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: `self.hwnd` 與 `bitmap` 的 DC 於 `Self` 存活期間有效；結構皆為有效堆疊變數。
        unsafe {
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&raw const dst),
                Some(&raw const size),
                Some(bitmap.dc()),
                Some(&raw const src),
                COLORREF(0),
                Some(&raw const blend),
                ULW_ALPHA,
            );
            if !self.shown {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    dst.x,
                    dst.y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE,
                );
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.shown = true;
            }
        }
    }
}

impl Drop for GhostWindow {
    fn drop(&mut self) {
        // SAFETY: 視窗由本型別在同一執行緒建立且只銷毀一次；位圖由 `LayeredBitmap::drop` 釋放。
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// 執行狀態機指令中屬於分身與落點框的部分；回傳 `true` 表示呼叫端不必再處理這個指令。
///
/// [`DragCommand::SetDropState`] 只處理分身的外觀並回傳 `false`：游標形狀由持有滑鼠捕捉的
/// 管理中心設定。其餘回傳 `false` 的指令都由呼叫端處理。
pub fn apply_window_command(
    command: &DragCommand,
    ghost: &mut Option<GhostWindow>,
    preview: Option<&mut DropPreviewWindow>,
) -> bool {
    match command {
        DragCommand::CreateGhost { rect } => {
            // 先銷毀舊的，任何時刻最多只有一個分身
            *ghost = None;
            *ghost = GhostWindow::try_create(*rect);
            if ghost.is_none() {
                tracing::warn!("無法建立拖移分身視窗，改為只顯示落點框");
            }
            true
        }
        DragCommand::MoveGhost { rect } => {
            if let Some(ghost) = ghost {
                ghost.set_rect(*rect);
            }
            true
        }
        DragCommand::DestroyGhost => {
            *ghost = None;
            true
        }
        DragCommand::ShowPreview { rect, dpi_scale } => {
            if let Some(preview) = preview {
                // 分身在置頂層，落點框緊接在它正下方；淡出後由落點框自行退回桌面底層
                let below = ghost.as_ref().map(GhostWindow::hwnd);
                preview.show_at(*rect, *dpi_scale, below, true, false);
            }
            true
        }
        DragCommand::HidePreview => {
            if let Some(preview) = preview {
                preview.hide();
            }
            true
        }
        DragCommand::SetDropState(state) => {
            if let Some(ghost) = ghost {
                ghost.set_blocked(*state == DropState::Blocked);
            }
            false
        }
        DragCommand::RequestPicture { .. }
        | DragCommand::SetManagerFaded { .. }
        | DragCommand::Dropped(_)
        | DragCommand::RevealWidget { .. }
        | DragCommand::Cancelled(_) => false,
    }
}

/// 雙線性縮放預乘 BGRA（預乘色彩可直接內插，邊緣不會出現暗邊）。
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
fn scale_bgra(src: &GhostPicture, dst: &mut [u8], width: i32, height: i32) {
    // 目標座標 → 兩個相鄰來源索引與權重（0..=256）
    let samples = |dst_len: i32, src_len: i32| -> Vec<(usize, usize, u32)> {
        let ratio = src_len as f32 / dst_len as f32;
        let last = (src_len - 1) as f32;
        (0..dst_len)
            .map(|i| {
                let pos = ((i as f32 + 0.5) * ratio - 0.5).clamp(0.0, last);
                let low = pos.floor();
                let high = (low + 1.0).min(last);
                (
                    low as usize,
                    high as usize,
                    ((pos - low) * 256.0).round() as u32,
                )
            })
            .collect()
    };
    let columns = samples(width, src.width);
    let rows = samples(height, src.height);
    let stride = src.width as usize * 4;
    for (line, &(y0, y1, wy)) in dst.chunks_exact_mut(width as usize * 4).zip(&rows) {
        let top = &src.bgra[y0 * stride..][..stride];
        let bottom = &src.bgra[y1 * stride..][..stride];
        for (px, &(x0, x1, wx)) in line.chunks_exact_mut(4).zip(&columns) {
            for (channel, out) in px.iter_mut().enumerate() {
                let mix = |row: &[u8]| {
                    u32::from(row[x0 * 4 + channel]) * (256 - wx)
                        + u32::from(row[x1 * 4 + channel]) * wx
                };
                let value = mix(top) * (256 - wy) + mix(bottom) * wy;
                *out = ((value + 32_768) >> 16) as u8;
            }
        }
    }
}

unsafe extern "system" fn ghost_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or(3)),
        // 尺寸一律由狀態機決定；關閉一律由 `GhostWindow::drop` 進行
        WM_DPICHANGED | WM_CLOSE => LRESULT(0),
        // SAFETY: 其餘訊息原樣轉交系統預設處理。
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::health_monitor::sample_process_health;
    use std::sync::{Mutex, MutexGuard, PoisonError};
    use windows::Win32::Foundation::RECT;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
        GetWindowThreadProcessId, IsWindow, IsWindowVisible, SendMessageW,
    };

    /// 遠在所有螢幕之外：測試視窗不會出現在使用者畫面上。
    const OFFSCREEN: RectI32 = RectI32::new(-30_000, -30_000, 160, 160);

    /// 計算視窗數與 GDI 物件的測試不能同時執行。
    fn serial() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn picture(card: i32, outset: i32) -> GhostPicture {
        let side = card + 2 * outset;
        let len = usize::try_from(side * side * 4).expect("len");
        GhostPicture::new(side, side, outset, vec![128; len]).expect("picture")
    }

    /// 本行程中仍存在的分身視窗數。
    fn ghost_windows() -> usize {
        let mut count = 0;
        let mut after = None;
        // SAFETY: 只列舉頂層視窗並查詢所屬行程；`pid` 為有效堆疊變數。
        unsafe {
            while let Ok(hwnd) = FindWindowExW(None, after, GHOST_CLASS, PCWSTR::null()) {
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
                count += usize::from(pid == GetCurrentProcessId());
                after = Some(hwnd);
            }
        }
        count
    }

    fn window_rect(ghost: &GhostWindow) -> RectI32 {
        let mut r = RECT::default();
        // SAFETY: 視窗存活且 `r` 為有效堆疊變數。
        unsafe { GetWindowRect(ghost.hwnd(), &raw mut r) }.expect("rect");
        RectI32::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
    }

    #[test]
    fn class_name_matches_registration() {
        // SAFETY: `GHOST_CLASS` 為以 NUL 結尾的靜態寬字串。
        let registered = unsafe { GHOST_CLASS.to_string() }.expect("utf16");
        assert_eq!(registered, GHOST_CLASS_NAME);
    }

    #[test]
    fn picture_rejects_wrong_sizes() {
        assert!(GhostPicture::new(10, 10, 0, vec![0; 400]).is_some());
        assert!(GhostPicture::new(10, 10, 0, vec![0; 399]).is_none());
        assert!(GhostPicture::new(0, 10, 0, Vec::new()).is_none());
        assert!(GhostPicture::new(-10, -10, 0, vec![0; 400]).is_none());
        assert!(GhostPicture::new(10, 10, 4, vec![0; 400]).is_none());
        assert!(GhostPicture::new(10, 10, i32::MAX, vec![0; 400]).is_none());
        assert!(GhostPicture::new(10, 10, i32::MIN, vec![0; 400]).is_none());
    }

    #[test]
    fn scaling_keeps_premultiplied_colour_and_edges() {
        // 左半透明、右半不透明白
        let bgra: Vec<u8> = (0..16)
            .flat_map(|i| [if i % 4 < 2 { 0 } else { 255 }; 4])
            .collect();
        let src = GhostPicture::new(4, 4, 0, bgra).expect("src");
        let mut dst = vec![0; 8 * 8 * 4];
        scale_bgra(&src, &mut dst, 8, 8);
        for row in dst.chunks_exact(32) {
            assert_eq!(row[..4], [0; 4]);
            assert_eq!(row[28..], [255; 4]);
            assert!(row.chunks_exact(4).all(|p| p[0] <= p[3]));
        }
    }

    #[test]
    fn ghost_is_click_through_never_focused_and_follows_the_card_rect() {
        let _guard = serial();
        // SAFETY: 唯讀查詢與對本執行緒視窗送出訊息。
        unsafe {
            let mut ghost = GhostWindow::try_create(OFFSCREEN).expect("ghost");
            assert!(!IsWindowVisible(ghost.hwnd()).as_bool(), "還沒有圖片");
            ghost.set_picture(picture(160, 40));
            assert!(IsWindowVisible(ghost.hwnd()).as_bool());
            assert_eq!(
                window_rect(&ghost),
                RectI32::new(-30_040, -30_040, 240, 240)
            );
            let ex = GetWindowLongPtrW(ghost.hwnd(), GWL_EXSTYLE);
            let wanted = isize::try_from(GHOST_EX_STYLE.0).expect("style");
            assert_eq!(ex & wanted, wanted);
            assert_ne!(GetForegroundWindow(), ghost.hwnd());
            let hit = SendMessageW(ghost.hwnd(), WM_NCHITTEST, None, None);
            assert_eq!(hit.0, HTTRANSPARENT as isize);
            // 外部送來的關閉要求不會讓 `Drop` 銷毀到別人的視窗
            SendMessageW(ghost.hwnd(), WM_CLOSE, None, None);
            assert!(IsWindow(Some(ghost.hwnd())).as_bool());

            ghost.set_rect(RectI32::new(-29_000, -29_500, 160, 160));
            assert_eq!(
                window_rect(&ghost),
                RectI32::new(-29_040, -29_540, 240, 240)
            );
            // 換到 150% 螢幕：舊圖先縮放，新圖到了再換上
            let big = RectI32::new(-29_000, -29_500, 240, 240);
            ghost.set_rect(big);
            let scaled = RectI32::new(-29_060, -29_560, 360, 360);
            assert_eq!(window_rect(&ghost), scaled);
            ghost.set_picture(picture(240, 60));
            assert_eq!(window_rect(&ghost), scaled);
            // 遲到的舊尺寸圖片不會改變視窗大小
            ghost.set_picture(picture(160, 40));
            assert_eq!(window_rect(&ghost), scaled);
        }
    }

    #[test]
    fn repeated_drags_leave_no_windows_or_gdi_objects() {
        const ROUNDS: u32 = 300;
        const CHILD: &str = "DESKKIT_GHOST_LEAK_CHILD";
        // 計數是整個行程的：另開只跑這項測試的行程，才不會算進同時執行的其他測試
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().expect("test exe"))
                .args([
                    "ghost_window::tests::repeated_drags_leave_no_windows_or_gdi_objects",
                    "--exact",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(CHILD, "1")
                .output()
                .expect("child test process");
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && text.contains("1 passed"),
                "{text}{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let _guard = serial();
        let mut preview = DropPreviewWindow::try_create();
        let mut ghost = None;
        let mut drag_once = |round: u32| {
            let moved = RectI32::new(-29_500, -29_500, 240, 240);
            for command in [
                DragCommand::CreateGhost { rect: OFFSCREEN },
                DragCommand::ShowPreview {
                    rect: OFFSCREEN,
                    dpi_scale: 1.0,
                },
            ] {
                assert!(apply_window_command(&command, &mut ghost, preview.as_mut()));
            }
            let live = ghost.as_mut().expect("ghost");
            live.set_picture(picture(160, 40));
            live.set_picture(picture(160, 40));
            let blocked = DragCommand::SetDropState(DropState::Blocked);
            assert!(!apply_window_command(&blocked, &mut ghost, None));
            let _ = apply_window_command(
                &DragCommand::MoveGhost { rect: moved },
                &mut ghost,
                preview.as_mut(),
            );
            assert_eq!(ghost_windows(), 1);
            // 一半走銷毀指令，一半由下一次建立時取代
            if round % 2 == 0 {
                let _ = apply_window_command(&DragCommand::DestroyGhost, &mut ghost, None);
                assert_eq!(ghost_windows(), 0);
            }
            let _ = apply_window_command(&DragCommand::HidePreview, &mut ghost, preview.as_mut());
        };
        // 先跑幾輪，讓類別註冊與系統快取穩定
        for round in 0..10 {
            drag_once(round);
        }
        let before = sample_process_health();
        for round in 0..ROUNDS {
            drag_once(round);
        }
        let after = sample_process_health();
        drop(ghost);
        drop(preview);
        assert_eq!(ghost_windows(), 0);
        println!("before {before:?}\nafter  {after:?}");
        // 容許系統快取的少量波動；每輪洩漏一個就會超過 300
        for (name, was, now) in [
            ("GDI", before.gdi_objects, after.gdi_objects),
            ("USER", before.user_objects, after.user_objects),
            ("handle", before.handle_count, after.handle_count),
        ] {
            assert!(now < was + ROUNDS / 20, "{name}: {was} -> {now}");
        }
    }
}
