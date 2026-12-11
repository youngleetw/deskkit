//! 官方內建小工具：快速便條與待辦清單（對照 `MiniDock` 速記與待辦工具；對應 `BW-08`）。
//!
//! - 桌面卡片採 Apple 提醒事項式純列（圓形勾選圖示 + 文字），可直接點擊勾選/取消完成；已完成項目以次要色呈現
//! - 新增與清除待辦操作收攏於 Windows 右下角系統托盤「DeskKit 管理中心」頁面（非常駐、支援中文 IME）

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    AlignMode, FlatNodeKind, FlatUiNode, FrameContext, SemanticColor, UiNode, Widget, WidgetSize,
    host_kv_set, host_open_uri,
};

/// 雙欄並排時單欄文字可用寬度（全形字數）：4×2 / 4×4 半欄約 144 DIP，
/// 扣除 24 DIP 勾選圈與 8 DIP 間距後約可容納 8 個全形字。
const NARROW_BUDGET: f32 = 8.0;
/// 4×4 / 6×4 單欄最多顯示的列數。
const TALL_ROWS: usize = 7;
/// 4×4 / 6×4 列數寬鬆（含「新增項目」列不超過 5 列）時的列間距 (DIP)：
/// 30 DIP 列高 + 18 DIP 間距 = 48 DIP 列距。
const ROOMY_ROW_GAP: f32 = 18.0;
/// 6 列時的列間距 (DIP)：44 DIP 列距，六列仍放得進卡片。
const MEDIUM_ROW_GAP: f32 = 14.0;
/// 7 列（單欄上限）或雙欄並排時的列間距 (DIP)。
const TALL_ROW_GAP: f32 = 8.0;
/// 採用寬鬆列距的最多列數。
const ROOMY_ROWS: usize = 5;
/// 清單末尾「新增項目」鈕與標題列「+」鈕共用的動作識別碼。
const ADD_ACTION: &str = "prompt_add";
/// 6×4 項目數不超過此值時維持單欄，超過才分為左右兩欄。
const WIDE_SINGLE_COLUMN_MAX: usize = 5;
/// 6×4 雙欄時單欄最多列數。
const WIDE_COLUMN_ROWS: usize = 6;
/// 6×4 半欄約 232 DIP、15 DIP 字級時的單欄文字可用寬度（全形字數）。
const WIDE_BUDGET: f32 = 12.5;
/// 列數寬鬆時的項目字級 (DIP)。
const ROOMY_TEXT_SIZE: f32 = 15.0;
/// 列數緊湊時的項目字級 (DIP)。
const COMPACT_TEXT_SIZE: f32 = 13.0;

#[derive(Debug, Clone, PartialEq, Eq)]
struct TodoItem {
    done: bool,
    text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotesStyle {
    Checklist,
    CompactGrid,
    FocusTop,
}

/// 快速便條與待辦清單小工具。
#[derive(Debug)]
pub struct NotesWidget {
    items: Vec<TodoItem>,
    style: NotesStyle,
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
            style: NotesStyle::Checklist,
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

