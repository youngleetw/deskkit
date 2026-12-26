//! Windows 11 桌面宿主偵測（依實際視窗階層判定 `Progman` / `WorkerW`）與系統事件註冊。

#![allow(unsafe_code)]

use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HWND, LPARAM, RECT};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetConsoleProcessList, GetStdHandle, STD_ERROR_HANDLE,
    STD_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, RegisterWindowMessageW, SPI_GETHIGHCONTRAST,
    SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::{BOOL, PCWSTR, s, w};

use crate::grid::RectI32;
use crate::{DesktopError, DesktopHostFlavor};

/// 定位到的 Windows 桌面視窗樹控制代碼集合。
#[derive(Debug, Clone, Copy)]
pub struct DesktopShellHandles {
    /// 偵測到的 Windows 建置版本號（僅作診斷日誌，例如 `26300`）
    pub os_build: u32,
    /// 依實際視窗階層判定之桌面宿主架構類型
    pub flavor: DesktopHostFlavor,
    /// `Progman` 頂層視窗
    pub progman: HWND,
    /// 包含 `SHELLDLL_DefView`（桌面圖標層）的宿主視窗
    pub def_view_host: HWND,
    /// `SHELLDLL_DefView` 本體
    pub shell_dll_def_view: HWND,
    /// `explorer.exe` 重啟通知訊息 ID（`TaskbarCreated`）
    pub taskbar_created_msg: u32,
}

#[repr(C)]
struct RtlOsVersionInfoW {
    dw_os_version_info_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
    sz_csd_version: [u16; 128],
}

/// 透過 `ntdll!RtlGetVersion` 取得真實 Windows Build 版本號（不受 Manifest 偽裝影響）。
#[must_use]
pub fn query_windows_build_number() -> u32 {
    type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32;

    // SAFETY: `ntdll.dll` 永遠載入於 Windows 行程中；`RtlGetVersion` 簽名穩定且我們正確初始化結構大小。
    unsafe {
        let Ok(ntdll) = GetModuleHandleW(w!("ntdll.dll")) else {
            return 0;
        };
        let Some(proc) = GetProcAddress(ntdll, s!("RtlGetVersion")) else {
            return 0;
        };
        let rtl_get_version: RtlGetVersionFn = std::mem::transmute(proc);
        let mut info = RtlOsVersionInfoW {
            dw_os_version_info_size: u32::try_from(std::mem::size_of::<RtlOsVersionInfoW>())
                .unwrap_or(0),
            dw_major_version: 0,
            dw_minor_version: 0,
            dw_build_number: 0,
            dw_platform_id: 0,
            sz_csd_version: [0; 128],
        };
        if rtl_get_version(&raw mut info) == 0 {
            info.dw_build_number
        } else {
            0
        }
    }
}

