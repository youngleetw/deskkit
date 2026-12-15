//! Windows 桌面圖標位置合法查詢（透過 Shell COM `IShellWindows` → `SWC_DESKTOP` → `IFolderView::GetItemPosition`）。
//!
//! 嚴格遵守 `ENGINEERING_STANDARDS.md` 第 3.6 節與 `AGENTS.md` 不可妥協底線：
//! - **100% 使用公開合法 Windows Shell COM 介面**，絕不對 `explorer.exe` 使用 `OpenProcess`、`VirtualAllocEx`、
//!   `WriteProcessMemory` 或 `ReadProcessMemory` 等跨行程記憶體操作；
//! - 所有 COM 指標、`ITEMIDLIST` (`CoTaskMemFree`) 與 `CoUninitialize` 生命週期均以 RAII 嚴格管理。

#![allow(unsafe_code)]

use std::ffi::c_void;

use windows::Win32::Foundation::{POINT, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Gdi::MapWindowPoints;
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, IServiceProvider,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    CSIDL_DESKTOP, FOLDERVIEWMODE, IFolderView, IFolderView2, IShellBrowser, IShellWindows,
    SID_STopLevelBrowser, SVGIO_ALLVIEW, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
};
use windows::Win32::UI::WindowsAndMessaging::FindWindowExW;
use windows::core::{Interface, PCWSTR, w};

use crate::grid::RectI32;
use crate::host::{DesktopShellHandles, locate_desktop_shell};

/// 單次查詢安全上限，防止異常桌面項目數造成延遲。
const MAX_DESKTOP_ICONS: i32 = 256;
/// 圖示四周安全保護外距 (px)，確保小工具邊緣不貼近桌面圖示陰影或文字。
const ICON_SAFE_MARGIN_PX: i32 = 6;
/// 無法取得桌面網格間距時的保守預設圖示格寬高 (px)。
const DEFAULT_ICON_CELL_W: i32 = 76;
const DEFAULT_ICON_CELL_H: i32 = 96;

/// RAII 封裝 COM STA 初始化，僅在本次呼叫實際初始化成功時於離開作用域呼叫 `CoUninitialize`。
pub(crate) struct ComScopeGuard {
    should_uninit: bool,
}

