//! 小工具卡片色調自訂模型（色盤預設、HSL 色相與著色強度、卡片不透明度）。
//!
//! 本模組為純資料與色彩數學，不依賴任何 Win32 API，可於宿主、渲染層與 WASM 目標共用。

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

use crate::ColorRgba;

/// 預設色相角（Apple System Blue 211°）。
pub(crate) const DEFAULT_TINT_HUE_DEG: u16 = 211;
/// 預設飽和度百分比。
pub const DEFAULT_TINT_SATURATION_PCT: u8 = 84;
/// 啟用自訂色調時的預設著色強度百分比。
pub(crate) const DEFAULT_TINT_STRENGTH_PCT: u8 = 42;
/// 預設卡片不透明度百分比（100% = 完全沿用主題預設值）。
pub const DEFAULT_CARD_OPACITY_PCT: u8 = 100;
/// 卡片不透明度下限百分比（18% = 動態全玻璃 Liquid Glass 極致通透檔位）。
pub const MIN_CARD_OPACITY_PCT: u8 = 18;
/// 進入「動態全玻璃（Liquid Glass）」增強折射與文字微陰影保護的不透明度閾值百分比。
pub const LIQUID_GLASS_THRESHOLD_PCT: u8 = 52;
/// 石墨灰（中性無彩度）的最大飽和度百分比閾值（色盤、調色盤與滑桿統一使用此常數）。
pub const GRAPHITE_MAX_SATURATION_PCT: u8 = 6;

const fn default_hue_deg() -> u16 {
    DEFAULT_TINT_HUE_DEG
}

const fn default_saturation_pct() -> u8 {
    DEFAULT_TINT_SATURATION_PCT
}

const fn default_strength_pct() -> u8 {
    DEFAULT_TINT_STRENGTH_PCT
}

const fn default_opacity_pct() -> u8 {
    DEFAULT_CARD_OPACITY_PCT
}

/// Apple 風格精選色盤項目。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TintSwatch {
    /// 顯示名稱（供介面與螢幕閱讀器朗讀）
    pub name: &'static str,
    /// `None` 表示「原色／自動（關閉自訂色調）」；`Some((hue_deg, saturation_pct))` 為預設色調
    pub hs: Option<(u16, u8)>,
    /// 是否為純白／霧白（Frost White）無彩色高明度玻璃色票
    pub frost_white: bool,
    /// 色盤圓點顯示的參考色（sRGB 0..=255）
    pub preview_rgb: (u8, u8, u8),
}

/// 精選色盤（12 顆，對齊 Apple System Settings Accent / Liquid Glass 調色語言，含「純白」霧白玻璃）。
pub const TINT_SWATCHES: [TintSwatch; 12] = [
    TintSwatch {
        name: "原色",
        hs: None,
        frost_white: false,
        preview_rgb: (142, 142, 147),
    },
    TintSwatch {
        name: "純白",
        hs: Some((210, 0)),
        frost_white: true,
        preview_rgb: (248, 250, 255),
    },
    TintSwatch {
        name: "海藍",
        hs: Some((211, 95)),
        frost_white: false,
        preview_rgb: (10, 132, 255),
    },
    TintSwatch {
        name: "靛藍",
        hs: Some((241, 74)),
        frost_white: false,
        preview_rgb: (94, 92, 230),
    },
    TintSwatch {
        name: "紫羅蘭",
        hs: Some((280, 72)),
        frost_white: false,
        preview_rgb: (191, 90, 242),
    },
    TintSwatch {
        name: "莓紅",
        hs: Some((349, 92)),
        frost_white: false,
        preview_rgb: (255, 55, 95),
    },
    TintSwatch {
        name: "珊瑚紅",
        hs: Some((4, 92)),
        frost_white: false,
        preview_rgb: (255, 69, 58),
    },
    TintSwatch {
        name: "琥珀橙",
        hs: Some((34, 96)),
        frost_white: false,
        preview_rgb: (255, 159, 10),
    },
    TintSwatch {
        name: "暖陽黃",
        hs: Some((48, 96)),
        frost_white: false,
        preview_rgb: (255, 214, 10),
    },
    TintSwatch {
        name: "翠綠",
        hs: Some((135, 68)),
        frost_white: false,
        preview_rgb: (48, 209, 88),
    },
    TintSwatch {
        name: "湖水青",
        hs: Some((192, 74)),
        frost_white: false,
        preview_rgb: (64, 200, 224),
    },
    TintSwatch {
        name: "石墨灰",
        hs: Some((210, 0)),
        frost_white: false,
        preview_rgb: (142, 142, 147),
    },
];

