//! 系統匣圖示（`Shell_NotifyIconW`）、右鍵選單、全域隱藏快捷鍵（`Ctrl+Alt+H`）與 `explorer.exe` 重啟自癒。
//!
//! 所有 Win32 資源皆採 RAII 封裝，`Drop` 時保證移除系統匣圖示、註銷快捷鍵並銷毀控制視窗（零洩漏）。

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;

use deskkit_common::ThemeMode;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, FindWindowW, GWLP_USERDATA, GetCursorPos, GetWindowLongPtrW,
    GetWindowThreadProcessId, HICON, ICONINFO, IDI_APPLICATION, LoadIconW, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, PBT_APMPOWERSTATUSCHANGE, PBT_APMRESUMEAUTOMATIC,
    PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, RegisterClassExW, RegisterWindowMessageW,
    SPI_SETDESKWALLPAPER, SPI_SETHIGHCONTRAST, SetForegroundWindow, SetWindowLongPtrW,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_APP,
    WM_DEVICECHANGE, WM_DISPLAYCHANGE, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCCREATE,
    WM_POWERBROADCAST, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_WTSSESSION_CHANGE, WNDCLASSEXW,
    WS_EX_TOOLWINDOW, WS_POPUP, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::DesktopError;

const TRAY_WINDOW_CLASS: PCWSTR = w!("DeskKitTrayControlWindowClass");
/// 系統匣控制視窗的類別名稱（第二個實例以它找到既有實例，見 [`crate::single_instance`]）。
pub const TRAY_WINDOW_CLASS_NAME: &str = "DeskKitTrayControlWindowClass";
/// 管理中心視窗的類別名稱（定義於 `deskkit-render` 的 `manager_center.rs`；兩者由 `deskkit-app` 的測試確認一致）。
pub const MANAGER_WINDOW_CLASS_NAME: &str = "DeskKitMacOSManagerWindowClass";
const WM_TRAY_ICON: u32 = WM_APP + 0x201;
const TRAY_UID: u32 = 1;
const HOTKEY_TOGGLE_HIDE_ID: i32 = 0x444B; // "DK"
const HOTKEY_TOGGLE_PEEK_ID: i32 = 0x4450; // "DP"
const VK_H: u32 = 0x48;
const VK_P: u32 = 0x50;

const CMD_OPEN_MANAGER: usize = 1000;
const CMD_TOGGLE_HIDE: usize = 1001;
const CMD_TOGGLE_LOCK: usize = 1002;
const CMD_TOGGLE_PEEK: usize = 1003;
const CMD_THEME_AUTO: usize = 1009;
const CMD_THEME_DARK: usize = 1010;
const CMD_THEME_LIGHT: usize = 1011;
const CMD_THEME_TINTED: usize = 1012;
const CMD_THEME_HIGH_CONTRAST: usize = 1013;
const CMD_RESET_LAYOUT: usize = 1020;
const CMD_QUIT: usize = 1099;

/// 系統匣選單、全域快捷鍵、`WM_DISPLAYCHANGE` 或 `TaskbarCreated` 產生的控制事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    /// 開啟非常駐「DeskKit 管理中心」設定視窗（左鍵點擊系統匣圖示或選單第一項）
    OpenManager,
    /// 切換暫時隱藏 / 顯示所有桌面小工具（直播/截圖快捷鍵 `Ctrl+Alt+H`）
    ToggleHideAll,
    /// 切換快速偷看模式（`Ctrl+Alt+P` 暫時浮現於最上層，再按一次退回桌面底層）
    TogglePeek,
    /// 切換鎖定佈局 / 編輯拖移模式
    ToggleLockLayout,
    /// 切換視覺主題（並關閉「自動（跟隨系統）」）
    SetTheme(ThemeMode),
    /// 外觀改為「自動（跟隨系統）」
    SetThemeAuto,
    /// 重設所有小工具至預設網格位置
    ResetLayout,
    /// 偵測到顯示器解析度、縮放比或多螢幕拓撲變更（`WM_DISPLAYCHANGE`）
    DisplayTopologyChanged,
    /// 偵測到 `explorer.exe` 重啟（系統匣已自動重新掛載，通知宿主重建小工具桌面 Owner）
    ExplorerRestarted,
    /// 偵測到桌面桌布更換（`WM_SETTINGCHANGE` + `SPI_SETDESKWALLPAPER`），需重建自模糊桌布快取
    WallpaperChanged,
    /// 偵測到系統主題或高對比設定異動（`WM_SETTINGCHANGE` + `SPI_SETHIGHCONTRAST` / `ImmersiveColorSet`）
    SystemSettingsChanged,
    /// 偵測到鎖定畫面或解除鎖定（`WM_WTSSESSION_CHANGE`：`true` = 鎖定，`false` = 解鎖）
    SessionLocked(bool),
    /// 偵測到系統進入睡眠/休眠（`WM_POWERBROADCAST` + `PBT_APMSUSPEND`）
    PowerSuspended,
    /// 偵測到系統自睡眠/休眠喚醒（`WM_POWERBROADCAST` + `PBT_APMRESUME*`），需重建遙測控制代碼
    PowerResumed,
    /// 偵測到外部電源/省電模式切換（`WM_POWERBROADCAST` + `PBT_APMPOWERSTATUSCHANGE`）
    PowerStatusChanged,
    /// 偵測到 USB / 藍牙裝置插拔變動（`WM_DEVICECHANGE`），供無線週邊電量即時刷新
    DevicesChanged,
    /// 結束 DeskKit
    Quit,
}

