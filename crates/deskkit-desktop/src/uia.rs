//! Windows UI Automation 無障礙提供者（`WM_GETOBJECT` → `IRawElementProviderSimple`，對應 `P1-06`、`SC-36`、`R-23`）。
//!
//! 讓 Windows 朗讀程式（Narrator）與 NVDA 能正確讀取 Direct2D 自繪桌面小工具之名稱、識別碼與即時摘要內容，
//! 並自動從 WIT 0.2 `FlatUiNode::accessible_label` 組合可朗讀文字。
//!
//! ## 節點樹
//! - 卡片本身是根節點（Pane，名稱為小工具名稱與摘要），**不可**取得鍵盤焦點：小工具視窗維持
//!   `WS_EX_NOACTIVATE`，不搶前景、不出現在 Alt+Tab。
//! - 卡片上每個可點擊的按鈕（與滑鼠 `hit_test_action` 相同的範圍）是一個子節點：Button + Invoke。
//!   名稱優先採用小工具在 `accessible-label` 提供的文字，其次是按鈕文字，最後是動作識別碼。
//!
//! ## 執行緒模型
//! 與管理中心相同：`ProviderOptions_ServerSideProvider`，提供者只持有 [`WidgetA11yRef`]（`Arc<Mutex<…>>`）
//! 快照；`Invoke()` 只以 `PostMessageW` 通知 UI 執行緒，UI 執行緒把它換成「在按鈕中心點擊一下」，
//! 之後走與滑鼠點擊完全相同的路徑（`hit_test_action` → `on_action`，算是使用者手勢）。

#![allow(unsafe_code)]

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use deskkit_common::{FlatNodeKind, FlatUiNode};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Accessibility::{
    IRawElementProviderSimple, NotificationKind_ActionCompleted,
    NotificationProcessing_ImportantMostRecent, StructureChangeType_ChildrenInvalidated,
    UiaClientsAreListening, UiaDisconnectProvider, UiaRaiseNotificationEvent,
    UiaRaiseStructureChangedEvent, UiaReturnRawElementProvider, UiaRootObjectId,
};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, WM_APP};
use windows::core::BSTR;

/// UI Automation `Invoke()` 通知 UI 執行緒的訊息（`wParam` = 按鈕索引，`lParam` = 按鈕清單世代）。
pub const WM_APP_WIDGET_INVOKE: u32 = WM_APP + 0x0152;

/// 卡片上一個可點擊的按鈕（座標為卡片 DIP，與 `hit_test_action` 相同的座標系）。
#[derive(Debug, Clone, PartialEq)]
pub struct AccessibleButton {
    /// 動作識別碼
    pub action_id: String,
    /// 螢幕閱讀器朗讀的名稱
    pub name: String,
    /// 左上角 X（DIP）
    pub x: f32,
    /// 左上角 Y（DIP）
    pub y: f32,
    /// 寬（DIP）
    pub width: f32,
    /// 高（DIP）
    pub height: f32,
}

impl AccessibleButton {
    /// 按鈕中心點（DIP）：輔助技術「按下」按鈕時，以這個位置模擬一次點擊。
    #[must_use]
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width * 0.5, self.y + self.height * 0.5)
    }
}

/// 常見圖示的通用名稱（小工具沒有提供 `accessible-label`、按鈕又只有圖示時的退路）。
fn icon_fallback_name(icon: &str) -> Option<&'static str> {
    // 後綴只決定外觀；更新按鈕的狀態要念出來
    let (icon, style) = icon.rsplit_once(':').unwrap_or((icon, ""));
    Some(match icon {
        "refresh" if style == "busy" => deskkit_common::refresh::LABEL_BUSY,
        "refresh" if matches!(style, "quiet" | "done") => deskkit_common::refresh::LABEL,
        "refresh" | "sync" => "重新整理",
        "plus" | "add" => "新增",
        "check" => "已完成",
        "circle" => "未完成",
        "play" => "播放",
        "pause" => "暫停",
        "next" => "下一個",
        "prev" | "previous" => "上一個",
        "stop" => "停止",
        "lock" => "鎖定",
        "copy" => "複製",
        "chevron_right" => "下一步",
        "chevron_left" => "上一步",
        "vol_up" => "提高音量",
        "vol_down" => "降低音量",
        "settings" | "gear" => "設定",
        "close" => "關閉",
        _ => return None,
    })
}