impl ComScopeGuard {
    pub(crate) fn enter_sta() -> Option<Self> {
        // SAFETY: 呼叫標準 COM STA 初始化；若執行緒已初始化為相容/不相容模式皆正確分類處理。
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() {
            Some(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // 執行緒已被其他元件以 MTA 初始化，仍可呼叫 out-of-proc LocalServer COM，但不得呼叫 CoUninitialize
            Some(Self {
                should_uninit: false,
            })
        } else {
            None
        }
    }
}

impl Drop for ComScopeGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: 與 `CoInitializeEx` 成對呼叫，僅在本次呼叫實際遞增 COM 參考計數時執行。
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// RAII 封裝由 `IFolderView::Item` 配置之 `ITEMIDLIST` 指標，確保透過 `CoTaskMemFree` 釋放。
struct PidlGuard(*mut ITEMIDLIST);

impl Drop for PidlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` 由 `IFolderView::Item` 以 COM task allocator 配置。
            unsafe {
                CoTaskMemFree(Some(self.0.cast::<c_void>()));
            }
            self.0 = std::ptr::null_mut();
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

/// 桌面圖示的原始排列資訊（全部來自公開 Shell COM 介面的唯讀查詢）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DesktopIconLayout {
    /// 各圖示的位置（螢幕座標，實體像素）；`IFolderView::GetItemPosition` 回報的是圖示圖像的左上角
    pub positions: Vec<(i32, i32)>,
    /// 圖示格的寬高（`IFolderView::GetSpacing`；取不到時為保守預設值）
    pub cell: (i32, i32),
    /// 圖示圖像邊長（`IFolderView2::GetViewModeAndIconSize`；取不到時為 `None`）
    pub icon_size: Option<i32>,
}

impl DesktopIconLayout {
    /// 每個圖示實際佔用的格子（含安全邊距），供小工具放置時避讓。
    #[must_use]
    pub fn occupied_rects(&self) -> Vec<RectI32> {
        self.positions
            .iter()
            .map(|&pos| {
                inflate_icon_rect(
                    icon_cell_rect(pos, self.cell, self.icon_size),
                    ICON_SAFE_MARGIN_PX,
                )
            })
            .collect()
    }
}

/// 由圖示圖像左上角推回它所在的整個圖示格。
///
/// 圖示圖像在格子內水平置中，文字標籤會佔滿整個格寬；只從圖像左上角往右下延伸的話，
/// 標籤左半邊會落在保護範圍外、右側則多佔一截。已知圖像邊長時把格子往左推回
/// `(格寬 - 圖像邊長) / 2`（實機 Win11 26300、100% 縮放：格寬 77、圖像 48、位置 x = 14，推回後恰為 0）。
#[must_use]
pub const fn icon_cell_rect(pos: (i32, i32), cell: (i32, i32), icon_size: Option<i32>) -> RectI32 {
    let inset = match icon_size {
        Some(size) if size > 0 && size < cell.0 => (cell.0 - size) / 2,
        _ => 0,
    };
    RectI32::new(pos.0 - inset, pos.1, cell.0, cell.1)
}

/// 透過合法 Shell COM（`IShellWindows` → `SWC_DESKTOP` → `IFolderView::GetItemPosition`）
/// 查詢目前 Windows 桌面所有圖標的螢幕座標邊界矩形。
///
/// 全程不涉及任何跨行程記憶體存取或注入；若系統處於無頭 CI 環境或 `explorer.exe` 暫未就緒，
/// 安全回傳空 `Vec` 絕不崩潰或阻塞。
#[must_use]
pub fn enumerate_desktop_icon_rects(shell: Option<DesktopShellHandles>) -> Vec<RectI32> {
    query_desktop_icon_layout(shell).map_or_else(Vec::new, |layout| layout.occupied_rects())
}

/// 查詢桌面圖示的原始排列資訊；無法取得桌面檢視時回傳 `None`。
#[must_use]
pub fn query_desktop_icon_layout(shell: Option<DesktopShellHandles>) -> Option<DesktopIconLayout> {
    let _com_guard = ComScopeGuard::enter_sta()?;

    let handles = shell.or_else(|| locate_desktop_shell().ok());

    // SAFETY: 全程透過公開 Windows Shell COM 介面（Out-of-proc `ShellWindows` LocalServer）進行唯讀查詢，
    // 所有 COM 介面均由智慧指標釋放，所有 `ITEMIDLIST` 皆以 `PidlGuard` 透過 `CoTaskMemFree` 釋放。
    unsafe {
        let shell_windows: IShellWindows =
            CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).ok()?;

        let loc = VARIANT::from(i32::try_from(CSIDL_DESKTOP).unwrap_or(0));
        let empty = VARIANT::default();
        let mut desktop_hwnd: i32 = 0;

        let disp = shell_windows
            .FindWindowSW(
                &raw const loc,
                &raw const empty,
                SWC_DESKTOP,
                &raw mut desktop_hwnd,
                SWFO_NEEDDISPATCH,
            )
            .ok()?;

        let service_provider: IServiceProvider = disp.cast().ok()?;
        let browser: IShellBrowser = service_provider.QueryService(&SID_STopLevelBrowser).ok()?;
        let shell_view = browser.QueryActiveShellView().ok()?;
        let folder_view: IFolderView = shell_view.cast().ok()?;

        // 查詢桌面圖示網格間距作為每個圖示的合理佔位尺寸（並限制於安全區間防止極端值）
        let mut spacing = POINT::default();
        let cell =
            if folder_view.GetSpacing(&raw mut spacing).is_ok() && spacing.x > 24 && spacing.y > 24
            {
                (spacing.x.clamp(48, 440), spacing.y.clamp(56, 480))
            } else {
                (DEFAULT_ICON_CELL_W, DEFAULT_ICON_CELL_H)
            };

        // 圖示圖像邊長（用來把圖像左上角推回整個圖示格）
        let icon_size = shell_view.cast::<IFolderView2>().ok().and_then(|fv2| {
            let mut mode = FOLDERVIEWMODE::default();
            let mut size = 0i32;
            fv2.GetViewModeAndIconSize(&raw mut mode, &raw mut size)
                .ok()
                .and_then(|()| (size > 0).then_some(size))
        });

        let mut layout = DesktopIconLayout {
            positions: Vec::new(),
            cell,
            icon_size,
        };

        let raw_count = folder_view.ItemCount(SVGIO_ALLVIEW).ok()?;
        if raw_count <= 0 {
            return Some(layout);
        }
        let count = raw_count.min(MAX_DESKTOP_ICONS);

        // 找出圖示座標所屬的客戶區視窗（優先 `SysListView32`，否則退回 `SHELLDLL_DefView`）
        let coord_hwnd = handles.and_then(|h| {
            FindWindowExW(
                Some(h.shell_dll_def_view),
                None,
                w!("SysListView32"),
                PCWSTR::null(),
            )
            .ok()
            .filter(|lv| !lv.0.is_null())
            .or(Some(h.shell_dll_def_view))
        });

        layout
            .positions
            .reserve(usize::try_from(count).unwrap_or(0));
        for idx in 0..count {
            let Ok(pidl_raw) = folder_view.Item(idx) else {
                continue;
            };
            if pidl_raw.is_null() {
                continue;
            }
            let pidl = PidlGuard(pidl_raw);

            let Ok(mut pt) = folder_view.GetItemPosition(pidl.0) else {
                continue;
            };

            if let Some(hwnd) = coord_hwnd {
                let mut pts = [pt];
                let _ = MapWindowPoints(Some(hwnd), None, &mut pts);
                pt = pts[0];
            }
            layout.positions.push((pt.x, pt.y));
        }

        Some(layout)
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

    #[test]
    fn icon_cell_covers_the_full_label_width() {
        // 100% 縮放、中圖示：圖像 48px 在 76px 寬的格子內置中，圖像左上角在格子左緣右方 14px
        let cell = icon_cell_rect((35, 2), (76, 100), Some(48));
        assert_eq!(cell, RectI32::new(21, 2, 76, 100));
        // 實機量測值：格寬 77、圖像 48、第一欄位置 x = 14，格子左緣恰為螢幕左緣
        assert_eq!(icon_cell_rect((14, 2), (77, 105), Some(48)).x, 0);
        // 取不到圖像邊長時不往左推
        assert_eq!(
            icon_cell_rect((35, 2), (76, 100), None),
            RectI32::new(35, 2, 76, 100)
        );
        // 異常值（圖像比格子寬）不產生負寬度
        assert_eq!(
            icon_cell_rect((35, 2), (76, 100), Some(256)),
            RectI32::new(35, 2, 76, 100)
        );
        let layout = DesktopIconLayout {
            positions: vec![(35, 2), (35, 102)],
            cell: (76, 100),
            icon_size: Some(48),
        };
        let rects = layout.occupied_rects();
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0], RectI32::new(15, -4, 88, 112));
    }

    #[test]
    fn shell_com_enumeration_executes_safely_without_memory_injection() {
        // 在本機 Windows 桌面或無頭 CI 上呼叫合法 Shell COM 查詢皆不得崩潰或洩漏資源
        if let Some(layout) = query_desktop_icon_layout(None) {
            println!(
                "desktop icons: count={} cell={:?} icon_size={:?} first={:?}",
                layout.positions.len(),
                layout.cell,
                layout.icon_size,
                layout.positions.iter().take(12).collect::<Vec<_>>()
            );
        }
        let rects = enumerate_desktop_icon_rects(None);
        for r in &rects {
            assert!(r.width > 0 && r.height > 0);
        }
    }
}