#[allow(clippy::struct_excessive_bools)]
struct TrayState {
    taskbar_created_msg: u32,
    /// 第二個實例要求「開啟管理中心」的註冊訊息（`R-07`）
    activate_msg: u32,
    hidden_all: bool,
    peeking: bool,
    locked: bool,
    theme: ThemeMode,
    theme_auto: bool,
    custom_icon: HICON,
    queue: RefCell<VecDeque<TrayCommand>>,
}

/// 系統匣圖示與全域快捷鍵控制器（RAII 自動清理）。
#[allow(clippy::struct_excessive_bools)]
pub struct SystemTrayHost {
    hwnd: HWND,
    state_ptr: *mut TrayState,
    custom_icon: HICON,
    hotkey_registered: bool,
    peek_hotkey_registered: bool,
    tray_added: bool,
    wts_registered: bool,
}

impl SystemTrayHost {
    /// 建立系統匣控制視窗、註冊系統匣圖示與 `Ctrl+Alt+H` 全域隱藏快捷鍵。
    ///
    /// # Errors
    /// 建立隱藏控制視窗失敗時回傳 [`DesktopError`]。
    pub fn create(initial_locked: bool, initial_theme: ThemeMode) -> Result<Self, DesktopError> {
        // SAFETY: 所有 Win32 結構皆已正確初始化，`state_ptr` 生命週期由 `Drop` 嚴格管理。
        unsafe {
            let hinstance = GetModuleHandleW(PCWSTR::null())?;
            let wc = WNDCLASSEXW {
                cbSize: u32::try_from(std::mem::size_of::<WNDCLASSEXW>()).unwrap_or(0),
                lpfnWndProc: Some(tray_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: TRAY_WINDOW_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&raw const wc);

            let taskbar_created_msg = RegisterWindowMessageW(w!("TaskbarCreated"));
            let custom_icon = create_deskkit_apple_hicon().unwrap_or_default();
            let activate_msg = crate::single_instance::activation_message_id();
            let state = Box::new(TrayState {
                taskbar_created_msg,
                activate_msg,
                hidden_all: false,
                peeking: false,
                locked: initial_locked,
                theme: initial_theme,
                theme_auto: false,
                custom_icon,
                queue: RefCell::new(VecDeque::new()),
            });
            let state_ptr = Box::into_raw(state);

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                TRAY_WINDOW_CLASS,
                w!("DeskKit Tray Control"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance.into()),
                Some(state_ptr.cast::<c_void>()),
            );

            let hwnd = match hwnd {
                Ok(h) if !h.0.is_null() => h,
                Ok(_) => {
                    drop(Box::from_raw(state_ptr));
                    return Err(DesktopError::WindowCreationFailed);
                }
                Err(e) => {
                    drop(Box::from_raw(state_ptr));
                    return Err(DesktopError::Win32(e));
                }
            };

            let tray_added = add_tray_icon(hwnd, custom_icon);
            let mods = HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0 | MOD_NOREPEAT.0);
            let hotkey_registered =
                RegisterHotKey(Some(hwnd), HOTKEY_TOGGLE_HIDE_ID, mods, VK_H).is_ok();
            let peek_hotkey_registered =
                RegisterHotKey(Some(hwnd), HOTKEY_TOGGLE_PEEK_ID, mods, VK_P).is_ok();
            let wts_registered =
                WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION).is_ok();