/// 按鈕的朗讀名稱：小工具提供的 `accessible-label` → 按鈕文字 → 常見圖示的通用名稱 → 動作識別碼。
#[must_use]
pub fn accessible_button_name(
    action_id: &str,
    label: &str,
    icon: Option<&str>,
    nodes: &[FlatUiNode],
) -> String {
    let declared = nodes.iter().find_map(|n| match &n.kind {
        FlatNodeKind::Button { action_id: id, .. } | FlatNodeKind::Slider { action_id: id, .. }
            if id == action_id =>
        {
            n.accessible_label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        }
        _ => None,
    });
    declared
        .or_else(|| Some(label.trim()).filter(|s| !s.is_empty()))
        .or_else(|| icon.and_then(icon_fallback_name))
        .unwrap_or(action_id)
        .to_string()
}

/// 提供者與 UI 執行緒共用的狀態。
#[derive(Debug)]
pub struct WidgetA11y {
    hwnd: isize,
    widget_id: String,
    name: String,
    buttons: Vec<AccessibleButton>,
    generation: u32,
    alive: bool,
    scale: f32,
    outset_px: i32,
    /// 即時區域（桌面輕量提示）：根節點回報 `LiveSetting = Polite`，內容改變時由 [`announce`] 朗讀
    live: bool,
}

/// 共用狀態的參考。
pub type WidgetA11yRef = Arc<Mutex<WidgetA11y>>;

fn lock(shared: &WidgetA11yRef) -> MutexGuard<'_, WidgetA11y> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 建立視窗的共用狀態。
#[must_use]
pub fn new_shared(hwnd: HWND) -> WidgetA11yRef {
    Arc::new(Mutex::new(WidgetA11y {
        hwnd: hwnd.0 as isize,
        widget_id: String::new(),
        name: String::new(),
        buttons: Vec::new(),
        generation: 0,
        alive: true,
        scale: 1.0,
        outset_px: 0,
        live: false,
    }))
}

/// 更新名稱與識別碼。
pub fn set_info(shared: &WidgetA11yRef, widget_id: &str, name: &str) {
    let mut s = lock(shared);
    if s.widget_id != widget_id {
        widget_id.clone_into(&mut s.widget_id);
    }
    if s.name != name {
        name.clone_into(&mut s.name);
    }
}

/// 標記為即時區域（桌面輕量提示，`FP-91`）：根節點回報 `LiveSetting = Polite`。
pub fn set_live(shared: &WidgetA11yRef, live: bool) {
    lock(shared).live = live;
}

/// 更新 DPI 縮放與投影外擴邊（DIP → 螢幕座標換算用）。
pub fn set_geometry(shared: &WidgetA11yRef, scale: f32, outset_px: i32) {
    let mut s = lock(shared);
    s.scale = scale.max(0.1);
    s.outset_px = outset_px;
}

/// 更新按鈕清單；按鈕組成（動作或名稱）改變時回傳 `true`（需要通知結構變更）。
pub fn set_buttons(shared: &WidgetA11yRef, buttons: Vec<AccessibleButton>) -> bool {
    let mut s = lock(shared);
    if s.buttons == buttons {
        return false;
    }
    let structural = s.buttons.len() != buttons.len()
        || s.buttons
            .iter()
            .zip(&buttons)
            .any(|(a, b)| a.action_id != b.action_id || a.name != b.name);
    if structural {
        s.generation = s.generation.wrapping_add(1);
    }
    s.buttons = buttons;
    structural
}

/// 清空名稱與按鈕並讓世代前進（桌面輕量提示收起或換成下一則時）：之前的提供者與尚未處理的
/// `Invoke()` 一律失效，不會按到下一則提示的「復原」。回傳是否原本有按鈕（需要通知結構變更）。
pub fn reset(shared: &WidgetA11yRef) -> bool {
    let mut s = lock(shared);
    s.name.clear();
    s.generation = s.generation.wrapping_add(1);
    let had = !s.buttons.is_empty();
    s.buttons.clear();
    had
}

/// `Invoke()` 訊息 → 要模擬點擊的位置（DIP）；按鈕清單已改變（世代不符）時不做任何事。
#[must_use]
pub fn invoke_target(shared: &WidgetA11yRef, wparam: WPARAM, lparam: LPARAM) -> Option<(f32, f32)> {
    let s = lock(shared);
    let generation = u32::try_from(lparam.0).ok()?;
    if !s.alive || generation != s.generation {
        return None;
    }
    s.buttons.get(wparam.0).map(AccessibleButton::center)
}

