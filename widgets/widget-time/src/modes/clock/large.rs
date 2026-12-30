//! 時鐘的 4×4 與 6×4：主時間只佔一角，其餘放其他時區、日期、農曆與日出日落。

use deskkit_sdk::sky::sun_times;
use deskkit_sdk::{CARD_GAP_COMPACT_DIP, FONT_BODY_MIN_DIP, SemanticColor, UiNode, WidgetSize};

use super::{
    City, DayCache, Face, ORIGINAL_ORDER, Style, cities_by_id, city_of_offset, city_offset_at, dial,
};
use crate::almanac::{
    DayStyle, Moment, current_term, fact, ganzhi_year, holidays_from, iso_week, moment_line,
    moment_tiny, month, moon_phase, section, terms_from, tile, week,
};
use crate::lunar::{format_lunar_short, lunar_from_epoch_day};
use crate::shared::{
    caption, card, card_row, flexible_text, hstack, subtitle, text, title, vstack, weekday_text,
};
use deskkit_sdk::time::{LocalDateTime, days_from_civil};

/// 任一版面最多列出幾個節日與節氣。
pub(super) const MAX_OCCASIONS: usize = 4;

/// 分區之間的間距（細線上下各一份）。
const GAP: f32 = 9.0;

const NO_MARKS: &dyn Fn(i64) -> bool = &|_| false;

/// 世界時鐘一列中，晝夜圖示與城市名稱的寬度。
const CITY_NAME_DIP: f32 = 84.0;

