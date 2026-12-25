//! 海報按鈕：`Button.icon` 的 `poster:<寬>x<高>:<圓角>:<0|1>:<sym|txt>:<內容>` 編碼（DIP）。
//!
//! 圖片由宿主依按鈕的動作識別碼提供（`TileImages`），裁切填滿整個方框；沒有圖片時畫素面格與
//! 圖示或字符。第四欄為 `1` 時，素面格下緣寫按鈕的名稱（海報本身不疊字）。

#![forbid(unsafe_code)]

use crate::tile_icon::TileGlyph;

/// 海報的邊長上限 (DIP)：最大的卡片高 336。
const MAX_SIDE_DIP: u16 = 336;
/// 海報的邊長下限 (DIP)。
const MIN_SIDE_DIP: u16 = 28;
/// 圖片高度超過寬度這麼多倍時是海報，否則是系統圖示。
const POSTER_RATIO: f32 = 1.2;

/// 一張海報的外形與沒有圖片時的字符。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PosterTile {
    /// 寬 (DIP)
    pub width: u16,
    /// 高 (DIP)
    pub height: u16,
    /// 圓角 (DIP)
    pub radius: u16,
    /// 沒有海報時在格子裡寫名稱
    pub named: bool,
    /// 沒有圖片時的字符
    pub glyph: TileGlyph,
}

impl PosterTile {
    /// 編碼成 `Button.icon`。
    #[must_use]
    pub fn encode(&self) -> String {
        let (kind, content) = match &self.glyph {
            TileGlyph::Symbol(name) => ("sym", name),
            TileGlyph::Text(text) => ("txt", text),
        };
        format!(
            "poster:{}x{}:{}:{}:{kind}:{content}",
            self.width,
            self.height,
            self.radius,
            u8::from(self.named)
        )
    }

    /// 解析 `Button.icon`；不是海報或數值不合理時為 `None`。
    #[must_use]
    pub fn parse(icon: &str) -> Option<Self> {
        let mut parts = icon.strip_prefix("poster:")?.splitn(5, ':');
        let (width, height) = parts.next()?.split_once('x')?;
        let side = |text: &str| {
            text.parse::<u16>()
                .ok()
                .filter(|v| (MIN_SIDE_DIP..=MAX_SIDE_DIP).contains(v))
        };
        let (width, height) = (side(width)?, side(height)?);
        let radius = parts.next()?.parse::<u16>().ok()?.min(width / 2);
        let named = match parts.next()? {
            "0" => false,
            "1" => true,
            _ => return None,
        };
        let glyph = match (parts.next()?, parts.next()?) {
            ("sym", name)
                if !name.is_empty()
                    && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') =>
            {
                TileGlyph::Symbol(name.to_string())
            }
            ("txt", text) if !text.is_empty() => TileGlyph::Text(text.chars().take(2).collect()),
            _ => return None,
        };
        Some(Self {
            width,
            height,
            radius,
            named,
            glyph,
        })
    }

    /// 這個尺寸的圖片是海報（直式），不是方形的系統圖示。
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn is_poster_image(width: u32, height: u32) -> bool {
        height as f32 > width as f32 * POSTER_RATIO
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posters_round_trip_and_reject_odd_values() {
        let poster = PosterTile {
            width: 73,
            height: 110,
            radius: 10,
            named: true,
            glyph: TileGlyph::Text("星".to_string()),
        };
        assert_eq!(PosterTile::parse(&poster.encode()), Some(poster));
        for bad in [
            "poster:0x110:10:1:txt:A",
            "poster:73x9999:10:1:txt:A",
            "poster:73:10:1:txt:A",
            "poster:73x110:10:2:txt:A",
            "poster:73x110:10:1:sym:Bad-Name",
            "poster:73x110:10:1:txt:",
            "tile:44:~:txt:A",
        ] {
            assert_eq!(PosterTile::parse(bad), None, "{bad}");
        }
        assert!(PosterTile::is_poster_image(300, 450));
        assert!(!PosterTile::is_poster_image(96, 96));
    }
}