    /// 單列待辦：圓形勾選圖示鈕 + 純文字（已完成項目以次要色呈現）。
    ///
    /// `text_budget` 為雙欄並排時單欄可用的文字寬度（以全形字數計）；超過時預先截短，
    /// 讓左右欄的內容寬度都不超過半張卡片，右欄才不會被左欄的長文字擠壓。
    fn item_row(idx: usize, item: &TodoItem, text_budget: Option<f32>, size: f32) -> UiNode {
        let content = text_budget.map_or_else(
            || item.text.clone(),
            |budget| Self::truncate_to_width(&item.text, budget),
        );
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                UiNode::Button {
                    action_id: format!("toggle:{idx}"),
                    label: String::new(),
                    icon: Some(if item.done { "check" } else { "circle" }.to_string()),
                },
                // 文字放在單欄格線內：只取用勾選鈕以外的剩餘寬度，過長時自行省略而不擠壓勾選鈕
                UiNode::Grid {
                    columns: 1,
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![UiNode::Text {
                        content,
                        size,
                        weight: if item.done { 400 } else { 500 },
                        color: if item.done {
                            SemanticColor::Secondary
                        } else {
                            SemanticColor::Primary
                        },
                        tabular_nums: false,
                        ellipsis: true,
                    }],
                },
            ],
        }
    }

    /// 依估算字寬（全形字 1、半形字約 0.56）將文字截短至 `budget` 個全形字寬，超出時以「…」結尾。
    fn truncate_to_width(text: &str, budget: f32) -> String {
        let width_of = |ch: char| if ch.is_ascii() { 0.56_f32 } else { 1.0_f32 };
        let total: f32 = text.chars().map(width_of).sum();
        if total <= budget {
            return text.to_string();
        }
        let mut used = 1.0_f32;
        let mut out = String::new();
        for ch in text.chars() {
            used += width_of(ch);
            if used > budget {
                break;
            }
            out.push(ch);
        }
        out.push('…');
        out
    }

    /// 將項目轉為一欄的列節點；超過 `cap` 列時最後一列改為「+N」提示。
    fn column_rows(
        entries: &[(usize, &TodoItem)],
        cap: usize,
        text_budget: Option<f32>,
        size: f32,
    ) -> Vec<UiNode> {
        let mut rows = Vec::with_capacity(cap + 1);
        let shown = if entries.len() > cap {
            cap.saturating_sub(1)
        } else {
            entries.len()
        };
        for (idx, item) in entries.iter().take(shown) {
            rows.push(Self::item_row(*idx, item, text_budget, size));
        }
        if entries.len() > shown {
            rows.push(UiNode::caption(
                format!("+{}", entries.len() - shown),
                11.0,
                true,
            ));
        }
        rows
    }

    /// 單欄清單（頂對齊）。
    fn list_column(entries: &[(usize, &TodoItem)], cap: usize, gap: f32, size: f32) -> UiNode {
        UiNode::VStack {
            gap,
            padding: 0.0,
            children: Self::column_rows(entries, cap, None, size),
        }
    }

    /// 清單末尾的「新增項目」列：點擊後與標題列「+」鈕相同，開啟新增輸入框。
    ///
    /// 包在橫列內並以彈性間隔收尾，按鈕只佔內容寬度、不被直欄拉成整列寬。
    fn add_row() -> UiNode {
        UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![
                UiNode::Button {
                    action_id: ADD_ACTION.to_string(),
                    label: "新增項目".to_string(),
                    icon: Some("plus".to_string()),
                },
                UiNode::Spacer,
            ],
        }
    }

    /// 4×4 / 6×4 單欄清單：項目之後接「新增項目」列（還有空列時），列距與字級依總列數決定。
    ///
    /// 列數少時放大列距與字級，把卡片高度用在內容上，而不是三列之後留下大片空白。
    fn tall_list(entries: &[(usize, &TodoItem)], cap: usize) -> UiNode {
        let mut rows = Self::column_rows(entries, cap, None, Self::tall_text_size(entries.len()));
        if entries.len() < cap {
            rows.push(Self::add_row());
        }
        UiNode::VStack {
            gap: Self::tall_row_gap(rows.len()),
            padding: 0.0,
            children: rows,
        }
    }

    /// 4×4 / 6×4 單欄的列間距：5 列以內 48 DIP 列距、6 列 44 DIP、7 列收緊到放得進卡片。
    fn tall_row_gap(rows: usize) -> f32 {
        if rows <= ROOMY_ROWS {
            ROOMY_ROW_GAP
        } else if rows == ROOMY_ROWS + 1 {
            MEDIUM_ROW_GAP
        } else {
            TALL_ROW_GAP
        }
    }

    /// 左右兩欄並排（兩欄皆為直欄，等高並頂端對齊）。
    fn two_columns(left: Vec<UiNode>, right: Vec<UiNode>, gap: f32) -> UiNode {
        UiNode::HStack {
            gap: 16.0,
            padding: 0.0,
            children: vec![
                UiNode::VStack {
                    gap,
                    padding: 0.0,
                    children: left,
                },
                UiNode::VStack {
                    gap,
                    padding: 0.0,
                    children: right,
                },
            ],
        }
    }

    /// 4×4 / 6×4 的項目字級：項目不超過 5 筆時放大為 15 DIP。
    fn tall_text_size(rows: usize) -> f32 {
        if rows <= WIDE_SINGLE_COLUMN_MAX {
            ROOMY_TEXT_SIZE
        } else {
            COMPACT_TEXT_SIZE
        }
    }

    /// 標題列右側「N 項已完成」說明（12 DIP 次要色）。
    ///
    /// 與一個 13 DIP 的空白文字同列，墊成與標題同高的一格：
    /// 標題列頂端對齊時，說明仍與標題文字垂直置中。
    fn done_caption(done: usize) -> UiNode {
        UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![
                UiNode::Text {
                    content: format!("{done} 項已完成"),
                    size: 12.0,
                    weight: 400,
                    color: SemanticColor::Secondary,
                    tabular_nums: true,
                    ellipsis: false,
                },
                UiNode::caption("", 13.0, false),
            ],
        }
    }

    /// 依序流入左右兩欄（左欄先排滿 `left_rows` 列後接右欄；右欄放不下時以「+N」提示）。
    fn flow_two_columns(
        entries: &[(usize, &TodoItem)],
        left_rows: usize,
        gap: f32,
        text_budget: f32,
        size: f32,
    ) -> UiNode {
        Self::flow_two_columns_with(entries, left_rows, gap, text_budget, size, false)
    }

    /// 同 [`Self::flow_two_columns`]；`add_row` 為真且右欄還有空列時，在右欄末尾接「新增項目」列。
    fn flow_two_columns_with(
        entries: &[(usize, &TodoItem)],
        left_rows: usize,
        gap: f32,
        text_budget: f32,
        size: f32,
        add_row: bool,
    ) -> UiNode {
        let split = entries.len().min(left_rows);
        let mut right = Self::column_rows(&entries[split..], left_rows, Some(text_budget), size);
        if add_row && right.len() < left_rows {
            right.push(Self::add_row());
        }
        Self::two_columns(
            Self::column_rows(&entries[..split], left_rows, Some(text_budget), size),
            right,
            gap,
        )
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
        if action_id == ADD_ACTION {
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
        if action_id == "cycle_style" {
            self.style = match self.style {
                NotesStyle::Checklist => NotesStyle::CompactGrid,
                NotesStyle::CompactGrid => NotesStyle::FocusTop,
                NotesStyle::FocusTop => NotesStyle::Checklist,
            };
            return true;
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

    /// 標題列（標題文字 + 右上「+」鈕）改為頂端對齊：標題文字不被按鈕高度往下推，
    /// 與沒有按鈕的卡片標題同高。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        let root = flat.first().map(|n| n.id);
        if let Some(header) = flat
            .iter_mut()
            .find(|n| root.is_some() && n.parent == root && matches!(n.kind, FlatNodeKind::HStack))
        {
            header.style.align = AlignMode::Start;
        }
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        // 未完成在前、已完成在後（保留原始索引供勾選動作使用）
        let pending: Vec<(usize, &TodoItem)> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| !it.done)
            .collect();
        let done: Vec<(usize, &TodoItem)> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.done)
            .collect();
        let ordered: Vec<(usize, &TodoItem)> = if self.style == NotesStyle::FocusTop {
            pending.clone()
        } else {
            pending.iter().chain(done.iter()).copied().collect()
        };

        let summary = if self.items.is_empty() {
            "沒有待辦".to_string()
        } else if pending.is_empty() {
            "全部完成".to_string()
        } else {
            format!("{} 項待辦", pending.len())
        };
        let mut header_children = vec![
            UiNode::Text {
                content: summary,
                size: 13.0,
                weight: 600,
                color: SemanticColor::Primary,
                tabular_nums: true,
                ellipsis: true,
            },
            UiNode::Spacer,
        ];
        let tall = matches!(ctx.size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4);
        // 4×4 / 6×4：已完成數收在標題列右側（「+」鈕左邊），不孤懸於卡片底部
        if tall && !done.is_empty() {
            header_children.push(Self::done_caption(done.len()));
        }
        header_children.push(UiNode::Button {
            action_id: ADD_ACTION.to_string(),
            label: String::new(),
            icon: Some("plus".to_string()),
        });
        let header = UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: header_children,
        };

        UiNode::VStack {
            gap: if tall { 8.0 } else { 2.0 },
            padding: 16.0,
            children: vec![header, self.body(ctx.size, &ordered)],
        }
    }
}