            Ok(Self {
                hwnd,
                state_ptr,
                custom_icon,
                hotkey_registered,
                peek_hotkey_registered,
                tray_added,
                wts_registered,
            })
        }
    }

    /// 同步目前宿主狀態至右鍵選單勾選顯示。
    pub fn sync_menu_state(
        &mut self,
        hidden_all: bool,
        peeking: bool,
        locked: bool,
        theme: ThemeMode,
    ) {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且僅由 UI 執行緒存取。
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).hidden_all = hidden_all;
                (*self.state_ptr).peeking = peeking;
                (*self.state_ptr).locked = locked;
                (*self.state_ptr).theme = theme;
            }
        }
    }

    /// 同步「自動（跟隨系統）」勾選狀態（開啟時其他主題項目不打勾）。
    pub fn set_theme_follows_system(&mut self, follows: bool) {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且僅由 UI 執行緒存取。
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).theme_auto = follows;
            }
        }
    }

    /// 取出目前佇列中的所有系統匣與快捷鍵指令。
    pub fn drain_commands(&mut self) -> Vec<TrayCommand> {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且僅由 UI 執行緒存取。
        unsafe {
            if self.state_ptr.is_null() {
                return Vec::new();
            }
            (*self.state_ptr).queue.borrow_mut().drain(..).collect()
        }
    }

    /// 是否成功註冊系統匣圖示。
    #[must_use]
    pub const fn is_tray_active(&self) -> bool {
        self.tray_added
    }

    /// 是否成功註冊 `Ctrl+Alt+H` 全域快捷鍵。
    #[must_use]
    pub const fn is_hotkey_active(&self) -> bool {
        self.hotkey_registered
    }
}

impl Drop for SystemTrayHost {
    fn drop(&mut self) {
        // SAFETY: 依序註銷工作階段通知、快捷鍵、移除系統匣圖示、清除 `GWLP_USERDATA`、銷毀視窗並釋放 `TrayState`。
        unsafe {
            if self.wts_registered && !self.hwnd.0.is_null() {
                let _ = WTSUnRegisterSessionNotification(self.hwnd);
            }
            if self.hotkey_registered && !self.hwnd.0.is_null() {
                let _ = UnregisterHotKey(Some(self.hwnd), HOTKEY_TOGGLE_HIDE_ID);
            }
            if self.peek_hotkey_registered && !self.hwnd.0.is_null() {
                let _ = UnregisterHotKey(Some(self.hwnd), HOTKEY_TOGGLE_PEEK_ID);
            }
            if self.tray_added && !self.hwnd.0.is_null() {
                let nid = build_tray_nid(self.hwnd, self.custom_icon);
                let _ = Shell_NotifyIconW(NIM_DELETE, &raw const nid);
            }
            if !self.custom_icon.is_invalid() {
                let _ = DestroyIcon(self.custom_icon);
            }
            if !self.hwnd.0.is_null() {
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            if !self.state_ptr.is_null() {
                drop(Box::from_raw(self.state_ptr));
                self.state_ptr = std::ptr::null_mut();
            }
        }
    }
}

/// 距離圓角矩形邊界的有符號距離場 (SDF)，用於產生超清晰抗鋸齒 Apple Squircle 系統匣專屬圖示。
fn sdf_rounded_box(px: f32, py: f32, cx: f32, cy: f32, half_w: f32, half_h: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (half_w - r);
    let qy = (py - cy).abs() - (half_h - r);
    let out_dist = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let in_dist = qx.max(qy).min(0.0);
    out_dist + in_dist - r
}

/// 程式化繪製 Apple 極簡美學 32×32 ARGB DeskKit 專屬系統匣圖示（藍紫漸層圓角方塊＋三格極簡桌面小工具幾何）。
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
unsafe fn create_deskkit_apple_hicon() -> Option<HICON> {
    const DIM: i32 = 32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: u32::try_from(std::mem::size_of::<BITMAPINFOHEADER>()).unwrap_or(40),
            biWidth: DIM,
            biHeight: -DIM, // top-down 32bpp BGRA
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    // SAFETY: 建立 32×32 DIB 與單色遮罩並轉換為 `HICON`，隨即銷毀中繼 HBITMAP。
    unsafe {
        let Ok(color_bmp) = CreateDIBSection(
            None,
            &raw const bmi,
            DIB_RGB_COLORS,
            &raw mut bits_ptr,
            None,
            0,
        ) else {
            return None;
        };
        if bits_ptr.is_null() {
            let _ = DeleteObject(color_bmp.into());
            return None;
        }
        let pixels =
            std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), (DIM * DIM * 4) as usize);

