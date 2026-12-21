//! 官方內建小工具：啟動器（把常用的 App、資料夾與網址釘成整齊的圖示網格，點一下就開啟）。
//!
//! 項目寫在設定 `item_1` … `item_16`（`名稱 | 目標` 或只有目標），格式規則與宿主共用
//! `deskkit_sdk::launcher`。點擊圖示時小工具只請宿主「開啟第 N 個項目」，實際目標由宿主
//! 從使用者的設定檔讀取並再驗證一次，沙盒無法指定任意路徑或網址。
//!
//! 圖示磚是中性的霜玻璃底與字母或字符；App、資料夾與文件的真實系統圖示由宿主依圖示磚的
//! 動作識別碼（`open:N`）畫在同一個位置（沙盒碰不到檔案系統，也看不到圖示）。
//! 項目比格子多時，最後一格是「其他 N 個」，點了在管理中心開啟這個啟動器的設定。
//! 畫面只隨設定改變，不需要任何週期性重繪。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::launcher::{self, LauncherEntry, MAX_LAUNCHER_ITEMS, TargetError, TargetKind};
use deskkit_sdk::tile_icon::{TileFill, TileGlyph, TileIcon, side_for_cell_height};
use deskkit_sdk::{
    FrameContext, SPACING_UNIT_DIP, SemanticColor, UiNode, Widget, WidgetSize, host_open_uri,
};

/// 宿主動作 URI 前綴。
const HOST_ACTION: &str = "deskkit-action://";
/// 「新增」圖示磚的動作識別碼。
const ADD_ACTION_ID: &str = "add";
/// 「其他 N 個」圖示磚的動作識別碼。
const MORE_ACTION_ID: &str = "more";
/// 卡片內距 (DIP)。
const PADDING: f32 = 16.0;
/// 圖示磚之間的距離 (DIP)。
const GAP: f32 = 8.0;
/// 文字在圖示兩側至少要有的空間 (DIP)：圖示不會比欄寬減去這個值更寬。
const LABEL_SIDE_ROOM: f32 = 12.0;
/// 圖示邊長上限 (DIP)。
const MAX_SIDE: f32 = 56.0;

/// 卡片上一個項目：已通過驗證，或填了但不合規則。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    Valid(LauncherEntry),
    Invalid {
        /// 使用者寫的名稱（若有）
        label: Option<String>,
        error: TargetError,
    },
}

/// 已設定的一個項目與它的序號（從 1 起算，對應設定鍵 `item_N`）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Slot {
    slot: usize,
    item: Item,
}

/// 圖示網格的排版參數。
#[derive(Debug, Clone, Copy, PartialEq)]
struct GridSpec {
    columns: u8,
    rows: u8,
    /// 圖示邊長 (DIP)
    side: u8,
}

impl GridSpec {
    /// 依卡片尺寸計算網格：2×2 為 2×2 格、4×2 為 4×2 格、4×4 為 4×4 格；
    /// 圖示邊長取「格子高度放得下」與「欄寬留得下文字」兩者較小者，
    /// 再無條件向下對齊 4px 網格（[`SPACING_UNIT_DIP`]），讓磚塊同心圓角與網格間距一致。
    fn for_frame(size: WidgetSize, width: f32, height: f32) -> Self {
        let (columns, rows) = match size {
            WidgetSize::Small2x2 => (2_u8, 2_u8),
            WidgetSize::Medium4x2 => (4, 2),
            WidgetSize::Large4x4 => (4, 4),
            WidgetSize::XLarge6x4 => (6, 4),
        };
        let cell = |extent: f32, count: u8| {
            let count_f = f32::from(count);
            ((extent - 2.0 * PADDING - (count_f - 1.0) * GAP) / count_f).max(0.0)
        };
        let cell_w = cell(width, columns);
        let cell_h = cell(height, rows);
        // 向下（floor）對齊 4px 網格：nearest 會進位超出格子高度（50 → 52 放不下）
        let icon_dip = (side_for_cell_height(cell_h, (cell_w - LABEL_SIDE_ROOM).min(MAX_SIDE))
            / SPACING_UNIT_DIP)
            .floor()
            * SPACING_UNIT_DIP;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let icon_dip = icon_dip.clamp(0.0, 255.0) as u8;
        Self {
            columns,
            rows,
            side: icon_dip,
        }
    }

