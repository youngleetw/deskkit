//! Windows Core Audio 多輸出裝置混音器（列舉全部啟用中音訊輸出端點、調整指定裝置音量與靜音、切換系統預設輸出裝置）。
//!
//! 100% 標準使用者免管理員權限，直接透過原生 `IMMDeviceEnumerator` + `IAudioEndpointVolume` 控制各別裝置音量，
//! 並透過標準使用者模式 `IPolicyConfig::SetDefaultEndpoint` 支援一鍵切換系統預設輸出裝置。
//!
//! 裝置插拔與預設裝置改變由 Windows 通知（[`watch_audio_devices`]），不輪詢。

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use windows::Win32::Foundation::{ERROR_NOT_FOUND, PROPERTYKEY};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole, IMMDevice, IMMDeviceEnumerator,
    IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator, eCommunications,
    eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{
    PropVariantToStringAlloc, PropVariantToUInt32,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoCreateInstance,
    CoDecrementMTAUsage, CoIncrementMTAUsage, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    STGM_READ,
};
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PWSTR, implement};

use crate::collectors::AudioControlCommand;

mod output_sync;
pub use output_sync::{
    OutputEndpoints, SwitchOutcome, SwitchReport, current_output_devices, last_output_devices,
    recheck_audio_devices, request_output_switch, resume_audio_devices, switch_output,
    take_audio_devices_changed, take_switch_report,
};

/// `PKEY_Device_FriendlyName` (`{A45C254E-DF1C-4EFD-8020-67D146A850E0}`, pid 14)。
static PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xA45C_254E_DF1C_4EFD_8020_67D1_46A8_50E0),
    pid: 14,
};

/// `PKEY_AudioEndpoint_FormFactor`（`{1DA5D803-D492-4EDD-8C23-E0C0FFEE7F0E}`, pid 0）。
static PKEY_FORM_FACTOR: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x1DA5_D803_D492_4EDD_8C23_E0C0_FFEE_7F0E),
    pid: 0,
};

/// Windows 回報的端點外型；只分辨卡片用得到的種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputKind {
    /// 其他或沒有回報
    #[default]
    Other,
    /// 耳機或頭戴式耳機麥克風
    Headphones,
    /// 經 HDMI 或 `DisplayPort` 的螢幕與電視
    Display,
}

impl OutputKind {
    /// 由 `EndpointFormFactor` 的數值判斷。
    const fn from_form_factor(value: u32) -> Self {
        match value {
            // Headphones、Headset
            3 | 5 => Self::Headphones,
            // DigitalAudioDisplayDevice
            9 => Self::Display,
            _ => Self::Other,
        }
    }

    /// 裝置清單中的寫法；沒有回報時為空。
    const fn wire(self) -> &'static str {
        match self {
            Self::Other => "",
            Self::Headphones => "|headphones",
            Self::Display => "|display",
        }
    }
}

/// 單一 Windows 音訊輸出裝置即時狀態快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioOutputDevice {
    /// Windows Core Audio Endpoint ID（例如 `{0.0.0.00000000}.{...}`）
    pub id: String,
    /// 人類可讀裝置友善名稱（例如 `Speakers (Realtek(R) Audio)`、`AirPods Pro`）
    pub name: String,
    /// 目前音量百分比 (`0..=100`)
    pub volume_pct: u8,
    /// 目前是否靜音
    pub muted: bool,
    /// 是否為目前系統預設多媒體輸出裝置
    pub is_default: bool,
    /// 裝置種類
    pub kind: OutputKind,
}

/// 讀不到輸出裝置（例如音訊服務正在重新啟動），與「沒有輸出裝置」不同。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputsUnavailable;

impl std::fmt::Display for OutputsUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("讀不到音訊輸出裝置")
    }
}

impl std::error::Error for OutputsUnavailable {}

/// 精簡清理 Windows 音訊裝置名稱（移除過長重複括號，同時保留型號辨識度）。
#[must_use]
pub fn clean_audio_device_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "音訊輸出裝置".to_string();
    }
    trimmed.to_string()
}