/// 卡片材質風格（皆為素雅霧面，沒有任何鏡面高光選項）。
///
/// 設定檔若出現較新版本才有的風格名稱，讀取時退回 [`Self::SatinGlass`]，不會使整份版面檔失效。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialStyle {
    /// 近乎不透明的霧面實色
    MatteSolid,
    /// 較通透的淡彩玻璃
    TranslucentTint,
    /// 無投影，僅以髮絲邊框勾勒輪廓
    MinimalHairline,
    /// 絲緞霧面玻璃（預設）
    #[default]
    #[serde(other)]
    SatinGlass,
}

impl MaterialStyle {
    /// 依設定介面展示順序排列的全部風格。
    pub const ALL: [Self; 4] = [
        Self::SatinGlass,
        Self::MatteSolid,
        Self::TranslucentTint,
        Self::MinimalHairline,
    ];

    /// 顯示名稱。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::SatinGlass => "絲緞",
            Self::MatteSolid => "霧面",
            Self::TranslucentTint => "淡彩",
            Self::MinimalHairline => "極簡",
        }
    }

    /// 於 [`Self::ALL`] 中的索引。
    #[must_use]
    pub const fn index(self) -> u8 {
        match self {
            Self::SatinGlass => 0,
            Self::MatteSolid => 1,
            Self::TranslucentTint => 2,
            Self::MinimalHairline => 3,
        }
    }
}

/// 卡片邊框強度（未知名稱讀取時退回 [`Self::Standard`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BorderStrength {
    /// 不畫邊框
    None,
    /// 極細淡邊
    Hairline,
    /// 標準髮絲邊框（預設）
    #[default]
    #[serde(other)]
    Standard,
}

impl BorderStrength {
    /// 依強度由弱至強排列。
    pub const ALL: [Self; 3] = [Self::None, Self::Hairline, Self::Standard];

    /// 顯示名稱。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "無",
            Self::Hairline => "極細",
            Self::Standard => "標準",
        }
    }

    /// 於 [`Self::ALL`] 中的索引。
    #[must_use]
    pub const fn index(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Hairline => 1,
            Self::Standard => 2,
        }
    }

    /// 邊框不透明度倍率。
    #[must_use]
    pub const fn alpha_factor(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Hairline => 0.55,
            Self::Standard => 1.0,
        }
    }
}

/// 小工具卡片色調自訂設定（整數化量化欄位：支援 `Eq`/`Hash`、零浮點誤差、向下相容 `layout.json`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WidgetToneConfig {
    /// 是否啟用自訂著色色調（`false` = 維持主題原色／桌布取色）
    #[serde(default)]
    pub enabled: bool,
    /// 色相角（0..=360 度）
    #[serde(default = "default_hue_deg")]
    pub hue_deg: u16,
    /// 飽和度百分比（0..=100；石墨灰與純白為 0）
    #[serde(default = "default_saturation_pct")]
    pub saturation_pct: u8,
    /// 著色強度百分比（0..=100）
    #[serde(default = "default_strength_pct")]
    pub strength_pct: u8,
    /// 卡片玻璃不透明度百分比（18..=100；100 = 沿用主題預設不透明度，<= 52 進入動態全玻璃區間）
    #[serde(default = "default_opacity_pct")]
    pub opacity_pct: u8,
    /// 是否為「純白／霧白（Frost White）」高明度無彩玻璃著色（向下相容，舊設定檔預設 `false`）
    #[serde(default)]
    pub frost_white: bool,
    /// 卡片材質風格（舊設定檔預設絲緞玻璃）
    #[serde(default)]
    pub material: MaterialStyle,
    /// 卡片邊框強度（舊設定檔預設標準）
    #[serde(default)]
    pub border: BorderStrength,
    /// 強調色色相覆寫（1..=360 度；`None` = 跟隨主題與著色色調）
    #[serde(default)]
    pub accent_hue_deg: Option<u16>,
}

impl Default for WidgetToneConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            hue_deg: DEFAULT_TINT_HUE_DEG,
            saturation_pct: DEFAULT_TINT_SATURATION_PCT,
            strength_pct: DEFAULT_TINT_STRENGTH_PCT,
            opacity_pct: DEFAULT_CARD_OPACITY_PCT,
            frost_white: false,
            material: MaterialStyle::SatinGlass,
            border: BorderStrength::Standard,
            accent_hue_deg: None,
        }
    }
}

