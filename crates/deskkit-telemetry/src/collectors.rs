//! 免管理員權限 Windows 原生系統採集器（PDH / `GlobalMemoryStatusEx` / `GetIfTable2` / `GetSystemPowerStatus`）。

#![allow(unsafe_code)]

use std::time::Instant;

use deskkit_common::TelemetrySnapshot;
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_ROW2};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW,
    PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetActiveProcessorCount;
use windows::core::{PCWSTR, w};

use crate::hub::TelemetryProvider;

/// `ALL_PROCESSOR_GROUPS` Win32 常數 (`0xFFFF`)。
const ALL_PROCESSOR_GROUPS: u16 = 0xFFFF;
/// `IF_TYPE_SOFTWARE_LOOPBACK` (24) 與 `IF_TYPE_TUNNEL` (131) 過濾常數。
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const IF_TYPE_TUNNEL: u32 = 131;

/// RAII 封裝的 Windows PDH CPU `% Processor Utility` 查詢器。
struct PdhCpuQuery {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
    primed: bool,
}

impl PdhCpuQuery {
    fn try_open() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        let mut counter = PDH_HCOUNTER::default();
        // SAFETY: `PdhOpenQueryW`、`PdhAddEnglishCounterW`、`PdhCollectQueryData` 均傳入有效指標與靜態寬字串；失敗時自動關閉控制代碼。
        unsafe {
            if PdhOpenQueryW(PCWSTR::null(), 0, &raw mut query) != 0 {
                return None;
            }
            let status = PdhAddEnglishCounterW(
                query,
                w!(r"\Processor Information(_Total)\% Processor Utility"),
                0,
                &raw mut counter,
            );
            if status != 0 {
                let _ = PdhCloseQuery(query);
                return None;
            }
            // PDH 差值型計數器需先預採一次基線
            let _ = PdhCollectQueryData(query);
        }
        Some(Self {
            query,
            counter,
            primed: true,
        })
    }

    fn sample_utility_pct(&mut self) -> Option<f32> {
        if !self.primed {
            return None;
        }
        let mut value = PDH_FMT_COUNTERVALUE::default();
        // SAFETY: `self.query` 與 `self.counter` 在 `Drop` 前保證有效。
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            if PdhGetFormattedCounterValue(self.counter, PDH_FMT_DOUBLE, None, &raw mut value) != 0
            {
                return None;
            }
            #[allow(clippy::cast_possible_truncation)]
            let pct = (value.Anonymous.doubleValue as f32).clamp(0.0, 100.0);
            Some(pct)
        }
    }
}

impl Drop for PdhCpuQuery {
    fn drop(&mut self) {
        if !self.query.is_invalid() {
            // SAFETY: 釋放由 `PdhOpenQueryW` 建立之查詢控制代碼。
            unsafe {
                let _ = PdhCloseQuery(self.query);
            }
            self.query = PDH_HQUERY::default();
        }
    }
}

/// 網路流量計算基線狀態。
#[derive(Default)]
struct NetworkBaseline {
    sampled_at: Option<Instant>,
    rx_bytes: u64,
    tx_bytes: u64,
}

/// Windows 實體系統遙測提供者（100% 標準使用者免提權）。
pub struct WindowsTelemetryProvider {
    cpu_query: Option<PdhCpuQuery>,
    logical_cores: u16,
    net_baseline: NetworkBaseline,
}

impl Default for WindowsTelemetryProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsTelemetryProvider {
    /// 初始化 Windows 系統遙測採集器。
    #[must_use]
    pub fn new() -> Self {
        // SAFETY: `GetActiveProcessorCount(ALL_PROCESSOR_GROUPS)` 為純查詢 Win32 API。
        let logical_cores = unsafe {
            let count = GetActiveProcessorCount(ALL_PROCESSOR_GROUPS);
            u16::try_from(count).unwrap_or(1)
        };
        Self {
            cpu_query: PdhCpuQuery::try_open(),
            logical_cores,
            net_baseline: NetworkBaseline::default(),
        }
    }
}

impl TelemetryProvider for WindowsTelemetryProvider {
    fn sample_cpu(&mut self, snapshot: &mut TelemetrySnapshot) {
        snapshot.cpu_logical_cores = self.logical_cores;
        if let Some(ref mut pdh) = self.cpu_query {
            if let Some(pct) = pdh.sample_utility_pct() {
                snapshot.cpu_utility_pct = pct;
            }
        }
    }