/// 32 位元 FNV-1a（RuntimeId 的穩定雜湊）。
fn stable_hash(key: &str) -> i32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in key.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    i32::from_ne_bytes(h.to_ne_bytes())
}

/// 卡片 DIP 範圍 → 螢幕實體像素 `(left, top, width, height)`。
fn to_screen(s: &WidgetA11y, b: &AccessibleButton) -> Option<(f64, f64, f64, f64)> {
    let mut wr = RECT::default();
    // SAFETY: `GetWindowRect` 可由任何執行緒呼叫；視窗不存在時回傳錯誤。
    unsafe { GetWindowRect(HWND(s.hwnd as *mut _), &raw mut wr) }.ok()?;
    let scale = f64::from(s.scale);
    let o = f64::from(s.outset_px);
    Some((
        f64::from(wr.left) + o + f64::from(b.x) * scale,
        f64::from(wr.top) + o + f64::from(b.y) * scale,
        f64::from(b.width) * scale,
        f64::from(b.height) * scale,
    ))
}

#[allow(
    missing_docs,
    non_snake_case,
    non_upper_case_globals,
    clippy::inline_always,
    clippy::ref_as_ptr
)]
mod provider_impl {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::System::Com::SAFEARRAY;
    use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
    use windows::Win32::System::Variant::{VARIANT, VT_I4};
    use windows::Win32::UI::Accessibility::{
        IInvokeProvider, IInvokeProvider_Impl, IRawElementProviderFragment,
        IRawElementProviderFragment_Impl, IRawElementProviderFragmentRoot,
        IRawElementProviderFragmentRoot_Impl, IRawElementProviderSimple,
        IRawElementProviderSimple_Impl, NavigateDirection, NavigateDirection_FirstChild,
        NavigateDirection_LastChild, NavigateDirection_NextSibling, NavigateDirection_Parent,
        NavigateDirection_PreviousSibling, Polite, ProviderOptions,
        ProviderOptions_ServerSideProvider, UIA_AutomationIdPropertyId, UIA_ButtonControlTypeId,
        UIA_ControlTypePropertyId, UIA_E_ELEMENTNOTAVAILABLE, UIA_FrameworkIdPropertyId,
        UIA_InvokePatternId, UIA_IsContentElementPropertyId, UIA_IsControlElementPropertyId,
        UIA_IsEnabledPropertyId, UIA_IsKeyboardFocusablePropertyId, UIA_LiveSettingPropertyId,
        UIA_NamePropertyId, UIA_PATTERN_ID, UIA_PROPERTY_ID, UIA_PaneControlTypeId,
        UiaAppendRuntimeId, UiaHostProviderFromHwnd, UiaRect,
    };
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
    use windows::core::{BSTR, Error, HRESULT, IUnknown, IUnknownImpl, Result, implement};

    use super::{WM_APP_WIDGET_INVOKE, WidgetA11y, WidgetA11yRef, lock, stable_hash, to_screen};

    fn not_available() -> Error {
        #[allow(clippy::cast_possible_wrap)]
        Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
    }

    fn null_result<T>() -> Result<T> {
        Err(Error::empty())
    }

    fn bstr(s: &str) -> VARIANT {
        VARIANT::from(BSTR::from(s))
    }

