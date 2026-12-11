//! 多螢幕拓撲枚舉與 Per-Monitor DPI 偵測（`EnumDisplayMonitors` + `GetMonitorInfoW` + `GetDpiForMonitor`）。
//!
//! 確保所有桌面小工具能依據所在螢幕之實際解析度與 DPI 縮放比自適應調整尺寸與工作區邊界，
//! 並在跨螢幕拖移或解析度/螢幕插拔變更（`WM_DISPLAYCHANGE`）時自動重新適配。

#![allow(unsafe_code)]

use windows::Win32::Foundation::{LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR,
    MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME;
use windows::core::{BOOL, PCWSTR};

use crate::grid::RectI32;
use crate::occlusion::MonitorId;

/// Win32 `MONITORINFOF_PRIMARY` 旗標。
const MONITORINFOF_PRIMARY: u32 = 0x0000_0001;

/// 單一實體顯示器描述資訊（含裝置識別名稱、硬體 EDID/PnP 識別碼、工作區、完整範圍與實際有效 DPI）。
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorDescriptor {
    /// Win32 `HMONITOR` 識別碼
    pub id: MonitorId,
    /// 系統顯示裝置名稱（例如 `\\.\DISPLAY1`）
    pub device_name: String,
    /// 穩定實體顯示器硬體識別碼（由 `EnumDisplayDevicesW` 取得之 EDID `PnP` 裝置介面 ID；虛擬/遠端螢幕回退為 `device_name`）
    pub hardware_id: String,
    /// 是否為主顯示器
    pub is_primary: bool,
    /// 完整螢幕像素矩形（虛擬桌面座標）
    pub bounds: RectI32,
    /// 排除工作列之合法工作區像素矩形
    pub work_area: RectI32,
    /// 實際有效 DPI（96 = 100%、144 = 150%、192 = 200%）
    pub dpi: u32,
    /// DPI 縮放比例（`dpi / 96.0`）
    pub dpi_scale: f32,
}

impl MonitorDescriptor {
    /// 產生人類可讀單螢幕摘要（供管理頁面顯示）。
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn display_summary(&self) -> String {
        let pct = (self.dpi_scale * 100.0).round() as u32;
        let role = if self.is_primary {
            "主螢幕"
        } else {
            "副螢幕"
        };
        format!(
            "{role} {}×{} @ {pct}%",
            self.work_area.width, self.work_area.height
        )
    }
}

/// 枚舉系統目前所有已連接之顯示器（主螢幕排第一，其餘依虛擬座標由左至右排序）。
#[must_use]
pub fn enumerate_monitors() -> Vec<MonitorDescriptor> {
    let mut monitors: Vec<MonitorDescriptor> = Vec::new();
    // SAFETY: 傳入堆疊上之 `Vec<MonitorDescriptor>` 指標至同步 `EnumDisplayMonitors`，生命週期完整涵蓋回呼。
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_cb),
            LPARAM((&raw mut monitors) as isize),
        );
    }

    if monitors.is_empty() {
        let fallback = crate::host::primary_monitor_work_area();
        monitors.push(MonitorDescriptor {
            id: MonitorId(0),
            device_name: "\\\\.\\DISPLAY1".to_string(),
            hardware_id: "DISPLAY1".to_string(),
            is_primary: true,
            bounds: fallback,
            work_area: fallback,
            dpi: 96,
            dpi_scale: 1.0,
        });
    } else {
        monitors.sort_by(|a, b| {
            b.is_primary
                .cmp(&a.is_primary)
                .then_with(|| a.bounds.x.cmp(&b.bounds.x))
                .then_with(|| a.bounds.y.cmp(&b.bounds.y))
        });
    }

    monitors
}

