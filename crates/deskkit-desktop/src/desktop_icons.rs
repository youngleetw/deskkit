//! Windows 桌面圖示（`SysListView32`）實時邊界矩形枚舉（唯讀查詢，用於小工具與桌面圖示互不干擾）。
//!
//! 透過標準 Win32 `LVM_GETITEMCOUNT` + `LVM_GETITEMRECT` 查詢目前所有桌面圖示於螢幕座標系下的邊界，
//! 搭配 50ms 逾時保護（`SMTO_ABORTIFHUNG`）與嚴格 RAII 資源釋放，確保絕不阻塞或洩漏控制代碼。

#![allow(unsafe_code)]

use std::ffi::c_void;

use windows::Win32::Foundation::{CloseHandle, HANDLE, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::MapWindowPoints;
use windows::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowThreadProcessId, SMTO_ABORTIFHUNG, SendMessageTimeoutW,
};
use windows::core::{PCWSTR, w};

use crate::grid::RectI32;
use crate::host::{DesktopShellHandles, locate_desktop_shell};

const LVM_FIRST: u32 = 0x1000;
const LVM_GETITEMCOUNT: u32 = LVM_FIRST + 4;
const LVM_GETITEMRECT: u32 = LVM_FIRST + 14;
/// `LVIR_BOUNDS`：取得包含圖示與文字標籤之完整矩形。
const LVIR_BOUNDS: i32 = 0;
/// 單次查詢安全上限，防止異常桌面項目數造成延遲。
const MAX_DESKTOP_ICONS: usize = 256;
/// 圖示四周安全保護外距 (px)，確保小工具邊緣不貼近桌面圖示文字。
const ICON_SAFE_MARGIN_PX: i32 = 6;

struct ProcessHandleGuard(HANDLE);

impl Drop for ProcessHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 釋放由 `OpenProcess` 取得之有效行程控制代碼。
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = HANDLE::default();
        }
    }
}

struct RemoteAllocGuard {
    process: HANDLE,
    ptr: *mut c_void,
}