    fn capacity(self) -> usize {
        usize::from(self.columns) * usize::from(self.rows)
    }
}

/// 啟動器小工具實例狀態。
#[derive(Debug, Default)]
pub struct LauncherWidget {
    slots: Vec<Slot>,
}

impl LauncherWidget {
    fn apply_config(&mut self, config: &str) {
        let mut raw: Vec<(usize, String)> = config
            .lines()
            .filter_map(|line| {
                let (key, value) = line.split_once('=')?;
                let slot = launcher::slot_of_key(key.trim())?;
                Some((slot, value.trim().to_string()))
            })
            .collect();
        raw.sort_by_key(|(slot, _)| *slot);
        raw.dedup_by_key(|(slot, _)| *slot);
        self.slots = raw
            .into_iter()
            .filter_map(|(slot, value)| {
                let item = match launcher::parse_entry(&value)? {
                    Ok(entry) => Item::Valid(entry),
                    Err(error) => Item::Invalid {
                        label: launcher::split_entry(&value)
                            .0
                            .map(launcher::truncate_label),
                        error,
                    },
                };
                Some(Slot { slot, item })
            })
            .collect();
    }

    /// 一個項目的圖示磚；`monogram` 是同一張卡片上不會互相撞字的字母圖示（見 `launcher::monograms`）。
    /// 無效項目與有效項目同樣是中性霜玻璃底，以 `!` 字符提示（不用實心死灰塊）。
    fn item_tile(slot: &Slot, side: u8, monogram: &str) -> UiNode {
        let (label, fill, glyph) = match &slot.item {
            Item::Valid(entry) => {
                let glyph = match entry.kind {
                    TargetKind::Folder => TileGlyph::Symbol("folder".to_string()),
                    TargetKind::Mail => TileGlyph::Symbol("envelope".to_string()),
                    TargetKind::Web | TargetKind::App | TargetKind::Document => {
                        TileGlyph::Text(monogram.to_string())
                    }
                };
                (entry.label.clone(), TileFill::Glass, glyph)
            }
            Item::Invalid { label, .. } => (
                label.clone().unwrap_or_else(|| "無效項目".to_string()),
                TileFill::Glass,
                TileGlyph::Text("!".to_string()),
            ),
        };
        UiNode::Button {
            action_id: launcher::open_tile_action(slot.slot),
            label,
            icon: Some(
                TileIcon {
                    side_dip: side,
                    fill,
                    glyph,
                }
                .encode(),
            ),
        }
    }

    /// 次要動作的圖示磚（「新增」「其他 N 個」）：淡色底與次要色字符。
    fn secondary_tile(action_id: &str, label: String, symbol: &str, side: u8) -> UiNode {
        UiNode::Button {
            action_id: action_id.to_string(),
            label,
            icon: Some(
                TileIcon {
                    side_dip: side,
                    fill: TileFill::Plain,
                    glyph: TileGlyph::Symbol(symbol.to_string()),
                }
                .encode(),
            ),
        }
    }

    /// 「新增」圖示磚。
    fn add_tile(side: u8) -> UiNode {
        Self::secondary_tile(ADD_ACTION_ID, "新增".to_string(), "plus", side)
    }