unsafe extern "system" fn enum_monitor_cb(
    hmon: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    // SAFETY: `lparam` 指向 `enumerate_monitors` 堆疊上的有效 `Vec<MonitorDescriptor>`。
    unsafe {
        let out = &mut *(lparam.0 as *mut Vec<MonitorDescriptor>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = u32::try_from(std::mem::size_of::<MONITORINFOEXW>()).unwrap_or(0);
        if GetMonitorInfoW(hmon, (&raw mut info.monitorInfo).cast()).as_bool() {
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            let dpi = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &raw mut dpi_x, &raw mut dpi_y)
                .is_ok()
                && dpi_x >= 48
            {
                dpi_x
            } else {
                96
            };
            #[allow(clippy::cast_precision_loss)]
            let dpi_scale = (dpi as f32 / 96.0).max(0.5);

            let rc_m = info.monitorInfo.rcMonitor;
            let rc_w = info.monitorInfo.rcWork;
            let end = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            let device_name = String::from_utf16_lossy(&info.szDevice[..end]);
            let hardware_id = query_monitor_hardware_id(
                &info.szDevice[..=end.min(info.szDevice.len().saturating_sub(1))],
            )
            .unwrap_or_else(|| {
                device_name
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .collect()
            });

            out.push(MonitorDescriptor {
                id: MonitorId(hmon.0 as isize),
                device_name,
                hardware_id,
                is_primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
                bounds: RectI32::new(
                    rc_m.left,
                    rc_m.top,
                    (rc_m.right - rc_m.left).max(1),
                    (rc_m.bottom - rc_m.top).max(1),
                ),
                work_area: RectI32::new(
                    rc_w.left,
                    rc_w.top,
                    (rc_w.right - rc_w.left).max(1),
                    (rc_w.bottom - rc_w.top).max(1),
                ),
                dpi,
                dpi_scale,
            });
        }
        BOOL(1)
    }
}