impl NotesWidget {
    /// 依尺寸與樣式排出清單主體。
    fn body(&self, size: WidgetSize, ordered: &[(usize, &TodoItem)]) -> UiNode {
        let grid_style = self.style == NotesStyle::CompactGrid;
        let count = ordered.len();
        match size {
            WidgetSize::Small2x2 => Self::list_column(ordered, 3, 2.0, COMPACT_TEXT_SIZE),
            WidgetSize::Medium4x2 => {
                if grid_style || count > 3 {
                    Self::flow_two_columns(ordered, 3, 2.0, NARROW_BUDGET, COMPACT_TEXT_SIZE)
                } else {
                    Self::list_column(ordered, 3, 2.0, COMPACT_TEXT_SIZE)
                }
            }
            WidgetSize::Large4x4 => {
                if grid_style {
                    Self::flow_two_columns(
                        ordered,
                        TALL_ROWS,
                        TALL_ROW_GAP,
                        NARROW_BUDGET,
                        COMPACT_TEXT_SIZE,
                    )
                } else {
                    // 由上往下排，末尾接「新增項目」列；列數少時放大列距
                    Self::tall_list(ordered, TALL_ROWS)
                }
            }
            WidgetSize::XLarge6x4 => {
                if count <= WIDE_SINGLE_COLUMN_MAX {
                    // 項目少：單欄大字，末尾接「新增項目」列（最多 6 列）
                    Self::tall_list(ordered, WIDE_SINGLE_COLUMN_MAX + 1)
                } else {
                    // 項目多：先排滿左欄再接右欄
                    let left_rows = count
                        .div_ceil(2)
                        .clamp(WIDE_SINGLE_COLUMN_MAX, WIDE_COLUMN_ROWS);
                    Self::flow_two_columns_with(
                        ordered,
                        left_rows,
                        TALL_ROW_GAP,
                        WIDE_BUDGET,
                        ROOMY_TEXT_SIZE,
                        true,
                    )
                }
            }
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

    fn texts(flat: &[deskkit_sdk::FlatUiNode]) -> Vec<(String, SemanticColor)> {
        flat.iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Text { content, color, .. } => Some((content.clone(), *color)),
                _ => None,
            })
            .collect()
    }

