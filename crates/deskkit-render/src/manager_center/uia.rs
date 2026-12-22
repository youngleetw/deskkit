//! 管理中心的 UI Automation 提供者（`WM_GETOBJECT` → `IRawElementProviderSimple` +
//! `IRawElementProviderFragment` + `IRawElementProviderFragmentRoot`）。
//!
//! ## 執行緒模型與快照
//! - 提供者以 `ProviderOptions_ServerSideProvider` 回報（**不**加 `UseComThreading`）：UI Automation 會在它自己的
//!   工作執行緒上呼叫提供者，不經過 UI 執行緒的訊息迴圈。因此提供者**不持有**任何繪製狀態的指標，只持有
//!   [`Shared`]（`Arc<Mutex<…>>`）：UI 執行緒每次重繪後把 [`A11yTree`] 快照放進去，提供者只讀取快照。
//! - 會改變狀態的要求（Invoke、Toggle、Select、SetFocus、Scroll）只排入佇列並以 `PostMessageW` 通知 UI 執行緒，
//!   由 UI 執行緒走與滑鼠點擊相同的路徑處理；提供者本身從不執行設定變更（因此不會與 UI 執行緒互相等待）。
//!   這些呼叫是非同步的：`Toggle()` 返回後，新狀態在 UI 執行緒處理完（通常 < 1 個影格）時才出現在快照，
//!   並以屬性變更事件通知。
//! - 事件（焦點、開關與選取狀態、結構變更、LiveRegion）由 UI 執行緒比對前後兩份快照後發出；發出事件時**不**持有鎖
//!   （UI Automation 可能在發事件的同一個呼叫裡回頭查詢提供者）。
//! - 視窗銷毀前 [`ManagerUia::disconnect`]：標記失效（之後的呼叫一律回傳 `UIA_E_ELEMENTNOTAVAILABLE`）、
//!   `UiaReturnRawElementProvider(hwnd, 0, 0, None)` 並 `UiaDisconnectProvider`。

#![allow(unsafe_code)]

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::{
    ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded, IRawElementProviderSimple,
    StructureChangeType_ChildrenInvalidated, ToggleState_Off, ToggleState_On,
    UIA_AutomationFocusChangedEventId, UIA_EVENT_ID,
    UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_IsEnabledPropertyId,
    UIA_LiveRegionChangedEventId, UIA_NamePropertyId, UIA_PROPERTY_ID,
    UIA_RangeValueValuePropertyId, UIA_SelectionItem_ElementSelectedEventId,
    UIA_SelectionItemIsSelectedPropertyId, UIA_ToggleToggleStatePropertyId,
    UIA_ValueValuePropertyId, UiaAppendRuntimeId, UiaClientsAreListening, UiaDisconnectProvider,
    UiaRaiseAutomationEvent, UiaRaiseAutomationPropertyChangedEvent, UiaRaiseStructureChangedEvent,
    UiaReturnRawElementProvider, UiaRootObjectId,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, PostMessageW, WM_APP};

use super::a11y::A11yTree;
use super::keyboard::{ScrollRequest, ScrollTarget};
use crate::focus::FocusRect;

/// UI Automation 的要求排入佇列後通知 UI 執行緒的訊息。
pub const WM_APP_MANAGER_UIA: u32 = WM_APP + 0x0151;

/// 由輔助技術發出、需要 UI 執行緒處理的要求。
#[derive(Debug, Clone, PartialEq)]
pub enum UiaRequest {
    /// 啟動控制項（Invoke、Toggle、Select）
    Activate(String),
    /// 移動鍵盤焦點（`SetFocus`）
    Focus(String),
    /// 捲動
    Scroll(ScrollTarget, ScrollRequest),
    /// 設定滑桿數值（`IRangeValueProvider::SetValue`）
    SetRangeValue(String, f64),
}

/// 提供者與 UI 執行緒共用的狀態。
pub struct Shared {
    tree: A11yTree,
    hwnd: isize,
    alive: bool,
    requests: Vec<UiaRequest>,
}

type SharedRef = Arc<Mutex<Shared>>;

fn lock(shared: &SharedRef) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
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

fn not_available() -> windows::core::Error {
    #[allow(clippy::cast_possible_wrap)]
    windows::core::Error::from_hresult(windows::core::HRESULT(
        windows::Win32::UI::Accessibility::UIA_E_ELEMENTNOTAVAILABLE as i32,
    ))
}

fn invalid_operation() -> windows::core::Error {
    #[allow(clippy::cast_possible_wrap)]
    windows::core::Error::from_hresult(windows::core::HRESULT(
        windows::Win32::UI::Accessibility::UIA_E_INVALIDOPERATION as i32,
    ))
}

fn not_enabled() -> windows::core::Error {
    #[allow(clippy::cast_possible_wrap)]
    windows::core::Error::from_hresult(windows::core::HRESULT(
        windows::Win32::UI::Accessibility::UIA_E_ELEMENTNOTENABLED as i32,
    ))
}

/// 排入要求並通知 UI 執行緒。
fn enqueue(shared: &SharedRef, request: UiaRequest) -> windows::core::Result<()> {
    let hwnd = {
        let mut s = lock(shared);
        if !s.alive {
            return Err(not_available());
        }
        s.requests.push(request);
        s.hwnd
    };
    // SAFETY: `PostMessageW` 可由任何執行緒呼叫；視窗已銷毀時呼叫失敗而已（`alive` 在銷毀前即設為 false）。
    unsafe {
        PostMessageW(
            Some(HWND(hwnd as *mut _)),
            WM_APP_MANAGER_UIA,
            WPARAM(0),
            LPARAM(0),
        )
    }
}

/// 視窗用戶區原點（螢幕實體像素）。`GetWindowRect` 含非客戶區邊框，而 UIA 客戶端
/// 座標以用戶區為基準，兩者差距即邊框寬度。
fn client_origin(hwnd: isize) -> Option<(f64, f64)> {
    let mut rc = RECT::default();
    // SAFETY: `GetClientRect` 可由任何執行緒呼叫；視窗不存在時回傳錯誤。
    unsafe { GetClientRect(HWND(hwnd as *mut _), &raw mut rc) }.ok()?;
    let mut pt = POINT {
        x: rc.left,
        y: rc.top,
    };
    // SAFETY: `ClientToScreen` 可由任何執行緒呼叫；視窗已銷毀時回傳失敗。
    let ok = unsafe { ClientToScreen(HWND(hwnd as *mut _), &raw mut pt) }.as_bool();
    ok.then(|| (f64::from(pt.x), f64::from(pt.y)))
}

