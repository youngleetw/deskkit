//! 系統匣圖示（`Shell_NotifyIconW`）、右鍵選單、全域隱藏快捷鍵（`Ctrl+Alt+H`）與 `explorer.exe` 重啟自癒。
//!
//! 所有 Win32 資源皆採 RAII 封裝，`Drop` 時保證移除系統匣圖示、註銷快捷鍵並銷毀控制視窗（零洩漏）。

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use deskkit_common::ThemeMode;
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_THREAD_AGNOSTIC,
    RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW,
};
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcessId, INFINITE, RegisterWaitForSingleObject, UnregisterWaitEx,
    WT_EXECUTEDEFAULT,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_NOSOUND, NIIF_RESPECT_QUIET_TIME,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFY_ICON_INFOTIP_FLAGS,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, FindWindowW, GWLP_USERDATA, GetCursorPos, GetWindowLongPtrW,
    GetWindowThreadProcessId, HICON, HMENU, ICONINFO, IDI_APPLICATION, IsIconic, LoadIconW,
    MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, PBT_APMPOWERSTATUSCHANGE,
    PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, PBT_POWERSETTINGCHANGE,
    PostMessageW, RegisterClassExW, RegisterWindowMessageW, SPI_SETCLIENTAREAANIMATION,
    SPI_SETDESKWALLPAPER, SPI_SETHIGHCONTRAST, SW_RESTORE, SetForegroundWindow, SetWindowLongPtrW,
    ShowWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP, WM_DEVICECHANGE, WM_DISPLAYCHANGE,
    WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCCREATE, WM_POWERBROADCAST, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_TIMECHANGE, WM_WTSSESSION_CHANGE, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
    WTS_CONSOLE_CONNECT, WTS_CONSOLE_DISCONNECT, WTS_REMOTE_CONNECT, WTS_REMOTE_DISCONNECT,
    WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::DesktopError;
use crate::popup_menu::{self, MenuPlacement};
use crate::power_notice::{self, PowerNotices};

pub(crate) const TRAY_WINDOW_CLASS: PCWSTR = w!("DeskKitTrayControlWindowClass");
/// 系統匣控制視窗的類別名稱（第二個實例以它找到既有實例，見 [`crate::single_instance`]）。
pub const TRAY_WINDOW_CLASS_NAME: &str = "DeskKitTrayControlWindowClass";
/// 管理中心視窗的類別名稱（定義於 `deskkit-render` 的 `manager_center.rs`；兩者由 `deskkit-app` 的測試確認一致）。
pub const MANAGER_WINDOW_CLASS_NAME: &str = "DeskKitMacOSManagerWindowClass";
const WM_TRAY_ICON: u32 = WM_APP + 0x201;
/// `UISettings` 的 `TextScaleFactorChanged`／`ColorValuesChanged`（執行緒集區回呼）轉投到
/// 系統匣視窗的私有訊息（`FP-23`）。
const WM_UISETTINGS_CHANGED: u32 = WM_APP + 0x202;
/// 桌面設定的登錄值改變（見 [`WallpaperWatch`]）。
const WM_DESKTOP_KEY_CHANGED: u32 = WM_APP + 0x203;
/// 系統匣選單的選擇（`wParam` = 指令 ID，`lParam` = 選單開啟時可復原的操作識別）。
const WM_TRAY_MENU_CHOICE: u32 = WM_APP + 0x204;
use deskkit_common::system_prefs::{
    WM_DWMCOLORIZATIONCOLORCHANGED, WM_SYSTEM_PREFS_CHANGED, setting_change_affects_appearance,
};

/// 把 `command` 排進佇列；佇列裡已經有一個時不重複排入（連續廣播合併成一次處理）。
fn queue_once(queue: &RefCell<VecDeque<TrayCommand>>, command: TrayCommand) {
    let mut queue = queue.borrow_mut();
    if !queue.contains(&command) {
        queue.push_back(command);
    }
}

/// 把「系統設定改變」排進佇列。
fn queue_settings_changed(queue: &RefCell<VecDeque<TrayCommand>>) {
    queue_once(queue, TrayCommand::SystemSettingsChanged);
}
const TRAY_UID: u32 = 1;
const HOTKEY_TOGGLE_HIDE_ID: i32 = 0x444B; // "DK"
const HOTKEY_TOGGLE_PEEK_ID: i32 = 0x4450; // "DP"
const VK_H: u32 = 0x48;
const VK_P: u32 = 0x50;
/// Ctrl+Alt+W：開啟（或帶到前景）管理中心（小工具卡片不搶鍵盤焦點，鍵盤使用者由此進入設定）
const HOTKEY_OPEN_MANAGER_ID: i32 = 0x444D; // "DM"
const VK_W: u32 = 0x57;

const CMD_OPEN_MANAGER: usize = 1000;
const CMD_OPEN_UPDATES: usize = 1004;
const CMD_TOGGLE_HIDE: usize = 1001;
const CMD_TOGGLE_LOCK: usize = 1002;
const CMD_TOGGLE_PEEK: usize = 1003;
const CMD_THEME_AUTO: usize = 1009;
const CMD_THEME_DARK: usize = 1010;
const CMD_THEME_LIGHT: usize = 1011;
const CMD_THEME_TINTED: usize = 1012;
const CMD_THEME_HIGH_CONTRAST: usize = 1013;
const CMD_RESET_LAYOUT: usize = 1020;
const CMD_UNDO_STACK: usize = 1030;
const CMD_QUIT: usize = 1099;
/// 情境（`R-27`）：子選單中的第 n 個情境為 `CMD_SCENE_FIRST + n`（最多 12 個）。
const CMD_SCENE_FIRST: usize = 1200;
const CMD_SCENE_LAST: usize = 1211;
const CMD_SCENE_SAVE_DESKTOP: usize = 1214;
const CMD_SCENE_MANAGE: usize = 1215;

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
    /// 復原上一個堆疊操作（`FP-95`；不需要卡片取得焦點）：選單開啟時的操作識別（之後已失效時由宿主
    /// 說明「無法復原」，不會默默不做事）
    UndoStackOp(u64),
    /// 偵測到顯示器解析度、縮放比或多螢幕拓撲變更（`WM_DISPLAYCHANGE`）
    DisplayTopologyChanged,
    /// 偵測到 `explorer.exe` 重啟（系統匣已自動重新掛載，通知宿主重建小工具桌面 Owner）
    ExplorerRestarted,
    /// 偵測到桌面桌布更換（`WM_SETTINGCHANGE` + `SPI_SETDESKWALLPAPER`），需重建自模糊桌布快取
    WallpaperChanged,
    /// 桌面設定的登錄值改變；可能是桌布投影片換圖，也可能與桌布無關
    DesktopKeyChanged,
    /// 偵測到系統主題、高對比或動畫效果設定異動（`WM_SETTINGCHANGE` + `SPI_SETHIGHCONTRAST` /
    /// `SPI_SETCLIENTAREAANIMATION` / `ImmersiveColorSet`）
    SystemSettingsChanged,
    /// 偵測到鎖定畫面或解除鎖定（`WM_WTSSESSION_CHANGE`：`true` = 鎖定，`false` = 解鎖）
    SessionLocked(bool),
    /// 偵測到系統進入睡眠/休眠（`WM_POWERBROADCAST` + `PBT_APMSUSPEND`）
    PowerSuspended,
    /// 偵測到系統自睡眠/休眠喚醒，需重建遙測控制代碼。`user` 為真（`PBT_APMRESUMESUSPEND`）表示有人在用，
    /// 只在有人時才會跟著自動喚醒（`PBT_APMRESUMEAUTOMATIC`）再送一次
    PowerResumed {
        /// 使用者在電腦前
        user: bool,
    },
    /// 這個工作階段的螢幕開啟（含變暗）或關閉（`GUID_SESSION_DISPLAY_STATUS`；登記後立即收到一次）
    DisplayOn(bool),
    /// 工作階段連上或中斷（遠端桌面、快速切換使用者）
    SessionConnected(bool),
    /// 偵測到外部電源/省電模式切換（`WM_POWERBROADCAST` + `PBT_APMPOWERSTATUSCHANGE`）
    PowerStatusChanged,
    /// Windows 省電模式開啟或關閉（`GUID_POWER_SAVING_STATUS`；登記後立即收到一次目前的狀態）
    BatterySaverChanged(bool),
    /// 系統時間被調整（`WM_TIMECHANGE`）：以時間預約的工作要重新對時
    SystemTimeChanged,
    /// 偵測到 USB / 藍牙裝置插拔變動（`WM_DEVICECHANGE`），供無線週邊電量即時刷新
    DevicesChanged,
    /// Windows 詢問是否可以登出／關機（`WM_QUERYENDSESSION`）：立即寫入所有資料，但繼續執行
    /// （使用者或其他程式可能取消登出）
    SessionEnding,
    /// 登出或關機被取消（`WM_ENDSESSION` 且 `wParam` 為假）：繼續執行
    SessionEndCanceled,
    /// 收件匣有 `.dkwidget` 安裝要求（第二個實例的 `--install <檔案>`，`FP-33`）：開啟管理中心並顯示同意面板
    InstallRequest,
    /// 開啟管理中心的「軟體更新」（系統匣「檢查更新…」或點擊更新通知，`FP-24`）
    OpenUpdates,
    /// 使用者點了以 [`SystemTrayHost::show_notification_for`] 送出、帶有點擊目標的通知（小工具通知的備援，`FP-34`）
    NotificationClicked(u64),
    /// 使用者從系統匣選單按「結束」：唯一會在結束時安裝已下載更新（`FP-24`）的結束方式
    Quit,
    /// 不是使用者主動要求的結束（`deskkit-app --quit`——安裝與移除腳本用——或 `WM_ENDSESSION` 確定
    /// 登出／關機）：寫入資料後結束，**絕不**交給更新程式
    QuitForMaintenance,
    /// 切換到「情境」子選單中的第 n 個情境（`R-27`）
    SwitchScene(u8),
    /// 「將目前桌面儲存為情境…」
    SaveSceneFromDesktop,
    /// 「管理情境…」：開啟管理中心的「外觀與螢幕」
    OpenScenes,
}

