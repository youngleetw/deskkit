//! 使用中的實體網卡與它們的流量計數。
//!
//! 整張網路介面表含各種篩選器與虛擬介面，連同統計一起讀很貴。先用不含統計的表找出要看的網卡，之後
//! 每拍只讀這幾張；Windows 通知介面有變動、讀不到、斷線或過了 [`LIST_MAX_AGE`] 時才重新找。

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, FreeMibTable, GetIfEntry2, GetIfTable2Ex, MIB_IF_ROW2,
    MIB_IF_TABLE_LEVEL, MIB_IF_TABLE2, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE,
    MibIfTableNormal, MibIfTableNormalWithoutStatistics, NotifyIpInterfaceChange,
};
use windows::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows::Win32::Networking::WinSock::AF_UNSPEC;

use crate::collectors::is_relevant_hardware_interface;

/// 清單最多用這麼久：沒有 IP 的網卡（例如接在虛擬交換器後面）變動時沒有通知。
const LIST_MAX_AGE: Duration = Duration::from_secs(10);
/// 超過這麼多張時逐一讀取不比整張表便宜。
const MAX_SINGLE_READS: usize = 2;

/// `MIB_IF_TABLE2` RAII 守護結構，保證任何提前返回路徑皆會釋放系統配置表記憶體。
struct IfTable(*mut MIB_IF_TABLE2);

impl IfTable {
    fn query(level: MIB_IF_TABLE_LEVEL) -> Option<Self> {
        let mut table = std::ptr::null_mut();
        // SAFETY: `GetIfTable2Ex` 配置系統 MIB 表，由 `Self::drop` 保證呼叫 `FreeMibTable`。
        let status = unsafe { GetIfTable2Ex(level, &raw mut table) };
        (status.is_ok() && !table.is_null()).then(|| Self(table))
    }

    fn rows(&self) -> &[MIB_IF_ROW2] {
        // SAFETY: `self.0` 由成功的 `GetIfTable2Ex` 回傳，`NumEntries` 為 `Table` 陣列的合法長度。
        unsafe {
            let table = &*self.0;
            let count = usize::try_from(table.NumEntries).unwrap_or(0);
            std::slice::from_raw_parts((&raw const (*self.0).Table).cast(), count)
        }
    }

    /// 使用中的實體網卡。
    fn relevant(&self) -> impl Iterator<Item = &MIB_IF_ROW2> {
        self.rows()
            .iter()
            .filter(|row| is_relevant_hardware_interface(row))
    }
}

impl Drop for IfTable {
    fn drop(&mut self) {
        // SAFETY: 釋放由 `GetIfTable2Ex` 分配之系統 MIB 記憶體，只釋放一次。
        unsafe { FreeMibTable(self.0.cast()) };
    }
}

/// 介面變動的通知；丟棄時解除。
struct ChangeNotice {
    handle: HANDLE,
    changed: Arc<AtomicBool>,
}

/// # Safety
/// `context` 必須指向有效的 [`AtomicBool`]。
unsafe extern "system" fn on_change(
    context: *const c_void,
    _row: *const MIB_IPINTERFACE_ROW,
    _kind: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: 由 `ChangeNotice` 持有，解除登記（會等進行中的通知結束）之後才釋放。
    unsafe { &*context.cast::<AtomicBool>() }.store(true, Ordering::Release);
}

impl ChangeNotice {
    fn register() -> Option<Self> {
        let changed = Arc::new(AtomicBool::new(false));
        let mut handle = HANDLE::default();
        // SAFETY: `changed` 活得比登記久；輸出指標為本地變數。
        let status = unsafe {
            NotifyIpInterfaceChange(
                AF_UNSPEC,
                Some(on_change),
                Some(Arc::as_ptr(&changed).cast()),
                false,
                &raw mut handle,
            )
        };
        status.is_ok().then_some(Self { handle, changed })
    }
}

impl Drop for ChangeNotice {
    fn drop(&mut self) {
        // SAFETY: `handle` 由成功的登記取得；不在通知函式裡呼叫，會等進行中的通知結束。
        let _ = unsafe { CancelMibChangeNotify2(self.handle) };
    }
}

/// 使用中的實體網卡。
#[derive(Default)]
pub(crate) struct NetworkRows {
    /// 登記失敗時為 `None`，下一拍再試
    notice: Option<ChangeNotice>,
    /// 找到的網卡與找的時間
    listed: Option<(Vec<u64>, Instant)>,
}