    fn sample_memory(&mut self, snapshot: &mut TelemetrySnapshot) {
        let mut status = MEMORYSTATUSEX {
            dwLength: u32::try_from(std::mem::size_of::<MEMORYSTATUSEX>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: 已正確填寫 `dwLength`，傳入有效可變指標給 `GlobalMemoryStatusEx`。
        let ok = unsafe { GlobalMemoryStatusEx(&raw mut status).is_ok() };
        if ok && status.ullTotalPhys > 0 {
            let total = status.ullTotalPhys;
            let avail = status.ullAvailPhys;
            let used = total.saturating_sub(avail);
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let pct = ((used as f64 / total as f64) * 100.0) as f32;
            snapshot.mem_total_bytes = total;
            snapshot.mem_used_bytes = used;
            snapshot.mem_used_pct = pct.clamp(0.0, 100.0);
        }
    }

    fn sample_network(&mut self, snapshot: &mut TelemetrySnapshot) {
        let mut table_ptr = std::ptr::null_mut();
        // SAFETY: `GetIfTable2` 配置系統 MIB 表，使用完畢後保證呼叫 `FreeMibTable` 釋放。
        let status = unsafe { GetIfTable2(&raw mut table_ptr) };
        if status.is_err() || table_ptr.is_null() {
            snapshot.net_connected = false;
            return;
        }

        let (total_rx, total_tx, primary_name, connected) = unsafe {
            let table = &*table_ptr;
            let count = usize::try_from(table.NumEntries).unwrap_or(0);
            let rows = std::slice::from_raw_parts(table.Table.as_ptr(), count);

            let mut rx_sum: u64 = 0;
            let mut tx_sum: u64 = 0;
            let mut best_name = String::new();
            let mut best_traffic: u64 = 0;
            let mut any_up = false;

            for row in rows {
                if !is_relevant_interface(row) {
                    continue;
                }
                any_up = true;
                rx_sum = rx_sum.saturating_add(row.InOctets);
                tx_sum = tx_sum.saturating_add(row.OutOctets);

                let traffic = row.InOctets.saturating_add(row.OutOctets);
                if best_name.is_empty() || traffic > best_traffic {
                    best_traffic = traffic;
                    best_name = decode_utf16_null_terminated(&row.Alias);
                }
            }

            FreeMibTable(table_ptr.cast());
            (rx_sum, tx_sum, best_name, any_up)
        };

        let now = Instant::now();
        if let Some(prev) = self.net_baseline.sampled_at {
            let elapsed = now.duration_since(prev).as_secs_f64();
            if elapsed > 0.05 {
                let drx = total_rx.saturating_sub(self.net_baseline.rx_bytes);
                let dtx = total_tx.saturating_sub(self.net_baseline.tx_bytes);
                #[allow(
                    clippy::cast_precision_loss,
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss
                )]
                {
                    snapshot.net_rx_bytes_per_sec = ((drx as f64) / elapsed).round() as u64;
                    snapshot.net_tx_bytes_per_sec = ((dtx as f64) / elapsed).round() as u64;
                }
            }
        }
        self.net_baseline.sampled_at = Some(now);
        self.net_baseline.rx_bytes = total_rx;
        self.net_baseline.tx_bytes = total_tx;
        snapshot.net_connected = connected;
        snapshot.net_interface_name = primary_name;
    }

    fn sample_battery(&mut self, snapshot: &mut TelemetrySnapshot) {
        let mut power = SYSTEM_POWER_STATUS::default();
        // SAFETY: 傳入有效 `SYSTEM_POWER_STATUS` 指標呼叫唯讀 Win32 API。
        if unsafe { GetSystemPowerStatus(&raw mut power).is_ok() } {
            snapshot.ac_powered = power.ACLineStatus == 1;
            snapshot.battery_pct = if power.BatteryLifePercent <= 100 {
                Some(power.BatteryLifePercent)
            } else {
                None
            };
        }
    }
}

/// 過濾 Loopback、Tunnel、未連線與 Hyper-V `vEthernet` 虛擬網卡，聚焦活躍實體介面。
fn is_relevant_interface(row: &MIB_IF_ROW2) -> bool {
    if row.OperStatus != IfOperStatusUp {
        return false;
    }
    if row.Type == IF_TYPE_SOFTWARE_LOOPBACK || row.Type == IF_TYPE_TUNNEL {
        return false;
    }
    let alias = decode_utf16_null_terminated(&row.Alias);
    let lower = alias.to_ascii_lowercase();
    !(lower.contains("vethernet") || lower.contains("loopback"))
}

fn decode_utf16_null_terminated(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_host_memory_and_cores_safely() {
        let mut provider = WindowsTelemetryProvider::new();
        let mut snap = TelemetrySnapshot::default();
        provider.sample_cpu(&mut snap);
        provider.sample_memory(&mut snap);
        provider.sample_battery(&mut snap);

        assert!(snap.cpu_logical_cores >= 1);
        assert!(snap.mem_total_bytes > 0);
        assert!(snap.mem_used_pct > 0.0 && snap.mem_used_pct <= 100.0);
    }
}