/// 與結束相關的視窗訊息分類（純邏輯，便於測試）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitSignal {
    /// `WM_QUERYENDSESSION`：先寫入資料，回覆「可以結束」
    SessionEnding,
    /// `WM_ENDSESSION` 且 `wParam` 為真：工作階段確定結束
    SessionEnded,
    /// `WM_ENDSESSION` 且 `wParam` 為假：登出被取消，繼續執行
    SessionEndCanceled,
    /// 註冊訊息 [`crate::single_instance::QUIT_MESSAGE_NAME`]：正常結束
    QuitRequested,
}

/// 登出／關機時在系統匣視窗程序內同步呼叫的函式（寫出延後中的資料，`FP-14`）。
static END_SESSION_HOOK: OnceLock<fn()> = OnceLock::new();

/// 設定登出／關機的同步寫出函式（只能設定一次；函式必須不阻塞，例如以 `try_lock` 取鎖）。
pub fn set_end_session_hook(hook: fn()) {
    let _ = END_SESSION_HOOK.set(hook);
}

fn run_end_session_hook() {
    if let Some(hook) = END_SESSION_HOOK.get() {
        hook();
    }
}

const WM_QUERYENDSESSION_ID: u32 = 0x0011;
const WM_ENDSESSION_ID: u32 = 0x0016;

/// 把視窗訊息分類為結束相關訊號（不是則回傳 `None`）。`quit_msg` 為 0 表示註冊訊息不可用。
#[must_use]
pub(crate) const fn classify_exit_message(
    msg: u32,
    wparam: usize,
    quit_msg: u32,
) -> Option<ExitSignal> {
    if msg == WM_QUERYENDSESSION_ID {
        return Some(ExitSignal::SessionEnding);
    }
    if msg == WM_ENDSESSION_ID {
        return Some(if wparam != 0 {
            ExitSignal::SessionEnded
        } else {
            ExitSignal::SessionEndCanceled
        });
    }
    if quit_msg != 0 && msg == quit_msg {
        return Some(ExitSignal::QuitRequested);
    }
    None
}

/// 結束訊號要排入的指令與視窗程序的回傳值。
///
/// `WM_QUERYENDSESSION` 回傳 `TRUE`（同意結束）；寫入由主迴圈在下一次取訊息之前完成——
/// `WM_ENDSESSION` 是傳送訊息，只會在主迴圈下一次取訊息時才分派，因此資料一定先寫完。
#[must_use]
pub const fn exit_signal_response(signal: ExitSignal) -> (Option<TrayCommand>, isize) {
    match signal {
        ExitSignal::SessionEnding => (Some(TrayCommand::SessionEnding), 1),
        ExitSignal::SessionEnded | ExitSignal::QuitRequested => {
            (Some(TrayCommand::QuitForMaintenance), 0)
        }
        ExitSignal::SessionEndCanceled => (Some(TrayCommand::SessionEndCanceled), 0),
    }
}

/// 這個結束訊號是否要先關掉本執行緒開著的選單（系統匣或小工具右鍵選單）。
///
/// 選單的模態迴圈開著時主迴圈停住；關掉選單讓控制權回到主迴圈，盡快寫入資料並結束。
/// 登出被取消時不動使用者的選單。
#[must_use]
pub const fn exit_signal_cancels_menus(signal: ExitSignal) -> bool {
    !matches!(signal, ExitSignal::SessionEndCanceled)
}

#[allow(clippy::struct_excessive_bools)]
struct TrayState {
    taskbar_created_msg: u32,
    /// 第二個實例要求「開啟管理中心」的註冊訊息（`R-07`）
    activate_msg: u32,
    /// `deskkit-app --quit` 要求正常結束的註冊訊息
    quit_msg: u32,
    /// `deskkit-app --install <檔案>` 要求處理收件匣安裝要求的註冊訊息（`FP-33`）
    install_msg: u32,
    /// 最近一則通知被點擊時要開啟「軟體更新」（而不是一般的管理中心）
    notification_opens_updates: Cell<bool>,
    hidden_all: bool,
    peeking: bool,
    locked: bool,
    theme: ThemeMode,
    theme_auto: bool,
    /// 可復原的堆疊操作：(選單文字, 到期時間, 操作識別)（`FP-95`；`None` = 沒有）
    stack_undo: Option<(String, Instant, u64)>,
    custom_icon: HICON,
    /// 情境名稱（子選單）與作用中的索引（`R-27`）
    scenes: Vec<String>,
    active_scene: Option<usize>,
    /// 系統匣圖示目前是否已註冊（`TaskbarCreated` 重新註冊時更新）
    icon_added: Cell<bool>,
    queue: RefCell<VecDeque<TrayCommand>>,
    /// 最近一則通知的點擊目標（`None` = 點擊時開啟管理中心）
    balloon_target: Cell<Option<u64>>,
    /// 省電模式改變時會收到通知；否則在電源狀態改變時自己讀
    saver_reported: Cell<bool>,
}

