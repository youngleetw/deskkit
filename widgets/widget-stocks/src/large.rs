//! 大卡片：4×4 與 6×4，各有自己的內容與排列。
//!
//! 清單樣式：漲跌家數與表現最好、最差的一檔在上，下面列出全部股票；六檔以內每檔有走勢線與
//! 一個月漲跌，更多時改為一行一檔（最多十二檔都放得下），三檔以內改為每檔列出明細。
//! 焦點樣式：當日報價、一個月走勢與價格在期間高低之間的位置、最近五個交易日。
//! 期間數字全部由收到的一個月日收盤計算；沒有歷史時不顯示那一區。

use super::compact::{fit_price, narrow_pct, text_width};
use super::{
    CARD_PADDING_DIP, Entry, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, PERIOD_LABEL, Quote,
    SemanticColor, StockStyle, StocksWidget, Trend, UiNode, WidgetSize, column, detail_row,
    flush_right, format_pct, format_price, in_session, is_tw_symbol, is_us_symbol, opens,
    period_caption, row, small_text, text_node,
};

/// 大卡片內容的高度 (DIP)。
const CONTENT_HEIGHT: f32 = 304.0;
/// 標題列、摘要（含分隔線）與頁尾，各連同與相鄰內容的間距。
const TITLE_DIP: f32 = 26.0;
const SUMMARY_DIP: f32 = 50.0;
const FOOTER_DIP: f32 = 22.0;
/// 清單各區之間的距離：六檔有走勢線時剛好放得下。
const LIST_GAP: f32 = 6.0;
/// 有走勢線的清單至多幾檔；再多就一行一檔。
const CHART_ROWS: usize = 6;
/// 每一檔都列出明細的清單至多幾檔。
const DETAILED_ROWS: usize = 3;
/// 清單價格欄與漲跌幅欄的寬度。
const PRICE_WIDTH: f32 = 76.0;
const PCT_WIDTH: f32 = 60.0;
/// 最近幾個交易日。
const RECENT_DAYS: usize = 5;
/// 報價在這個時間（秒）內才算仍在交易。
const LIVE_QUOTE_S: u64 = 20 * 60;

const DIVIDER: UiNode = UiNode::Divider { vertical: false };

fn change_pct(from: f64, to: f64) -> Option<f64> {
    (from > 0.0).then_some((to - from) / from * 100.0)
}

impl Quote {
    /// 一個月走勢期間的漲跌幅（%）。
    pub(crate) fn month_change(&self) -> Option<f64> {
        change_pct(*self.closes.first()?, *self.closes.last()?).filter(|_| self.closes.len() > 1)
    }

    /// 最近五個交易日的漲跌幅（%）。
    pub(crate) fn week_change(&self) -> Option<f64> {
        let from = self.closes.len().checked_sub(RECENT_DAYS + 1)?;
        change_pct(*self.closes.get(from)?, *self.closes.last()?)
    }

    fn average(&self) -> Option<f64> {
        let count = u32::try_from(self.closes.len()).ok().filter(|n| *n > 1)?;
        Some(self.closes.iter().sum::<f64>() / f64::from(count))
    }

    /// 期間內單日漲跌幅的 `(最大, 最小)`。
    fn daily_extremes(&self) -> Option<(f64, f64)> {
        let days = self
            .closes
            .windows(2)
            .filter_map(|d| change_pct(d[0], d[1]));
        days.fold(None, |found, pct| {
            let (high, low) = found.unwrap_or((pct, pct));
            Some((pct.max(high), pct.min(low)))
        })
    }

    /// 最近幾個交易日的 `(收盤價, 漲跌幅)`，由近到遠；第一個是目前的報價。
    fn recent_days(&self) -> Vec<(f64, f64)> {
        let mut days: Vec<(f64, f64)> = self
            .closes
            .windows(2)
            .rev()
            .take(RECENT_DAYS)
            .filter_map(|d| Some((d[1], change_pct(d[0], d[1])?)))
            .collect();
        if let (Some(latest), Some((_, pct))) = (days.first_mut(), self.change()) {
            *latest = (self.price, pct);
        }
        days
    }
}

