//! 按鈕的「圖示磚」外觀（啟動器、捷徑一類的 App 圖示網格）。
//!
//! `Button.icon` 以 `tile:` 開頭時，宿主把整顆按鈕畫成一個圖示磚：上方是邊長 `side` DIP 的
//! 圓角方形底（平面色調、霜玻璃或淡色）與字符，下方一行置中、省略號截斷的按鈕文字；
//! 按壓時圖示等比縮小並變暗，懸停時整格淡淡亮起。版面高度固定為 [`tile_height_dip`]，
//! 寬度填滿所在的格線欄位，因此同一個網格內每一格的位置都一致。
//!
//! 編碼：`tile:<side>:<RRGGBB、~ 或 ->:<sym|txt>:<內容>`
//! - `RRGGBB` 為色調（平面色塊與白色字符）
//! - `~` 為中性霜玻璃底與主要文字色字符（沒有真實圖示的項目）
//! - `-` 為淡色底與次要色字符（「新增」之類的次要動作）
//! - `sym:<名稱>` 為宿主內建向量圖示（例如 `folder`、`envelope`、`plus`）
//! - `txt:<文字>` 為 1–2 個字的字母圖示（例如 `G`、`工`）

#![forbid(unsafe_code)]

/// 圖示磚編碼的前綴。
pub const TILE_ICON_PREFIX: &str = "tile:";
/// 圖示邊長下限 (DIP)。
pub const MIN_TILE_SIDE_DIP: u8 = 20;
/// 圖示邊長上限 (DIP)。
pub const MAX_TILE_SIDE_DIP: u8 = 72;
/// 圖示與文字之間的距離 (DIP)。
pub const TILE_LABEL_GAP_DIP: f32 = 3.0;
/// 文字行高 (DIP)。
pub const TILE_LABEL_LINE_DIP: f32 = 15.0;
/// 文字字級 (DIP)：輔助標註的下限（版面稽核看不到按鈕文字，由常數保證）。
pub const TILE_LABEL_SIZE_DIP: f32 = crate::design::FONT_CAPTION_MIN_DIP;
/// 圖示上方的留白 (DIP)，懸停底色由此開始。
pub const TILE_TOP_INSET_DIP: f32 = 2.0;
/// 字母圖示最多幾個字元。
const MAX_TEXT_GLYPH_CHARS: usize = 2;

/// 圖示磚的底。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileFill {
    /// 色調 `0xRRGGBB` 的平面色塊（白色字符）
    Tint(u32),
    /// 中性霜玻璃（主要文字色字符）
    Glass,
    /// 淡色底（次要色字符）：「新增」之類的次要動作
    Plain,
}

/// 圖示磚中央的字符。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TileGlyph {
    /// 宿主內建向量圖示名稱
    Symbol(String),
    /// 1–2 個字的字母圖示
    Text(String),
}

/// 一個圖示磚的外觀。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileIcon {
    /// 圖示邊長 (DIP)，介於 [`MIN_TILE_SIDE_DIP`] 與 [`MAX_TILE_SIDE_DIP`]
    pub side_dip: u8,
    /// 圖示的底
    pub fill: TileFill,
    /// 中央字符
    pub glyph: TileGlyph,
}

impl TileIcon {
    /// 編碼為 `Button.icon` 字串（邊長自動限制在合法範圍內）。
    #[must_use]
    pub fn encode(&self) -> String {
        let side = self.side_dip.clamp(MIN_TILE_SIDE_DIP, MAX_TILE_SIDE_DIP);
        let fill = match self.fill {
            TileFill::Tint(rgb) => format!("{:06X}", rgb & 0x00FF_FFFF),
            TileFill::Glass => "~".to_string(),
            TileFill::Plain => "-".to_string(),
        };
        let glyph = match &self.glyph {
            TileGlyph::Symbol(name) => format!("sym:{name}"),
            TileGlyph::Text(text) => format!(
                "txt:{}",
                text.chars().take(MAX_TEXT_GLYPH_CHARS).collect::<String>()
            ),
        };
        format!("{TILE_ICON_PREFIX}{side}:{fill}:{glyph}")
    }

