//! 官方內建小工具：啟動器（把常用的 App、資料夾與網址釘成整齊的圖示網格，點一下就開啟）。
//!
//! 項目寫在設定 `item_1` … `item_32`（`名稱 | 目標` 或只有目標），格式規則與宿主共用
//! `deskkit_sdk::launcher`。點擊圖示時小工具只請宿主「開啟第 N 個項目」，實際目標由宿主
//! 從使用者的設定檔讀取並再驗證一次，沙盒無法指定任意路徑或網址。
//!
//! 圖示磚是中性的霜玻璃底與字母或字符；App、資料夾與文件的真實系統圖示由宿主依圖示磚的
//! 動作識別碼（`open:N`）畫在同一個位置（沙盒碰不到檔案系統，也看不到圖示）。
//! 小卡片項目少時網格的欄數跟著減少並置中；2×4 以上的卡片與清單見 [`large`]。
//! 項目比格子多時，最後一格是「其他 N 個」，點了在管理中心開啟這個啟動器的設定；1×2 與 2×1 的
//! 格子太少，直接顯示最前面的項目。
//! 畫面只隨設定改變，不需要任何週期性重繪。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

mod folder;
mod large;
mod posters;
mod recent;
#[cfg(test)]
mod style_tests;

use std::borrow::Cow;

use deskkit_sdk::launcher::{
    self, INVALID_TINT, LauncherEntry, MAX_LAUNCHER_ITEMS, MAX_TARGET_CHARS, TargetError,
    TargetKind,
};
use deskkit_sdk::tile_icon::{TileFill, TileGlyph, TileIcon, side_for_cell_height};
use deskkit_sdk::time::{HOST_TZ_CONFIG_KEY, parse_host_tz};
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_GAP_DIP, CARD_GAP_TIGHT_DIP, CARD_PADDING_DIP, FONT_BODY_MIN_DIP,
    FONT_SECONDARY_MIN_DIP, FlatNodeKind, FlatUiNode, FrameContext, SemanticColor, UiNode, Widget,
    WidgetSize, host_open_uri,
};

/// 宿主動作 URI 前綴。
const HOST_ACTION: &str = "deskkit-action://";
/// 「新增」圖示磚的動作識別碼。
const ADD_ACTION_ID: &str = "add";
/// 「其他 N 個」圖示磚的動作識別碼。
const MORE_ACTION_ID: &str = "more";
/// 「顯示方式」的設定鍵：`icons` 或 `list`。
const STYLE_KEY: &str = "display_style";
/// 路徑開頭與結尾各檢查幾個位元組。路徑檢查每個字元約用 500 單位運算量，32 個項目合計要遠低於
/// 每次呼叫的上限（200 萬）。
const PROBE_BYTES: usize = 24;
/// 設定總長超過這麼多位元組時，光是把設定傳進沙盒就用掉大半上限，每個路徑只檢查更短的一段。
const LARGE_CONFIG_BYTES: usize = 64 * 1024;
/// 設定很長時，路徑開頭與結尾各檢查幾個位元組（仍看得到磁碟機代號與副檔名）。
const LARGE_CONFIG_PROBE_BYTES: usize = 8;
/// 名稱與目標之間的 `|` 只在前面這麼多個位元組裡找。
const MAX_NAME_BYTES: usize = 512;
/// 太長的路徑在中間只找明顯不允許的字元，最多看這麼多個位元組。
const MAX_SCANNED_BYTES: usize = 260;
/// 目標最多保留幾個位元組供顯示（說明最寬約 180 DIP，寫不下更多字）。
const KEPT_BYTES: usize = 120;
/// 沒有自訂名稱的路徑，由結尾幾個位元組裡找檔名。
const NAME_WINDOW: usize = 160;
/// 「依類型分組」的設定鍵（只影響清單）。
const GROUP_KEY: &str = "group_by_kind";
/// 文字在圖示兩側至少要有的空間 (DIP)：圖示不會比欄寬減去這個值更寬。
const LABEL_SIDE_ROOM: f32 = 12.0;
/// 1×2 直條的圖示邊長 (DIP)：兩個圖示磚加上間距剛好填滿內容高度。
const STRIP_SIDE: f32 = 44.0;
/// 圖示邊長上限 (DIP)：放滿的網格與單列網格。
const MAX_SIDE: f32 = 56.0;

/// 2×4 以上的空白卡片「新增」的圖示邊長 (DIP)。
const EMPTY_SIDE: u8 = 56;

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
    /// 圖示磚之間的距離 (DIP)
    gap: f32,
}

