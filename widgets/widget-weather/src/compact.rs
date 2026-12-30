//! 窄尺寸的版面：1×2 直條、2×1 橫條與 2×4 高型。
//!
//! 1×2 與 2×1 沒有標題列也沒有按鈕（右鍵選單的「立即更新」仍然有效）：天氣圖示、氣溫與今天的降雨機率，
//! 更新狀態與「已過期」換掉最次要的一行。2×4 是一條窄欄：現況在上，每日預報或明細在下。

use deskkit_sdk::{
    CARD_PADDING_SLIM_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode,
    WidgetSize,
};

use super::hourly::CurveLayout;
use super::large::{FactKind, pair_row};
use super::{
    METRIC_ICON_SIZE, MISSING, Metric, RowLayout, UPDATING_LABEL, WeatherData, WeatherStyle,
    WeatherWidget, at_end, at_start, card, centered, column, divided_rows, empty_icon, icon_text,
    missing_text, note_text, rain_chip, spread,
};

/// 2×4 主氣溫字級與天氣圖示邊長 (DIP)：華氏三位數與圖示仍在 128 DIP 以內。
const TALL_HERO: (f32, u8) = (40.0, 36);
/// 2×4 預報天數（明天起）。
const TALL_FORECAST_DAYS: usize = 4;

/// 小內距的卡面。
fn slim_card(children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap: 0.0,
        padding: CARD_PADDING_SLIM_DIP,
        children,
    }
}

fn row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 小字說明。
fn caption(content: impl Into<String>, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size: FONT_SECONDARY_MIN_DIP,
        weight: 500,
        color,
        tabular_nums: true,
        ellipsis: false,
    }
}

impl WeatherWidget {
    /// 天氣圖示；沒有天氣代碼時以灰色溫度計保住版面。
    fn icon_or_blank(data: &WeatherData, side: u8) -> UiNode {
        Self::hero_icon(data, side).unwrap_or_else(|| empty_icon("thermometer", side))
    }

    fn slim_temp(&self, data: &WeatherData, size: f32) -> UiNode {
        UiNode::Text {
            content: self.format_temp(data.temp_c),
            size,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: true,
            ellipsis: false,
        }
    }

    /// 1×2 與 2×1 的狀態文字：一行最多四個字。
    fn slim_status(&self) -> Option<UiNode> {
        self.status().map(|(text, color)| {
            caption(
                if text == "請稍後再試" {
                    "請稍候"
                } else {
                    text
                },
                color,
            )
        })
    }

    /// 1×2：由上而下是天氣圖示、氣溫與降雨機率；氣象指標改列體感、濕度與降雨機率三個數值。
    pub(super) fn render_narrow(&self, data: &WeatherData) -> UiNode {
        let status = self.slim_status().map(|node| centered(vec![node]));
        let icon = |side| centered(vec![Self::icon_or_blank(data, side)]);
        let mut children = vec![UiNode::Spacer];
        match self.style {
            WeatherStyle::Standard | WeatherStyle::SunArc | WeatherStyle::Moon => {
                children.push(icon(36));
                children.push(UiNode::Spacer);
                children.push(centered(vec![self.slim_temp(data, 22.0)]));
                // 天氣描述最長四個字，剛好一行
                children.extend(status.or_else(|| {
                    Self::sky_now(data)
                        .map(|(_, desc, _)| centered(vec![caption(desc, SemanticColor::Secondary)]))
                }));
                children.push(UiNode::Spacer);
                children.extend(rain_chip(data.rain_today()).map(|chip| centered(vec![chip])));
            }
            WeatherStyle::Minimal => {
                children.push(icon(44));
                children.push(UiNode::Spacer);
                children.push(centered(vec![self.slim_temp(data, 24.0)]));
                children.extend(status);
                children.extend(rain_chip(data.rain_today()).map(|chip| centered(vec![chip])));
            }
            WeatherStyle::Metrics => {
                children.push(status.unwrap_or_else(|| icon(24)));
                children.push(centered(vec![self.slim_temp(data, 22.0)]));
                children.push(UiNode::Spacer);
                children.push(column(3.0, self.slim_metric_rows(data, 3, false)));
            }
        }
        children.push(UiNode::Spacer);
        slim_card(children)
    }