    /// 卡片（根節點）。
    #[implement(
        IRawElementProviderSimple,
        IRawElementProviderFragment,
        IRawElementProviderFragmentRoot
    )]
    pub struct WidgetUiaProvider {
        pub shared: WidgetA11yRef,
    }

    /// 卡片上的一個按鈕。
    #[implement(
        IRawElementProviderSimple,
        IRawElementProviderFragment,
        IInvokeProvider
    )]
    pub struct WidgetButtonProvider {
        shared: WidgetA11yRef,
        index: usize,
        generation: u32,
    }

    fn button(shared: &WidgetA11yRef, index: usize) -> IRawElementProviderFragment {
        let generation = lock(shared).generation;
        WidgetButtonProvider {
            shared: shared.clone(),
            index,
            generation,
        }
        .into()
    }

    impl WidgetButtonProvider_Impl {
        fn with_button<R>(
            &self,
            f: impl FnOnce(&WidgetA11y, &super::AccessibleButton) -> Result<R>,
        ) -> Result<R> {
            let s = lock(&self.shared);
            if !s.alive || s.generation != self.generation {
                return Err(not_available());
            }
            let b = s.buttons.get(self.index).ok_or_else(not_available)?;
            f(&s, b)
        }
    }

    impl IRawElementProviderSimple_Impl for WidgetButtonProvider_Impl {
        fn ProviderOptions(&self) -> Result<ProviderOptions> {
            Ok(ProviderOptions_ServerSideProvider)
        }

        fn GetPatternProvider(&self, pattern_id: UIA_PATTERN_ID) -> Result<IUnknown> {
            if pattern_id == UIA_InvokePatternId {
                self.with_button(|_, _| Ok(()))?;
                return Ok(self.to_interface::<IInvokeProvider>().into());
            }
            null_result()
        }

        fn GetPropertyValue(&self, property_id: UIA_PROPERTY_ID) -> Result<VARIANT> {
            self.with_button(|s, b| {
                Ok(match property_id {
                    UIA_ControlTypePropertyId => VARIANT::from(UIA_ButtonControlTypeId.0),
                    UIA_NamePropertyId => bstr(&b.name),
                    UIA_AutomationIdPropertyId => bstr(&format!("{}:{}", s.widget_id, b.action_id)),
                    UIA_FrameworkIdPropertyId => bstr("DeskKit"),
                    UIA_IsEnabledPropertyId
                    | UIA_IsContentElementPropertyId
                    | UIA_IsControlElementPropertyId => VARIANT::from(true),
                    // 小工具視窗不搶鍵盤焦點（WS_EX_NOACTIVATE），按鈕只能以 Invoke 操作
                    UIA_IsKeyboardFocusablePropertyId => VARIANT::from(false),
                    _ => VARIANT::default(),
                })
            })
        }

        fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
            null_result()
        }
    }

    impl IRawElementProviderFragment_Impl for WidgetButtonProvider_Impl {
        fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
            let count = self.with_button(|s, _| Ok(s.buttons.len()))?;
            let target = match direction {
                NavigateDirection_Parent => {
                    return Ok(WidgetUiaProvider {
                        shared: self.shared.clone(),
                    }
                    .into());
                }
                NavigateDirection_NextSibling => Some(self.index + 1).filter(|&i| i < count),
                NavigateDirection_PreviousSibling => self.index.checked_sub(1),
                _ => None,
            };
            target
                .map(|i| button(&self.shared, i))
                .map_or_else(null_result, Ok)
        }

        fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
            let key = self.with_button(|_, b| Ok(format!("{}#{}", b.action_id, self.index)))?;
            let ids = [
                i32::try_from(UiaAppendRuntimeId).unwrap_or(3),
                stable_hash(&key),
            ];
            // SAFETY: 建立 VT_I4 一維陣列並逐一寫入；回傳的陣列由 UI Automation 釋放。
            unsafe {
                let psa = SafeArrayCreateVector(VT_I4, 0, 2);
                if psa.is_null() {
                    return Err(Error::from_hresult(
                        windows::Win32::Foundation::E_OUTOFMEMORY,
                    ));
                }
                for (i, id) in ids.iter().enumerate() {
                    let idx = i32::try_from(i).unwrap_or(0);
                    SafeArrayPutElement(psa, &raw const idx, std::ptr::from_ref(id).cast())?;
                }
                Ok(psa)
            }
        }

        fn BoundingRectangle(&self) -> Result<UiaRect> {
            self.with_button(|s, b| {
                Ok(
                    to_screen(s, b).map_or_else(UiaRect::default, |(left, top, width, height)| {
                        UiaRect {
                            left,
                            top,
                            width,
                            height,
                        }
                    }),
                )
            })
        }

        fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
            Ok(std::ptr::null_mut())
        }

        fn SetFocus(&self) -> Result<()> {
            Ok(())
        }

        fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
            Ok(WidgetUiaProvider {
                shared: self.shared.clone(),
            }
            .into())
        }
    }

    impl IInvokeProvider_Impl for WidgetButtonProvider_Impl {
        fn Invoke(&self) -> Result<()> {
            let hwnd = self.with_button(|s, _| Ok(s.hwnd))?;
            // SAFETY: `PostMessageW` 可由任何執行緒呼叫；UI 執行緒收到後再次驗證世代與索引。
            unsafe {
                PostMessageW(
                    Some(HWND(hwnd as *mut _)),
                    WM_APP_WIDGET_INVOKE,
                    WPARAM(self.index),
                    LPARAM(isize::try_from(self.generation).unwrap_or(-1)),
                )
            }
        }
    }

    impl IRawElementProviderSimple_Impl for WidgetUiaProvider_Impl {
        fn ProviderOptions(&self) -> Result<ProviderOptions> {
            Ok(ProviderOptions_ServerSideProvider)
        }

        fn GetPatternProvider(&self, _pattern_id: UIA_PATTERN_ID) -> Result<IUnknown> {
            // 卡片本身沒有 Control Pattern：回傳 S_OK + 空指標（Error::empty() 即 S_OK）
            null_result()
        }

        fn GetPropertyValue(&self, property_id: UIA_PROPERTY_ID) -> Result<VARIANT> {
            let s = lock(&self.shared);
            let name = if s.name.trim().is_empty() {
                "DeskKit Widget"
            } else {
                s.name.as_str()
            };
            let id = if s.widget_id.trim().is_empty() {
                "deskkit.widget"
            } else {
                s.widget_id.as_str()
            };
            Ok(match property_id {
                UIA_ControlTypePropertyId => VARIANT::from(UIA_PaneControlTypeId.0),
                UIA_NamePropertyId => bstr(name),
                UIA_AutomationIdPropertyId => bstr(id),
                UIA_FrameworkIdPropertyId => bstr("DeskKit"),
                UIA_IsContentElementPropertyId | UIA_IsControlElementPropertyId => {
                    VARIANT::from(true)
                }
                UIA_IsKeyboardFocusablePropertyId => VARIANT::from(false),
                UIA_LiveSettingPropertyId if s.live => VARIANT::from(Polite.0),
                _ => VARIANT::default(),
            })
        }

        fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
            let hwnd = {
                let s = lock(&self.shared);
                if !s.alive {
                    return Err(not_available());
                }
                s.hwnd
            };
            // SAFETY: `hwnd` 為存活中的小工具視窗（銷毀前 `alive` 已設為 false）。
            unsafe { UiaHostProviderFromHwnd(HWND(hwnd as *mut _)) }
        }
    }

    impl IRawElementProviderFragment_Impl for WidgetUiaProvider_Impl {
        fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
            let count = {
                let s = lock(&self.shared);
                if !s.alive {
                    return Err(not_available());
                }
                s.buttons.len()
            };
            let target = match direction {
                NavigateDirection_FirstChild => (count > 0).then_some(0),
                NavigateDirection_LastChild => count.checked_sub(1),
                _ => None,
            };
            target
                .map(|i| button(&self.shared, i))
                .map_or_else(null_result, Ok)
        }

        fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
            // 由視窗提供
            Ok(std::ptr::null_mut())
        }

        fn BoundingRectangle(&self) -> Result<UiaRect> {
            // 由視窗提供
            Ok(UiaRect::default())
        }

        fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
            Ok(std::ptr::null_mut())
        }

        fn SetFocus(&self) -> Result<()> {
            // 小工具視窗不取得鍵盤焦點
            Ok(())
        }

        fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
            Ok(self.to_interface::<IRawElementProviderFragmentRoot>())
        }
    }

    impl IRawElementProviderFragmentRoot_Impl for WidgetUiaProvider_Impl {
        fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
            let hit = {
                let s = lock(&self.shared);
                if !s.alive {
                    return Err(not_available());
                }
                s.buttons.iter().rposition(|b| {
                    to_screen(&s, b)
                        .is_some_and(|(l, t, w, h)| x >= l && x <= l + w && y >= t && y <= t + h)
                })
            };
            hit.map(|i| button(&self.shared, i))
                .map_or_else(null_result, Ok)
        }

        fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
            null_result()
        }
    }
}