/// 視窗用戶區 DIP 範圍 → 螢幕實體像素。
fn to_screen(hwnd: isize, scale: f32, r: FocusRect) -> Option<(f64, f64, f64, f64)> {
    let (origin_x, origin_y) = client_origin(hwnd)?;
    let s = f64::from(scale);
    Some((
        origin_x + f64::from(r.left) * s,
        origin_y + f64::from(r.top) * s,
        f64::from(r.width()) * s,
        f64::from(r.height()) * s,
    ))
}

/// 建立 `[UiaAppendRuntimeId, hash]` 的 `RuntimeId` 陣列。
fn runtime_id_array(key: &str) -> windows::core::Result<*mut SAFEARRAY> {
    let ids = [
        i32::try_from(UiaAppendRuntimeId).unwrap_or(3),
        stable_hash(key),
    ];
    // SAFETY: 建立 VT_I4 一維陣列並逐一寫入；回傳的指標由 UI Automation 釋放。
    unsafe {
        let psa = SafeArrayCreateVector(VT_I4, 0, 2);
        if psa.is_null() {
            return Err(windows::core::Error::from_hresult(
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

#[allow(
    missing_docs,
    non_snake_case,
    non_upper_case_globals,
    clippy::inline_always,
    clippy::ref_as_ptr,
    clippy::needless_pass_by_value
)]
mod providers {
    use windows::Win32::System::Com::SAFEARRAY;
    use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
    use windows::Win32::System::Variant::{VARIANT, VT_UNKNOWN};
    use windows::Win32::UI::Accessibility::{
        ExpandCollapseState, ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded,
        ExpandCollapseState_LeafNode, IExpandCollapseProvider, IExpandCollapseProvider_Impl,
        IInvokeProvider, IInvokeProvider_Impl, IRangeValueProvider, IRangeValueProvider_Impl,
        IRawElementProviderFragment, IRawElementProviderFragment_Impl,
        IRawElementProviderFragmentRoot, IRawElementProviderFragmentRoot_Impl,
        IRawElementProviderSimple, IRawElementProviderSimple_Impl, IScrollProvider,
        IScrollProvider_Impl, ISelectionItemProvider, ISelectionItemProvider_Impl,
        ISelectionProvider, ISelectionProvider_Impl, IToggleProvider, IToggleProvider_Impl,
        IValueProvider, IValueProvider_Impl, NavigateDirection, NavigateDirection_FirstChild,
        NavigateDirection_LastChild, NavigateDirection_NextSibling, NavigateDirection_Parent,
        NavigateDirection_PreviousSibling, ProviderOptions, ProviderOptions_ServerSideProvider,
        ScrollAmount, ScrollAmount_LargeDecrement, ScrollAmount_LargeIncrement,
        ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement, ToggleState, ToggleState_Off,
        ToggleState_On, UIA_AutomationIdPropertyId, UIA_ButtonControlTypeId,
        UIA_ClassNamePropertyId, UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId,
        UIA_EditControlTypeId, UIA_ExpandCollapsePatternId, UIA_FrameworkIdPropertyId,
        UIA_GroupControlTypeId, UIA_HasKeyboardFocusPropertyId, UIA_HelpTextPropertyId,
        UIA_InvokePatternId, UIA_IsContentElementPropertyId, UIA_IsControlElementPropertyId,
        UIA_IsDialogPropertyId, UIA_IsEnabledPropertyId, UIA_IsKeyboardFocusablePropertyId,
        UIA_IsOffscreenPropertyId, UIA_ListControlTypeId, UIA_ListItemControlTypeId,
        UIA_LiveSettingPropertyId, UIA_LocalizedControlTypePropertyId, UIA_MenuControlTypeId,
        UIA_MenuItemControlTypeId, UIA_NamePropertyId, UIA_PATTERN_ID, UIA_PROPERTY_ID,
        UIA_PaneControlTypeId, UIA_RadioButtonControlTypeId, UIA_RangeValuePatternId,
        UIA_ScrollPatternId, UIA_ScrollPatternNoScroll, UIA_SelectionItemPatternId,
        UIA_SelectionPatternId, UIA_SliderControlTypeId, UIA_TabControlTypeId,
        UIA_TabItemControlTypeId, UIA_TextControlTypeId, UIA_TogglePatternId, UIA_ValuePatternId,
        UiaHostProviderFromHwnd, UiaRect,
    };
    use windows::core::{
        BOOL, BSTR, Error, IUnknown, IUnknownImpl, Interface, PCWSTR, Result, implement,
    };

    use super::{
        SharedRef, UiaRequest, enqueue, invalid_operation, lock, not_available, not_enabled,
        runtime_id_array, to_screen,
    };
    use crate::manager_center::a11y::{A11yTree, ContainerKind, NodeRole, Role, TreeNode};
    use crate::manager_center::keyboard::{ScrollRequest, ScrollTarget};

    /// 視窗（根節點）。名稱與控制類型由視窗本身（`HostRawElementProvider`）提供。
    #[implement(
        IRawElementProviderSimple,
        IRawElementProviderFragment,
        IRawElementProviderFragmentRoot
    )]
    pub struct RootProvider {
        pub shared: SharedRef,
    }

    /// 視窗內的一個節點（以識別碼查詢最新快照，快照中已不存在時回傳 `UIA_E_ELEMENTNOTAVAILABLE`）。
    #[implement(
        IRawElementProviderSimple,
        IRawElementProviderFragment,
        IInvokeProvider,
        IToggleProvider,
        ISelectionItemProvider,
        ISelectionProvider,
        IScrollProvider,
        IRangeValueProvider,
        IExpandCollapseProvider,
        IValueProvider
    )]
    pub struct NodeProvider {
        pub shared: SharedRef,
        pub key: String,
    }

    /// 建立節點的提供者（索引 0 為根）。
    pub fn fragment_for(
        shared: &SharedRef,
        tree: &A11yTree,
        idx: usize,
    ) -> Option<IRawElementProviderFragment> {
        if idx == 0 {
            return Some(
                RootProvider {
                    shared: shared.clone(),
                }
                .into(),
            );
        }
        let node = tree.nodes.get(idx)?;
        Some(
            NodeProvider {
                shared: shared.clone(),
                key: node.key.clone(),
            }
            .into(),
        )
    }

    fn null_result<T>() -> Result<T> {
        // S_OK + 空指標：沒有該元素
        Err(Error::empty())
    }

    fn bstr(s: &str) -> VARIANT {
        VARIANT::from(BSTR::from(s))
    }

    impl NodeProvider_Impl {
        /// 在最新快照中找到自己後執行 `f`。
        fn with_node<R>(
            &self,
            f: impl FnOnce(&A11yTree, usize, &TreeNode) -> Result<R>,
        ) -> Result<R> {
            let s = lock(&self.shared);
            if !s.alive {
                return Err(not_available());
            }
            let idx = s.tree.find(&self.key).ok_or_else(not_available)?;
            let node = s.tree.nodes.get(idx).ok_or_else(not_available)?;
            f(&s.tree, idx, node)
        }

        fn scroll_target(&self) -> Result<ScrollTarget> {
            self.with_node(|_, _, node| match (node.role, node.scroll) {
                (NodeRole::Pane, Some(_)) => Ok(ScrollTarget::Content),
                (NodeRole::Container(ContainerKind::TabList), Some(_)) => Ok(ScrollTarget::Sidebar),
                (NodeRole::Dialog, Some(_)) => Ok(ScrollTarget::Consent),
                _ => Err(invalid_operation()),
            })
        }

        fn activate(&self, check: impl FnOnce(&TreeNode) -> bool) -> Result<()> {
            let enabled = self.with_node(|_, _, node| {
                if check(node) {
                    Ok(node.enabled)
                } else {
                    Err(invalid_operation())
                }
            })?;
            if !enabled {
                return Err(not_enabled());
            }
            enqueue(&self.shared, UiaRequest::Activate(self.key.clone()))
        }
    }

    const fn control_type(role: NodeRole) -> i32 {
        match role {
            NodeRole::Root | NodeRole::Pane | NodeRole::Dialog => UIA_PaneControlTypeId.0,
            NodeRole::Container(ContainerKind::TabList) => UIA_TabControlTypeId.0,
            NodeRole::Container(ContainerKind::RadioGroup | ContainerKind::Group) => {
                UIA_GroupControlTypeId.0
            }
            NodeRole::Container(ContainerKind::List | ContainerKind::OptionList) => {
                UIA_ListControlTypeId.0
            }
            NodeRole::Container(ContainerKind::Menu) => UIA_MenuControlTypeId.0,
            NodeRole::Item(Role::Button | Role::Toggle) => UIA_ButtonControlTypeId.0,
            NodeRole::Item(Role::Radio) => UIA_RadioButtonControlTypeId.0,
            NodeRole::Item(Role::TabItem) => UIA_TabItemControlTypeId.0,
            NodeRole::Item(Role::ListItem | Role::Option) => UIA_ListItemControlTypeId.0,
            NodeRole::Item(Role::ComboBox) => UIA_ComboBoxControlTypeId.0,
            NodeRole::Item(Role::MenuItem) => UIA_MenuItemControlTypeId.0,
            NodeRole::Item(Role::Text) => UIA_TextControlTypeId.0,
            NodeRole::Item(Role::Edit) => UIA_EditControlTypeId.0,
            NodeRole::Item(Role::Slider) => UIA_SliderControlTypeId.0,
        }
    }

    impl IRawElementProviderSimple_Impl for NodeProvider_Impl {
        fn ProviderOptions(&self) -> Result<ProviderOptions> {
            Ok(ProviderOptions_ServerSideProvider)
        }

        fn GetPatternProvider(&self, pattern_id: UIA_PATTERN_ID) -> Result<IUnknown> {
            let supported = self.with_node(|_, _, node| {
                Ok(match pattern_id {
                    UIA_InvokePatternId => node.invokable(),
                    UIA_TogglePatternId => node.toggled.is_some(),
                    UIA_SelectionItemPatternId => node.selectable(),
                    UIA_SelectionPatternId => node.selection_container(),
                    UIA_ScrollPatternId => node.scroll.is_some_and(|s| s.max > 0.0),
                    UIA_RangeValuePatternId => node.range.is_some(),
                    UIA_ExpandCollapsePatternId => node.expanded.is_some(),
                    UIA_ValuePatternId => node.value.is_some(),
                    _ => false,
                })
            })?;
            if !supported {
                return null_result();
            }
            let unknown: IUnknown = match pattern_id {
                UIA_InvokePatternId => self.to_interface::<IInvokeProvider>().into(),
                UIA_TogglePatternId => self.to_interface::<IToggleProvider>().into(),
                UIA_SelectionItemPatternId => self.to_interface::<ISelectionItemProvider>().into(),
                UIA_SelectionPatternId => self.to_interface::<ISelectionProvider>().into(),
                UIA_RangeValuePatternId => self.to_interface::<IRangeValueProvider>().into(),
                UIA_ExpandCollapsePatternId => {
                    self.to_interface::<IExpandCollapseProvider>().into()
                }
                UIA_ValuePatternId => self.to_interface::<IValueProvider>().into(),
                _ => self.to_interface::<IScrollProvider>().into(),
            };
            Ok(unknown)
        }

        fn GetPropertyValue(&self, property_id: UIA_PROPERTY_ID) -> Result<VARIANT> {
            self.with_node(|tree, _, node| {
                let has_focus =
                    tree.window_active && tree.focus.as_deref() == Some(node.key.as_str());
                Ok(match property_id {
                    UIA_ControlTypePropertyId => VARIANT::from(control_type(node.role)),
                    UIA_NamePropertyId => bstr(&node.name),
                    UIA_HelpTextPropertyId if !node.help.is_empty() => bstr(&node.help),
                    UIA_AutomationIdPropertyId => bstr(&node.key),
                    UIA_FrameworkIdPropertyId => bstr("DeskKit"),
                    UIA_ClassNamePropertyId => bstr("DeskKitManagerElement"),
                    UIA_IsEnabledPropertyId => VARIANT::from(node.enabled),
                    UIA_IsKeyboardFocusablePropertyId => VARIANT::from(node.focusable),
                    UIA_HasKeyboardFocusPropertyId => VARIANT::from(has_focus),
                    UIA_IsOffscreenPropertyId => VARIANT::from(node.visible_bounds().is_none()),
                    UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => {
                        VARIANT::from(true)
                    }
                    UIA_IsDialogPropertyId => VARIANT::from(matches!(node.role, NodeRole::Dialog)),
                    UIA_LocalizedControlTypePropertyId => match node.role {
                        NodeRole::Item(Role::Toggle) => bstr("開關"),
                        NodeRole::Dialog => bstr("對話方塊"),
                        _ => VARIANT::default(),
                    },
                    // LiveSetting：Polite = 1
                    UIA_LiveSettingPropertyId if node.live => VARIANT::from(1i32),
                    _ => VARIANT::default(),
                })
            })
        }

        fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
            // 由原生子視窗代管的節點（搜尋欄）：UI Automation 合併該視窗的原生提供者（值、文字模式），
            // 名稱與控制類型以這裡提供的為準
            let hosted = self.with_node(|_, _, node| Ok(node.hosted_hwnd))?;
            if hosted == 0 {
                return null_result();
            }
            // SAFETY: hosted 為管理中心擁有、仍存活的子視窗（快照只在視窗存在期間更新，銷毀前已中斷提供者）。
            unsafe { UiaHostProviderFromHwnd(windows::Win32::Foundation::HWND(hosted as *mut _)) }
        }
    }

    impl IRawElementProviderFragment_Impl for NodeProvider_Impl {
        fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
            let target = self.with_node(|tree, idx, node| {
                let siblings = node
                    .parent
                    .and_then(|p| tree.nodes.get(p))
                    .map(|p| p.children.as_slice())
                    .unwrap_or_default();
                let pos = siblings.iter().position(|&c| c == idx);
                Ok(match direction {
                    NavigateDirection_Parent => node.parent,
                    NavigateDirection_NextSibling => pos.and_then(|p| siblings.get(p + 1).copied()),
                    NavigateDirection_PreviousSibling => pos
                        .and_then(|p| p.checked_sub(1))
                        .and_then(|p| siblings.get(p).copied()),
                    NavigateDirection_FirstChild => node.children.first().copied(),
                    NavigateDirection_LastChild => node.children.last().copied(),
                    _ => None,
                }
                .and_then(|t| fragment_for(&self.shared, tree, t)))
            })?;
            target.map_or_else(null_result, Ok)
        }

        fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
            self.with_node(|_, _, node| runtime_id_array(&node.key))
        }

        fn BoundingRectangle(&self) -> Result<UiaRect> {
            let s = lock(&self.shared);
            let idx = s.tree.find(&self.key).ok_or_else(not_available)?;
            let visible = s.tree.nodes.get(idx).and_then(TreeNode::visible_bounds);
            let rect = visible
                .and_then(|r| to_screen(s.hwnd, s.tree.scale, r))
                .map_or_else(UiaRect::default, |(left, top, width, height)| UiaRect {
                    left,
                    top,
                    width,
                    height,
                });
            Ok(rect)
        }

        fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
            Ok(std::ptr::null_mut())
        }

        fn SetFocus(&self) -> Result<()> {
            let focusable = self.with_node(|_, _, node| Ok(node.focusable))?;
            if !focusable {
                return Err(invalid_operation());
            }
            enqueue(&self.shared, UiaRequest::Focus(self.key.clone()))
        }

        fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
            Ok(RootProvider {
                shared: self.shared.clone(),
            }
            .into())
        }
    }

    impl IInvokeProvider_Impl for NodeProvider_Impl {
        fn Invoke(&self) -> Result<()> {
            self.activate(TreeNode::invokable)
        }
    }

    impl IToggleProvider_Impl for NodeProvider_Impl {
        fn Toggle(&self) -> Result<()> {
            self.activate(|n| n.toggled.is_some())
        }

        fn ToggleState(&self) -> Result<ToggleState> {
            self.with_node(|_, _, node| {
                Ok(if node.toggled == Some(true) {
                    ToggleState_On
                } else {
                    ToggleState_Off
                })
            })
        }
    }

    impl IExpandCollapseProvider_Impl for NodeProvider_Impl {
        fn Expand(&self) -> Result<()> {
            if self.with_node(|_, _, node| Ok(node.expanded == Some(true)))? {
                return Ok(());
            }
            self.activate(|n| n.expanded.is_some())
        }

        fn Collapse(&self) -> Result<()> {
            if self.with_node(|_, _, node| Ok(node.expanded == Some(false)))? {
                return Ok(());
            }
            self.activate(|n| n.expanded.is_some())
        }

        fn ExpandCollapseState(&self) -> Result<ExpandCollapseState> {
            self.with_node(|_, _, node| {
                Ok(match node.expanded {
                    Some(true) => ExpandCollapseState_Expanded,
                    Some(false) => ExpandCollapseState_Collapsed,
                    None => ExpandCollapseState_LeafNode,
                })
            })
        }
    }

    impl IValueProvider_Impl for NodeProvider_Impl {
        fn SetValue(&self, _val: &PCWSTR) -> Result<()> {
            // 唯讀：值由選單的項目決定
            Err(invalid_operation())
        }

        fn Value(&self) -> Result<BSTR> {
            self.with_node(|_, _, node| Ok(BSTR::from(node.value.as_deref().unwrap_or_default())))
        }

        fn IsReadOnly(&self) -> Result<BOOL> {
            Ok(BOOL::from(true))
        }
    }

    impl ISelectionItemProvider_Impl for NodeProvider_Impl {
        fn Select(&self) -> Result<()> {
            let already = self.with_node(|_, _, node| Ok(node.selected == Some(true)))?;
            if already {
                return Ok(());
            }
            self.activate(TreeNode::selectable)
        }

        fn AddToSelection(&self) -> Result<()> {
            // 單選：等同 Select
            ISelectionItemProvider_Impl::Select(self)
        }

        fn RemoveFromSelection(&self) -> Result<()> {
            Err(invalid_operation())
        }

        fn IsSelected(&self) -> Result<BOOL> {
            self.with_node(|_, _, node| Ok(BOOL::from(node.selected == Some(true))))
        }

        fn SelectionContainer(&self) -> Result<IRawElementProviderSimple> {
            let parent = self.with_node(|tree, _, node| {
                Ok(node
                    .parent
                    .and_then(|p| fragment_for(&self.shared, tree, p)))
            })?;
            match parent {
                Some(p) => p.cast(),
                None => null_result(),
            }
        }
    }

    impl ISelectionProvider_Impl for NodeProvider_Impl {
        fn GetSelection(&self) -> Result<*mut SAFEARRAY> {
            let selected: Vec<IRawElementProviderSimple> = self.with_node(|tree, _, node| {
                Ok(node
                    .children
                    .iter()
                    .filter(|&&c| tree.nodes.get(c).is_some_and(|n| n.selected == Some(true)))
                    .filter_map(|&c| fragment_for(&self.shared, tree, c))
                    .filter_map(|f| f.cast::<IRawElementProviderSimple>().ok())
                    .collect())
            })?;
            let count = u32::try_from(selected.len()).unwrap_or(0);
            // SAFETY: 建立 VT_UNKNOWN 陣列並寫入介面指標（`SafeArrayPutElement` 會 AddRef）；陣列由 UI Automation 釋放。
            unsafe {
                let psa = SafeArrayCreateVector(VT_UNKNOWN, 0, count);
                if psa.is_null() {
                    return Err(Error::from_hresult(
                        windows::Win32::Foundation::E_OUTOFMEMORY,
                    ));
                }
                for (i, p) in selected.iter().enumerate() {
                    let idx = i32::try_from(i).unwrap_or(0);
                    SafeArrayPutElement(psa, &raw const idx, p.as_raw())?;
                }
                Ok(psa)
            }
        }

        fn CanSelectMultiple(&self) -> Result<BOOL> {
            Ok(BOOL::from(false))
        }

        fn IsSelectionRequired(&self) -> Result<BOOL> {
            Ok(BOOL::from(true))
        }
    }

    impl IScrollProvider_Impl for NodeProvider_Impl {
        fn Scroll(&self, horizontal: ScrollAmount, vertical: ScrollAmount) -> Result<()> {
            let target = self.scroll_target()?;
            let _ = horizontal;
            let view = self.with_node(|_, _, node| Ok(node.scroll.map_or(0.0, |s| s.view)))?;
            let delta = match vertical {
                ScrollAmount_SmallIncrement => 40.0,
                ScrollAmount_SmallDecrement => -40.0,
                ScrollAmount_LargeIncrement => view * 0.9,
                ScrollAmount_LargeDecrement => -view * 0.9,
                _ => return Ok(()),
            };
            enqueue(
                &self.shared,
                UiaRequest::Scroll(target, ScrollRequest::By(delta)),
            )
        }

        fn SetScrollPercent(&self, horizontal: f64, vertical: f64) -> Result<()> {
            let target = self.scroll_target()?;
            let _ = horizontal;
            if (vertical - UIA_ScrollPatternNoScroll).abs() < f64::EPSILON {
                return Ok(());
            }
            if !(0.0..=100.0).contains(&vertical) {
                return Err(Error::from_hresult(
                    windows::Win32::Foundation::E_INVALIDARG,
                ));
            }
            #[allow(clippy::cast_possible_truncation)]
            let percent = vertical as f32;
            enqueue(
                &self.shared,
                UiaRequest::Scroll(target, ScrollRequest::ToPercent(percent)),
            )
        }

        fn HorizontalScrollPercent(&self) -> Result<f64> {
            Ok(UIA_ScrollPatternNoScroll)
        }

        fn VerticalScrollPercent(&self) -> Result<f64> {
            self.with_node(|_, _, node| {
                Ok(match node.scroll {
                    Some(s) if s.max > 0.0 => {
                        f64::from((s.offset / s.max * 100.0).clamp(0.0, 100.0))
                    }
                    _ => UIA_ScrollPatternNoScroll,
                })
            })
        }

        fn HorizontalViewSize(&self) -> Result<f64> {
            Ok(100.0)
        }

        fn VerticalViewSize(&self) -> Result<f64> {
            self.with_node(|_, _, node| {
                Ok(node.scroll.map_or(100.0, |s| {
                    f64::from(
                        (s.view / (s.view + s.max.max(0.0)).max(1.0) * 100.0).clamp(0.0, 100.0),
                    )
                }))
            })
        }

        fn HorizontallyScrollable(&self) -> Result<BOOL> {
            Ok(BOOL::from(false))
        }

        fn VerticallyScrollable(&self) -> Result<BOOL> {
            self.with_node(|_, _, node| Ok(BOOL::from(node.scroll.is_some_and(|s| s.max > 0.0))))
        }
    }

    impl IRangeValueProvider_Impl for NodeProvider_Impl {
        fn SetValue(&self, val: f64) -> Result<()> {
            let (enabled, range) = self.with_node(|_, _, node| {
                let range = node.range.ok_or_else(invalid_operation)?;
                Ok((node.enabled, range))
            })?;
            if !enabled {
                return Err(not_enabled());
            }
            if !val.is_finite() || val < range.min || val > range.max {
                return Err(Error::from_hresult(
                    windows::Win32::Foundation::E_INVALIDARG,
                ));
            }
            enqueue(
                &self.shared,
                UiaRequest::SetRangeValue(self.key.clone(), val),
            )
        }

        fn Value(&self) -> Result<f64> {
            self.with_node(|_, _, node| node.range.map(|r| r.value).ok_or_else(invalid_operation))
        }

        fn IsReadOnly(&self) -> Result<BOOL> {
            self.with_node(|_, _, node| Ok(BOOL::from(!node.enabled)))
        }

        fn Maximum(&self) -> Result<f64> {
            self.with_node(|_, _, node| node.range.map(|r| r.max).ok_or_else(invalid_operation))
        }

        fn Minimum(&self) -> Result<f64> {
            self.with_node(|_, _, node| node.range.map(|r| r.min).ok_or_else(invalid_operation))
        }

        fn LargeChange(&self) -> Result<f64> {
            self.with_node(|_, _, node| {
                node.range
                    .map(|r| r.large_step)
                    .ok_or_else(invalid_operation)
            })
        }

        fn SmallChange(&self) -> Result<f64> {
            self.with_node(|_, _, node| {
                node.range
                    .map(|r| r.small_step)
                    .ok_or_else(invalid_operation)
            })
        }
    }

    impl IRawElementProviderSimple_Impl for RootProvider_Impl {
        fn ProviderOptions(&self) -> Result<ProviderOptions> {
            Ok(ProviderOptions_ServerSideProvider)
        }

        fn GetPatternProvider(&self, _pattern_id: UIA_PATTERN_ID) -> Result<IUnknown> {
            null_result()
        }

        fn GetPropertyValue(&self, property_id: UIA_PROPERTY_ID) -> Result<VARIANT> {
            // 名稱（視窗標題）與控制類型（Window）由 HostRawElementProvider 提供
            Ok(match property_id {
                UIA_FrameworkIdPropertyId => bstr("DeskKit"),
                UIA_AutomationIdPropertyId => bstr("DeskKitManagerCenter"),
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
            // SAFETY: `hwnd` 為存活中的管理中心視窗（銷毀前 `alive` 已設為 false）。
            unsafe { UiaHostProviderFromHwnd(windows::Win32::Foundation::HWND(hwnd as *mut _)) }
        }
    }

    impl IRawElementProviderFragment_Impl for RootProvider_Impl {
        fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
            let s = lock(&self.shared);
            if !s.alive {
                return Err(not_available());
            }
            let root = s.tree.nodes.first().ok_or_else(not_available)?;
            let child = match direction {
                NavigateDirection_FirstChild => root.children.first().copied(),
                NavigateDirection_LastChild => root.children.last().copied(),
                _ => None,
            };
            child
                .and_then(|c| fragment_for(&self.shared, &s.tree, c))
                .map_or_else(null_result, Ok)
        }

        fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
            // 由視窗提供 RuntimeId
            Ok(std::ptr::null_mut())
        }

        fn BoundingRectangle(&self) -> Result<UiaRect> {
            // 由視窗提供範圍
            Ok(UiaRect::default())
        }

        fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
            Ok(std::ptr::null_mut())
        }

        fn SetFocus(&self) -> Result<()> {
            Ok(())
        }

        fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
            Ok(self.to_interface::<IRawElementProviderFragmentRoot>())
        }
    }

    impl IRawElementProviderFragmentRoot_Impl for RootProvider_Impl {
        fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
            let s = lock(&self.shared);
            if !s.alive {
                return Err(not_available());
            }
            let Some((left, top, _, _)) =
                to_screen(s.hwnd, 1.0, crate::focus::FocusRect::default())
            else {
                return null_result();
            };
            let scale = f64::from(s.tree.scale.max(0.1));
            #[allow(clippy::cast_possible_truncation)]
            let (dx, dy) = (((x - left) / scale) as f32, ((y - top) / scale) as f32);
            match s.tree.hit_test(dx, dy) {
                0 => null_result(),
                idx => fragment_for(&self.shared, &s.tree, idx).map_or_else(null_result, Ok),
            }
        }

        fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
            let s = lock(&self.shared);
            if !s.alive || !s.tree.window_active {
                return null_result();
            }
            s.tree
                .focus
                .as_deref()
                .and_then(|k| s.tree.find(k))
                .and_then(|idx| fragment_for(&self.shared, &s.tree, idx))
                .map_or_else(null_result, Ok)
        }
    }

    /// 節點的 `IRawElementProviderSimple`（發事件用）。
    pub fn simple_for(shared: &SharedRef, key: &str) -> Option<IRawElementProviderSimple> {
        let node: IRawElementProviderFragment = NodeProvider {
            shared: shared.clone(),
            key: key.to_string(),
        }
        .into();
        node.cast().ok()
    }

    /// 根節點的 `IRawElementProviderSimple`。
    pub fn root_simple(shared: &SharedRef) -> IRawElementProviderSimple {
        RootProvider {
            shared: shared.clone(),
        }
        .into()
    }
}

