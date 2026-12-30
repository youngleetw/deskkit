//! 逐時預報：解析、挑出「現在起」的時段，以及逐時列與 24 小時曲線。

use deskkit_sdk::{FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode};

use super::{
    FORECAST_ICON_SIZE, METRIC_ICON_SIZE, MISSING, WeatherData, WeatherWidget, at_start, body_text,
    centered, column, icon_text, note_text, rain_text,
};

/// 最多讀取的時數：宿主送 26 小時，多出來的不看。
const MAX_HOURS: usize = 48;
/// 曲線涵蓋的小時數；資料點多一個，頭尾都有值。
pub(super) const CURVE_HOURS: usize = 24;
/// 24 小時都不會下雨時的說明。
const DRY_DAY: &str = "24 小時內的降雨機率都是 0%";
/// 雨傘列標的寬度 (DIP)。
const ROW_LABEL_WIDTH: f32 = 16.0;
/// 曲線下方的百分比一格至少要這麼寬，才能在列首再放雨傘列標 (DIP)；
/// 更窄時（2×4）由正上方的「降雨機率」說明。
const LABELLED_CELL_MIN: f32 = 32.0;
/// 逐時列每格相隔的小時數。
pub(super) const STRIP_STEP: usize = 2;

/// 一個小時的預報。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HourForecast {
    /// 氣溫（0.1°C）
    temp_tenths_c: i32,
    rain_pct: Option<u8>,
    wmo_code: Option<u16>,
}

impl HourForecast {
    /// 四捨五入到整數 °C，與其他氣溫一致。
    const fn temp_c(self) -> i32 {
        (self.temp_tenths_c + 5).div_euclid(10)
    }
}

/// 逐時預報：從 `start_min`（UNIX Epoch 起的分鐘數）起每小時一筆。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Hours {
    start_min: i64,
    /// 該城市相對 UTC 的分鐘偏移：時刻以當地時間顯示
    offset_min: i32,
    items: Vec<HourForecast>,
}

/// 一格逐時預報：時刻與數值。
pub(super) struct HourMark {
    label: String,
    hour: HourForecast,
    night: bool,
}

impl Hours {
    /// `<epoch_min>,<utc_offset_min>` 與 `temp_tenths_c,rain,wmo;…`；遇到沒有氣溫的一筆就停，曲線不跳過缺口。
    pub(super) fn parse(from: &str, items: &str) -> Option<Self> {
        let (start, offset) = from.split_once(',')?;
        let items: Vec<HourForecast> = items
            .split(';')
            .take(MAX_HOURS)
            .map_while(|item| {
                let mut cols = item.split(',').map(str::trim);
                Some(HourForecast {
                    temp_tenths_c: cols
                        .next()?
                        .parse()
                        .ok()
                        .filter(|t: &i32| t.abs() < 1_500)?,
                    rain_pct: cols
                        .next()
                        .and_then(|c| c.parse().ok())
                        .filter(|p| *p <= 100),
                    wmo_code: cols.next().and_then(|c| c.parse().ok()),
                })
            })
            .collect();
        let offset_min: i32 = offset.trim().parse().ok()?;
        (!items.is_empty() && offset_min.abs() <= 18 * 60).then_some(Self {
            start_min: start.trim().parse().ok()?,
            offset_min,
            items,
        })
    }

    /// 該城市相對 UTC 的分鐘偏移。
    pub(super) const fn utc_offset_min(&self) -> i32 {
        self.offset_min
    }

    /// 已經過去的小時數；時間未知時從第一筆開始。
    fn elapsed(&self, now_ms: u64) -> usize {
        if now_ms == 0 {
            return 0;
        }
        let now_min = i64::try_from(now_ms / 60_000).unwrap_or(i64::MAX);
        usize::try_from((now_min.saturating_sub(self.start_min)).div_euclid(60)).unwrap_or(0)
    }

    /// 第 `index` 筆在當地是幾點。
    fn hour_of_day(&self, index: usize) -> i64 {
        let hour = self
            .start_min
            .saturating_add(i64::from(self.offset_min))
            .div_euclid(60);
        hour.saturating_add(i64::try_from(index).unwrap_or(0))
            .rem_euclid(24)
    }
}