pub use provider_impl::WidgetUiaProvider;

/// 處理小工具視窗 `WM_GETOBJECT` 訊息：若請求者為 UI Automation Root (`UiaRootObjectId`)，
/// 回傳卡片的提供者（第一次查詢時建立並保存在 `root`，視窗銷毀時以 [`disconnect`] 中斷）。
#[must_use]
pub fn handle_wm_getobject(
    hwnd: HWND,
    wparam: WPARAM,
    lparam: LPARAM,
    shared: &WidgetA11yRef,
    root: &mut Option<IRawElementProviderSimple>,
) -> Option<LRESULT> {
    #[allow(clippy::cast_possible_truncation)]
    let obj_id = lparam.0 as i32;
    if obj_id != UiaRootObjectId {
        return None;
    }
    let provider = root.get_or_insert_with(|| {
        WidgetUiaProvider {
            shared: shared.clone(),
        }
        .into()
    });
    // SAFETY: `hwnd` 與 COM `provider` 均有效，`UiaReturnRawElementProvider` 依 UIA 規格接管回傳生命週期。
    let res = unsafe { UiaReturnRawElementProvider(hwnd, wparam, lparam, &*provider) };
    Some(res)
}

/// 按鈕組成改變後通知已連線的輔助技術重新讀取子節點。
pub fn notify_buttons_changed(root: Option<&IRawElementProviderSimple>) {
    let Some(root) = root else {
        return;
    };
    // SAFETY: 純查詢與事件通知；呼叫時未持有共用狀態的鎖。
    unsafe {
        if UiaClientsAreListening().as_bool() {
            let _ = UiaRaiseStructureChangedEvent(
                root,
                StructureChangeType_ChildrenInvalidated,
                std::ptr::null_mut(),
                0,
            );
        }
    }
}