        for y in 0..DIM {
            for x in 0..DIM {
                let fx = (x as f32) + 0.5;
                let fy = (y as f32) + 0.5;
                // 主體 Squircle (30x30 置中, r=8.0)
                let d_bg = sdf_rounded_box(fx, fy, 16.0, 16.0, 14.8, 14.8, 7.6);
                let bg_cov = (0.5 - d_bg).clamp(0.0, 1.0);
                if bg_cov <= 0.001 {
                    continue;
                }

                // Apple 蔚藍 -> 靛紫平滑斜向漸層
                let t = ((fx + fy) / 64.0).clamp(0.0, 1.0);
                let mut r = 0.04 * (1.0 - t) + 0.37 * t;
                let mut g = 0.52 * (1.0 - t) + 0.36 * t;
                let mut b = 1.00 * (1.0 - t) + 0.92 * t;

                // 頂部微鏡面光澤
                let top_glow = (1.0 - (fy / 16.0)).clamp(0.0, 1.0) * 0.14;
                r = (r + top_glow).min(1.0);
                g = (g + top_glow).min(1.0);
                b = (b + top_glow).min(1.0);

                // 左側 2x2 圓角小工具方塊 + 右側兩條堆疊小工具膠囊（極簡 Apple Bento 幾何）
                let dist_left = sdf_rounded_box(fx, fy, 11.2, 16.0, 4.3, 7.6, 2.2);
                let dist_upper = sdf_rounded_box(fx, fy, 21.2, 11.8, 4.1, 3.3, 1.8);
                let dist_lower = sdf_rounded_box(fx, fy, 21.2, 20.2, 4.1, 3.3, 1.8);

                let cov_left = (0.5 - dist_left).clamp(0.0, 1.0) * 0.95;
                let cov_upper = (0.5 - dist_upper).clamp(0.0, 1.0) * 0.78;
                let cov_lower = (0.5 - dist_lower).clamp(0.0, 1.0) * 0.92;
                let tile_alpha = cov_left.max(cov_upper).max(cov_lower);

                r = r * (1.0 - tile_alpha) + tile_alpha;
                g = g * (1.0 - tile_alpha) + tile_alpha;
                b = b * (1.0 - tile_alpha) + tile_alpha;

                let idx = ((y * DIM + x) * 4) as usize;
                pixels[idx] = (b * 255.0).round() as u8;
                pixels[idx + 1] = (g * 255.0).round() as u8;
                pixels[idx + 2] = (r * 255.0).round() as u8;
                pixels[idx + 3] = (bg_cov * 255.0).round() as u8;
            }
        }

        let mask_bmp = CreateBitmap(DIM, DIM, 1, 1, None);
        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let created = CreateIconIndirect(&raw const icon_info).ok();
        let _ = DeleteObject(color_bmp.into());
        let _ = DeleteObject(mask_bmp.into());
        created
    }
}

unsafe fn build_tray_nid(hwnd: HWND, custom_icon: HICON) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>()).unwrap_or(0),
        hWnd: hwnd,
        uID: TRAY_UID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY_ICON,
        ..Default::default()
    };
    if !custom_icon.is_invalid() {
        nid.hIcon = custom_icon;
    } else if let Ok(icon) = unsafe { LoadIconW(None, IDI_APPLICATION) } {
        // SAFETY: 系統預設圖示作為最後備援。
        nid.hIcon = icon;
    }
    let tip = "DeskKit（點擊開啟管理中心 / Ctrl+Alt+H 隱藏）";
    for (dst, src) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
        *dst = src;
    }
    nid
}

unsafe fn add_tray_icon(hwnd: HWND, custom_icon: HICON) -> bool {
    // SAFETY: 傳入有效 `NOTIFYICONDATAW` 至 `Shell_NotifyIconW(NIM_ADD)`。
    unsafe {
        let nid = build_tray_nid(hwnd, custom_icon);
        Shell_NotifyIconW(NIM_ADD, &raw const nid).as_bool()
    }
}