/// 系統匣圖示註冊失敗後，兩次補註冊之間的最短間隔。
const ICON_RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// 系統匣圖示與全域快捷鍵控制器（RAII 自動清理）。
#[allow(clippy::struct_excessive_bools)]
pub struct SystemTrayHost {
    hwnd: HWND,
    state_ptr: *mut TrayState,
    custom_icon: HICON,
    hotkey_registered: bool,
    peek_hotkey_registered: bool,
    open_manager_hotkey_registered: bool,
    wts_registered: bool,
    /// 上一次補註冊系統匣圖示的時間
    last_icon_attempt: Option<Instant>,
    /// 圖示尚未註冊成功時暫存的通知（標題、內文、是否無聲、要求時間），圖示註冊後立即顯示（過時的捨棄）
    pending_notification: Option<(String, String, bool, Instant)>,
    /// 「文字大小」、系統色與「動畫效果」變更事件的訂閱（`FP-23`；這些設定不一定廣播
    /// `WM_SETTINGCHANGE`）
    ui_settings_watch: Option<UiSettingsWatch>,
    /// 桌布投影片換圖的通知
    wallpaper_watch: Option<WallpaperWatch>,
    /// 省電模式的通知
    power_notices: Option<PowerNotices>,
}

/// `UISettings` 事件訂閱與取消用的 token（`FP-23`）。
struct UiSettingsWatch {
    settings: windows::UI::ViewManagement::UISettings,
    text: i64,
    colors: Option<i64>,
    /// `AnimationsEnabledChanged`（`IUISettings6`）：「動畫效果」開關不一定以
    /// `SPI_SETCLIENTAREAANIMATION` 廣播 `WM_SETTINGCHANGE`
    animations: Option<i64>,
    /// `AdvancedEffectsEnabledChanged`：「透明效果」開關與省電模式
    transparency: Option<i64>,
}

impl UiSettingsWatch {
    /// 取消所有訂閱。
    fn unsubscribe(self) {
        let _ = self.settings.RemoveTextScaleFactorChanged(self.text);
        if let Some(token) = self.colors {
            let _ = self.settings.RemoveColorValuesChanged(token);
        }
        if let Some(token) = self.animations {
            let _ = self.settings.RemoveAnimationsEnabledChanged(token);
        }
        if let Some(token) = self.transparency {
            let _ = self.settings.RemoveAdvancedEffectsEnabledChanged(token);
        }
    }
}

/// 監看 `HKCU\Control Panel\Desktop`：桌布投影片換圖時 Explorer 會寫入這裡，但不保證廣播
/// `SPI_SETDESKWALLPAPER`。由執行緒集區等待核心事件，沒有變更時不會喚醒任何執行緒。
struct WallpaperWatch {
    key: HKEY,
    event: HANDLE,
    wait: HANDLE,
}

impl WallpaperWatch {
    fn new(hwnd: HWND) -> Option<Self> {
        unsafe extern "system" fn changed(context: *mut c_void, _timed_out: bool) {
            // SAFETY: `context` 是視窗代碼；`PostMessageW` 可從任何執行緒呼叫，視窗已銷毀時只會回傳錯誤。
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(context)),
                    WM_DESKTOP_KEY_CHANGED,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        // SAFETY: 所有輸出參數都指向有效的區域變數；失敗時已取得的代碼由 `Drop` 關閉。
        unsafe {
            let mut watch = Self {
                key: HKEY::default(),
                event: CreateEventW(None, false, false, PCWSTR::null()).ok()?,
                wait: HANDLE::default(),
            };
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                w!("Control Panel\\Desktop"),
                None,
                KEY_NOTIFY,
                &raw mut watch.key,
            )
            .ok()
            .ok()?;
            watch.arm()?;
            RegisterWaitForSingleObject(
                &raw mut watch.wait,
                watch.event,
                Some(changed),
                Some(hwnd.0),
                INFINITE,
                WT_EXECUTEDEFAULT,
            )
            .ok()?;
            Some(watch)
        }
    }

    /// 要求下一次變更的通知（每次通知只有效一次）。
    fn arm(&self) -> Option<()> {
        // SAFETY: `key` 與 `event` 在 `self` 存活期間有效；非同步模式不會阻塞。
        unsafe {
            RegNotifyChangeKeyValue(
                self.key,
                false,
                REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_THREAD_AGNOSTIC,
                Some(self.event),
                true,
            )
            .ok()
            .ok()
        }
    }
}

impl Drop for WallpaperWatch {
    fn drop(&mut self) {
        // SAFETY: 先停止等待並等回呼結束，再關閉它使用的事件與登錄機碼；每個代碼只關閉一次。
        unsafe {
            if !self.wait.is_invalid() {
                let _ = UnregisterWaitEx(self.wait, Some(INVALID_HANDLE_VALUE));
            }
            if !self.key.is_invalid() {
                let _ = RegCloseKey(self.key);
            }
            let _ = CloseHandle(self.event);
        }
    }
}

/// 訂閱 `UISettings` 的 `TextScaleFactorChanged`、`ColorValuesChanged` 與 `AnimationsEnabledChanged`：
/// 事件在執行緒集區觸發，這裡只把它轉投成系統匣視窗的 [`WM_UISETTINGS_CHANGED`]，實際讀值與套用都在
/// UI 執行緒進行。
fn watch_ui_settings(hwnd: HWND) -> Option<UiSettingsWatch> {
    let settings = windows::UI::ViewManagement::UISettings::new().ok()?;
    // HWND 不是 `Send`：以整數保存，回呼中再還原
    let target = hwnd.0 as isize;
    let post = move || {
        // SAFETY: `PostMessageW` 可從任何執行緒呼叫；視窗已銷毀時只會回傳錯誤。
        unsafe {
            let _ = PostMessageW(
                Some(HWND(target as *mut c_void)),
                WM_UISETTINGS_CHANGED,
                WPARAM(0),
                LPARAM(0),
            );
        }
    };
    let on_text = windows::Foundation::TypedEventHandler::new(move |_, _| {
        post();
        Ok(())
    });
    let text_token = settings.TextScaleFactorChanged(&on_text).ok()?;
    let on_colors = windows::Foundation::TypedEventHandler::new(move |_, _| {
        post();
        Ok(())
    });
    let color_token = settings.ColorValuesChanged(&on_colors).ok();
    let on_animations = windows::Foundation::TypedEventHandler::new(move |_, _| {
        post();
        Ok(())
    });
    let animations_token = settings.AnimationsEnabledChanged(&on_animations).ok();
    let on_transparency = windows::Foundation::TypedEventHandler::new(move |_, _| {
        post();
        Ok(())
    });
    let transparency_token = settings
        .AdvancedEffectsEnabledChanged(&on_transparency)
        .ok();
    Some(UiSettingsWatch {
        settings,
        text: text_token,
        colors: color_token,
        animations: animations_token,
        transparency: transparency_token,
    })
}

/// 把系統偏好變更轉告本行程的管理中心視窗（它開著時宿主主迴圈暫停，需自行重讀並重排版）。
fn forward_settings_change_to_manager() {
    let class = HSTRING::from(MANAGER_WINDOW_CLASS_NAME);
    // SAFETY: `class` 存活至呼叫返回；只投遞訊息給屬於本行程的視窗。
    unsafe {
        let Ok(hwnd) = FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) else {
            return;
        };
        if hwnd.0.is_null() {
            return;
        }
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
        if pid == GetCurrentProcessId() {
            let _ = PostMessageW(Some(hwnd), WM_SYSTEM_PREFS_CHANGED, WPARAM(0), LPARAM(0));
        }
    }
}