/// 朗讀即時區域的新內容（桌面輕量提示顯示時，`FP-91`）：以 `UiaRaiseNotificationEvent` 讓朗讀程式
/// 立即唸出 `text`（取代尚未唸完的上一則）。只送這一個事件：再送 `LiveRegionChanged` 會讓朗讀程式
/// 唸兩次。沒有輔助技術在聽時不做事；根提供者還沒建立時在這裡建立（與 [`handle_wm_getobject`] 共用）。
pub fn announce(shared: &WidgetA11yRef, root: &mut Option<IRawElementProviderSimple>, text: &str) {
    // SAFETY: 純查詢。
    if !unsafe { UiaClientsAreListening() }.as_bool() {
        return;
    }
    let provider = root.get_or_insert_with(|| {
        WidgetUiaProvider {
            shared: shared.clone(),
        }
        .into()
    });
    // SAFETY: 提供者有效；BSTR 在呼叫期間存活；呼叫時未持有共用狀態的鎖。
    unsafe {
        let _ = UiaRaiseNotificationEvent(
            &*provider,
            NotificationKind_ActionCompleted,
            NotificationProcessing_ImportantMostRecent,
            &BSTR::from(text),
            &BSTR::from("DeskKit.Toast"),
        );
    }
}

/// 視窗銷毀前呼叫：之後所有提供者呼叫都回傳「元素已不存在」，並通知 UI Automation 釋放參考。
pub fn disconnect(hwnd: HWND, shared: &WidgetA11yRef, root: Option<IRawElementProviderSimple>) {
    lock(shared).alive = false;
    let Some(root) = root else {
        return;
    };
    // SAFETY: `hwnd` 仍有效（尚未 DestroyWindow）；傳入空提供者表示釋放此視窗的所有參考。
    unsafe {
        let _ = UiaReturnRawElementProvider(
            hwnd,
            WPARAM(0),
            LPARAM(0),
            None::<&IRawElementProviderSimple>,
        );
        let _ = UiaDisconnectProvider(&root);
    }
}

