//! Windows UI Automation 無障礙提供者（`WM_GETOBJECT` → `IRawElementProviderSimple`，對應 `P1-06`、`SC-36`）。
//!
//! 讓 Windows 朗讀程式（Narrator）與 NVDA 能正確讀取 Direct2D 自繪桌面小工具之名稱、識別碼與即時摘要內容，
//! 並自動從 WIT 0.2 `FlatUiNode::accessible_label` 組合可朗讀文字。

#![allow(unsafe_code)]

use deskkit_common::FlatUiNode;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Accessibility::{
    IRawElementProviderSimple, UiaReturnRawElementProvider, UiaRootObjectId,
};

#[allow(
    missing_docs,
    non_upper_case_globals,
    clippy::inline_always,
    clippy::ref_as_ptr
)]
mod provider_impl {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Accessibility::{
        IRawElementProviderSimple, IRawElementProviderSimple_Impl, ProviderOptions,
        ProviderOptions_ServerSideProvider, UIA_AutomationIdPropertyId, UIA_ControlTypePropertyId,
        UIA_IsContentElementPropertyId, UIA_IsControlElementPropertyId,
        UIA_IsKeyboardFocusablePropertyId, UIA_NamePropertyId, UIA_PATTERN_ID, UIA_PROPERTY_ID,
        UIA_PaneControlTypeId, UiaHostProviderFromHwnd,
    };
    use windows::core::{BSTR, Error, IUnknown, Result, implement};

    #[implement(IRawElementProviderSimple)]
    pub struct WidgetUiaProvider {
        hwnd: HWND,
        widget_id: String,
        accessible_name: String,
    }

    impl WidgetUiaProvider {
        #[must_use]
        pub fn new(hwnd: HWND, widget_id: String, accessible_name: String) -> Self {
            Self {
                hwnd,
                widget_id,
                accessible_name,
            }
        }
    }

    impl IRawElementProviderSimple_Impl for WidgetUiaProvider_Impl {
        fn ProviderOptions(&self) -> Result<ProviderOptions> {
            Ok(ProviderOptions_ServerSideProvider)
        }

        fn GetPatternProvider(&self, _pattern_id: UIA_PATTERN_ID) -> Result<IUnknown> {
            // 尚無額外 Control Pattern 時回傳 S_OK + 空指標（Error::empty() 即 S_OK）
            Err(Error::empty())
        }

        fn GetPropertyValue(&self, property_id: UIA_PROPERTY_ID) -> Result<VARIANT> {
            match property_id {
                UIA_ControlTypePropertyId => Ok(VARIANT::from(UIA_PaneControlTypeId.0)),
                UIA_NamePropertyId => Ok(VARIANT::from(BSTR::from(self.accessible_name.as_str()))),
                UIA_AutomationIdPropertyId => {
                    Ok(VARIANT::from(BSTR::from(self.widget_id.as_str())))
                }
                UIA_IsContentElementPropertyId | UIA_IsControlElementPropertyId => {
                    Ok(VARIANT::from(true))
                }
                UIA_IsKeyboardFocusablePropertyId => Ok(VARIANT::from(false)),
                _ => Ok(VARIANT::default()),
            }
        }

        fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
            // SAFETY: `self.hwnd` 為存活中的小工具視窗控制代碼。
            unsafe { UiaHostProviderFromHwnd(self.hwnd) }
        }
    }
}

pub use provider_impl::WidgetUiaProvider;

/// 處理小工具視窗 `WM_GETOBJECT` 訊息：若請求者為 UI Automation Root (`UiaRootObjectId`)，
/// 回傳對應之 [`IRawElementProviderSimple`] 介面供螢幕閱讀器朗讀。
#[must_use]
pub fn handle_wm_getobject(
    hwnd: HWND,
    wparam: WPARAM,
    lparam: LPARAM,
    widget_id: &str,
    accessible_name: &str,
) -> Option<LRESULT> {
    #[allow(clippy::cast_possible_truncation)]
    let obj_id = lparam.0 as i32;
    if obj_id != UiaRootObjectId {
        return None;
    }

    let name = if accessible_name.trim().is_empty() {
        "DeskKit Widget"
    } else {
        accessible_name
    };
    let id = if widget_id.trim().is_empty() {
        "deskkit.widget"
    } else {
        widget_id
    };

    let provider: IRawElementProviderSimple =
        WidgetUiaProvider::new(hwnd, id.to_string(), name.to_string()).into();
    // SAFETY: `hwnd` 與 COM `provider` 均有效，`UiaReturnRawElementProvider` 依 UIA 規格接管回傳生命週期。
    let res = unsafe { UiaReturnRawElementProvider(hwnd, wparam, lparam, &provider) };
    Some(res)
}

/// 自 WIT 0.2 扁平 UI 節點清單組合螢幕閱讀器友善之單行無障礙摘要（去重並限制長度）。
#[must_use]
pub fn build_accessible_summary(widget_display_name: &str, nodes: &[FlatUiNode]) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let trimmed_title = widget_display_name.trim();
    if !trimmed_title.is_empty() {
        parts.push(trimmed_title);
    }

    for node in nodes {
        let Some(ref raw) = node.accessible_label else {
            continue;
        };
        let label = raw.trim();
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
}