impl GridSpec {
    /// 放滿時的網格。
    fn full(size: WidgetSize, width: f32, height: f32) -> Self {
        let (columns, rows, max_side, gap) = match size {
            WidgetSize::Narrow1x2 => (1, 2, STRIP_SIDE, CARD_GAP_DIP),
            // 欄距縮小，三個名稱各多一點空間
            WidgetSize::Short2x1 => (3, 1, MAX_SIDE, CARD_GAP_TIGHT_DIP),
            WidgetSize::Small2x2 => (2, 2, MAX_SIDE, CARD_GAP_COMPACT_DIP),
            // 更大的卡片見 `large`
            _ => (4, 2, MAX_SIDE, CARD_GAP_COMPACT_DIP),
        };
        Self::fit(size, (columns, rows), max_side, gap, (width, height))
    }

    /// 依實際要放的圖示磚數量（含「新增」）挑選網格：數量少時用較少的欄列與較大的圖示。
    fn for_tiles(size: WidgetSize, tiles: usize, width: f32, height: f32) -> Self {
        let (columns, rows, max_side, gap) = match (size, tiles) {
            (WidgetSize::Short2x1 | WidgetSize::Small2x2 | WidgetSize::Medium4x2, 0..=2) => {
                (2, 1, MAX_SIDE, CARD_GAP_DIP)
            }
            (WidgetSize::Medium4x2, 3) => (3, 1, MAX_SIDE, CARD_GAP_DIP),
            (WidgetSize::Medium4x2, 4) => (4, 1, MAX_SIDE, CARD_GAP_DIP),
            // 5、6 個排成三欄：第二列不會只剩一兩個靠左
            (WidgetSize::Medium4x2, 5..=6) => (3, 2, MAX_SIDE, CARD_GAP_COMPACT_DIP),
            _ => return Self::full(size, width, height),
        };
        Self::fit(size, (columns, rows), max_side, gap, (width, height))
    }

    /// 圖示邊長取「格子高度放得下」、「欄寬留得下文字」與 `max_side` 三者最小者。
    fn fit(
        size: WidgetSize,
        (columns, rows): (u8, u8),
        max_side: f32,
        gap: f32,
        (width, height): (f32, f32),
    ) -> Self {
        let cell = |extent: f32, count: u8| {
            let count_f = f32::from(count);
            ((extent - 2.0 * size.card_padding() - (count_f - 1.0) * gap) / count_f).max(0.0)
        };
        let cell_h = cell(height, rows);
        // 單欄的名稱可以用整欄的寬度，圖示不必另外讓出文字空間
        let widest = if columns == 1 {
            cell(width, columns)
        } else {
            cell(width, columns) - LABEL_SIDE_ROOM
        };
        let icon_dip = side_for_cell_height(cell_h, widest.min(max_side));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let icon_dip = icon_dip.clamp(0.0, 255.0) as u8;
        Self {
            columns,
            rows,
            side: icon_dip,
            gap,
        }
    }

    fn capacity(self) -> usize {
        usize::from(self.columns) * usize::from(self.rows)
    }
}

/// 啟動器小工具實例狀態。
#[derive(Debug, Default)]
#[allow(clippy::struct_excessive_bools)] // 各自對應一個設定或狀態
pub struct LauncherWidget {
    slots: Vec<Slot>,
    /// 顯示方式為清單（否則為圖示）
    list: bool,
    /// 清單依類型分組（否則維持使用者排的順序）
    group: bool,
    /// 資料夾風格
    folder: bool,
    /// 資料夾風格的群組名稱；空白時用預設名稱
    folder_name: String,
    /// 資料夾已經展開
    folder_open: bool,
    /// 大卡片上打開的是第幾組
    folder_group: usize,
    /// 海報風格
    posters: bool,
    /// 正在選要換海報圖片的項目
    poster_editing: bool,
    page: folder::Page,
    recent: Vec<recent::Recent>,
    /// 本機時差（分鐘），用來寫上次開啟的日期
    offset_min: i32,
    /// 正在畫示意內容：不寫進 KV
    preview: bool,
}

/// 保留開頭 `head` 與結尾 `tail` 個位元組，中間以 `…` 代替；本來就夠短時不變。
fn middle_cut(text: &str, head: usize, tail: usize) -> Cow<'_, str> {
    if text.len() <= head + tail {
        return Cow::Borrowed(text);
    }
    let start = &text[..floor_boundary(text, head)];
    let end = &text[floor_boundary(text, text.len() - tail)..];
    Cow::Owned(format!("{start}…\\…{end}"))
}

