//! 小工具 `com.deskkit.album`：相簿。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{FrameContext, SemanticColor, UiNode, Widget};

/// 套件識別碼。
pub const PACKAGE_ID: &str = "com.deskkit.album";

/// 相簿小工具。
#[derive(Debug, Default)]
pub struct AlbumWidget;

impl Widget for AlbumWidget {
    fn id(&self) -> &'static str {
        PACKAGE_ID
    }

    fn on_init(&mut self, _config: &str) -> Result<(), String> {
        Ok(())
    }

    fn on_render(&self, _ctx: &FrameContext) -> UiNode {
        UiNode::Text {
            content: "相簿".to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Secondary,
            tabular_nums: false,
            ellipsis: true,
        }
    }
}

deskkit_sdk::export_widget!(AlbumWidget);
