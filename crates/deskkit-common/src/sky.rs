//! 太陽與月亮：日出日落、曙暮光、月相、月出月落。全部在本機推算，不連網。
//!
//! 太陽採低精度公式，日出日落誤差約一兩分鐘；月亮採 Meeus《Astronomical Algorithms》第 47 章的主要週期項，
//! 朔望時刻與美國海軍天文台公布的時刻相差幾分鐘以內（見測試）。

#![forbid(unsafe_code)]

/// 一天的秒數。
const DAY: f64 = 86_400.0;
/// `2000-01-01 12:00 UTC`（J2000）距 UNIX Epoch 的天數。
const J2000_UNIX_DAYS: f64 = 10_957.5;
/// 地球時與世界時的差（秒）；2020 年代約 69 秒。
const DELTA_T_SECS: f64 = 69.0;
/// 朔望月的平均長度（天）。
pub const SYNODIC_DAYS: f64 = 29.530_588_86;
/// 日出日落時太陽中心的高度：上緣貼地平線、加上大氣折射（度）。
pub const SUN_HORIZON_DEG: f64 = -0.833;
/// 民用曙光開始與暮光結束時太陽中心的高度（度）。
pub const CIVIL_TWILIGHT_DEG: f64 = -6.0;

fn days(epoch_day: i64) -> f64 {
    i32::try_from(epoch_day).map_or(0.0, f64::from)
}

/// UNIX 秒轉為浮點數；日期遠小於 2 的 52 次方，沒有誤差。
#[allow(clippy::cast_precision_loss)]
const fn secs_f64(secs: i64) -> f64 {
    secs as f64
}

#[allow(clippy::cast_possible_truncation)]
fn whole_secs(secs: f64) -> i64 {
    secs.round() as i64
}

/// 太陽中心升到與降到 `altitude_deg` 度的時刻（UNIX 秒）；整天都不經過這個高度時為 `None`。
#[must_use]
pub fn sun_crossing(
    epoch_day: i64,
    (latitude, longitude): (f64, f64),
    altitude_deg: f64,
) -> Option<(i64, i64)> {
    let noon = days(epoch_day) - 10_957.0 - longitude / 360.0;
    let anomaly = 0.985_600_28_f64.mul_add(noon, 357.529_1).to_radians();
    let center =
        1.914_8 * anomaly.sin() + 0.02 * (2.0 * anomaly).sin() + 0.000_3 * (3.0 * anomaly).sin();
    let ecliptic = anomaly + (center + 180.0 + 102.937_2).to_radians();
    let transit = noon + 0.005_3 * anomaly.sin() - 0.006_9 * (2.0 * ecliptic).sin();
    let sin_declination = ecliptic.sin() * 23.439_7_f64.to_radians().sin();
    let cos_declination = sin_declination.asin().cos();
    let latitude = latitude.to_radians();
    let cos_hour = latitude
        .sin()
        .mul_add(-sin_declination, altitude_deg.to_radians().sin())
        / (latitude.cos() * cos_declination);
    if !(-1.0..=1.0).contains(&cos_hour) {
        return None;
    }
    let half_day = cos_hour.acos().to_degrees() / 360.0;
    let secs = |at: f64| whole_secs((at + J2000_UNIX_DAYS) * DAY);
    Some((secs(transit - half_day), secs(transit + half_day)))
}

/// 某地某日的日出與日落（UNIX 秒）；永晝或永夜時為 `None`。
#[must_use]
pub fn sun_times(epoch_day: i64, latitude: f64, longitude: f64) -> Option<(i64, i64)> {
    sun_crossing(epoch_day, (latitude, longitude), SUN_HORIZON_DEG)
}

/// 某時刻（UNIX 天數，可含小數）的太陽視黃經，`0.0..360.0`。
#[must_use]
pub fn sun_longitude(unix_days: f64) -> f64 {
    let t = (unix_days - J2000_UNIX_DAYS) / 36_525.0;
    let mean = 36_000.769_83_f64.mul_add(t, 280.466_46);
    let anomaly = 35_999.050_29_f64.mul_add(t, 357.529_11).to_radians();
    let center = 0.004_817_f64.mul_add(-t, 1.914_602) * anomaly.sin()
        + 0.019_993 * (2.0 * anomaly).sin()
        + 0.000_289 * (3.0 * anomaly).sin();
    let node = 1_934.136_f64.mul_add(-t, 125.04).to_radians();
    0.004_78_f64
        .mul_add(-node.sin(), mean + center - 0.005_69)
        .rem_euclid(360.0)
}