/// 目標裡交給 `launcher::normalize_target` 檢查的部分，長度有上限。
///
/// 逐字檢查很耗運算量，32 個普通長度的路徑就會超過沙盒每次呼叫的上限，整張卡片都載入不了。
/// 開啟時宿主另以設定檔裡的完整內容檢查，所以這裡少看的部分不影響安全。
///
/// - 網址：開頭（網域與路徑的前段）；
/// - 郵件：第一位收件人；
/// - 路徑：開頭與結尾各 `edge` 個位元組（結尾的副檔名決定種類）。
fn probe(target: &str, edge: usize) -> Result<Cow<'_, str>, TargetError> {
    // 不逐字計數（一樣耗運算量）：純英數一個字元一個位元組，中日韓文字三個。介於中間的由宿主判斷
    if target.len() > 3 * MAX_TARGET_CHARS || (target.len() > MAX_TARGET_CHARS && target.is_ascii())
    {
        return Err(TargetError::TooLong);
    }
    let cut = |text| -> &str { &text[..floor_boundary(text, KEPT_BYTES)] };
    if target.starts_with("https://") || target.starts_with("http://") {
        return Ok(Cow::Borrowed(cut(target)));
    }
    if target.starts_with("mailto:") && target.len() > KEPT_BYTES {
        let first = target.split([',', '?']).next().unwrap_or_default();
        return Ok(Cow::Borrowed(cut(first)));
    }
    let short = middle_cut(target, edge, edge);
    if edge > LARGE_CONFIG_PROBE_BYTES
        && matches!(short, Cow::Owned(_))
        && target
            .bytes()
            .take(MAX_SCANNED_BYTES)
            .any(|b| b < b' ' || matches!(b, b'<' | b'>' | b'?' | b'*'))
    {
        return Err(TargetError::InvalidPathCharacters);
    }
    Ok(short)
}

/// 解析一個項目（規則見 `launcher::normalize_target`）；沒有內容時回傳 `None`。
fn read_item(value: &str, edge: usize) -> Option<Item> {
    let named = value[..floor_boundary(value, MAX_NAME_BYTES)].contains(launcher::LABEL_SEPARATOR);
    let (label, target) = if named {
        launcher::split_entry(value)
    } else {
        (None, value.trim())
    };
    if target.is_empty() {
        return None;
    }
    let label = label.map(launcher::truncate_label);
    let parsed = probe(target, edge).and_then(|short| {
        let whole = matches!(&short, Cow::Borrowed(s) if s.len() == target.len());
        launcher::normalize_target(&short).map(|(target, kind)| (whole.then_some(target), kind))
    });
    Some(match parsed {
        Ok((whole, kind)) => {
            let shown = whole.unwrap_or_else(|| {
                middle_cut(target.trim_matches('"'), KEPT_BYTES / 2, KEPT_BYTES / 2).into_owned()
            });
            let label = label.unwrap_or_else(|| match kind {
                TargetKind::Web | TargetKind::Mail => launcher::default_label(&shown, kind),
                // 檔名比保留的結尾長時，回到完整的路徑找檔名的開頭
                _ => {
                    let window = if edge > LARGE_CONFIG_PROBE_BYTES {
                        NAME_WINDOW
                    } else {
                        2 * LARGE_CONFIG_PROBE_BYTES
                    };
                    let from = target.len().saturating_sub(window);
                    let end = target[floor_boundary(target, from)..].trim_matches('"');
                    launcher::default_label(end, kind)
                }
            });
            Item::Valid(LauncherEntry {
                label,
                target: shown,
                kind,
            })
        }
        Err(error) => Item::Invalid { label, error },
    })
}

/// 不超過 `at` 的最後一個字元邊界。
fn floor_boundary(text: &str, at: usize) -> usize {
    (0..=at.min(text.len()))
        .rev()
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(0)
}

