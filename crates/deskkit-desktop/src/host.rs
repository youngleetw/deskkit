//! Windows 桌面宿主偵測（Win10 / Win11 21H2–23H2 / Win11 24H2+ Build 26100+）與系統事件註冊。

#![allow(unsafe_code)]

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, RegisterWindowMessageW,
};
use windows::core::{BOOL, PCWSTR, s, w};

use crate::{DesktopError, DesktopHostFlavor, detect_flavor_from_build};

/// 定位到的 Windows 桌面視窗樹控制代碼集合。
#[derive(Debug, Clone, Copy)]
pub struct DesktopShellHandles {
    /// 偵測到的 Windows 建置版本號（例如 `26300`）
    pub os_build: u32,
    /// 對應的桌面宿主架構類型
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

/// 掃描並定位目前桌面宿主視窗（相容 Win10、Win11 21H2–23H2 與 Win11 24H2+）。
///
/// # Errors
/// 若系統尚未啟動 `explorer.exe` 或找不到 `Progman` / `SHELLDLL_DefView` 時回傳 [`DesktopError::DesktopHostNotFound`]。
pub fn locate_desktop_shell() -> Result<DesktopShellHandles, DesktopError> {
    let os_build = query_windows_build_number();
    let flavor = detect_flavor_from_build(os_build);

    // SAFETY: `FindWindowW`、`FindWindowExW`、`EnumWindows`、`RegisterWindowMessageW` 皆以有效靜態寬字串呼叫。
    unsafe {
        let progman = FindWindowW(w!("Progman"), PCWSTR::null())
            .map_err(|_| DesktopError::DesktopHostNotFound)?;
        if progman.0.is_null() {
            return Err(DesktopError::DesktopHostNotFound);
        }

        // 先直接在 Progman 下尋找（Win11 24H2+ Raised Desktop 常見位置）
        let mut def_view =
            FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), PCWSTR::null())
                .unwrap_or_default();
        let mut def_view_host = progman;

        // 若不在 Progman 下，枚舉頂層 WorkerW 尋找（Win10 / Win11 21H2–23H2 位置）
        if def_view.0.is_null() {
            let mut search = DefViewSearch {
                host: HWND::default(),
                def_view: HWND::default(),
            };
            let _ = EnumWindows(Some(enum_find_def_view), LPARAM((&raw mut search) as isize));
            def_view_host = search.host;
            def_view = search.def_view;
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
            return BOOL(0); // 找到後立即停止枚舉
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
        assert!(build >= 19041, "expected Windows 10/11 build, got {build}");
    }
}
