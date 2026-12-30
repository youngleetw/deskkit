//! 海報風格：每個項目是一張 2:3 的直式海報，點了就開啟。
//!
//! 圖片由宿主從這台電腦上的檔案取得並畫上去，小工具只排位置；沒有海報的項目畫素面格與名稱。
//! 大卡片另有「最近開過」：只用啟動器自己記下的開啟時間，沒有紀錄就不畫。
//! 「更換海報圖片」時整張卡片暫時變成項目清單，選一項就請宿主開啟選檔視窗。

use deskkit_sdk::launcher::{self, MAX_LAUNCHER_ITEMS};
use deskkit_sdk::poster_tile::PosterTile;
use deskkit_sdk::tile_icon::TileGlyph;
use deskkit_sdk::{CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, SemanticColor, UiNode, WidgetSize};

use crate::folder::{self, NEXT_ACTION_ID, centred, column, key, pager, row, space, text};
use crate::recent::Recent;
use crate::{ADD_ACTION_ID, LauncherWidget, Slot};

/// 開始或結束更換海報圖片。
pub(crate) const EDIT_ACTION_ID: &str = "poster_edit";
/// 重新讀取海報圖片。
pub(crate) const RELOAD_ACTION_ID: &str = "poster_reload";
/// 海報的圓角 (DIP)。
const RADIUS: u16 = 10;
/// 旁邊有說明的小海報 (DIP)。
const LINE_POSTER: (u16, u16) = (56, 84);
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
        if let [only] = &self.slots[..] {
            let line = self.poster_line(only, self.last(only), (44, 44));
            return vec![UiNode::Spacer, line, UiNode::Spacer];
        }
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
        } else if cells.len() < 3 {
            cells.insert(0, UiNode::Spacer);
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

    /// 三張以內：每項一格，海報旁邊是名稱、上次開啟與網址，填滿原本的空位。
    fn few_lines(&self, poster: (u16, u16)) -> impl Iterator<Item = UiNode> {
        self.slots
            .iter()
            .map(move |slot| self.poster_line(slot, self.last(slot), poster))
    }

    /// 這個項目的上次開啟。
    fn last(&self, slot: &Slot) -> Option<Recent> {
        self.recents(self.slots.len())
            .into_iter()
            .find(|(recent, _)| recent.slot == slot.slot)
            .map(|(_, recent)| recent)
    }

    /// 上下置中，彼此相隔 `gap`。
    fn middle(gap: f32, children: impl Iterator<Item = UiNode>) -> Vec<UiNode> {
        let mut out = vec![UiNode::Spacer];
        for (at, child) in children.enumerate() {
            if at > 0 {
                out.push(space(gap));
            }
            out.push(child);
        }
        out.push(UiNode::Spacer);
        out
    }

    /// 4×2：兩張以內在旁邊寫出說明；四張以內全部排出來；更多時是三張較大的海報與右邊的下一頁。
    fn posters_medium(&self) -> Vec<UiNode> {
        match self.slots.len() {
            1 => return self.few_lines((84, 126)).collect(),
            2 => {
                let cells = self.few_lines((68, 102)).map(|c| c.with_flex_share(1.0));
                return vec![UiNode::Spacer, row(12.0, cells.collect()), UiNode::Spacer];
            }
            _ => {}
        }
        let few = self.slots.len() == 4;
        let (size, gap_dip) = match self.slots.len() {
            // 三張等分整個寬度
            3 => ((96, 126), 8.0),
            4 => ((73, 110), 4.0),
            _ => ((84, 126), 8.0),
        };
        let shown = if few {
            &self.slots[..]
        } else {
            self.page_of_slots(3)
        };
        let mut cells: Vec<UiNode> = shown
            .iter()
            .map(|slot| self.poster(slot, size, RADIUS, true))
            .collect();
        if self.slots.len() > 4 {
            // 最後一頁不滿時，下一頁仍在同一個位置
            cells.resize_with(3, || row(0.0, Vec::new()).with_width(84.0));
            let (at, pages) = self.page.of(self.slots.len(), 3);
            cells.push(
                column(
                    4.0,
                    vec![
                        key(NEXT_ACTION_ID, "chevron_right", FOOT_DIP),
                        centred(
                            &format!("{}/{pages}", at + 1),
                            11.5,
                            500,
                            SemanticColor::Secondary,
                        ),
                    ],
                )
                .with_width(FOOT_DIP),
            );
        } else {
            cells.push(UiNode::Spacer);
        }
        vec![UiNode::Spacer, row(gap_dip, cells), UiNode::Spacer]
    }

    /// 2×4：四張海報，下面列出接下來的三項；三項以內改用較大的海報或寫出說明。
    fn posters_tall(&self) -> Vec<UiNode> {
        match self.slots.len() {
            1 => {
                return Self::middle(
                    0.0,
                    self.slots.iter().map(|s| self.captioned(s, (128, 192))),
                );
            }
            2 => {
                let line = |slot| {
                    let poster = self.poster(slot, (96, 144), RADIUS, true);
                    row(0.0, vec![UiNode::Spacer, poster, UiNode::Spacer])
                };
                return Self::middle(16.0, self.slots.iter().map(line));
            }
            3 => return Self::middle(12.0, self.few_lines((56, 84))),
            _ => {}
        }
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

    /// 4×4：一列海報加「最近開過」；沒有紀錄時是兩列海報。三項以內沒有另外的「最近開過」，
    /// 每一項自己寫出上次開啟的日期。
    fn posters_large(&self) -> Vec<UiNode> {
        match &self.slots[..] {
            [only] => {
                let hero = self.captioned(only, (164, 246)).with_width(164.0);
                let line = row(0.0, vec![UiNode::Spacer, hero, UiNode::Spacer]);
                return vec![UiNode::Spacer, line, UiNode::Spacer];
            }
            [_, _] => {
                let cells = self
                    .slots
                    .iter()
                    .map(|slot| self.captioned(slot, (146, 219)).with_width(146.0));
                return vec![UiNode::Spacer, row(12.0, cells.collect()), UiNode::Spacer];
            }
            [_, _, _] => return Self::middle(12.0, self.few_lines((62, 93))),
            _ => {}
        }
        let recents = self.recents(2);
        let capacity = if recents.is_empty() { 8 } else { 4 };
        let mut out = Vec::new();
        for four in self.page_of_slots(capacity).chunks(4) {
            if !out.is_empty() {
                out.push(space(8.0));
            }
            out.push(self.named_row(four));
        }
        if !recents.is_empty() {
            out.push(UiNode::Spacer);
            out.push(text("最近開過", 12.0, 600, SemanticColor::Secondary));
            out.push(space(6.0));
            let lines = recents.into_iter().map(|(slot, recent)| {
                self.poster_line(slot, Some(recent), LINE_POSTER)
                    .with_flex_share(1.0)
            });
            out.push(row(12.0, lines.collect()));
        }
        out.push(UiNode::Spacer);
        out.extend(self.poster_foot(capacity));
        out
    }

    /// 6×4：左邊一張主打（最近開啟的，沒有紀錄時是第一項），名稱寫在下面；右邊是其餘的海報，
    /// 三張以內時各占一列並寫出說明。
    fn posters_xlarge(&self) -> Vec<UiNode> {
        let recents = self.recents(self.slots.len());
        let Some(hero) = recents
            .first()
            .map(|(slot, _)| *slot)
            .or(self.slots.first())
        else {
            return Vec::new();
        };
        let last = |slot: &Slot| {
            recents
                .iter()
                .find(|(s, _)| s.slot == slot.slot)
                .map(|r| r.1)
        };
        let caption = last(hero).map_or_else(
            || hero.label().to_string(),
            |entry| format!("{} · {}", hero.label(), self.last_opened(entry)),
        );
        let rest: Vec<&Slot> = self
            .slots
            .iter()
            .filter(|slot| slot.slot != hero.slot)
            .collect();
        let (at, pages) = self.page.of(rest.len(), 6);
        let mut right = Vec::new();
        if rest.len() <= 3 {
            for slot in &rest {
                if !right.is_empty() {
                    right.push(space(8.0));
                }
                right.push(self.poster_line(slot, last(slot), LINE_POSTER));
            }
        } else {
            let shown: Vec<&Slot> = rest.into_iter().skip(at * 6).take(6).collect();
            for three in shown.chunks(3) {
                let mut cells: Vec<UiNode> = three
                    .iter()
                    .map(|slot| self.poster(slot, (88, 132), RADIUS, true))
                    .collect();
                cells.push(UiNode::Spacer);
                if !right.is_empty() {
                    right.push(space(8.0));
                }
                right.push(row(8.0, cells));
            }
        }
        right.push(UiNode::Spacer);
        let mut foot = vec![UiNode::Spacer];
        if pages > 1 {
            foot.extend(pager(at, pages));
        }
        if self.slots.len() < MAX_LAUNCHER_ITEMS {
            foot.push(key(ADD_ACTION_ID, "plus", FOOT_DIP));
        }
        right.push(row(4.0, foot));
        vec![row(
            16.0,
            vec![
                column(
                    0.0,
                    vec![
                        self.poster(hero, (184, 276), 14, false),
                        UiNode::Spacer,
                        centred(&caption, 13.0, 600, SemanticColor::Primary),
                    ],
                )
                .with_width(184.0),
                column(0.0, right).with_flex_share(1.0),
            ],
        )]
    }

    /// 大海報，下面是名稱與一行說明（上次開啟的日期，沒有紀錄時是網址或所在資料夾）。
    fn captioned(&self, slot: &Slot, poster: (u16, u16)) -> UiNode {
        let detail = self
            .last(slot)
            .map_or_else(|| slot.detail(), |recent| self.last_opened(recent));
        column(
            0.0,
            vec![
                self.poster(slot, poster, 14, false),
                space(8.0),
                centred(slot.label(), 13.0, 600, SemanticColor::Primary),
                space(2.0),
                centred(&detail, 12.0, 400, SemanticColor::Secondary),
            ],
        )
    }

    /// 小海報與旁邊的名稱、上次開啟的日期、網址或所在資料夾，整列可以點。
    fn poster_line(&self, slot: &Slot, recent: Option<Recent>, poster: (u16, u16)) -> UiNode {
        let mut lines = vec![text(slot.label(), 13.0, 600, SemanticColor::Primary)];
        if let Some(recent) = recent {
            let last = self.last_opened(recent);
            lines.push(text(&last, 12.0, 400, SemanticColor::Secondary));
        }
        // 最矮的一列只放得下兩行
        if poster.1 >= 60 || lines.len() < 2 {
            lines.push(text(&slot.detail(), 11.5, 400, SemanticColor::Tertiary));
        }
        row(
            10.0,
            vec![
                self.poster(slot, poster, 8, false),
                column(3.0, lines).with_flex_share(1.0),
                folder::open_cover(slot),
            ],
        )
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