    /// 尚未釘選任何項目：一個「新增」圖示磚，旁邊（2×2 為下方）說明怎麼加入。
    fn render_empty(grid: GridSpec, size: WidgetSize) -> UiNode {
        let add = Self::add_tile(grid.side);
        if size == WidgetSize::Small2x2 {
            return UiNode::VStack {
                gap: 8.0,
                padding: PADDING,
                children: vec![
                    UiNode::Spacer,
                    add,
                    UiNode::Spacer,
                    // 與上方的「新增」同樣置中
                    UiNode::HStack {
                        gap: 0.0,
                        padding: 0.0,
                        children: vec![
                            UiNode::Spacer,
                            UiNode::caption("加入 App、資料夾或網址", 11.0, false),
                            UiNode::Spacer,
                        ],
                    },
                ],
            };
        }
        let text = UiNode::VStack {
            gap: 4.0,
            padding: 0.0,
            children: vec![
                UiNode::Text {
                    content: "釘選常用項目".to_string(),
                    size: 15.0,
                    weight: 600,
                    color: SemanticColor::Primary,
                    tabular_nums: false,
                    ellipsis: true,
                },
                UiNode::caption("按 + 加入 App、資料夾或網址", 12.0, false),
            ],
        };
        UiNode::VStack {
            gap: 0.0,
            padding: PADDING,
            children: vec![
                UiNode::Spacer,
                UiNode::HStack {
                    gap: 12.0,
                    padding: 0.0,
                    children: vec![add, text],
                },
                UiNode::Spacer,
            ],
        }
    }

    /// 這個尺寸要顯示的圖示磚：依序填滿網格。
    /// - 項目放得下且未達上限：還有空格時最後一格是「新增」
    /// - 項目比格子多：最後一格是「其他 N 個」（N 為沒有顯示的項目數）
    fn tiles(&self, grid: GridSpec) -> Vec<UiNode> {
        let capacity = grid.capacity();
        let overflow = self.slots.len() > capacity;
        let shown = if overflow {
            capacity.saturating_sub(1)
        } else {
            self.slots.len()
        };
        let visible = &self.slots[..shown];
        let labels: Vec<&str> = visible.iter().map(Slot::label).collect();
        let monograms = launcher::monograms(&labels);
        let mut tiles: Vec<UiNode> = visible
            .iter()
            .zip(&monograms)
            .map(|(slot, monogram)| Self::item_tile(slot, grid.side, monogram))
            .collect();
        if overflow {
            let hidden = self.slots.len() - shown;
            tiles.push(Self::secondary_tile(
                MORE_ACTION_ID,
                format!("其他 {hidden} 個"),
                "app_grid",
                grid.side,
            ));
        } else if tiles.len() < capacity && self.slots.len() < MAX_LAUNCHER_ITEMS {
            tiles.push(Self::add_tile(grid.side));
        }
        tiles
    }
}

impl Slot {
    /// 圖示磚上的名稱（字母圖示由它決定）。
    fn label(&self) -> &str {
        match &self.item {
            Item::Valid(entry) => &entry.label,
            Item::Invalid { label, .. } => label.as_deref().unwrap_or("!"),
        }
    }
}

impl Widget for LauncherWidget {
    fn id(&self) -> &'static str {
        launcher::LAUNCHER_WIDGET_ID
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_wakeup(&mut self, _timestamp_ms: u64) -> bool {
        // 畫面只隨設定與點擊改變；清單宣告 `telemetry_push` 且不訂閱任何主題，宿主不會定期喚醒
        false
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        if action_id == ADD_ACTION_ID {
            let _ = host_open_uri(&format!("{HOST_ACTION}{}", launcher::ADD_ACTION));
            return false;
        }
        if action_id == MORE_ACTION_ID {
            let _ = host_open_uri(&format!("{HOST_ACTION}{}", launcher::MORE_ACTION));
            return false;
        }
        // 只送出序號：目標由宿主從使用者的設定檔讀取
        if let Some(slot) = launcher::slot_of_open_tile(action_id)
            .filter(|n| self.slots.iter().any(|s| s.slot == *n))
        {
            let _ = host_open_uri(&format!(
                "{HOST_ACTION}{}",
                launcher::open_action_path(slot)
            ));
        }
        false
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let grid = GridSpec::for_frame(ctx.size, ctx.width_dip, ctx.height_dip);
        if self.slots.is_empty() {
            return Self::render_empty(grid, ctx.size);
        }
        UiNode::Grid {
            columns: grid.columns,
            gap: GAP,
            padding: PADDING,
            children: self.tiles(grid),
        }
    }
}