/// 將多裝置音訊清單編碼為單行設定值格式（供獨立小工具無需變更 WIT ABI 即時同步）。
#[must_use]
pub fn serialize_audio_devices_state(devices: &[AudioOutputDevice]) -> String {
    devices
        .iter()
        .map(|d| {
            let safe_name = d.name.replace(['|', ';', '\n', '\r'], " ");
            let safe_id = d.id.replace(['|', ';', '\n', '\r'], "");
            format!(
                "{safe_id}|{safe_name}|{}|{}|{}{}",
                d.volume_pct,
                u8::from(d.muted),
                u8::from(d.is_default),
                d.kind.wire()
            )
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// 讀到的輸出裝置，加上 Windows 列出但暫時讀不到內容的裝置。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct OutputReading {
    pub(crate) devices: Vec<AudioOutputDevice>,
    /// 仍在使用中、但讀不到音量的裝置：（代碼, 是否為預設裝置）
    pub(crate) unreadable: Vec<(String, bool)>,
}

/// 只依名稱排序：改用另一個裝置時只有勾號移動，各列的位置不變。
fn sort_outputs(devices: &mut [AudioOutputDevice]) {
    devices.sort_by(|a, b| (a.name.to_lowercase(), &a.id).cmp(&(b.name.to_lowercase(), &b.id)));
}

/// 列舉本機所有啟用中 (`DEVICE_STATE_ACTIVE`) 之音訊輸出端點與其即時音量／靜音狀態。
///
/// # Errors
/// 音訊服務沒有回應時回傳 [`OutputsUnavailable`]；沒有裝置則是空清單。
pub fn enumerate_audio_output_devices() -> Result<Vec<AudioOutputDevice>, OutputsUnavailable> {
    read_outputs().map(|reading| reading.devices)
}

/// 列舉輸出裝置，並分開記下暫時讀不到內容的裝置。
fn read_outputs() -> Result<OutputReading, OutputsUnavailable> {
    // SAFETY: 標準 Core Audio COM 唯讀枚舉；若執行緒已初始化其他公寓模式安全沿用。
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|_| OutputsUnavailable)?;

        let default_id = match enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .or_else(|_| enumerator.GetDefaultAudioEndpoint(eRender, eConsole))
        {
            Ok(dev) => read_device_id(&dev),
            Err(err) if err.code() == ERROR_NOT_FOUND.to_hresult() => None,
            Err(_) => return Err(OutputsUnavailable),
        };

        let count = enumerator
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .and_then(|collection| Ok((collection.GetCount()?, collection)));
        let (count, collection) = count.map_err(|_| OutputsUnavailable)?;

        if contradictory(count, default_id.is_some()) {
            return Err(OutputsUnavailable);
        }

        let mut out = Vec::with_capacity(usize::try_from(count).unwrap_or(0).min(32));
        let mut unreadable = Vec::new();
        for idx in 0..count.min(32) {
            let Ok(dev) = collection.Item(idx) else {
                continue;
            };
            if let Some(info) = read_audio_device_info(&dev, default_id.as_deref()) {
                out.push(info);
            } else if dev
                .GetState()
                .is_ok_and(|state| state == DEVICE_STATE_ACTIVE)
                && let Some(id) = read_device_id(&dev)
            {
                // 列舉之後才拔除的裝置不在此列：它真的不在了
                let is_default = default_id.as_deref() == Some(id.as_str());
                unreadable.push((id, is_default));
            }
        }

        if all_unreadable(count, out.len()) {
            return Err(OutputsUnavailable);
        }

        sort_outputs(&mut out);
        Ok(OutputReading {
            devices: out,
            unreadable,
        })
    }
}

/// 有預設輸出裝置、清單卻是空的：正在改變（例如遠端桌面剛連上），不是沒有裝置。
const fn contradictory(listed: u32, has_default: bool) -> bool {
    listed == 0 && has_default
}

/// Windows 列出了裝置但一個都讀不到：音訊服務沒有回應，不是沒有裝置。
const fn all_unreadable(listed: u32, readable: usize) -> bool {
    listed > 0 && readable == 0
}