/// 逐時曲線的樣子。
#[derive(Debug, Clone, Copy)]
pub(super) struct CurveLayout {
    /// 圖的寬度 (DIP)
    pub(super) width: f32,
    /// 涵蓋的小時數，至多 [`CURVE_HOURS`]
    pub(super) hours: usize,
    /// 標出數值的格數；第一格是現在，最後一格是 `hours` 小時後
    pub(super) marks: usize,
    /// 每格是否有天氣圖示
    pub(super) icons: bool,
    /// 是否另外畫降雨機率的面積圖
    pub(super) rain_chart: bool,
}

/// 24 小時都不會下雨時的一行說明。
fn dry_note() -> UiNode {
    at_start(UiNode::HStack {
        gap: 4.0,
        padding: 0.0,
        children: vec![
            icon_text("umbrella", SemanticColor::Water, METRIC_ICON_SIZE),
            note_text(DRY_DAY, FONT_SECONDARY_MIN_DIP, true),
        ],
    })
}

/// 各整點氣溫在曲線上的高度 (0..1)；上下各留 1/10，線條不貼齊數字。
fn curve_heights(points: &[HourMark]) -> Option<Vec<f32>> {
    let temps = points.iter().map(|p| p.hour.temp_tenths_c);
    let (low, high) = (temps.clone().min()?, temps.clone().max()?);
    #[allow(clippy::cast_precision_loss)]
    let heights = temps
        .map(|t| 0.1 + 0.8 * (t - low) as f32 / (high - low).max(1) as f32)
        .collect();
    Some(heights)
}

impl WeatherWidget {
    /// 現在起的逐時預報，第一筆就是目前的實測值；資料過期太久時為空。
    fn upcoming(data: &WeatherData, now_ms: u64) -> Vec<HourMark> {
        let Some(hours) = &data.hours else {
            return Vec::new();
        };
        let first = hours.elapsed(now_ms);
        let sun = data.daily.first().and_then(|d| d.sun);
        // 時段的中點已過日落或還沒日出就是夜間；沒有日出日落時當作白天
        let is_night = |hour: i64| {
            sun.is_some_and(|(rise, set)| {
                !(i64::from(rise)..i64::from(set)).contains(&(hour * 60 + 30))
            })
        };
        hours
            .items
            .iter()
            .enumerate()
            .skip(first)
            .map(|(index, hour)| {
                if index == first {
                    return HourMark {
                        label: "現在".to_string(),
                        hour: HourForecast {
                            temp_tenths_c: data.temp_c * 10,
                            rain_pct: hour.rain_pct,
                            wmo_code: data.wmo_code.or(hour.wmo_code),
                        },
                        night: data.is_night,
                    };
                }
                let of_day = hours.hour_of_day(index);
                HourMark {
                    label: format!("{of_day} 時"),
                    hour: *hour,
                    night: is_night(of_day),
                }
            })
            .collect()
    }

    fn hour_icon(mark: &HourMark) -> UiNode {
        Self::sky(mark.hour.wmo_code, mark.night).map_or_else(
            || note_text(MISSING, FORECAST_ICON_SIZE, false),
            |(icon, _, color)| icon_text(icon, color, FORECAST_ICON_SIZE),
        )
    }