#[allow(clippy::too_many_lines)]
unsafe fn show_tray_context_menu(hwnd: HWND, state: &TrayState) {
    // SAFETY: 建立暫時性 Win32 彈出選單並在選取後立即 `DestroyMenu`，絕不殘留 GDI/USER 物件。
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        let hide_flags = MF_STRING
            | if state.hidden_all {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
        let peek_flags = MF_STRING
            | if state.peeking {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
        let lock_flags = MF_STRING
            | if state.locked {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_OPEN_MANAGER,
            w!("開啟 DeskKit 管理中心..."),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            peek_flags,
            CMD_TOGGLE_PEEK,
            w!("快速偷看小工具置頂 (Ctrl+Alt+P)"),
        );
        let _ = AppendMenuW(
            menu,
            hide_flags,
            CMD_TOGGLE_HIDE,
            w!("暫時隱藏所有小工具 (Ctrl+Alt+H)"),
        );
        let _ = AppendMenuW(
            menu,
            lock_flags,
            CMD_TOGGLE_LOCK,
            w!("鎖定小工具位置（防誤拖）"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if state.theme_auto {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            CMD_THEME_AUTO,
            w!("主題：自動（跟隨系統）"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if !state.theme_auto && state.theme == ThemeMode::Dark {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            CMD_THEME_DARK,
            w!("主題：深色毛玻璃 (Dark)"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if !state.theme_auto && state.theme == ThemeMode::Light {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            CMD_THEME_LIGHT,
            w!("主題：淺色毛玻璃 (Light)"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if !state.theme_auto && state.theme == ThemeMode::Tinted {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            CMD_THEME_TINTED,
            w!("主題：低干擾單色 (Tinted)"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if !state.theme_auto && state.theme == ThemeMode::HighContrast {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            CMD_THEME_HIGH_CONTRAST,
            w!("主題：高對比無障礙 (High Contrast)"),
        );

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, CMD_RESET_LAYOUT, w!("重設預設網格排版"));
        let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, w!("結束 DeskKit"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&raw mut pt);
        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenuEx(
            menu,
            (TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
            pt.x,
            pt.y,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);

        let cmd = match usize::try_from(chosen.0).unwrap_or(0) {
            CMD_OPEN_MANAGER => Some(TrayCommand::OpenManager),
            CMD_TOGGLE_PEEK => Some(TrayCommand::TogglePeek),
            CMD_TOGGLE_HIDE => Some(TrayCommand::ToggleHideAll),
            CMD_TOGGLE_LOCK => Some(TrayCommand::ToggleLockLayout),
            CMD_THEME_AUTO => Some(TrayCommand::SetThemeAuto),
            CMD_THEME_DARK => Some(TrayCommand::SetTheme(ThemeMode::Dark)),
            CMD_THEME_LIGHT => Some(TrayCommand::SetTheme(ThemeMode::Light)),
            CMD_THEME_TINTED => Some(TrayCommand::SetTheme(ThemeMode::Tinted)),
            CMD_THEME_HIGH_CONTRAST => Some(TrayCommand::SetTheme(ThemeMode::HighContrast)),
            CMD_RESET_LAYOUT => Some(TrayCommand::ResetLayout),
            CMD_QUIT => Some(TrayCommand::Quit),
            _ => None,
        };
        if let Some(c) = cmd {
            state.queue.borrow_mut().push_back(c);
        }
    }
}

/// 若本行程已開啟管理中心視窗，把它帶到前景並回傳 `true`。
fn bring_own_manager_to_front() -> bool {
    let class = HSTRING::from(MANAGER_WINDOW_CLASS_NAME);
    // SAFETY: `class` 存活至呼叫返回；只對屬於本行程的視窗呼叫 `SetForegroundWindow`。
    unsafe {
        let Ok(hwnd) = FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) else {
            return false;
        };
        if hwnd.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
        if pid != GetCurrentProcessId() {
            return false;
        }
        let _ = SetForegroundWindow(hwnd);
        true
    }
}

#[allow(clippy::too_many_lines)]
unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 所有指標均驗證非空，且僅由單一 UI 執行緒進入。
    unsafe {
        if msg == WM_NCCREATE {
            let cs = lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
            if !cs.is_null() && !(*cs).lpCreateParams.is_null() {
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
            }
        }

        let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayState;
        if !state_ptr.is_null() {
            let state = &*state_ptr;
            if msg == WM_HOTKEY {
                if wparam.0 == usize::try_from(HOTKEY_TOGGLE_HIDE_ID).unwrap_or(0) {
                    state
                        .queue
                        .borrow_mut()
                        .push_back(TrayCommand::ToggleHideAll);
                    return LRESULT(0);
                }
                if wparam.0 == usize::try_from(HOTKEY_TOGGLE_PEEK_ID).unwrap_or(0) {
                    state.queue.borrow_mut().push_back(TrayCommand::TogglePeek);
                    return LRESULT(0);
                }
            }
            if msg == WM_TRAY_ICON {
                let evt = u32::try_from(lparam.0 & 0xFFFF).unwrap_or(0);
                if evt == WM_LBUTTONUP || evt == WM_LBUTTONDBLCLK {
                    state.queue.borrow_mut().push_back(TrayCommand::OpenManager);
                    return LRESULT(0);
                }
                if evt == WM_RBUTTONUP {
                    show_tray_context_menu(hwnd, state);
                    return LRESULT(0);
                }
            }
            if msg == WM_DISPLAYCHANGE {
                state
                    .queue
                    .borrow_mut()
                    .push_back(TrayCommand::DisplayTopologyChanged);
                return LRESULT(0);
            }
            if msg == WM_SETTINGCHANGE {
                let spi_action = u32::try_from(wparam.0).unwrap_or(0);
                if spi_action == SPI_SETDESKWALLPAPER.0 {
                    state
                        .queue
                        .borrow_mut()
                        .push_back(TrayCommand::WallpaperChanged);
                } else if spi_action == SPI_SETHIGHCONTRAST.0 || lparam.0 != 0 {
                    state
                        .queue
                        .borrow_mut()
                        .push_back(TrayCommand::SystemSettingsChanged);
                }
                return LRESULT(0);
            }
            if msg == WM_WTSSESSION_CHANGE {
                let evt = u32::try_from(wparam.0).unwrap_or(0);
                if evt == WTS_SESSION_LOCK {
                    state
                        .queue
                        .borrow_mut()
                        .push_back(TrayCommand::SessionLocked(true));
                } else if evt == WTS_SESSION_UNLOCK {
                    state
                        .queue
                        .borrow_mut()
                        .push_back(TrayCommand::SessionLocked(false));
                }
                return LRESULT(0);
            }
            if msg == WM_POWERBROADCAST {
                let evt = u32::try_from(wparam.0).unwrap_or(0);
                if evt == PBT_APMSUSPEND {
                    state
                        .queue
                        .borrow_mut()
                        .push_back(TrayCommand::PowerSuspended);
                } else if evt == PBT_APMRESUMEAUTOMATIC || evt == PBT_APMRESUMESUSPEND {
                    state
                        .queue
                        .borrow_mut()
                        .push_back(TrayCommand::PowerResumed);
                } else if evt == PBT_APMPOWERSTATUSCHANGE {
                    state
                        .queue
                        .borrow_mut()
                        .push_back(TrayCommand::PowerStatusChanged);
                }
                return LRESULT(1);
            }
            if msg == WM_DEVICECHANGE {
                // DBT_DEVNODES_CHANGED = 0x0007
                if wparam.0 == 0x0007 {
                    state
                        .queue
                        .borrow_mut()
                        .push_back(TrayCommand::DevicesChanged);
                }
                return LRESULT(1);
            }
            if state.activate_msg != 0 && msg == state.activate_msg {
                // 管理中心已開啟：帶到前景即可（再排入開啟指令會在使用者關閉後又彈出來）
                if !bring_own_manager_to_front() {
                    state.queue.borrow_mut().push_back(TrayCommand::OpenManager);
                }
                return LRESULT(0);
            }
            if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
                let _ = add_tray_icon(hwnd, state.custom_icon);
                state
                    .queue
                    .borrow_mut()
                    .push_back(TrayCommand::ExplorerRestarted);
                return LRESULT(0);
            }
        }

        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_class_constant_matches_registered_class_name() {
        // SAFETY: w! 產生指向靜態、以 NUL 結尾 UTF-16 字串的指標。
        let registered = unsafe { TRAY_WINDOW_CLASS.to_string() }.expect("utf16");
        assert_eq!(registered, TRAY_WINDOW_CLASS_NAME);
    }
}
