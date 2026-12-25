//! 「快速控制」小工具的系統介面：Wi-Fi 與藍牙無線電、HDR、內建螢幕亮度與深色模式。
//!
//! 只用微軟公開的介面：
//! - 無線電：`Windows.Devices.Radios`（讀取、切換與狀態改變通知）
//! - HDR：`DisplayConfigGetDeviceInfo`／`DisplayConfigSetDeviceInfo`（Windows 11 24H2 的 HDR 封包；較舊的
//!   版本只讀得到「進階色彩」，分不出是不是 HDR，因此不切換）
//! - 亮度：WMI `WmiMonitorBrightness`／`WmiMonitorBrightnessMethods`（只有筆電與平板的內建螢幕）
//! - 深色模式：只讀取。Windows 沒有公開的切換介面，由呼叫端開啟「設定」
//!
//! 全部可能等上數十毫秒，只能在背景執行緒呼叫；真正的切換只在使用者按下時由宿主下達。
//! 測試使用替身，不呼叫會改變系統狀態的函式。

#![allow(unsafe_code)] // 顯示器、WMI 與 Shell 的 FFI 邊界；每個 unsafe 區塊都附 // SAFETY: 說明

use std::sync::Arc;

use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState};
use windows::Foundation::TypedEventHandler;
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_PATH_INFO, DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_FLAG_RETURN_WBEM_COMPLETE, WbemLocator,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{BSTR, HSTRING, PCWSTR, w};

/// 可以直接切換的項目。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwitchKind {
    /// Wi-Fi 無線電
    Wifi,
    /// 藍牙無線電
    Bluetooth,
    /// 所有支援 HDR 的螢幕
    Hdr,
}

/// 一個開關現在的狀態。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SwitchState {
    /// 開啟
    On,
    /// 關閉
    Off,
    /// 有這個功能，但這裡不能切換（被系統或管理員關閉，或 Windows 版本太舊）
    Locked,
    /// 這台電腦沒有這個功能
    #[default]
    Missing,
}

/// 一次讀取的結果。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Readings {
    /// Wi-Fi
    pub wifi: SwitchState,
    /// 藍牙
    pub bluetooth: SwitchState,
    /// HDR
    pub hdr: SwitchState,
    /// 應用程式使用深色模式
    pub dark: bool,
    /// 內建螢幕亮度（0–100）；沒有內建螢幕時為 `None`
    pub brightness: Option<u8>,
    /// 主螢幕的寬、高與更新率
    pub screen: Option<(u32, u32, u32)>,
}

/// 讀取與切換；正式版為 [`SystemControls`]，測試用替身。
pub trait ControlBackend {
    /// 讀取全部狀態。
    fn read(&mut self) -> Readings;
    /// 切換一項；`false` 表示系統拒絕。
    fn switch(&mut self, kind: SwitchKind, on: bool) -> bool;
    /// 設定內建螢幕亮度（0–100）。
    fn set_brightness(&mut self, percent: u8) -> bool;
}

/// 可以替使用者開啟的 Windows「設定」頁。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    /// 個人化 → 色彩
    Colors,
    /// 系統 → 顯示器
    Display,
    /// 網路和網際網路 → Wi-Fi
    Wifi,
    /// 藍牙與裝置
    Bluetooth,
    /// 系統 → 音效
    Sound,
}

/// 開啟 Windows「設定」的固定頁面（`ms-settings:` 是微軟公開的連結格式）。
#[must_use]
pub fn open_settings_page(page: SettingsPage) -> bool {
    let uri = match page {
        SettingsPage::Colors => w!("ms-settings:colors"),
        SettingsPage::Display => w!("ms-settings:display"),
        SettingsPage::Wifi => w!("ms-settings:network-wifi"),
        SettingsPage::Bluetooth => w!("ms-settings:bluetooth"),
        SettingsPage::Sound => w!("ms-settings:sound"),
    };
    // SAFETY: 以固定的系統設定 URI 呼叫 `ShellExecuteW`；字串為編譯期常數，以 NUL 結尾。
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            uri,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (res.0 as usize) > 32
}

/// 狀態改變時呼叫的函式（由系統的執行緒呼叫，只能送出通知）。
pub type OnChange = Arc<dyn Fn() + Send + Sync>;

/// 這台電腦的實際狀態。必須在同一個背景執行緒上建立、使用與丟棄。
pub struct SystemControls {
    radios: Vec<(Radio, i64)>,
    wmi: Option<IWbemServices>,
    on_change: OnChange,
    /// 必須最後釋放：上面的物件都屬於這個環境
    _apartment: Apartment,
}

struct Apartment(bool);