    fn actions(flat: &[deskkit_sdk::FlatUiNode]) -> Vec<String> {
        flat.iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Button { action_id, .. } => Some(action_id.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn renders_plain_rows_with_overflow_hint_and_state_columns() {
        let mut w = NotesWidget::default();
        assert!(
            w.on_init("[x] 寄信\n[ ] 買牛奶\n[ ] 繳電費\n[ ] 訂車票\n[ ] 回覆郵件")
                .is_ok()
        );

        // 2x2：未完成優先，只放得下兩列時以「+N」提示其餘項目
        let small = FrameContext::for_size(WidgetSize::Small2x2, ThemeMode::Dark, 1.0);
        let flat = w.on_render(&small).to_flat_nodes();
        let small_texts = texts(&flat);
        assert_eq!(
            small_texts[0],
            ("4 項待辦".to_string(), SemanticColor::Primary)
        );
        assert!(small_texts.contains(&("+3".to_string(), SemanticColor::Secondary)));
        assert_eq!(actions(&flat), ["prompt_add", "toggle:1", "toggle:2"]);
        // 勾選鈕為純圖示，文字是獨立的純文字節點
        assert!(flat.iter().all(|n| match &n.kind {
            FlatNodeKind::Button {
                action_id,
                label,
                icon,
            } => action_id == "prompt_add" || (label.is_empty() && icon.is_some()),
            _ => true,
        }));

        // 6x4：5 項以內維持單欄，未完成在前、已完成（次要色）在後
        let xl = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        let xl_flat = w.on_render(&xl).to_flat_nodes();
        let xl_texts = texts(&xl_flat);
        assert!(xl_texts.contains(&("寄信".to_string(), SemanticColor::Secondary)));
        assert!(xl_texts.contains(&("買牛奶".to_string(), SemanticColor::Primary)));
        assert_eq!(columns_of(&xl_flat).len(), 1);
        assert_eq!(
            actions(&xl_flat),
            [
                "prompt_add",
                "toggle:1",
                "toggle:2",
                "toggle:3",
                "toggle:4",
                "toggle:0",
                "prompt_add"
            ]
        );
        // 末尾的「新增項目」鈕帶 plus 圖示，與標題列「+」鈕觸發同一個動作
        assert!(matches!(
            &xl_flat.last().map(|n| &n.kind),
            Some(FlatNodeKind::Spacer)
        ));
        assert!(xl_flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Button { action_id, label, icon }
                if action_id == "prompt_add"
                    && label == "新增項目"
                    && icon.as_deref() == Some("plus")
        )));

        // 雙欄並排時過長文字預先截短，避免擠壓另一欄
        assert_eq!(NotesWidget::truncate_to_width("買牛奶", 6.5), "買牛奶");
        assert_eq!(
            NotesWidget::truncate_to_width("預約牙醫回診時間並確認保險", 6.5),
            "預約牙醫回…"
        );
    }