    /// 解析 `Button.icon` 字串；不是圖示磚或格式不符時回傳 `None`。
    #[must_use]
    pub fn parse(icon: &str) -> Option<Self> {
        let rest = icon.strip_prefix(TILE_ICON_PREFIX)?;
        let mut parts = rest.splitn(4, ':');
        let side = parts.next()?.parse::<u8>().ok()?;
        if !(MIN_TILE_SIDE_DIP..=MAX_TILE_SIDE_DIP).contains(&side) {
            return None;
        }
        let fill = match parts.next()? {
            "-" => TileFill::Plain,
            "~" => TileFill::Glass,
            hex if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
                TileFill::Tint(u32::from_str_radix(hex, 16).ok()?)
            }
            _ => return None,
        };
        let glyph = match (parts.next()?, parts.next()?) {
            ("sym", name)
                if !name.is_empty()
                    && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') =>
            {
                TileGlyph::Symbol(name.to_string())
            }
            ("txt", text) if !text.is_empty() => {
                TileGlyph::Text(text.chars().take(MAX_TEXT_GLYPH_CHARS).collect())
            }
            _ => return None,
        };
        Some(Self {
            side_dip: side,
            fill,
            glyph,
        })
    }

    /// 這個圖示磚佔用的版面高度 (DIP)。
    #[must_use]
    pub fn height_dip(&self) -> f32 {
        tile_height_dip(f32::from(self.side_dip))
    }

    /// 同 [`Self::height_dip`]；沒有名稱的圖示磚不留文字那一行。
    #[must_use]
    pub fn height_with(&self, label: &str) -> f32 {
        if label.is_empty() {
            TILE_TOP_INSET_DIP * 2.0 + f32::from(self.side_dip)
        } else {
            self.height_dip()
        }
    }
}

/// 邊長 `side` 的圖示磚佔用的版面高度：上方留白 + 圖示 + 間距 + 一行文字。
#[must_use]
pub fn tile_height_dip(side: f32) -> f32 {
    TILE_TOP_INSET_DIP + side + TILE_LABEL_GAP_DIP + TILE_LABEL_LINE_DIP
}

/// 在 `cell_height` 高的格子裡放得下的最大圖示邊長（不超過 `max_side`，至少 [`MIN_TILE_SIDE_DIP`]）。
#[must_use]
pub fn side_for_cell_height(cell_height: f32, max_side: f32) -> f32 {
    (cell_height - tile_height_dip(0.0))
        .min(max_side)
        .max(f32::from(MIN_TILE_SIDE_DIP))
        .floor()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_parses_round_trip() {
        let letter = TileIcon {
            side_dip: 40,
            fill: TileFill::Tint(0x000A_84FF),
            glyph: TileGlyph::Text("G".to_string()),
        };
        assert_eq!(letter.encode(), "tile:40:0A84FF:txt:G");
        assert_eq!(TileIcon::parse(&letter.encode()), Some(letter));

        let add = TileIcon {
            side_dip: 50,
            fill: TileFill::Plain,
            glyph: TileGlyph::Symbol("plus".to_string()),
        };
        assert_eq!(add.encode(), "tile:50:-:sym:plus");
        assert_eq!(TileIcon::parse(&add.encode()), Some(add));

        let glass = TileIcon {
            side_dip: 40,
            fill: TileFill::Glass,
            glyph: TileGlyph::Text("Gi".to_string()),
        };
        assert_eq!(glass.encode(), "tile:40:~:txt:Gi");
        assert_eq!(TileIcon::parse(&glass.encode()), Some(glass));

        // 字母圖示最多兩個字；冒號可以出現在文字裡
        let parsed = TileIcon::parse("tile:40:FF9F0A:txt::)x");
        assert_eq!(
            parsed.map(|t| t.glyph),
            Some(TileGlyph::Text(":)".to_string()))
        );
        // 邊長超出範圍時編碼自動限制
        let huge = TileIcon {
            side_dip: 200,
            fill: TileFill::Tint(0x00FF_FFFF),
            glyph: TileGlyph::Text("A".to_string()),
        };
        assert!(huge.encode().starts_with("tile:72:"));
    }

    #[test]
    fn rejects_malformed_icons() {
        for bad in [
            "folder",
            "tile:",
            "tile:40",
            "tile:10:0A84FF:txt:G",
            "tile:99:0A84FF:txt:G",
            "tile:40:0A84F:txt:G",
            "tile:40:GGGGGG:txt:G",
            "tile:40:+0A84F:txt:G",
            "tile:40:~~:txt:G",
            "tile:40:0A84FF:img:G",
            "tile:40:0A84FF:txt:",
            "tile:40:0A84FF:sym:Folder",
            "tile:40:0A84FF:sym:../x",
        ] {
            assert_eq!(TileIcon::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn heights_follow_the_side() {
        assert!((tile_height_dip(40.0) - 60.0).abs() < f32::EPSILON);
        assert!((side_for_cell_height(60.0, 56.0) - 40.0).abs() < f32::EPSILON);
        assert!((side_for_cell_height(200.0, 56.0) - 56.0).abs() < f32::EPSILON);
        assert!((side_for_cell_height(10.0, 56.0) - 20.0).abs() < f32::EPSILON);
    }
}