impl Apartment {
    fn enter() -> Self {
        // SAFETY: 只影響目前執行緒；成功時由 `Drop` 對應還原。
        Self(unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: 與 `enter` 中成功的初始化成對，在同一個執行緒上。
            unsafe { RoUninitialize() };
        }
    }
}

impl SystemControls {
    /// 連上系統介面；`on_change` 在無線電被別處切換時呼叫。
    #[must_use]
    pub fn new(on_change: OnChange) -> Self {
        let apartment = Apartment::enter();
        Self {
            radios: Vec::new(),
            wmi: connect_wmi().ok(),
            on_change,
            _apartment: apartment,
        }
    }

    /// 重新列出無線電：外接的網路卡或藍牙接收器可能剛插上或拔掉。
    fn list_radios(&mut self) {
        self.release_radios();
        let Ok(found) = Radio::GetRadiosAsync().and_then(|op| op.get()) else {
            return;
        };
        for radio in found {
            let notify = Arc::clone(&self.on_change);
            let handler = TypedEventHandler::new(move |_, _| {
                notify();
                Ok(())
            });
            if let Ok(token) = radio.StateChanged(&handler) {
                self.radios.push((radio, token));
            }
        }
    }

    fn release_radios(&mut self) {
        for (radio, token) in self.radios.drain(..) {
            let _ = radio.RemoveStateChanged(token);
        }
    }

    fn radio_state(&self, kind: RadioKind) -> SwitchState {
        let states = self
            .radios
            .iter()
            .filter(|(radio, _)| radio.Kind().is_ok_and(|k| k == kind))
            .filter_map(|(radio, _)| radio.State().ok());
        states.fold(SwitchState::Missing, |all, state| {
            match (all, state) {
                (SwitchState::On, _) | (_, RadioState::On) => SwitchState::On,
                (SwitchState::Off, _) | (_, RadioState::Off) => SwitchState::Off,
                // 硬體開關或管理員關閉
                _ => SwitchState::Locked,
            }
        })
    }

    fn switch_radio(&self, kind: RadioKind, on: bool) -> bool {
        let allowed = Radio::RequestAccessAsync()
            .and_then(|op| op.get())
            .is_ok_and(|status| status == RadioAccessStatus::Allowed);
        if !allowed {
            return false;
        }
        let target = if on { RadioState::On } else { RadioState::Off };
        let mut done = false;
        for (radio, _) in &self.radios {
            if radio.Kind().is_ok_and(|k| k == kind) {
                done |= radio
                    .SetStateAsync(target)
                    .and_then(|op| op.get())
                    .is_ok_and(|status| status == RadioAccessStatus::Allowed);
            }
        }
        done
    }
}

impl Drop for SystemControls {
    fn drop(&mut self) {
        self.release_radios();
    }
}

impl ControlBackend for SystemControls {
    fn read(&mut self) -> Readings {
        self.list_radios();
        Readings {
            wifi: self.radio_state(RadioKind::WiFi),
            bluetooth: self.radio_state(RadioKind::Bluetooth),
            hdr: hdr_state(),
            dark: !crate::is_system_light_theme(),
            brightness: self.wmi.as_ref().and_then(read_brightness),
            screen: screen_mode(),
        }
    }

    fn switch(&mut self, kind: SwitchKind, on: bool) -> bool {
        match kind {
            SwitchKind::Wifi => self.switch_radio(RadioKind::WiFi, on),
            SwitchKind::Bluetooth => self.switch_radio(RadioKind::Bluetooth, on),
            SwitchKind::Hdr => switch_hdr(on),
        }
    }

    fn set_brightness(&mut self, percent: u8) -> bool {
        self.wmi
            .as_ref()
            .is_some_and(|wmi| write_brightness(wmi, percent.min(100)).is_ok())
    }
}

// ---- HDR ----

/// `DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO_2`（wingdi.h，Windows 11 24H2）。
const GET_COLOR_INFO_2: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_TYPE(15);
/// `DISPLAYCONFIG_DEVICE_INFO_SET_HDR_STATE`（wingdi.h，Windows 11 24H2）。
const SET_HDR_STATE: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_TYPE(16);
/// `highDynamicRangeSupported` 與 `highDynamicRangeUserEnabled` 的位元。
const HDR_SUPPORTED: u32 = 1 << 4;
const HDR_ENABLED: u32 = 1 << 5;

/// `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2`。
#[repr(C)]
struct ColorInfo2 {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    value: u32,
    color_encoding: i32,
    bits_per_channel: u32,
    active_mode: i32,
}

/// `DISPLAYCONFIG_SET_HDR_STATE`。
#[repr(C)]
struct HdrRequest {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    value: u32,
}