/// 週期項：`(D, M, M′, F, 係數)`，係數為百萬分之一度。
type Term = (f64, f64, f64, f64, f64);

/// 月亮黃經的主要週期項。
const LONGITUDE: [Term; 33] = [
    (0.0, 0.0, 1.0, 0.0, 6_288_774.0),
    (2.0, 0.0, -1.0, 0.0, 1_274_027.0),
    (2.0, 0.0, 0.0, 0.0, 658_314.0),
    (0.0, 0.0, 2.0, 0.0, 213_618.0),
    (0.0, 1.0, 0.0, 0.0, -185_116.0),
    (0.0, 0.0, 0.0, 2.0, -114_332.0),
    (2.0, 0.0, -2.0, 0.0, 58_793.0),
    (2.0, -1.0, -1.0, 0.0, 57_066.0),
    (2.0, 0.0, 1.0, 0.0, 53_322.0),
    (2.0, -1.0, 0.0, 0.0, 45_758.0),
    (0.0, 1.0, -1.0, 0.0, -40_923.0),
    (1.0, 0.0, 0.0, 0.0, -34_720.0),
    (0.0, 1.0, 1.0, 0.0, -30_383.0),
    (2.0, 0.0, 0.0, -2.0, 15_327.0),
    (0.0, 0.0, 1.0, 2.0, -12_528.0),
    (0.0, 0.0, 1.0, -2.0, 10_980.0),
    (4.0, 0.0, -1.0, 0.0, 10_675.0),
    (0.0, 0.0, 3.0, 0.0, 10_034.0),
    (4.0, 0.0, -2.0, 0.0, 8_548.0),
    (2.0, 1.0, -1.0, 0.0, -7_888.0),
    (2.0, 1.0, 0.0, 0.0, -6_766.0),
    (1.0, 0.0, -1.0, 0.0, -5_163.0),
    (1.0, 1.0, 0.0, 0.0, 4_987.0),
    (2.0, -1.0, 1.0, 0.0, 4_036.0),
    (2.0, 0.0, 2.0, 0.0, 3_994.0),
    (4.0, 0.0, 0.0, 0.0, 3_861.0),
    (2.0, 0.0, -3.0, 0.0, 3_665.0),
    (0.0, 1.0, -2.0, 0.0, -2_689.0),
    (2.0, 0.0, -1.0, 2.0, -2_602.0),
    (2.0, -1.0, -2.0, 0.0, 2_390.0),
    (1.0, 0.0, 1.0, 0.0, -2_348.0),
    (2.0, -2.0, 0.0, 0.0, 2_236.0),
    (0.0, 1.0, 2.0, 0.0, -2_120.0),
];

/// 月亮黃緯的主要週期項。
const LATITUDE: [Term; 13] = [
    (0.0, 0.0, 0.0, 1.0, 5_128_122.0),
    (0.0, 0.0, 1.0, 1.0, 280_602.0),
    (0.0, 0.0, 1.0, -1.0, 277_693.0),
    (2.0, 0.0, 0.0, -1.0, 173_237.0),
    (2.0, 0.0, -1.0, 1.0, 55_413.0),
    (2.0, 0.0, -1.0, -1.0, 46_271.0),
    (2.0, 0.0, 0.0, 1.0, 32_573.0),
    (0.0, 0.0, 2.0, 1.0, 17_198.0),
    (2.0, 0.0, 1.0, -1.0, 9_266.0),
    (0.0, 0.0, 2.0, -1.0, 8_822.0),
    (2.0, -1.0, 0.0, -1.0, 8_216.0),
    (2.0, 0.0, -2.0, -1.0, 4_324.0),
    (2.0, 0.0, 1.0, 1.0, 4_200.0),
];

/// 某時刻的月亮的幾個基本角度（度）。
struct Angles {
    mean: f64,
    elongation: f64,
    sun: f64,
    moon: f64,
    node: f64,
    /// 儒略世紀數
    t: f64,
}

