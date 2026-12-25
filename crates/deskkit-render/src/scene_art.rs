//! 帶參數的具名圖示：錶面、月亮、日出日落曲線、年進度點陣。
//!
//! 小工具以圖片節點 `icon:<名稱>:<參數>@<寬>x<高>` 指定；參數一律是小工具算好的數字，宿主只負責畫。
//!
//! | 圖示 | 參數 |
//! |---|---|
//! | `dial_digits`、`dial_square`、`dial_simple` | `時.分[.秒]`，之後可加 `:night`（深色錶面）、`:day`（淺色錶面）、`:am` 或 `:pm` |
//! | `moon` | 月相（0 為朔、0.5 為望），之後可加傾角（度） |
//! | `sun_arc` | `日出,日落,現在`，皆為一天的比例 |
//! | `year_dots` | `欄.列.已過.總數`，之後可加 `:months`（每列一個月）與 `:labels`（列首月份） |
//! | `day_bar` | `現在,起-迄[,起-迄]`，皆為一天的比例 |

#![forbid(unsafe_code)]

/// 圖形邊長的範圍（DIP）。
const SIDE_DIP: (f32, f32) = (12.0, 480.0);
/// 一天裡最多畫幾段時段。
const MAX_SPANS: usize = 2;

/// 錶面的樣子。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Face {
    /// 中央數字、外圈刻度
    Digits,
    /// 圓角方形，四個數字
    Square,
    /// 沒有外框，只有十二個小點與指針
    Simple,
}

/// 錶面上的時間。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Dial {
    pub face: Face,
    pub hour: u8,
    pub minute: u8,
    pub second: Option<u8>,
    /// 世界時鐘的城市：夜晚是深色錶面、白天是淺色錶面；一般錶面為 `None`
    pub night: Option<bool>,
    /// 十二小時制的上午或下午；為 `None` 時是二十四小時制
    pub afternoon: Option<bool>,
}

/// 秒針的長度與另一端超出圓心的長度（相對半徑）。
pub(crate) const SECOND_REACH: f32 = 0.82;
pub(crate) const SECOND_TAIL: f32 = 0.16;

/// 同一面錶只有秒針移動時，前後兩支秒針合起來的範圍：`(左, 上, 右, 下)`，相對圓心、以半徑為 1。
///
/// 其他任何一項不同（時、分、晝夜、大小）都是 `None`。
pub(crate) fn second_hand_area(old: &str, new: &str) -> Option<(f32, f32, f32, f32)> {
    let ((SceneArt::Dial(a), first), (SceneArt::Dial(b), second)) = (parse(old)?, parse(new)?)
    else {
        return None;
    };
    let (from, to) = (a.second?, b.second?);
    // 刻度數字的秒是外圈的刻度，不是指針
    if first != second
        || a.face == Face::Digits
        || (Dial {
            second: Some(to),
            ..a
        }) != b
    {
        return None;
    }
    let ends = [from, to].into_iter().flat_map(|second| {
        let (sin, cos) = (f32::from(second) / 60.0 * std::f32::consts::TAU).sin_cos();
        [SECOND_REACH, -SECOND_TAIL].map(|reach| (sin * reach, -cos * reach))
    });
    Some(ends.fold((0.0, 0.0, 0.0, 0.0), |(l, t, r, b), (x, y)| {
        (
            f32::min(l, x),
            f32::min(t, y),
            f32::max(r, x),
            f32::max(b, y),
        )
    }))
}

/// 年進度點陣。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Dots {
    pub columns: u16,
    pub rows: u16,
    /// 已經過去的格數；下一格就是現在
    pub done: u16,
    pub total: u16,
    /// 每列一個月，不足 31 天的列尾留白
    pub months: bool,
    /// 列首寫月份
    pub labels: bool,
}

impl Dots {
    /// 每一格的 `(欄, 列)`，依時間順序。
    pub(crate) fn cells(self) -> Vec<(u16, u16)> {
        if !self.months {
            let columns = self.columns.max(1);
            return (0..self.total)
                .map(|at| (at % columns, at / columns))
                .collect();
        }
        let february = if self.total >= 366 { 29 } else { 28 };
        let days = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        (0_u16..)
            .zip(days)
            .flat_map(|(row, days)| (0..days).map(move |column| (column, row)))
            .collect()
    }
}

/// 一個帶參數的圖形。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SceneArt {
    Dial(Dial),
    Moon { phase: f32, tilt_deg: f32 },
    SunArc { rise: f32, set: f32, now: f32 },
    Dots(Dots),
    DayBar { now: f32, spans: Vec<(f32, f32)> },
}

