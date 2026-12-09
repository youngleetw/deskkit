//! 官方內建小工具：快速便條與待辦清單（對照 `MiniDock` 速記與待辦工具；對應 `BW-08`）。
//!
//! - 桌面卡片維持 macOS 極簡風格，可直接點擊每一項打勾/取消完成（零常駐文字編輯器開銷）
//! - 新增與清除待辦操作收攏於 Windows 右下角系統托盤「DeskKit 管理中心」頁面（非常駐、支援中文 IME）

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FrameContext, SemanticColor, UiNode, Widget, WidgetSize, host_kv_set, host_open_uri,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct TodoItem {
    done: bool,
    text: String,
}

/// 快速便條與待辦清單小工具。
#[derive(Debug)]
pub struct NotesWidget {
    items: Vec<TodoItem>,
}

impl Default for NotesWidget {
    fn default() -> Self {
        Self {
            items: vec![
                TodoItem {
                    done: false,
                    text: "點擊完成項目".to_string(),
                },
                TodoItem {
                    done: false,
                    text: "拖移磁吸對齊".to_string(),
                },
                TodoItem {
                    done: true,
                    text: "Win+D 桌面常駐".to_string(),
                },
            ],
        }
    }
}

impl NotesWidget {
    /// 序列化為簡潔純文字清單（`[x] ...` / `[ ] ...`）供宿主 KV 與佈局檔原子持久化。
    #[must_use]
    pub fn serialize_items(&self) -> String {
        self.items
            .iter()
            .map(|it| {
                let mark = if it.done { "[x]" } else { "[ ]" };
                format!("{mark} {}", it.text)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn load_from_lines(&mut self, raw: &str) {
        let parsed: Vec<TodoItem> = raw
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .take(12)
            .map(|line| {
                if let Some(rest) = line
                    .strip_prefix("[x] ")
                    .or_else(|| line.strip_prefix("[X] "))
                {
                    TodoItem {
                        done: true,
                        text: rest.trim().to_string(),
                    }
                } else if let Some(rest) = line.strip_prefix("[ ] ") {
                    TodoItem {
                        done: false,
                        text: rest.trim().to_string(),
                    }
                } else {
                    TodoItem {
                        done: false,
                        text: line.to_string(),
                    }
                }
            })
            .collect();
        if !parsed.is_empty() {
            self.items = parsed;
        }
    }

    fn persist(&self) {
        let payload = self.serialize_items();
        let _ = host_kv_set("notes_v1", &payload);
        let _ = host_open_uri(&format!("deskkit-action://notes/save\n{payload}"));
    }

    /// 目前項目總數。
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// 是否無任何便條項目。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

impl Widget for NotesWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.notes-todo"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        if !config.trim().is_empty() {
            self.load_from_lines(config);
        }
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        if config.trim().is_empty() {
            self.items.clear();
        } else {
            self.load_from_lines(config);
        }
        Ok(())
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        self.on_action_with_payload(action_id, None)
    }

    fn on_action_with_payload(&mut self, action_id: &str, payload: Option<&str>) -> bool {
        if action_id == "prompt_add" {
            let _ = host_open_uri("deskkit-action://notes/add");
            return false;
        }
        if action_id == "add_item" || action_id == "add_note" {
            if let Some(text) = payload.map(str::trim).filter(|s| !s.is_empty()) {
                if self.items.len() >= 12 {
                    self.items.pop();
                }
                self.items.insert(
                    0,
                    TodoItem {
                        done: false,
                        text: text.to_string(),
                    },
                );
                self.persist();
                return true;
            }
            return false;
        }
        if action_id == "clear_done" {
            let before = self.items.len();
            self.items.retain(|it| !it.done);
            if self.items.len() != before {
                self.persist();
                return true;
            }
            return false;
        }
        if let Some(idx_str) = action_id.strip_prefix("toggle:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                if let Some(item) = self.items.get_mut(idx) {
                    item.done = !item.done;
                    self.persist();
                    return true;
                }
            }
        }
        false
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let done_count = self.items.iter().filter(|it| it.done).count();
        let total = self.items.len();
        let max_visible = match ctx.size {
            WidgetSize::Small2x2 => 2,
            WidgetSize::Medium4x2 => 3,
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => 7,
        };

        // macOS 提醒事項極簡風格：圓潤清單圖示 + 向量核取圓圈，零冗長說明文字
        let mut rows = vec![UiNode::Text {
            content: format!("[checklist] {done_count}/{total}"),
            size: 12.0,
            weight: 600,
            color: SemanticColor::Accent,
            tabular_nums: true,
            ellipsis: true,
        }];

        if self.items.is_empty() {
            rows.push(UiNode::Spacer);
            rows.push(UiNode::caption("--", 13.0, true));
            rows.push(UiNode::Spacer);
        } else {
            for (idx, item) in self.items.iter().take(max_visible).enumerate() {
                let icon_name = if item.done { "check" } else { "circle" };
                rows.push(UiNode::Button {
                    action_id: format!("toggle:{idx}"),
                    label: item.text.clone(),
                    icon: Some(icon_name.to_string()),
                });
            }
        }

        UiNode::VStack {
            gap: 6.0,
            padding: 16.0,
            children: rows,
        }
    }
}

deskkit_sdk::export_widget!(NotesWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::ThemeMode;

    use super::*;

    #[test]
    fn adds_toggles_and_clears_notes_items() {
        let mut w = NotesWidget::default();
        assert!(w.on_init("[ ] 買牛奶\n[x] 寄信").is_ok());
        assert_eq!(w.len(), 2);

        assert!(w.on_action_with_payload("add_item", Some("完成 DeskKit 壓測")));
        assert_eq!(w.len(), 3);

        assert!(w.on_action("toggle:0"));
        assert!(w.on_action("clear_done"));
        assert_eq!(w.len(), 1);
        assert!(w.serialize_items().contains("買牛奶"));

        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        assert!(matches!(w.on_render(&ctx), UiNode::VStack { .. }));
    }
}