impl Angles {
    fn at(unix_days: f64) -> Self {
        let t = (unix_days + DELTA_T_SECS / DAY - J2000_UNIX_DAYS) / 36_525.0;
        // 先收回一圈以內：之後相加的角度小，三角函數算得快
        let angle = |rate: f64, start: f64| rate.mul_add(t, start).rem_euclid(360.0);
        Self {
            mean: angle(481_267.881_234_21, 218.316_447_7),
            elongation: angle(445_267.111_403_4, 297.850_192_1),
            sun: angle(35_999.050_290_9, 357.529_109_2),
            moon: angle(477_198.867_505_5, 134.963_396_4),
            node: angle(483_202.017_523_3, 93.272_095),
            t,
        }
    }

    /// 週期項的總和（度）。
    fn sum(&self, terms: &[Term]) -> f64 {
        // 地球軌道離心率漸減：含太陽近點角的項要修正
        let shrink = 0.002_516_f64.mul_add(-self.t, 1.0);
        let total: f64 = terms
            .iter()
            .map(|(d, m, mm, f, size)| {
                let angle = d * self.elongation + m * self.sun + mm * self.moon + f * self.node;
                let fade = if m.abs() > 1.5 {
                    shrink * shrink
                } else if m.abs() > 0.5 {
                    shrink
                } else {
                    1.0
                };
                size * fade * angle.to_radians().sin()
            })
            .sum();
        total / 1e6
    }

    /// 黃經（度），只用前 `terms` 個週期項。
    fn longitude(&self, terms: usize) -> f64 {
        let venus = 131.849_f64.mul_add(self.t, 119.75).to_radians();
        let extra = 3_958.0 * venus.sin() + 1_962.0 * (self.mean - self.node).to_radians().sin();
        self.mean + self.sum(&LONGITUDE[..terms.min(LONGITUDE.len())]) + extra / 1e6
    }
}

/// 月亮的地心黃經、黃緯與距離（度、度、公里）。
fn moon_position(unix_days: f64) -> (f64, f64, f64) {
    let angles = Angles::at(unix_days);
    let cos = |angle: f64| angle.to_radians().cos();
    let (moon, elongation) = (angles.moon, angles.elongation);
    let distance = 385_000.56
        - 20_905.355 * cos(moon)
        - 3_699.111 * cos(2.0_f64.mul_add(elongation, -moon))
        - 2_955.968 * cos(2.0 * elongation)
        - 569.925 * cos(2.0 * moon);
    let longitude = angles.longitude(LONGITUDE.len()).rem_euclid(360.0);
    (longitude, angles.sum(&LATITUDE), distance)
}

/// 月亮超前太陽的黃經差（度）：0 為朔、90 上弦、180 望、270 下弦。
///
/// 只取前 `terms` 個週期項；全部都取時與公布的朔望時刻只差幾分鐘。
fn elongation_with(unix_days: f64, terms: usize) -> f64 {
    // `sun_longitude` 含章動的主項，月亮的平黃經沒有：先去掉同一項才相減
    let t = (unix_days - J2000_UNIX_DAYS) / 36_525.0;
    let nutation = -0.004_78 * 1_934.136_f64.mul_add(-t, 125.04).to_radians().sin();
    let sun = sun_longitude(unix_days + DELTA_T_SECS / DAY) - nutation;
    (Angles::at(unix_days).longitude(terms) - sun).rem_euclid(360.0)
}

fn elongation(unix_days: f64) -> f64 {
    elongation_with(unix_days, LONGITUDE.len())
}

/// 某時刻的月亮。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moon {
    /// 月相：0 為朔、0.25 上弦、0.5 望、0.75 下弦
    pub phase: f64,
    /// 被照亮的比例，`0.0..=1.0`
    pub lit: f64,
}

/// 某時刻（UNIX 秒）的月相與被照亮的比例。
#[must_use]
pub fn moon_at(unix_secs: i64) -> Moon {
    let at = secs_f64(unix_secs) / DAY;
    let apart = elongation(at);
    let latitude = Angles::at(at).sum(&LATITUDE[..4]);
    let cos = latitude.to_radians().cos() * apart.to_radians().cos();
    Moon {
        phase: apart / 360.0,
        lit: f64::midpoint(1.0, -cos).clamp(0.0, 1.0),
    }
}