    /// 體感、降雨機率與濕度中的前 `count` 項；`labels` 時圖示後面寫名稱。風速太長，放不下。
    fn slim_metric_rows(&self, data: &WeatherData, count: usize, labels: bool) -> Vec<UiNode> {
        let mut metrics = self.metrics(data, data.rain_today().is_some());
        metrics.retain(|metric| metric.icon != "breeze");
        // 只放得下兩項時，會不會下雨比濕度重要
        if metrics.len() > count {
            metrics.swap_remove(1);
        }
        metrics
            .into_iter()
            .take(count)
            .map(|metric| {
                let mut children = vec![icon_text(metric.icon, metric.color, METRIC_ICON_SIZE)];
                if labels {
                    let label = if metric.icon == "umbrella" {
                        "降雨"
                    } else {
                        metric.label
                    };
                    children.push(caption(label, SemanticColor::Secondary));
                }
                children.push(UiNode::Spacer);
                children.push(if metric.value == MISSING {
                    missing_text(FONT_SECONDARY_MIN_DIP, SemanticColor::Primary)
                } else {
                    caption(metric.value, SemanticColor::Primary)
                });
                row(3.0, children)
            })
            .collect()
    }

    /// 2×1：左為天氣圖示，中為氣溫與降雨機率，右為今天的高低溫；氣象指標右側改為兩列明細。
    pub(super) fn render_short(&self, data: &WeatherData) -> UiNode {
        let status = self.slim_status();
        let stale = self.last_failed && self.refresh.note().is_none();
        let children = match self.style {
            WeatherStyle::Metrics => {
                let left = vec![
                    centered(vec![
                        status.unwrap_or_else(|| Self::icon_or_blank(data, 24)),
                    ]),
                    centered(vec![self.slim_temp(data, 20.0)]),
                ];
                let mut rows = spread(self.slim_metric_rows(data, 2, true));
                rows.insert(0, UiNode::Spacer);
                rows.push(UiNode::Spacer);
                vec![
                    column(0.0, left).with_width(48.0),
                    column(0.0, rows).with_flex_share(1.0),
                ]
            }
            WeatherStyle::Standard
            | WeatherStyle::Minimal
            | WeatherStyle::SunArc
            | WeatherStyle::Moon => {
                let minimal = self.style == WeatherStyle::Minimal;
                let mut top = vec![self.slim_temp(data, 24.0)];
                let mut bottom = if minimal {
                    data.rain_today()
                        .map(|pct| caption(format!("降雨機率 {pct}%"), SemanticColor::Secondary))
                } else {
                    rain_chip(data.rain_today())
                };
                let mut side = vec![
                    at_end(caption(
                        self.temp_or_missing(data.today_high_c),
                        SemanticColor::Primary,
                    )),
                    row(
                        0.0,
                        vec![
                            UiNode::Spacer,
                            caption(
                                self.temp_or_missing(data.today_low_c),
                                SemanticColor::Secondary,
                            ),
                        ],
                    ),
                ];
                if data.today_high_c.is_none() && data.today_low_c.is_none() {
                    // 只收到氣溫時不留兩個「--」
                    side.clear();
                }
                if let Some(status) = status {
                    if !stale {
                        // 幾秒就消失的更新狀態暫時換掉降雨機率
                        bottom = Some(status);
                    } else if minimal {
                        top.push(status);
                    } else {
                        side = vec![at_end(status)];
                    }
                }
                let mut children = vec![Self::icon_or_blank(data, if minimal { 44 } else { 36 })];
                let mut words = vec![at_start(row(6.0, top))];
                words.extend(bottom.map(at_start));
                children.push(column(0.0, words).with_flex_share(1.0));
                if !minimal {
                    children.push(column(2.0, side).with_width(36.0));
                }
                children
            }
        };
        slim_card(vec![UiNode::Spacer, row(8.0, children), UiNode::Spacer])
    }