/// 為目前行程啟用 Per-Monitor DPI Awareness v2。
///
/// 應在建立任何視窗之前呼叫一次。
pub fn enable_per_monitor_dpi_v2() {
    // SAFETY: Win32 標準程序級 DPI 宣告，若先前已由 Manifest 設定則安全忽略錯誤。
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// 查詢 Windows 系統目前是否啟用高對比無障礙主題（`SPI_GETHIGHCONTRAST`）。
#[must_use]
pub fn is_system_high_contrast() -> bool {
    let mut hc = HIGHCONTRASTW {
        cbSize: u32::try_from(std::mem::size_of::<HIGHCONTRASTW>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: 傳入正確初始化大小之 `HIGHCONTRASTW` 結構指標查詢系統高對比設定。
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some((&raw mut hc).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    ok && (hc.dwFlags.0 & HCF_HIGHCONTRASTON.0) != 0
}

/// 查詢系統是否啟用視窗內動畫（「設定 › 協助工具 › 視覺效果 › 動畫效果」）。
///
/// 查詢失敗時視為啟用。
#[must_use]
pub fn client_area_animations_enabled() -> bool {
    let mut enabled = windows::core::BOOL(1);
    // SAFETY: 傳入有效 `BOOL` 指標呼叫 `SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)`。
    let ok = unsafe {
        SystemParametersInfoW(
            windows::Win32::UI::WindowsAndMessaging::SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut enabled).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    !ok || enabled.as_bool()
}

/// 目前的工作階段是否為遠端桌面（畫面要經過網路傳送，裝飾動態應省略）。
#[must_use]
pub fn is_remote_session() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
    // SAFETY: `GetSystemMetrics` 沒有指標參數，只讀取系統狀態。
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

thread_local! {
    /// 讀取系統偏好用的 `UISettings`（每個執行緒建立一次重複使用，不在每次通知時重建 `WinRT` 物件）
    static UI_SETTINGS: Option<windows::UI::ViewManagement::UISettings> =
        windows::UI::ViewManagement::UISettings::new().ok();
}

/// 讀取 `UISettings` 的某個系統色。
fn ui_color(
    settings: &windows::UI::ViewManagement::UISettings,
    kind: windows::UI::ViewManagement::UIColorType,
) -> Option<deskkit_common::ColorRgba> {
    settings
        .GetColorValue(kind)
        .ok()
        .map(|c| deskkit_common::system_prefs::color_from_argb_bytes(c.A, c.R, c.G, c.B))
}

/// 讀取 Windows 的強調色與淺一階（`UISettings` 的 `Accent`／`AccentLight1`）。
///
/// `UISettings` 不可用時改讀 `DwmGetColorizationColor`：那是 DWM 的著色色彩（可能已與透明度
/// 混合），只是強調色的近似值，因此不提供淺一階。
fn read_system_accent(
    settings: Option<&windows::UI::ViewManagement::UISettings>,
) -> (
    Option<deskkit_common::ColorRgba>,
    Option<deskkit_common::ColorRgba>,
) {
    use windows::UI::ViewManagement::UIColorType;
    if let Some(accent) = settings.and_then(|s| ui_color(s, UIColorType::Accent)) {
        let light = settings.and_then(|s| ui_color(s, UIColorType::AccentLight1));
        return (Some(accent), light);
    }
    let mut argb = 0u32;
    let mut opaque = BOOL(0);
    // SAFETY: 兩個輸出指標都指向本函式堆疊上的有效變數。
    let ok = unsafe {
        windows::Win32::Graphics::Dwm::DwmGetColorizationColor(&raw mut argb, &raw mut opaque)
    }
    .is_ok();
    (
        ok.then(|| deskkit_common::system_prefs::color_from_dwm_argb(argb)),
        None,
    )
}

/// 一次讀取全部系統偏好（強調色、動畫效果、文字大小）。只在收到系統變更通知時呼叫。
#[must_use]
pub fn read_system_prefs() -> deskkit_common::system_prefs::SystemPrefs {
    UI_SETTINGS.with(|settings| {
        let settings = settings.as_ref();
        let (system_accent, system_accent_light) = read_system_accent(settings);
        let text_scale = settings
            .and_then(|s| s.TextScaleFactor().ok())
            .map_or(1.0, deskkit_common::system_prefs::sanitize_text_scale);
        deskkit_common::system_prefs::SystemPrefs {
            reduce_motion: !client_area_animations_enabled(),
            system_accent,
            system_accent_light,
            text_scale,
            transparency: settings.is_none_or(|s| s.AdvancedEffectsEnabled().unwrap_or(true)),
        }
    })
}

/// 重新讀取系統偏好並更新全程式共用的快取；有改變時回傳 `true`。
pub fn refresh_system_prefs() -> bool {
    let prefs = read_system_prefs();
    let changed = deskkit_common::system_prefs::store(prefs);
    if changed {
        tracing::info!(
            reduce_motion = prefs.reduce_motion,
            text_scale = prefs.text_scale,
            transparency = prefs.transparency,
            has_accent = prefs.system_accent.is_some(),
            "系統偏好已更新"
        );
    }
    changed
}

/// 取得主螢幕工作區矩形（已排除工作列區域）。
#[must_use]
pub fn primary_monitor_work_area() -> RectI32 {
    let mut rect = RECT::default();
    // SAFETY: 傳入有效 `RECT` 指標呼叫 `SystemParametersInfoW(SPI_GETWORKAREA)`。
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&raw mut rect).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    if ok && rect.right > rect.left && rect.bottom > rect.top {
        RectI32::new(
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
        )
    } else {
        RectI32::new(0, 0, 1920, 1040)
    }
}

/// 判斷目前行程是否為「由檔案總管雙擊開啟之獨立主控台視窗」（主控台僅附加目前單一行程）。
///
/// 當從既有終端機（PowerShell / cmd / CI）啟動時，主控台會同時附加父殼層行程（數量 `>= 2`），
/// 本函式回傳 `false`，避免腳本或自動化流程被暫停阻塞。
#[must_use]
pub fn is_standalone_console() -> bool {
    let mut pids = [0u32; 2];
    // SAFETY: 傳入合法可寫切片呼叫 Win32 `GetConsoleProcessList`，不依賴任何外部狀態。
    let count = unsafe { GetConsoleProcessList(&mut pids) };
    count == 1
}

/// 標準輸出／錯誤控制代碼是否已可用（被重新導向到檔案或管線，或已連到主控台）。
fn std_handle_present(which: STD_HANDLE) -> bool {
    // SAFETY: `GetStdHandle` 只讀取行程的標準控制代碼表，不轉移所有權。
    unsafe { GetStdHandle(which) }.is_ok_and(|h| !h.is_invalid() && !h.0.is_null())
}

/// 讓 Windows 子系統（GUI）程式在從終端執行時仍能輸出到該終端。
///
/// - 標準輸出與錯誤已被重新導向（腳本以管線或檔案擷取）時什麼都不做，輸出照常流向管線／檔案；
/// - 否則附加到父行程的主控台（`AttachConsole(ATTACH_PARENT_PROCESS)`），並把仍缺的
///   標準輸出／錯誤重新接到 `CONOUT$`（Rust 標準庫每次寫入都會重新讀取 `GetStdHandle`）。
///
/// 從檔案總管、開始功能表或開機啟動時父行程沒有主控台，附加失敗即回傳 `false`，不會開新視窗。
/// 主控台子系統（除錯建置）本來就有主控台，呼叫也無害。
#[must_use]
pub fn attach_parent_console() -> bool {
    let has_out = std_handle_present(STD_OUTPUT_HANDLE);
    let has_err = std_handle_present(STD_ERROR_HANDLE);
    if has_out && has_err {
        return true;
    }
    // SAFETY: `AttachConsole` 只改變本行程的主控台附加狀態；已有主控台時回傳錯誤並無副作用。
    let attached = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_ok();
    if !attached {
        return false;
    }
    for (which, present) in [(STD_OUTPUT_HANDLE, has_out), (STD_ERROR_HANDLE, has_err)] {
        if present || std_handle_present(which) {
            continue;
        }
        // SAFETY: 以靜態寬字串開啟目前附加主控台的輸出緩衝區；取得的控制代碼刻意保留到行程結束
        // （交給 `SetStdHandle` 作為標準控制代碼使用，不得提前關閉）。
        unsafe {
            if let Ok(handle) = CreateFileW(
                w!("CONOUT$"),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            ) {
                let _ = SetStdHandle(which, handle);
            }
        }
    }
    true
}

/// 掃描並定位目前桌面宿主視窗，並**以實際偵測到的視窗階層**判定宿主類型（抗 Windows Insider 改版風險）。
///
/// # Errors
/// 若系統尚未啟動 `explorer.exe` 或找不到 `Progman` / `SHELLDLL_DefView` 時回傳 [`DesktopError::DesktopHostNotFound`]。
pub fn locate_desktop_shell() -> Result<DesktopShellHandles, DesktopError> {
    let os_build = query_windows_build_number();

    // SAFETY: `FindWindowW`、`FindWindowExW`、`EnumWindows`、`RegisterWindowMessageW` 皆以有效靜態寬字串呼叫。
    unsafe {
        let progman = FindWindowW(w!("Progman"), PCWSTR::null())
            .map_err(|_| DesktopError::DesktopHostNotFound)?;
        if progman.0.is_null() {
            return Err(DesktopError::DesktopHostNotFound);
        }

        // 先直接在 Progman 下尋找（Win11 24H2+ Raised Desktop 階層）
        let mut def_view =
            FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), PCWSTR::null())
                .unwrap_or_default();
        let mut def_view_host = progman;
        let mut flavor = DesktopHostFlavor::Win11RaisedDesktop;

        // 若不在 Progman 下，枚舉頂層 WorkerW 尋找（Win11 22H2–23H2 階層）
        if def_view.0.is_null() {
            let mut search = DefViewSearch {
                host: HWND::default(),
                def_view: HWND::default(),
            };
            let _ = EnumWindows(Some(enum_find_def_view), LPARAM((&raw mut search) as isize));
            def_view_host = search.host;
            def_view = search.def_view;
            flavor = DesktopHostFlavor::LegacyWorkerW;
        }

        if def_view.0.is_null() {
            return Err(DesktopError::DesktopHostNotFound);
        }

        let taskbar_created_msg = RegisterWindowMessageW(w!("TaskbarCreated"));

        Ok(DesktopShellHandles {
            os_build,
            flavor,
            progman,
            def_view_host,
            shell_dll_def_view: def_view,
            taskbar_created_msg,
        })
    }
}

struct DefViewSearch {
    host: HWND,
    def_view: HWND,
}

unsafe extern "system" fn enum_find_def_view(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` 指向 `locate_desktop_shell` 堆疊上的有效 `DefViewSearch`，生命週期涵蓋整個 `EnumWindows`。
    unsafe {
        let found = FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), PCWSTR::null())
            .unwrap_or_default();
        if !found.0.is_null() {
            let state = &mut *(lparam.0 as *mut DefViewSearch);
            state.host = hwnd;
            state.def_view = found;
            return BOOL(0);
        }
        BOOL(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_nonzero_windows_build_on_host() {
        let build = query_windows_build_number();
        assert!(build >= 22000, "expected Windows 11 build, got {build}");
    }

    #[test]
    fn queries_valid_primary_work_area() {
        let area = primary_monitor_work_area();
        assert!(area.width > 0 && area.height > 0);
    }
}
