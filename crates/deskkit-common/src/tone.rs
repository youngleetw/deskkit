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
/// 玻璃刻度上「毛玻璃」的起點：桌布已完全模糊、卡片底色最淡。更小的值逐漸露出銳利的桌布，`0` 為全透明。
pub const FROSTED_GLASS_PCT: u8 = 20;
/// 預設的玻璃刻度：完全沿用主題的卡片底色。更大的值逐漸變成不透明，`100` 為不透明。
pub const DEFAULT_GLASS_PCT: u8 = 80;
/// 此刻度以下的卡片很通透，次要文字與邊框要加強。
const THIN_GLASS_PCT: u8 = 45;
/// 石墨灰（中性無彩度）的最大飽和度百分比閾值（色盤、調色盤與滑桿統一使用此常數）。
pub const GRAPHITE_MAX_SATURATION_PCT: u8 = 6;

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
///
/// 讀取舊檔時由 [`ToneFile`] 把舊的「不透明度」與「材質」換算成玻璃刻度與陰影。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "ToneFile", into = "SavedTone")]
pub struct WidgetToneConfig {
    /// 是否啟用自訂著色色調（`false` = 維持主題原色／桌布取色）
    pub enabled: bool,
    /// 色相角（0..=360 度）
    pub hue_deg: u16,
    /// 飽和度百分比（0..=100；石墨灰與純白為 0）
    pub saturation_pct: u8,
    /// 著色強度百分比（0..=100）
    pub strength_pct: u8,
    /// 玻璃刻度（0 透明、20 毛玻璃、80 主題預設、100 不透明）
    pub glass_pct: u8,
    /// 是否為「純白／霧白（Frost White）」高明度無彩玻璃著色
    pub frost_white: bool,
    /// 是否畫卡片投影
    pub shadow: bool,
    /// 卡片邊框強度
    pub border: BorderStrength,
    /// 強調色色相覆寫（1..=360 度；`None` = 跟隨主題與著色色調）
    pub accent_hue_deg: Option<u16>,
}

/// 寫進設定檔的欄位。
#[derive(Serialize)]
struct SavedTone {
    enabled: bool,
    hue_deg: u16,
    saturation_pct: u8,
    strength_pct: u8,
    glass_pct: u8,
    /// 給舊版 DeskKit 讀的最接近的不透明度；新版以 `glass_pct` 為準
    opacity_pct: u8,
    frost_white: bool,
    shadow: bool,
    border: BorderStrength,
    accent_hue_deg: Option<u16>,
}

impl From<WidgetToneConfig> for SavedTone {
    fn from(tone: WidgetToneConfig) -> Self {
        Self {
            enabled: tone.enabled,
            hue_deg: tone.hue_deg,
            saturation_pct: tone.saturation_pct,
            strength_pct: tone.strength_pct,
            glass_pct: tone.glass_pct,
            opacity_pct: nearest_opacity(tone.glass_pct),
            frost_white: tone.frost_white,
            shadow: tone.shadow,
            border: tone.border,
            accent_hue_deg: tone.accent_hue_deg,
        }
    }
}

/// 設定檔裡的色調欄位：新舊欄位都接受。缺少或看不懂的欄位用預設值，超出範圍的數字收斂到範圍內；
/// 一個壞掉的欄位不能讓整份版面讀不出來。
#[derive(Deserialize)]
struct ToneFile {
    #[serde(default, deserialize_with = "crate::lenient")]
    enabled: Option<bool>,
    #[serde(default, deserialize_with = "crate::lenient")]
    hue_deg: Option<f64>,
    #[serde(default, deserialize_with = "crate::lenient")]
    saturation_pct: Option<f64>,
    #[serde(default, deserialize_with = "crate::lenient")]
    strength_pct: Option<f64>,
    #[serde(default, deserialize_with = "crate::lenient")]
    glass_pct: Option<f64>,
    #[serde(default, deserialize_with = "crate::lenient")]
    /// 舊欄位（18..=100）
    opacity_pct: Option<f64>,
    #[serde(default, deserialize_with = "crate::lenient")]
    frost_white: Option<bool>,
    #[serde(default, deserialize_with = "crate::lenient")]
    /// 舊欄位
    material: Option<LegacyMaterial>,
    #[serde(default, deserialize_with = "crate::lenient")]
    shadow: Option<bool>,
    #[serde(default, deserialize_with = "crate::lenient")]
    border: Option<BorderStrength>,
    #[serde(default, deserialize_with = "crate::lenient")]
    accent_hue_deg: Option<f64>,
}

/// 設定檔的數字收斂到 `0..=100`。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn percent(value: f64) -> u8 {
    value.round().clamp(0.0, 100.0) as u8
}