    /// 2×4：標題與現況在上；下半依樣式是明天起的預報、24 小時曲線加上體感與日落，或六項明細。
    pub(super) fn render_tall(&self, data: &WeatherData, now_ms: u64) -> UiNode {
        let title = self.title_row(None);
        let mut now = vec![self.hero_row(data, TALL_HERO.0, TALL_HERO.1, true)];
        now.extend(self.summary_lines(data));
        if self.style == WeatherStyle::Metrics {
            let facts: Vec<Metric> = self
                .pick_facts(
                    data,
                    &[
                        FactKind::FeelsLike,
                        FactKind::Humidity,
                        FactKind::Rain,
                        FactKind::Wind,
                        FactKind::Uv,
                        FactKind::Sun,
                    ],
                )
                .into_iter()
                .map(|fact| Metric {
                    icon: fact.icon,
                    color: fact.color,
                    label: fact.label,
                    value: fact.value,
                })
                .collect();
            if !facts.is_empty() {
                return tall_card(title, column(2.0, now), divided_rows(facts));
            }
        }
        now.extend(Self::rain_note(data).map(at_start));
        if self.style == WeatherStyle::Minimal {
            let (width, _) = WidgetSize::Tall2x4.content_dimensions();
            let layout = CurveLayout {
                width,
                hours: super::hourly::CURVE_HOURS,
                marks: 4,
                icons: false,
                rain_chart: false,
            };
            if let Some(curve) = self.day_curve(data, layout, now_ms) {
                let mut list = vec![curve.with_flex_share(1.0)];
                let details: Vec<UiNode> = self
                    .pick_facts(data, &[FactKind::FeelsLike, FactKind::Sun])
                    .into_iter()
                    .map(|fact| pair_row(fact.into_pair()))
                    .collect();
                if !details.is_empty() {
                    list.push(UiNode::divider());
                    list.push(column(4.0, details));
                }
                let mut children = vec![title, column(2.0, now), UiNode::divider()];
                children.extend(list);
                return card(7.0, children);
            }
        }
        // 只收到氣溫或沒有逐時資料時，各樣式都改列每日預報
        let list = spread(self.forecast_rows(
            data,
            (Self::medium_first_day(data), TALL_FORECAST_DAYS),
            now_ms,
            RowLayout::Narrow,
        ));
        tall_card(title, column(2.0, now), list)
    }

    /// 1×2 與 2×1 沒有資料時的卡面：灰色圖示、城市與說明。
    pub(super) fn render_slim_empty(&self, size: WidgetSize) -> UiNode {
        let icon = empty_icon(self.empty_symbol(), 32);
        match size {
            WidgetSize::Narrow1x2 => {
                // 只放得下四個字
                let text = if self.is_waiting() {
                    UPDATING_LABEL
                } else if self.last_failed {
                    "無法更新"
                } else {
                    "沒有資料"
                };
                slim_card(vec![
                    UiNode::Spacer,
                    centered(vec![icon]),
                    UiNode::Spacer,
                    centered(vec![note_text(
                        self.city_query.clone(),
                        FONT_SECONDARY_MIN_DIP,
                        false,
                    )]),
                    centered(vec![caption(text, SemanticColor::Secondary)]),
                    UiNode::Spacer,
                ])
            }
            _ => slim_card(vec![
                UiNode::Spacer,
                row(
                    8.0,
                    vec![
                        icon,
                        column(
                            2.0,
                            vec![
                                note_text(self.empty_text(), FONT_BODY_MIN_DIP, false),
                                note_text(self.city_query.clone(), FONT_SECONDARY_MIN_DIP, false),
                            ],
                        )
                        .with_flex_share(1.0),
                    ],
                ),
                UiNode::Spacer,
            ]),
        }
    }
}

/// 2×4 的骨架：標題、現況、細分隔線，清單填滿其餘高度。
fn tall_card(title: UiNode, now: UiNode, list: Vec<UiNode>) -> UiNode {
    card(
        8.0,
        vec![
            title,
            now,
            UiNode::divider(),
            column(0.0, list).with_flex_share(1.0),
        ],
    )
}