impl Drop for RemoteAllocGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() && !self.process.is_invalid() {
            // SAFETY: 釋放由同一 `process` 上 `VirtualAllocEx` 配置的 16-byte `RECT` 暫存緩衝。
            unsafe {
                let _ = VirtualFreeEx(self.process, self.ptr, 0, MEM_RELEASE);
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

/// 替桌面圖示矩形加上安全保護邊距，避免小工具貼齊覆蓋圖示陰影或文字。
#[must_use]
pub const fn inflate_icon_rect(raw: RectI32, margin_px: i32) -> RectI32 {
    RectI32::new(
        raw.x - margin_px,
        raw.y - margin_px,
        raw.width + margin_px * 2,
        raw.height + margin_px * 2,
    )
}

/// 計算桌面圖示矩形清單的穩定指紋（用於背景低頻變動偵測，零額外配置）。
#[must_use]
pub fn desktop_icon_fingerprint(rects: &[RectI32]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, v: u64| {
        *h ^= v;
        *h = h.wrapping_mul(0x0100_0000_01b3);
    };
    mix(&mut hash, rects.len() as u64);
    for r in rects {
        for v in [r.x, r.y, r.width, r.height] {
            mix(&mut hash, u64::from(u32::from_ne_bytes(v.to_ne_bytes())));
        }
    }
    hash
}

/// 查詢目前 Windows 桌面所有圖示的螢幕座標邊界矩形（唯讀、具 50ms 逾時保護）。
///
/// 若系統尚無桌面宿主或權限受限，安全回傳空 `Vec` 絕不崩潰或阻塞。
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn enumerate_desktop_icon_rects(shell: Option<DesktopShellHandles>) -> Vec<RectI32> {
    let Some(handles) = shell.or_else(|| locate_desktop_shell().ok()) else {
        return Vec::new();
    };

    // SAFETY: 唯讀查詢 `SHELLDLL_DefView` 下的 `SysListView32` 圖示座標，所有控制代碼與遠端記憶體均以 RAII 釋放。
    unsafe {
        let Ok(list_view) = FindWindowExW(
            Some(handles.shell_dll_def_view),
            None,
            w!("SysListView32"),
            PCWSTR::null(),
        ) else {
            return Vec::new();
        };
        if list_view.0.is_null() {
            return Vec::new();
        }

        let mut count_res: usize = 0;
        let ok = SendMessageTimeoutW(
            list_view,
            LVM_GETITEMCOUNT,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            50,
            Some(&raw mut count_res),
        );
        if ok.0 == 0 || count_res == 0 {
            return Vec::new();
        }
        let count = count_res.min(MAX_DESKTOP_ICONS);

        let mut explorer_pid: u32 = 0;
        let _ = GetWindowThreadProcessId(list_view, Some(&raw mut explorer_pid));
        if explorer_pid == 0 {
            return Vec::new();
        }

        let Ok(proc_handle) = OpenProcess(
            PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE,
            false,
            explorer_pid,
        ) else {
            return Vec::new();
        };
        let proc_guard = ProcessHandleGuard(proc_handle);

        let rect_size = std::mem::size_of::<RECT>();
        let remote_ptr = VirtualAllocEx(
            proc_guard.0,
            None,
            rect_size,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        if remote_ptr.is_null() {
            return Vec::new();
        }
        let remote_guard = RemoteAllocGuard {
            process: proc_guard.0,
            ptr: remote_ptr,
        };

        let mut rects = Vec::with_capacity(count);
        for idx in 0..count {
            let init_rect = RECT {
                left: LVIR_BOUNDS,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if WriteProcessMemory(
                proc_guard.0,
                remote_guard.ptr,
                (&raw const init_rect).cast::<c_void>(),
                rect_size,
                None,
            )
            .is_err()
            {
                break;
            }

            let mut msg_res: usize = 0;
            let got = SendMessageTimeoutW(
                list_view,
                LVM_GETITEMRECT,
                WPARAM(idx),
                LPARAM(remote_guard.ptr as isize),
                SMTO_ABORTIFHUNG,
                40,
                Some(&raw mut msg_res),
            );
            if got.0 == 0 || msg_res == 0 {
                continue;
            }

            let mut local_rect = RECT::default();
            if ReadProcessMemory(
                proc_guard.0,
                remote_guard.ptr,
                (&raw mut local_rect).cast::<c_void>(),
                rect_size,
                None,
            )
            .is_err()
            {
                continue;
            }

            let w = local_rect.right - local_rect.left;
            let h = local_rect.bottom - local_rect.top;
            if w <= 0 || h <= 0 || w > 600 || h > 600 {
                continue;
            }

            let mut pts = [
                POINT {
                    x: local_rect.left,
                    y: local_rect.top,
                },
                POINT {
                    x: local_rect.right,
                    y: local_rect.bottom,
                },
            ];
            let _ = MapWindowPoints(Some(list_view), None, &mut pts);
            let screen_rect = RectI32::new(
                pts[0].x,
                pts[0].y,
                (pts[1].x - pts[0].x).max(1),
                (pts[1].y - pts[0].y).max(1),
            );
            rects.push(inflate_icon_rect(screen_rect, ICON_SAFE_MARGIN_PX));
        }

        rects
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inflates_icon_rect_and_computes_stable_fingerprint() {
        let base = RectI32::new(20, 30, 76, 92);
        let inflated = inflate_icon_rect(base, 6);
        assert_eq!(inflated, RectI32::new(14, 24, 88, 104));

        let fp_a = desktop_icon_fingerprint(&[inflated]);
        let fp_b = desktop_icon_fingerprint(&[inflated]);
        let fp_c = desktop_icon_fingerprint(&[RectI32::new(120, 24, 88, 104)]);
        assert_eq!(fp_a, fp_b);
        assert_ne!(fp_a, fp_c);
    }
}