/// 要發出的一個事件（先在鎖內算好，放開鎖之後才發）。
enum PendingEvent {
    Focus(String),
    Property {
        key: String,
        property: UIA_PROPERTY_ID,
        old: VARIANT,
        new: VARIANT,
    },
    Automation(String, UIA_EVENT_ID),
    Structure(String),
}

/// 比對單一節點前後快照的屬性變化並填入事件清單。
fn diff_node_properties(
    prev: &super::a11y::TreeNode,
    node: &super::a11y::TreeNode,
    events: &mut Vec<PendingEvent>,
) {
    if prev.toggled != node.toggled {
        if let (Some(a), Some(b)) = (prev.toggled, node.toggled) {
            let state = |on: bool| {
                VARIANT::from(if on {
                    ToggleState_On.0
                } else {
                    ToggleState_Off.0
                })
            };
            events.push(PendingEvent::Property {
                key: node.key.clone(),
                property: UIA_ToggleToggleStatePropertyId,
                old: state(a),
                new: state(b),
            });
        }
    }
    if prev.selected != node.selected {
        events.push(PendingEvent::Property {
            key: node.key.clone(),
            property: UIA_SelectionItemIsSelectedPropertyId,
            old: VARIANT::from(prev.selected == Some(true)),
            new: VARIANT::from(node.selected == Some(true)),
        });
        if node.selected == Some(true) {
            events.push(PendingEvent::Automation(
                node.key.clone(),
                UIA_SelectionItem_ElementSelectedEventId,
            ));
        }
    }
    if prev.expanded != node.expanded {
        if let (Some(a), Some(b)) = (prev.expanded, node.expanded) {
            let state = |open: bool| {
                VARIANT::from(if open {
                    ExpandCollapseState_Expanded.0
                } else {
                    ExpandCollapseState_Collapsed.0
                })
            };
            events.push(PendingEvent::Property {
                key: node.key.clone(),
                property: UIA_ExpandCollapseExpandCollapseStatePropertyId,
                old: state(a),
                new: state(b),
            });
        }
    }
    if prev.value != node.value {
        let text = |v: &Option<String>| {
            VARIANT::from(windows::core::BSTR::from(v.as_deref().unwrap_or_default()))
        };
        events.push(PendingEvent::Property {
            key: node.key.clone(),
            property: UIA_ValueValuePropertyId,
            old: text(&prev.value),
            new: text(&node.value),
        });
    }
    if prev.enabled != node.enabled {
        events.push(PendingEvent::Property {
            key: node.key.clone(),
            property: UIA_IsEnabledPropertyId,
            old: VARIANT::from(prev.enabled),
            new: VARIANT::from(node.enabled),
        });
    }
    if prev.name != node.name {
        events.push(PendingEvent::Property {
            key: node.key.clone(),
            property: UIA_NamePropertyId,
            old: VARIANT::from(windows::core::BSTR::from(prev.name.as_str())),
            new: VARIANT::from(windows::core::BSTR::from(node.name.as_str())),
        });
        if node.live {
            events.push(PendingEvent::Automation(
                node.key.clone(),
                UIA_LiveRegionChangedEventId,
            ));
        }
    }
    if let (Some(a), Some(b)) = (prev.range, node.range) {
        if (a.value - b.value).abs() > f64::EPSILON {
            events.push(PendingEvent::Property {
                key: node.key.clone(),
                property: UIA_RangeValueValuePropertyId,
                old: VARIANT::from(a.value),
                new: VARIANT::from(b.value),
            });
        }
    }
}

