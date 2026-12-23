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

use windows::Win32::Foundation::PROPERTYKEY;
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
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    STGM_READ,
};
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PWSTR, implement};

use crate::collectors::AudioControlCommand;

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

/// 列舉本機所有啟用中 (`DEVICE_STATE_ACTIVE`) 之音訊輸出端點與其即時音量／靜音狀態。
#[must_use]
pub fn enumerate_audio_output_devices() -> Vec<AudioOutputDevice> {
    // SAFETY: 標準 Core Audio COM 唯讀枚舉；若執行緒已初始化其他公寓模式安全沿用。
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return Vec::new();
        };

        let default_id = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .or_else(|_| enumerator.GetDefaultAudioEndpoint(eRender, eConsole))
            .ok()
            .and_then(|dev| read_device_id(&dev));

        let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
            return Vec::new();
        };
        let Ok(count) = collection.GetCount() else {
            return Vec::new();
        };

        let mut out = Vec::with_capacity(usize::try_from(count).unwrap_or(0).min(32));
        for idx in 0..count.min(32) {
            let Ok(dev) = collection.Item(idx) else {
                continue;
            };
            if let Some(info) = read_audio_device_info(&dev, default_id.as_deref()) {
                out.push(info);
            }
        }

        // 只依名稱排序：改用另一個裝置時只有勾號移動，各列的位置不變
        out.sort_by(|a, b| (a.name.to_lowercase(), &a.id).cmp(&(b.name.to_lowercase(), &b.id)));
        out
    }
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
        match cmd {
            AudioControlCommand::ToggleMute => {
                let current_muted = endpoint.GetMute().ok()?.as_bool();
                let _ = endpoint.SetMute(!current_muted, std::ptr::null());
            }
            AudioControlCommand::AdjustVolumePercent(delta) => {
                let current = endpoint.GetMasterVolumeLevelScalar().ok()?;
                let next = (current + f32::from(delta) / 100.0).clamp(0.0, 1.0);
                let _ = endpoint.SetMasterVolumeLevelScalar(next, std::ptr::null());
                if delta > 0 {
                    let _ = endpoint.SetMute(false, std::ptr::null());
                }
            }
            AudioControlCommand::SetVolumePercent(pct) => {
                let next = (f32::from(pct.min(100)) / 100.0).clamp(0.0, 1.0);
                let _ = endpoint.SetMasterVolumeLevelScalar(next, std::ptr::null());
                if pct > 0 {
                    let _ = endpoint.SetMute(false, std::ptr::null());
                }
            }
        }
        read_audio_device_info(&target_dev, default_id.as_deref())
    }
}

/// 切換輸出裝置時一起改變的角色：一般音效與多媒體。
///
/// Windows 把「通訊」的預設裝置當成另一個設定（音效設定的「設為預設通訊裝置」），從音量快顯選擇
/// 輸出裝置不應該連通話用的耳機也換掉，因此不動 `eCommunications`。
const SWITCH_ROLES: [ERole; 2] = [eConsole, eMultimedia];

/// 列舉與切換輸出裝置；測試以假的實作取代，不碰真實裝置。
pub trait OutputEndpoints {
    /// 目前啟用中的輸出裝置。
    fn devices(&mut self) -> Vec<AudioOutputDevice>;
    /// 把 `id` 設為 `role` 的預設裝置；回傳 Windows 是否接受。
    fn set_default(&mut self, id: &str, role: ERole) -> bool;
}

/// Windows 的實際裝置。
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemOutputs;

impl OutputEndpoints for SystemOutputs {
    fn devices(&mut self) -> Vec<AudioOutputDevice> {
        enumerate_audio_output_devices()
    }

    fn set_default(&mut self, id: &str, role: ERole) -> bool {
        let accepted = set_default_endpoint(id, role);
        // 主音量的取樣快取在舊裝置上：下一次取樣就換到新的裝置
        DEFAULT_GENERATION.fetch_add(1, Ordering::AcqRel);
        accepted
    }
}

