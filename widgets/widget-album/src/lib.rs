//! 小工具 `com.deskkit.album`：相簿。
//!
//! 照片由宿主讀取與繪製：小工具只排出照片的位置、日期與按鈕，拿不到檔名、路徑與像素。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

mod layout;
mod states;
#[cfg(test)]
mod tests;

use deskkit_sdk::{FlatUiNode, FrameContext, UiNode, Widget, host_open_uri};

use states::AlbumState;

/// 套件識別碼。
pub const PACKAGE_ID: &str = "com.deskkit.album";

/// 使用者的設定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Settings {
    collage: bool,
    show_date: bool,
    /// 只手動換片：暫停沒有意義
    manual: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            collage: true,
            show_date: false,
            manual: false,
        }
    }
}

/// 相簿小工具。
#[derive(Debug, Default)]
pub struct AlbumWidget {
    settings: Settings,
    /// 宿主附加的狀態；還沒收到時只畫圖示
    state: Option<AlbumState>,
}

impl AlbumWidget {
    fn read(&mut self, config: &str) {
        for (key, value) in config.lines().filter_map(|line| line.split_once('=')) {
            let value = value.trim();
            match key.trim() {
                "layout" => self.settings.collage = value != "single",
                "show_date" => self.settings.show_date = matches!(value, "true" | "1"),
                "interval" => self.settings.manual = value == "manual",
                states::STATE_KEY => self.state = AlbumState::parse(value),
                _ => {}
            }
        }
    }
}

impl Widget for AlbumWidget {
    fn id(&self) -> &'static str {
        PACKAGE_ID
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.read(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.read(config);
        Ok(())
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        layout::card(ctx.size, self.settings, self.state.as_ref())
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut nodes = self.on_render(ctx).to_flat_nodes();
        layout::finish(&mut nodes);
        nodes
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        let verb = match action_id {
            "next" => "next",
            "prev" => "prev",
            "toggle" | "resume" => "toggle",
            "pick" => "pick-folder",
            "rescan" => "rescan",
            _ => return false,
        };
        // 結果由宿主寫回狀態，不在這裡重繪
        let _ = host_open_uri(&format!("deskkit-action://album/{verb}"));
        false
    }
}

deskkit_sdk::export_widget!(AlbumWidget);