/// 比對前後兩份快照，產生要發出的事件。
fn diff_events(old: &A11yTree, new: &A11yTree) -> Vec<PendingEvent> {
    let mut events = Vec::new();
    for node in new.nodes.iter().skip(1) {
        if let Some(prev) = old.find(&node.key).and_then(|i| old.nodes.get(i)) {
            diff_node_properties(prev, node, &mut events);
        }
    }
    // 新出現的 LiveRegion（例如操作結果訊息）
    for node in new.nodes.iter().skip(1).filter(|n| n.live) {
        if old.find(&node.key).is_none() {
            events.push(PendingEvent::Automation(
                node.key.clone(),
                UIA_LiveRegionChangedEventId,
            ));
        }
    }
    // 結構變更：子節點清單改變的節點（分頁內容切換、同意面板出現或消失）
    let child_keys = |tree: &A11yTree, idx: usize| -> Vec<String> {
        tree.nodes
            .get(idx)
            .map(|n| {
                n.children
                    .iter()
                    .filter_map(|&c| tree.nodes.get(c).map(|c| c.key.clone()))
                    .collect()
            })
            .unwrap_or_default()
    };
    for (idx, node) in new.nodes.iter().enumerate() {
        if node.children.is_empty() && old.find(&node.key).is_none() {
            continue;
        }
        let before = old
            .find(&node.key)
            .map(|i| child_keys(old, i))
            .unwrap_or_default();
        if before != child_keys(new, idx) {
            events.push(PendingEvent::Structure(node.key.clone()));
        }
    }
    let focus_of = |t: &A11yTree| t.focus.clone().filter(|_| t.window_active);
    if let Some(focus) = focus_of(new) {
        if focus_of(old).as_ref() != Some(&focus) {
            events.push(PendingEvent::Focus(focus));
        }
    }
    events
}

