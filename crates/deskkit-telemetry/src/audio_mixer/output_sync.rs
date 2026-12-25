//! 切換輸出裝置、確認結果，以及讀不到裝置清單時的有限次重試。
//!
//! 等待都在用完即結束的背景執行緒上，次數與總時間固定；沒有常駐計時器。

#![forbid(unsafe_code)]

use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use windows::Win32::Media::Audio::{ERole, eConsole, eMultimedia};

use super::{
    AudioOutputDevice, DEFAULT_GENERATION, DEVICES_CHANGED, OutputReading, OutputsUnavailable,
    SystemOutputs, WAKE_HOST, WorkerApartment, default_output_generation, read_outputs,
    register_from_worker, registration_missing, sort_outputs,
};

/// 切換輸出裝置時一起改變的角色：一般音效與多媒體。
///
/// Windows 把「通訊」的預設裝置當成另一個設定（音效設定的「設為預設通訊裝置」），從音量快顯選擇
/// 輸出裝置不應該連通話用的耳機也換掉，因此不動 `eCommunications`。
const SWITCH_ROLES: [ERole; 2] = [eConsole, eMultimedia];

/// Windows 接受切換後，每次再讀回來確認之前的等待；合計 1.5 秒。
const CONFIRM_DELAYS: [Duration; 5] = [
    Duration::from_millis(50),
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(750),
];

/// 讀不到裝置清單或登記通知失敗後，每次重試之前的等待；合計 31 秒。
const RECOVER_DELAYS: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
];

/// 列舉與切換輸出裝置；測試以假的實作取代，不碰真實裝置。
pub trait OutputEndpoints {
    /// 目前啟用中的輸出裝置。
    ///
    /// # Errors
    /// 音訊服務沒有回應時回傳 [`OutputsUnavailable`]；沒有裝置則是空清單。
    fn devices(&mut self) -> Result<Vec<AudioOutputDevice>, OutputsUnavailable>;
    /// `role` 目前的預設裝置；沒有或讀不到時為 `None`。
    fn default_id(&mut self, role: ERole) -> Option<String>;
    /// 把 `id` 設為 `role` 的預設裝置；回傳 Windows 是否接受。
    fn set_default(&mut self, id: &str, role: ERole) -> bool;
}

/// 請 Windows 改用另一個輸出裝置的結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchOutcome {
    /// 兩個角色的預設裝置都已經是選擇的裝置
    Switched,
    /// 沒有切換
    Failed,
    /// Windows 接受了，但讀回來還不是新的裝置
    Unconfirmed,
}

/// 改用輸出裝置 `id`。只接受目前清單裡有的代碼；兩個角色都已經是它時不必切換。
///
/// 只改還不是它的角色；其中一個被拒絕時，把先前改過的角色改回原來的裝置。
pub fn switch_output(outputs: &mut dyn OutputEndpoints, id: &str) -> SwitchOutcome {
    if !outputs
        .devices()
        .is_ok_and(|devices| devices.iter().any(|d| d.id == id))
    {
        return SwitchOutcome::Failed;
    }
    let mut changed: Vec<(ERole, Option<String>)> = Vec::with_capacity(SWITCH_ROLES.len());
    for role in SWITCH_ROLES {
        let previous = outputs.default_id(role);
        if previous.as_deref() == Some(id) {
            continue;
        }
        if !outputs.set_default(id, role) {
            for (role, previous) in changed {
                if let Some(previous) = previous {
                    let _ = outputs.set_default(&previous, role);
                }
            }
            return SwitchOutcome::Failed;
        }
        changed.push((role, previous));
    }
    if is_default(outputs, id) {
        SwitchOutcome::Switched
    } else {
        SwitchOutcome::Unconfirmed
    }
}

/// 兩個角色的預設裝置是否都是 `id`。
fn is_default(outputs: &mut dyn OutputEndpoints, id: &str) -> bool {
    SWITCH_ROLES
        .into_iter()
        .all(|role| outputs.default_id(role).as_deref() == Some(id))
}

/// 在有限的時間內重複讀回，直到預設裝置真的是 `id`。`wait` 回傳 `false` 時不再等（已有更新的切換）。
fn confirm_switch(
    outputs: &mut dyn OutputEndpoints,
    id: &str,
    wait: &mut dyn FnMut(Duration) -> bool,
) -> bool {
    CONFIRM_DELAYS
        .into_iter()
        .take_while(|delay| wait(*delay))
        .any(|_| is_default(outputs, id))
}