/// 設定檔的角度（負數與太大的數字收斂到 `u16` 的範圍，再由 [`WidgetToneConfig::sanitized`] 取一圈內）。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn degrees(value: f64) -> u16 {
    value.round().clamp(0.0, f64::from(u16::MAX)) as u16
}

/// 已移除的「材質」。
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LegacyMaterial {
    MatteSolid,
    TranslucentTint,
    MinimalHairline,
    #[serde(other)]
    Satin,
}

impl From<ToneFile> for WidgetToneConfig {
    fn from(file: ToneFile) -> Self {
        let material = file.material.unwrap_or(LegacyMaterial::Satin);
        let glass_pct = file.glass_pct.map_or_else(
            // 沒有任何舊欄位時就是預設外觀
            || legacy_glass_pct(file.opacity_pct.map_or(100, percent), material),
            percent,
        );
        let base = Self::default();
        Self {
            enabled: file.enabled.unwrap_or(base.enabled),
            hue_deg: file.hue_deg.map_or(base.hue_deg, degrees),
            saturation_pct: file.saturation_pct.map_or(base.saturation_pct, percent),
            strength_pct: file.strength_pct.map_or(base.strength_pct, percent),
            glass_pct,
            frost_white: file.frost_white.unwrap_or(base.frost_white),
            shadow: file
                .shadow
                .unwrap_or(material != LegacyMaterial::MinimalHairline),
            border: file.border.unwrap_or_default(),
            accent_hue_deg: file.accent_hue_deg.map(degrees),
        }
        .sanitized()
    }
}

/// 玻璃刻度換回最接近的舊不透明度（[`glass_from_opacity`] 的反函數）；比毛玻璃更透明的取最低，
/// 比主題預設更不透明的取最高。
#[must_use]
const fn nearest_opacity(glass_pct: u8) -> u8 {
    let above = glass_pct.saturating_sub(FROSTED_GLASS_PCT) as u16;
    let above = if above > 60 { 60 } else { above };
    #[allow(clippy::cast_possible_truncation)]
    let step = ((above * 82 + 30) / 60) as u8;
    18 + step
}

/// 舊的不透明度（18..=100）在新刻度上的位置；外觀相同。
#[must_use]
pub const fn glass_from_opacity(opacity_pct: u8) -> u8 {
    let above = if opacity_pct > 100 {
        82
    } else {
        opacity_pct.saturating_sub(18) as u16
    };
    #[allow(clippy::cast_possible_truncation)]
    let step = ((above * 60 + 41) / 82) as u8;
    FROSTED_GLASS_PCT + step
}

/// 舊的不透明度與材質換算成玻璃刻度：以深色主題的卡片底色為準，找出底色一樣濃的位置。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn legacy_glass_pct(opacity_pct: u8, material: LegacyMaterial) -> u8 {
    /// 深色主題：最淡與預設的底色不透明度
    const LOW: f32 = 0.13;
    const BASE: f32 = 0.52;
    let full = match material {
        LegacyMaterial::Satin | LegacyMaterial::MinimalHairline => {
            return glass_from_opacity(opacity_pct);
        }
        LegacyMaterial::MatteSolid if opacity_pct >= 100 => return 100,
        LegacyMaterial::MatteSolid => 0.97,
        LegacyMaterial::TranslucentTint => BASE * 0.76,
    };
    let norm = (f32::from(opacity_pct.clamp(18, 100)) - 18.0) / 82.0;
    let alpha = LOW + (full - LOW) * norm;
    let pct = if alpha <= BASE {
        20.0 + 60.0 * (alpha - LOW) / (BASE - LOW)
    } else {
        80.0 + 20.0 * (alpha - BASE) / (1.0 - BASE)
    };
    pct.round().clamp(20.0, 100.0) as u8
}