/// 透過 `EnumDisplayDevicesW(..., EDD_GET_DEVICE_INTERFACE_NAME)` 查詢顯示器穩定的 `PnP` / EDID 硬體識別碼。
unsafe fn query_monitor_hardware_id(adapter_device_w: &[u16]) -> Option<String> {
    if adapter_device_w.is_empty() {
        return None;
    }
    let mut dd = DISPLAY_DEVICEW {
        cb: u32::try_from(std::mem::size_of::<DISPLAY_DEVICEW>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: `adapter_device_w` 為以 NUL 結尾之 UTF-16 介面卡名稱，`dd.cb` 已正確初始化。
    let ok = unsafe {
        EnumDisplayDevicesW(
            PCWSTR(adapter_device_w.as_ptr()),
            0,
            &raw mut dd,
            EDD_GET_DEVICE_INTERFACE_NAME,
        )
        .as_bool()
    };
    if !ok {
        return None;
    }
    let end = dd
        .DeviceID
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(dd.DeviceID.len());
    let raw = String::from_utf16_lossy(&dd.DeviceID[..end]);
    let clean = extract_stable_edid_token(&raw);
    (!clean.is_empty()).then_some(clean)
}

/// 自 Win32 `PnP` `DeviceID`（例如 `\\?\DISPLAY#DELA123#5&...#{e6f07b5f...}`）抽取穩定硬體指紋片段。
fn extract_stable_edid_token(device_id: &str) -> String {
    let trimmed = device_id.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // 優先取前 3 段（如 DISPLAY#DELA123#5&...），排除最後一節 GUID
    let segments: Vec<&str> = trimmed.split('#').take(3).collect();
    let joined = segments.join("-");
    joined
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

/// 依螢幕矩形中心點在多螢幕清單中定位所屬顯示器（跨螢幕拖移自動切換目標螢幕）。
#[must_use]
pub fn find_monitor_for_rect(
    monitors: &[MonitorDescriptor],
    rect: RectI32,
) -> Option<&MonitorDescriptor> {
    if monitors.is_empty() {
        return None;
    }
    let cx = rect.x + rect.width / 2;
    let cy = rect.y + rect.height / 2;
    let pt = POINT { x: cx, y: cy };

    if let Some(exact) = monitors.iter().find(|m| {
        pt.x >= m.bounds.x
            && pt.x < m.bounds.right()
            && pt.y >= m.bounds.y
            && pt.y < m.bounds.bottom()
    }) {
        return Some(exact);
    }

    // 若中心點超出所有螢幕範圍，選取歐氏距離最近之螢幕
    monitors.iter().min_by_key(|m| {
        let mx = m.bounds.x + m.bounds.width / 2;
        let my = m.bounds.y + m.bounds.height / 2;
        let dx = i64::from(cx - mx);
        let dy = i64::from(cy - my);
        dx * dx + dy * dy
    })
}

/// 產生多螢幕拓撲指紋（納入所有螢幕之穩定 EDID/硬體 ID、解析度與 DPI 比例，確保插拔螢幕自動對應專屬佈局）。
#[must_use]
pub fn compute_topology_fingerprint(monitors: &[MonitorDescriptor]) -> String {
    if monitors.is_empty() {
        return "single-default".to_string();
    }
    let mut parts: Vec<String> = monitors
        .iter()
        .map(|m| {
            let clean_id: String = if m.hardware_id.is_empty() {
                m.device_name
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .collect()
            } else {
                m.hardware_id
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .collect()
            };
            let scale_pct = (u64::from(m.dpi.max(48)) * 100) / 96;
            format!(
                "{}:{}x{}@{}pct",
                clean_id, m.work_area.width, m.work_area.height, scale_pct
            )
        })
        .collect();
    parts.sort();
    parts.join("|")
}

/// 產生供管理頁面顯示的多螢幕拓撲摘要文字。
#[must_use]
pub fn format_topology_summary(monitors: &[MonitorDescriptor]) -> String {
    if monitors.is_empty() {
        return "未偵測到顯示器".to_string();
    }
    let details: Vec<String> = monitors
        .iter()
        .map(MonitorDescriptor::display_summary)
        .collect();
    format!(
        "已偵測 {} 個螢幕：{}",
        monitors.len(),
        details.join("  |  ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_at_least_one_monitor_with_valid_dpi() {
        let monitors = enumerate_monitors();
        assert_ne!(monitors.len(), 0);
        assert!(monitors[0].is_primary);
        assert!(monitors[0].dpi >= 48);
        assert!(monitors[0].work_area.width > 0);
        assert!(monitors[0].work_area.height > 0);
    }

    #[test]
    fn finds_target_monitor_across_dual_displays_and_builds_fingerprint() {
        let m1 = MonitorDescriptor {
            id: MonitorId(1),
            device_name: "\\\\.\\DISPLAY1".to_string(),
            hardware_id: "DISPLAY-DELA123".to_string(),
            is_primary: true,
            bounds: RectI32::new(0, 0, 2560, 1440),
            work_area: RectI32::new(0, 0, 2560, 1392),
            dpi: 144,
            dpi_scale: 1.5,
        };
        let m2 = MonitorDescriptor {
            id: MonitorId(2),
            device_name: "\\\\.\\DISPLAY2".to_string(),
            hardware_id: "DISPLAY-GSM5B08".to_string(),
            is_primary: false,
            bounds: RectI32::new(2560, 0, 1920, 1080),
            work_area: RectI32::new(2560, 0, 1920, 1040),
            dpi: 96,
            dpi_scale: 1.0,
        };
        let list = [m1, m2];
        let hit = find_monitor_for_rect(&list, RectI32::new(2700, 100, 336, 160)).expect("m2");
        assert_eq!(hit.device_name, "\\\\.\\DISPLAY2");
        assert!((hit.dpi_scale - 1.0).abs() < f32::EPSILON);

        let fp = compute_topology_fingerprint(&list);
        assert!(fp.contains("DISPLAY-DELA123:2560x1392@150pct"));
        assert!(fp.contains("DISPLAY-GSM5B08:1920x1040@100pct"));
    }
}