impl WidgetToneConfig {
    /// 將所有欄位收斂至合法範圍（從外部設定檔讀入或調整滑桿時使用）。
    #[must_use]
    pub const fn sanitized(self) -> Self {
        let hue = if self.hue_deg > 360 {
            self.hue_deg % 360
        } else {
            self.hue_deg
        };
        let sat = if self.saturation_pct > 100 {
            100
        } else {
            self.saturation_pct
        };
        let strength = if self.strength_pct > 100 {
            100
        } else {
            self.strength_pct
        };
        let opacity = if self.opacity_pct < MIN_CARD_OPACITY_PCT {
            MIN_CARD_OPACITY_PCT
        } else if self.opacity_pct > 100 {
            100
        } else {
            self.opacity_pct
        };
        // 0° 與 360° 同色：一律存成 360，讓介面能以 0 表示「跟隨」
        let accent_hue_deg = match self.accent_hue_deg {
            Some(h) if h % 360 == 0 => Some(360),
            Some(h) => Some(h % 360),
            None => None,
        };
        Self {
            enabled: self.enabled,
            hue_deg: hue,
            saturation_pct: sat,
            strength_pct: strength,
            opacity_pct: opacity,
            frost_white: self.frost_white,
            material: self.material,
            border: self.border,
            accent_hue_deg,
        }
    }

    /// 是否完全等同未自訂的預設外觀（著色關閉或強度為 0、不透明度為 100%，且材質、邊框與強調色皆為預設）。
    #[must_use]
    pub const fn is_neutral(self) -> bool {
        let s = self.sanitized();
        (!s.enabled || s.strength_pct == 0)
            && s.opacity_pct == DEFAULT_CARD_OPACITY_PCT
            && matches!(s.material, MaterialStyle::SatinGlass)
            && matches!(s.border, BorderStrength::Standard)
            && s.accent_hue_deg.is_none()
    }

    /// 是否處於「動態全玻璃（Liquid Glass）」高通透不透明度區間。
    #[must_use]
    pub const fn is_liquid_glass(self) -> bool {
        self.sanitized().opacity_pct <= LIQUID_GLASS_THRESHOLD_PCT
    }

    /// 套用精選色盤項目：每次操作只改動色相、飽和度與著色開關，完整保留使用者的著色強度與不透明度。
    ///
    /// 選「原色」時僅關閉著色（`enabled = false`），不歸零 `strength_pct`，再次選回任何色票時
    /// 直接沿用使用者原本設定的著色強度與玻璃不透明度。
    #[must_use]
    pub const fn with_swatch(self, swatch_index: usize) -> Self {
        if swatch_index >= TINT_SWATCHES.len() {
            return self.sanitized();
        }
        let s = self.sanitized();
        let sw = TINT_SWATCHES[swatch_index];
        match sw.hs {
            None => Self {
                enabled: false,
                ..s
            },
            Some((hue_deg, saturation_pct)) => Self {
                enabled: true,
                hue_deg,
                saturation_pct,
                frost_white: sw.frost_white,
                ..s
            },
        }
    }

    /// 是否為「純白／霧白（Frost White）」高明度無彩玻璃色調。
    #[must_use]
    pub const fn is_frost_white(self) -> bool {
        let s = self.sanitized();
        s.enabled && s.frost_white
    }

    /// 是否為石墨灰（非純白且低於中性無彩度閾值）。
    #[must_use]
    pub const fn is_graphite(self) -> bool {
        let s = self.sanitized();
        !s.frost_white && s.saturation_pct <= GRAPHITE_MAX_SATURATION_PCT
    }

    /// 回傳目前色調最接近的精選色盤索引（用於色盤選中圓環高亮）。
    #[must_use]
    pub fn matched_swatch(self) -> Option<usize> {
        let s = self.sanitized();
        if !s.enabled {
            return Some(0);
        }
        if s.is_frost_white() {
            return TINT_SWATCHES.iter().position(|sw| sw.frost_white);
        }
        if s.is_graphite() {
            return Some(TINT_SWATCHES.len() - 1);
        }
        let mut best: Option<(usize, u16)> = None;
        for (idx, sw) in TINT_SWATCHES.iter().enumerate().skip(1) {
            if sw.frost_white {
                continue;
            }
            let Some((h, sat)) = sw.hs else {
                continue;
            };
            if sat == 0 {
                continue;
            }
            let diff = hue_distance(s.hue_deg, h);
            if diff <= 12 && best.is_none_or(|(_, d)| diff < d) {
                best = Some((idx, diff));
            }
        }
        best.map(|(i, _)| i)
    }

