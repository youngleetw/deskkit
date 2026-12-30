//! 資料夾風格：一張卡片是一個群組，平常收合成縮圖格，點一下在同一張卡片裡打開全部項目。
//!
//! 只是啟動器項目的另一種排法，不會動到桌面上的圖示或檔案。收合時整張卡片是一顆鍵；
//! 展開後點項目就開啟並收合。展開與翻頁只記在記憶體，重新載入後回到收合。

use deskkit_sdk::launcher;
use deskkit_sdk::tile_icon::{TileFill, TileGlyph, TileIcon};
use deskkit_sdk::{CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, SemanticColor, UiNode, WidgetSize};

use crate::large::Section;
use crate::{ADD_ACTION_ID, LauncherWidget, Slot};

/// 展開或收合。
pub(crate) const TOGGLE_ACTION_ID: &str = "folder_toggle";
/// 打開大卡片上的其中一組：後面接第幾組。
pub(crate) const GROUP_ACTION_PREFIX: &str = "folder_group:";
/// 前一頁與下一頁。
pub(crate) const PREV_ACTION_ID: &str = "page_prev";
pub(crate) const NEXT_ACTION_ID: &str = "page_next";
/// 沒有自訂名稱時的群組名稱。
const DEFAULT_NAME: &str = "常用項目";
/// 收合鍵的邊長 (DIP)。
const CLOSE_DIP: f32 = 28.0;
/// 收納格的圓角 (DIP)。
const TRAY_RADIUS: f32 = 16.0;

/// 沒有名稱的圖示磚比圖示高出的部分 (DIP)。
const TILE_EXTRA: f32 = 4.0;
/// 「資料夾與文件」分區的標題（見 `sections`）。
const FILES_TITLE: &str = "資料夾與文件";

/// 縮圖格的欄、列、圖示邊長與間距。
#[derive(Debug, Clone, Copy)]
struct Preview {
    columns: u8,
    rows: u8,
    side: u8,
    gap: f32,
}

impl Preview {
    const fn new(columns: u8, rows: u8, side: u8, gap: f32) -> Self {
        Self {
            columns,
            rows,
            side,
            gap,
        }
    }
}

/// 目前顯示的部分。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Page {
    pub at: usize,
}

impl Page {
    /// 分成每頁 `capacity` 項時的目前這一頁：`(第幾頁, 共幾頁)`。
    pub const fn of(self, items: usize, capacity: usize) -> (usize, usize) {
        let pages = items.div_ceil(if capacity == 0 { 1 } else { capacity });
        let pages = if pages == 0 { 1 } else { pages };
        (self.at % pages, pages)
    }

    /// 往前或往後一頁；頁數由畫面決定，這裡只保證往前不會變成負數。
    pub const fn step(&mut self, forward: bool) {
        // 每種可能的頁數（1–20）都整除的位移：減一等於加上它再減一
        const WRAP: usize = 232_792_560;
        self.at = if forward {
            self.at + 1
        } else {
            self.at + WRAP - 1
        } % WRAP;
    }
}

/// 打開的大卡片上，一列清單的高度 (DIP) 與每欄最多幾列。
const LINE_DIP: f32 = 48.0;
const LINES: usize = 5;

/// 項目不多時排成附說明的清單，傳回欄數；放不下時為 `None`，改用 [`open_grid`]。
pub(crate) fn open_list(items: usize, wide: bool) -> Option<usize> {
    let columns = items.div_ceil(LINES).max(if wide { 2 } else { 1 });
    (columns <= if wide { 3 } else { 2 }).then_some(columns)
}

/// 打開的大卡片上的圖示格：`(欄, 列, 圖示邊長, 間距)`，填到底列上方。
pub(crate) const fn open_grid(items: usize, wide: bool) -> (u8, u8, u8, f32) {
    match (items, wide) {
        (0..=12, false) => (4, 3, 48, 8.0),
        (0..=18, true) => (6, 3, 48, 8.0),
        (_, false) => (4, 4, 36, 4.0),
        (_, true) => (6, 4, 36, 4.0),
    }
}