/// `asset_id` 的圖形與尺寸 `(寬, 高)`；不是這一類圖示或參數不對時為 `None`。
pub(crate) fn parse(asset_id: &str) -> Option<(SceneArt, (f32, f32))> {
    let (base, size) = split_box(asset_id)?;
    let mut parts = base.strip_prefix("icon:")?.split(':');
    let name = parts.next()?;
    let value = parts.next()?;
    let options: Vec<&str> = parts.collect();
    let art = match name {
        "dial_digits" => dial(Face::Digits, value, &options),
        "dial_square" => dial(Face::Square, value, &options),
        "dial_simple" => dial(Face::Simple, value, &options),
        "moon" => Some(SceneArt::Moon {
            phase: number(value)?.rem_euclid(1.0),
            tilt_deg: options.first().and_then(|v| number(v)).unwrap_or(0.0),
        }),
        "sun_arc" => {
            let mut values = value.split(',').map(ratio);
            let (rise, set, now) = (values.next()??, values.next()??, values.next()??);
            (rise < set).then_some(SceneArt::SunArc { rise, set, now })
        }
        "year_dots" => dots(value, &options),
        "day_bar" => {
            let mut values = value.split(',');
            let now = ratio(values.next()?)?;
            let spans = values
                .take(MAX_SPANS)
                .map(|span| {
                    let (from, to) = span.split_once('-')?;
                    Some((ratio(from)?, ratio(to)?)).filter(|(from, to)| from < to)
                })
                .collect::<Option<Vec<_>>>()?;
            Some(SceneArt::DayBar { now, spans })
        }
        _ => None,
    }?;
    Some((art, size))
}

/// 兩個圖示是同一種圖形、同樣大小：換了參數也不必重新排版。
pub(crate) fn same_box(a: &str, b: &str) -> bool {
    let name = |id: &str| id.split(':').nth(1).map(str::to_string);
    match (parse(a), parse(b)) {
        (Some((_, first)), Some((_, second))) => first == second && name(a) == name(b),
        _ => false,
    }
}

fn number(value: &str) -> Option<f32> {
    value.parse().ok().filter(|v: &f32| v.is_finite())
}

fn ratio(value: &str) -> Option<f32> {
    number(value).filter(|v| (0.0..=1.0).contains(v))
}

/// 結尾的 `@<邊長>` 或 `@<寬>x<高>`。
fn split_box(asset_id: &str) -> Option<(&str, (f32, f32))> {
    let (base, size) = asset_id.rsplit_once('@')?;
    let length = |v: &str| number(v).map(|v| v.clamp(SIDE_DIP.0, SIDE_DIP.1));
    let size = match size.split_once('x') {
        Some((width, height)) => (length(width)?, length(height)?),
        None => (length(size)?, length(size)?),
    };
    Some((base, size))
}

fn dial(face: Face, value: &str, options: &[&str]) -> Option<SceneArt> {
    let mut parts = value.split('.').map(|v| v.parse::<u8>().ok());
    let hour = parts.next()?.filter(|h| *h < 24)?;
    let minute = parts.next()?.filter(|m| *m < 60)?;
    let second = match parts.next() {
        Some(second) => Some(second.filter(|s| *s < 60)?),
        None => None,
    };
    let afternoon = if options.contains(&"pm") {
        Some(true)
    } else {
        options.contains(&"am").then_some(false)
    };
    Some(SceneArt::Dial(Dial {
        face,
        hour,
        minute,
        second,
        night: match () {
            () if options.contains(&"night") => Some(true),
            () if options.contains(&"day") => Some(false),
            () => None,
        },
        afternoon,
    }))
}

fn dots(value: &str, options: &[&str]) -> Option<SceneArt> {
    let mut parts = value.split('.').map(|v| v.parse::<u16>().ok());
    let mut next = || parts.next().flatten();
    let dots = Dots {
        columns: next()?,
        rows: next()?,
        done: next()?,
        total: next()?,
        months: options.contains(&"months"),
        labels: options.contains(&"labels"),
    };
    let fits = if dots.months {
        dots.columns == 31 && dots.rows == 12 && (365..=366).contains(&dots.total)
    } else {
        dots.columns > 0
            && dots.rows > 0
            && dots.total <= 366
            && dots.columns.checked_mul(dots.rows)? >= dots.total
    };
    fits.then_some(SceneArt::Dots(dots))
}

