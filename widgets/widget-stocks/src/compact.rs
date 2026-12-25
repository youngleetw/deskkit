//! 窄卡片：直條 1×2、橫條 2×1 與高型 2×4。
//!
//! 1×2 與 2×1 固定顯示清單的第一檔（名稱、價格、漲跌），兩種樣式相同；放不下的價格依序
//! 去掉小數、改以「萬」「億」表示，字級不小於下限。狀態（過期、更新失敗）放在名稱的位置。

use super::{
    CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, Entry, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP,
    NOT_FOUND, PLACEHOLDER, Quote, SemanticColor, StockStyle, StocksWidget, UPDATE_FAILED, UiNode,
    WidgetSize, clip_name, column, detail_row, flush_right, format_pct, format_price,
    group_thousands, index_alias, index_code, more_caption, opens, row, signed, small_text,
    text_node,
};

/// 1×2 的內容寬度 (DIP)。
const NARROW_WIDTH: f32 = 52.0;
/// 2×1 的內容寬度 (DIP)。
const SHORT_WIDTH: f32 = 140.0;
/// 2×4 的內容寬度 (DIP)。
const TALL_WIDTH: f32 = 128.0;
/// 2×4 清單列出四檔時，走勢線右側價格欄的寬度 (DIP)。
const TALL_PRICE_WIDTH: f32 = 60.0;
/// 2×4 清單至多幾檔。
const TALL_ROWS: usize = 4;
/// 股票很多時 2×4 不畫走勢線，改為列出七檔。
const TALL_COMPACT_ROWS: usize = 7;
const TALL_COMPACT_FROM: usize = 7;

/// 半粗體文字的概略寬度 (DIP)，略為高估；數字為等寬。
pub(crate) fn text_width(text: &str, size: f32) -> f32 {
    let em: f32 = text
        .chars()
        .map(|c| match c {
            '.' | ',' | ' ' => 0.27,
            '(' | ')' => 0.35,
            '%' => 0.86,
            '\u{25B2}' | '\u{25BC}' => 0.8,
            c if c.is_ascii_digit() => 0.58,
            c if c.is_ascii() => 0.68,
            _ => 1.0,
        })
        .sum();
    em * size
}

/// 以「萬」「億」表示的價格；只有完整價格放不下時才使用。
fn price_in_units(value: f64) -> String {
    let (scaled, unit) = if value >= 1e8 {
        (value / 1e8, "億")
    } else {
        (value / 1e4, "萬")
    };
    let decimals = if scaled < 100.0 {
        2
    } else {
        usize::from(scaled < 1_000.0)
    };
    let text = format!("{scaled:.decimals$}");
    let grouped = match text.split_once('.') {
        Some((int, frac)) => format!("{}.{frac}", group_thousands(int)),
        None => group_thousands(&text),
    };
    format!("{grouped}{unit}")
}

/// 放得進 `width` 的價格與字級：先縮小字級到 `min`，再依序去掉多餘的零、小數，最後改用萬、億。
pub(crate) fn fit_price(value: f64, base: f32, min: f32, width: f32) -> (String, f32) {
    let full = format_price(value);
    let mut forms = vec![full.clone()];
    if value >= 1_000.0 {
        let int = |v: f64| group_thousands(&format!("{v:.0}"));
        if let Some(whole) = full.strip_suffix(".00") {
            forms.push(whole.to_string());
        } else {
            if let Some((whole, frac)) = format!("{value:.1}").split_once('.') {
                forms.push(format!("{}.{frac}", group_thousands(whole)));
            }
            forms.push(int(value));
        }
    }
    if value >= 1e5 {
        forms.push(price_in_units(value));
    }
    let text = forms
        .iter()
        .find(|text| text_width(text, min) <= width)
        .or(forms.last())
        .cloned()
        .unwrap_or(full);
    let size = (width / text_width(&text, 1.0) * 2.0).floor() / 2.0;
    (text, size.clamp(min, base))
}

/// 1×2 的漲跌幅：10% 以上取一位小數、100% 以上取整數，維持一行。
pub(crate) fn narrow_pct(pct: f64) -> String {
    let abs = pct.abs();
    if abs < 9.995 {
        return format_pct(pct);
    }
    let body = if abs < 99.95 {
        format!("{abs:.1}%")
    } else {
        format!("{}%", group_thousands(&format!("{abs:.0}")))
    };
    signed(pct, &body, false)
}