deskkit_sdk::export_widget!(LauncherWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{FlatNodeKind, ThemeMode};

    use super::*;

    fn widget(config: &str) -> LauncherWidget {
        let mut w = LauncherWidget::default();
        assert!(w.on_init(config).is_ok());
        w
    }

    /// `(action_id, label, icon)` of every button.
    fn buttons(w: &LauncherWidget, size: WidgetSize) -> Vec<(String, String, String)> {
        w.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Button {
                    action_id,
                    label,
                    icon,
                    ..
                } => Some((action_id, label, icon.unwrap_or_default())),
                _ => None,
            })
            .collect()
    }

    fn many(count: usize) -> String {
        (1..=count)
            .map(|i| format!("item_{i}=App {i} | C:\\Apps\\app{i}.exe"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn grid_math_fits_every_size() {
        let spec = |size: WidgetSize| {
            let (w, h) = size.dip_dimensions();
            GridSpec::for_frame(size, w, h)
        };
        let small = spec(WidgetSize::Small2x2);
        assert_eq!((small.columns, small.rows, small.side), (2, 2, 40));
        let medium = spec(WidgetSize::Medium4x2);
        assert_eq!((medium.columns, medium.rows, medium.side), (4, 2, 40));
        let large = spec(WidgetSize::Large4x4);
        assert_eq!((large.columns, large.rows, large.side), (4, 4, 48));
        assert_eq!(large.capacity(), MAX_LAUNCHER_ITEMS);
        // 每一列圖示磚的總高度放得進卡片
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
        ] {
            let (w, h) = size.dip_dimensions();
            let g = GridSpec::for_frame(size, w, h);
            let rows = f32::from(g.rows);
            let used = 2.0 * PADDING
                + rows * deskkit_sdk::tile_icon::tile_height_dip(f32::from(g.side))
                + (rows - 1.0) * GAP;
            assert!(used <= h + 0.5, "{size:?}: {used} > {h}");
            let cols = f32::from(g.columns);
            let cell_w = (w - 2.0 * PADDING - (cols - 1.0) * GAP) / cols;
            assert!(
                f32::from(g.side) + LABEL_SIDE_ROOM <= cell_w + 0.5,
                "{size:?}"
            );
        }
        // 極小的格子不會算出負值
        assert_eq!(
            GridSpec::for_frame(WidgetSize::Small2x2, 10.0, 10.0).side,
            20
        );
    }

    #[test]
    fn parses_items_in_slot_order_and_keeps_invalid_ones_visible() {
        let w = widget(
            "item_3=https://github.com\nhost_tz_offset_min=480\nitem_1=工作 | D:\\Work\\\nitem_2=\nitem_10=壞 | notepad.exe\nitem_99=https://ignored.example\nitem_04=https://ignored.example",
        );
        let slots: Vec<usize> = w.slots.iter().map(|s| s.slot).collect();
        assert_eq!(slots, vec![1, 3, 10]);
        assert!(matches!(
            &w.slots[2].item,
            Item::Invalid { label: Some(l), error: TargetError::RelativePath } if l == "壞"
        ));
        let all = buttons(&w, WidgetSize::Medium4x2);
        assert_eq!(
            all.iter().map(|b| b.0.as_str()).collect::<Vec<_>>(),
            vec!["open:1", "open:3", "open:10", "add"]
        );
        assert_eq!(all[0].1, "工作");
        assert_eq!(all[0].2, "tile:40:~:sym:folder");
        assert_eq!(all[1].1, "Github");
        assert_eq!(all[1].2, "tile:40:~:txt:G");
        assert_eq!(all[2].2, "tile:40:~:txt:!");
        assert_eq!(all[3].2, "tile:40:-:sym:plus");
    }

    #[test]
    fn each_size_shows_as_many_items_as_it_has_cells() {
        let w = widget(&many(16));
        // 放不下時最後一格是「其他 N 個」
        let small = buttons(&w, WidgetSize::Small2x2);
        assert_eq!(small.len(), 4);
        assert_eq!(small[3].0, MORE_ACTION_ID);
        assert_eq!(small[3].1, "其他 13 個");
        assert_eq!(small[3].2, "tile:40:-:sym:app_grid");
        let medium = buttons(&w, WidgetSize::Medium4x2);
        assert_eq!(medium.len(), 8);
        assert_eq!(medium[7].1, "其他 9 個");
        let large = buttons(&w, WidgetSize::Large4x4);
        assert_eq!(large.len(), 16);
        assert!(
            large.iter().all(|b| b.0 != ADD_ACTION_ID),
            "已滿：沒有新增格"
        );
        // 有空格時最後一格是「新增」
        let partial = widget(&many(5));
        let large = buttons(&partial, WidgetSize::Large4x4);
        assert_eq!(large.len(), 6);
        assert_eq!(large.last().map(|b| b.0.as_str()), Some(ADD_ACTION_ID));
        // 2×2 放不下 5 項：前 3 項與「其他 2 個」，不擠出新增格
        let small = buttons(&partial, WidgetSize::Small2x2);
        assert_eq!(
            small.iter().map(|b| b.0.as_str()).collect::<Vec<_>>(),
            vec!["open:1", "open:2", "open:3", MORE_ACTION_ID]
        );
        // 剛好放滿：沒有「其他」也沒有新增格
        let four = buttons(&widget(&many(4)), WidgetSize::Small2x2);
        assert!(four.iter().all(|b| b.0.starts_with("open:")), "{four:?}");
    }

    #[test]
    fn colliding_monograms_use_two_letters() {
        let w =
            widget("item_1=https://github.com\nitem_2=https://gmail.com\nitem_3=https://notion.so");
        let icons: Vec<String> = buttons(&w, WidgetSize::Medium4x2)
            .into_iter()
            .map(|b| b.2)
            .collect();
        assert_eq!(icons[0], "tile:40:~:txt:Gi");
        assert_eq!(icons[1], "tile:40:~:txt:Gm");
        assert_eq!(icons[2], "tile:40:~:txt:N");
    }

    #[test]
    fn empty_state_explains_how_to_add_items() {
        let w = widget("");
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
        ] {
            let nodes = w
                .on_render(&FrameContext::for_size(size, ThemeMode::Light, 1.0))
                .to_flat_nodes();
            let texts: Vec<String> = nodes
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::Text { content, .. } => Some(content.clone()),
                    _ => None,
                })
                .collect();
            // 精簡後的空白態：2×2 單行說明；其餘尺寸為標題 + 單行引導語
            let expected: &[&str] = if size == WidgetSize::Small2x2 {
                &["加入 App、資料夾或網址"]
            } else {
                &["釘選常用項目", "按 + 加入 App、資料夾或網址"]
            };
            assert_eq!(texts, expected, "{size:?}");
            assert_eq!(
                buttons(&w, size)
                    .iter()
                    .map(|b| b.0.as_str())
                    .collect::<Vec<_>>(),
                vec![ADD_ACTION_ID],
                "{size:?}"
            );
        }
    }

    #[test]
    fn actions_only_reference_configured_slots() {
        let mut w = widget("item_2=https://example.com");
        // 不論點了什麼都不需要重繪：開啟交給宿主
        assert!(!w.on_action("open:2"));
        assert!(!w.on_action("open:5"));
        assert!(!w.on_action("open:../../x"));
        assert!(!w.on_action(ADD_ACTION_ID));
        assert!(!w.on_action(MORE_ACTION_ID));
        assert!(!w.on_wakeup(1_000));
        assert_eq!(w.id(), "com.deskkit.launcher");
    }

    #[test]
    fn config_changes_replace_the_items() {
        let mut w = widget("item_1=https://a.com\nitem_2=https://b.com");
        assert_eq!(w.slots.len(), 2);
        assert!(w.on_config_changed("item_2=https://b.com").is_ok());
        assert_eq!(w.slots.len(), 1);
        assert_eq!(w.slots[0].slot, 2);
    }
}