/// 太陽在 `now` 時的高度與地平線的高度，`-1.0..=1.0`：1 是正午、-1 是子夜。
///
/// 一天裡太陽高度的正弦是時角的餘弦加上常數，常數由日出日落的時刻決定，所以整條曲線平滑，
/// 地平線也落在真正的位置：冬天的白天短，地平線就高。
pub(crate) fn sun_height(rise: f32, set: f32, now: f32) -> (f32, f32) {
    let turn = std::f32::consts::TAU;
    let noon = f32::midpoint(rise, set);
    let horizon = ((set - rise) * 0.5 * turn).cos();
    (((now - noon) * turn).cos(), horizon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_icons_are_left_to_the_icon_painter() {
        for id in [
            "icon:moon:primary:plain@36",
            "icon:moon@36",
            "icon:sun:warning:plain@32",
            "icon:dial_square:25.00@64",
            "icon:dial_square:10.61@64",
            "icon:sun_arc:0.7,0.3,0.5@64x32",
            "icon:year_dots:5.5.1.365@64",
            "photo:1",
        ] {
            assert_eq!(parse(id), None, "{id}");
        }
    }

    #[test]
    fn parameters_are_read() {
        let dial = parse("icon:dial_square:19.56.07:night@128");
        assert_eq!(
            dial,
            Some((
                SceneArt::Dial(Dial {
                    face: Face::Square,
                    hour: 19,
                    minute: 56,
                    second: Some(7),
                    night: Some(true),
                    afternoon: None,
                }),
                (128.0, 128.0)
            ))
        );
        let moon = parse("icon:moon:0.37:180@96");
        assert_eq!(
            moon,
            Some((
                SceneArt::Moon {
                    phase: 0.37,
                    tilt_deg: 180.0
                },
                (96.0, 96.0)
            ))
        );
        assert!(parse("icon:sun_arc:0.27,0.72,0.5@304x76").is_some());
        let bar = parse("icon:day_bar:0.5,0.0-0.2,0.8-1@140x8");
        assert!(matches!(bar, Some((SceneArt::DayBar { spans, .. }, _)) if spans.len() == 2));
        assert!(same_box(
            "icon:dial_square:10.09@64",
            "icon:dial_square:10.10@64"
        ));
        assert!(!same_box(
            "icon:dial_square:10.09@64",
            "icon:dial_simple:10.09@64"
        ));
        assert!(!same_box(
            "icon:dial_square:10.09@64",
            "icon:dial_square:10.09@72"
        ));
    }

    #[test]
    fn every_day_of_the_year_has_one_dot() {
        for total in [365, 366] {
            let months = Dots {
                columns: 31,
                rows: 12,
                done: 0,
                total,
                months: true,
                labels: false,
            };
            let plain = Dots {
                columns: 23,
                rows: 16,
                months: false,
                ..months
            };
            for dots in [months, plain] {
                let mut cells = dots.cells();
                assert_eq!(cells.len(), usize::from(total));
                assert!(cells.iter().all(|c| c.0 < dots.columns && c.1 < dots.rows));
                cells.sort_unstable();
                cells.dedup();
                assert_eq!(cells.len(), usize::from(total));
            }
        }
    }

    #[test]
    fn the_sun_crosses_the_horizon_at_sunrise_and_sunset() {
        let (rise, set) = (0.275, 0.716);
        for at in [rise, set] {
            let (height, horizon) = sun_height(rise, set, at);
            assert!((height - horizon).abs() < 0.001);
        }
        assert!((sun_height(rise, set, 0.4955).0 - 1.0).abs() < 0.001);
        let up = |at: f32| {
            let (height, horizon) = sun_height(rise, set, at);
            height > horizon
        };
        assert!(!up(0.2) && up(0.3) && up(0.7) && !up(0.73));
    }

    #[test]
    fn only_a_moving_second_hand_has_a_small_area() {
        let area = second_hand_area;
        let id = |time: &str| format!("icon:dial_simple:{time}:day@92x92");
        let (l, t, r, b) = area(&id("10.09.14"), &id("10.09.15")).expect("只有秒不同");
        assert!(l > -0.2 && t > -0.2 && b < 0.05 && r < 0.83 && r > 0.8);
        // 換分、少了秒針、換晝夜或大小：整面錶都要重畫
        assert_eq!(area(&id("10.09.59"), &id("10.10.00")), None);
        assert_eq!(area(&id("10.09"), &id("10.09.01")), None);
        let night = "icon:dial_simple:10.09.15:night@92x92";
        assert_eq!(area(&id("10.09.14"), night), None);
        let small = "icon:dial_simple:10.09.15:day@58x58";
        assert_eq!(area(&id("10.09.14"), small), None);
        let ring = |s: u8| format!("icon:dial_digits:10.09.{s}@92x92");
        assert_eq!(area(&ring(14), &ring(15)), None);
    }
}