/// 暫存的通知最多保留多久：圖示很晚才註冊成功時，不再跳出已經過時的通知。
const PENDING_NOTIFICATION_TTL: Duration = Duration::from_secs(120);

/// 系統匣提示文字是否標示安全模式（`FP-18`；圖示重新註冊時沿用）。
static SAFE_MODE_TIP: AtomicBool = AtomicBool::new(false);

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
                quit_msg: crate::single_instance::quit_message_id(),
                install_msg: crate::single_instance::install_message_id(),
                hidden_all: false,
                peeking: false,
                locked: initial_locked,
                theme: initial_theme,
                theme_auto: false,
                stack_undo: None,
                custom_icon,
                scenes: Vec::new(),
                active_scene: None,
                icon_added: Cell::new(false),
                notification_opens_updates: Cell::new(false),
                queue: RefCell::new(VecDeque::new()),
                balloon_target: Cell::new(None),
                saver_reported: Cell::new(false),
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

            (*state_ptr)
                .icon_added
                .set(add_tray_icon(hwnd, custom_icon));
            let mods = HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0 | MOD_NOREPEAT.0);
            let hotkey_registered =
                RegisterHotKey(Some(hwnd), HOTKEY_TOGGLE_HIDE_ID, mods, VK_H).is_ok();
            let peek_hotkey_registered =
                RegisterHotKey(Some(hwnd), HOTKEY_TOGGLE_PEEK_ID, mods, VK_P).is_ok();
            let open_manager_hotkey_registered =
                RegisterHotKey(Some(hwnd), HOTKEY_OPEN_MANAGER_ID, mods, VK_W).is_ok();
            let wts_registered =
                WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION).is_ok();
            let power_notices = PowerNotices::register(hwnd);
            (*state_ptr)
                .saver_reported
                .set(power_notices.reports_saver());

            Ok(Self {
                hwnd,
                state_ptr,
                custom_icon,
                hotkey_registered,
                peek_hotkey_registered,
                open_manager_hotkey_registered,
                wts_registered,
                last_icon_attempt: Some(Instant::now()),
                pending_notification: None,
                ui_settings_watch: watch_ui_settings(hwnd),
                wallpaper_watch: WallpaperWatch::new(hwnd),
                power_notices: Some(power_notices),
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

    /// 同步可復原的堆疊操作（`FP-95`）：`Some((選單文字, 到期時間, 操作識別))`；沒有或已失效時 `None`
    /// （版面鎖定時照常傳入，選單依鎖定狀態變灰）。選單開啟時才比對到期時間。
    pub fn set_stack_undo(&mut self, undo: Option<(&str, Instant, u64)>) {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且僅由 UI 執行緒存取。
        unsafe {
            if !self.state_ptr.is_null() {
                let state = &mut *self.state_ptr;
                let same = match (&state.stack_undo, undo) {
                    (Some((label, at, op)), Some((new_label, new_at, new_op))) => {
                        label == new_label && *at == new_at && *op == new_op
                    }
                    (None, None) => true,
                    _ => false,
                };
                if !same {
                    state.stack_undo = undo.map(|(label, at, op)| (label.to_string(), at, op));
                }
            }
        }
    }

    /// 同步「情境」子選單（名稱與作用中的索引；沒變時不改）。
    pub fn set_scenes(&mut self, names: &[String], active: Option<usize>) {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且僅由 UI 執行緒存取。
        unsafe {
            if !self.state_ptr.is_null() {
                let state = &mut *self.state_ptr;
                if state.scenes != names {
                    state.scenes = names.to_vec();
                }
                state.active_scene = active;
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
        self.rearm_wallpaper_watch(|_| true);
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且僅由 UI 執行緒存取。
        unsafe {
            if self.state_ptr.is_null() {
                return Vec::new();
            }
            (*self.state_ptr).queue.borrow_mut().drain(..).collect()
        }
    }

    /// 只取出符合條件的指令，其餘留在佇列（順序不變）。管理中心開啟期間用它處理大部分指令；
    /// 結束與登出留著，等管理中心關閉後由主迴圈處理。
    pub fn drain_matching(&mut self, wanted: impl Fn(&TrayCommand) -> bool) -> Vec<TrayCommand> {
        self.rearm_wallpaper_watch(&wanted);
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且僅由 UI 執行緒存取。
        unsafe {
            if self.state_ptr.is_null() {
                return Vec::new();
            }
            let mut queue = (*self.state_ptr).queue.borrow_mut();
            let (taken, kept): (Vec<_>, Vec<_>) = queue.drain(..).partition(|c| wanted(c));
            queue.extend(kept);
            taken
        }
    }

    /// 佇列中是否有等待處理的結束或登出指令（管理中心開啟時據此提早關閉，讓主迴圈寫入資料並結束）。
    #[must_use]
    pub fn has_pending_exit(&self) -> bool {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且僅由 UI 執行緒存取。
        unsafe {
            !self.state_ptr.is_null()
                && (*self.state_ptr).queue.borrow().iter().any(|c| {
                    matches!(
                        c,
                        TrayCommand::Quit
                            | TrayCommand::QuitForMaintenance
                            | TrayCommand::SessionEnding
                    )
                })
        }
    }

    /// 是否成功註冊系統匣圖示。
    #[must_use]
    pub fn is_tray_active(&self) -> bool {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且僅由 UI 執行緒存取。
        unsafe { !self.state_ptr.is_null() && (*self.state_ptr).icon_added.get() }
    }

    /// 系統匣圖示尚未註冊（例如開機時 Explorer 還沒準備好）時補註冊；
    /// 每 [`ICON_RETRY_INTERVAL`] 最多嘗試一次。回傳圖示目前是否已註冊。
    pub fn ensure_icon(&mut self) -> bool {
        if self.is_tray_active() {
            return true;
        }
        if self
            .last_icon_attempt
            .is_some_and(|at| at.elapsed() < ICON_RETRY_INTERVAL)
        {
            return false;
        }
        self.last_icon_attempt = Some(Instant::now());
        // SAFETY: `self.hwnd` 與 `self.state_ptr` 在 `self` 存活期間有效且僅由 UI 執行緒存取。
        unsafe {
            if self.hwnd.0.is_null() || self.state_ptr.is_null() {
                return false;
            }
            let added = add_tray_icon(self.hwnd, self.custom_icon);
            (*self.state_ptr).icon_added.set(added);
            if added {
                if let Some((title, body, silent, at)) = self.pending_notification.take() {
                    if at.elapsed() <= PENDING_NOTIFICATION_TTL {
                        let _ = self.show_notification_inner(&title, &body, silent);
                    }
                }
            }
            added
        }
    }

    /// 顯示一則系統通知（Windows 11 以通知橫幅呈現；遵守「專注輔助」與首次登入安靜時段）。
    /// 使用者點擊通知會開啟管理中心。系統匣圖示尚未註冊時先暫存，註冊成功後再顯示。
    pub fn show_notification(&mut self, title: &str, body: &str) -> bool {
        self.show_notification_for(title, body, false, None)
    }

    /// 同 [`Self::show_notification`]，但點擊通知開啟管理中心的「軟體更新」（`FP-24`）。
    pub fn show_update_notification(&mut self, title: &str, body: &str) -> bool {
        self.set_notification_target(true, None);
        self.show_notification_inner(title, body, false)
    }

    /// 顯示一則系統通知；`target` 不為 `None` 時，使用者點擊通知會產生
    /// [`TrayCommand::NotificationClicked`]（只記得最近一則的目標，小工具通知的備援，`FP-34`）。
    /// `silent` 為 `true` 時不播放通知音效。
    pub fn show_notification_for(
        &mut self,
        title: &str,
        body: &str,
        silent: bool,
        target: Option<u64>,
    ) -> bool {
        self.set_notification_target(false, target);
        self.show_notification_inner(title, body, silent)
    }

    /// 記下最近一則通知被點擊時要做什麼：開啟「軟體更新」，或交回小工具通知的點擊目標。
    fn set_notification_target(&self, updates: bool, target: Option<u64>) {
        // SAFETY: `state_ptr` 在 `self` 存活期間有效且僅由 UI 執行緒存取。
        if let Some(state) = unsafe { self.state_ptr.as_ref() } {
            state.notification_opens_updates.set(updates);
            state.balloon_target.set(target);
        }
    }

    fn show_notification_inner(&mut self, title: &str, body: &str, silent: bool) -> bool {
        if !self.is_tray_active() {
            self.pending_notification =
                Some((title.to_string(), body.to_string(), silent, Instant::now()));
            return false;
        }
        let sound = if silent {
            NIIF_NOSOUND
        } else {
            NOTIFY_ICON_INFOTIP_FLAGS::default()
        };
        // SAFETY: `self.hwnd` 是本物件建立的有效系統匣視窗；結構在呼叫期間有效。
        unsafe {
            let mut nid = NOTIFYICONDATAW {
                cbSize: u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>()).unwrap_or(0),
                hWnd: self.hwnd,
                uID: TRAY_UID,
                uFlags: NIF_INFO,
                dwInfoFlags: NIIF_INFO | NIIF_RESPECT_QUIET_TIME | sound,
                ..Default::default()
            };
            copy_truncated_utf16(&mut nid.szInfoTitle, title);
            copy_truncated_utf16(&mut nid.szInfo, body);
            Shell_NotifyIconW(NIM_MODIFY, &raw const nid).as_bool()
        }
    }

    /// 在系統匣提示文字標示（或取消標示）安全模式。
    pub fn set_safe_mode_indicator(&mut self, on: bool) {
        if SAFE_MODE_TIP.swap(on, Ordering::AcqRel) == on || !self.is_tray_active() {
            return;
        }
        // SAFETY: `self.hwnd` 是本物件建立的有效系統匣視窗；結構在呼叫期間有效。
        unsafe {
            let mut nid = build_tray_nid(self.hwnd, self.custom_icon);
            nid.uFlags = NIF_TIP;
            let _ = Shell_NotifyIconW(NIM_MODIFY, &raw const nid);
        }
    }

    /// 是否成功註冊 `Ctrl+Alt+H` 全域快捷鍵。
    #[must_use]
    pub const fn is_hotkey_active(&self) -> bool {
        self.hotkey_registered
    }
}

impl SystemTrayHost {
    /// 這次會取走桌面設定變更時，要求下一次通知。先重新監看、再處理這一次，中間的變更才不會漏掉。
    fn rearm_wallpaper_watch(&self, wanted: impl Fn(&TrayCommand) -> bool) {
        // SAFETY: `state_ptr` 由 `create` 建立並在 `Drop` 才釋放，只在 UI 執行緒存取。
        let taken = unsafe {
            !self.state_ptr.is_null()
                && takes_desktop_change(&(*self.state_ptr).queue.borrow(), wanted)
        };
        if let Some(watch) = self.wallpaper_watch.as_ref().filter(|_| taken) {
            let _ = watch.arm();
        }
    }
}

/// 這次取出的指令裡有沒有桌面設定變更。留在佇列裡的不算：通知每次只送一次，太早重新監看會一直重複。
fn takes_desktop_change(
    queue: &VecDeque<TrayCommand>,
    wanted: impl Fn(&TrayCommand) -> bool,
) -> bool {
    queue
        .iter()
        .any(|c| *c == TrayCommand::DesktopKeyChanged && wanted(c))
}

impl Drop for SystemTrayHost {
    fn drop(&mut self) {
        // SAFETY: 依序註銷工作階段通知、快捷鍵、移除系統匣圖示、清除 `GWLP_USERDATA`、銷毀視窗並釋放 `TrayState`。
        unsafe {
            if let Some(watch) = self.ui_settings_watch.take() {
                watch.unsubscribe();
            }
            self.wallpaper_watch = None;
            self.power_notices = None;
            if self.wts_registered && !self.hwnd.0.is_null() {
                let _ = WTSUnRegisterSessionNotification(self.hwnd);
            }
            if self.hotkey_registered && !self.hwnd.0.is_null() {
                let _ = UnregisterHotKey(Some(self.hwnd), HOTKEY_TOGGLE_HIDE_ID);
            }
            if self.peek_hotkey_registered && !self.hwnd.0.is_null() {
                let _ = UnregisterHotKey(Some(self.hwnd), HOTKEY_TOGGLE_PEEK_ID);
            }
            if self.open_manager_hotkey_registered && !self.hwnd.0.is_null() {
                let _ = UnregisterHotKey(Some(self.hwnd), HOTKEY_OPEN_MANAGER_ID);
            }
            if self.is_tray_active() && !self.hwnd.0.is_null() {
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

/// 建立 32×32 ARGB DeskKit 系統匣圖示（藍紫漸層圓角方塊＋三格小工具幾何，見 `app_icon`）。
#[allow(clippy::cast_sign_loss)]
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
        // 與內嵌於主程式的 deskkit.ico 共用同一份幾何（見 `app_icon`）
        let art = crate::app_icon::render_app_icon_bgra(DIM as u32);
        pixels.copy_from_slice(&art);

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

/// 把字串複製到固定長度的 UTF-16 欄位：保留結尾 NUL，超出時在字元邊界截斷（不切開代理對）。
fn copy_truncated_utf16(dst: &mut [u16], src: &str) {
    let capacity = dst.len().saturating_sub(1);
    let mut written = 0;
    for ch in src.chars() {
        let mut buf = [0u16; 2];
        let units = ch.encode_utf16(&mut buf);
        if written + units.len() > capacity {
            break;
        }
        dst[written..written + units.len()].copy_from_slice(units);
        written += units.len();
    }
    if let Some(end) = dst.get_mut(written) {
        *end = 0;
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
    let tip = if SAFE_MODE_TIP.load(Ordering::Acquire) {
        "DeskKit — 安全模式（按一下以查看）"
    } else {
        "DeskKit（點擊開啟管理中心 / Ctrl+Alt+H 隱藏）"
    };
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

/// 開啟系統匣選單時的狀態（選單在另一條執行緒建立與顯示，見 [`crate::popup_menu`]）。
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
struct TrayMenuSnapshot {
    hidden_all: bool,
    peeking: bool,
    locked: bool,
    theme: ThemeMode,
    theme_auto: bool,
    /// 「復原…」的 (文字, 可點選)；不列出時為 `None`
    undo: Option<(String, bool)>,
    scenes: Vec<String>,
    active_scene: Option<usize>,
}

/// 在游標位置打開系統匣選單並立即返回；選擇以 [`WM_TRAY_MENU_CHOICE`] 送回系統匣視窗。
fn show_tray_context_menu(hwnd: HWND, state: &TrayState) {
    let undo = tray_undo_item(
        state
            .stack_undo
            .as_ref()
            .map(|(label, at, op)| (label.as_str(), *at, *op)),
        Instant::now(),
        state.locked,
    );
    let undo_op = undo.map_or(0, |(_, _, op)| op);
    let snapshot = TrayMenuSnapshot {
        hidden_all: state.hidden_all,
        peeking: state.peeking,
        locked: state.locked,
        theme: state.theme,
        theme_auto: state.theme_auto,
        undo: undo.map(|(label, enabled, _)| (label.to_string(), enabled)),
        scenes: state.scenes.clone(),
        active_scene: state.active_scene,
    };
    let mut pt = POINT::default();
    // SAFETY: 寫入本地變數。
    unsafe {
        let _ = GetCursorPos(&raw mut pt);
    }
    // HWND 不是 `Send`：以整數保存，回呼中再還原
    let target = hwnd.0 as isize;
    let _ = popup_menu::show(
        MenuPlacement {
            align: TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            at: (pt.x, pt.y),
            focus_after: hwnd,
        },
        // SAFETY: 建立新的選單並交給 `popup_menu` 顯示與銷毀。
        move || unsafe { build_tray_menu(&snapshot) },
        move |chosen| {
            if chosen == 0 {
                return;
            }
            // SAFETY: `PostMessageW` 可從任何執行緒呼叫；視窗已銷毀時只會回傳錯誤。
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(target as *mut c_void)),
                    WM_TRAY_MENU_CHOICE,
                    WPARAM(chosen),
                    LPARAM(isize::try_from(undo_op).unwrap_or(0)),
                );
            }
        },
    );
}

/// 系統匣選單的指令 ID 對應的指令；`undo_op` 為選單開啟時可復原的操作識別。
fn tray_menu_command(chosen: usize, undo_op: u64) -> Option<TrayCommand> {
    Some(match chosen {
        CMD_OPEN_MANAGER => TrayCommand::OpenManager,
        CMD_OPEN_UPDATES => TrayCommand::OpenUpdates,
        CMD_TOGGLE_PEEK => TrayCommand::TogglePeek,
        CMD_TOGGLE_HIDE => TrayCommand::ToggleHideAll,
        CMD_TOGGLE_LOCK => TrayCommand::ToggleLockLayout,
        CMD_THEME_AUTO => TrayCommand::SetThemeAuto,
        CMD_THEME_DARK => TrayCommand::SetTheme(ThemeMode::Dark),
        CMD_THEME_LIGHT => TrayCommand::SetTheme(ThemeMode::Light),
        CMD_THEME_TINTED => TrayCommand::SetTheme(ThemeMode::Tinted),
        CMD_THEME_HIGH_CONTRAST => TrayCommand::SetTheme(ThemeMode::HighContrast),
        CMD_RESET_LAYOUT => TrayCommand::ResetLayout,
        CMD_UNDO_STACK => TrayCommand::UndoStackOp(undo_op),
        CMD_QUIT => TrayCommand::Quit,
        id @ CMD_SCENE_FIRST..=CMD_SCENE_LAST => {
            TrayCommand::SwitchScene(u8::try_from(id - CMD_SCENE_FIRST).ok()?)
        }
        CMD_SCENE_SAVE_DESKTOP => TrayCommand::SaveSceneFromDesktop,
        CMD_SCENE_MANAGE => TrayCommand::OpenScenes,
        _ => return None,
    })
}

/// 建立系統匣選單。
///
/// # Safety
/// 回傳的選單由呼叫端銷毀。
#[allow(clippy::too_many_lines)]
unsafe fn build_tray_menu(state: &TrayMenuSnapshot) -> Option<HMENU> {
    // SAFETY: 選單剛建立且尚未顯示；字串存活至每次呼叫返回。
    unsafe {
        let menu = CreatePopupMenu().ok()?;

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
            w!("開啟 DeskKit 管理中心…"),
        );
        let updates_label =
            windows::core::HSTRING::from(deskkit_common::ui_copy::TRAY_CHECK_UPDATES);
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_UPDATES, &updates_label);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        // 復原上一個堆疊操作（`FP-95`）：不需要卡片取得焦點；只在能復原時列出（與卡片的右鍵選單
        // 相同），版面鎖定時變灰。選了就交回選單開啟時的操作識別
        if let Some((label, enabled)) = &state.undo {
            let label = HSTRING::from(label.as_str());
            let flags = if *enabled {
                MF_STRING
            } else {
                MF_STRING | MF_GRAYED
            };
            let _ = AppendMenuW(menu, flags, CMD_UNDO_STACK, &label);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }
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

        let auto_label = windows::core::HSTRING::from(format!(
            "外觀：{}",
            deskkit_common::ui_copy::THEME_AUTO_LABEL
        ));
        let dark_label = windows::core::HSTRING::from(format!(
            "外觀：{}",
            deskkit_common::ui_copy::theme_mode_label(ThemeMode::Dark)
        ));
        let light_label = windows::core::HSTRING::from(format!(
            "外觀：{}",
            deskkit_common::ui_copy::theme_mode_label(ThemeMode::Light)
        ));
        let tinted_label = windows::core::HSTRING::from(format!(
            "外觀：{}",
            deskkit_common::ui_copy::theme_mode_label(ThemeMode::Tinted)
        ));
        let hc_label = windows::core::HSTRING::from(format!(
            "外觀：{}",
            deskkit_common::ui_copy::theme_mode_label(ThemeMode::HighContrast)
        ));
        let rearrange_label =
            windows::core::HSTRING::from(deskkit_common::ui_copy::LABEL_REARRANGE_WIDGETS);

        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if state.theme_auto {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            CMD_THEME_AUTO,
            &auto_label,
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
            &dark_label,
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
            &light_label,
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
            &tinted_label,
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
            &hc_label,
        );

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        // 子選單隨父選單一起銷毀（`DestroyMenu` 遞迴銷毀子選單）
        append_scenes_submenu(menu, state);
        let _ = AppendMenuW(menu, MF_STRING, CMD_RESET_LAYOUT, &rearrange_label);
        let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, w!("結束 DeskKit"));

        Some(menu)
    }
}

/// 系統匣「復原」項目的 (文字, 可點選, 操作識別)（純函式）：還沒到期時為宿主給的文字（「復原解散堆疊」
/// 等），版面鎖定時變灰；沒有或已到期時 `None`（不列出，與卡片的右鍵選單相同）。
#[must_use]
pub fn tray_undo_item(
    undo: Option<(&str, Instant, u64)>,
    now: Instant,
    locked: bool,
) -> Option<(&str, bool, u64)> {
    undo.filter(|&(_, expires, _)| now <= expires)
        .map(|(label, _, op)| (label, !locked, op))
}

/// 附加「情境」子選單（`R-27`）：情境名稱為單選項目（作用中者打勾），沒有情境時為停用的「尚無情境」，
/// 分隔線後是「將目前桌面儲存為情境…」與「管理情境…」。
unsafe fn append_scenes_submenu(menu: HMENU, state: &TrayMenuSnapshot) {
    use deskkit_common::ui_copy;
    use windows::Win32::UI::WindowsAndMessaging::{
        CheckMenuRadioItem, MF_BYCOMMAND, MF_GRAYED, MF_POPUP,
    };
    // SAFETY: 子選單附加到 `menu` 後由父選單擁有，`DestroyMenu(menu)` 時一併銷毀；字串存活至呼叫返回。
    unsafe {
        let Ok(sub) = CreatePopupMenu() else {
            return;
        };
        if state.scenes.is_empty() {
            let empty = HSTRING::from(ui_copy::SCENES_EMPTY_TITLE);
            let _ = AppendMenuW(sub, MF_STRING | MF_GRAYED, 0, &empty);
        }
        let last = CMD_SCENE_LAST - CMD_SCENE_FIRST;
        for (i, name) in state.scenes.iter().enumerate().take(last + 1) {
            // `&` 在選單中是快速鍵標記：名稱中的 `&` 以 `&&` 顯示原字
            let label = HSTRING::from(name.replace('&', "&&"));
            let _ = AppendMenuW(sub, MF_STRING, CMD_SCENE_FIRST + i, &label);
        }
        if let Some(active) = state.active_scene.filter(|a| *a <= last) {
            let first = u32::try_from(CMD_SCENE_FIRST).unwrap_or(0);
            let count = u32::try_from(state.scenes.len().min(last + 1)).unwrap_or(0);
            let _ = CheckMenuRadioItem(
                sub,
                first,
                first + count.saturating_sub(1),
                first + u32::try_from(active).unwrap_or(0),
                MF_BYCOMMAND.0,
            );
        }
        let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
        let save = HSTRING::from(ui_copy::SCENES_SAVE_DESKTOP);
        let manage = HSTRING::from(ui_copy::SCENES_MANAGE);
        let _ = AppendMenuW(sub, MF_STRING, CMD_SCENE_SAVE_DESKTOP, &save);
        let _ = AppendMenuW(sub, MF_STRING, CMD_SCENE_MANAGE, &manage);
        let title = HSTRING::from(ui_copy::SCENES_TITLE);
        if AppendMenuW(menu, MF_POPUP, sub.0 as usize, &title).is_err() {
            // 沒有掛上父選單：不會隨父選單銷毀，自己釋放
            let _ = DestroyMenu(sub);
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
        // 已最小化：先還原，否則前景切換後使用者什麼也看不到
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
        true
    }
}

/// `WM_WTSSESSION_CHANGE` 的連線事件：連上為 `true`、中斷為 `false`，其他事件為 `None`。
const fn session_connection(event: u32) -> Option<bool> {
    match event {
        WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT => Some(true),
        WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT => Some(false),
        _ => None,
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
            if let Some(signal) = classify_exit_message(msg, wparam.0, state.quit_msg) {
                if matches!(signal, ExitSignal::SessionEnding | ExitSignal::SessionEnded) {
                    run_end_session_hook();
                }
                let (command, result) = exit_signal_response(signal);
                if let Some(command) = command {
                    state.queue.borrow_mut().push_back(command);
                }
                if exit_signal_cancels_menus(signal) {
                    // 小工具與系統匣的選單都在自己的執行緒上：要求它關閉
                    popup_menu::cancel_open_menu();
                }
                return LRESULT(result);
            }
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
                if wparam.0 == usize::try_from(HOTKEY_OPEN_MANAGER_ID).unwrap_or(0) {
                    // 管理中心已開啟：帶到前景即可
                    if !bring_own_manager_to_front() {
                        state.queue.borrow_mut().push_back(TrayCommand::OpenManager);
                    }
                    return LRESULT(0);
                }
            }
            if msg == WM_TRAY_ICON {
                let evt = u32::try_from(lparam.0 & 0xFFFF).unwrap_or(0);
                if evt == NIN_BALLOONUSERCLICK && state.notification_opens_updates.get() {
                    // 點擊更新通知：開啟（或切到）「軟體更新」
                    let _ = bring_own_manager_to_front();
                    state.queue.borrow_mut().push_back(TrayCommand::OpenUpdates);
                    return LRESULT(0);
                }
                if evt == NIN_BALLOONUSERCLICK {
                    if let Some(target) = state.balloon_target.take() {
                        state
                            .queue
                            .borrow_mut()
                            .push_back(TrayCommand::NotificationClicked(target));
                        return LRESULT(0);
                    }
                }
                if evt == WM_LBUTTONUP || evt == WM_LBUTTONDBLCLK || evt == NIN_BALLOONUSERCLICK {
                    // 點擊圖示，或點擊 DeskKit 送出的通知（例如意外結束後的復原說明）
                    if !bring_own_manager_to_front() {
                        state.queue.borrow_mut().push_back(TrayCommand::OpenManager);
                    }
                    return LRESULT(0);
                }
                if evt == WM_RBUTTONUP {
                    show_tray_context_menu(hwnd, state);
                    return LRESULT(0);
                }
            }
            if msg == WM_TRAY_MENU_CHOICE {
                if let Some(command) =
                    tray_menu_command(wparam.0, u64::try_from(lparam.0).unwrap_or(0))
                {
                    // 管理中心已開啟：帶到前景即可，不在關閉後又打開一次
                    if command != TrayCommand::OpenManager || !bring_own_manager_to_front() {
                        state.queue.borrow_mut().push_back(command);
                    }
                }
                return LRESULT(0);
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
                } else {
                    // `lParam` 是以 NUL 結尾的區段名稱（可能為空指標）
                    // SAFETY: `WM_SETTINGCHANGE` 的非零 `lParam` 指向系統提供、以 NUL 結尾的 UTF-16 字串。
                    let area = (lparam.0 != 0)
                        .then(|| PCWSTR(lparam.0 as *const u16).to_string().ok())
                        .flatten();
                    if spi_action == SPI_SETHIGHCONTRAST.0
                        || spi_action == SPI_SETCLIENTAREAANIMATION.0
                        || setting_change_affects_appearance(spi_action, area.as_deref())
                    {
                        queue_settings_changed(&state.queue);
                    }
                }
                return LRESULT(0);
            }
            if msg == WM_DWMCOLORIZATIONCOLORCHANGED {
                queue_settings_changed(&state.queue);
                return LRESULT(0);
            }
            if msg == WM_DESKTOP_KEY_CHANGED {
                state
                    .queue
                    .borrow_mut()
                    .push_back(TrayCommand::DesktopKeyChanged);
                return LRESULT(0);
            }
            if msg == WM_UISETTINGS_CHANGED {
                queue_settings_changed(&state.queue);
                forward_settings_change_to_manager();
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
                } else if let Some(connected) = session_connection(evt) {
                    state
                        .queue
                        .borrow_mut()
                        .push_back(TrayCommand::SessionConnected(connected));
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
                    let user = evt == PBT_APMRESUMESUSPEND;
                    state
                        .queue
                        .borrow_mut()
                        .push_back(TrayCommand::PowerResumed { user });
                } else if evt == PBT_APMPOWERSTATUSCHANGE {
                    state
                        .queue
                        .borrow_mut()
                        .push_back(TrayCommand::PowerStatusChanged);
                    if !state.saver_reported.get() {
                        let saver = power_notice::is_battery_saver_on();
                        state
                            .queue
                            .borrow_mut()
                            .push_back(TrayCommand::BatterySaverChanged(saver));
                    }
                } else if evt == PBT_POWERSETTINGCHANGE {
                    // SAFETY: 這個事件的 `lParam` 是 Windows 提供、在處理期間有效的設定內容。
                    let command = power_notice::command_from_message(lparam.0);
                    if let Some(command) = command {
                        state.queue.borrow_mut().push_back(command);
                    }
                }
                return LRESULT(1);
            }
            if msg == WM_TIMECHANGE {
                queue_once(&state.queue, TrayCommand::SystemTimeChanged);
                return LRESULT(0);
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
            if state.install_msg != 0 && msg == state.install_msg {
                // 管理中心已開啟時帶到前景，並由它查詢收件匣；未開啟時由主迴圈開啟
                let _ = bring_own_manager_to_front();
                state
                    .queue
                    .borrow_mut()
                    .push_back(TrayCommand::InstallRequest);
                return LRESULT(0);
            }
            if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
                state.icon_added.set(add_tray_icon(hwnd, state.custom_icon));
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
    fn session_changes_say_whether_somebody_is_connected() {
        for (event, connected) in [
            (WTS_REMOTE_DISCONNECT, Some(false)),
            (WTS_CONSOLE_DISCONNECT, Some(false)),
            (WTS_REMOTE_CONNECT, Some(true)),
            (WTS_CONSOLE_CONNECT, Some(true)),
            (WTS_SESSION_LOCK, None),
            (WTS_SESSION_UNLOCK, None),
        ] {
            assert_eq!(session_connection(event), connected, "{event}");
        }
    }

    #[test]
    fn tray_menu_choices_map_to_commands() {
        assert_eq!(tray_menu_command(0, 7), None);
        assert_eq!(
            tray_menu_command(CMD_UNDO_STACK, 7),
            Some(TrayCommand::UndoStackOp(7)),
            "復原選單開啟時的那個操作"
        );
        assert_eq!(
            tray_menu_command(CMD_SCENE_LAST, 0),
            Some(TrayCommand::SwitchScene(11))
        );
        assert_eq!(tray_menu_command(CMD_SCENE_LAST + 1, 0), None);
        assert_eq!(tray_menu_command(CMD_QUIT, 0), Some(TrayCommand::Quit));
    }

    #[test]
    fn the_tray_menu_is_built_from_a_snapshot() {
        use windows::Win32::UI::WindowsAndMessaging::GetMenuItemCount;
        let snapshot = |undo: Option<(String, bool)>| TrayMenuSnapshot {
            hidden_all: false,
            peeking: false,
            locked: false,
            theme: ThemeMode::Dark,
            theme_auto: true,
            undo,
            scenes: vec!["工作".to_string()],
            active_scene: Some(0),
        };
        let count = |undo| {
            // SAFETY: 本測試建立的選單，只檢查、不顯示，之後立即銷毀。
            unsafe {
                let menu = build_tray_menu(&snapshot(undo)).expect("menu");
                let n = GetMenuItemCount(Some(menu));
                let _ = DestroyMenu(menu);
                n
            }
        };
        // 能復原時多出「復原…」與一條分隔線
        assert_eq!(count(Some(("復原疊放".to_string(), true))), count(None) + 2);
    }

    #[test]
    fn the_wallpaper_watch_is_rearmed_only_when_its_notice_is_taken() {
        let is_wallpaper = |c: &TrayCommand| *c == TrayCommand::DesktopKeyChanged;
        let queue = VecDeque::from([TrayCommand::OpenManager, TrayCommand::DesktopKeyChanged]);
        // 主迴圈取走全部；管理中心開著時只取走看得懂的那幾種
        assert!(takes_desktop_change(&queue, |_| true));
        assert!(takes_desktop_change(&queue, is_wallpaper));
        assert!(!takes_desktop_change(&queue, |c| !is_wallpaper(c)));
        let empty = VecDeque::from([TrayCommand::WallpaperChanged]);
        assert!(!takes_desktop_change(&empty, |_| true));
    }

    #[test]
    fn the_tray_undo_item_is_listed_only_until_it_expires() {
        let now = Instant::now();
        let later = now + Duration::from_secs(60);
        assert_eq!(
            tray_undo_item(Some(("復原解散堆疊", later, 7)), now, false),
            Some(("復原解散堆疊", true, 7))
        );
        // 版面鎖定：列出但變灰
        assert_eq!(
            tray_undo_item(Some(("復原解散堆疊", later, 7)), now, true),
            Some(("復原解散堆疊", false, 7))
        );
        // 已到期或沒有：不列出
        assert_eq!(
            tray_undo_item(Some(("復原解散堆疊", now, 7)), later, false),
            None
        );
        assert_eq!(tray_undo_item(None, now, false), None);
    }

    #[test]
    fn bursts_of_setting_changes_coalesce_into_one_refresh() {
        let queue = RefCell::new(VecDeque::new());
        for _ in 0..5 {
            queue_settings_changed(&queue);
        }
        assert_eq!(queue.borrow().len(), 1);
        queue.borrow_mut().push_back(TrayCommand::Quit);
        queue_settings_changed(&queue);
        assert_eq!(queue.borrow().len(), 2);
    }

    #[test]
    fn tray_class_constant_matches_registered_class_name() {
        // SAFETY: w! 產生指向靜態、以 NUL 結尾 UTF-16 字串的指標。
        let registered = unsafe { TRAY_WINDOW_CLASS.to_string() }.expect("utf16");
        assert_eq!(registered, TRAY_WINDOW_CLASS_NAME);
    }

    #[test]
    fn exit_messages_save_first_and_quit_only_when_the_session_really_ends() {
        use windows::Win32::UI::WindowsAndMessaging::{WM_ENDSESSION, WM_QUERYENDSESSION};
        assert_eq!(WM_QUERYENDSESSION, WM_QUERYENDSESSION_ID);
        assert_eq!(WM_ENDSESSION, WM_ENDSESSION_ID);
        let quit = 0xC123;
        // 登出／關機詢問：寫入資料、同意結束（回傳 TRUE），但先不結束
        let query = classify_exit_message(WM_QUERYENDSESSION, 0, quit);
        assert_eq!(query, Some(ExitSignal::SessionEnding));
        assert_eq!(
            exit_signal_response(ExitSignal::SessionEnding),
            (Some(TrayCommand::SessionEnding), 1)
        );
        // 確定結束：排入「結束」
        assert_eq!(
            classify_exit_message(WM_ENDSESSION, 1, quit),
            Some(ExitSignal::SessionEnded)
        );
        assert_eq!(
            exit_signal_response(ExitSignal::SessionEnded),
            (Some(TrayCommand::QuitForMaintenance), 0)
        );
        // 取消登出：繼續執行
        assert_eq!(
            classify_exit_message(WM_ENDSESSION, 0, quit),
            Some(ExitSignal::SessionEndCanceled)
        );
        assert_eq!(
            exit_signal_response(ExitSignal::SessionEndCanceled),
            (Some(TrayCommand::SessionEndCanceled), 0)
        );
        // --quit 的註冊訊息
        assert_eq!(
            classify_exit_message(quit, 0, quit),
            Some(ExitSignal::QuitRequested)
        );
        assert_eq!(
            exit_signal_response(ExitSignal::QuitRequested),
            (Some(TrayCommand::QuitForMaintenance), 0)
        );
        // 註冊失敗（0）時不把一般訊息誤判成結束
        assert_eq!(classify_exit_message(0, 0, 0), None);
        assert_eq!(classify_exit_message(WM_HOTKEY, 0, quit), None);
    }

    #[test]
    fn exit_signals_close_open_menus_except_when_logoff_is_canceled() {
        assert!(exit_signal_cancels_menus(ExitSignal::QuitRequested));
        assert!(exit_signal_cancels_menus(ExitSignal::SessionEnding));
        assert!(exit_signal_cancels_menus(ExitSignal::SessionEnded));
        assert!(!exit_signal_cancels_menus(ExitSignal::SessionEndCanceled));
    }

    #[test]
    fn notification_text_is_truncated_on_char_boundaries_with_nul() {
        let mut short = [0xFFFFu16; 8];
        copy_truncated_utf16(&mut short, "DeskKit 已復原");
        // 7 個 UTF-16 單位 + 結尾 NUL
        assert_eq!(short[7], 0);
        assert_eq!(String::from_utf16_lossy(&short[..7]), "DeskKit");

        // 代理對（emoji）放不下時整個捨棄，不留下半個代理
        let mut tiny = [0xFFFFu16; 3];
        copy_truncated_utf16(&mut tiny, "a😀");
        assert_eq!(tiny, [u16::from(b'a'), 0, 0xFFFF]);

        let mut exact = [0xFFFFu16; 4];
        copy_truncated_utf16(&mut exact, "abc");
        assert_eq!(exact, [97, 98, 99, 0]);
    }
}