/// 封包的標頭；`T` 是整個封包。
fn header_of<T>(
    kind: DISPLAYCONFIG_DEVICE_INFO_TYPE,
    path: &DISPLAYCONFIG_PATH_INFO,
) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: kind,
        size: u32::try_from(std::mem::size_of::<T>()).unwrap_or(0),
        adapterId: path.targetInfo.adapterId,
        id: path.targetInfo.id,
    }
}

/// 使用中的螢幕。
fn active_paths() -> Vec<DISPLAYCONFIG_PATH_INFO> {
    let (mut paths, mut modes) = (0u32, 0u32);
    // SAFETY: 兩個輸出指標皆為有效的區域變數。
    let sized = unsafe {
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &raw mut paths, &raw mut modes)
    };
    if sized != ERROR_SUCCESS {
        return Vec::new();
    }
    let mut path_list = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
    let mut mode_list = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
    // SAFETY: 兩個陣列的長度與傳入的數量相同；函式只寫入這個範圍並回報實際數量。
    let read = unsafe {
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &raw mut paths,
            path_list.as_mut_ptr(),
            &raw mut modes,
            mode_list.as_mut_ptr(),
            None,
        )
    };
    if read != ERROR_SUCCESS {
        return Vec::new();
    }
    path_list.truncate(paths as usize);
    path_list
}

/// 一個螢幕的色彩旗標；較舊的 Windows 不認得這個封包時為 `None`。
fn color_flags(path: &DISPLAYCONFIG_PATH_INFO) -> Option<u32> {
    let mut info = ColorInfo2 {
        header: header_of::<ColorInfo2>(GET_COLOR_INFO_2, path),
        value: 0,
        color_encoding: 0,
        bits_per_channel: 0,
        active_mode: 0,
    };
    // SAFETY: `info` 為 `repr(C)`、標頭在開頭且 `size` 是整個結構的大小；只寫入這個範圍。
    let status = unsafe { DisplayConfigGetDeviceInfo((&raw mut info).cast()) };
    (status == 0).then_some(info.value)
}

fn hdr_state() -> SwitchState {
    hdr_from(active_paths().iter().map(color_flags))
}

/// 由各螢幕的旗標決定整體狀態；任何一個開著就算開啟。
fn hdr_from(flags: impl Iterator<Item = Option<u32>>) -> SwitchState {
    flags.fold(SwitchState::Missing, |all, flags| match (all, flags) {
        (SwitchState::On, _) => SwitchState::On,
        (_, Some(f)) if f & HDR_SUPPORTED != 0 && f & HDR_ENABLED != 0 => SwitchState::On,
        (_, Some(f)) if f & HDR_SUPPORTED != 0 => SwitchState::Off,
        // 較舊的 Windows：不知道，請使用者到「設定」切換
        (SwitchState::Missing, None) => SwitchState::Locked,
        _ => all,
    })
}

fn switch_hdr(on: bool) -> bool {
    let mut done = false;
    for path in active_paths() {
        if color_flags(&path).is_none_or(|f| f & HDR_SUPPORTED == 0) {
            continue;
        }
        let request = HdrRequest {
            header: header_of::<HdrRequest>(SET_HDR_STATE, &path),
            value: u32::from(on),
        };
        // SAFETY: `request` 為 `repr(C)`、標頭在開頭且 `size` 是整個結構的大小；函式只讀取。
        done |= unsafe { DisplayConfigSetDeviceInfo((&raw const request).cast()) } == 0;
    }
    done
}

/// 主螢幕目前的解析度與更新率。
fn screen_mode() -> Option<(u32, u32, u32)> {
    let mut mode = DEVMODEW {
        dmSize: u16::try_from(std::mem::size_of::<DEVMODEW>()).ok()?,
        ..Default::default()
    };
    // SAFETY: `dmSize` 已設定；空的裝置名稱代表主螢幕，函式只寫入 `mode`。
    let read =
        unsafe { EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &raw mut mode) };
    (read.as_bool() && mode.dmPelsWidth > 0).then_some((
        mode.dmPelsWidth,
        mode.dmPelsHeight,
        mode.dmDisplayFrequency,
    ))
}

// ---- 亮度（WMI） ----

/// `RPC_C_AUTHN_WINNT` 與 `RPC_C_AUTHZ_NONE`（rpcdce.h）。
const AUTHN_WINNT: u32 = 10;
const AUTHZ_NONE: u32 = 0;
/// 查詢最多等多久 (ms)。
const WMI_WAIT_MS: i32 = 2_000;