/// 控制指定輸出裝置（若 `device_id` 為 `None` 或找不到則控制系統預設輸出裝置）的音量或靜音狀態。
#[must_use]
pub fn control_audio_device(
    device_id: Option<&str>,
    cmd: AudioControlCommand,
) -> Option<AudioOutputDevice> {
    // SAFETY: 標準 Core Audio COM 呼叫；對目標端點執行音量／靜音調整並回讀最新狀態。
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;

        let default_id = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .or_else(|_| enumerator.GetDefaultAudioEndpoint(eRender, eConsole))
            .ok()
            .and_then(|d| read_device_id(&d));

        let target_dev = device_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|id| {
                let wide = HSTRING::from(id);
                enumerator.GetDevice(&wide).ok()
            })
            .or_else(|| {
                enumerator
                    .GetDefaultAudioEndpoint(eRender, eMultimedia)
                    .ok()
            })
            .or_else(|| enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok())?;

        let endpoint: IAudioEndpointVolume = target_dev.Activate(CLSCTX_ALL, None).ok()?;
        // 讓音量通知分得出這是 DeskKit 自己的調整
        let context = &raw const crate::volume_watch::OWN_CHANGE;
        match cmd {
            AudioControlCommand::ToggleMute => {
                let current_muted = endpoint.GetMute().ok()?.as_bool();
                let _ = endpoint.SetMute(!current_muted, context);
            }
            AudioControlCommand::AdjustVolumePercent(delta) => {
                let current = endpoint.GetMasterVolumeLevelScalar().ok()?;
                let next = (current + f32::from(delta) / 100.0).clamp(0.0, 1.0);
                let _ = endpoint.SetMasterVolumeLevelScalar(next, context);
                if delta > 0 {
                    let _ = endpoint.SetMute(false, context);
                }
            }
            AudioControlCommand::SetVolumePercent(pct) => {
                let next = (f32::from(pct.min(100)) / 100.0).clamp(0.0, 1.0);
                let _ = endpoint.SetMasterVolumeLevelScalar(next, context);
                if pct > 0 {
                    let _ = endpoint.SetMute(false, context);
                }
            }
        }
        read_audio_device_info(&target_dev, default_id.as_deref())
    }
}

/// Windows 的實際裝置。
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemOutputs;

impl OutputEndpoints for SystemOutputs {
    fn devices(&mut self) -> Result<Vec<AudioOutputDevice>, OutputsUnavailable> {
        enumerate_audio_output_devices()
    }

    fn default_id(&mut self, role: ERole) -> Option<String> {
        // SAFETY: 標準 Core Audio COM 唯讀查詢；介面都在本函式內釋放。
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            read_device_id(&enumerator.GetDefaultAudioEndpoint(eRender, role).ok()?)
        }
    }

    fn set_default(&mut self, id: &str, role: ERole) -> bool {
        let accepted = set_default_endpoint(id, role);
        // 主音量的取樣快取在舊裝置上：下一次取樣就換到新的裝置
        DEFAULT_GENERATION.fetch_add(1, Ordering::AcqRel);
        accepted
    }
}

/// 預設輸出裝置改變過幾次；背景取樣據此放掉快取的舊裝置。
static DEFAULT_GENERATION: AtomicU64 = AtomicU64::new(0);
/// 裝置清單或預設裝置改變過，宿主還沒處理。
static DEVICES_CHANGED: AtomicBool = AtomicBool::new(false);
/// 叫醒宿主主迴圈的函式。
static WAKE_HOST: OnceLock<fn()> = OnceLock::new();

/// 目前的 [`DEFAULT_GENERATION`]。
pub(crate) fn default_output_generation() -> u64 {
    DEFAULT_GENERATION.load(Ordering::Acquire)
}