/// 將行內圖示標記（例如 `"[cloud_sun] 多雲時晴"`、`"[mouse] MX Master 3S"`）整理為螢幕閱讀器友善的繁中文字，
/// 避免朗讀程式唸出 `[cloud]` 等內部代碼。
#[must_use]
pub fn sanitize_accessible_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw.trim();
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(']') else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let tag = after_open[..close].trim();
        let spoken = match tag {
            "sun" => "晴天",
            "cloud" => "多雲",
            "cloud_sun" => "晴時多雲",
            "rain" => "降雨",
            "storm" => "雷雨",
            "snow" => "降雪",
            "wind" => "微風",
            "bolt" => "充電中",
            "battery" => "電量",
            "mouse" => "滑鼠",
            "keyboard" => "鍵盤",
            "headset" => "耳機",
            "gamepad" => "控制器",
            "laptop" => "筆電",
            "wifi" => "Wi-Fi",
            "ethernet" => "乙太網路",
            "down" => "下載",
            "up" => "上傳",
            "check" => "已完成",
            "circle" => "未完成",
            "speaker" => "音量",
            "speaker_mute" => "靜音",
            "music" => "音樂",
            // 版面裝飾／純排版語意標記與未知代碼直接濾除
            _ => "",
        };
        let tail = after_open[close + 1..].trim_start();
        // 若後方文字已包含該語意（例如 "[cloud_sun] 多雲時晴"）就不重複唸兩次
        if !spoken.is_empty() && !tail.contains(spoken) {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            out.push_str(spoken);
            if !tail.is_empty() {
                out.push(' ');
            }
        }
        rest = tail;
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 自 WIT 0.2 扁平 UI 節點清單組合螢幕閱讀器友善之單行無障礙摘要（去重、清理圖示代碼並限制長度）。
#[must_use]
pub fn build_accessible_summary(widget_display_name: &str, nodes: &[FlatUiNode]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let trimmed_title = widget_display_name.trim();
    if !trimmed_title.is_empty() {
        parts.push(trimmed_title.to_string());
    }

    for node in nodes {
        // 按鈕與滑桿的標籤是元素自己的名稱，不重複放進卡片摘要
        if matches!(
            node.kind,
            FlatNodeKind::Button { .. } | FlatNodeKind::Slider { .. }
        ) {
            continue;
        }
        let Some(ref raw) = node.accessible_label else {
            continue;
        };
        let label = sanitize_accessible_label(raw);
        if label.is_empty() || label == "歷史走勢圖" {
            continue;
        }
        if !parts.contains(&label) {
            parts.push(label);
            if parts.len() >= 8 {
                break;
            }
        }
    }

    if parts.is_empty() {
        "DeskKit Widget".to_string()
    } else {
        parts.join("，")
    }
}

#[cfg(test)]
mod tests {
    use deskkit_common::UiNode;

    use super::*;

    #[test]
    fn builds_concise_screen_reader_summary_from_flat_ui_nodes() {
        let tree = UiNode::VStack {
            gap: 8.0,
            padding: 12.0,
            children: vec![
                UiNode::text("系統監控", 14.0, false),
                UiNode::RingGauge {
                    label: "CPU".to_string(),
                    ratio: 0.42,
                    value_text: "42%".to_string(),
                    color: deskkit_common::SemanticColor::Accent,
                },
                UiNode::Sparkline {
                    points: vec![10.0, 20.0],
                    secondary: None,
                    auto_scale: false,
                    color: deskkit_common::SemanticColor::Accent,
                },
            ],
        };
        let flat = tree.to_flat_nodes();
        let summary = build_accessible_summary("系統使用量", &flat);
        assert!(summary.contains("系統使用量"));
        assert!(summary.contains("CPU: 42%"));
        assert!(!summary.contains("歷史走勢圖"));
    }

    fn button_node(action_id: &str, label: &str, accessible: Option<&str>) -> FlatUiNode {
        let mut flat = UiNode::Button {
            action_id: action_id.to_string(),
            label: label.to_string(),
            icon: None,
        }
        .to_flat_nodes();
        let mut node = flat.remove(0);
        node.accessible_label = accessible.map(str::to_string);
        node
    }

    #[test]
    fn button_names_prefer_the_declared_label_then_text_then_action_id() {
        let nodes = vec![
            button_node("play", "", Some("播放")),
            button_node("next", "下一首", None),
            button_node("blank", "  ", Some("  ")),
        ];
        assert_eq!(accessible_button_name("play", "", None, &nodes), "播放");
        assert_eq!(
            accessible_button_name("next", "下一首", None, &nodes),
            "下一首"
        );
        assert_eq!(accessible_button_name("blank", "", None, &nodes), "blank");
        assert_eq!(
            accessible_button_name("missing", "重試", None, &nodes),
            "重試"
        );
        // 只有圖示、沒有標籤：用圖示的通用名稱；不認得的圖示才退回動作識別碼
        assert_eq!(
            accessible_button_name("sync_weather", "", Some("refresh"), &nodes),
            "重新整理"
        );
        for (icon, name) in [
            ("refresh:plain", "重新整理"),
            ("refresh:quiet", "立即更新"),
            ("refresh:busy", "更新中"),
            ("refresh:done", "立即更新"),
            ("play:primary", "播放"),
        ] {
            assert_eq!(accessible_button_name("x", "", Some(icon), &nodes), name);
        }
        assert_eq!(
            accessible_button_name("odd", "", Some("sparkles"), &nodes),
            "odd"
        );
    }