impl NetworkRows {
    /// 讀取每一張使用中的實體網卡（含流量計數）；查詢失敗時為 `None`。
    pub(crate) fn read(&mut self, now: Instant) -> Option<Vec<MIB_IF_ROW2>> {
        // 先登記再讀清單，中間的變動才不會漏掉
        if self.notice.is_none() {
            self.notice = ChangeNotice::register();
        }
        let changed = self
            .notice
            .as_ref()
            .is_none_or(|n| n.changed.swap(false, Ordering::AcqRel));
        if changed {
            self.listed = None;
        }
        let fresh = self
            .listed
            .take()
            .filter(|(_, at)| now.saturating_duration_since(*at) < LIST_MAX_AGE);
        let (luids, at) = match fresh {
            Some(listed) => listed,
            None => {
                let table = IfTable::query(MibIfTableNormalWithoutStatistics)?;
                (table.relevant().map(luid_of).collect(), now)
            }
        };
        if luids.len() <= MAX_SINGLE_READS
            && let Some(rows) = luids
                .iter()
                .map(|luid| read_one(*luid))
                .collect::<Option<Vec<_>>>()
        {
            self.listed = Some((luids, at));
            return Some(rows);
        }
        // 太多張，或有一張剛斷線、被移除：這一拍讀整張表，下一拍重新找
        let table = IfTable::query(MibIfTableNormal)?;
        let rows: Vec<_> = table.relevant().copied().collect();
        if rows.len() > MAX_SINGLE_READS {
            self.listed = Some((luids, at));
        }
        Some(rows)
    }
}

/// 介面的識別碼。
pub(crate) fn luid_of(row: &MIB_IF_ROW2) -> u64 {
    // SAFETY: `NET_LUID_LH` 為標準 64-bit union，讀取 `.Value` 永遠安全。
    unsafe { row.InterfaceLuid.Value }
}

/// 讀取一張網卡；不在了或已經斷線時為 `None`。
fn read_one(luid: u64) -> Option<MIB_IF_ROW2> {
    let mut row = MIB_IF_ROW2 {
        InterfaceLuid: NET_LUID_LH { Value: luid },
        ..Default::default()
    };
    // SAFETY: 以 `InterfaceLuid` 指定介面，其餘欄位為零；輸出寫回同一個有效結構。
    let status = unsafe { GetIfEntry2(&raw mut row) };
    (status.is_ok() && is_relevant_hardware_interface(&row)).then_some(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只比較不會自己改變的欄位。
    fn names(rows: &[MIB_IF_ROW2]) -> Vec<(u64, [u16; 257])> {
        rows.iter().map(|r| (luid_of(r), r.Alias)).collect()
    }

    #[test]
    fn single_reads_find_the_same_adapters_as_the_whole_table() {
        let whole: Vec<_> = IfTable::query(MibIfTableNormal)
            .expect("table")
            .relevant()
            .copied()
            .collect();
        let mut rows = NetworkRows::default();
        let start = Instant::now();
        for step in 0..3 {
            let read = rows.read(start + Duration::from_secs(step)).expect("rows");
            assert_eq!(names(&read), names(&whole));
            for (one, all) in read.iter().zip(&whole) {
                assert!(one.InOctets >= all.InOctets && one.OutOctets >= all.OutOctets);
            }
        }
    }

    #[test]
    fn an_adapter_that_disappears_is_looked_up_again() {
        let now = Instant::now();
        let mut rows = NetworkRows::default();
        let real = rows.read(now).expect("rows");
        // 清單裡有一張已經拔掉的網卡
        rows.listed = Some((vec![0xDEAD_BEEF], now));
        let read = rows.read(now).expect("rows");
        assert_eq!(names(&read), names(&real));
        assert_eq!(names(&rows.read(now).expect("rows")), names(&real));
        // 通知有變動、清單太舊時重新找
        let empty = (Vec::new(), now);
        rows.listed = Some(empty.clone());
        assert!(rows.read(now).expect("rows").is_empty());
        if let Some(notice) = &rows.notice {
            notice.changed.store(true, Ordering::Release);
        }
        assert_eq!(names(&rows.read(now).expect("rows")), names(&real));
        rows.listed = Some(empty);
        let later = now + LIST_MAX_AGE;
        assert_eq!(names(&rows.read(later).expect("rows")), names(&real));
    }

    /// 量測：整張表與逐一讀取各要多少週期。
    /// `cargo test -p deskkit-telemetry network_cycles -- --ignored --nocapture`
    #[test]
    #[ignore = "量測用：數字依機器而定"]
    fn network_cycles() {
        use windows::Win32::System::Threading::GetCurrentThread;
        use windows::Win32::System::WindowsProgramming::QueryThreadCycleTime;
        let cycles = || {
            let mut value = 0_u64;
            // SAFETY: 目前執行緒的偽代碼不需關閉；輸出為本地變數。
            unsafe { QueryThreadCycleTime(GetCurrentThread(), &raw mut value) }.expect("cycles");
            value
        };
        let median = |mut each: Box<dyn FnMut(u64)>| {
            let mut all: Vec<u64> = (0..60)
                .map(|i| {
                    let before = cycles();
                    each(i);
                    cycles() - before
                })
                .collect();
            all.sort_unstable();
            all[all.len() / 2]
        };
        let start = Instant::now();
        let mut rows = NetworkRows::default();
        let whole = median(Box::new(|_| {
            assert!(IfTable::query(MibIfTableNormal).is_some());
        }));
        let single = median(Box::new(move |i| {
            assert!(rows.read(start + Duration::from_millis(i * 100)).is_some());
        }));
        println!("整張表 {whole}、逐一讀取 {single} 週期");
    }
}
