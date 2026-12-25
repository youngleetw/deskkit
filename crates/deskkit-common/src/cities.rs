//! 世界時鐘的城市表：設定頁用來選擇，時鐘卡片用來換算當地時間。
//!
//! 只收日光節約規則符合 [`DstRule`]、或整年不調整時鐘的城市；規則本身由時鐘卡片推算並測試。
//! 時差依 IANA 時區資料庫 2026f 核對：溫哥華（2026-03-09 起）與卡加利（2026-06-18 起）已不再調整時鐘。

#![forbid(unsafe_code)]

/// 日光節約時間規則。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DstRule {
    /// 美國與加拿大東部：3 月第二個週日 → 11 月第一個週日，各在當地 02:00 切換。
    NorthAmerica,
    /// 歐盟與英國：3 月最後一個週日 → 10 月最後一個週日，同在 01:00 UTC 切換。
    Europe,
    /// 澳洲東南部：10 月第一個週日 → 隔年 4 月第一個週日，當地標準時間 02:00 切換。
    Australia,
    /// 紐西蘭：9 月最後一個週日 → 隔年 4 月第一個週日，當地標準時間 02:00 切換。
    NewZealand,
}

/// 一座城市。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct City {
    /// 存進設定的識別碼（英文小寫，選單裡也能用它打字尋找）
    pub id: &'static str,
    /// 顯示名稱
    pub label: &'static str,
    /// 標準時間相對 UTC 的分鐘數
    pub offset_minutes: i32,
    /// 日光節約規則；整年不調整時為 `None`
    pub dst: Option<DstRule>,
    /// 緯度與經度（推算日出日落）
    pub place: (f64, f64),
}

const fn city(
    id: &'static str,
    label: &'static str,
    offset_minutes: i32,
    dst: Option<DstRule>,
    place: (f64, f64),
) -> City {
    City {
        id,
        label,
        offset_minutes,
        dst,
        place,
    }
}

const NA: Option<DstRule> = Some(DstRule::NorthAmerica);
const EU: Option<DstRule> = Some(DstRule::Europe);
const AU: Option<DstRule> = Some(DstRule::Australia);
const NZ: Option<DstRule> = Some(DstRule::NewZealand);

/// 選單的一區：`(名稱, 城市)`。
pub type Region = (&'static str, &'static [City]);

