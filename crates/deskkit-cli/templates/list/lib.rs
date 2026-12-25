//! 清單型小工具：項目由使用者在設定裡填，點一下打勾。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use std::collections::BTreeSet;

use deskkit_sdk::time::config_pairs;
use deskkit_sdk::{
    CARD_GAP_DIP, CARD_GAP_TIGHT_DIP, FrameContext, SemanticColor, UiNode, Widget, WidgetSize,
    host_kv_get, host_kv_set,
};

/// 最多幾項。
const MAX_ITEMS: usize = 8;
/// 已打勾項目的鍵值儲存鍵；每行一項。
const DONE_KEY: &str = "done";
/// 打勾動作的前綴，後面接項目的順序。
const TOGGLE: &str = "toggle:";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Style {
    #[default]
    Rows,
    Progress,
}

#[derive(Debug, Default)]
pub struct ListWidget {
    style: Style,
    items: Vec<String>,
    done: BTreeSet<String>,
}

impl ListWidget {
    fn apply_config(&mut self, config: &str) {
        for (key, value) in config_pairs(config) {
            match key {
                "display_style" => {
                    self.style = if value == "progress" {
                        Style::Progress
                    } else {
                        Style::Rows
                    };
                }
                "items" => {
                    self.items.clear();
                    for item in value.split([',', '，', '、']).map(str::trim) {
                        // 以文字記住打勾狀態，重複的項目只留一個
                        if !item.is_empty() && !self.items.iter().any(|known| known == item) {
                            self.items.push(item.to_string());
                        }
                    }
                    self.items.truncate(MAX_ITEMS);
                }
                // 不認得的鍵一律忽略：宿主可能附加自己的鍵
                _ => {}
            }
        }
    }

    fn done_count(&self) -> usize {
        self.items.iter().filter(|i| self.done.contains(*i)).count()
    }

    fn row(&self, index: usize, item: &str) -> UiNode {
        let done = self.done.contains(item);
        UiNode::HStack {
            gap: CARD_GAP_DIP,
            padding: 0.0,
            children: vec![
                UiNode::Button {
                    action_id: format!("{TOGGLE}{index}"),
                    label: String::new(),
                    icon: Some(if done { "check" } else { "circle" }.to_string()),
                }
                .with_width(28.0),
                UiNode::Text {
                    content: item.to_string(),
                    size: 14.0,
                    weight: 500,
                    color: if done {
                        SemanticColor::Secondary
                    } else {
                        SemanticColor::Primary
                    },
                    tabular_nums: false,
                    ellipsis: true,
                },
                // 把文字推到左邊：沒有它，兩個元件會分別靠兩側
                UiNode::Spacer,
            ],
        }
    }

    /// 還沒打勾的排前面，順序不變。
    fn ordered(&self) -> impl Iterator<Item = (usize, &String)> {
        let of = |done: bool| {
            self.items
                .iter()
                .enumerate()
                .filter(move |(_, item)| self.done.contains(*item) == done)
        };
        of(false).chain(of(true))
    }

    fn empty() -> Vec<UiNode> {
        vec![
            UiNode::Spacer,
            UiNode::text("還沒有項目", 14.0, false),
            UiNode::caption("在設定裡填寫", 12.0, false),
            UiNode::Spacer,
        ]
    }
}

impl Widget for ListWidget {
    fn id(&self) -> &'static str {
        "{{ID}}"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.done = host_kv_get(DONE_KEY)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect();
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        let Some(item) = action_id
            .strip_prefix(TOGGLE)
            .and_then(|index| index.parse::<usize>().ok())
            .and_then(|index| self.items.get(index))
        else {
            return false;
        };
        if !self.done.remove(item) {
            self.done.insert(item.clone());
        }
        // 只記住還在清單上的項目，儲存內容不會越來越大
        let items = &self.items;
        self.done.retain(|known| items.contains(known));
        let wire: Vec<&str> = self.done.iter().map(String::as_str).collect();
        let _ = host_kv_set(DONE_KEY, &wire.join("\n"));
        true
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let total = self.items.len();
        let done = self.done_count();
        let count = format!("{done}/{total}");
        let children = if total == 0 {
            Self::empty()
        } else if self.style == Style::Progress {
            #[allow(clippy::cast_precision_loss)]
            let ratio = done as f32 / total as f32;
            let mut children = vec![UiNode::RingGauge {
                label: "完成".to_string(),
                ratio,
                value_text: count,
                color: SemanticColor::Success,
            }];
            if ctx.size == WidgetSize::Large4x4 {
                children.extend(self.ordered().take(3).map(|(i, item)| self.row(i, item)));
            }
            children
        } else {
            let shown = match ctx.size {
                WidgetSize::Large4x4 => MAX_ITEMS,
                _ => 3,
            };
            let mut children: Vec<UiNode> = self
                .ordered()
                .take(shown)
                .map(|(i, item)| self.row(i, item))
                .collect();
            children.push(UiNode::Spacer);
            children.push(UiNode::caption(format!("完成 {count}"), 12.0, true));
            children
        };
        UiNode::VStack {
            gap: CARD_GAP_TIGHT_DIP,
            padding: ctx.size.card_padding(),
            children,
        }
    }
}

deskkit_sdk::export_widget!(ListWidget);

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_sdk::{ThemeMode, WidgetManifest};

    fn widget(config: &str) -> ListWidget {
        let mut widget = ListWidget::default();
        widget.on_init(config).expect("init");
        widget
    }

    fn drawn(widget: &ListWidget, size: WidgetSize) -> String {
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        format!("{:?}", widget.on_render(&ctx))
    }

    #[test]
    fn the_manifest_is_valid_and_has_the_same_id() {
        let manifest =
            WidgetManifest::from_toml_str(include_str!("../manifest.toml")).expect("manifest");
        assert_eq!(manifest.widget.id, ListWidget::default().id());
    }

    #[test]
    fn items_are_trimmed_deduplicated_and_limited() {
        let w = widget("items = 澆花, 運動，澆花、,1,2,3,4,5,6,7,8");
        assert_eq!(w.items.len(), MAX_ITEMS);
        assert_eq!(&w.items[..2], ["澆花", "運動"]);
    }

    #[test]
    fn tapping_toggles_and_unknown_actions_do_nothing() {
        let mut w = widget("items = a,b");
        assert!(w.on_action("toggle:1"));
        assert_eq!(w.done_count(), 1);
        assert_eq!(w.ordered().next().map(|(i, _)| i), Some(0));
        assert!(w.on_action("toggle:1"));
        assert_eq!(w.done_count(), 0);
        assert!(!w.on_action("toggle:9"));
        assert!(!w.on_action("other"));
    }

    #[test]
    fn every_size_and_style_has_content_and_an_empty_state() {
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
        ] {
            for style in ["rows", "progress"] {
                let empty = widget(&format!("display_style = {style}"));
                assert!(drawn(&empty, size).contains("還沒有項目"));
                let full = widget(&format!("display_style = {style}\nitems = a,b,c"));
                assert!(drawn(&full, size).contains("0/3"), "{style} {size:?}");
            }
        }
    }
}