/// 重試登記通知與讀取清單，兩者都成功、而且每個裝置都讀得到就停止。
///
/// `read` 回傳清單與它是否完整。清單第一次讀到時就交給 `deliver`；登記比較晚成功時再交一次，
/// 補上登記之前錯過的改變；之後才讀到完整的清單時也再交一次。回傳是否都成功。
fn recover<T>(
    register: &mut dyn FnMut() -> bool,
    read: &mut dyn FnMut() -> Option<(T, bool)>,
    deliver: &mut dyn FnMut(T),
    wait: &mut dyn FnMut(Duration),
) -> bool {
    let (mut delivered, mut delivered_complete) = (false, false);
    for delay in RECOVER_DELAYS {
        wait(delay);
        let registered = register();
        if let Some((list, complete)) = read() {
            if registered || !delivered || (complete && !delivered_complete) {
                deliver(list);
                delivered = true;
                delivered_complete |= complete;
            }
            if registered && complete {
                return true;
            }
        }
    }
    false
}

/// 進行中的切換與重試。
#[derive(Debug, Default)]
struct SyncState {
    /// 最近一次切換的編號；較舊的切換不再回報結果
    latest_switch: u64,
    /// 最近一次切換還在確認：這時讀到的清單可能還是舊的預設裝置
    confirming: bool,
    /// 還沒交給宿主的切換結果
    report: Option<SwitchReport>,
    recovery: Recovery,
    /// 重試讀到的清單，與當時的 [`DEFAULT_GENERATION`]
    recovered: Option<(u64, Vec<AudioOutputDevice>)>,
    /// 最近一次可靠的清單；還沒讀到過時為 `None`
    last: Option<Vec<AudioOutputDevice>>,
}

/// 背景重試的狀態。
#[derive(Debug, Default)]
struct Recovery {
    /// 重試正在進行
    running: bool,
    /// 最近一次重試讀取之後又有人讀不到
    asked_since_read: bool,
    /// 這一輪更早的時候又有人讀不到
    asked_this_round: bool,
}

/// 一次切換的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchReport {
    /// 要求切換的小工具
    pub requester: String,
    /// 是否已改用選擇的裝置
    pub switched: bool,
}

impl SyncState {
    /// 開始一次切換，取代還沒有結果的舊切換；回傳編號。
    fn begin_switch(&mut self) -> u64 {
        self.latest_switch = self.latest_switch.wrapping_add(1);
        self.confirming = true;
        self.latest_switch
    }

    /// 記下切換的結果；已經有更新的切換時不記，回傳 `false`。
    fn finish_switch(&mut self, switch: u64, requester: &str, switched: bool) -> bool {
        if switch != self.latest_switch {
            return false;
        }
        self.confirming = false;
        self.report = Some(SwitchReport {
            requester: requester.to_string(),
            switched,
        });
        true
    }
}

impl Recovery {
    /// 要求重試；回傳是否要啟動新的執行緒。
    const fn begin(&mut self) -> bool {
        if self.running {
            self.asked_since_read = true;
            return false;
        }
        self.running = true;
        true
    }

    /// 重試即將再讀一次：在這之前的要求由這次讀取回答。
    const fn before_read(&mut self) {
        self.asked_this_round |= self.asked_since_read;
        self.asked_since_read = false;
    }

    /// 一輪重試結束；期間又有要求、而且還沒有得到回答時回傳 `true`，再試一輪。
    const fn end_round(&mut self, succeeded: bool) -> bool {
        self.running = self.asked_since_read || (self.asked_this_round && !succeeded);
        self.asked_since_read = false;
        self.asked_this_round = false;
        self.running
    }
}

static STATE: Mutex<SyncState> = Mutex::new(SyncState {
    latest_switch: 0,
    confirming: false,
    report: None,
    recovery: Recovery {
        running: false,
        asked_since_read: false,
        asked_this_round: false,
    },
    recovered: None,
    last: None,
});

fn state() -> MutexGuard<'static, SyncState> {
    // 每次持有鎖都只改幾個欄位，中途不會留下不一致的內容
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 留下記號並一定叫醒宿主：確認期間宿主可能已被叫醒過、但把記號留著沒處理。
fn mark_changed_and_wake() {
    DEVICES_CHANGED.store(true, Ordering::Release);
    if let Some(wake) = WAKE_HOST.get() {
        wake();
    }
}

/// 取走「裝置改變過」的記號；切換還在確認時留著，等有結果再處理。
#[must_use]
pub fn take_audio_devices_changed() -> bool {
    DEVICES_CHANGED.load(Ordering::Acquire)
        && !state().confirming
        && DEVICES_CHANGED.swap(false, Ordering::AcqRel)
}

/// 請宿主下一輪重新讀一次清單：工作階段恢復，或卡片上的清單與其他讀數互相矛盾時使用，不必等下一則通知。
/// 還沒有卡片用過清單（[`super::watch_audio_devices`]）時不做事。
pub fn recheck_audio_devices() {
    if WAKE_HOST.get().is_some() {
        DEVICES_CHANGED.store(true, Ordering::Release);
    }
}

/// 最近一次可靠的清單；現在讀不到時，新的卡片先顯示它。
#[must_use]
pub fn last_output_devices() -> Option<Vec<AudioOutputDevice>> {
    state().last.clone()
}