/// 全部城市，依地區排列。
pub const REGIONS: [Region; 6] = [
    (
        "東亞",
        &[
            city("taipei", "台北", 480, None, (25.04, 121.56)),
            city("tokyo", "東京", 540, None, (35.68, 139.69)),
            city("osaka", "大阪", 540, None, (34.69, 135.50)),
            city("seoul", "首爾", 540, None, (37.57, 126.98)),
            city("hong_kong", "香港", 480, None, (22.32, 114.17)),
            city("macau", "澳門", 480, None, (22.20, 113.54)),
            city("shanghai", "上海", 480, None, (31.23, 121.47)),
            city("beijing", "北京", 480, None, (39.90, 116.41)),
        ],
    ),
    (
        "東南亞",
        &[
            city("singapore", "新加坡", 480, None, (1.35, 103.82)),
            city("kuala_lumpur", "吉隆坡", 480, None, (3.139, 101.687)),
            city("bangkok", "曼谷", 420, None, (13.76, 100.50)),
            city("hanoi", "河內", 420, None, (21.03, 105.85)),
            city("ho_chi_minh", "胡志明市", 420, None, (10.82, 106.63)),
            city("jakarta", "雅加達", 420, None, (-6.21, 106.85)),
            city("manila", "馬尼拉", 480, None, (14.60, 120.98)),
        ],
    ),
    (
        "南亞、中東與非洲",
        &[
            city("new_delhi", "新德里", 330, None, (28.61, 77.21)),
            city("mumbai", "孟買", 330, None, (19.08, 72.88)),
            city("bengaluru", "班加羅爾", 330, None, (12.97, 77.59)),
            city("kathmandu", "加德滿都", 345, None, (27.72, 85.32)),
            city("dubai", "杜拜", 240, None, (25.20, 55.27)),
            city("doha", "杜哈", 180, None, (25.29, 51.53)),
            city("riyadh", "利雅德", 180, None, (24.71, 46.68)),
            city("istanbul", "伊斯坦堡", 180, None, (41.01, 28.98)),
            city("nairobi", "奈洛比", 180, None, (-1.29, 36.82)),
            city("johannesburg", "約翰尼斯堡", 120, None, (-26.20, 28.05)),
        ],
    ),
    (
        "歐洲",
        &[
            city("london", "倫敦", 0, EU, (51.51, -0.13)),
            city("dublin", "都柏林", 0, EU, (53.35, -6.26)),
            city("lisbon", "里斯本", 0, EU, (38.72, -9.14)),
            city("paris", "巴黎", 60, EU, (48.86, 2.35)),
            city("madrid", "馬德里", 60, EU, (40.42, -3.70)),
            city("barcelona", "巴塞隆納", 60, EU, (41.39, 2.17)),
            city("amsterdam", "阿姆斯特丹", 60, EU, (52.37, 4.90)),
            city("berlin", "柏林", 60, EU, (52.52, 13.41)),
            city("frankfurt", "法蘭克福", 60, EU, (50.11, 8.68)),
            city("munich", "慕尼黑", 60, EU, (48.14, 11.58)),
            city("zurich", "蘇黎世", 60, EU, (47.38, 8.54)),
            city("vienna", "維也納", 60, EU, (48.21, 16.37)),
            city("prague", "布拉格", 60, EU, (50.08, 14.44)),
            city("rome", "羅馬", 60, EU, (41.90, 12.50)),
            city("copenhagen", "哥本哈根", 60, EU, (55.68, 12.57)),
            city("stockholm", "斯德哥爾摩", 60, EU, (59.33, 18.07)),
            city("oslo", "奧斯陸", 60, EU, (59.91, 10.75)),
            city("athens", "雅典", 120, EU, (37.98, 23.73)),
            city("helsinki", "赫爾辛基", 120, EU, (60.17, 24.94)),
            city("moscow", "莫斯科", 180, None, (55.76, 37.62)),
        ],
    ),
    (
        "美洲",
        &[
            city("new_york", "紐約", -300, NA, (40.71, -74.01)),
            city("boston", "波士頓", -300, NA, (42.36, -71.06)),
            city("washington", "華盛頓", -300, NA, (38.91, -77.04)),
            city("atlanta", "亞特蘭大", -300, NA, (33.75, -84.39)),
            city("toronto", "多倫多", -300, NA, (43.65, -79.38)),
            city("chicago", "芝加哥", -360, NA, (41.88, -87.63)),
            city("houston", "休士頓", -360, NA, (29.76, -95.37)),
            city("denver", "丹佛", -420, NA, (39.74, -104.99)),
            city("phoenix", "鳳凰城", -420, None, (33.45, -112.07)),
            city("los_angeles", "洛杉磯", -480, NA, (34.05, -118.24)),
            city("san_francisco", "舊金山", -480, NA, (37.77, -122.42)),
            city("seattle", "西雅圖", -480, NA, (47.61, -122.33)),
            city("vancouver", "溫哥華", -420, None, (49.28, -123.12)),
            city("calgary", "卡加利", -360, None, (51.05, -114.07)),
            city("honolulu", "檀香山", -600, None, (21.31, -157.86)),
            city("mexico_city", "墨西哥城", -360, None, (19.43, -99.13)),
            city("sao_paulo", "聖保羅", -180, None, (-23.55, -46.63)),
        ],
    ),
    (
        "大洋洲",
        &[
            city("sydney", "雪梨", 600, AU, (-33.87, 151.21)),
            city("melbourne", "墨爾本", 600, AU, (-37.81, 144.96)),
            city("adelaide", "阿德萊德", 570, AU, (-34.93, 138.60)),
            city("brisbane", "布里斯本", 600, None, (-27.47, 153.03)),
            city("perth", "伯斯", 480, None, (-31.95, 115.86)),
            city("auckland", "奧克蘭", 720, NZ, (-36.85, 174.76)),
        ],
    ),
];

/// 全部城市。
pub fn all() -> impl Iterator<Item = &'static City> {
    REGIONS.iter().flat_map(|(_, cities)| cities.iter())
}

/// 依識別碼尋找。
#[must_use]
pub fn find(id: &str) -> Option<&'static City> {
    all().find(|city| city.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_city_can_be_stored_and_told_apart() {
        let list: Vec<&City> = all().collect();
        assert!(list.len() >= 60, "{}", list.len());
        for (i, city) in list.iter().enumerate() {
            // 識別碼存成逗號分隔的一行，也用來打字尋找
            assert!(
                city.id.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
                "{}",
                city.id
            );
            // 最窄的卡片放得下五個字
            assert!(
                (2..=5).contains(&city.label.chars().count()),
                "{}",
                city.label
            );
            assert!(city.place.0.abs() <= 90.0 && city.place.1.abs() <= 180.0);
            // 經度與時差大致相符：抓得出打錯正負號或小時的城市
            let solar = city.place.1 * 4.0;
            assert!(
                (f64::from(city.offset_minutes) - solar).abs() <= 150.0,
                "{} {solar}",
                city.id
            );
            assert_eq!(find(city.id), Some(*city));
            assert!(
                list[i + 1..]
                    .iter()
                    .all(|other| other.id != city.id && other.label != city.label)
            );
        }
        assert_eq!(find("atlantis"), None);
    }
}