    /// 清單欄（根節點以外的直欄）及其列數。
    fn columns_of(flat: &[deskkit_sdk::FlatUiNode]) -> Vec<usize> {
        flat.iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::VStack) && n.parent.is_some())
            .map(|col| flat.iter().filter(|n| n.parent == Some(col.id)).count())
            .collect()
    }

    fn item_sizes(flat: &[deskkit_sdk::FlatUiNode]) -> Vec<f32> {
        flat.iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Text { size, weight, .. } if *weight != 600 => Some(*size),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn tall_sizes_use_roomy_row_pitch_and_show_done_count_in_header() {
        let mut w = NotesWidget::default();
        assert!(
            w.on_init(
                "[x] 寄信
[x] 買牛奶
[x] 繳電費"
            )
            .is_ok()
        );

        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let flat = w.on_render(&ctx).to_flat_nodes();
            // 已完成數位於標題列：標題之後、「+」鈕之前，且不再出現在卡片底部
            let all = texts(&flat);
            assert_eq!(all[1], ("3 項已完成".to_string(), SemanticColor::Secondary));
            assert_ne!(all.last(), Some(&all[1]));
            let done_idx = flat.iter().position(
                |n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "3 項已完成"),
            );
            let plus_idx = flat.iter().position(
                |n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == "prompt_add"),
            );
            assert!(done_idx < plus_idx);
            // 完成數包在與標題同高的一格內，該格與「+」鈕同在標題列
            let done_slot = flat[done_idx.unwrap()].parent;
            assert_eq!(
                flat.iter()
                    .find(|n| Some(n.id) == done_slot)
                    .and_then(|n| n.parent),
                flat[plus_idx.unwrap()].parent
            );
            // 5 列以內採 48 DIP 列距（30 DIP 列高 + 18 DIP 間距）
            assert!(
                flat.iter()
                    .filter(|n| matches!(n.kind, FlatNodeKind::VStack) && n.parent.is_some())
                    .all(|n| (n.style.gap - ROOMY_ROW_GAP).abs() < 0.01)
            );
            // 3 項：單欄、15 DIP 字級，末尾多一列「新增項目」
            assert_eq!(columns_of(&flat), [4]);
            assert_eq!(item_sizes(&flat), [12.0, 13.0, 15.0, 15.0, 15.0]);
            assert_eq!(
                actions(&flat).last().map(String::as_str),
                Some("prompt_add")
            );
        }

        // 列數越多列距越緊，7 列仍放得進 4x4；滿 7 筆時不再附「新增項目」列
        assert!((NotesWidget::tall_row_gap(6) - MEDIUM_ROW_GAP).abs() < 0.01);
        assert!((NotesWidget::tall_row_gap(7) - TALL_ROW_GAP).abs() < 0.01);
        let seven = (1..=7)
            .map(|i| format!("[ ] 項目 {i}"))
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        assert!(w.on_init(&seven).is_ok());
        let large = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        let large_flat = w.on_render(&large).to_flat_nodes();
        assert_eq!(columns_of(&large_flat), [7]);
        assert_eq!(
            actions(&large_flat)
                .iter()
                .filter(|a| *a == "prompt_add")
                .count(),
            1
        );

        // 6x4 超過 5 項才分欄，且先排滿左欄
        let xl = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        assert!(
            w.on_init(
                "[ ] 一
[ ] 二
[ ] 三
[ ] 四
[ ] 五
[ ] 六"
            )
            .is_ok()
        );
        // 右欄還有空列：末尾接「新增項目」列
        assert_eq!(columns_of(&w.on_render(&xl).to_flat_nodes()), [5, 2]);
        let twelve = (1..=12)
            .map(|i| format!("[ ] 項目 {i}"))
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        assert!(w.on_init(&twelve).is_ok());
        assert_eq!(columns_of(&w.on_render(&xl).to_flat_nodes()), [6, 6]);

        // 2x2 / 4x2 不顯示完成數
        assert!(w.on_init("[x] 寄信").is_ok());
        let small = FrameContext::for_size(WidgetSize::Small2x2, ThemeMode::Dark, 1.0);
        assert!(
            texts(&w.on_render(&small).to_flat_nodes())
                .iter()
                .all(|(t, _)| !t.ends_with("項已完成"))
        );
    }

    #[test]
    fn medium_never_emits_rows_that_do_not_fit_and_header_is_top_aligned() {
        // 4x2 內容高度 128 DIP：標題列 30 + 三列（28 DIP 列高、2 DIP 間距）剛好放滿，
        // 第四列與「新增項目」鈕都放不下，不得輸出任何節點
        for count in 0..=12_usize {
            let mut w = NotesWidget::default();
            let lines = (1..=count)
                .map(|i| format!("[ ] 項目 {i}"))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(w.on_config_changed(&lines).is_ok());
            assert_eq!(w.len(), count);
            for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
                let flat = w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Light, 1.0));
                // 根節點之下只有標題列與清單主體
                let top: Vec<_> = flat.iter().filter(|n| n.parent == Some(0)).collect();
                assert_eq!(top.len(), 2, "{size:?} {count}");
                // 標題列頂端對齊（標題不被 30 DIP 高的「+」鈕往下推）
                assert!(matches!(top[0].kind, FlatNodeKind::HStack));
                assert_eq!(top[0].style.align, AlignMode::Start);
                // 每一欄最多三列；卡面上除了標題列的「+」之外沒有其他新增鈕
                assert!(columns_of(&flat).iter().all(|rows| *rows <= 3));
                assert!(
                    flat.iter()
                        .filter(|n| matches!(n.kind, FlatNodeKind::Button { .. }))
                        .all(|n| matches!(
                            &n.kind,
                            FlatNodeKind::Button { action_id, label, .. }
                                if label.is_empty()
                                    && (action_id == ADD_ACTION || action_id.starts_with("toggle:"))
                        ))
                );
                let toggles = flat
                    .iter()
                    .filter(|n| matches!(
                        &n.kind,
                        FlatNodeKind::Button { action_id, .. } if action_id.starts_with("toggle:")
                    ))
                    .count();
                let limit = if size == WidgetSize::Medium4x2 { 6 } else { 3 };
                assert!(toggles <= limit, "{size:?} {count}: {toggles}");
            }
        }
    }
}