/// 分組鍵上的短名稱：四組要排在同一行。
fn short_title(title: &'static str) -> &'static str {
    match title {
        "App 與捷徑" => "App",
        "網站與郵件" => "網站",
        "無法開啟" => "失效",
        FILES_TITLE => "檔案",
        other => other,
    }
}

impl LauncherWidget {
    fn folder_name(&self) -> &str {
        if self.folder_name.is_empty() {
            DEFAULT_NAME
        } else {
            &self.folder_name
        }
    }

    pub(crate) fn render_folder(&self, size: WidgetSize) -> UiNode {
        let children = if self.folder_open {
            self.folder_open_body(size)
        } else {
            self.folder_closed_body(size)
        };
        UiNode::VStack {
            gap: 0.0,
            padding: if size.is_slim() {
                CARD_PADDING_SLIM_DIP
            } else {
                CARD_PADDING_DIP
            },
            children,
        }
    }

    // ---- 收合 ----

    fn folder_closed_body(&self, size: WidgetSize) -> Vec<UiNode> {
        let name = self.folder_name();
        let count = format!("{} 項", self.slots.len());
        let quiet = |content: &str| text(content, 11.5, 400, SemanticColor::Tertiary);
        // 整張卡片都可以點：排在最後才蓋在圖示上面
        let whole = || UiNode::Button {
            action_id: TOGGLE_ACTION_ID.to_string(),
            label: String::new(),
            icon: Some("folder:cover".to_string()),
        };
        match size {
            WidgetSize::Narrow1x2 => {
                let mut out = vec![
                    UiNode::Spacer,
                    self.tray(Preview::new(2, 2, 20, 2.0), 5.0),
                    space(10.0),
                ];
                let (first, second) = crate::large::wrap_name(name, 52.0);
                for line in std::iter::once(first).chain(second) {
                    out.push(centred(line, 12.0, 600, SemanticColor::Primary));
                }
                out.push(space(3.0));
                out.push(centred(&count, 11.5, 400, SemanticColor::Tertiary));
                out.extend([UiNode::Spacer, whole()]);
                out
            }
            WidgetSize::Short2x1 => {
                let mut cells = vec![
                    column(
                        2.0,
                        vec![text(name, 13.0, 600, SemanticColor::Primary), quiet(&count)],
                    )
                    .with_flex_share(1.0),
                ];
                cells.extend(self.small_icons(0..3, 20));
                cells.push(whole());
                vec![UiNode::Spacer, row(4.0, cells), UiNode::Spacer]
            }
            WidgetSize::Small2x2 => {
                let more = self.slots.len().saturating_sub(4);
                let mut head = vec![title(name)];
                if more > 0 {
                    head.push(UiNode::Spacer);
                    head.push(quiet(&format!("＋{more}")));
                }
                vec![
                    row(4.0, head),
                    space(6.0),
                    self.tray(Preview::new(2, 2, 32, 6.0), 8.0),
                    UiNode::Spacer,
                    whole(),
                ]
            }
            WidgetSize::Medium4x2 => vec![
                UiNode::Spacer,
                row(
                    12.0,
                    vec![
                        column(
                            0.0,
                            vec![
                                row(0.0, vec![folder_icon(24.0), UiNode::Spacer]),
                                space(8.0),
                                text(name, 15.0, 600, SemanticColor::Primary),
                                space(2.0),
                                text(&count, 12.0, 400, SemanticColor::Secondary),
                            ],
                        )
                        .with_width(92.0),
                        self.tray(Preview::new(4, 2, 36, 8.0), 12.0)
                            .with_width(200.0),
                    ],
                ),
                UiNode::Spacer,
                whole(),
            ],
            WidgetSize::Tall2x4 => vec![
                row(4.0, vec![title(name).with_flex_share(1.0), quiet(&count)]),
                space(8.0),
                self.tray(Preview::new(2, 5, 40, 8.0), 12.0),
                UiNode::Spacer,
                whole(),
            ],
            WidgetSize::Large4x4 => self.closed_large(false),
            WidgetSize::XLarge6x4 => self.beside_recent(|wide| self.closed_large(wide)),
        }
    }

    /// 6×4：有開啟紀錄時右欄是最近開過的項目；沒有時整張卡片都給資料夾（`true`）。
    fn beside_recent(&self, left: impl Fn(bool) -> Vec<UiNode>) -> Vec<UiNode> {
        if self.recents(1).is_empty() {
            return left(true);
        }
        vec![row(
            12.0,
            vec![
                column(0.0, left(false)).with_width(304.0),
                UiNode::Divider { vertical: true },
                self.recent_column().with_flex_share(1.0),
            ],
        )]
    }

    /// 大卡片收合時：依類型分成幾個資料夾，各自打開；只有一種時是一大格縮圖。
    fn closed_large(&self, wide: bool) -> Vec<UiNode> {
        let count = format!("{} 項", self.slots.len());
        let mut out = vec![
            row(
                8.0,
                vec![
                    text(self.folder_name(), 15.0, 600, SemanticColor::Primary),
                    UiNode::Spacer,
                    text(&count, 12.0, 400, SemanticColor::Secondary),
                ],
            ),
            space(10.0),
        ];
        let groups = self.folder_groups();
        let tray = |at: usize, look: Preview| {
            let group = groups.get(at)?;
            Some(Self::group_tray(at, group, look).with_flex_share(1.0))
        };
        let line = |trays: Vec<Option<UiNode>>| row(10.0, trays.into_iter().flatten().collect());
        let half = |columns| Preview::new(columns, 2, 34, 6.0);
        match (groups.len(), wide) {
            (0 | 1, _) => {
                let look = Preview::new(if wide { 6 } else { 4 }, 4, 44, 9.0);
                out.push(line(vec![tray(0, look)]));
            }
            (2, true) => {
                let look = Preview::new(4, 4, 40, 10.0);
                out.push(line(vec![tray(0, look), tray(1, look)]));
            }
            (3, true) => {
                let look = Preview::new(3, 5, 34, 6.0);
                out.push(line((0..3).map(|at| tray(at, look)).collect()));
            }
            (2, false) => {
                out.push(line(vec![tray(0, half(6))]));
                out.push(space(10.0));
                out.push(line(vec![tray(1, half(6))]));
            }
            (count, _) => {
                let few = if wide { 5 } else { 3 };
                out.push(line(vec![tray(0, half(few)), tray(1, half(few))]));
                out.push(space(10.0));
                if count == 3 {
                    out.push(line(vec![tray(2, half(6))]));
                } else {
                    out.push(line(vec![tray(2, half(few)), tray(3, half(few))]));
                }
            }
        }
        out.push(UiNode::Spacer);
        out
    }

    /// 大卡片上的資料夾：依類型分組，最多四組。
    pub(crate) fn folder_groups(&self) -> Vec<Section<'_>> {
        let mut groups = self.sections();
        // 資料夾與文件都有時各自一組，除非已經有四組
        if groups.len() < 4
            && let Some(at) = groups.iter().position(|g| g.title == FILES_TITLE)
        {
            let (folders, files): (Vec<&Slot>, Vec<&Slot>) = groups[at]
                .slots
                .iter()
                .copied()
                .partition(|slot| slot.is_folder());
            groups[at] = Section {
                title: "資料夾",
                slots: folders,
            };
            groups.insert(
                at + 1,
                Section {
                    title: "文件",
                    slots: files,
                },
            );
        }
        groups
    }

    /// 一組的縮圖格：名稱、項數與最前面的幾個圖示，整格可以點。
    fn group_tray(at: usize, group: &Section<'_>, look: Preview) -> UiNode {
        let shown = usize::from(look.columns) * usize::from(look.rows);
        let slots: Vec<&Slot> = group.slots.iter().copied().take(shown).collect();
        let count = format!("{} 項", group.slots.len());
        UiNode::VStack {
            gap: 0.0,
            padding: 10.0,
            children: vec![
                UiNode::Image {
                    asset_id: "panel:tray".to_string(),
                    corner_radius: TRAY_RADIUS,
                },
                row(
                    4.0,
                    vec![
                        text(group.title, 13.0, 600, SemanticColor::Primary).with_flex_share(1.0),
                        text(&count, 11.5, 400, SemanticColor::Secondary),
                    ],
                ),
                space(8.0),
                Self::preview_grid(&slots, look),
                UiNode::Button {
                    action_id: format!("{GROUP_ACTION_PREFIX}{at}"),
                    label: String::new(),
                    icon: Some("folder:cover".to_string()),
                },
            ],
        }
    }

    /// 收合時的縮圖格：最前面的幾個圖示，不寫名稱。
    fn tray(&self, look: Preview, padding: f32) -> UiNode {
        let shown = usize::from(look.columns) * usize::from(look.rows);
        let slots: Vec<&Slot> = self.slots.iter().take(shown).collect();
        UiNode::VStack {
            gap: 0.0,
            padding,
            children: vec![
                UiNode::Image {
                    asset_id: "panel:tray".to_string(),
                    corner_radius: TRAY_RADIUS,
                },
                Self::preview_grid(&slots, look),
            ],
        }
    }

    /// 縮圖；項目少時仍留滿全部的列，收納格的大小不隨項目數改變。
    fn preview_grid(slots: &[&Slot], look: Preview) -> UiNode {
        let rows = slots.len().div_ceil(usize::from(look.columns)).max(1);
        let missing = usize::from(look.rows).saturating_sub(rows);
        let blank = f32::from(u8::try_from(missing).unwrap_or(0))
            * (f32::from(look.side) + TILE_EXTRA + look.gap);
        let icons = slots.iter().copied();
        column(
            0.0,
            vec![
                Self::icon_grid(icons, look.columns, look.side, look.gap, false),
                space(blank),
            ],
        )
    }

    fn small_icons(&self, range: std::ops::Range<usize>, side: u8) -> Vec<UiNode> {
        let slots: Vec<&Slot> = self.slots.iter().take(range.end).collect();
        Self::folder_tiles(&slots, side, false)
            .into_iter()
            .map(|tile| tile.with_width(f32::from(side)))
            .collect()
    }

    // ---- 展開 ----

    fn folder_open_body(&self, size: WidgetSize) -> Vec<UiNode> {
        match size {
            WidgetSize::Narrow1x2 => {
                let mut out = vec![self.paged_grid(3, 1, 28, 3.0), UiNode::Spacer];
                out.push(row(0.0, vec![close_key(30.0).with_width(52.0)]));
                out
            }
            WidgetSize::Short2x1 => {
                let mut cells: Vec<UiNode> = self
                    .paged_tiles(3, 32)
                    .into_iter()
                    .map(|tile| tile.with_width(32.0))
                    .collect();
                cells.push(UiNode::Spacer);
                cells.push(close_key(CLOSE_DIP));
                vec![UiNode::Spacer, row(4.0, cells), UiNode::Spacer]
            }
            // 和收合時一樣是兩欄，加上名稱；標題列放不下翻頁與名稱兩樣，要翻頁時只放翻頁
            WidgetSize::Small2x2 => {
                let paged = self.slots.len() > 4;
                self.named_page(if paged { "" } else { self.folder_name() }, 2)
            }
            // 四欄才寫得下常見的名稱；其餘的翻頁
            WidgetSize::Medium4x2 => self.named_page(self.folder_name(), 4),
            WidgetSize::Tall2x4 => {
                let all: Vec<&Slot> = self.slots.iter().collect();
                let (shown, foot) = self.footed(&all, 7);
                let mut out = vec![open_head(self.folder_name(), None)];
                out.extend(shown.iter().map(|slot| Self::item_row(slot, 24, 34.0)));
                out.extend([UiNode::Spacer, foot]);
                out
            }
            WidgetSize::Large4x4 => self.open_large(false, true),
            WidgetSize::XLarge6x4 => self.beside_recent(|wide| self.open_large(wide, false)),
        }
    }

    /// 高兩格的一頁：標題列與兩列有名稱的圖示。
    fn named_page(&self, name: &str, columns: u8) -> Vec<UiNode> {
        let capacity = usize::from(columns) * 2;
        let (at, pages) = self.page.of(self.slots.len(), capacity);
        let shown = self.slots.iter().skip(at * capacity).take(capacity);
        vec![
            open_head(name, (pages > 1).then_some((at, pages))),
            space(1.0),
            Self::icon_grid(shown, columns, 28, 2.0, true),
        ]
    }

    /// 大卡片打開的那一組：標題列可以直接換組；項目不多時是附說明的清單。
    /// `recent_below`：清單很短時，下方放最近開過的項目（6×4 另有一欄）。
    fn open_large(&self, wide: bool, recent_below: bool) -> Vec<UiNode> {
        let groups = self.folder_groups();
        let at = self.folder_group.min(groups.len().saturating_sub(1));
        let head = if groups.len() > 1 {
            let mut cells: Vec<UiNode> = groups
                .iter()
                .enumerate()
                .map(|(i, group)| {
                    UiNode::Button {
                        action_id: format!("{GROUP_ACTION_PREFIX}{i}"),
                        label: short_title(group.title).to_string(),
                        icon: (i == at).then(|| ":primary".to_string()),
                    }
                    .with_size_hint(CLOSE_DIP)
                })
                .collect();
            cells.extend([UiNode::Spacer, close_key(CLOSE_DIP)]);
            row(6.0, cells)
        } else {
            open_head(self.folder_name(), None)
        };
        let slots = groups.get(at).map_or(&[][..], |group| &group.slots);
        let mut recent = Vec::new();
        let (body, foot) = if let Some(columns) = open_list(slots.len(), wide) {
            let lines = |i: usize| {
                let column_slots = slots.iter().skip(i * LINES).take(LINES);
                let lines = column_slots
                    .map(|slot| Self::detail_row(slot, 32, LINE_DIP, &slot.detail()))
                    .collect();
                column(0.0, lines).with_flex_share(1.0)
            };
            if recent_below {
                #[allow(clippy::cast_precision_loss)]
                let free = (LINES - slots.len().min(LINES)) as f32 * LINE_DIP;
                recent = self.recent_grid(2, free);
            }
            let (_, foot) = self.footed(slots, slots.len());
            (row(12.0, (0..columns).map(lines).collect()), foot)
        } else {
            let (columns, rows, side, gap) = open_grid(slots.len(), wide);
            let (shown, foot) = self.footed(slots, usize::from(columns) * usize::from(rows));
            (
                Self::icon_grid(shown.into_iter(), columns, side, gap, true),
                foot,
            )
        };
        let mut out = vec![head, space(4.0), body, UiNode::Spacer];
        out.extend(recent);
        out.push(foot);
        out
    }

    /// 有底列的尺寸：這一頁的項目，以及「‹ 1/2 ›」與「加入」。
    fn footed<'a>(&self, slots: &[&'a Slot], capacity: usize) -> (Vec<&'a Slot>, UiNode) {
        let (at, pages) = self.page.of(slots.len(), capacity);
        let from = at * capacity;
        let to = (from + capacity).min(slots.len());
        let mut cells = Vec::new();
        if pages > 1 {
            cells.extend(pager(at, pages));
        }
        cells.push(UiNode::Spacer);
        cells.push(key(ADD_ACTION_ID, "plus", CLOSE_DIP));
        (slots[from..to].to_vec(), row(4.0, cells))
    }

    /// 沒有底列的尺寸：放不下時最後一格是「下一頁」。
    fn paged_tiles(&self, capacity: usize, side: u8) -> Vec<UiNode> {
        if self.slots.len() <= capacity {
            return Self::folder_tiles(&self.slots.iter().collect::<Vec<_>>(), side, false);
        }
        let per_page = capacity - 1;
        let (at, _) = self.page.of(self.slots.len(), per_page);
        let shown: Vec<&Slot> = self
            .slots
            .iter()
            .skip(at * per_page)
            .take(per_page)
            .collect();
        let mut tiles = Self::folder_tiles(&shown, side, false);
        // 最後一頁沒有放滿時，「下一頁」仍在同一格
        while tiles.len() < per_page {
            tiles.push(UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: Vec::new(),
            });
        }
        tiles.push(UiNode::Button {
            action_id: NEXT_ACTION_ID.to_string(),
            label: String::new(),
            icon: Some(
                TileIcon {
                    side_dip: side,
                    fill: TileFill::Plain,
                    glyph: TileGlyph::Symbol("chevron_right".to_string()),
                }
                .encode(),
            ),
        });
        tiles
    }

    fn paged_grid(&self, capacity: usize, columns: u8, side: u8, gap: f32) -> UiNode {
        UiNode::Grid {
            columns,
            gap,
            padding: 0.0,
            children: self.paged_tiles(capacity, side),
        }
    }

    fn icon_grid<'a>(
        slots: impl Iterator<Item = &'a Slot>,
        columns: u8,
        side: u8,
        gap: f32,
        labels: bool,
    ) -> UiNode {
        UiNode::Grid {
            columns,
            gap,
            padding: 0.0,
            children: Self::folder_tiles(&slots.collect::<Vec<_>>(), side, labels),
        }
    }

    /// 圖示磚；`labels` 為 `false` 時不寫名稱（朗讀仍有名稱）。
    pub(crate) fn folder_tiles(slots: &[&Slot], side: u8, labels: bool) -> Vec<UiNode> {
        let names: Vec<&str> = slots.iter().map(|slot| slot.label()).collect();
        let monograms = launcher::monograms(&names);
        slots
            .iter()
            .zip(&monograms)
            .map(|(slot, monogram)| {
                let mut tile = Self::item_tile(slot, side, monogram);
                if let UiNode::Button { label, .. } = &mut tile
                    && !labels
                {
                    label.clear();
                }
                tile
            })
            .collect()
    }

    /// 清單的一列：圖示、名稱，整列可以點。
    pub(crate) fn item_row(slot: &Slot, side: u8, height: f32) -> UiNode {
        let mut cells: Vec<UiNode> = Self::folder_tiles(&[slot], side, false)
            .into_iter()
            .map(|tile| tile.with_width(f32::from(side)))
            .collect();
        cells.push(text(slot.label(), 13.0, 500, SemanticColor::Primary).with_flex_share(1.0));
        cells.push(open_cover(slot));
        cells.push(tall(height));
        row(8.0, cells)
    }

    /// 圖示、名稱與下面一行小字，整列可以點。
    pub(crate) fn detail_row(slot: &Slot, side: u8, height: f32, detail: &str) -> UiNode {
        let mut cells: Vec<UiNode> = Self::folder_tiles(&[slot], side, false)
            .into_iter()
            .map(|tile| tile.with_width(f32::from(side)))
            .collect();
        cells.push(
            column(
                1.0,
                vec![
                    text(slot.label(), 13.0, 500, SemanticColor::Primary),
                    text(detail, 11.5, 400, SemanticColor::Tertiary),
                ],
            )
            .with_flex_share(1.0),
        );
        cells.push(open_cover(slot));
        cells.push(tall(height));
        row(8.0, cells)
    }

    // ---- 最近開過 ----

    /// 6×4 右欄：最近開過的五項，不必先展開就能點。
    pub(crate) fn recent_column(&self) -> UiNode {
        let mut out = vec![title("最近開過"), space(8.0)];
        for (slot, recent) in self.recents(5) {
            out.push(Self::detail_row(slot, 28, 50.0, &self.last_opened(recent)));
        }
        out.push(UiNode::Spacer);
        column(0.0, out)
    }
}