/// 把暫時讀不到內容的裝置補上最後一次的樣子；回傳清單與它是否完整。
///
/// 從來沒讀到過的裝置補不了，等重試。
fn fill_unreadable(
    reading: OutputReading,
    last: Option<&[AudioOutputDevice]>,
) -> (Vec<AudioOutputDevice>, bool) {
    let OutputReading {
        mut devices,
        unreadable,
    } = reading;
    let complete = unreadable.is_empty();
    for (id, is_default) in unreadable {
        if let Some(known) = last.and_then(|last| last.iter().find(|d| d.id == id)) {
            devices.push(AudioOutputDevice {
                is_default,
                ..known.clone()
            });
        }
    }
    sort_outputs(&mut devices);
    (devices, complete)
}

/// 取走最近一次切換的結果。
#[must_use]
pub fn take_switch_report() -> Option<SwitchReport> {
    state().report.take()
}

/// 目前的輸出裝置；`None` 表示現在沒有可靠的清單，卡片應保留原來的內容。
///
/// 切換還在確認時不讀；讀不到、或只讀得到一部分裝置時在背景重試，讀到後以 [`take_audio_devices_changed`] 通知。
#[must_use]
pub fn current_output_devices() -> Option<Vec<AudioOutputDevice>> {
    let recovered = {
        let mut state = state();
        if state.confirming {
            return None;
        }
        state.recovered.take()
    };
    // 重試讀到清單之後沒有新的通知：直接使用，不在 UI 執行緒上再讀一次
    if let Some((generation, devices)) = recovered
        && generation == default_output_generation()
    {
        state().last = Some(devices.clone());
        return Some(devices);
    }
    let reading = read_outputs();
    let filled = {
        let mut state = state();
        let filled = reading
            .ok()
            .map(|reading| fill_unreadable(reading, state.last.as_deref()));
        if let Some((devices, _)) = &filled {
            state.last = Some(devices.clone());
        }
        filled
    };
    if !filled.as_ref().is_some_and(|(_, complete)| *complete) {
        start_recovery();
    }
    filled.map(|(devices, _)| devices)
}

/// 替小工具 `requester` 改用輸出裝置 `id`；結果以 [`take_switch_report`] 取得，宿主會被叫醒。
///
/// 立即讀不到新的預設裝置時，在背景短暫重複確認之後才算失敗。
pub fn request_output_switch(requester: &str, id: &str) {
    if registration_missing() {
        start_recovery();
    }
    let switch = state().begin_switch();
    let finish = move |requester: &str, switched: bool| {
        if state().finish_switch(switch, requester, switched) {
            mark_changed_and_wake();
        }
    };
    let switched = match switch_output(&mut SystemOutputs, id) {
        SwitchOutcome::Switched => true,
        SwitchOutcome::Failed => false,
        SwitchOutcome::Unconfirmed => {
            let (owner, target) = (requester.to_string(), id.to_string());
            let started = std::thread::Builder::new()
                .name("deskkit-audio-confirm".to_string())
                .spawn(move || {
                    let _com = WorkerApartment::enter();
                    let confirmed = confirm_switch(&mut SystemOutputs, &target, &mut |delay| {
                        std::thread::sleep(delay);
                        state().latest_switch == switch
                    });
                    // 主音量的取樣在確認期間可能又快取了舊裝置
                    DEFAULT_GENERATION.fetch_add(1, Ordering::AcqRel);
                    finish(&owner, confirmed);
                });
            if started.is_ok() {
                return;
            }
            false
        }
    };
    finish(requester, switched);
}

/// 在背景重試登記通知與讀取清單；已經在重試時不另開執行緒。
pub(super) fn start_recovery() {
    if !state().recovery.begin() {
        return;
    }
    let started = std::thread::Builder::new()
        .name("deskkit-audio-recover".to_string())
        .spawn(|| {
            let _com = WorkerApartment::enter();
            loop {
                let succeeded = recover(
                    &mut register_from_worker,
                    &mut || {
                        state().recovery.before_read();
                        // 先換代再讀：主音量重新取得裝置；讀取期間有新通知時，這份清單就不再採用
                        let generation = DEFAULT_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
                        let reading = read_outputs().ok()?;
                        let (devices, complete) = fill_unreadable(reading, state().last.as_deref());
                        Some(((generation, devices), complete))
                    },
                    &mut |list| {
                        state().recovered = Some(list);
                        mark_changed_and_wake();
                    },
                    &mut std::thread::sleep,
                );
                if !state().recovery.end_round(succeeded) {
                    return;
                }
            }
        });
    if started.is_err() {
        // 開不了執行緒：等下一次通知或讀取再試
        let mut state = state();
        state.recovery.before_read();
        let _ = state.recovery.end_round(true);
    }
}

#[cfg(test)]
mod tests;