    fn b(action_id: &str, name: &str, x: f32) -> AccessibleButton {
        AccessibleButton {
            action_id: action_id.to_string(),
            name: name.to_string(),
            x,
            y: 10.0,
            width: 40.0,
            height: 30.0,
        }
    }

    #[test]
    fn invoke_targets_the_button_centre_of_the_current_generation_only() {
        let shared = new_shared(HWND(std::ptr::null_mut()));
        assert!(set_buttons(
            &shared,
            vec![b("play", "播放", 0.0), b("next", "下一首", 50.0)]
        ));
        let generation = lock(&shared).generation;
        let lp = LPARAM(isize::try_from(generation).unwrap_or(0));
        assert_eq!(invoke_target(&shared, WPARAM(1), lp), Some((70.0, 25.0)));
        assert_eq!(invoke_target(&shared, WPARAM(2), lp), None);
        // 只移動位置：世代不變，舊的提供者仍然有效
        assert!(!set_buttons(
            &shared,
            vec![b("play", "播放", 2.0), b("next", "下一首", 52.0)]
        ));
        assert_eq!(invoke_target(&shared, WPARAM(0), lp), Some((22.0, 25.0)));
        // 按鈕組成改變：舊世代的 Invoke 被忽略（避免按到另一個按鈕）
        assert!(set_buttons(&shared, vec![b("pause", "暫停", 0.0)]));
        assert_eq!(invoke_target(&shared, WPARAM(0), lp), None);
        lock(&shared).alive = false;
        let current = LPARAM(isize::try_from(lock(&shared).generation).unwrap_or(0));
        assert_eq!(invoke_target(&shared, WPARAM(0), current), None);
    }

    #[test]
    fn a_reset_invalidates_invokes_meant_for_the_previous_toast() {
        let shared = new_shared(HWND(std::ptr::null_mut()));
        set_info(&shared, "deskkit.toast", "已疊成堆疊");
        assert!(set_buttons(&shared, vec![b("undo", "復原", 0.0)]));
        let old = LPARAM(isize::try_from(lock(&shared).generation).unwrap_or(0));
        assert!(invoke_target(&shared, WPARAM(0), old).is_some());
        // 提示收起：名稱與按鈕清空，舊的 Invoke 失效
        assert!(reset(&shared));
        assert_eq!(lock(&shared).name, "");
        assert_eq!(invoke_target(&shared, WPARAM(0), old), None);
        // 下一則提示有同樣的「復原」：舊世代的 Invoke 仍然無效
        set_buttons(&shared, vec![b("undo", "復原", 0.0)]);
        assert_eq!(invoke_target(&shared, WPARAM(0), old), None);
        let now = LPARAM(isize::try_from(lock(&shared).generation).unwrap_or(0));
        assert!(invoke_target(&shared, WPARAM(0), now).is_some());
        // 沒有按鈕時重設：不需要通知
        assert!(reset(&shared));
        assert!(!reset(&shared));
    }

    #[test]
    fn summary_leaves_button_labels_to_the_buttons() {
        let mut nodes = vec![button_node("play", "", Some("播放"))];
        let mut title = UiNode::text("晴天", 12.0, false).to_flat_nodes();
        if let Some(first) = title.first_mut() {
            first.accessible_label = Some("曲目：晴天".to_string());
        }
        nodes.extend(title);
        let summary = build_accessible_summary("媒體", &nodes);
        assert!(summary.contains("曲目：晴天"));
        assert!(!summary.contains("播放"));
    }

    #[test]
    fn sanitize_accessible_label_replaces_known_icons_and_strips_brackets() {
        assert_eq!(sanitize_accessible_label("[cloud]"), "多雲");
        assert_eq!(sanitize_accessible_label("[rain] 陣雨"), "降雨 陣雨");
        assert_eq!(
            sanitize_accessible_label("[mouse] MX Master 3S"),
            "滑鼠 MX Master 3S"
        );
        assert_eq!(sanitize_accessible_label("[today] 14"), "14");
        assert_eq!(sanitize_accessible_label("[unknown_xyz] 狀態"), "狀態");
        let summary = build_accessible_summary(
            "天氣",
            &UiNode::text("[cloud] 26°", 14.0, false).to_flat_nodes(),
        );
        assert!(!summary.contains('['));
        assert!(summary.contains("多雲"));
    }
}