/// 管理中心視窗的 UI Automation 狀態（只在輔助技術第一次要求時建立）。
pub struct ManagerUia {
    shared: SharedRef,
    root: IRawElementProviderSimple,
    last: A11yTree,
}

impl ManagerUia {
    /// 建立提供者並放入目前的快照。
    pub fn new(hwnd: HWND, tree: A11yTree) -> Self {
        let shared = Arc::new(Mutex::new(Shared {
            tree: tree.clone(),
            hwnd: hwnd.0 as isize,
            alive: true,
            requests: Vec::new(),
        }));
        let root = providers::root_simple(&shared);
        Self {
            shared,
            root,
            last: tree,
        }
    }

    /// 回應 `WM_GETOBJECT`（`lparam` 為 `UiaRootObjectId` 時）。
    pub fn answer(&self, hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        #[allow(clippy::cast_possible_truncation)]
        let obj_id = lparam.0 as i32;
        if obj_id != UiaRootObjectId {
            return None;
        }
        // SAFETY: `hwnd` 與 `self.root` 皆有效；UI Automation 依規格接管回傳的參考。
        Some(unsafe { UiaReturnRawElementProvider(hwnd, wparam, lparam, &self.root) })
    }

    /// 原生子視窗（搜尋欄）收到 `WM_GETOBJECT`（`UiaRootObjectId`）時：回傳樹中代管它的節點，
    /// 讓 UI Automation 把子視窗與該節點視為同一個元素（否則子視窗會以沒有名稱的窗格重複出現）。
    /// 快照中沒有該節點（例如不在小工具庫分頁）時回傳 `None`，由子視窗照常處理。
    pub fn answer_hosted(&self, child: HWND, wparam: WPARAM, key: &str) -> Option<LRESULT> {
        lock(&self.shared).tree.find(key)?;
        let provider = providers::simple_for(&self.shared, key)?;
        // SAFETY: `child` 是管理中心擁有、仍存活的子視窗，正在處理它自己的 `WM_GETOBJECT`；
        // UI Automation 依規格接管回傳的參考。
        Some(unsafe {
            UiaReturnRawElementProvider(
                child,
                wparam,
                LPARAM(isize::try_from(UiaRootObjectId).unwrap_or(-25)),
                &provider,
            )
        })
    }