/// 月相的概略值，誤差約 0.1 度：一次畫一整個月的小月亮時用，計算量是 [`moon_at`] 的一小部分。
#[must_use]
pub fn rough_phase(unix_secs: i64) -> f64 {
    elongation_with(secs_f64(unix_secs) / DAY, 10) / 360.0
}

/// 四個主要月相。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quarter {
    /// 朔
    New,
    /// 上弦
    First,
    /// 望
    Full,
    /// 下弦
    Last,
}

impl Quarter {
    /// 由朔起依序排列。
    pub const ALL: [Self; 4] = [Self::New, Self::First, Self::Full, Self::Last];

    const fn degrees(self) -> f64 {
        match self {
            Self::New => 0.0,
            Self::First => 90.0,
            Self::Full => 180.0,
            Self::Last => 270.0,
        }
    }

    /// 對應的月相（0 為朔、0.5 為望）。
    #[must_use]
    pub fn phase(self) -> f64 {
        self.degrees() / 360.0
    }

    /// 顯示名稱。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::New => "新月",
            Self::First => "上弦月",
            Self::Full => "滿月",
            Self::Last => "下弦月",
        }
    }
}

/// `after`（UNIX 秒，含）之後第一次到達 `quarter` 的時刻（UNIX 秒）。
#[must_use]
pub fn next_quarter(after: i64, quarter: Quarter) -> i64 {
    let start = secs_f64(after) / DAY;
    // 與目標的差（度），`-180..180`
    let off = |at: f64| (elongation(at) - quarter.degrees() + 180.0).rem_euclid(360.0) - 180.0;
    let solve = |from: f64| {
        let ahead = (quarter.degrees() - elongation(from)).rem_euclid(360.0);
        let mut at = ahead.mul_add(SYNODIC_DAYS / 360.0, from);
        let mut error = off(at);
        let mut rate = 360.0 / SYNODIC_DAYS;
        // 割線法：月亮的快慢每天差一點，用前後兩次的差修正速度，三次就到數秒以內
        for _ in 0..3 {
            let step = error / rate;
            at -= step;
            let next = off(at);
            if step.abs() > 1e-4 {
                rate = ((error - next) / step).clamp(10.0, 16.0);
            }
            error = next;
        }
        whole_secs(at * DAY)
    };
    let found = solve(start);
    if found >= after {
        found
    } else {
        // 剛過去不久：找下一輪
        solve(start + 1.0)
    }
}

/// 當地一天（`start` 為當地午夜的 UNIX 秒）的月相名稱。
///
/// 朔望與上下弦只用在真正發生的那一天（與曆書相同），其餘日子是眉月、盈凸月、虧凸月或殘月。
#[must_use]
pub fn moon_name(start: i64) -> &'static str {
    let end = start + 86_400;
    let phase = moon_at(start + 43_200).phase;
    for quarter in Quarter::ALL {
        // 一天最多走 15 度：離得遠的不必求時刻
        let off = (phase * 360.0 - quarter.degrees() + 180.0).rem_euclid(360.0) - 180.0;
        if off.abs() < 12.0 && next_quarter(start, quarter) < end {
            return quarter.label();
        }
    }
    match phase {
        p if p < 0.25 => "眉月",
        p if p < 0.5 => "盈凸月",
        p if p < 0.75 => "虧凸月",
        _ => "殘月",
    }
}

/// 月亮的赤經（弧度）、赤緯的正弦，以及升落時的高度（度）。
fn moon_equatorial(unix_days: f64) -> [f64; 3] {
    let (lambda, beta, distance) = moon_position(unix_days);
    let (lambda, beta) = (lambda.to_radians(), beta.to_radians());
    let tilt = 23.439_3_f64.to_radians();
    let sin_declination = beta
        .sin()
        .mul_add(tilt.cos(), beta.cos() * tilt.sin() * lambda.sin());
    let ascension = (lambda.sin() * tilt.cos() - beta.tan() * tilt.sin()).atan2(lambda.cos());
    let parallax = (6_378.14 / distance).asin().to_degrees();
    let horizon = 0.727_5_f64.mul_add(parallax, -0.566_7);
    [ascension, sin_declination, horizon]
}

/// 一天裡的月亮：頭、中、尾三個時刻算好位置，其餘用二次式內插。
struct MoonDay {
    start: f64,
    points: [[f64; 3]; 3],
    /// 觀察地緯度的 `(正弦, 餘弦)` 與經度（度）
    place: (f64, f64, f64),
}