/// 留下記號並叫醒宿主；一次插拔會連續收到好幾則通知，宿主處理之前只叫醒一次。
fn note_devices_changed() {
    output_sync::allow_new_round();
    DEFAULT_GENERATION.fetch_add(1, Ordering::AcqRel);
    if !DEVICES_CHANGED.swap(true, Ordering::AcqRel)
        && let Some(wake) = WAKE_HOST.get()
    {
        wake();
    }
}

/// 已向 Windows 登記裝置通知（或正在登記）。
static WATCHING: AtomicBool = AtomicBool::new(false);

/// 裝置加入、移除、停用、改名或預設裝置改變時留下記號（[`take_audio_devices_changed`]）並呼叫 `wake`。
///
/// 第一次呼叫時向 Windows 登記一次，之後重複呼叫沒有作用；登記失敗時在背景重試幾次。
pub fn watch_audio_devices(wake: fn()) {
    let _ = WAKE_HOST.set(wake);
    if !register_once() {
        output_sync::start_recovery();
    }
}

/// 還沒有登記到裝置通知。
fn registration_missing() -> bool {
    !WATCHING.load(Ordering::Acquire)
}

/// 還沒登記時登記一次；回傳是否已登記。
fn register_once() -> bool {
    if WATCHING.swap(true, Ordering::AcqRel) {
        return true;
    }
    // SAFETY: 標準 Core Audio COM 登記。列舉器與回呼物件刻意留到程序結束、不取消登記：
    // 回呼只碰靜態的原子變數與一個不擷取狀態的函式，任何時候被呼叫都安全。
    let registered = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL).and_then(
            |enumerator| {
                let client: IMMNotificationClient = device_events::DeviceEvents.into();
                enumerator.RegisterEndpointNotificationCallback(&client)?;
                std::mem::forget((enumerator, client));
                Ok(())
            },
        )
    };
    if registered.is_err() {
        WATCHING.store(false, Ordering::Release);
    }
    registered.is_ok()
}

/// 在用完即結束的執行緒（見 [`WorkerApartment`]）上登記；回傳是否已登記。
fn register_from_worker() -> bool {
    if !registration_missing() {
        return true;
    }
    // SAFETY: 不傳入指標。登記的物件留到程序結束，它所在的多執行緒公寓也要在這個執行緒結束後繼續存在，
    // 因此成功時刻意不歸還這次使用；失敗時以下方的 `CoDecrementMTAUsage` 歸還。
    let Ok(usage) = (unsafe { CoIncrementMTAUsage() }) else {
        return false;
    };
    let registered = register_once();
    if !registered {
        // SAFETY: `usage` 來自上方成功的 `CoIncrementMTAUsage`，只歸還這一次。
        let _ = unsafe { CoDecrementMTAUsage(usage) };
    }
    registered
}

/// 背景執行緒上的多執行緒 COM 公寓，離開時歸還。
struct WorkerApartment(bool);

impl WorkerApartment {
    fn enter() -> Self {
        // SAFETY: 在剛建立、還沒有使用 COM 的執行緒上初始化；成功時由 `Drop` 在同一個執行緒歸還。
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for WorkerApartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: 對應 `enter` 中成功的初始化；此時這個執行緒上的 COM 介面都已釋放。
            unsafe { CoUninitialize() };
        }
    }
}

/// Windows 的裝置通知（在 Windows 自己的執行緒上呼叫，不得久留）。
// `#[implement]` 展開的程式碼會觸發下列檢查，只在這個小模組放寬。
#[allow(clippy::inline_always, clippy::ref_as_ptr)]
mod device_events {
    use super::{
        DEVICE_STATE, EDataFlow, ERole, IMMNotificationClient, IMMNotificationClient_Impl, PCWSTR,
        PKEY_DEVICE_FRIENDLY_NAME, PROPERTYKEY, eCommunications, eRender, implement,
        note_devices_changed,
    };

    #[implement(IMMNotificationClient)]
    pub(super) struct DeviceEvents;

    impl IMMNotificationClient_Impl for DeviceEvents_Impl {
        fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
            note_devices_changed();
            Ok(())
        }

        fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
            note_devices_changed();
            Ok(())
        }

        fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
            note_devices_changed();
            Ok(())
        }

        fn OnDefaultDeviceChanged(
            &self,
            flow: EDataFlow,
            role: ERole,
            _: &PCWSTR,
        ) -> windows::core::Result<()> {
            if flow == eRender && role != eCommunications {
                note_devices_changed();
            }
            Ok(())
        }

        fn OnPropertyValueChanged(
            &self,
            _: &PCWSTR,
            key: &PROPERTYKEY,
        ) -> windows::core::Result<()> {
            // 其他屬性常常改變，與卡片無關；只有改名才更新
            if *key == PKEY_DEVICE_FRIENDLY_NAME {
                note_devices_changed();
            }
            Ok(())
        }
    }
}

/// 透過 Windows 使用者模式 `IPolicyConfig::SetDefaultEndpoint` 設定一個角色的預設輸出裝置（免管理員權限）。
fn set_default_endpoint(device_id: &str, role: ERole) -> bool {
    // `CLSID_CPolicyConfigClient` = {870af99c-171d-4f9e-af0d-e63df40c2bc9}
    const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870A_F99C_171D_4F9E_AF0D_E63D_F40C_2BC9);
    // `IID_IPolicyConfig` = {f8679f50-850a-41cf-9c72-430f290290c8}
    const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xF867_9F50_850A_41CF_9C72_430F_2902_90C8);

    type SetDefaultEndpointFn = unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT;

    // SAFETY: 以 `IUnknown::query` 檢查並呼叫 `IPolicyConfig` 第 13 號槽位 (`SetDefaultEndpoint`)，
    // 若未來 Windows 版本不提供此介面則安全返回 `false` 不影響各別裝置音量調整。
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(unk) = CoCreateInstance::<_, IUnknown>(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL)
        else {
            return false;
        };
        let mut raw_policy: *mut c_void = std::ptr::null_mut();
        let iid_policy = IID_POLICY_CONFIG;
        if unk
            .query(&raw const iid_policy, &raw mut raw_policy)
            .is_err()
            || raw_policy.is_null()
        {
            return false;
        }
        let vtable = *(raw_policy.cast::<*const *const c_void>());
        if vtable.is_null() {
            let release_unk = IUnknown::from_raw(raw_policy);
            drop(release_unk);
            return false;
        }
        // IUnknown(0..3) + 10 IPolicyConfig methods -> slot 13 = SetDefaultEndpoint
        let set_default_ptr = *vtable.add(13);
        let set_default: SetDefaultEndpointFn = std::mem::transmute(set_default_ptr);
        let wide = HSTRING::from(device_id);
        let result = set_default(raw_policy, PCWSTR(wide.as_ptr()), role.0);
        let release_unk = IUnknown::from_raw(raw_policy);
        drop(release_unk);
        result.is_ok()
    }
}

unsafe fn read_device_id(dev: &IMMDevice) -> Option<String> {
    // SAFETY: `IMMDevice::GetId` 回傳由 COM 配置的 `PWSTR`，使用完畢後立即呼叫 `CoTaskMemFree`。
    unsafe {
        let pwstr: PWSTR = dev.GetId().ok()?;
        let id = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast::<c_void>()));
        id.filter(|s| !s.is_empty())
    }
}

unsafe fn read_device_friendly_name(dev: &IMMDevice) -> String {
    // SAFETY: 透過 `OpenPropertyStore(STGM_READ)` 唯讀查詢友善名稱並正確釋放 `PropVariant` 與字串緩衝。
    unsafe {
        let Ok(store) = dev.OpenPropertyStore(STGM_READ) else {
            return "音訊輸出裝置".to_string();
        };
        let Ok(prop) = store.GetValue(&raw const PKEY_DEVICE_FRIENDLY_NAME) else {
            return "音訊輸出裝置".to_string();
        };
        if let Ok(pwstr) = PropVariantToStringAlloc(&raw const prop) {
            let text = pwstr.to_string().unwrap_or_default();
            CoTaskMemFree(Some(pwstr.0.cast::<c_void>()));
            return clean_audio_device_name(&text);
        }
        "音訊輸出裝置".to_string()
    }
}