impl Default for WidgetToneConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            hue_deg: DEFAULT_TINT_HUE_DEG,
            saturation_pct: DEFAULT_TINT_SATURATION_PCT,
            strength_pct: DEFAULT_TINT_STRENGTH_PCT,
            glass_pct: DEFAULT_GLASS_PCT,
            frost_white: false,
            shadow: true,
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
        let glass = if self.glass_pct > 100 {
            100
        } else {
            self.glass_pct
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
            glass_pct: glass,
            frost_white: self.frost_white,
            shadow: self.shadow,
            border: self.border,
            accent_hue_deg,
        }
    }

    /// 是否完全等同未自訂的預設外觀（著色關閉或強度為 0、玻璃為預設刻度，且陰影、邊框與強調色皆為預設）。
    #[must_use]
    pub const fn is_neutral(self) -> bool {
        let s = self.sanitized();
        (!s.enabled || s.strength_pct == 0)
            && s.glass_pct == DEFAULT_GLASS_PCT
            && s.shadow
            && matches!(s.border, BorderStrength::Standard)
            && s.accent_hue_deg.is_none()
    }

    /// 透明的程度：`1.0` 為完全透出銳利的桌布，`0.0` 為整片毛玻璃（或更不透明）。
    #[must_use]
    pub fn clear_factor(self) -> f32 {
        (1.0 - f32::from(self.glass_pct) / f32::from(FROSTED_GLASS_PCT)).clamp(0.0, 1.0)
    }

    /// 毛玻璃區間的底色濃度：`0.0` 最淡、`1.0` 為主題預設。
    #[must_use]
    pub fn frost_factor(self) -> f32 {
        let span = f32::from(DEFAULT_GLASS_PCT - FROSTED_GLASS_PCT);
        (f32::from(self.glass_pct.saturating_sub(FROSTED_GLASS_PCT)) / span).clamp(0.0, 1.0)
    }

    /// 超過主題預設之後變成不透明的程度：`1.0` 為完全不透明。
    #[must_use]
    pub fn solid_factor(self) -> f32 {
        let span = f32::from(100 - DEFAULT_GLASS_PCT);
        (f32::from(self.glass_pct.saturating_sub(DEFAULT_GLASS_PCT)) / span).clamp(0.0, 1.0)
    }

    /// 很通透時邊框與次要文字要加強的程度（`0.0..=1.0`）。
    #[must_use]
    pub fn thin_factor(self) -> f32 {
        let span = f32::from(THIN_GLASS_PCT - FROSTED_GLASS_PCT);
        (f32::from(THIN_GLASS_PCT.saturating_sub(self.glass_pct)) / span).clamp(0.0, 1.0)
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
            s.glass_pct,
            if s.enabled && s.frost_white { 1 } else { 0 },
            if s.shadow { 1 } else { 0 },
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
        assert!((tone.frost_factor() - 1.0).abs() < f32::EPSILON);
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
            glass_pct: 75,
            frost_white: false,
            ..WidgetToneConfig::default()
        };
        let back_original = strong.with_swatch(0);
        assert!(!back_original.enabled);
        assert_eq!(back_original.strength_pct, 90);
        assert_eq!(back_original.glass_pct, 75);
        assert!(back_original.effective_strength().abs() < f32::EPSILON);
        assert_eq!(back_original.matched_swatch(), Some(0));
        let re_enabled = back_original.with_swatch(2);
        assert!(re_enabled.enabled);
        assert_eq!(re_enabled.strength_pct, 90);
        assert_eq!(re_enabled.glass_pct, 75);

        // 任意色票來回切換（含原色、純白、石墨灰、各彩色）都不得改動透明度與著色強度
        for strength in [0_u8, 15, 42, 78, 100] {
            for opacity in [0, 40, 72, 100] {
                let mut cur = WidgetToneConfig {
                    enabled: true,
                    hue_deg: 211,
                    saturation_pct: 95,
                    strength_pct: strength,
                    glass_pct: opacity,
                    frost_white: false,
                    ..WidgetToneConfig::default()
                };
                for from in 0..TINT_SWATCHES.len() {
                    cur = cur.with_swatch(from);
                    assert_eq!(cur.strength_pct, strength);
                    assert_eq!(cur.glass_pct, opacity);
                    assert_eq!(cur.matched_swatch(), Some(from));
                    for to in 0..TINT_SWATCHES.len() {
                        let next = cur.with_swatch(to);
                        assert_eq!(next.strength_pct, strength);
                        assert_eq!(next.glass_pct, opacity);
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
            glass_pct: 180,
            frost_white: false,
            ..WidgetToneConfig::default()
        }
        .sanitized();
        assert_eq!(dirty.hue_deg, 5);
        assert_eq!(dirty.saturation_pct, 100);
        assert_eq!(dirty.strength_pct, 100);
        assert_eq!(dirty.glass_pct, 100);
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
    fn legacy_config_keeps_default_shadow_border_and_accent() {
        // v0.10.0 寫出的欄位集合：新欄位缺席時必須等同預設外觀
        let raw = r#"{"enabled":true,"hue_deg":280,"saturation_pct":72,"strength_pct":64,"opacity_pct":88,"frost_white":false}"#;
        let tone: WidgetToneConfig = serde_json::from_str(raw).unwrap();
        assert_eq!(
            (tone.hue_deg, tone.strength_pct, tone.glass_pct),
            (280, 64, glass_from_opacity(88))
        );
        assert!(tone.shadow);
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
    fn shadow_border_and_accent_roundtrip_and_change_the_cache_key() {
        let base = WidgetToneConfig::default();
        let mut keys = vec![base.cache_bits()];
        for tone in [
            WidgetToneConfig {
                shadow: false,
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
            // 換色票不得動到陰影、邊框與強調色
            let swapped = tone.with_swatch(3);
            assert_eq!(swapped.shadow, tone.shadow);
            assert_eq!(swapped.border, tone.border);
            assert_eq!(swapped.accent_hue_deg, tone.sanitized().accent_hue_deg);
            let raw = serde_json::to_string(&tone).unwrap();
            assert_eq!(
                serde_json::from_str::<WidgetToneConfig>(&raw).unwrap(),
                tone.sanitized()
            );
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

    #[test]
    fn removed_materials_become_glass_and_shadow() {
        let load = |raw: &str| serde_json::from_str::<WidgetToneConfig>(raw).unwrap();
        let of = |m: &str, o: u8| load(&format!(r#"{{"material":"{m}","opacity_pct":{o}}}"#));
        // 絲緞是舊的預設：完全不變
        assert!(of("satin_glass", 100).is_neutral());
        assert_eq!(of("satin_glass", 18).glass_pct, FROSTED_GLASS_PCT);
        // 極簡：只少了陰影
        let minimal = of("minimal_hairline", 100);
        assert_eq!(
            (minimal.glass_pct, minimal.shadow),
            (DEFAULT_GLASS_PCT, false)
        );
        // 霧面：不透明
        let matte = of("matte_solid", 100);
        assert_eq!((matte.glass_pct, matte.shadow), (100, true));
        // 淡彩：底色淡 24%，仍是毛玻璃
        let tint = of("translucent_tint", 100);
        assert_eq!((tint.glass_pct, tint.shadow), (61, true));
        for m in [
            "satin_glass",
            "matte_solid",
            "translucent_tint",
            "minimal_hairline",
        ] {
            let steps: Vec<u8> = [0, 18, 40, 70, 100, 255]
                .map(|o| of(m, o).glass_pct)
                .to_vec();
            assert!(steps.is_sorted(), "{m}: {steps:?}");
            // 舊檔從來沒有透明：最低也停在毛玻璃
            assert!(steps.iter().all(|g| (FROSTED_GLASS_PCT..=100).contains(g)));
        }
    }

    #[test]
    fn new_fields_win_and_older_versions_get_the_nearest_opacity() {
        let read = |raw: &str| serde_json::from_str::<WidgetToneConfig>(raw).unwrap();
        let tone = read(
            r#"{"glass_pct":0,"shadow":true,"opacity_pct":100,"material":"minimal_hairline","later":[1]}"#,
        );
        assert_eq!((tone.glass_pct, tone.shadow), (0, true));
        for glass_pct in 0..=100 {
            let tone = WidgetToneConfig { glass_pct, ..tone };
            let saved = serde_json::to_value(tone).unwrap();
            assert_eq!(saved.get("material"), None);
            // 新版讀回來一格不差
            assert_eq!(read(&saved.to_string()), tone);
            // 舊版只看不透明度：換算回來差最多一格；毛玻璃以下是最淡，預設以上是最濃
            let old = u8::try_from(saved["opacity_pct"].as_u64().unwrap()).unwrap();
            assert!((18..=100).contains(&old));
            let back = glass_from_opacity(old);
            assert!(
                back.abs_diff(glass_pct.clamp(20, 80)) <= 1,
                "{glass_pct} {old} {back}"
            );
        }
    }

    #[test]
    fn odd_values_are_read_leniently() {
        let read = |raw: &str| serde_json::from_str::<WidgetToneConfig>(raw).unwrap();
        let base = WidgetToneConfig::default();
        assert_eq!(read(r#"{"glass_pct":300}"#).glass_pct, 100);
        assert_eq!(read(r#"{"glass_pct":-4.2}"#).glass_pct, 0);
        assert_eq!(read(r#"{"glass_pct":70000,"hue_deg":-1}"#).hue_deg, 0);
        assert_eq!(read(r#"{"opacity_pct":900}"#), base);
        // 型別不對的欄位用預設值，其他欄位照讀
        let odd = read(
            r#"{"glass_pct":"thin","enabled":3,"hue_deg":null,"saturation_pct":[],"shadow":"no",
                "border":{"a":1},"material":7,"accent_hue_deg":"red","strength_pct":55}"#,
        );
        assert_eq!(
            odd,
            WidgetToneConfig {
                strength_pct: 55,
                ..base
            }
        );
        assert_eq!(read(r#"{"accent_hue_deg":0}"#).accent_hue_deg, Some(360));
    }

    #[test]
    fn glass_scale_has_three_continuous_stretches() {
        let at = |glass_pct| WidgetToneConfig {
            glass_pct,
            ..WidgetToneConfig::default()
        };
        let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
        assert!(close(at(0).clear_factor(), 1.0) && close(at(0).frost_factor(), 0.0));
        assert!(close(at(20).clear_factor(), 0.0) && close(at(20).frost_factor(), 0.0));
        assert!(close(at(80).frost_factor(), 1.0) && close(at(80).solid_factor(), 0.0));
        assert!(close(at(100).solid_factor(), 1.0));
    }
}
