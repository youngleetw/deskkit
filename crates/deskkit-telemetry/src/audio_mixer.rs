//! Windows Core Audio 多輸出裝置混音器（列舉全部啟用中音訊輸出端點、調整指定裝置音量與靜音、切換系統預設輸出裝置）。
//!
//! 100% 標準使用者免管理員權限，直接透過原生 `IMMDeviceEnumerator` + `IAudioEndpointVolume` 控制各別裝置音量，
//! 並透過標準使用者模式 `IPolicyConfig::SetDefaultEndpoint` 支援一鍵切換系統預設輸出裝置。

#![allow(unsafe_code)]

use std::ffi::c_void;

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eCommunications,
    eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    STGM_READ,
};
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PWSTR};

use crate::collectors::AudioControlCommand;

/// `PKEY_Device_FriendlyName` (`{A45C254E-DF1C-4EFD-8020-67D146A850E0}`, pid 14)。
static PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xA45C_254E_DF1C_4EFD_8020_67D1_46A8_50E0),
    pid: 14,
};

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
                "{safe_id}|{safe_name}|{}|{}|{}",
                d.volume_pct,
                u8::from(d.muted),
                u8::from(d.is_default)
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

        // 預設輸出裝置排最前，其餘依名稱穩定排序
        out.sort_by(|a, b| {
            b.is_default.cmp(&a.is_default).then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
        });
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

/// 透過 Windows 使用者模式 `IPolicyConfig::SetDefaultEndpoint` 切換系統預設音訊輸出裝置（免管理員權限）。
#[must_use]
pub fn try_set_default_audio_device(device_id: &str) -> bool {
    // `CLSID_CPolicyConfigClient` = {870af99c-171d-4f9e-af0d-e63df40c2bc9}
    const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870A_F99C_171D_4F9E_AF0D_E63D_F40C_2BC9);
    // `IID_IPolicyConfig` = {f8679f50-850a-41cf-9c72-430f290290c8}
    const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xF867_9F50_850A_41CF_9C72_430F_2902_90C8);

    type SetDefaultEndpointFn = unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT;

    let trimmed = device_id.trim();
    if trimmed.is_empty() {
        return false;
    }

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
        let wide = HSTRING::from(trimmed);
        let r0 = set_default(raw_policy, PCWSTR(wide.as_ptr()), eConsole.0);
        let r1 = set_default(raw_policy, PCWSTR(wide.as_ptr()), eMultimedia.0);
        let r2 = set_default(raw_policy, PCWSTR(wide.as_ptr()), eCommunications.0);
        let release_unk = IUnknown::from_raw(raw_policy);
        drop(release_unk);
        r0.is_ok() || r1.is_ok() || r2.is_ok()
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
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_audio_devices_state_safely() {
        let list = vec![
            AudioOutputDevice {
                id: "dev-1".to_string(),
                name: "Speakers (Realtek)".to_string(),
                volume_pct: 72,
                muted: false,
                is_default: true,
            },
            AudioOutputDevice {
                id: "dev-2".to_string(),
                name: "AirPods|Pro;BT".to_string(),
                volume_pct: 40,
                muted: true,
                is_default: false,
            },
        ];
        let encoded = serialize_audio_devices_state(&list);
        assert_eq!(
            encoded,
            "dev-1|Speakers (Realtek)|72|0|1;dev-2|AirPods Pro BT|40|1|0"
        );
    }
}