impl LauncherWidget {
    fn apply_config(&mut self, config: &str) {
        self.list = false;
        self.group = false;
        self.folder = false;
        self.posters = false;
        self.folder_name.clear();
        let mut opened = None;
        let mut raw: Vec<(usize, &str)> = Vec::new();
        for line in config.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            match key {
                STYLE_KEY => {
                    self.list = value == "list";
                    self.folder = value == "folder";
                    self.posters = value == "posters";
                }
                "folder_name" => self.folder_name = launcher::truncate_label(value),
                HOST_TZ_CONFIG_KEY => {
                    self.offset_min = parse_host_tz(line).unwrap_or(self.offset_min);
                }
                recent::PREVIEW_KEY => opened = Some(value),
                "folder_preview_open" => self.folder_open = value == "true",
                "poster_preview_edit" => self.poster_editing = value == "true",
                GROUP_KEY => self.group = value == "true",
                _ => raw.extend(launcher::slot_of_key(key).map(|slot| (slot, value))),
            }
        }
        raw.sort_by_key(|(slot, _)| *slot);
        raw.dedup_by_key(|(slot, _)| *slot);
        let edge = if config.len() > LARGE_CONFIG_BYTES {
            LARGE_CONFIG_PROBE_BYTES
        } else {
            PROBE_BYTES
        };
        self.slots = raw
            .into_iter()
            .filter_map(|(slot, value)| {
                Some(Slot {
                    slot,
                    item: read_item(value, edge)?,
                })
            })
            .collect();
        if let Some(wire) = opened {
            self.sample_recent(wire);
        }
    }

    /// 資料夾風格自己的動作；不是時回傳 `None`。
    fn folder_action(&mut self, action_id: &str) -> Option<bool> {
        if let Some(at) = action_id.strip_prefix(folder::GROUP_ACTION_PREFIX) {
            self.folder_group = at.parse().ok()?;
            self.folder_open = true;
            self.page = folder::Page::default();
            return Some(true);
        }
        match action_id {
            folder::TOGGLE_ACTION_ID => {
                self.folder_open = !self.folder_open;
                self.page = folder::Page::default();
            }
            folder::NEXT_ACTION_ID => self.page.step(true),
            folder::PREV_ACTION_ID => self.page.step(false),
            posters::EDIT_ACTION_ID => {
                self.poster_editing = !self.poster_editing && !self.slots.is_empty();
                self.page = folder::Page::default();
            }
            posters::RELOAD_ACTION_ID => {
                let _ = host_open_uri(&format!("{HOST_ACTION}{}", launcher::RELOAD_POSTERS_ACTION));
                return Some(false);
            }
            _ => return None,
        }
        Some(true)
    }

    /// 一個項目的圖示磚；`monogram` 是同一張卡片上不會互相撞字的字母圖示（見 `launcher::monograms`）。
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
                TileFill::Tint(INVALID_TINT),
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

    /// 「其他 N 個」圖示磚。
    fn more_tile(hidden: usize, side: u8) -> UiNode {
        Self::secondary_tile(
            MORE_ACTION_ID,
            format!("其他 {hidden} 個"),
            "app_grid",
            side,
        )
    }

    /// 左右置中的一行文字。
    fn centered(node: UiNode) -> UiNode {
        UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::Spacer, node, UiNode::Spacer],
        }
    }

    fn headline(content: &str, size: f32) -> UiNode {
        UiNode::Text {
            content: content.to_string(),
            size,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 尚未釘選任何項目：一個「新增」圖示磚與說明。橫向卡片（2×1、4×2）左右並列，其餘上下排列並置中。
    fn render_empty(size: WidgetSize, width: f32, height: f32) -> UiNode {
        const HEADLINE: &str = "釘選常用項目";
        const HINT: &str = "加入網址、資料夾或 App";
        let add_side = if Self::has_sections(size) {
            EMPTY_SIDE
        } else {
            GridSpec::for_tiles(size, 1, width, height).side
        };
        let add = Self::add_tile(add_side);
        let caption = |text: &str, size: f32| UiNode::caption(text, size, false);
        // 圖示磚右邊的標題與說明
        let beside = |gap: f32, title: UiNode, hint: UiNode| UiNode::HStack {
            gap,
            padding: 0.0,
            children: vec![
                add.clone(),
                UiNode::VStack {
                    gap: CARD_GAP_TIGHT_DIP,
                    padding: 0.0,
                    children: vec![title, hint],
                },
            ],
        };
        // 圖示磚下方的文字：彼此靠近，與圖示磚的名稱分開
        let below = |gap: f32, lines: Vec<UiNode>| UiNode::VStack {
            gap,
            padding: 0.0,
            children: vec![
                add.clone(),
                UiNode::VStack {
                    gap: CARD_GAP_TIGHT_DIP,
                    padding: 0.0,
                    children: lines.into_iter().map(Self::centered).collect(),
                },
            ],
        };
        let content = match size {
            WidgetSize::Narrow1x2 => below(
                CARD_GAP_COMPACT_DIP,
                vec![caption("釘選項目", FONT_SECONDARY_MIN_DIP)],
            ),
            WidgetSize::Short2x1 => beside(
                CARD_GAP_TIGHT_DIP,
                Self::headline("釘選項目", FONT_BODY_MIN_DIP),
                caption("App 與網址", FONT_SECONDARY_MIN_DIP),
            ),
            WidgetSize::Small2x2 => below(
                CARD_GAP_COMPACT_DIP,
                vec![caption("常用 App 與網址", FONT_SECONDARY_MIN_DIP)],
            ),
            WidgetSize::Medium4x2 => beside(
                CARD_PADDING_DIP,
                Self::headline(HEADLINE, 15.0),
                caption(HINT, FONT_BODY_MIN_DIP),
            ),
            // 一行放不下整句說明：只列出可以加入什麼
            WidgetSize::Tall2x4 => below(
                CARD_PADDING_DIP,
                vec![
                    Self::headline(HEADLINE, 15.0),
                    caption("網址、資料夾、App", FONT_BODY_MIN_DIP),
                ],
            ),
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => below(
                CARD_PADDING_DIP,
                vec![
                    Self::headline(HEADLINE, 17.0),
                    caption(HINT, FONT_BODY_MIN_DIP),
                ],
            ),
        };
        UiNode::VStack {
            gap: 0.0,
            padding: size.card_padding(),
            children: vec![UiNode::Spacer, content, UiNode::Spacer],
        }
    }

    /// 圖示版面由 [`large`] 排版的尺寸。
    const fn has_sections(size: WidgetSize) -> bool {
        matches!(
            size,
            WidgetSize::Tall2x4 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4
        )
    }

    /// 依項目數量挑選網格；放得下且未達上限時多算一格「新增」。
    fn grid_for(&self, size: WidgetSize, width: f32, height: f32) -> GridSpec {
        let add = usize::from(self.slots.len() < MAX_LAUNCHER_ITEMS);
        GridSpec::for_tiles(size, self.slots.len() + add, width, height)
    }

    /// 這個尺寸要顯示的圖示磚：依序填滿網格。
    /// - 項目放得下且未達上限：還有空格時最後一格是「新增」
    /// - 項目比格子多：最後一格是「其他 N 個」（N 為沒有顯示的項目數）；1×2 與 2×1 只有兩三格，
    ///   全部留給最前面的項目
    fn tiles(&self, size: WidgetSize, grid: GridSpec) -> Vec<UiNode> {
        let capacity = grid.capacity();
        let overflow = self.slots.len() > capacity && !size.is_slim();
        let shown = if overflow {
            capacity.saturating_sub(1)
        } else {
            self.slots.len().min(capacity)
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
            tiles.push(Self::more_tile(hidden, grid.side));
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
        self.load_recent();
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
        if let Some(changed) = self.folder_action(action_id) {
            return changed;
        }
        // 只送出序號：目標由宿主從使用者的設定檔讀取
        if let Some(slot) = launcher::slot_of_open_tile(action_id)
            .filter(|n| self.slots.iter().any(|s| s.slot == *n))
        {
            if self.posters && self.poster_editing {
                self.poster_editing = false;
                let _ = host_open_uri(&format!(
                    "{HOST_ACTION}{}{slot}",
                    launcher::POSTER_ACTION_PREFIX
                ));
                return true;
            }
            let _ = host_open_uri(&format!(
                "{HOST_ACTION}{}",
                launcher::open_action_path(slot)
            ));
            if self.folder || self.posters {
                // 開啟之後收合，並記下這一次
                self.note_opened(slot);
                self.folder_open = false;
                return true;
            }
        }
        false
    }

    /// 空白卡片、大卡片與清單的內容只取自己的高度：空白卡片整組置中，其餘從頂端排起。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        if self.slots.is_empty()
            || self.list
            || self.folder
            || self.posters
            || Self::has_sections(ctx.size)
        {
            // 橫列裡的文字欄照常伸展，才會緊接在圖示磚右邊
            let rows: Vec<u32> = flat
                .iter()
                .filter(|n| matches!(n.kind, FlatNodeKind::HStack))
                .map(|n| n.id)
                .collect();
            for stack in flat.iter_mut().filter(|n| {
                matches!(n.kind, FlatNodeKind::HStack | FlatNodeKind::VStack)
                    && n.parent.is_some_and(|parent| !rows.contains(&parent))
            }) {
                stack.style.flex_grow = 0.0;
            }
        }
        // 資料夾沒有開啟紀錄時只有一欄，由上往下排
        let two_columns = self.posters || (self.folder && !self.recents(1).is_empty());
        if two_columns && ctx.size == WidgetSize::XLarge6x4 && !self.slots.is_empty() {
            // 左右兩欄佔滿卡片的高度
            let root = flat.first().map(|node| node.id);
            for node in flat.iter_mut().filter(|node| node.parent == root) {
                node.style.flex_grow = 1.0;
            }
        }
        let groups: Vec<&str> = if self.folder {
            self.folder_groups().iter().map(|g| g.title).collect()
        } else {
            Vec::new()
        };
        // 名稱折成兩行時按鈕上只有第一行，朗讀仍用完整名稱
        for node in &mut flat {
            if matches!(&node.kind, FlatNodeKind::Image { asset_id, .. } if asset_id.starts_with("panel:"))
            {
                node.accessible_label = None;
            }
            let name = match &node.kind {
                FlatNodeKind::Button { action_id, .. } => match action_id.as_str() {
                    folder::TOGGLE_ACTION_ID if self.folder_open => Some("收合"),
                    folder::TOGGLE_ACTION_ID => Some("打開"),
                    folder::PREV_ACTION_ID => Some("上一頁"),
                    folder::NEXT_ACTION_ID => Some("下一頁"),
                    posters::EDIT_ACTION_ID => Some("完成"),
                    _ => None,
                },
                _ => None,
            };
            if let Some(name) = name {
                node.accessible_label = Some(name.to_string());
            }
            if let FlatNodeKind::Button { action_id, .. } = &node.kind
                && let Some(at) = action_id.strip_prefix(folder::GROUP_ACTION_PREFIX)
                && let Some(group) = at.parse().ok().and_then(|at: usize| groups.get(at))
            {
                node.accessible_label = Some(format!("打開{group}"));
            }
            if let FlatNodeKind::Button {
                action_id, label, ..
            } = &node.kind
                && let Some(number) = launcher::slot_of_open_tile(action_id)
                && let Some(slot) = self.slots.iter().find(|s| s.slot == number)
                && label != slot.label()
            {
                node.accessible_label = Some(slot.label().to_string());
            }
        }
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        if self.slots.is_empty() {
            return Self::render_empty(ctx.size, ctx.width_dip, ctx.height_dip);
        }
        let content_height = ctx.height_dip - 2.0 * ctx.size.card_padding();
        let content_width = ctx.width_dip - 2.0 * ctx.size.card_padding();
        if self.folder {
            return self.render_folder(ctx.size);
        }
        if self.posters {
            return self.render_posters(ctx.size);
        }
        // 1×2 與 2×1 只有兩三格，清單也以圖示顯示
        if self.list && !ctx.size.is_slim() {
            return self.render_list(ctx.size, content_height);
        }
        if Self::has_sections(ctx.size) {
            return self.render_icons(ctx.size, (content_width, content_height));
        }
        let grid = self.grid_for(ctx.size, ctx.width_dip, ctx.height_dip);
        let tiles = self.tiles(ctx.size, grid);
        if grid == GridSpec::full(ctx.size, ctx.width_dip, ctx.height_dip) {
            return UiNode::Grid {
                columns: grid.columns,
                gap: grid.gap,
                padding: ctx.size.card_padding(),
                children: tiles,
            };
        }
        // 上下置中：彈性間隔與網格平分剩餘高度，而網格的內容靠自己的頂端排列，
        // 因此圖示上方與下方的留白相同
        UiNode::VStack {
            gap: 0.0,
            padding: ctx.size.card_padding(),
            children: vec![
                UiNode::Spacer,
                UiNode::Grid {
                    columns: grid.columns,
                    gap: grid.gap,
                    padding: 0.0,
                    children: tiles,
                },
            ],
        }
    }
}

deskkit_sdk::export_widget!(LauncherWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::ThemeMode;

    use super::*;

    const SIZES: [WidgetSize; 7] = WidgetSize::ALL;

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
            GridSpec::full(size, w, h)
        };
        let narrow = spec(WidgetSize::Narrow1x2);
        assert_eq!((narrow.columns, narrow.rows, narrow.side), (1, 2, 44));
        let short = spec(WidgetSize::Short2x1);
        assert_eq!((short.columns, short.rows, short.side), (3, 1, 32));
        let small = spec(WidgetSize::Small2x2);
        assert_eq!((small.columns, small.rows, small.side), (2, 2, 40));
        let medium = spec(WidgetSize::Medium4x2);
        assert_eq!((medium.columns, medium.rows, medium.side), (4, 2, 40));
        // 任何項目數量：格子夠用、每一列圖示磚的總高度與欄寬都放得進卡片，且項目變少時圖示不會變小
        for size in SIZES
            .into_iter()
            .filter(|s| !LauncherWidget::has_sections(*s))
        {
            let (w, h) = size.dip_dimensions();
            let full = GridSpec::full(size, w, h);
            let mut previous = u8::MAX;
            for tiles in 1..=full.capacity() {
                let g = GridSpec::for_tiles(size, tiles, w, h);
                assert!(g.capacity() >= tiles, "{size:?} {tiles}");
                assert!(g.side <= previous, "{size:?} {tiles}");
                previous = g.side;
                let rows = f32::from(g.rows);
                let used = 2.0 * size.card_padding()
                    + rows * deskkit_sdk::tile_icon::tile_height_dip(f32::from(g.side))
                    + (rows - 1.0) * g.gap;
                assert!(used <= h + 0.5, "{size:?} {tiles}: {used} > {h}");
                let cols = f32::from(g.columns);
                let cell_w = (w - 2.0 * size.card_padding() - (cols - 1.0) * g.gap) / cols;
                let room = if g.columns == 1 { 0.0 } else { LABEL_SIDE_ROOM };
                assert!(f32::from(g.side) + room <= cell_w + 0.5, "{size:?} {tiles}");
            }
        }
        // 極小的格子不會算出負值
        assert_eq!(GridSpec::full(WidgetSize::Small2x2, 10.0, 10.0).side, 20);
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
        assert_eq!(all[0].2, "tile:55:~:sym:folder");
        assert_eq!(all[1].1, "Github");
        assert_eq!(all[1].2, "tile:55:~:txt:G");
        assert_eq!(all[2].2, "tile:55:8E8E93:txt:!");
        assert_eq!(all[3].2, "tile:55:-:sym:plus");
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
        assert_eq!(large.len(), 17);
        assert_eq!(large[16].0, ADD_ACTION_ID);
        let full = widget(&many(MAX_LAUNCHER_ITEMS));
        let large = buttons(&full, WidgetSize::Large4x4);
        assert_eq!((large.len(), large[19].1.as_str()), (20, "其他 13 個"));
        let wide = buttons(&full, WidgetSize::XLarge6x4);
        assert_eq!(wide.len(), MAX_LAUNCHER_ITEMS);
        assert!(
            wide.iter().all(|b| b.0.starts_with("open:")),
            "已滿：沒有新增格"
        );
        let tall = buttons(&w, WidgetSize::Tall2x4);
        assert_eq!(tall.len(), 8);
        assert_eq!(tall[7].1, "其他 9 個");
        // 1×2 與 2×1 不放「其他」：每一格都是可以開啟的項目
        for (size, cells) in [(WidgetSize::Narrow1x2, 2), (WidgetSize::Short2x1, 3)] {
            let strip = buttons(&w, size);
            assert_eq!(strip.len(), cells, "{size:?}");
            assert!(strip.iter().all(|b| b.0.starts_with("open:")), "{size:?}");
        }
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

    /// 放滿最長的項目時，逐字檢查的份量仍有上限（沙盒的運算量上限會讓整張卡片載入不了）。
    #[test]
    fn long_targets_are_read_only_as_far_as_the_card_needs() {
        let long = "路".repeat(1_900);
        for (target, kind) in [
            (format!("https://example.com/{long}"), TargetKind::Web),
            (
                format!("mailto:a@example.com?subject={}", "b".repeat(1_900)),
                TargetKind::Mail,
            ),
            (format!("D:\\{long}\\{long}.pdf"), TargetKind::Document),
            (
                format!("D:\\{}\\App\\run.exe", "a".repeat(1_900)),
                TargetKind::App,
            ),
            (
                format!("\"D:\\{}\"", "a. ".repeat(300) + "b"),
                TargetKind::Folder,
            ),
        ] {
            let target = if target.chars().count() > MAX_TARGET_CHARS {
                target.replacen(&long, "短", 1)
            } else {
                target
            };
            let value = format!("工作 | {target}");
            assert!(
                probe(&target, PROBE_BYTES).is_ok_and(|s| s.len() <= KEPT_BYTES),
                "{kind:?}"
            );
            let w = widget(&format!("item_1={value}"));
            assert_eq!(w.slots[0].label(), "工作");
            assert!(
                matches!(&w.slots[0].item, Item::Valid(entry) if entry.kind == kind),
                "{kind:?}"
            );
        }
        // 沒有自訂名稱時，名稱是檔名的開頭而不是截斷後的一段
        let file = format!("item_1=D:\\報告\\季報{}.pdf", "稿".repeat(30));
        assert!(widget(&file).slots[0].label().starts_with("季報稿"));
        let short = "https://example.com/a";
        assert_eq!(probe(short, PROBE_BYTES), Ok(Cow::Borrowed(short)));
        // 中間有不允許的字元時仍標為無效
        let bad = format!("item_1=D:\\{}<{}\\a.pdf", "b".repeat(60), "c".repeat(60));
        assert!(matches!(widget(&bad).slots[0].item, Item::Invalid { .. }));
        // 32 個最長的項目：每個只檢查更短的一段，種類與名稱仍正確
        let longest: Vec<String> = (1..=MAX_LAUNCHER_ITEMS)
            .map(|i| format!("item_{i}=項目 {i} | D:\\{long}.pdf"))
            .collect();
        let w = widget(&longest.join("\n"));
        assert_eq!(w.slots.len(), MAX_LAUNCHER_ITEMS);
        assert!(
            w.slots.iter().all(
                |s| matches!(&s.item, Item::Valid(entry) if entry.kind == TargetKind::Document)
            )
        );
        for over in ["a".repeat(2_100), "路".repeat(2_100), "a".repeat(9_000)] {
            let w = widget(&format!("item_1=太長 | https://example.com/{over}"));
            assert!(matches!(
                w.slots[0].item,
                Item::Invalid {
                    error: TargetError::TooLong,
                    ..
                }
            ));
        }
    }

    /// 折成兩行的名稱仍以完整名稱朗讀。
    #[test]
    fn wrapped_names_keep_their_full_accessible_label() {
        let w = widget("item_1=Visual Studio Code | https://example.com");
        let nodes = w.on_render_flat(&FrameContext::for_size(
            WidgetSize::Large4x4,
            ThemeMode::Dark,
            1.0,
        ));
        let button = nodes
            .iter()
            .find(|n| matches!(n.kind, FlatNodeKind::Button { .. }));
        assert_eq!(
            button.and_then(|n| n.accessible_label.as_deref()),
            Some("Visual Studio Code")
        );
    }

    #[test]
    fn colliding_monograms_use_two_letters() {
        let w =
            widget("item_1=https://github.com\nitem_2=https://gmail.com\nitem_3=https://notion.so");
        let icons: Vec<String> = buttons(&w, WidgetSize::Medium4x2)
            .into_iter()
            .map(|b| b.2)
            .collect();
        assert_eq!(icons[0], "tile:55:~:txt:Gi");
        assert_eq!(icons[1], "tile:55:~:txt:Gm");
        assert_eq!(icons[2], "tile:55:~:txt:N");
    }

    #[test]
    fn empty_state_explains_how_to_add_items() {
        let w = widget("");
        for size in SIZES {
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
            assert!(!texts.is_empty(), "{size:?}");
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

    /// 任何尺寸只有一個項目時都有「新增」，圖示磚的可點範圍至少 24 DIP。
    #[test]
    fn one_item_keeps_the_add_tile_and_a_usable_hit_area() {
        let w = widget("item_1=https://github.com");
        for size in SIZES {
            let ids: Vec<String> = buttons(&w, size).into_iter().map(|b| b.0).collect();
            assert_eq!(ids, ["open:1", ADD_ACTION_ID], "{size:?}");
            for count in [1, 3, 4, 6, 8, 9, 21, MAX_LAUNCHER_ITEMS] {
                for (id, _, icon) in buttons(&widget(&many(count)), size) {
                    let side = TileIcon::parse(&icon).map_or(0, |t| t.side_dip);
                    assert!((32..=56).contains(&side), "{size:?} {count} {id}: {side}");
                }
            }
        }
    }

    /// 清單：每一列都是整列按鈕，選項與動作和圖示版面相同。
    #[test]
    fn lists_open_the_same_items() {
        let w = widget(&format!("display_style=list\n{}", many(3)));
        for size in SIZES {
            let rows = buttons(&w, size);
            assert!(rows.iter().any(|b| b.0 == "open:1"), "{size:?}");
            let tiles = rows.iter().all(|b| b.2.starts_with("tile:"));
            assert_eq!(tiles, size.is_slim(), "{size:?}");
        }
        assert!(!widget("display_style=icons\nitem_1=https://a.com").list);
    }

    #[test]
    fn manifest_lists_the_designed_sizes() {
        let manifest = include_str!("../manifest.toml");
        assert!(manifest.contains(
            r#"sizes = ["narrow_1x2", "short_2x1", "small_2x2", "medium_4x2", "tall_2x4", "large_4x4", "xlarge_6x4"]"#
        ));
        assert!(manifest.contains(r#"default_size = "medium_4x2""#));
    }

    /// 項目設定鍵、型別與預設值不變（既有的 16 個與新增的 17–32）；設定頁只列一份清單，其餘位置是內部欄位。
    #[test]
    fn manifest_keeps_every_item_key() {
        let manifest = include_str!("../manifest.toml").replace("\r\n", "\n");
        let blocks: Vec<&str> = manifest
            .split("[[config]]\n")
            .filter(|block| block.starts_with("key = \"item_"))
            .collect();
        assert_eq!(blocks.len(), MAX_LAUNCHER_ITEMS);
        for (i, block) in blocks.iter().enumerate() {
            let n = i + 1;
            assert!(block.contains(&format!("key = \"item_{n}\"\n")), "{n}");
            assert!(block.contains("type = \"text\"\n"), "{n}");
            assert!(block.contains("default = \"\""), "{n}");
            assert_eq!(block.contains("tier = \"internal\""), n > 1, "{n}");
            assert_eq!(block.contains("presentation = \"list\""), n == 1, "{n}");
        }
    }
}