/// 「‹ 1/2 ›」。
pub(crate) fn pager(at: usize, pages: usize) -> [UiNode; 3] {
    [
        key(PREV_ACTION_ID, "chevron_left:plain", CLOSE_DIP),
        text(
            &format!("[center]{}/{pages}", at + 1),
            11.5,
            500,
            SemanticColor::Secondary,
        )
        .with_width(28.0),
        key(NEXT_ACTION_ID, "chevron_right:plain", CLOSE_DIP),
    ]
}

/// 展開時的標題列：名稱、翻頁（`(第幾頁, 共幾頁)`）與收合鍵；沒有名稱時翻頁靠左。
fn open_head(name: &str, page: Option<(usize, usize)>) -> UiNode {
    let mut pager: Vec<UiNode> = page
        .into_iter()
        .flat_map(|(at, pages)| pager(at, pages))
        .collect();
    let mut cells = if name.is_empty() {
        std::mem::take(&mut pager)
    } else {
        vec![title(name)]
    };
    cells.push(UiNode::Spacer);
    cells.extend(pager);
    cells.push(close_key(CLOSE_DIP));
    row(4.0, cells)
}

/// 蓋住整列的開啟鍵。
pub(crate) fn open_cover(slot: &Slot) -> UiNode {
    cover(launcher::open_tile_action(slot.slot))
}