    /// 取出 UI Automation 排入的要求。
    pub fn take_requests(&self) -> Vec<UiaRequest> {
        std::mem::take(&mut lock(&self.shared).requests)
    }

    /// 重繪後更新快照並發出事件（沒有輔助技術在聽時只更新快照）。
    pub fn update(&mut self, tree: A11yTree) {
        lock(&self.shared).tree = tree.clone();
        let previous = std::mem::replace(&mut self.last, tree);
        // SAFETY: 純查詢。
        if !unsafe { UiaClientsAreListening() }.as_bool() {
            return;
        }
        for event in diff_events(&previous, &self.last) {
            self.raise(event);
        }
    }

    fn raise(&self, event: PendingEvent) {
        // SAFETY: 提供者物件有效；呼叫時未持有共用狀態的鎖（UI Automation 可能同步回頭查詢提供者）。
        unsafe {
            match event {
                PendingEvent::Focus(key) => {
                    if let Some(p) = providers::simple_for(&self.shared, &key) {
                        let _ = UiaRaiseAutomationEvent(&p, UIA_AutomationFocusChangedEventId);
                    }
                }
                PendingEvent::Property {
                    key,
                    property,
                    old,
                    new,
                } => {
                    if let Some(p) = providers::simple_for(&self.shared, &key) {
                        let _ = UiaRaiseAutomationPropertyChangedEvent(&p, property, &old, &new);
                    }
                }
                PendingEvent::Automation(key, id) => {
                    if let Some(p) = providers::simple_for(&self.shared, &key) {
                        let _ = UiaRaiseAutomationEvent(&p, id);
                    }
                }
                PendingEvent::Structure(key) => {
                    let mut id = [
                        i32::try_from(UiaAppendRuntimeId).unwrap_or(3),
                        stable_hash(&key),
                    ];
                    let provider = if key == "root" {
                        Some(self.root.clone())
                    } else {
                        providers::simple_for(&self.shared, &key)
                    };
                    if let Some(p) = provider {
                        let _ = UiaRaiseStructureChangedEvent(
                            &p,
                            StructureChangeType_ChildrenInvalidated,
                            id.as_mut_ptr(),
                            2,
                        );
                    }
                }
            }
        }
    }