/// 置中的單行文字。
fn centered(content: &str, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    text_node(format!("[center]{content}"), size, weight, color, true)
}

fn card(padding: f32, gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding,
        children,
    }
}

impl StocksWidget {
    /// 沒有代號時的 1×2 與 2×1。
    pub(crate) fn slim_empty_card(size: WidgetSize) -> UiNode {
        let mut children = vec![UiNode::Spacer];
        if size == WidgetSize::Narrow1x2 {
            let line = |text| centered(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary);
            children.extend([
                centered("股市", FONT_BODY_MIN_DIP, 600, SemanticColor::Primary),
                line("請在設定"),
                line("輸入代號"),
            ]);
        } else {
            children.extend([
                text_node(
                    "股市",
                    FONT_BODY_MIN_DIP,
                    600,
                    SemanticColor::Primary,
                    false,
                ),
                small_text("請在設定中輸入代號", FONT_SECONDARY_MIN_DIP, false),
            ]);
        }
        children.push(UiNode::Spacer);
        card(CARD_PADDING_SLIM_DIP, 2.0, children)
    }

    /// 完全沒有報價時的短句，1×2 每行至多四個字。
    fn slim_empty_lines(&self) -> &'static [&'static str] {
        if let Some(note) = self.refresh.note() {
            return match note {
                "請稍後再試" => &["請稍後", "再試"],
                "更新失敗" => &["更新失敗"],
                "剛更新過" => &["剛更新過"],
                _ => &["更新中…"],
            };
        }
        if self.last_failed {
            &["無法取得", "報價"]
        } else if self.syncing {
            &["更新中…"]
        } else if self.all_unknown() {
            &[NOT_FOUND]
        } else {
            &["無資料"]
        }
    }

    /// 需要注意的狀態，放在名稱的位置：更新的結果、過期的報價日期、沒有更新成功。
    fn slim_mark(&self, first: &Entry, now_ms: u64) -> Option<(String, SemanticColor)> {
        if let Some(note) = self.refresh.note() {
            return Some((note.to_string(), SemanticColor::Secondary));
        }
        if let Some(date) = self.stale_date(now_ms) {
            return Some((format!("{date} 報價"), SemanticColor::Warning));
        }
        self.small_mark(first, now_ms).or_else(|| {
            self.outdated_since(first).map(|at| {
                (
                    format!("{} 報價", self.format_local_short(at, now_ms)),
                    SemanticColor::Secondary,
                )
            })
        })
    }

    /// 過期報價的新舊，例如「4 天前」。
    fn stale_age(&self, now_ms: u64) -> String {
        let days = self.last_ok_s.map_or(1, |at| self.stale_days(at, now_ms));
        format!("{days} 天前")
    }

    /// 1×2 頂端兩行：代號（指數為四個字以內的中文名稱，否則英文代碼）與放得下的名稱。
    fn narrow_names(entry: &Entry) -> (String, String) {
        let name = entry.quote.as_ref().map_or("", |q| q.name.as_str());
        let fits = |text: &str| {
            !text.is_empty() && text_width(text, FONT_SECONDARY_MIN_DIP) <= NARROW_WIDTH
        };
        if let Some(code) = index_code(&entry.symbol) {
            let alias = index_alias(code).to_string();
            return if fits(name) {
                (name.to_string(), alias)
            } else {
                (alias, String::new())
            };
        }
        let symbol = entry
            .symbol
            .strip_suffix(".TWO")
            .or_else(|| entry.symbol.strip_suffix(".TW"))
            .unwrap_or(&entry.symbol);
        let name = Some(clip_name(name, 8)).filter(|n| fits(n));
        (symbol.to_string(), name.unwrap_or_default())
    }

    /// 1×2：由上而下為代號、名稱、走勢線、價格、漲跌幅，全部置中。
    pub(crate) fn render_narrow(&self, first: &Entry, now_ms: u64) -> UiNode {
        let (symbol, name) = Self::narrow_names(first);
        let symbol_size = if text_width(&symbol, FONT_BODY_MIN_DIP) <= NARROW_WIDTH {
            FONT_BODY_MIN_DIP
        } else {
            FONT_SECONDARY_MIN_DIP
        };
        let mut children = vec![UiNode::Text {
            content: format!("[center]{symbol}"),
            size: symbol_size,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }];
        let small = |text: &str, color| centered(text, FONT_SECONDARY_MIN_DIP, 500, color);
        if self.is_empty() {
            children.push(self.spark_node(first).with_width(NARROW_WIDTH));
            children.extend(
                self.slim_empty_lines()
                    .iter()
                    .map(|line| small(line, SemanticColor::Secondary)),
            );
            return card(CARD_PADDING_SLIM_DIP, 0.0, children);
        }
        match self.slim_mark(first, now_ms) {
            // 「12/10 報價」放不下，單獨的日期看不出意思
            Some((_, SemanticColor::Warning)) => {
                children.push(small(&self.stale_age(now_ms), SemanticColor::Warning));
            }
            // 只有時間放得下
            Some((mark, color)) => {
                let mark = mark.strip_suffix(" 報價").unwrap_or(&mark);
                if mark == "請稍後再試" {
                    children.push(small("請稍後", color));
                } else {
                    children.push(small(mark, color));
                }
            }
            None if first.unknown => children.push(small(NOT_FOUND, SemanticColor::Secondary)),
            None if !name.is_empty() => children.push(small(&name, SemanticColor::Secondary)),
            None => {}
        }
        children.push(if Self::has_spark(first) {
            self.spark_node(first).with_width(NARROW_WIDTH)
        } else {
            UiNode::Spacer
        });
        let (price, size) = Self::price_in(first, 17.0, 14.0, NARROW_WIDTH);
        let mut today = vec![centered(&price, size, 600, self.price_color(first))];
        if let Some((_, pct)) = first.quote.as_ref().and_then(Quote::change) {
            today.push(centered(
                &narrow_pct(pct),
                FONT_SECONDARY_MIN_DIP,
                600,
                self.entry_color(first),
            ));
        }
        children.push(opens(first, column(0.0, today)));
        card(CARD_PADDING_SLIM_DIP, 0.0, children)
    }

    /// 2×1：上列代號與名稱，下列左為價格、右為漲跌幅。
    pub(crate) fn render_short(&self, first: &Entry, now_ms: u64) -> UiNode {
        let hint = if self.is_empty() {
            None
        } else {
            self.slim_mark(first, now_ms)
                .map(|(text, color)| {
                    let symbol = text_width(&first.symbol, 13.0);
                    let fits = symbol + 6.0 + text_width(&text, FONT_SECONDARY_MIN_DIP);
                    if color == SemanticColor::Warning && fits > SHORT_WIDTH {
                        (self.stale_age(now_ms), color)
                    } else {
                        (text, color)
                    }
                })
                .map(|(text, color)| text_node(text, FONT_SECONDARY_MIN_DIP, 500, color, true))
        };
        let head = row(6.0, self.symbol_name_cells(first, 14, hint, now_ms));
        let body = if self.is_empty() {
            let text = if self.last_failed && self.refresh.note().is_none() {
                UPDATE_FAILED.to_string()
            } else {
                self.slim_empty_lines().concat()
            };
            small_text(text, 15.0, false)
        } else {
            let pct = first
                .quote
                .as_ref()
                .and_then(Quote::change)
                .map(|(_, pct)| format_pct(pct));
            let taken = pct
                .as_ref()
                .map_or(0.0, |t| text_width(t, FONT_BODY_MIN_DIP) + 8.0);
            let (price, size) = Self::price_in(first, 22.0, 15.0, SHORT_WIDTH - taken);
            let mut cells = vec![
                text_node(price, size, 600, self.price_color(first), true),
                UiNode::Spacer,
            ];
            cells.extend(
                pct.map(|t| text_node(t, FONT_BODY_MIN_DIP, 600, self.entry_color(first), true)),
            );
            row(4.0, cells)
        };
        card(
            CARD_PADDING_SLIM_DIP,
            2.0,
            vec![
                UiNode::Spacer,
                opens(first, column(2.0, vec![head, body])),
                UiNode::Spacer,
            ],
        )
    }

    pub(crate) fn render_tall(&self, first: &Entry, now_ms: u64) -> UiNode {
        match self.shown_style() {
            StockStyle::Watchlist => self.tall_watchlist(now_ms),
            StockStyle::Focus => self.tall_focus(first, now_ms),
        }
    }

    /// 2×4 清單：標題列、至多四檔、更新時間。四檔時走勢線在價格左側，三檔以下與 4×2 清單
    /// 相同為兩行報價，走勢線佔滿整行。
    fn tall_watchlist(&self, now_ms: u64) -> UiNode {
        let compact = self.entries.len() >= TALL_COMPACT_FROM;
        let limit = if compact {
            TALL_COMPACT_ROWS
        } else {
            TALL_ROWS
        };
        let shown = &self.entries[..self.entries.len().min(limit)];
        let mut children = vec![self.tall_title(shown.len())];
        children.extend(shown.iter().map(|entry| {
            if compact {
                self.compact_row(entry, 10, now_ms)
            } else if shown.len() == TALL_ROWS {
                self.tall_row(entry, now_ms)
            } else {
                column(
                    2.0,
                    vec![self.compact_row(entry, 12, now_ms), self.spark_node(entry)],
                )
            }
        }));
        children.push(self.compact_status_node(now_ms));
        let gap = match shown.len() {
            TALL_COMPACT_ROWS => 3.0,
            TALL_ROWS => 9.0,
            _ => 12.0,
        };
        card(CARD_PADDING_DIP, gap, children)
    }

    /// 2×4 清單的標題列：「股市」、沒列出來的檔數與更新按鈕。
    fn tall_title(&self, shown: usize) -> UiNode {
        let mut children = vec![text_node(
            "股市",
            13.0,
            600,
            SemanticColor::Secondary,
            false,
        )];
        children.extend(more_caption(self.entries.len(), shown));
        children.extend([UiNode::Spacer, self.refresh.button()]);
        row(6.0, children)
    }

    /// 2×4 四檔清單的一檔：上列代號與名稱，下列左為走勢線、右為價格與漲跌幅。
    fn tall_row(&self, entry: &Entry, now_ms: u64) -> UiNode {
        let (price, size) = Self::price_in(entry, 13.0, 13.0, TALL_PRICE_WIDTH);
        let lines = column(
            0.0,
            vec![
                self.symbol_name_row(entry, 14, now_ms),
                row(
                    8.0,
                    vec![
                        self.spark_node(entry)
                            .with_width(TALL_WIDTH - TALL_PRICE_WIDTH - 8.0),
                        column(
                            0.0,
                            vec![
                                UiNode::Spacer,
                                flush_right(text_node(
                                    price,
                                    size,
                                    500,
                                    self.price_color(entry),
                                    true,
                                )),
                                flush_right(self.pct_node(entry, FONT_SECONDARY_MIN_DIP)),
                                UiNode::Spacer,
                            ],
                        )
                        .with_width(TALL_PRICE_WIDTH),
                    ],
                ),
            ],
        );
        opens(entry, lines)
    }

    /// 2×4 單一焦點：名稱、價格、漲跌與昨收，中間是一個月走勢與期間高低價，底部是更新時間。
    fn tall_focus(&self, first: &Entry, now_ms: u64) -> UiNode {
        let mut children = vec![self.symbol_title_row(first, 12, None, now_ms)];
        if self.is_empty() {
            children.push(self.empty_message(now_ms));
            children.push(self.spark_node(first));
            return card(CARD_PADDING_DIP, 6.0, children);
        }
        let (price, size) = Self::price_in(first, 30.0, 20.0, TALL_WIDTH);
        let mut today = vec![
            text_node(price, size, 500, self.price_color(first), true),
            self.change_or_pct(first, TALL_WIDTH),
        ];
        if let Some(prev) = first.quote.as_ref().and_then(|q| q.prev_close) {
            today.push(detail_row("昨收", format_price(prev)));
        }
        children.push(opens(first, column(2.0, today)));
        // 期間說明、走勢線與高低價是同一組，與上面當日的數字分開
        if Self::has_spark(first) {
            let mut month = vec![self.period_row(first), self.period_spark(first)];
            if let Some((high, low)) = first.quote.as_ref().and_then(|q| q.spark_range) {
                month.push(detail_row("最高", format_price(high)));
                month.push(detail_row("最低", format_price(low)));
            }
            children.push(column(2.0, month));
        } else {
            children.push(UiNode::Spacer);
        }
        children.push(self.compact_status_node(now_ms));
        card(CARD_PADDING_DIP, 8.0, children)
    }

    /// 放得進 `width` 的現價；沒有報價時為「—」。
    pub(crate) fn price_in(entry: &Entry, base: f32, min: f32, width: f32) -> (String, f32) {
        entry.quote.as_ref().map_or_else(
            || (PLACEHOLDER.to_string(), base),
            |q| fit_price(q.price, base, min, width),
        )
    }
}