    /// 逐時列：每格相隔兩小時，由上而下是時刻、圖示、氣溫與降雨機率。
    /// 降雨機率那一行只在最左邊放一把雨傘當列標。時數不夠排滿時為 `None`。
    pub(super) fn hour_strip(
        &self,
        data: &WeatherData,
        columns: usize,
        now_ms: u64,
    ) -> Option<UiNode> {
        let marks = Self::upcoming(data, now_ms);
        let picked: Vec<HourMark> = marks
            .into_iter()
            .step_by(STRIP_STEP)
            .take(columns)
            .collect();
        if picked.len() < columns {
            return None;
        }
        let mut children = vec![
            column(
                0.0,
                vec![
                    UiNode::Spacer,
                    icon_text("umbrella", SemanticColor::Water, METRIC_ICON_SIZE),
                ],
            )
            .with_width(ROW_LABEL_WIDTH),
        ];
        children.extend(picked.into_iter().map(|mark| {
            column(
                2.0,
                vec![
                    centered(vec![note_text(
                        mark.label.clone(),
                        FONT_SECONDARY_MIN_DIP,
                        true,
                    )]),
                    centered(vec![Self::hour_icon(&mark)]),
                    centered(vec![body_text(
                        self.format_temp(mark.hour.temp_c()),
                        FONT_BODY_MIN_DIP,
                    )]),
                    centered(vec![rain_text(mark.hour.rain_pct)]),
                ],
            )
            .with_flex_share(1.0)
        }));
        Some(UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children,
        })
    }

    /// 逐時曲線：每格的時刻與氣溫、氣溫曲線、降雨機率。資料點對準各格的中央。
    /// 時數不夠時為 `None`。
    pub(super) fn day_curve(
        &self,
        data: &WeatherData,
        layout: CurveLayout,
        now_ms: u64,
    ) -> Option<UiNode> {
        let mut points = Self::upcoming(data, now_ms);
        if points.len() <= layout.hours || layout.marks < 2 {
            return None;
        }
        // 「24 小時都不會下雨」要看完整天，和曲線涵蓋幾小時無關
        let dry = points.len() > CURVE_HOURS
            && points[..=CURVE_HOURS]
                .iter()
                .all(|p| p.hour.rain_pct == Some(0));
        points.truncate(layout.hours + 1);
        let marks: Vec<&HourMark> = points
            .iter()
            .step_by(layout.hours / (layout.marks - 1))
            .collect();
        let rain: Option<Vec<u8>> = points.iter().map(|p| p.hour.rain_pct).collect();
        #[allow(clippy::cast_precision_loss)]
        let count = marks.len() as f32;
        // 有降雨圖時雨傘放在圖的左側；沒有時每一列都在最左邊留出列標的寬度，百分比那列放雨傘
        let lead = if dry
            || (layout.rain_chart && rain.is_some())
            || (layout.width - ROW_LABEL_WIDTH) / count < LABELLED_CELL_MIN
        {
            0.0
        } else {
            ROW_LABEL_WIDTH
        };
        let cells = |label: Option<UiNode>, make: &dyn Fn(&HourMark) -> Vec<UiNode>| {
            let mut children = Vec::with_capacity(marks.len() + 1);
            if lead > 0.0 {
                children.push(column(0.0, Vec::from_iter(label)).with_width(lead));
            }
            children.extend(
                marks
                    .iter()
                    .map(|mark| column(2.0, make(mark)).with_flex_share(1.0)),
            );
            UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children,
            }
        };
        let margin = (layout.width - lead) / count / 2.0;
        let chart = |values: Vec<f32>, color, label: Vec<UiNode>| {
            UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![
                    column(0.0, label).with_width(lead + margin),
                    UiNode::Sparkline {
                        points: values,
                        secondary: None,
                        auto_scale: false,
                        color,
                    }
                    .with_flex_share(1.0),
                    column(0.0, Vec::new()).with_width(margin),
                ],
            }
            .with_flex_share(1.0)
        };
        let scaled = curve_heights(&points)?;
        let umbrella = || {
            at_start(icon_text(
                "umbrella",
                SemanticColor::Water,
                METRIC_ICON_SIZE,
            ))
        };
        let mut children = vec![
            cells(None, &|mark| {
                let mut cell = vec![centered(vec![note_text(
                    mark.label.clone(),
                    FONT_SECONDARY_MIN_DIP,
                    true,
                )])];
                if layout.icons {
                    cell.push(centered(vec![Self::hour_icon(mark)]));
                }
                cell.push(centered(vec![body_text(
                    self.format_temp(mark.hour.temp_c()),
                    FONT_BODY_MIN_DIP,
                )]));
                cell
            }),
            chart(scaled, SemanticColor::Warning, Vec::new()),
        ];
        if dry {
            // 整天都不會下雨：一行說明，不畫一條貼底的線
            children.push(dry_note());
        } else {
            if let Some(rain) = rain.filter(|_| layout.rain_chart) {
                // 列標放在圖左側的空白，不另佔一行
                children.push(chart(
                    rain.into_iter().map(|p| f32::from(p) / 100.0).collect(),
                    SemanticColor::Water,
                    vec![UiNode::Spacer, umbrella(), UiNode::Spacer],
                ));
            }
            children.push(cells(Some(umbrella()), &|mark| {
                vec![centered(vec![rain_text(mark.hour.rain_pct)])]
            }));
        }
        Some(column(2.0, children))
    }
}