fn right_cell(node: UiNode, width: f32) -> UiNode {
    flush_right(node).with_width(width)
}

fn card(columns: Vec<UiNode>, gap: f32, horizontal: bool) -> UiNode {
    let padding = CARD_PADDING_DIP;
    if horizontal {
        UiNode::HStack {
            gap,
            padding,
            children: columns,
        }
    } else {
        UiNode::VStack {
            gap,
            padding,
            children: columns,
        }
    }
}

impl StocksWidget {
    /// 期間漲跌的紅綠；舊報價為次要色（同 [`Self::entry_color`]）。
    fn period_color(&self, entry: &Entry, pct: f64) -> SemanticColor {
        if self.outdated_since(entry).is_some() {
            SemanticColor::Secondary
        } else {
            self.trend_color(Trend::of(pct))
        }
    }

    pub(crate) fn period_pct(&self, entry: &Entry, text: String, pct: f64) -> UiNode {
        text_node(
            text,
            FONT_SECONDARY_MIN_DIP,
            600,
            self.period_color(entry, pct),
            true,
        )
    }

    /// 走勢圖上方的說明：左為期間、右為期間漲跌幅。
    pub(crate) fn period_row(&self, label: &str, entry: &Entry) -> UiNode {
        let mut cells = vec![
            small_text(label, FONT_SECONDARY_MIN_DIP, false),
            UiNode::Spacer,
        ];
        let month = entry.quote.as_ref().and_then(Quote::month_change);
        cells.extend(month.map(|pct| self.period_pct(entry, format_pct(pct), pct)));
        row(6.0, cells)
    }

    /// 旁邊寫著期間漲跌的走勢線：顏色跟著這段期間，不跟著當日漲跌，線與數字才不會矛盾。
    pub(crate) fn period_spark(&self, entry: &Entry) -> UiNode {
        let month = entry.quote.as_ref().and_then(Quote::month_change);
        let color = month.map_or(SemanticColor::Secondary, |pct| {
            self.period_color(entry, pct)
        });
        Self::colored_spark(entry, color)
    }

    pub(crate) fn render_large(&self, first: &Entry, now_ms: u64) -> UiNode {
        match self.shown_style() {
            StockStyle::Watchlist => self.large_list(first, now_ms),
            StockStyle::Focus => self.large_focus(first, now_ms),
        }
    }

    pub(crate) fn render_xlarge(&self, first: &Entry, now_ms: u64) -> UiNode {
        match self.shown_style() {
            StockStyle::Watchlist => self.wide_list(first, now_ms),
            StockStyle::Focus => self.wide_focus(first, now_ms),
        }
    }