unsafe fn read_device_kind(dev: &IMMDevice) -> OutputKind {
    // SAFETY: 唯讀開啟屬性並讀取一個整數；沒有這個屬性時回傳錯誤，視為沒有回報。
    unsafe {
        dev.OpenPropertyStore(STGM_READ)
            .and_then(|store| store.GetValue(&raw const PKEY_FORM_FACTOR))
            .and_then(|value| PropVariantToUInt32(&raw const value))
            .map_or(OutputKind::Other, OutputKind::from_form_factor)
    }
}

unsafe fn read_audio_device_info(
    dev: &IMMDevice,
    default_id: Option<&str>,
) -> Option<AudioOutputDevice> {
    // SAFETY: `dev` 為有效 `IMMDevice`。
    unsafe {
        let id = read_device_id(dev)?;
        let name = read_device_friendly_name(dev);
        let endpoint: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None).ok()?;
        let scalar = endpoint.GetMasterVolumeLevelScalar().ok()?;
        let muted = endpoint.GetMute().ok()?.as_bool();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let volume_pct = (scalar.clamp(0.0, 1.0) * 100.0).round() as u8;
        let is_default = default_id.is_some_and(|def| def == id);
        Some(AudioOutputDevice {
            id,
            name,
            volume_pct,
            muted,
            is_default,
            kind: read_device_kind(dev),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一次插拔的多則通知只叫醒宿主一次，處理後才會再叫醒。
    #[test]
    fn a_burst_of_device_events_wakes_the_host_once() {
        static WAKES: AtomicU64 = AtomicU64::new(0);
        fn wake() {
            WAKES.fetch_add(1, Ordering::AcqRel);
        }
        let _ = WAKE_HOST.set(wake);
        let before = default_output_generation();
        for _ in 0..5 {
            note_devices_changed();
        }
        assert_eq!(WAKES.load(Ordering::Acquire), 1);
        assert!(default_output_generation() >= before + 5);
        assert!(take_audio_devices_changed());
        assert!(!take_audio_devices_changed());
        note_devices_changed();
        assert_eq!(WAKES.load(Ordering::Acquire), 2);
        assert!(take_audio_devices_changed());
    }

    /// 「一個都讀不到」是錯誤，「沒有裝置」與「部分讀不到」不是。
    #[test]
    fn unreadable_devices_are_not_an_empty_list() {
        assert!(all_unreadable(2, 0));
        assert!(!all_unreadable(0, 0));
        assert!(!all_unreadable(2, 1));
        assert!(contradictory(0, true), "有預設裝置卻列不出來：稍後再讀");
        assert!(!contradictory(0, false), "真的沒有裝置");
        assert!(!contradictory(1, true));
    }

    #[test]
    fn only_the_reported_form_factor_decides_the_kind() {
        for (value, kind) in [
            (0, OutputKind::Other),
            (1, OutputKind::Other),
            (3, OutputKind::Headphones),
            (5, OutputKind::Headphones),
            (8, OutputKind::Other),
            (9, OutputKind::Display),
            (10, OutputKind::Other),
        ] {
            assert_eq!(OutputKind::from_form_factor(value), kind, "{value}");
        }
    }

    #[test]
    fn serializes_audio_devices_state_safely() {
        let list = vec![
            AudioOutputDevice {
                id: "dev-1".to_string(),
                name: "Speakers (Realtek)".to_string(),
                volume_pct: 72,
                muted: false,
                is_default: true,
                kind: OutputKind::Display,
            },
            AudioOutputDevice {
                id: "dev-2".to_string(),
                name: "AirPods|Pro;BT".to_string(),
                volume_pct: 40,
                muted: true,
                is_default: false,
                kind: OutputKind::Other,
            },
        ];
        let encoded = serialize_audio_devices_state(&list);
        assert_eq!(
            encoded,
            "dev-1|Speakers (Realtek)|72|0|1|display;dev-2|AirPods Pro BT|40|1|0"
        );
    }
}