impl MoonDay {
    fn new(start: f64, (latitude, longitude): (f64, f64)) -> Self {
        let mut points = [0.0, 0.5, 1.0].map(|part| moon_equatorial(start + part));
        for at in 1..3 {
            // 赤經跨過一圈時接續，不跳回頭
            let ahead = points[at][0] - points[at - 1][0];
            points[at][0] = points[at - 1][0] + ahead.rem_euclid(std::f64::consts::TAU);
        }
        let (sin, cos) = latitude.to_radians().sin_cos();
        Self {
            start,
            points,
            place: (sin, cos, longitude),
        }
    }

    /// 月亮上緣是否在地平線上；`part` 為這一天的比例。
    fn is_up(&self, part: f64) -> bool {
        let x = part * 2.0;
        let [a, b, c] = &self.points;
        let at = |i: usize| {
            let (first, second) = (b[i] - a[i], c[i] - b[i]);
            (second - first).mul_add(x * (x - 1.0) * 0.5, first.mul_add(x, a[i]))
        };
        let turn = 360.985_647_366_29_f64
            .mul_add(self.start + part - J2000_UNIX_DAYS, 280.460_618_37)
            .rem_euclid(360.0);
        let (sin, cos, longitude) = self.place;
        let hour = (turn + longitude).to_radians() - at(0);
        let sin_declination = at(1);
        let cos_declination = (1.0 - sin_declination * sin_declination).max(0.0).sqrt();
        let sin_altitude = sin.mul_add(sin_declination, cos * cos_declination * hour.cos());
        sin_altitude > at(2).to_radians().sin()
    }
}

