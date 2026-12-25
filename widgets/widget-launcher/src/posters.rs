//! 海報風格：每個項目是一張 2:3 的直式海報，點了就開啟。
//!
//! 圖片由宿主從這台電腦上的檔案取得並畫上去，小工具只排位置；沒有海報的項目畫素面格與名稱。
//! 大卡片另有「最近玩過」：只用啟動器自己記下的開啟時間，沒有紀錄就不畫。
//! 「更換海報圖片」時整張卡片暫時變成項目清單，選一項就請宿主開啟選檔視窗。

use deskkit_sdk::launcher;
use deskkit_sdk::poster_tile::PosterTile;
use deskkit_sdk::tile_icon::TileGlyph;
use deskkit_sdk::{CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, SemanticColor, UiNode, WidgetSize};

use crate::folder::{self, NEXT_ACTION_ID, centred, column, key, pager, row, space, tall, text};
use crate::{LauncherWidget, Slot};

/// 開始或結束更換海報圖片。
pub(crate) const EDIT_ACTION_ID: &str = "poster_edit";
/// 重新讀取海報圖片。
pub(crate) const RELOAD_ACTION_ID: &str = "poster_reload";
/// 海報的圓角 (DIP)。
const RADIUS: u16 = 10;
/// 底列的高度 (DIP)。
const FOOT_DIP: f32 = 28.0;