fn cover(action_id: String) -> UiNode {
    UiNode::Button {
        action_id,
        label: String::new(),
        icon: Some("link:cover".to_string()),
    }
}

/// 清單裡「新增」與「其他 N 個」的一列；`tile` 的名稱改寫在右邊。
pub(crate) fn action_row(
    mut tile: UiNode,
    name: &str,
    action_id: &str,
    side: f32,
    height: f32,
) -> UiNode {
    if let UiNode::Button { label, .. } = &mut tile {
        label.clear();
    }
    row(
        8.0,
        vec![
            tile.with_width(side),
            text(name, 13.0, 500, SemanticColor::Secondary).with_flex_share(1.0),
            cover(action_id.to_string()),
            tall(height),
        ],
    )
}

fn close_key(side: f32) -> UiNode {
    key(TOGGLE_ACTION_ID, "close", side)
}

pub(crate) fn key(action_id: &str, icon: &str, side: f32) -> UiNode {
    UiNode::Button {
        action_id: action_id.to_string(),
        label: String::new(),
        icon: Some(icon.to_string()),
    }
    .with_size_hint(side)
    .with_width(side)
}

fn folder_icon(side: f32) -> UiNode {
    UiNode::Image {
        asset_id: format!("icon:folder:secondary:plain@{side}"),
        corner_radius: 0.0,
    }
}

pub(crate) fn title(content: &str) -> UiNode {
    text(content, 13.0, 600, SemanticColor::Secondary)
}

pub(crate) const fn column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

pub(crate) const fn row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 直欄中固定高度的空白。
pub(crate) const fn space(dip: f32) -> UiNode {
    UiNode::HStack {
        gap: 0.0,
        padding: dip * 0.5,
        children: Vec::new(),
    }
}

/// 橫列中只撐出高度、不占寬度的空白。
pub(crate) fn tall(dip: f32) -> UiNode {
    column(0.0, vec![space(dip)]).with_width(0.0)
}

pub(crate) fn text(content: &str, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.to_string(),
        size,
        weight,
        color,
        tabular_nums: false,
        ellipsis: true,
    }
}

pub(crate) fn centred(content: &str, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    text(&format!("[center]{content}"), size, weight, color)
}
