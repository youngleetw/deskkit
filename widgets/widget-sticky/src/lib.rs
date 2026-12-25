//! 小工具 `com.deskkit.sticky`：便條紙。
//!
//! 文字只存在這張卡片自己的資料（KV），不寫進設定、不隨版面匯出，也不寫進記錄檔。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

mod layout;
mod notes;
#[cfg(test)]
mod tests;
mod wrap;

use deskkit_sdk::time::{config_pairs, parse_host_tz};
use deskkit_sdk::{
    FlatUiNode, FrameContext, UiNode, Widget, card_prompt_uri, host_kv_get, host_kv_set,
    host_open_uri,
};

use notes::{Board, Tint};

/// 套件識別碼。
pub const PACKAGE_ID: &str = "com.deskkit.sticky";
/// 內容在 KV 中的鍵。
const NOTES_KV_KEY: &str = "sticky_v1";
/// 示意內容的設定鍵：只在記憶體使用，不寫進 KV。
const PREVIEW_KEY: &str = "sticky_preview_state";

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0))
}

/// 便條紙小工具。
#[derive(Debug, Default)]
pub struct StickyWidget {
    board: Board,
    /// 本機時差（分鐘）
    offset_min: i32,
    /// 正在畫示意內容
    preview: bool,
}

impl StickyWidget {
    fn read(&mut self, config: &str) {
        if let Some(offset) = parse_host_tz(config) {
            self.offset_min = offset;
        }
        let mut changed = false;
        for (key, value) in config_pairs(config) {
            match key {
                "color" => {
                    if let Some(tint) = Tint::parse(value) {
                        changed |= self.board.choose(tint);
                    }
                }
                PREVIEW_KEY => {
                    self.preview = true;
                    self.board = self.board.sample(&value.replace("\\n", "\n"));
                }
                _ => {}
            }
        }
        if changed {
            self.save();
        }
    }

    fn save(&self) {
        if !self.preview {
            let _ = host_kv_set(NOTES_KV_KEY, &self.board.to_wire());
        }
    }

    /// 請宿主開啟輸入框。
    fn ask(action: &str, initial: &str) {
        let _ = host_open_uri(&card_prompt_uri(action, initial));
    }
}

impl Widget for StickyWidget {
    fn id(&self) -> &'static str {
        PACKAGE_ID
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        if let Some(saved) = host_kv_get(NOTES_KV_KEY) {
            self.board = Board::from_wire(&saved);
        }
        self.read(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.read(config);
        Ok(())
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        self.on_action_with_payload(action_id, None)
    }

    fn on_action_with_payload(&mut self, action_id: &str, payload: Option<&str>) -> bool {
        let now = now_ms();
        let changed = match (action_id, payload) {
            ("edit", Some(text)) => self.board.write(text, now),
            ("add", Some(text)) => self.board.add(text, now),
            ("ask_edit", _) => {
                Self::ask("edit", self.board.shown().map_or("", |note| &note.text));
                false
            }
            ("ask_add", _) => {
                if !self.board.is_full() {
                    Self::ask("add", "");
                }
                false
            }
            ("color", _) => self.board.next_tint(),
            ("next", _) => self.board.next(),
            ("delete", _) => self.board.delete(),
            _ => action_id
                .strip_prefix("show:")
                .and_then(|at| at.parse().ok())
                .is_some_and(|at| self.board.show(at)),
        };
        if changed {
            self.save();
        }
        changed
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        layout::card(ctx.size, &self.board, self.offset_min)
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut nodes = self.on_render(ctx).to_flat_nodes();
        layout::finish(ctx.size, &mut nodes);
        nodes
    }
}

deskkit_sdk::export_widget!(StickyWidget);
