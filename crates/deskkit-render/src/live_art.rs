//! 會動或帶資料的宿主圖形：唱片、封面、頻譜與連線紀錄。
//!
//! 小工具只寫圖片識別碼（例如 `vinyl@128`、`bars:18@128x64`）；轉到哪裡、每一條多高由宿主填進識別碼
//! （`vinyl:0.250@128`），封面的像素由 [`crate::RenderPacket::cover`] 提供，沙盒看不到。

#![forbid(unsafe_code)]

/// 一張圖的寬高上下限（DIP）。
const SIDE_DIP: (f32, f32) = (16.0, 480.0);
/// 一次最多畫幾條頻譜。
pub const MAX_BARS: usize = 48;
/// 一次最多畫幾筆連線紀錄。
pub const MAX_PINGS: usize = 120;
/// 頻譜每一條的最大值。
pub const BAR_FULL: u8 = 99;

/// 識別碼指定的圖形。
#[derive(Debug, Clone, PartialEq)]
pub enum LiveArt {
    /// 唱片，轉了幾圈（`0..1`）
    Vinyl(f32),
    /// 圓角封面
    Cover,
    /// 頻譜：每一條的高度（`0..=`[`BAR_FULL`]）
    Bars(Vec<u8>),
    /// 連線紀錄，舊的在前
    Pings(Vec<Ping>),
}

/// 一次連線測試。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ping {
    /// 沒有測
    Unknown,
    /// 沒有回應
    Lost,
    /// 延遲（毫秒）
    Delay(u16),
}

/// 識別碼的寬高（`@邊長` 或 `@寬x高`）；不是這裡的圖形時為 `None`。
#[must_use]
pub fn box_of(asset_id: &str) -> Option<(f32, f32)> {
    let (name, size) = asset_id.rsplit_once('@')?;
    if !matches!(
        name.split(':').next(),
        Some("vinyl" | "cover" | "bars" | "pings")
    ) {
        return None;
    }
    let length = |raw: &str| {
        let value = raw.parse::<f32>().ok().filter(|v| v.is_finite())?;
        Some(value.clamp(SIDE_DIP.0, SIDE_DIP.1))
    };
    match size.split_once('x') {
        Some((w, h)) => Some((length(w)?, length(h)?)),
        None => length(size).map(|s| (s, s)),
    }
}

impl LiveArt {
    /// 解析識別碼；格式不對時為 `None`。
    #[must_use]
    pub fn parse(asset_id: &str) -> Option<Self> {
        box_of(asset_id)?;
        let (name, _) = asset_id.rsplit_once('@')?;
        let mut parts = name.split(':');
        Some(match parts.next()? {
            "vinyl" => {
                let turn = parts.next().and_then(|t| t.parse::<f32>().ok());
                Self::Vinyl(turn.filter(|t| t.is_finite()).unwrap_or(0.0).fract())
            }
            "cover" => Self::Cover,
            "bars" => {
                let count = parts.next()?.parse::<usize>().ok()?.clamp(1, MAX_BARS);
                let mut levels: Vec<u8> = parts
                    .next()
                    .unwrap_or("")
                    .split('.')
                    .map(|v| v.parse::<u8>().unwrap_or(0).min(BAR_FULL))
                    .collect();
                levels.resize(count, 0);
                Self::Bars(levels)
            }
            "pings" => Self::Pings(
                parts
                    .next()?
                    .split('.')
                    .take(MAX_PINGS)
                    .map(|v| match v {
                        "x" => Ping::Lost,
                        v => v.parse().map_or(Ping::Unknown, Ping::Delay),
                    })
                    .collect(),
            ),
            _ => return None,
        })
    }
}

/// 填好角度的唱片識別碼；不是唱片時為 `None`。
#[must_use]
pub fn with_turn(asset_id: &str, turn: f32) -> Option<String> {
    let (name, size) = asset_id.rsplit_once('@')?;
    (name.split(':').next() == Some("vinyl")).then(|| format!("vinyl:{turn:.3}@{size}"))
}

/// 頻譜識別碼有幾條；不是頻譜時為 `None`。
#[must_use]
pub fn bar_count(asset_id: &str) -> Option<usize> {
    let mut parts = asset_id.rsplit_once('@')?.0.split(':');
    (parts.next() == Some("bars"))
        .then(|| parts.next()?.parse::<usize>().ok())
        .flatten()
        .map(|count| count.clamp(1, MAX_BARS))
}

/// 填好高度的頻譜識別碼；不是頻譜時為 `None`。
#[must_use]
pub fn with_levels(asset_id: &str, levels: &[u8]) -> Option<String> {
    let count = bar_count(asset_id)?;
    let (_, size) = asset_id.rsplit_once('@')?;
    let levels: Vec<String> = levels.iter().take(count).map(u8::to_string).collect();
    Some(format!("bars:{count}:{}@{size}", levels.join(".")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_carry_their_size_and_values() {
        assert_eq!(box_of("bars:18@128x64"), Some((128.0, 64.0)));
        assert_eq!(box_of("vinyl:0.5@88"), Some((88.0, 88.0)));
        assert_eq!(box_of("cover@4000"), Some((480.0, 480.0)));
        for bad in ["icon:music@64", "vinyl", "bars:3@ax4", "photo:0:fill"] {
            assert_eq!(box_of(bad), None, "{bad}");
        }
        assert_eq!(LiveArt::parse("vinyl@88"), Some(LiveArt::Vinyl(0.0)));
        assert_eq!(
            LiveArt::parse("bars:3:5.200@30x20"),
            Some(LiveArt::Bars(vec![5, 99, 0]))
        );
        assert_eq!(
            LiveArt::parse("pings:_.x.18@30x20"),
            Some(LiveArt::Pings(vec![
                Ping::Unknown,
                Ping::Lost,
                Ping::Delay(18)
            ]))
        );
    }

    #[test]
    fn the_host_fills_in_what_moves() {
        let turned = with_turn("vinyl@88", 0.25).unwrap_or_default();
        assert_eq!(turned, "vinyl:0.250@88");
        assert_eq!(with_turn(&turned, 0.5).as_deref(), Some("vinyl:0.500@88"));
        let filled = with_levels("bars:3@30x20", &[9, 8, 7, 6]).unwrap_or_default();
        assert_eq!(filled, "bars:3:9.8.7@30x20");
        assert_eq!(LiveArt::parse(&filled), Some(LiveArt::Bars(vec![9, 8, 7])));
        assert_eq!(with_levels("cover@30", &[1]), None);
    }
}