    /// 以目前色相與飽和度計算出鮮明代表色（用於色相滑桿拇指、著色強度軌道與預覽點）。
    #[must_use]
    pub fn representative_color(self) -> ColorRgba {
        let s = self.sanitized();
        if s.is_frost_white() {
            return ColorRgba::new(0.95, 0.96, 0.99, 1.0);
        }
        let sat = f32::from(s.saturation_pct) / 100.0;
        hsl_to_rgba(f32::from(s.hue_deg), sat, 0.54, 1.0)
    }

    /// 著色強度（0.0..=1.0；未啟用時為 0.0）。
    #[must_use]
    pub fn effective_strength(self) -> f32 {
        let s = self.sanitized();
        if s.enabled {
            f32::from(s.strength_pct) / 100.0
        } else {
            0.0
        }
    }

    /// 卡片不透明度倍率（0.18..=1.0）。
    #[must_use]
    pub fn opacity_factor(self) -> f32 {
        f32::from(self.sanitized().opacity_pct) / 100.0
    }

    /// 供縮圖快取鍵使用的固定摘要位元（確保色調改變時縮圖自動刷新，且 `0°` 與 `360°` 正規化為同一快取鍵）。
    #[must_use]
    pub const fn cache_bits(self) -> [u8; 11] {
        let s = self.sanitized();
        let hue = (s.hue_deg % 360).to_le_bytes();
        // 0 = 未覆寫；`sanitized` 保證覆寫值落在 1..=360
        let accent = match s.accent_hue_deg {
            Some(h) => h.to_le_bytes(),
            None => [0, 0],
        };
        [
            if s.enabled { 1 } else { 0 },
            hue[0],
            hue[1],
            s.saturation_pct,
            s.strength_pct,
            s.opacity_pct,
            if s.enabled && s.frost_white { 1 } else { 0 },
            s.material.index(),
            s.border.index(),
            accent[0],
            accent[1],
        ]
    }
}

/// 計算色環上兩個色相角的最短距離（0..=180）。
#[must_use]
pub const fn hue_distance(a: u16, b: u16) -> u16 {
    let a = a % 360;
    let b = b % 360;
    let d = a.abs_diff(b);
    if d > 180 { 360 - d } else { d }
}