/// 當地一天（`start` 為當地午夜的 UNIX 秒）的月出與月落；那一天沒有時為 `None`。
#[must_use]
pub fn moon_times(start: i64, place: (f64, f64)) -> (Option<i64>, Option<i64>) {
    /// 取樣間隔（天）：20 分鐘。
    const STEP: f64 = 1.0 / 72.0;
    let day = MoonDay::new(secs_f64(start) / DAY, place);
    let (mut rise, mut set) = (None, None);
    let mut was_up = day.is_up(0.0);
    for step in 0..72_i32 {
        let from = f64::from(step) * STEP;
        let is_up = day.is_up(from + STEP);
        if was_up != is_up {
            // 二分到數秒以內
            let (mut low, mut high) = (from, from + STEP);
            for _ in 0..9 {
                let middle = f64::midpoint(low, high);
                if day.is_up(middle) == was_up {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            let at = Some(start + whole_secs(high * DAY));
            if is_up {
                rise = rise.or(at);
            } else {
                set = set.or(at);
            }
        }
        was_up = is_up;
    }
    (rise, set)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 由西曆日期換算 UNIX 天數。
    fn day(year: i64, month: i64, date: i64) -> i64 {
        let y = if month <= 2 { year - 1 } else { year };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * ((month + 9) % 12) + 2) / 5 + date - 1;
        era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
    }

    fn at(year: i64, month: i64, date: i64, hour: i64, minute: i64) -> i64 {
        day(year, month, date) * 86_400 + hour * 3_600 + minute * 60
    }

    /// 表中第一筆的月相在 [`Quarter::ALL`] 的位置。
    const FIRST_PUBLISHED: usize = 3;
    /// 2024 到 2028 年的全部主要月相（世界時），取自美國海軍天文台（aa.usno.navy.mil）。
    #[rustfmt::skip]
    const PUBLISHED: [(i64, i64, i64, i64, i64); 248] = [
        (2024, 1, 4, 3, 30), (2024, 1, 11, 11, 57), (2024, 1, 18, 3, 52), (2024, 1, 25, 17, 54),
        (2024, 2, 2, 23, 18), (2024, 2, 9, 22, 59), (2024, 2, 16, 15, 1), (2024, 2, 24, 12, 30),
        (2024, 3, 3, 15, 23), (2024, 3, 10, 9, 0), (2024, 3, 17, 4, 11), (2024, 3, 25, 7, 0),
        (2024, 4, 2, 3, 15), (2024, 4, 8, 18, 21), (2024, 4, 15, 19, 13), (2024, 4, 23, 23, 49),
        (2024, 5, 1, 11, 27), (2024, 5, 8, 3, 22), (2024, 5, 15, 11, 48), (2024, 5, 23, 13, 53),
        (2024, 5, 30, 17, 13), (2024, 6, 6, 12, 38), (2024, 6, 14, 5, 18), (2024, 6, 22, 1, 8),
        (2024, 6, 28, 21, 53), (2024, 7, 5, 22, 57), (2024, 7, 13, 22, 49), (2024, 7, 21, 10, 17),
        (2024, 7, 28, 2, 51), (2024, 8, 4, 11, 13), (2024, 8, 12, 15, 19), (2024, 8, 19, 18, 26),
        (2024, 8, 26, 9, 26), (2024, 9, 3, 1, 55), (2024, 9, 11, 6, 5), (2024, 9, 18, 2, 34),
        (2024, 9, 24, 18, 50), (2024, 10, 2, 18, 49), (2024, 10, 10, 18, 55), (2024, 10, 17, 11, 26),
        (2024, 10, 24, 8, 3), (2024, 11, 1, 12, 47), (2024, 11, 9, 5, 55), (2024, 11, 15, 21, 28),
        (2024, 11, 23, 1, 28), (2024, 12, 1, 6, 21), (2024, 12, 8, 15, 26), (2024, 12, 15, 9, 2),
        (2024, 12, 22, 22, 18), (2024, 12, 30, 22, 27), (2025, 1, 6, 23, 56), (2025, 1, 13, 22, 27),
        (2025, 1, 21, 20, 31), (2025, 1, 29, 12, 36), (2025, 2, 5, 8, 2), (2025, 2, 12, 13, 53),
        (2025, 2, 20, 17, 32), (2025, 2, 28, 0, 45), (2025, 3, 6, 16, 31), (2025, 3, 14, 6, 55),
        (2025, 3, 22, 11, 29), (2025, 3, 29, 10, 58), (2025, 4, 5, 2, 15), (2025, 4, 13, 0, 22),
        (2025, 4, 21, 1, 35), (2025, 4, 27, 19, 31), (2025, 5, 4, 13, 52), (2025, 5, 12, 16, 56),
        (2025, 5, 20, 11, 59), (2025, 5, 27, 3, 2), (2025, 6, 3, 3, 41), (2025, 6, 11, 7, 44),
        (2025, 6, 18, 19, 19), (2025, 6, 25, 10, 31), (2025, 7, 2, 19, 30), (2025, 7, 10, 20, 37),
        (2025, 7, 18, 0, 38), (2025, 7, 24, 19, 11), (2025, 8, 1, 12, 41), (2025, 8, 9, 7, 55),
        (2025, 8, 16, 5, 12), (2025, 8, 23, 6, 6), (2025, 8, 31, 6, 25), (2025, 9, 7, 18, 9),
        (2025, 9, 14, 10, 33), (2025, 9, 21, 19, 54), (2025, 9, 29, 23, 54), (2025, 10, 7, 3, 47),
        (2025, 10, 13, 18, 13), (2025, 10, 21, 12, 25), (2025, 10, 29, 16, 21), (2025, 11, 5, 13, 19),
        (2025, 11, 12, 5, 28), (2025, 11, 20, 6, 47), (2025, 11, 28, 6, 59), (2025, 12, 4, 23, 14),
        (2025, 12, 11, 20, 52), (2025, 12, 20, 1, 43), (2025, 12, 27, 19, 10), (2026, 1, 3, 10, 3),
        (2026, 1, 10, 15, 48), (2026, 1, 18, 19, 52), (2026, 1, 26, 4, 47), (2026, 2, 1, 22, 9),
        (2026, 2, 9, 12, 43), (2026, 2, 17, 12, 1), (2026, 2, 24, 12, 27), (2026, 3, 3, 11, 38),
        (2026, 3, 11, 9, 38), (2026, 3, 19, 1, 23), (2026, 3, 25, 19, 18), (2026, 4, 2, 2, 12),
        (2026, 4, 10, 4, 51), (2026, 4, 17, 11, 52), (2026, 4, 24, 2, 32), (2026, 5, 1, 17, 23),
        (2026, 5, 9, 21, 10), (2026, 5, 16, 20, 1), (2026, 5, 23, 11, 11), (2026, 5, 31, 8, 45),
        (2026, 6, 8, 10, 0), (2026, 6, 15, 2, 54), (2026, 6, 21, 21, 55), (2026, 6, 29, 23, 56),
        (2026, 7, 7, 19, 29), (2026, 7, 14, 9, 43), (2026, 7, 21, 11, 5), (2026, 7, 29, 14, 36),
        (2026, 8, 6, 2, 21), (2026, 8, 12, 17, 37), (2026, 8, 20, 2, 46), (2026, 8, 28, 4, 18),
        (2026, 9, 4, 7, 51), (2026, 9, 11, 3, 27), (2026, 9, 18, 20, 44), (2026, 9, 26, 16, 49),
        (2026, 10, 3, 13, 25), (2026, 10, 10, 15, 50), (2026, 10, 18, 16, 12), (2026, 10, 26, 4, 12),
        (2026, 11, 1, 20, 28), (2026, 11, 9, 7, 2), (2026, 11, 17, 11, 48), (2026, 11, 24, 14, 53),
        (2026, 12, 1, 6, 8), (2026, 12, 9, 0, 52), (2026, 12, 17, 5, 42), (2026, 12, 24, 1, 28),
        (2026, 12, 30, 18, 59), (2027, 1, 7, 20, 24), (2027, 1, 15, 20, 34), (2027, 1, 22, 12, 17),
        (2027, 1, 29, 10, 55), (2027, 2, 6, 15, 56), (2027, 2, 14, 7, 58), (2027, 2, 20, 23, 23),
        (2027, 2, 28, 5, 16), (2027, 3, 8, 9, 29), (2027, 3, 15, 16, 25), (2027, 3, 22, 10, 44),
        (2027, 3, 30, 0, 54), (2027, 4, 6, 23, 51), (2027, 4, 13, 22, 56), (2027, 4, 20, 22, 27),
        (2027, 4, 28, 20, 18), (2027, 5, 6, 10, 58), (2027, 5, 13, 4, 44), (2027, 5, 20, 10, 59),
        (2027, 5, 28, 13, 58), (2027, 6, 4, 19, 40), (2027, 6, 11, 10, 56), (2027, 6, 19, 0, 44),
        (2027, 6, 27, 4, 54), (2027, 7, 4, 3, 2), (2027, 7, 10, 18, 39), (2027, 7, 18, 15, 45),
        (2027, 7, 26, 16, 55), (2027, 8, 2, 10, 5), (2027, 8, 9, 4, 54), (2027, 8, 17, 7, 29),
        (2027, 8, 25, 2, 27), (2027, 8, 31, 17, 41), (2027, 9, 7, 18, 31), (2027, 9, 15, 23, 3),
        (2027, 9, 23, 10, 20), (2027, 9, 30, 2, 36), (2027, 10, 7, 11, 47), (2027, 10, 15, 13, 47),
        (2027, 10, 22, 17, 29), (2027, 10, 29, 13, 36), (2027, 11, 6, 8, 0), (2027, 11, 14, 3, 26),
        (2027, 11, 21, 0, 48), (2027, 11, 28, 3, 24), (2027, 12, 6, 5, 22), (2027, 12, 13, 16, 9),
        (2027, 12, 20, 9, 11), (2027, 12, 27, 20, 12), (2028, 1, 5, 1, 40), (2028, 1, 12, 4, 3),
        (2028, 1, 18, 19, 26), (2028, 1, 26, 15, 12), (2028, 2, 3, 19, 10), (2028, 2, 10, 15, 4),
        (2028, 2, 17, 8, 8), (2028, 2, 25, 10, 37), (2028, 3, 4, 9, 2), (2028, 3, 11, 1, 6),
        (2028, 3, 17, 23, 23), (2028, 3, 26, 4, 31), (2028, 4, 2, 19, 15), (2028, 4, 9, 10, 26),
        (2028, 4, 16, 16, 37), (2028, 4, 24, 19, 47), (2028, 5, 2, 2, 26), (2028, 5, 8, 19, 49),
        (2028, 5, 16, 10, 43), (2028, 5, 24, 8, 16), (2028, 5, 31, 7, 36), (2028, 6, 7, 6, 9),
        (2028, 6, 15, 4, 27), (2028, 6, 22, 18, 27), (2028, 6, 29, 12, 10), (2028, 7, 6, 18, 11),
        (2028, 7, 14, 20, 56), (2028, 7, 22, 3, 2), (2028, 7, 28, 17, 40), (2028, 8, 5, 8, 10),
        (2028, 8, 13, 11, 45), (2028, 8, 20, 10, 44), (2028, 8, 27, 1, 36), (2028, 9, 3, 23, 47),
        (2028, 9, 12, 0, 46), (2028, 9, 18, 18, 24), (2028, 9, 25, 13, 10), (2028, 10, 3, 16, 25),
        (2028, 10, 11, 11, 57), (2028, 10, 18, 2, 57), (2028, 10, 25, 4, 53), (2028, 11, 2, 9, 17),
        (2028, 11, 9, 21, 26), (2028, 11, 16, 13, 18), (2028, 11, 24, 0, 14), (2028, 12, 2, 1, 40),
        (2028, 12, 9, 5, 39), (2028, 12, 16, 2, 6), (2028, 12, 23, 21, 45), (2028, 12, 31, 16, 48),
    ];

    /// 五年內每一次朔、望與上下弦，與美國海軍天文台公布的時刻相差不到五分鐘。
    #[test]
    fn quarters_match_the_published_times() {
        let mut worst = 0;
        for (index, &(year, month, date, hour, minute)) in PUBLISHED.iter().enumerate() {
            let published = at(year, month, date, hour, minute);
            let quarter = Quarter::ALL[(index + FIRST_PUBLISHED) % 4];
            let found = next_quarter(published - 3 * 86_400, quarter);
            worst = worst.max((found - published).abs());
            let next = next_quarter(found + 60, quarter);
            assert!((29 * 86_400..30 * 86_400).contains(&(next - found)));
        }
        println!("最多差 {worst} 秒");
        assert!(worst < 300, "{worst}");
    }

    #[test]
    fn names_follow_the_local_day() {
        // 台北（UTC+8）2026-12-24 09:28 望
        let taipei = |month, date| moon_name(at(2026, month, date, 0, 0) - 8 * 3_600);
        assert_eq!(taipei(12, 24), "滿月");
        assert_eq!(taipei(12, 23), "盈凸月");
        assert_eq!(taipei(12, 25), "虧凸月");
        assert_eq!(taipei(12, 9), "新月");
        assert_eq!(taipei(12, 11), "眉月");
        assert_eq!(taipei(12, 7), "殘月");
    }

    /// 美國海軍天文台：台北 2026-12-25 照亮 98%，月落 07:43、月出 18:34，日出 06:36、日落 17:11。
    #[test]
    fn taipei_on_christmas_matches_the_almanac() {
        let place = (25.04, 121.56);
        let midnight = at(2026, 12, 25, 0, 0) - 8 * 3_600;
        let near = |secs: Option<i64>, hour: i64, minute: i64| {
            let off = (secs.unwrap_or(0) - midnight) / 60 - (hour * 60 + minute);
            assert!(off.abs() <= 2, "{hour}:{minute} {off}");
        };
        let (rise, set) = moon_times(midnight, place);
        near(rise, 18, 34);
        near(set, 7, 43);
        let lit = moon_at(midnight + 12 * 3_600).lit;
        assert!((lit - 0.98).abs() < 0.01, "{lit}");
        let sun = sun_times(day(2026, 12, 25), place.0, place.1);
        near(sun.map(|s| s.0), 6, 36);
        near(sun.map(|s| s.1), 17, 11);
        let twilight = sun_crossing(day(2026, 12, 25), place, CIVIL_TWILIGHT_DEG);
        near(twilight.map(|s| s.0), 6, 11);
        near(twilight.map(|s| s.1), 17, 36);
    }

    /// 小月亮用的概略月相與精確值差不到半個百分點。
    #[test]
    fn the_rough_phase_is_close_enough() {
        for day in 0..400 {
            let at = 1_767_225_600 + day * 86_400;
            let off = (rough_phase(at) - moon_at(at).phase + 0.5).rem_euclid(1.0) - 0.5;
            assert!(off.abs() < 0.002, "{day}: {off}");
        }
    }

    #[test]
    fn polar_days_have_no_sunrise() {
        assert_eq!(sun_times(day(2026, 12, 24), 78.0, 15.0), None);
        assert_eq!(sun_times(day(2026, 6, 21), 78.0, 15.0), None);
    }
}