/// 改用輸出裝置 `id`；回傳（切換後重新列舉的裝置, 是否成功）。
///
/// 只接受目前清單裡有的代碼。Windows 接受請求後還要讀回來確認預設裝置真的換了才算成功。
pub fn switch_output(
    outputs: &mut dyn OutputEndpoints,
    id: &str,
) -> (Vec<AudioOutputDevice>, bool) {
    let before = outputs.devices();
    match before.iter().find(|d| d.id == id) {
        None => return (before, false),
        Some(device) if device.is_default => return (before, true),
        Some(_) => {}
    }
    let mut accepted = true;
    for role in SWITCH_ROLES {
        accepted &= outputs.set_default(id, role);
    }
    let after = outputs.devices();
    let switched = accepted && after.iter().any(|d| d.is_default && d.id == id);
    (after, switched)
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

/// 取走「裝置改變過」的記號。
#[must_use]
pub fn take_audio_devices_changed() -> bool {
    DEVICES_CHANGED.swap(false, Ordering::AcqRel)
}

/// 留下記號並叫醒宿主；一次插拔會連續收到好幾則通知，宿主處理之前只叫醒一次。
fn note_devices_changed() {
    DEFAULT_GENERATION.fetch_add(1, Ordering::AcqRel);
    if !DEVICES_CHANGED.swap(true, Ordering::AcqRel)
        && let Some(wake) = WAKE_HOST.get()
    {
        wake();
    }
}

/// 裝置加入、移除、停用、改名或預設裝置改變時留下記號（[`take_audio_devices_changed`]）並呼叫 `wake`。
///
/// 第一次呼叫時向 Windows 登記一次，之後重複呼叫沒有作用；登記失敗時下次再試。
pub fn watch_audio_devices(wake: fn()) {
    static WATCHING: AtomicBool = AtomicBool::new(false);
    let _ = WAKE_HOST.set(wake);
    if WATCHING.swap(true, Ordering::AcqRel) {
        return;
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

    /// 假的裝置：記下每一次切換，不碰 Windows。
    struct Fake {
        devices: Vec<AudioOutputDevice>,
        /// 接受切換的角色
        accepts: Vec<ERole>,
        /// 接受之後預設裝置是否真的改變
        applies: bool,
        calls: Vec<(String, ERole)>,
    }

    impl OutputEndpoints for Fake {
        fn devices(&mut self) -> Vec<AudioOutputDevice> {
            self.devices.clone()
        }

        fn set_default(&mut self, id: &str, role: ERole) -> bool {
            self.calls.push((id.to_string(), role));
            let accepted = self.accepts.contains(&role);
            if accepted && self.applies && role == eMultimedia {
                for d in &mut self.devices {
                    d.is_default = d.id == id;
                }
            }
            accepted
        }
    }

    const SPEAKER: &str = "{0.0.0.00000000}.{11111111-2222-3333-4444-555555555555}";
    const HEADSET: &str = "{0.0.0.00000000}.{66666666-7777-8888-9999-000000000000}";

    fn fake() -> Fake {
        let device = |id: &str, is_default| AudioOutputDevice {
            id: id.to_string(),
            name: id.to_string(),
            volume_pct: 50,
            muted: false,
            is_default,
            kind: OutputKind::Other,
        };
        Fake {
            devices: vec![device(SPEAKER, true), device(HEADSET, false)],
            accepts: vec![eConsole, eMultimedia],
            applies: true,
            calls: Vec::new(),
        }
    }

    fn default_id(devices: &[AudioOutputDevice]) -> Option<&str> {
        devices.iter().find(|d| d.is_default).map(|d| d.id.as_str())
    }

    #[test]
    fn switching_sets_console_and_multimedia_but_not_communications() {
        let mut outputs = fake();
        let (devices, switched) = switch_output(&mut outputs, HEADSET);
        assert!(switched);
        assert_eq!(default_id(&devices), Some(HEADSET));
        assert_eq!(
            outputs.calls,
            [
                (HEADSET.to_string(), eConsole),
                (HEADSET.to_string(), eMultimedia)
            ]
        );
        // 已經在使用：不必再請 Windows 切換
        let (_, switched) = switch_output(&mut outputs, HEADSET);
        assert!(switched);
        assert_eq!(outputs.calls.len(), 2);
    }

    /// 只有目前清單裡完全相同的代碼會交給 Windows。
    #[test]
    fn only_ids_from_the_current_list_reach_windows() {
        for id in [
            "",
            " ",
            "{0.0.0.00000000}",
            "{0.0.0.00000000}.{66666666-7777-8888-9999-000000000000} ",
            "{0.0.1.00000000}.{66666666-7777-8888-9999-000000000000}",
            "../../etc",
        ] {
            let mut outputs = fake();
            let (devices, switched) = switch_output(&mut outputs, id);
            assert!(!switched, "{id:?}");
            assert_eq!(default_id(&devices), Some(SPEAKER));
            assert_eq!(outputs.calls, []);
        }
    }

    #[test]
    fn a_refused_or_ignored_switch_is_reported_as_failed() {
        for (accepts, applies) in [
            (vec![], true),
            (vec![eConsole], true),
            (vec![eMultimedia], true),
            (vec![eConsole, eMultimedia], false),
        ] {
            let mut outputs = Fake {
                accepts,
                applies,
                ..fake()
            };
            assert!(!switch_output(&mut outputs, HEADSET).1);
        }
    }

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