/// HSL（色相 `0..=360`、飽和度 `0..=1`、明度 `0..=1`）轉換至線性範圍 `0..=1` 的 [`ColorRgba`]。
#[must_use]
pub fn hsl_to_rgba(hue_deg: f32, saturation: f32, lightness: f32, alpha: f32) -> ColorRgba {
    let hue = hue_deg.rem_euclid(360.0);
    let sat = saturation.clamp(0.0, 1.0);
    let light = lightness.clamp(0.0, 1.0);
    let alpha = alpha.clamp(0.0, 1.0);

    let chroma = (1.0 - (2.0 * light - 1.0).abs()) * sat;
    let secondary = chroma * (1.0 - ((hue / 60.0).rem_euclid(2.0) - 1.0).abs());
    let match_val = light - chroma * 0.5;

    let (r1, g1, b1) = if hue < 60.0 {
        (chroma, secondary, 0.0)
    } else if hue < 120.0 {
        (secondary, chroma, 0.0)
    } else if hue < 180.0 {
        (0.0, chroma, secondary)
    } else if hue < 240.0 {
        (0.0, secondary, chroma)
    } else if hue < 300.0 {
        (secondary, 0.0, chroma)
    } else {
        (chroma, 0.0, secondary)
    };

    ColorRgba::new(
        (r1 + match_val).clamp(0.0, 1.0),
        (g1 + match_val).clamp(0.0, 1.0),
        (b1 + match_val).clamp(0.0, 1.0),
        alpha,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_tone_is_neutral_and_matches_original_swatch() {
        let tone = WidgetToneConfig::default();
        assert!(tone.is_neutral());
        assert_eq!(tone.matched_swatch(), Some(0));
        assert!(tone.effective_strength().abs() < f32::EPSILON);
        assert!((tone.opacity_factor() - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn swatch_selection_and_sanitization_work() {
        let frost = WidgetToneConfig::default().with_swatch(1);
        assert!(frost.enabled);
        assert!(frost.is_frost_white());
        assert!(!frost.is_graphite());
        assert_eq!(frost.matched_swatch(), Some(1));

        let blue = WidgetToneConfig::default().with_swatch(2);
        assert!(blue.enabled);
        assert!(!blue.is_neutral());
        assert!(!blue.is_frost_white());
        assert_eq!(blue.matched_swatch(), Some(2));

        let graphite = WidgetToneConfig::default().with_swatch(TINT_SWATCHES.len() - 1);
        assert!(graphite.enabled);
        assert!(graphite.is_graphite());
        assert!(!graphite.is_frost_white());
        assert_eq!(graphite.saturation_pct, 0);
        assert_eq!(graphite.matched_swatch(), Some(TINT_SWATCHES.len() - 1));
        assert_ne!(frost.cache_bits(), graphite.cache_bits());

        // 切回原色只關閉著色、保留使用者原本的著色強度與不透明度，再選其他色票不重設數值
        let strong = WidgetToneConfig {
            enabled: true,
            hue_deg: 280,
            saturation_pct: 80,
            strength_pct: 90,
            opacity_pct: 75,
            frost_white: false,
            ..WidgetToneConfig::default()
        };
        let back_original = strong.with_swatch(0);
        assert!(!back_original.enabled);
        assert_eq!(back_original.strength_pct, 90);
        assert_eq!(back_original.opacity_pct, 75);
        assert!(back_original.effective_strength().abs() < f32::EPSILON);
        assert_eq!(back_original.matched_swatch(), Some(0));
        let re_enabled = back_original.with_swatch(2);
        assert!(re_enabled.enabled);
        assert_eq!(re_enabled.strength_pct, 90);
        assert_eq!(re_enabled.opacity_pct, 75);

        // 任意色票來回切換（含原色、純白、石墨灰、各彩色）都不得改動透明度與著色強度
        for strength in [0_u8, 15, 42, 78, 100] {
            for opacity in [MIN_CARD_OPACITY_PCT, 40, 72, 100] {
                let mut cur = WidgetToneConfig {
                    enabled: true,
                    hue_deg: 211,
                    saturation_pct: 95,
                    strength_pct: strength,
                    opacity_pct: opacity,
                    frost_white: false,
                    ..WidgetToneConfig::default()
                };
                for from in 0..TINT_SWATCHES.len() {
                    cur = cur.with_swatch(from);
                    assert_eq!(cur.strength_pct, strength);
                    assert_eq!(cur.opacity_pct, opacity);
                    assert_eq!(cur.matched_swatch(), Some(from));
                    for to in 0..TINT_SWATCHES.len() {
                        let next = cur.with_swatch(to);
                        assert_eq!(next.strength_pct, strength);
                        assert_eq!(next.opacity_pct, opacity);
                        assert_eq!(next.matched_swatch(), Some(to));
                    }
                }
            }
        }

        // 純白 → 原色 → 重新啟用著色（例如拖曳強度滑桿）：保留純白標記，絕不誤變石墨灰（P1-3）
        let frost_then_orig = WidgetToneConfig::default().with_swatch(1).with_swatch(0);
        assert!(!frost_then_orig.enabled);
        assert!(frost_then_orig.frost_white);
        assert!(!frost_then_orig.is_graphite());
        let frost_restored = WidgetToneConfig {
            enabled: true,
            ..frost_then_orig
        };
        assert!(frost_restored.is_frost_white());
        assert!(!frost_restored.is_graphite());
        assert_eq!(frost_restored.matched_swatch(), Some(1));

        // 0° 與 360° 視覺等同，快取摘要應完全一致
        let red0 = WidgetToneConfig {
            enabled: true,
            hue_deg: 0,
            ..WidgetToneConfig::default()
        };
        let red360 = WidgetToneConfig {
            hue_deg: 360,
            ..red0
        };
        assert_eq!(red0.cache_bits(), red360.cache_bits());

        let dirty = WidgetToneConfig {
            enabled: true,
            hue_deg: 725,
            saturation_pct: 200,
            strength_pct: 150,
            opacity_pct: 10,
            frost_white: false,
            ..WidgetToneConfig::default()
        }
        .sanitized();
        assert_eq!(dirty.hue_deg, 5);
        assert_eq!(dirty.saturation_pct, 100);
        assert_eq!(dirty.strength_pct, 100);
        assert_eq!(dirty.opacity_pct, MIN_CARD_OPACITY_PCT);
        assert!(dirty.is_liquid_glass());
    }

    #[test]
    fn hsl_primaries_match_expected_rgb() {
        let red = hsl_to_rgba(0.0, 1.0, 0.5, 1.0);
        assert!((red.r - 1.0).abs() < 1e-4 && red.g < 1e-4 && red.b < 1e-4);
        let green = hsl_to_rgba(120.0, 1.0, 0.5, 1.0);
        assert!(green.r < 1e-4 && (green.g - 1.0).abs() < 1e-4 && green.b < 1e-4);
        let blue = hsl_to_rgba(240.0, 1.0, 0.5, 1.0);
        assert!(blue.r < 1e-4 && blue.g < 1e-4 && (blue.b - 1.0).abs() < 1e-4);
        let gray = hsl_to_rgba(211.0, 0.0, 0.5, 1.0);
        assert!((gray.r - 0.5).abs() < 1e-4 && (gray.g - 0.5).abs() < 1e-4);
    }

    #[test]
    fn json_roundtrip_and_missing_fields_default_cleanly() {
        let from_empty: WidgetToneConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(from_empty, WidgetToneConfig::default());
        let custom = WidgetToneConfig::default().with_swatch(3);
        let raw = serde_json::to_string(&custom).unwrap();
        let back: WidgetToneConfig = serde_json::from_str(&raw).unwrap();
        assert_eq!(back, custom);
    }

    #[test]
    fn legacy_config_keeps_default_material_border_and_accent() {
        // v0.10.0 寫出的欄位集合：新欄位缺席時必須等同預設材質
        let raw = r#"{"enabled":true,"hue_deg":280,"saturation_pct":72,"strength_pct":64,"opacity_pct":88,"frost_white":false}"#;
        let tone: WidgetToneConfig = serde_json::from_str(raw).unwrap();
        assert_eq!(
            (tone.hue_deg, tone.strength_pct, tone.opacity_pct),
            (280, 64, 88)
        );
        assert_eq!(tone.material, MaterialStyle::SatinGlass);
        assert_eq!(tone.border, BorderStrength::Standard);
        assert_eq!(tone.accent_hue_deg, None);
        let off: WidgetToneConfig = serde_json::from_str(r#"{"enabled":false}"#).unwrap();
        assert!(off.is_neutral());
    }

    #[test]
    fn unknown_style_names_fall_back_instead_of_failing() {
        let tone: WidgetToneConfig =
            serde_json::from_str(r#"{"material":"future_style","border":"future_border"}"#)
                .unwrap();
        assert_eq!(tone, WidgetToneConfig::default());
    }

    #[test]
    fn material_border_and_accent_roundtrip_and_change_the_cache_key() {
        let base = WidgetToneConfig::default();
        let mut keys = vec![base.cache_bits()];
        for tone in [
            WidgetToneConfig {
                material: MaterialStyle::MatteSolid,
                ..base
            },
            WidgetToneConfig {
                border: BorderStrength::None,
                ..base
            },
            WidgetToneConfig {
                accent_hue_deg: Some(135),
                ..base
            },
            WidgetToneConfig {
                accent_hue_deg: Some(0),
                ..base
            },
        ] {
            assert!(!tone.is_neutral());
            assert!(!keys.contains(&tone.cache_bits()));
            keys.push(tone.cache_bits());
            // 換色票不得動到材質、邊框與強調色
            let swapped = tone.with_swatch(3);
            assert_eq!(swapped.material, tone.material);
            assert_eq!(swapped.border, tone.border);
            assert_eq!(swapped.accent_hue_deg, tone.sanitized().accent_hue_deg);
            let raw = serde_json::to_string(&tone).unwrap();
            assert_eq!(
                serde_json::from_str::<WidgetToneConfig>(&raw).unwrap(),
                tone
            );
        }
        for (i, m) in MaterialStyle::ALL.into_iter().enumerate() {
            assert_eq!(usize::from(m.index()), i);
        }
        for (i, b) in BorderStrength::ALL.into_iter().enumerate() {
            assert_eq!(usize::from(b.index()), i);
        }
        let wrapped = WidgetToneConfig {
            accent_hue_deg: Some(725),
            ..base
        };
        assert_eq!(wrapped.sanitized().accent_hue_deg, Some(5));
    }
}