fn connect_wmi() -> windows::core::Result<IWbemServices> {
    let none = BSTR::new();
    // SAFETY: 目前執行緒已進入 COM 環境；字串存活至呼叫結束，回傳的介面由參考計數管理。
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let services = locator.ConnectServer(
            &BSTR::from(r"ROOT\WMI"),
            &none,
            &none,
            &none,
            0,
            &none,
            None,
        )?;
        CoSetProxyBlanket(
            &services,
            AUTHN_WINNT,
            AUTHZ_NONE,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
        Ok(services)
    }
}

/// 查詢的第一筆結果。
fn first_row(wmi: &IWbemServices, query: &str) -> Option<IWbemClassObject> {
    // SAFETY: `wmi` 為有效的介面；`rows` 與 `count` 存活至呼叫結束，最多寫入一筆。
    unsafe {
        let found = wmi
            .ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from(query),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )
            .ok()?;
        let mut rows = [None];
        let mut count = 0;
        found
            .Next(WMI_WAIT_MS, &mut rows, &raw mut count)
            .ok()
            .ok()?;
        rows.into_iter().next().flatten()
    }
}

fn property(row: &IWbemClassObject, name: &str) -> Option<VARIANT> {
    let mut value = VARIANT::default();
    // SAFETY: 屬性名稱以 NUL 結尾並存活至呼叫結束；`value` 由 `Drop` 清除。
    unsafe { row.Get(&HSTRING::from(name), 0, &raw mut value, None, None) }.ok()?;
    Some(value)
}

fn read_brightness(wmi: &IWbemServices) -> Option<u8> {
    let row = first_row(
        wmi,
        "SELECT CurrentBrightness FROM WmiMonitorBrightness WHERE Active = TRUE",
    )?;
    let value = property(&row, "CurrentBrightness")?;
    // `uint8` 在 WMI 以 VT_UI1 傳回，轉成整數再讀
    let percent = i32::try_from(&value).ok()?;
    u8::try_from(percent.clamp(0, 100)).ok()
}

fn write_brightness(wmi: &IWbemServices, percent: u8) -> windows::core::Result<()> {
    const CLASS: &str = "WmiMonitorBrightnessMethods";
    const METHOD: &str = "WmiSetBrightness";
    let missing = || windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL);
    let row = first_row(
        wmi,
        "SELECT __PATH FROM WmiMonitorBrightnessMethods WHERE Active = TRUE",
    )
    .ok_or_else(missing)?;
    let path = property(&row, "__PATH")
        .and_then(|v| BSTR::try_from(&v).ok())
        .ok_or_else(missing)?;
    // SAFETY: 介面皆有效；輸出指標指向存活的區域變數，參數物件由參考計數管理。
    unsafe {
        let mut class = None;
        wmi.GetObject(
            &BSTR::from(CLASS),
            WBEM_FLAG_RETURN_WBEM_COMPLETE,
            None,
            Some(&raw mut class),
            None,
        )?;
        let mut signature = None;
        class.ok_or_else(missing)?.GetMethod(
            &HSTRING::from(METHOD),
            0,
            &raw mut signature,
            std::ptr::null_mut(),
        )?;
        let input = signature.ok_or_else(missing)?.SpawnInstance(0)?;
        input.Put(w!("Timeout"), 0, &VARIANT::from(0i32), 0)?;
        input.Put(w!("Brightness"), 0, &VARIANT::from(percent), 0)?;
        wmi.ExecMethod(
            &path,
            &BSTR::from(METHOD),
            WBEM_FLAG_RETURN_WBEM_COMPLETE,
            None,
            &input,
            None,
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_is_only_offered_when_windows_can_tell() {
        let supported = Some(HDR_SUPPORTED);
        let enabled = Some(HDR_SUPPORTED | HDR_ENABLED);
        let sdr = Some(1 << 6);
        let of = |flags: &[Option<u32>]| hdr_from(flags.iter().copied());
        assert_eq!(of(&[]), SwitchState::Missing);
        assert_eq!(of(&[sdr]), SwitchState::Missing);
        assert_eq!(of(&[None]), SwitchState::Locked);
        assert_eq!(of(&[supported, sdr]), SwitchState::Off);
        assert_eq!(of(&[sdr, enabled, supported]), SwitchState::On);
        // 不支援 HDR 的螢幕留著「已開啟」的旗標時不算
        assert_eq!(of(&[Some(HDR_ENABLED)]), SwitchState::Missing);
    }

    #[test]
    fn packets_match_the_sizes_in_the_windows_sdk() {
        assert_eq!(std::mem::size_of::<DISPLAYCONFIG_DEVICE_INFO_HEADER>(), 20);
        assert_eq!(std::mem::size_of::<ColorInfo2>(), 36);
        assert_eq!(std::mem::size_of::<HdrRequest>(), 24);
    }
}