impl LauncherWidget {
    pub(crate) fn render_posters(&self, size: WidgetSize) -> UiNode {
        if self.poster_editing {
            return self.render_poster_picker(size);
        }
        // 1×2 是一張滿版的海報
        if size == WidgetSize::Narrow1x2 {
            let first = self.slots.first();
            return UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: first
                    .map(|slot| self.poster(slot, (72, 160), 24, true))
                    .into_iter()
                    .collect(),
            };
        }
        let padding = if size.is_slim() {
            CARD_PADDING_SLIM_DIP
        } else {
            CARD_PADDING_DIP
        };
        UiNode::VStack {
            gap: 0.0,
            padding,
            children: match size {
                WidgetSize::Short2x1 => self.posters_short(),
                WidgetSize::Small2x2 => self.posters_small(),
                WidgetSize::Medium4x2 => self.posters_medium(),
                WidgetSize::Tall2x4 => self.posters_tall(),
                WidgetSize::XLarge6x4 => self.posters_xlarge(),
                _ => self.posters_large(),
            },
        }
    }

    /// 2×1：三張方形裁切與其餘的數量。
    fn posters_short(&self) -> Vec<UiNode> {
        let more = self.slots.len().saturating_sub(3);
        let side = if more > 0 { 34 } else { 44 };
        let mut cells: Vec<UiNode> = self
            .slots
            .iter()
            .take(3)
            .map(|slot| self.poster(slot, (side, 44), 8, false))
            .collect();
        if more > 0 {
            cells.push(centred(
                &format!("＋{more}"),
                12.0,
                600,
                SemanticColor::Secondary,
            ));
        } else {
            cells.push(UiNode::Spacer);
        }
        vec![UiNode::Spacer, row(4.0, cells), UiNode::Spacer]
    }

    /// 2×2：兩張並排，下面是名稱。
    fn posters_small(&self) -> Vec<UiNode> {
        let cells = self.page_of_slots(2).iter().map(|slot| {
            column(
                5.0,
                vec![
                    self.poster(slot, (62, 93), RADIUS, false),
                    centred(slot.label(), 11.5, 500, SemanticColor::Primary),
                ],
            )
            .with_width(62.0)
        });
        let mut cells: Vec<UiNode> = cells.collect();
        if self.slots.len() > 2 {
            // 點名稱旁沒有位置放鍵：整張卡片的右鍵選單可以翻頁
            cells.truncate(2);
        }
        if cells.len() == 1 {
            cells.insert(0, UiNode::Spacer);
            cells.push(UiNode::Spacer);
        }
        vec![UiNode::Spacer, row(4.0, cells), UiNode::Spacer]
    }

    /// 4×2：一列四張；更多時最後一格是下一頁。
    fn posters_medium(&self) -> Vec<UiNode> {
        let mut cells: Vec<UiNode>;
        if self.slots.len() <= 4 {
            cells = self
                .slots
                .iter()
                .map(|slot| self.poster(slot, (73, 110), RADIUS, true))
                .collect();
        } else {
            cells = self
                .page_of_slots(3)
                .iter()
                .map(|slot| self.poster(slot, (73, 110), RADIUS, true))
                .collect();
            while cells.len() < 3 {
                cells.push(gap(73.0));
            }
            let (at, pages) = self.page.of(self.slots.len(), 3);
            let label = format!("{}/{pages}", at + 1);
            cells.push(next_cell(&label, (73, 110)));
        }
        cells.push(UiNode::Spacer);
        vec![UiNode::Spacer, row(4.0, cells), UiNode::Spacer]
    }

    /// 2×4：四張海報，下面列出接下來的三項。
    fn posters_tall(&self) -> Vec<UiNode> {
        let shown = self.page_of_slots(7);
        let mut out = Vec::new();
        for pair in shown.chunks(2).take(2) {
            if !out.is_empty() {
                out.push(space(4.0));
            }
            let mut cells: Vec<UiNode> = pair
                .iter()
                .map(|slot| self.poster(slot, (62, 93), RADIUS, true))
                .collect();
            cells.push(UiNode::Spacer);
            out.push(row(4.0, cells));
        }
        if shown.len() > 4 {
            out.push(space(4.0));
        }
        for slot in shown.iter().skip(4) {
            out.push(Self::item_row(slot, 20, 27.0));
        }
        out.push(UiNode::Spacer);
        out.extend(self.poster_foot(7));
        out
    }

    /// 4×4：一列海報加「最近玩過」；沒有紀錄時是兩列海報。
    fn posters_large(&self) -> Vec<UiNode> {
        let recent = self.recents(1).into_iter().next();
        let capacity = if recent.is_some() { 4 } else { 8 };
        let mut out = Vec::new();
        for four in self.page_of_slots(capacity).chunks(4) {
            if !out.is_empty() {
                out.push(space(8.0));
            }
            out.push(self.named_row(four));
        }
        if let Some((slot, recent)) = recent {
            out.push(UiNode::Spacer);
            out.push(text("最近玩過", 12.0, 600, SemanticColor::Secondary));
            out.push(space(6.0));
            out.push(row(
                12.0,
                vec![
                    self.poster(slot, (73, 110), RADIUS, false),
                    column(
                        3.0,
                        vec![
                            text(slot.label(), 15.0, 600, SemanticColor::Primary),
                            text(
                                &self.last_opened(recent),
                                12.0,
                                400,
                                SemanticColor::Secondary,
                            ),
                        ],
                    )
                    .with_flex_share(1.0),
                    // 整列都可以點
                    UiNode::Button {
                        action_id: launcher::open_tile_action(slot.slot),
                        label: String::new(),
                        icon: Some("play:cover".to_string()),
                    },
                ],
            ));
        }
        out.push(UiNode::Spacer);
        out.extend(self.poster_foot(capacity));
        out
    }

    /// 6×4：左邊一張主打（最近開啟的，沒有紀錄時是第一項），右邊兩列海報。
    fn posters_xlarge(&self) -> Vec<UiNode> {
        let recent = self.recents(1).into_iter().next();
        let hero = recent.map(|(slot, _)| slot).or_else(|| self.slots.first());
        let Some(hero) = hero else {
            return Vec::new();
        };
        let rest: Vec<&Slot> = self
            .slots
            .iter()
            .filter(|slot| slot.slot != hero.slot)
            .collect();
        let (at, pages) = self.page.of(rest.len(), 6);
        let shown: Vec<&&Slot> = rest.iter().skip(at * 6).take(6).collect();
        let mut right = Vec::new();
        for three in shown.chunks(3) {
            if !right.is_empty() {
                right.push(space(8.0));
            }
            let mut cells: Vec<UiNode> = three
                .iter()
                .map(|slot| self.poster(slot, (84, 126), RADIUS, true))
                .collect();
            cells.push(UiNode::Spacer);
            right.push(row(8.0, cells));
        }
        right.push(UiNode::Spacer);
        let caption = recent.map_or_else(
            || hero.label().to_string(),
            |(slot, entry)| format!("{} · {}", slot.label(), self.last_opened(entry)),
        );
        let mut foot =
            vec![text(&caption, 12.0, 500, SemanticColor::Secondary).with_flex_share(1.0)];
        if pages > 1 {
            foot.extend(pager(at, pages));
        }
        foot.push(tall(FOOT_DIP));
        right.push(row(4.0, foot));
        vec![row(
            16.0,
            vec![
                column(0.0, vec![self.poster(hero, (195, 292), 14, true)]).with_width(195.0),
                column(0.0, right).with_flex_share(1.0),
            ],
        )]
    }

    /// 一列四張海報，下面各有名稱。
    fn named_row(&self, slots: &[Slot]) -> UiNode {
        let mut cells: Vec<UiNode> = slots
            .iter()
            .map(|slot| {
                column(
                    4.0,
                    vec![
                        self.poster(slot, (73, 110), RADIUS, false),
                        centred(slot.label(), 11.5, 500, SemanticColor::Primary),
                    ],
                )
                .with_width(73.0)
            })
            .collect();
        cells.push(UiNode::Spacer);
        row(4.0, cells)
    }

    fn page_of_slots(&self, capacity: usize) -> &[Slot] {
        let (at, _) = self.page.of(self.slots.len(), capacity);
        let from = at * capacity;
        &self.slots[from..(from + capacity).min(self.slots.len())]
    }

    fn poster_foot(&self, capacity: usize) -> Option<UiNode> {
        let (at, pages) = self.page.of(self.slots.len(), capacity);
        (pages > 1).then(|| {
            let mut cells = vec![UiNode::Spacer];
            cells.extend(pager(at, pages));
            cells.push(UiNode::Spacer);
            row(4.0, cells)
        })
    }

    fn poster(&self, slot: &Slot, (width, height): (u16, u16), radius: u16, named: bool) -> UiNode {
        let labels: Vec<&str> = self.slots.iter().map(Slot::label).collect();
        let at = self.slots.iter().position(|s| s.slot == slot.slot);
        let monogram = at
            .and_then(|at| launcher::monograms(&labels).into_iter().nth(at))
            .unwrap_or_else(|| "?".to_string());
        UiNode::Button {
            action_id: launcher::open_tile_action(slot.slot),
            label: slot.label().to_string(),
            icon: Some(
                PosterTile {
                    width,
                    height,
                    radius,
                    named,
                    glyph: TileGlyph::Text(monogram),
                }
                .encode(),
            ),
        }
    }

    /// 選要換圖片的項目：清單或圖示，點了由宿主開啟選檔視窗。
    fn render_poster_picker(&self, size: WidgetSize) -> UiNode {
        let padding = if size.is_slim() {
            CARD_PADDING_SLIM_DIP
        } else {
            CARD_PADDING_DIP
        };
        let close = |side: f32| key(EDIT_ACTION_ID, "close", side);
        let (rows, columns) = match size {
            WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => (0, 1),
            WidgetSize::Small2x2 => (2, 1),
            WidgetSize::Medium4x2 => (2, 2),
            WidgetSize::Tall2x4 => (6, 1),
            WidgetSize::Large4x4 => (6, 2),
            WidgetSize::XLarge6x4 => (6, 3),
        };
        let mut children = Vec::new();
        if rows == 0 {
            // 最小的兩種只放得下一項與兩顆鍵
            let slot = self.page_of_slots(1).first();
            let tiles: Vec<UiNode> = slot
                .map(|slot| Self::folder_tiles(&[slot], 32, false))
                .unwrap_or_default();
            let next = key(NEXT_ACTION_ID, "chevron_right", FOOT_DIP);
            if size == WidgetSize::Narrow1x2 {
                children.push(centred("換圖片", 12.0, 600, SemanticColor::Secondary));
                children.push(space(6.0));
                children.extend(tiles);
                children.push(UiNode::Spacer);
                children.push(row(0.0, vec![UiNode::Spacer, next, UiNode::Spacer]));
                children.push(space(4.0));
                children.push(row(
                    0.0,
                    vec![UiNode::Spacer, close(FOOT_DIP), UiNode::Spacer],
                ));
            } else {
                let mut cells: Vec<UiNode> = tiles
                    .into_iter()
                    .map(|tile| tile.with_width(32.0))
                    .collect();
                cells.push(text("換圖片", 12.0, 600, SemanticColor::Secondary));
                cells.push(UiNode::Spacer);
                cells.push(next);
                cells.push(close(FOOT_DIP));
                children = vec![UiNode::Spacer, row(4.0, cells), UiNode::Spacer];
            }
        } else {
            let capacity = rows * columns;
            let (at, pages) = self.page.of(self.slots.len(), capacity);
            let mut head = vec![
                text("選一項換圖片", 13.0, 600, SemanticColor::Secondary),
                UiNode::Spacer,
            ];
            if pages > 1 && size == WidgetSize::Small2x2 {
                head = vec![
                    text("換圖片", 13.0, 600, SemanticColor::Secondary),
                    UiNode::Spacer,
                ];
                head.push(key(NEXT_ACTION_ID, "chevron_right:plain", FOOT_DIP));
            } else if pages > 1 && size != WidgetSize::Tall2x4 {
                head.extend(pager(at, pages));
            } else if pages > 1 {
                head = vec![
                    text("換圖片", 13.0, 600, SemanticColor::Secondary),
                    UiNode::Spacer,
                ];
                head.push(key(NEXT_ACTION_ID, "chevron_right:plain", FOOT_DIP));
            }
            head.push(close(FOOT_DIP));
            children.push(row(4.0, head));
            children.push(space(6.0));
            for line in self.page_of_slots(capacity).chunks(columns) {
                let mut cells: Vec<UiNode> = line
                    .iter()
                    .map(|slot| {
                        column(0.0, vec![Self::item_row(slot, 28, 40.0)]).with_flex_share(1.0)
                    })
                    .collect();
                while cells.len() < columns {
                    cells.push(column(0.0, Vec::new()).with_flex_share(1.0));
                }
                children.push(row(12.0, cells));
            }
            children.push(UiNode::Spacer);
        }
        UiNode::VStack {
            gap: 0.0,
            padding,
            children,
        }
    }
}

fn gap(width: f32) -> UiNode {
    row(0.0, Vec::new()).with_width(width)
}

/// 最後一格的「下一頁」：與海報一樣大的素面格。
fn next_cell(label: &str, (width, height): (u16, u16)) -> UiNode {
    UiNode::Button {
        action_id: folder::NEXT_ACTION_ID.to_string(),
        label: label.to_string(),
        icon: Some(
            PosterTile {
                width,
                height,
                radius: RADIUS,
                named: true,
                glyph: TileGlyph::Symbol("chevron_right".to_string()),
            }
            .encode(),
        ),
    }
}