    /// 視窗銷毀前呼叫：之後所有提供者呼叫都回傳 `UIA_E_ELEMENTNOTAVAILABLE`，並通知 UI Automation 釋放參考。
    pub fn disconnect(self, hwnd: HWND) {
        {
            let mut s = lock(&self.shared);
            s.alive = false;
            s.requests.clear();
        }
        // SAFETY: `hwnd` 仍有效（尚未 DestroyWindow）；傳入空提供者表示釋放此視窗的所有參考。
        unsafe {
            let _ = UiaReturnRawElementProvider(
                hwnd,
                WPARAM(0),
                LPARAM(0),
                None::<&IRawElementProviderSimple>,
            );
            let _ = UiaDisconnectProvider(&self.root);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager_center::a11y::{NodeRole, Role, TreeNode};

    fn node(key: &str, parent: Option<usize>, role: NodeRole) -> TreeNode {
        TreeNode {
            key: key.to_string(),
            parent,
            children: Vec::new(),
            role,
            name: key.to_string(),
            help: String::new(),
            bounds: FocusRect::new(0.0, 0.0, 10.0, 10.0),
            viewport: FocusRect::new(0.0, 0.0, 100.0, 100.0),
            enabled: true,
            focusable: true,
            toggled: None,
            selected: None,
            expanded: None,
            value: None,
            range: None,
            live: false,
            scroll: None,
            hosted_hwnd: 0,
        }
    }

    fn tree(toggled: bool, extra: bool, focus: &str) -> A11yTree {
        let mut t = A11yTree::default();
        let mut toggle = node("t", Some(0), NodeRole::Item(Role::Toggle));
        toggle.toggled = Some(toggled);
        t.nodes.push(toggle);
        t.nodes[0].children.push(1);
        if extra {
            t.nodes
                .push(node("b", Some(0), NodeRole::Item(Role::Button)));
            t.nodes[0].children.push(2);
        }
        t.focus = Some(focus.to_string());
        t
    }

    #[test]
    fn runtime_ids_are_stable_and_distinct() {
        assert_eq!(stable_hash("nav:2"), stable_hash("nav:2"));
        assert_ne!(stable_hash("nav:2"), stable_hash("nav:3"));
    }

    #[test]
    fn diff_reports_toggle_structure_and_focus_changes() {
        let a = tree(false, false, "t");
        let b = tree(true, true, "b");
        let events = diff_events(&a, &b);
        assert!(events.iter().any(|e| matches!(e, PendingEvent::Property { key, property, .. } if key == "t" && *property == UIA_ToggleToggleStatePropertyId)));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, PendingEvent::Structure(k) if k == "root"))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, PendingEvent::Focus(k) if k == "b"))
        );
        // 沒有變化：沒有事件
        assert!(diff_events(&b, &b.clone()).is_empty());
    }

    #[test]
    fn diff_reports_slider_range_value_changes() {
        use crate::manager_center::a11y::RangeInfo;
        let make = |val: f64| {
            let mut t = A11yTree::default();
            let mut s = node("tone:slider:hue", Some(0), NodeRole::Item(Role::Slider));
            s.range = Some(RangeInfo {
                value: val,
                min: 0.0,
                max: 360.0,
                small_step: 5.0,
                large_step: 15.0,
            });
            t.nodes.push(s);
            t.nodes[0].children.push(1);
            t
        };
        let events = diff_events(&make(211.0), &make(280.0));
        assert!(events.iter().any(|e| matches!(
            e,
            PendingEvent::Property { key, property, .. }
            if key == "tone:slider:hue" && *property == UIA_RangeValueValuePropertyId
        )));
    }

    #[test]
    fn diff_reports_dropdown_expand_value_and_selection_changes() {
        let make = |open: bool, picked: bool, value: &str| {
            let mut t = A11yTree::default();
            let mut combo = node("combo", Some(0), NodeRole::Item(Role::ComboBox));
            combo.expanded = Some(open);
            combo.value = Some(value.to_string());
            t.nodes.push(combo);
            t.nodes[0].children.push(1);
            if open {
                let mut option = node("menu:b", Some(0), NodeRole::Item(Role::Option));
                option.selected = Some(picked);
                t.nodes.push(option);
                t.nodes[0].children.push(2);
            }
            t
        };
        let has = |events: &[PendingEvent], want: &str, prop: UIA_PROPERTY_ID| {
            events.iter().any(|e| {
                matches!(e, PendingEvent::Property { key, property, .. }
                    if key == want && *property == prop)
            })
        };
        let state = UIA_ExpandCollapseExpandCollapseStatePropertyId;
        let opened = diff_events(&make(false, false, "甲"), &make(true, false, "甲"));
        assert!(has(&opened, "combo", state));
        // 選定：選單關閉前先回報新的選取項目
        let picked = diff_events(&make(true, false, "甲"), &make(true, true, "甲"));
        assert!(
            picked
                .iter()
                .any(|e| matches!(e, PendingEvent::Automation(k, id)
            if k == "menu:b" && *id == UIA_SelectionItem_ElementSelectedEventId))
        );
        let closed = diff_events(&make(true, true, "甲"), &make(false, false, "乙"));
        assert!(has(&closed, "combo", state));
        assert!(has(&closed, "combo", UIA_ValueValuePropertyId));
    }
}