    /// 這一檔的市場狀態；只說明知道交易時段的台股與美股。國定假日無從得知，所以開盤時段內沒有新報價時不說明。
    pub(crate) fn market_state(entry: &Entry, now_ms: u64) -> Option<&'static str> {
        let quote = entry.quote.as_ref()?;
        let open = if is_tw_symbol(&entry.symbol) {
            in_session(now_ms, 8 * 3600, 9 * 60, 13 * 60 + 30)
        } else if is_us_symbol(&entry.symbol, &quote.currency) {
            // 涵蓋夏令與冬令時間
            in_session(now_ms, 0, 13 * 60 + 30, 21 * 60)
        } else {
            return None;
        };
        if !open {
            return Some("已收盤");
        }
        let live = quote.time_s > 0 && (now_ms / 1_000).abs_diff(quote.time_s) < LIVE_QUOTE_S;
        live.then_some("交易中")
    }

    /// 4×4 清單：摘要、全部股票，左下角是更新時間。平時摘要就在標題列的位置，六檔有走勢線時才放得下；
    /// 報價過期或沒有更新成功時改為標題與狀態——過去的漲跌家數沒有意義。
    fn large_list(&self, first: &Entry, now_ms: u64) -> UiNode {
        const PLACE: (WidgetSize, f32) = (WidgetSize::Large4x4, 304.0);
        let entries = &self.entries;
        let current = self.title_mark(first, PLACE.0, now_ms).is_none();
        let summary = self.summary(true).filter(|_| current);
        let footer = self.footer(now_ms);
        if entries.len() <= DETAILED_ROWS {
            let mut children = vec![self.list_title(first, PLACE, None, now_ms)];
            children.extend(self.detailed_rows(entries, now_ms));
            children.push(footer);
            return card(children, LIST_GAP, false);
        }
        let mut children = Vec::with_capacity(4);
        let mut available = CONTENT_HEIGHT - FOOTER_DIP;
        if let Some(summary) = summary {
            children.extend([summary, DIVIDER]);
            available -= SUMMARY_DIP;
        } else {
            children.push(self.list_title(first, PLACE, None, now_ms));
            available -= TITLE_DIP;
        }
        children.push(if entries.len() > CHART_ROWS {
            self.line_rows(entries, available, now_ms)
        } else {
            self.chart_rows(entries, (78.0, 56.0, PRICE_WIDTH), now_ms)
        });
        children.push(footer);
        card(children, LIST_GAP, false)
    }

    /// 6×4 清單：左側是第一檔的明細，右側是摘要與其他全部股票。
    fn wide_list(&self, first: &Entry, now_ms: u64) -> UiNode {
        const LEFT: f32 = 184.0;
        let place = (WidgetSize::XLarge6x4, LEFT);
        let mut left = vec![
            row(6.0, self.symbol_title_cells(first, 18, place, now_ms)),
            self.hero_price(first, LEFT),
        ];
        if Self::has_spark(first) {
            left.push(column(
                4.0,
                vec![
                    self.period_row(PERIOD_LABEL, first),
                    self.period_spark(first),
                ],
            ));
        } else {
            left.push(UiNode::Spacer);
        }
        left.push(column(3.0, self.facts(first, 5, now_ms)));
        left.push(self.footer(now_ms));
        let rest = self.entries.get(1..).unwrap_or_default();
        let detailed = rest.len() <= DETAILED_ROWS;
        let right_gap = if detailed { 8.0 } else { LIST_GAP };
        let summary = self.summary(false).filter(|_| !detailed);
        // 摘要算的是全部股票，標題也寫全部
        let heading = if summary.is_some() {
            format!("全部 {} 檔", self.entries.len())
        } else {
            "其他股票".to_string()
        };
        let mut title = vec![
            text_node(heading, 13.0, 600, SemanticColor::Secondary, false),
            UiNode::Spacer,
        ];
        title.push(self.refresh.button());
        let mut right = vec![row(8.0, title)];
        if let ([only], true) = (rest, detailed) {
            // 右半張只有一檔：和焦點樣式一樣列出走勢、區間與最近的交易日
            right.push(self.quote_row(only, now_ms));
            right.extend(self.history(only).into_iter().skip(1));
            if !Self::has_spark(only) {
                right.extend([column(3.0, self.facts(only, 5, now_ms)), UiNode::Spacer]);
            }
        } else if detailed {
            right.extend(self.detailed_rows(rest, now_ms));
        } else {
            let mut available = CONTENT_HEIGHT - TITLE_DIP;
            if let Some(summary) = summary {
                right.extend([summary, DIVIDER]);
                available -= SUMMARY_DIP;
            }
            right.push(if rest.len() > CHART_ROWS {
                self.line_rows(rest, available, now_ms)
            } else {
                self.chart_rows(rest, (63.0, 54.0, 61.0), now_ms)
            });
        }
        card(
            vec![
                column(8.0, left).with_width(LEFT),
                UiNode::Divider { vertical: true },
                column(right_gap, right).with_flex_share(1.0),
            ],
            14.0,
            true,
        )
    }

    /// 4×4 焦點：當日報價與昨收、一個月走勢與區間、最近五個交易日。
    fn large_focus(&self, first: &Entry, now_ms: u64) -> UiNode {
        let place = (WidgetSize::Large4x4, 304.0);
        let mut children = vec![self.symbol_title_row(first, 24, place, now_ms)];
        children.push(row(
            16.0,
            vec![
                self.hero_price(first, 152.0).with_flex_share(1.0),
                column(3.0, self.day_facts(first, now_ms)).with_width(136.0),
            ],
        ));
        children.extend(self.history(first));
        let mut footer = vec![self.footer(now_ms), UiNode::Spacer];
        footer.extend(Self::market_and_currency(first, now_ms));
        children.push(row(8.0, footer));
        card(children, 8.0, false)
    }

    /// 6×4 焦點：左欄是報價與各期間的數字，右欄是走勢、區間與最近五個交易日。
    fn wide_focus(&self, first: &Entry, now_ms: u64) -> UiNode {
        const LEFT: f32 = 168.0;
        let place = (WidgetSize::XLarge6x4, LEFT);
        let left = vec![
            row(6.0, self.symbol_title_cells(first, 14, place, now_ms)),
            self.hero_price(first, LEFT),
            DIVIDER,
            column(6.0, self.facts(first, 7, now_ms)),
            UiNode::Spacer,
            self.footer(now_ms),
        ];
        let mut head = Vec::new();
        if Self::has_spark(first) {
            head.push(period_caption());
        }
        head.push(UiNode::Spacer);
        head.extend(Self::market_and_currency(first, now_ms));
        head.push(self.refresh.button());
        let mut right = vec![row(8.0, head)];
        let mut history = self.history(first);
        if Self::has_spark(first) {
            // 期間說明已經在右欄頂端；圖夠大，另外標出兩端
            history.remove(0);
            let end = |text| text_node(text, 11.5, 500, SemanticColor::Tertiary, false);
            let ends = row(0.0, vec![end("1 個月前"), UiNode::Spacer, end("最新")]);
            history[0] = column(
                4.0,
                vec![self.period_spark(first), ends, Self::range_row(first)],
            );
        }
        right.extend(history);
        card(
            vec![
                column(8.0, left).with_width(LEFT),
                UiNode::Divider { vertical: true },
                column(8.0, right).with_flex_share(1.0),
            ],
            14.0,
            true,
        )
    }

    /// 現價與當日漲跌。
    fn hero_price(&self, entry: &Entry, width: f32) -> UiNode {
        let (price, size) = Self::price_in(entry, 30.0, 18.0, width);
        let lines = vec![
            text_node(price, size, 500, self.price_color(entry), true),
            self.change_or_pct(entry, width),
        ];
        opens(entry, column(0.0, lines))
    }

    fn market_and_currency(entry: &Entry, now_ms: u64) -> Option<UiNode> {
        let currency = entry.quote.as_ref().map_or("", |q| q.currency.as_str());
        let parts: Vec<&str> = [Self::market_state(entry, now_ms).unwrap_or(""), currency]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect();
        (!parts.is_empty()).then(|| small_text(parts.join(" · "), FONT_SECONDARY_MIN_DIP, false))
    }

    /// 4×4 焦點當日報價右側的明細。
    fn day_facts(&self, entry: &Entry, now_ms: u64) -> Vec<UiNode> {
        let Some(quote) = &entry.quote else {
            return vec![UiNode::Spacer];
        };
        let mut rows = Vec::new();
        if let Some(prev) = quote.prev_close {
            rows.push(detail_row("昨收", format_price(prev)));
        }
        if let Some(pct) = quote.week_change() {
            rows.push(self.change_row(entry, "近 5 日", pct));
        }
        if quote.time_s > 0 {
            let time = self.format_local_time(quote.time_s, now_ms);
            rows.push(detail_row("報價時間", time));
        }
        rows
    }

    /// 期間明細（2×4 為四列、6×4 焦點為七列），由重要到次要，至多 `limit` 列；沒有的數字不列。
    pub(crate) fn facts(&self, entry: &Entry, limit: usize, now_ms: u64) -> Vec<UiNode> {
        let Some(quote) = &entry.quote else {
            return Vec::new();
        };
        let wide = limit > 6;
        let extremes = quote.daily_extremes().filter(|_| wide);
        let range = quote.spark_range.filter(|_| !wide);
        let price =
            |label: &str, value: Option<f64>| value.map(|v| detail_row(label, format_price(v)));
        let change =
            |label: &str, pct: Option<f64>| pct.map(|pct| self.change_row(entry, label, pct));
        let rows = [
            price("昨收", quote.prev_close),
            price("1 個月最高", range.map(|(high, _)| high)),
            price("1 個月最低", range.map(|(_, low)| low)),
            change("近 5 日", quote.week_change()),
            change("近 1 個月", quote.month_change().filter(|_| wide)),
            price("1 個月平均", quote.average().filter(|_| wide)),
            change(
                "單日最大漲",
                extremes.map(|(high, _)| high).filter(|p| *p > 0.0),
            ),
            change(
                "單日最大跌",
                extremes.map(|(_, low)| low).filter(|p| *p < 0.0),
            ),
            (quote.time_s > 0)
                .then(|| detail_row("報價時間", self.format_local_time(quote.time_s, now_ms))),
        ];
        rows.into_iter().flatten().take(limit).collect()
    }

    /// 期間漲跌明細：與當日漲跌相同的紅綠與箭頭。
    pub(crate) fn change_row(&self, entry: &Entry, label: &str, pct: f64) -> UiNode {
        row(
            8.0,
            vec![
                small_text(label, FONT_BODY_MIN_DIP, false),
                UiNode::Spacer,
                text_node(
                    format_pct(pct),
                    FONT_BODY_MIN_DIP,
                    500,
                    self.period_color(entry, pct),
                    true,
                ),
            ],
        )
    }

    /// 期間最低價、目前價格的位置、期間最高價。
    fn range_row(entry: &Entry) -> UiNode {
        let Some((quote, (high, low))) =
            entry.quote.as_ref().and_then(|q| Some((q, q.spark_range?)))
        else {
            return UiNode::Spacer;
        };
        let text = |label: &str, value: f64| {
            let (price, size) = fit_price(value, 12.0, 12.0, 64.0);
            small_text(format!("{label} {price}"), size, true)
        };
        let mut cells = vec![text("最低", low)];
        if high > low {
            #[allow(clippy::cast_possible_truncation)]
            let at = ((quote.price - low) / (high - low)).clamp(0.0, 1.0) as f32;
            cells.push(
                UiNode::RangeBar {
                    start: 0.0,
                    end: 1.0,
                    marker: Some(at),
                    start_color: SemanticColor::Tertiary,
                    end_color: SemanticColor::Tertiary,
                }
                .with_flex_share(1.0),
            );
        } else {
            cells.push(UiNode::Spacer);
        }
        cells.push(text("最高", high));
        row(8.0, cells)
    }

    /// 一個月走勢與最近的交易日；沒有歷史時為彈性間隔。
    fn history(&self, entry: &Entry) -> Vec<UiNode> {
        if !Self::has_spark(entry) {
            return vec![UiNode::Spacer];
        }
        let days = entry
            .quote
            .as_ref()
            .map(Quote::recent_days)
            .unwrap_or_default();
        let count = u8::try_from(days.len()).map_or(1.0, f32::from);
        let heading = row(
            0.0,
            vec![
                small_text(
                    format!("最近 {} 個交易日", days.len()),
                    FONT_SECONDARY_MIN_DIP,
                    false,
                )
                .with_flex_share((count - 1.0).max(1.0)),
                small_text("最新", FONT_SECONDARY_MIN_DIP, false).with_flex_share(1.0),
            ],
        );
        // 由舊到新，和上面走勢線的方向一致
        let cells = days.iter().rev().map(|(close, pct)| {
            let (price, size) = fit_price(*close, 12.0, 12.0, 52.0);
            column(
                1.0,
                vec![
                    text_node(price, size, 500, SemanticColor::Primary, true),
                    text_node(
                        narrow_pct(*pct),
                        FONT_SECONDARY_MIN_DIP,
                        600,
                        self.period_color(entry, *pct),
                        true,
                    ),
                ],
            )
            .with_flex_share(1.0)
        });
        vec![
            DIVIDER,
            column(
                4.0,
                vec![
                    self.period_row(PERIOD_LABEL, entry),
                    self.period_spark(entry),
                    Self::range_row(entry),
                ],
            ),
            DIVIDER,
            column(3.0, vec![heading, row(0.0, cells.collect())]),
        ]
    }

    /// 漲跌家數、表現最好與最差的一檔；有漲跌的股票不到四檔時清單本身就看得出來。
    /// `refresh` 時最右邊放更新按鈕（摘要就是卡片的第一列）。
    fn summary(&self, refresh: bool) -> Option<UiNode> {
        let mut ranked: Vec<(&Entry, f64, Trend)> = self
            .entries
            .iter()
            .filter(|e| self.outdated_since(e).is_none())
            .filter_map(|e| {
                let quote = e.quote.as_ref()?;
                Some((e, quote.change()?.1, quote.trend()?))
            })
            .collect();
        if ranked.len() < 4 {
            return None;
        }
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        let count = |trend| ranked.iter().filter(|m| m.2 == trend).count();
        let label = |text: &str| small_text(text, FONT_SECONDARY_MIN_DIP, false);
        let tally = |text: String, trend| {
            text_node(
                text,
                FONT_BODY_MIN_DIP,
                600,
                self.trend_color(Some(trend)),
                true,
            )
        };
        let mut counts = vec![
            tally(format!("\u{25B2} {}", count(Trend::Up)), Trend::Up),
            tally(format!("\u{25BC} {}", count(Trend::Down)), Trend::Down),
        ];
        let flat = count(Trend::Flat);
        if flat > 0 {
            counts.push(tally(format!("平 {flat}"), Trend::Flat));
        }
        counts.push(UiNode::Spacer);
        let mover =
            |title: &str, button: Option<UiNode>, (entry, pct, _): &(&Entry, f64, Trend)| {
                column(
                    1.0,
                    vec![
                        match button {
                            Some(button) => row(4.0, vec![label(title), UiNode::Spacer, button]),
                            None => label(title),
                        },
                        row(
                            4.0,
                            vec![
                                Self::symbol_node(entry, FONT_SECONDARY_MIN_DIP, 8),
                                text_node(
                                    narrow_pct(*pct),
                                    FONT_SECONDARY_MIN_DIP,
                                    600,
                                    self.entry_color(entry),
                                    true,
                                ),
                                UiNode::Spacer,
                            ],
                        ),
                    ],
                )
                .with_flex_share(1.0)
            };
        Some(row(
            8.0,
            vec![
                column(1.0, vec![label("漲跌家數"), row(6.0, counts)]).with_width(if flat > 0 {
                    92.0
                } else {
                    64.0
                }),
                mover("表現最佳", None, ranked.first()?),
                mover(
                    "表現最差",
                    refresh.then(|| self.refresh.button()),
                    ranked.last()?,
                ),
            ],
        ))
    }

    /// 一檔兩行：名稱、走勢線、一個月漲跌幅、現價與當日漲跌。走勢線與
    /// 一個月的數字用次要色，紅綠只有「今日」一欄：同一列不會一紅一綠，與 2×4 的清單相同。
    /// `widths` 為名稱、一個月漲跌幅與價格三欄的寬度。
    fn chart_rows(&self, entries: &[Entry], widths: (f32, f32, f32), now_ms: u64) -> UiNode {
        let (name, month, price_w) = widths;
        let mut rows = Vec::with_capacity(entries.len() + 1);
        if entries.iter().any(Self::has_spark) {
            rows.push(row(
                8.0,
                vec![
                    row(0.0, vec![UiNode::Spacer]).with_width(name),
                    period_caption().with_flex_share(1.0),
                    right_cell(small_text("今日", FONT_SECONDARY_MIN_DIP, false), price_w),
                ],
            ));
        }
        rows.extend(entries.iter().map(|entry| {
            let middle = |children: Vec<UiNode>| {
                let mut slot = vec![UiNode::Spacer];
                slot.extend(children);
                slot.push(UiNode::Spacer);
                column(0.0, slot)
            };
            let (price, size) = Self::price_in(entry, 13.0, 13.0, price_w);
            let change = entry.quote.as_ref().and_then(Quote::month_change);
            let change = change.map(|pct| {
                let text = format_pct(pct);
                let color = SemanticColor::Secondary;
                flush_right(text_node(text, FONT_SECONDARY_MIN_DIP, 500, color, true))
            });
            let cells = vec![
                middle(vec![
                    Self::symbol_node(entry, 13.0, 12),
                    self.name_node(entry, FONT_SECONDARY_MIN_DIP, 12, now_ms),
                ])
                .with_width(name),
                Self::neutral_spark(entry).with_flex_share(1.0),
                middle(change.into_iter().collect()).with_width(month),
                middle(vec![
                    flush_right(text_node(price, size, 500, self.price_color(entry), true)),
                    flush_right(self.pct_node(entry, FONT_SECONDARY_MIN_DIP)),
                ])
                .with_width(price_w),
            ];
            opens(entry, row(8.0, cells))
        }));
        column(0.0, rows)
    }

    /// 一行一檔：代號與名稱、價格、漲跌幅。
    fn line_rows(&self, entries: &[Entry], available: f32, now_ms: u64) -> UiNode {
        /// 13 DIP 文字的列高
        const LINE: f32 = 18.0;
        let count = f32::from(u8::try_from(entries.len()).unwrap_or(u8::MAX));
        let gap = ((available - count * LINE) / (count - 1.0).max(1.0))
            .floor()
            .clamp(0.0, 14.0);
        let rows = entries.iter().map(|entry| {
            let (price, size) = Self::price_in(entry, 13.0, 13.0, PRICE_WIDTH);
            let line = row(
                6.0,
                vec![
                    self.symbol_name_row(entry, 14, now_ms).with_flex_share(1.0),
                    right_cell(
                        text_node(price, size, 500, self.price_color(entry), true),
                        PRICE_WIDTH,
                    ),
                    right_cell(self.pct_node(entry, FONT_SECONDARY_MIN_DIP), PCT_WIDTH),
                ],
            );
            opens(entry, line)
        });
        column(gap, rows.collect())
    }

    /// 代號、名稱、現價與漲跌幅同一行。
    fn quote_row(&self, entry: &Entry, now_ms: u64) -> UiNode {
        let (price, size) = Self::price_in(entry, 15.0, 13.0, 84.0);
        let mut cells = vec![
            self.symbol_name_row(entry, 12, now_ms).with_flex_share(1.0),
            text_node(price, size, 600, self.price_color(entry), true),
        ];
        if entry.quote.is_some() {
            cells.push(self.pct_node(entry, FONT_BODY_MIN_DIP));
        }
        opens(entry, row(8.0, cells))
    }

    /// 三檔以內：每一檔有自己的走勢圖與明細，之間以細線分開。
    fn detailed_rows(&self, entries: &[Entry], now_ms: u64) -> Vec<UiNode> {
        let limit = if entries.len() == DETAILED_ROWS { 3 } else { 5 };
        let mut out = Vec::with_capacity(entries.len() * 2);
        for entry in entries {
            if !out.is_empty() {
                out.push(DIVIDER);
            }
            let mut block = vec![self.quote_row(entry, now_ms)];
            let facts = self.facts(entry, limit, now_ms);
            if facts.is_empty() {
                block.push(UiNode::Spacer);
            } else {
                let mut facts = vec![UiNode::Spacer, column(1.0, facts), UiNode::Spacer];
                if !Self::has_spark(entry) {
                    facts.remove(0);
                }
                block.push(row(
                    14.0,
                    vec![
                        // 上面那一行寫的是當日漲跌，走勢線自己標一個月的
                        column(2.0, self.month_spark(entry)).with_flex_share(1.0),
                        column(0.0, facts).with_width(144.0),
                    ],
                ));
            }
            out.push(column(2.0, block));
        }
        out
    }

    /// 漲跌金額與漲跌幅；這一行放不下時只寫漲跌幅。
    pub(crate) fn change_or_pct(&self, entry: &Entry, width: f32) -> UiNode {
        let change = self.change_node(entry, FONT_BODY_MIN_DIP);
        let fits = matches!(&change, UiNode::Text { content, size, .. }
            if text_width(content, *size) <= width);
        if fits {
            change
        } else {
            self.pct_node(entry, FONT_BODY_MIN_DIP)
        }
    }
}