impl Face<'_> {
    pub(super) fn large(&self) -> UiNode {
        let wide = self.size == WidgetSize::XLarge6x4;
        match (self.clock.style, wide) {
            (Style::WorldClock, false) => self.world_grid(2, 4),
            (Style::WorldClock, true) => self.world_grid(3, 3),
            (Style::MinimalGiant, false) => self.giant_large(),
            (Style::MinimalGiant, true) => self.giant_wide(),
            (Style::EditorialLunar, false) => self.lunar_large(),
            (Style::EditorialLunar, true) => self.lunar_wide(),
            (Style::AnalogFull, false) => self.analog_large(),
            (Style::AnalogFull, true) => self.analog_wide(),
            (Style::AnalogHands, false) => self.faces(2, 2),
            (Style::AnalogHands, true) => self.faces(3, 2),
            (Style::Digits, false) => self.figures_large(),
            (Style::Digits, true) => self.figures_wide(),
            // 經典；其餘風格各有自己的大尺寸版面（見 `dials`），不會走到這裡
            (_, false) => self.classic_large(),
            (_, true) => self.classic_wide(),
        }
    }

    // ---- 資料 ----

    pub(super) fn now(&self) -> LocalDateTime {
        LocalDateTime::from_unix_ms(self.env.now_ms, self.env.offset_minutes)
    }

    /// 今天已經推算過的就沿用，否則以 `make` 推算並記下。
    pub(super) fn once_a_day<T: Clone>(
        &self,
        slot: impl FnOnce(&mut DayCache) -> &mut Option<T>,
        make: impl FnOnce() -> T,
    ) -> T {
        let today = Some(self.now().epoch_day);
        let mut cache = self.clock.almanac.take();
        if cache.day != today {
            cache = DayCache {
                day: today,
                ..DayCache::default()
            };
        }
        let value = slot(&mut cache).get_or_insert_with(make).clone();
        self.clock.almanac.replace(cache);
        value
    }

    fn term(&self) -> Option<&'static str> {
        let make = || current_term(self.now().epoch_day).unwrap_or_default();
        Some(self.once_a_day(|c| &mut c.term, make)).filter(|term| !term.is_empty())
    }

    /// 本機時區對應的城市；不在城市表內時為 `None`。
    pub(super) fn local_city(&self) -> Option<&'static City> {
        city_of_offset(self.env.now_ms, self.env.offset_minutes)
    }

    /// 本地時間以外的城市，依清單的順序。
    ///
    /// 清單沒動過時為原本的六座，空位再依序補上其他城市。
    pub(super) fn cities(&self, count: usize) -> Vec<&'static City> {
        let mut cities = if self.clock.cities.is_some() {
            self.remote_cities()
        } else {
            let mut all = cities_by_id(ORIGINAL_ORDER);
            all.retain(|city| city_offset_at(city, self.env.now_ms) != self.env.offset_minutes);
            all
        };
        cities.truncate(count);
        cities
    }

    /// 選的城市不到 `slots` 座時，用接下來七天與節日填滿空出的 `slots - shown` 列。
    fn below_cities(&self, shown: usize, slots: usize) -> Vec<UiNode> {
        let free = slots.saturating_sub(shown);
        let mut nodes = Vec::with_capacity(4);
        if free == 0 {
            return nodes;
        }
        if shown > 0 {
            nodes.push(UiNode::divider());
        }
        // 七天佔三列的高度
        if free >= 4 {
            nodes.push(self.next_week(self.clock.show_lunar));
        }
        // 一座城市也沒有時省下一條細線，多放一行
        let lines = if free >= 4 {
            free - 3 + usize::from(shown == 0)
        } else {
            free
        };
        nodes.push(vstack(CARD_GAP_COMPACT_DIP, self.occasions(lines)));
        nodes
    }

    /// 某城市當地今天的日出與日落 `(UNIX 秒, UNIX 秒)`。
    pub(super) fn sun(&self, city: &City) -> Option<(i64, i64)> {
        let local =
            LocalDateTime::from_unix_ms(self.env.now_ms, city_offset_at(city, self.env.now_ms));
        sun_times(local.epoch_day, city.place.0, city.place.1)
    }

    /// 白天為太陽、夜晚為月亮。
    fn sky(&self, city: &City) -> &'static str {
        let now = i64::try_from(self.env.now_ms / 1_000).unwrap_or(0);
        match self.sun(city) {
            Some((rise, set)) if !(rise..set).contains(&now) => "[moon]",
            _ => "[sun]",
        }
    }

    /// 城市當地的 `06:35`。
    pub(super) fn clock_at(&self, city: &City, unix_secs: i64) -> String {
        let ms = u64::try_from(unix_secs).unwrap_or(0) * 1_000;
        self.clock
            .time_text(ms, city_offset_at(city, self.env.now_ms))
    }

    /// 日出、日落與白晝。只知道時區、不知道使用者的位置：算的是該時區代表城市，
    /// 標籤一律寫出城市名；時區沒有對應的城市時不顯示。
    pub(super) fn sun_facts(&self) -> Vec<(String, String)> {
        let Some(city) = self.local_city() else {
            return Vec::new();
        };
        let Some((rise, set)) = self.sun(city) else {
            return Vec::new();
        };
        let minutes = (set - rise) / 60;
        vec![
            (format!("{}日出", city.label), self.clock_at(city, rise)),
            (format!("{}日落", city.label), self.clock_at(city, set)),
            (
                format!("{}白晝", city.label),
                format!("{} 時 {} 分", minutes / 60, minutes % 60),
            ),
        ]
    }

    /// 日期旁的資訊；農曆依設定顯示。
    pub(super) fn day_facts(&self) -> Vec<(String, String)> {
        let now = self.now();
        let mut facts = Vec::with_capacity(8);
        if let Some(lunar) = &self.lunar_short {
            facts.push(("農曆".to_string(), lunar.clone()));
            facts.extend(
                self.term()
                    .map(|term| ("節氣".to_string(), term.to_string())),
            );
        }
        facts.push((
            "週數".to_string(),
            format!("第 {} 週", iso_week(now.epoch_day)),
        ));
        facts.push(("今年".to_string(), format!("第 {} 天", now.day_of_year())));
        facts
    }

    pub(super) fn fact_column(facts: Vec<(String, String)>) -> UiNode {
        vstack(
            5.0,
            facts
                .into_iter()
                .map(|(label, value)| fact(&label, value))
                .collect(),
        )
    }

    // ---- 積木 ----

    fn heading(&self) -> String {
        self.local_city().map_or_else(
            || self.local_label.to_string(),
            |city| format!("{} {}", self.sky(city), city.label),
        )
    }

    fn city_label(&self, city: &City) -> UiNode {
        flexible_text(
            format!("{} {}", self.sky(city), city.label),
            FONT_BODY_MIN_DIP,
            600,
            SemanticColor::Primary,
        )
    }

    /// 一座城市一行：晝夜與名稱、時差、時間。
    fn city_line(&self, city: &City) -> UiNode {
        self.city_line_with(city, self.city_diff(city), 15.0)
    }

    /// 同 [`Self::city_line`]，給較窄的欄：不同日時只寫「昨天／明天」。
    pub(super) fn short_city_line(&self, city: &City) -> UiNode {
        self.city_line_with(city, self.short_diff(city), 14.0)
    }

    /// `twelve` 為 12 小時制時的時間字級。
    fn city_line_with(&self, city: &City, diff: String, twelve: f32) -> UiNode {
        hstack(
            // 12 小時制的時間較寬：由間距讓出來
            if self.clock.use_24h {
                CARD_GAP_COMPACT_DIP
            } else {
                4.0
            },
            vec![
                // 名稱固定寬度：各列的時差左緣對齊
                self.city_label(city).with_width(CITY_NAME_DIP),
                caption(diff),
                UiNode::Spacer,
                text(
                    self.city_time(city),
                    if self.clock.use_24h { 17.0 } else { twelve },
                    500,
                    SemanticColor::Primary,
                ),
            ],
        )
    }

    /// 一座城市一塊：名稱、時間、時差。
    fn city_block(&self, city: &City, size: f32) -> UiNode {
        vstack(
            0.0,
            vec![
                self.city_label(city),
                text(self.city_time(city), size, 400, SemanticColor::Primary),
                caption(self.city_diff(city)),
            ],
        )
        .with_flex_share(1.0)
    }

    /// 同 [`Self::city_block`]，時差接在名稱後、「昨天」接在時間後：排滿四列時列距才夠。
    fn dense_block(&self, city: &City, size: f32) -> UiNode {
        // 緊跟在左邊的字後面：靠右會貼到隔壁那一格
        let mut second = vec![text(
            self.city_time(city),
            size,
            400,
            SemanticColor::Primary,
        )];
        second.extend(self.day_word(city).map(caption));
        second.push(UiNode::Spacer);
        // 名稱依字數給寬度：剛好等寬時會因為進位而變成刪節號
        let count = u8::try_from(city.label.chars().count()).unwrap_or(u8::MAX);
        let spare = f32::from(5_u8.saturating_sub(count));
        let name = self
            .city_label(city)
            .with_width(CITY_NAME_DIP - 12.0 * spare);
        vstack(
            0.0,
            vec![
                hstack(
                    4.0,
                    vec![name, caption(self.short_hours(city)), UiNode::Spacer],
                ),
                hstack(6.0, second),
            ],
        )
        .with_flex_share(1.0)
    }

    /// 把 `nodes` 平均分散在剩餘高度。
    pub(super) fn spread(mut children: Vec<UiNode>, nodes: Vec<UiNode>) -> Vec<UiNode> {
        for (index, node) in nodes.into_iter().enumerate() {
            if index > 0 {
                children.push(UiNode::Spacer);
            }
            children.push(node);
        }
        children
    }

    pub(super) fn next_week(&self, notes: bool) -> UiNode {
        let today = self.now().epoch_day;
        let make = || {
            week(
                today,
                DayStyle {
                    today,
                    notes,
                    min_weeks: 0,
                    marked: NO_MARKS,
                },
            )
        };
        self.once_a_day(|c| &mut c.week[usize::from(notes)], make)
    }

    /// 這個月的月曆，沒有農曆小字。
    pub(super) fn plain_month(&self) -> UiNode {
        let now = self.now();
        let style = DayStyle {
            today: now.epoch_day,
            notes: false,
            min_weeks: 0,
            marked: NO_MARKS,
        };
        month(now.year, now.month, false, style)
    }

    // ---- 經典 ----

    /// 上：時間與今天的資訊；下：六座城市，一座一行。
    fn classic_large(&self) -> UiNode {
        let mut facts = self.day_facts();
        // 12 小時制多了 AM/PM，窄欄放不下日出的時間
        if self.clock.use_24h {
            facts.extend(self.sun_facts().into_iter().take(2));
        }
        facts.truncate(5);
        let top = hstack(
            18.0,
            vec![
                vstack(
                    0.0,
                    vec![
                        title(self.heading()),
                        self.hero(self.pick((56.0, 38.0, 46.0, 30.0))),
                        subtitle(format!("{} · {}", self.long_date, self.weekday)),
                    ],
                )
                .with_flex_share(1.0),
                Self::fact_column(facts).with_width(108.0),
            ],
        );
        let mut children = vec![top, UiNode::divider()];
        children.extend(self.city_lines(6, 6.0));
        card(GAP, children)
    }

    /// 城市一座一行；不到 `slots` 座時，下方接上接下來七天與節日。
    fn city_lines(&self, slots: usize, gap: f32) -> Vec<UiNode> {
        let lines: Vec<UiNode> = self
            .cities(slots)
            .into_iter()
            .map(|city| self.city_line(city))
            .collect();
        let below = self.below_cities(lines.len(), slots);
        let mut nodes = Vec::with_capacity(below.len() + 1);
        if !lines.is_empty() {
            // 只差一座：多出的細線由列距讓出高度
            let tight = lines.len() + 1 == slots;
            nodes.push(vstack(if tight { gap - 1.0 } else { gap }, lines));
        }
        nodes.extend(below);
        nodes
    }

    /// 左：時間、今天的資訊；右：九座城市。
    fn classic_wide(&self) -> UiNode {
        let mut left = vec![
            vstack(
                0.0,
                vec![
                    title(self.heading()),
                    self.hero(self.pick((56.0, 42.0, 48.0, 32.0))),
                    text(
                        format!("{} · {}", self.long_date, self.weekday),
                        FONT_BODY_MIN_DIP,
                        600,
                        SemanticColor::Primary,
                    ),
                ],
            ),
            UiNode::divider(),
        ];
        let mut facts = self.day_facts();
        facts.extend(self.sun_facts());
        left.push(vstack(
            8.0,
            facts
                .into_iter()
                .map(|(label, value)| fact(&label, value))
                .collect(),
        ));
        let rows: Vec<UiNode> = self
            .cities(9)
            .into_iter()
            .map(|city| self.city_line(city))
            .collect();
        let below = self.below_cities(rows.len(), 9);
        let heading = section(if rows.is_empty() {
            "接下來"
        } else {
            "世界時鐘"
        });
        let right = if below.is_empty() {
            Self::spread(vec![heading, UiNode::Spacer], rows)
        } else {
            let mut nodes = vec![heading];
            if !rows.is_empty() {
                nodes.push(vstack(CARD_GAP_COMPACT_DIP, rows));
            }
            nodes.extend(below);
            vec![vstack(GAP, nodes)]
        };
        card_row(
            20.0,
            vec![
                vstack(GAP, left).with_width(186.0),
                UiNode::v_divider(),
                vstack(0.0, right).with_flex_share(1.0),
            ],
        )
    }

    // ---- 世界時鐘 ----

    /// 清單沒動過時本地在第一格，其餘依原本的順序；使用者排過的清單也是本地在前。
    pub(super) fn grid_cities(&self, count: usize) -> Vec<&'static City> {
        if self.clock.cities.is_some() {
            return self.world_cities(count);
        }
        let mut cities: Vec<&City> = self.local_city().into_iter().collect();
        cities.extend(
            cities_by_id(ORIGINAL_ORDER)
                .into_iter()
                .filter(|city| city.label != self.local_label),
        );
        cities.truncate(count);
        cities
    }

    /// 城市方格，至多 `columns` × `max_rows` 格；6×4 每格另有當地的日出與日落。
    ///
    /// 城市較少時字放大、每格都加上日出與日落，空出的列放接下來七天與節日。
    fn world_grid(&self, columns: usize, max_rows: usize) -> UiNode {
        let wide = columns > 2;
        let cities = self.grid_cities(columns * max_rows);
        if cities.is_empty() {
            return if wide {
                self.classic_wide()
            } else {
                self.classic_large()
            };
        }
        // 四座排成 2 × 2，不留半列空白
        let columns = if cities.len() == 4 { 2 } else { columns };
        let rows = cities.len().div_ceil(columns);
        let roomy = rows < max_rows;
        let size = match (wide, self.clock.use_24h) {
            (false, true) if !roomy => 27.0,
            (_, true) => 30.0,
            (_, false) => 21.0,
        };
        let grid: Vec<UiNode> = cities
            .chunks(columns)
            .map(|row| {
                let mut blocks: Vec<UiNode> = row
                    .iter()
                    .map(|city| {
                        if wide || roomy {
                            self.grid_block(city, size)
                        } else {
                            self.dense_block(city, size)
                        }
                    })
                    .collect();
                // 只有一列時平分寬度；多列時與上一列對齊
                while rows > 1 && blocks.len() < columns {
                    blocks.push(vstack(0.0, Vec::new()).with_flex_share(1.0));
                }
                hstack(16.0, blocks)
            })
            .collect();
        // 4×4 少一列只夠加上日出與日落，少兩列才放得下七天
        if !roomy || (!wide && rows + 1 == max_rows) {
            return card(0.0, Self::spread(Vec::new(), grid));
        }
        let mut children = Self::spread(Vec::new(), grid);
        children.push(UiNode::Spacer);
        children.push(UiNode::divider());
        children.push(UiNode::Spacer);
        let spare = max_rows - rows;
        let week = self.next_week(self.clock.show_lunar);
        if wide {
            let mut left = vec![week];
            if spare > 1 {
                left.push(Self::fact_column(self.day_facts()));
            }
            children.push(hstack(
                24.0,
                vec![
                    vstack(GAP, left).with_flex_share(1.0),
                    vstack(
                        CARD_GAP_COMPACT_DIP,
                        self.occasions(if spare > 1 { MAX_OCCASIONS } else { 3 }),
                    )
                    .with_flex_share(1.0),
                ],
            ));
        } else {
            children.push(week);
            children.push(UiNode::Spacer);
            children.push(vstack(
                CARD_GAP_COMPACT_DIP,
                self.occasions(if spare > 2 { MAX_OCCASIONS } else { 1 }),
            ));
        }
        card(0.0, children)
    }

    /// 方格的一格：名稱、時間、時差，以及當地的日出與日落。
    fn grid_block(&self, city: &City, size: f32) -> UiNode {
        let mut lines = vec![
            self.city_label(city),
            text(self.city_time(city), size, 400, SemanticColor::Primary),
            caption(self.city_diff(city)),
        ];
        lines.extend(self.sun(city).map(|(rise, set)| {
            caption(format!(
                "日照 {}–{}",
                self.clock_at(city, rise),
                self.clock_at(city, set)
            ))
        }));
        vstack(0.0, lines).with_flex_share(1.0)
    }

    // ---- 大字 ----

    /// 時間與日期、接下來七天、三座城市。
    fn giant_large(&self) -> UiNode {
        let mut row = vec![UiNode::Spacer];
        row.extend(self.hero_parts(self.giant_size()));
        row.push(UiNode::Spacer);
        let mut children = vec![
            vstack(
                0.0,
                vec![
                    hstack(6.0, row),
                    subtitle(format!("[center]{}", self.long_footnote())),
                ],
            ),
            UiNode::divider(),
            self.next_week(self.clock.show_lunar),
            UiNode::divider(),
        ];
        let size = if self.clock.use_24h { 22.0 } else { 17.0 };
        let zones: Vec<UiNode> = self
            .cities(3)
            .into_iter()
            .map(|city| self.city_block(city, size))
            .collect();
        if zones.is_empty() {
            // 沒有選城市：空間留給節日
            children.push(vstack(CARD_GAP_COMPACT_DIP, self.occasions(MAX_OCCASIONS)));
        } else {
            children.push(hstack(12.0, zones));
            children.push(UiNode::divider());
            // 只剩一行的高度：兩個節日並排
            let today = self.now().epoch_day;
            let pair = self
                .moments(2)
                .iter()
                .map(|moment| vstack(0.0, vec![moment_tiny(moment, today)]).with_flex_share(1.0))
                .collect();
            children.push(hstack(24.0, pair));
        }
        card(GAP, children)
    }

    /// 上：時間與今天的資訊；下：接下來七天、節日與節氣，以及五座城市。
    fn giant_wide(&self) -> UiNode {
        let mut facts = self.day_facts();
        facts.extend(self.sun_facts());
        facts.truncate(5);
        let top = hstack(
            24.0,
            vec![
                vstack(
                    0.0,
                    vec![self.hero(self.giant_size()), subtitle(self.long_footnote())],
                )
                .with_flex_share(1.0),
                Self::fact_column(facts).with_width(150.0),
            ],
        );
        let week = self.next_week(self.clock.show_lunar);
        let moments = self.occasions(if self.clock.show_lunar { 3 } else { 4 });
        let zones: Vec<UiNode> = self
            .cities(5)
            .into_iter()
            .map(|city| self.short_city_line(city))
            .collect();
        // 沒有選城市：七天與節日各佔一欄
        let (left, zones) = if zones.is_empty() {
            (vec![week], moments)
        } else {
            let mut left = vec![week];
            left.extend(moments);
            (left, zones)
        };
        card(
            12.0,
            vec![
                top,
                UiNode::divider(),
                hstack(
                    24.0,
                    vec![
                        vstack(CARD_GAP_COMPACT_DIP, left).with_width(226.0),
                        vstack(CARD_GAP_COMPACT_DIP, zones).with_flex_share(1.0),
                    ],
                ),
            ],
        )
    }

    // ---- 農曆 ----

    fn lunar_heading(&self) -> Vec<UiNode> {
        let today = self.now().epoch_day;
        let day = lunar_from_epoch_day(today)
            .map_or_else(|| self.local_label.to_string(), format_lunar_short);
        let mut nodes = vec![flexible_text(
            format!("[moon] {day}"),
            20.0,
            600,
            SemanticColor::Primary,
        )];
        nodes.extend(ganzhi_year(today).map(caption));
        nodes
    }

    pub(super) fn lunar_facts(&self) -> Vec<(String, String)> {
        let today = self.now().epoch_day;
        let mut facts = Vec::with_capacity(4);
        facts.extend(moon_phase(today).map(|phase| ("月相".to_string(), phase.to_string())));
        facts.extend(
            self.term()
                .map(|term| ("節氣".to_string(), term.to_string())),
        );
        facts.push(("週數".to_string(), format!("第 {} 週", iso_week(today))));
        facts.push((
            "今年".to_string(),
            format!("第 {} 天", self.now().day_of_year()),
        ));
        facts
    }

    /// 接下來的節氣與節日，依日期排列，至多 [`MAX_OCCASIONS`] 個。
    pub(super) fn moments(&self, count: usize) -> Vec<Moment> {
        let mut moments =
            self.once_a_day(|c| &mut c.occasions, || self.compute_moments(MAX_OCCASIONS));
        moments.truncate(count);
        moments
    }

    /// 同上，一個一行。
    pub(super) fn occasions(&self, count: usize) -> Vec<UiNode> {
        let today = self.now().epoch_day;
        self.moments(count)
            .iter()
            .map(|moment| moment_line(moment, today))
            .collect()
    }

    fn compute_moments(&self, count: usize) -> Vec<Moment> {
        let today = self.now().epoch_day;
        let mut moments = terms_from(today + 1, count);
        // 清明同時是節氣與節日：只留節日那一筆
        moments.retain(|term| term.name != "清明");
        moments.extend(holidays_from(today, count));
        moments.sort_by_key(|moment| moment.day);
        moments.truncate(count);
        moments
    }

    /// 上：農曆日與時間、月相與節氣；中：帶農曆的七天；下：接下來的節日與節氣。
    fn lunar_large(&self) -> UiNode {
        let mut left = self.lunar_heading();
        left.push(self.hero(self.pick((44.0, 36.0, 38.0, 28.0))));
        left.push(subtitle(format!("{} · {}", self.long_date, self.weekday)));
        let mut children = vec![
            hstack(
                18.0,
                vec![
                    vstack(0.0, left).with_flex_share(1.0),
                    Self::fact_column(self.lunar_facts()).with_width(108.0),
                ],
            ),
            UiNode::divider(),
            self.next_week(true),
            UiNode::divider(),
        ];
        children.extend(self.occasions(4));
        card(7.0, children)
    }

    /// 左：農曆日、時間、月相與接下來的節日；右：帶農曆的整個月。
    fn lunar_wide(&self) -> UiNode {
        let now = self.now();
        let mut left = self.lunar_heading();
        left.push(self.hero(self.pick((40.0, 34.0, 36.0, 27.0))));
        left.push(subtitle(format!("{} · {}", self.long_date, self.weekday)));
        let mut children = vec![
            vstack(0.0, left),
            UiNode::divider(),
            Self::fact_column(self.lunar_facts().into_iter().take(3).collect()),
            UiNode::divider(),
        ];
        children.extend(self.occasions(4));
        card_row(
            16.0,
            vec![
                vstack(6.0, children).with_width(196.0),
                UiNode::v_divider(),
                vstack(
                    CARD_GAP_COMPACT_DIP,
                    vec![
                        section(&format!("{} 年 {} 月", now.year, now.month)),
                        self.once_a_day(
                            |c| &mut c.month,
                            || {
                                let style = DayStyle {
                                    today: now.epoch_day,
                                    notes: true,
                                    min_weeks: 0,
                                    marked: NO_MARKS,
                                };
                                month(now.year, now.month, false, style)
                            },
                        ),
                    ],
                )
                .with_flex_share(1.0),
            ],
        )
    }

    // ---- 圓形時鐘 ----

    /// 上：表盤與今天的資訊；下：五座城市。
    fn analog_large(&self) -> UiNode {
        let mut right = vec![flexible_text(
            &*self.short_date,
            17.0,
            600,
            SemanticColor::Primary,
        )];
        let mut facts = self.day_facts();
        facts.extend(self.sun_facts().into_iter().take(2));
        facts.truncate(5);
        right.extend(facts.into_iter().map(|(label, value)| fact(&label, value)));
        let mut children = vec![
            hstack(
                20.0,
                vec![
                    vstack(0.0, vec![dial(self.env, false).with_width(DIAL_LARGE)])
                        .with_width(DIAL_LARGE),
                    vstack(5.0, right).with_flex_share(1.0),
                ],
            ),
            UiNode::divider(),
        ];
        children.extend(self.city_lines(5, GAP));
        card(GAP, children)
    }

    /// 左：表盤與日期；右：八座城市與今天的日出日落。
    fn analog_wide(&self) -> UiNode {
        let mut left = vec![
            dial(self.env, false),
            vstack(
                2.0,
                vec![
                    text(
                        format!("[center]{}", self.short_date),
                        17.0,
                        600,
                        SemanticColor::Primary,
                    ),
                    subtitle(format!(
                        "[center]{}",
                        self.shown_lunar_full().unwrap_or(&self.long_date)
                    )),
                ],
            ),
            UiNode::divider(),
        ];
        let mut facts = self.sun_facts();
        facts.push((
            "週數".to_string(),
            format!("第 {} 週", iso_week(self.now().epoch_day)),
        ));
        left.push(Self::fact_column(facts));
        let size = if self.clock.use_24h { 24.0 } else { 19.0 };
        let cities = self.cities(8);
        let dense = cities.len() > 6;
        let rows: Vec<UiNode> = cities
            .chunks(2)
            .map(|pair| {
                let mut blocks: Vec<UiNode> = pair
                    .iter()
                    .map(|city| {
                        if dense {
                            self.dense_block(city, size)
                        } else {
                            self.city_block(city, size)
                        }
                    })
                    .collect();
                if blocks.len() < 2 && cities.len() > 1 {
                    blocks.push(vstack(0.0, Vec::new()).with_flex_share(1.0));
                }
                hstack(12.0, blocks)
            })
            .collect();
        // 一列城市的高度約等於三行文字
        let spare = 4 - rows.len();
        let right = if spare == 0 {
            vstack(0.0, Self::spread(Vec::new(), rows))
        } else {
            let mut nodes = rows;
            if !nodes.is_empty() {
                nodes.push(UiNode::divider());
            }
            if spare > 1 {
                nodes.push(self.next_week(self.clock.show_lunar));
            }
            nodes.push(vstack(
                CARD_GAP_COMPACT_DIP,
                self.occasions(if spare > 2 { MAX_OCCASIONS } else { 2 }),
            ));
            vstack(12.0, nodes)
        };
        card_row(
            20.0,
            vec![
                vstack(10.0, left).with_width(142.0),
                UiNode::v_divider(),
                right.with_flex_share(1.0),
            ],
        )
    }

    // ---- 只有指針 ----

    /// 多面表盤並排：本地在第一格，其餘依城市清單的順序；名稱與時差在表盤下方。
    pub(super) fn faces(&self, columns: usize, rows: usize) -> UiNode {
        let zones = self.cities(columns * rows - 1);
        // 面數不夠排成整齊的方格時縮減列數，每一面都放大
        let (columns, rows) = match (zones.len() + 1, columns) {
            (1, _) => (1, 1),
            (n @ (2 | 3), 2..) => (n, 1),
            (4, 2..) => (2, 2),
            _ => (columns, rows),
        };
        let mut faces = vec![(
            dial(self.env, true),
            self.local_label,
            self.weekday.to_string(),
        )];
        faces.extend(
            zones
                .into_iter()
                .map(|city| (self.city_hands(city), city.label, self.city_diff(city))),
        );
        // 逐列排列：第 n 欄取第 n、n + 欄數 … 面
        let column = |start: usize| {
            let mut children = Vec::with_capacity(rows * 2);
            for (face, name, note) in faces.iter().skip(start).step_by(columns) {
                children.push(face.clone());
                children.push(vstack(
                    0.0,
                    vec![
                        text(
                            format!("[center]{name}"),
                            FONT_BODY_MIN_DIP,
                            600,
                            SemanticColor::Primary,
                        ),
                        caption(format!("[center]{note}")),
                    ],
                ));
            }
            vstack(6.0, children).with_flex_share(1.0)
        };
        if columns == 1 && rows == 1 {
            return card(0.0, vec![dial(self.env, true)]);
        }
        if columns == 1 {
            let mut children = Vec::with_capacity(4);
            for (face, name, note) in &faces {
                children.push(face.clone());
                children.push(caption(format!("[center]{name} · {note}")));
            }
            return card(6.0, children);
        }
        card_row(16.0, (0..columns).map(column).collect())
    }

    /// 其他城市只有指針的一面錶：不走秒針，每分鐘才重畫一次；每秒更新的只有本地那一面。
    pub(super) fn city_hands(&self, city: &City) -> UiNode {
        let mut env = self.env;
        env.offset_minutes = city_offset_at(city, self.env.now_ms);
        let mut node = dial(env, true);
        if let UiNode::AnalogClock {
            second,
            show_seconds,
            ..
        } = &mut node
        {
            (*second, *show_seconds) = (0, false);
        }
        node
    }

    // ---- 只有數字 ----

    /// 今天的六個數字；不知道城市時沒有日出與日落，剩四個。
    fn figures(&self) -> Vec<(String, String)> {
        let now = self.now();
        let left = days_from_civil(now.year + 1, 1, 1) - now.epoch_day;
        let mut figures = vec![
            ("日期".to_string(), self.month_day.clone()),
            ("星期".to_string(), weekday_text(now.epoch_day).to_string()),
            ("週數".to_string(), iso_week(now.epoch_day).to_string()),
        ];
        figures.extend(self.sun_facts().into_iter().take(2));
        figures.push(("今年還剩".to_string(), format!("{left} 天")));
        figures
    }

    /// `columns` 欄的數字方格。
    fn figure_grid(&self, columns: usize, gap: f32) -> UiNode {
        let size = if self.clock.use_24h { 24.0 } else { 18.0 };
        vstack(
            gap,
            self.figures()
                .chunks(columns)
                .map(|row| {
                    let mut tiles: Vec<UiNode> = row
                        .iter()
                        .map(|(label, value)| tile(label, &**value, size).with_flex_share(1.0))
                        .collect();
                    while tiles.len() < columns {
                        tiles.push(vstack(0.0, Vec::new()).with_flex_share(1.0));
                    }
                    hstack(16.0, tiles)
                })
                .collect(),
        )
    }

    /// 上：時間；下：兩列三欄的數字。
    fn figures_large(&self) -> UiNode {
        let mut row = vec![UiNode::Spacer];
        row.extend(self.hero_parts(self.giant_size()));
        row.push(UiNode::Spacer);
        card(
            20.0,
            vec![
                UiNode::Spacer,
                hstack(6.0, row),
                UiNode::divider(),
                self.figure_grid(3, 20.0),
                UiNode::Spacer,
            ],
        )
    }

    /// 左：時間、接下來七天與節日；右：三列兩欄的數字。
    fn figures_wide(&self) -> UiNode {
        let size = self.pick((80.0, 54.0, 66.0, 44.0));
        let left = vec![
            UiNode::Spacer,
            self.hero(size),
            UiNode::Spacer,
            UiNode::divider(),
            UiNode::Spacer,
            self.next_week(self.clock.show_lunar),
            UiNode::Spacer,
            vstack(CARD_GAP_COMPACT_DIP, self.occasions(3)),
        ];
        card_row(
            24.0,
            vec![
                vstack(0.0, left).with_width(236.0),
                UiNode::v_divider(),
                vstack(
                    0.0,
                    vec![UiNode::Spacer, self.figure_grid(2, 28.0), UiNode::Spacer],
                )
                .with_flex_share(1.0),
            ],
        )
    }
}

/// 4×4 表盤直徑 (DIP)。
const DIAL_LARGE: f32 = 124.0;
