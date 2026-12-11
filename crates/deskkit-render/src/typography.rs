//! Apple 風格字體系統（光學尺寸字族、中日韓字元後備鏈、字級連動字距與等寬數字），供桌面卡片與管理中心共用。
//!
//! 設計準則（對齊 Apple Human Interface Guidelines 之 SF Pro 排印規則）：
//! - **單一拉丁字族貫穿全介面**：數字與英文一律使用同一組字族，中日韓字元才交由後備鏈處理，
//!   杜絕「同一行內數字忽胖忽瘦」的混排破綻。
//! - **光學尺寸**：大字級採 Display 字型、內文採 Text 字型（對應 SF Pro Display / SF Pro Text）。
//! - **字級連動字距（Tracking）**：大字收緊、小字微放，重現 SF Pro 的動態字距表。

#![allow(unsafe_code)]

use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_AXIS_TAG_OPTICAL_SIZE, DWRITE_FONT_AXIS_TAG_WEIGHT, DWRITE_FONT_AXIS_VALUE,
    DWRITE_FONT_FAMILY_MODEL_TYPOGRAPHIC, DWRITE_FONT_FEATURE,
    DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_TEXT_RANGE, DWRITE_UNICODE_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP,
    IDWriteFactory, IDWriteFactory2, IDWriteFactory6, IDWriteFontCollection2, IDWriteFontFallback,
    IDWriteTextFormat, IDWriteTextFormat1, IDWriteTextLayout, IDWriteTextLayout1,
    IDWriteTypography,
};
use windows::core::{HSTRING, Interface, PCWSTR, w};

/// 大於等於此字級 (DIP) 時改用 Display 光學尺寸字型。
const DISPLAY_OPTICAL_MIN_SIZE: f32 = 20.0;

/// 中日韓與全形符號 Unicode 區段（交由指定之圓潤黑體後備字族繪製）。
const CJK_RANGES: [DWRITE_UNICODE_RANGE; 9] = [
    // CJK 部首補充、康熙部首、標點符號、平假名、片假名、注音
    DWRITE_UNICODE_RANGE {
        first: 0x2E80,
        last: 0x312F,
    },
    // 注音擴充、CJK 筆畫、帶圈字元、相容字元
    DWRITE_UNICODE_RANGE {
        first: 0x3190,
        last: 0x33FF,
    },
    // CJK 擴充 A
    DWRITE_UNICODE_RANGE {
        first: 0x3400,
        last: 0x4DBF,
    },
    // CJK 統一表意文字
    DWRITE_UNICODE_RANGE {
        first: 0x4E00,
        last: 0x9FFF,
    },
    // 諺文音節
    DWRITE_UNICODE_RANGE {
        first: 0xAC00,
        last: 0xD7AF,
    },
    // CJK 相容表意文字
    DWRITE_UNICODE_RANGE {
        first: 0xF900,
        last: 0xFAFF,
    },
    // CJK 相容形式
    DWRITE_UNICODE_RANGE {
        first: 0xFE30,
        last: 0xFE4F,
    },
    // 半形與全形形式
    DWRITE_UNICODE_RANGE {
        first: 0xFF00,
        last: 0xFFEF,
    },
    // CJK 擴充 B 以後
    DWRITE_UNICODE_RANGE {
        first: 0x2_0000,
        last: 0x2_FA1F,
    },
];

/// 以排印字族模型（Typographic Family Model）存取之可變字型。
struct VariableFace {
    factory: IDWriteFactory6,
    collection: IDWriteFontCollection2,
    family: HSTRING,
    /// 光學尺寸軸上限（pt）
    max_optical_pt: f32,
}

/// 共用字體系統：拉丁 Display / Text 光學尺寸字族、CJK 後備鏈與等寬數字 Typography。
pub struct FontSystem {
    display_family: HSTRING,
    text_family: HSTRING,
    /// 可變字型通道（`wght` + `opsz` 軸）：存在時可取得真正的 Medium (500) 字重與連續光學尺寸
    variable: Option<VariableFace>,
    fallback: Option<IDWriteFontFallback>,
    tabular: Option<IDWriteTypography>,
}

impl FontSystem {
    /// 偵測本機字型並建立字體系統（優先 SF Pro，其次 Windows 11 內建之 Segoe UI Variable 光學尺寸字族）。
    #[must_use]
    pub fn new(dwrite: &IDWriteFactory) -> Self {
        let display_family = pick_installed_font(
            dwrite,
            &[
                "SF Pro Display",
                "SF Pro",
                "Segoe UI Variable Display",
                "Inter Display",
                "Inter",
            ],
            "Segoe UI",
        );
        let text_family = pick_installed_font(
            dwrite,
            &["SF Pro Text", "SF Pro", "Segoe UI Variable Text", "Inter"],
            "Segoe UI",
        );
        let cjk_family = pick_installed_font(
            dwrite,
            &[
                "PingFang TC",
                "PingFang SC",
                "Noto Sans TC",
                "Noto Sans CJK TC",
                "Source Han Sans TC",
                "Microsoft JhengHei UI",
            ],
            "Microsoft JhengHei UI",
        );

        // SAFETY: `dwrite` 為有效共享工廠；所有傳入之寬字串指標於呼叫期間皆有效。
        let (fallback, tabular) = unsafe {
            let fallback = build_cjk_fallback(dwrite, &cjk_family);
            let tabular = dwrite.CreateTypography().ok().inspect(|t| {
                let _ = t.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                });
            });
            (fallback, tabular)
        };

        // SAFETY: 唯讀查詢排印字族模型之系統字型集合。
        let variable = unsafe { detect_variable_face(dwrite) };

        Self {
            display_family,
            text_family,
            variable,
            fallback,
            tabular,
        }
    }

    /// 依字級回傳對應光學尺寸之拉丁字族名稱。
    #[must_use]
    pub fn family_for_size(&self, size: f32) -> &HSTRING {
        if size >= DISPLAY_OPTICAL_MIN_SIZE {
            &self.display_family
        } else {
            &self.text_family
        }
    }

    /// 建立已套用光學尺寸字族、CJK 後備鏈與不換行設定的 `IDWriteTextFormat`。
    ///
    /// # Errors
    /// DirectWrite 建立格式失敗時回傳底層 `windows::core::Error`。
    pub fn create_format(
        &self,
        dwrite: &IDWriteFactory,
        size: f32,
        weight: u16,
    ) -> windows::core::Result<IDWriteTextFormat> {
        // SAFETY: `dwrite` 有效；字族名稱 `HSTRING` 生命週期涵蓋整個呼叫。
        unsafe {
            if let Some(var) = self.variable.as_ref() {
                let axes = [
                    DWRITE_FONT_AXIS_VALUE {
                        axisTag: DWRITE_FONT_AXIS_TAG_WEIGHT,
                        value: f32::from(weight),
                    },
                    DWRITE_FONT_AXIS_VALUE {
                        axisTag: DWRITE_FONT_AXIS_TAG_OPTICAL_SIZE,
                        value: (size * 0.75).clamp(5.0, var.max_optical_pt),
                    },
                ];
                if let Ok(format3) = var.factory.CreateTextFormat(
                    &var.family,
                    &var.collection,
                    &axes,
                    size,
                    w!("zh-TW"),
                ) {
                    let _ = format3.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                    if let Some(fb) = self.fallback.as_ref() {
                        let _ = format3.SetFontFallback(fb);
                    }
                    if let Ok(format) = format3.cast::<IDWriteTextFormat>() {
                        return Ok(format);
                    }
                }
            }
            let format = dwrite.CreateTextFormat(
                self.family_for_size(size),
                None,
                DWRITE_FONT_WEIGHT(i32::from(weight)),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("zh-TW"),
            )?;
            let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            if let Some(fb) = self.fallback.as_ref() {
                if let Ok(format1) = format.cast::<IDWriteTextFormat1>() {
                    let _ = format1.SetFontFallback(fb);
                }
            }
            Ok(format)
        }
    }

    /// 對已建立之文字排版套用字級連動字距與（選配）等寬數字。
    pub fn refine_layout(
        &self,
        layout: &IDWriteTextLayout,
        utf16_len: usize,
        size: f32,
        tabular_nums: bool,
    ) {
        let range = DWRITE_TEXT_RANGE {
            startPosition: 0,
            length: u32::try_from(utf16_len).unwrap_or(0),
        };
        // SAFETY: `layout` 為有效排版物件，`range` 不超出文字長度。
        unsafe {
            if tabular_nums {
                if let Some(typo) = self.tabular.as_ref() {
                    let _ = layout.SetTypography(typo, range);
                }
            }
            let tracking = tracking_for_size(size);
            if tracking.abs() > 0.001 {
                if let Ok(layout1) = layout.cast::<IDWriteTextLayout1>() {
                    let _ = layout1.SetCharacterSpacing(0.0, tracking, 0.0, range);
                }
            }
        }
    }

    /// 把 CJK 字元區段的粗字重降一級（600 → 500），讓中文與同列拉丁字的視覺黑度一致。
    ///
    /// 漢字筆畫密度高，相同字重數值下看起來比拉丁字母黑一級；Apple 的中文排版同樣以
    /// 較輕的 `PingFang` 字重搭配 SF Semibold。
    pub fn soften_cjk_runs(&self, layout: &IDWriteTextLayout, wide: &[u16], weight: u16) {
        if weight < 500 {
            return;
        }
        let lighter = DWRITE_FONT_WEIGHT(i32::from(soften_weight(weight)) - 100);
        let mut start: Option<usize> = None;
        for idx in 0..=wide.len() {
            let cjk = wide.get(idx).is_some_and(|unit| is_cjk_unit(*unit));
            match (cjk, start) {
                (true, None) => start = Some(idx),
                (false, Some(begin)) => {
                    let range = DWRITE_TEXT_RANGE {
                        startPosition: u32::try_from(begin).unwrap_or(0),
                        length: u32::try_from(idx - begin).unwrap_or(0),
                    };
                    // SAFETY: `layout` 為有效排版物件，`range` 位於文字長度內。
                    unsafe {
                        let _ = layout.SetFontWeight(lighter, range);
                    }
                    start = None;
                }
                _ => {}
            }
        }
    }
}

/// 判斷 UTF-16 碼元是否為 CJK 表意文字、假名、注音或全形標點。
const fn is_cjk_unit(unit: u16) -> bool {
    matches!(unit, 0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

/// 依字級回傳字距調整量 (DIP)：大字收緊、小字微放（近似 SF Pro 動態字距表）。
#[must_use]
pub fn tracking_for_size(size: f32) -> f32 {
    let em = if size >= 40.0 {
        -0.024
    } else if size >= 28.0 {
        -0.020
    } else if size >= 20.0 {
        -0.014
    } else if size >= 15.0 {
        -0.006
    } else if size >= 12.0 {
        0.0
    } else {
        0.012
    };
    size * em
}

/// 將過硬的粗體權重上限收斂至 Apple 慣用之 Semibold；其餘字重原樣保留，
/// 讓 Regular / Medium / Semibold 三級層次確實可辨（本機拉丁與 CJK 字族皆為可變字型）。
#[must_use]
pub const fn soften_weight(weight: u16) -> u16 {
    if weight >= 680 { 600 } else { weight }
}

/// 自系統字型集合依序挑選第一個已安裝之字族；皆未安裝時回傳 `fallback`。
fn pick_installed_font(dwrite: &IDWriteFactory, candidates: &[&str], fallback: &str) -> HSTRING {
    // SAFETY: 唯讀查詢 DirectWrite 系統字型集合。
    unsafe {
        let mut collection = None;
        if dwrite
            .GetSystemFontCollection(&raw mut collection, false)
            .is_ok()
        {
            if let Some(col) = collection {
                for name in candidates {
                    let h = HSTRING::from(*name);
                    let mut idx = 0u32;
                    let mut exists = windows::core::BOOL(0);
                    if col
                        .FindFamilyName(&h, &raw mut idx, &raw mut exists)
                        .is_ok()
                        && exists.as_bool()
                    {
                        return h;
                    }
                }
            }
        }
    }
    HSTRING::from(fallback)
}

/// 偵測可用之可變拉丁字族（SF Pro 優先，其次 Windows 11 內建 Segoe UI Variable）。
unsafe fn detect_variable_face(dwrite: &IDWriteFactory) -> Option<VariableFace> {
    // SAFETY: 呼叫端傳入有效工廠；集合查詢為唯讀操作。
    unsafe {
        let factory = dwrite.cast::<IDWriteFactory6>().ok()?;
        let collection = factory
            .GetSystemFontCollection(false, DWRITE_FONT_FAMILY_MODEL_TYPOGRAPHIC)
            .ok()?;
        for (name, max_optical_pt) in [("SF Pro", 28.0_f32), ("Segoe UI Variable", 36.0_f32)] {
            let family = HSTRING::from(name);
            let mut idx = 0u32;
            let mut exists = windows::core::BOOL(0);
            if collection
                .FindFamilyName(&family, &raw mut idx, &raw mut exists)
                .is_ok()
                && exists.as_bool()
            {
                return Some(VariableFace {
                    factory,
                    collection,
                    family,
                    max_optical_pt,
                });
            }
        }
        None
    }
}

/// CJK 字面相對拉丁字的光學縮放（黑體字面滿格，同字級下視覺上偏大偏重，略縮以與拉丁字齊平）。
const CJK_OPTICAL_SCALE: f32 = 0.95;

/// 建立「CJK 區段 → 指定黑體字族，其餘沿用系統後備」之自訂字型後備鏈。
unsafe fn build_cjk_fallback(
    dwrite: &IDWriteFactory,
    cjk_family: &HSTRING,
) -> Option<IDWriteFontFallback> {
    // SAFETY: `cjk_family` 於本函式期間有效；`targets` 內指標指向其內部緩衝區。
    unsafe {
        let factory2 = dwrite.cast::<IDWriteFactory2>().ok()?;
        let builder = factory2.CreateFontFallbackBuilder().ok()?;
        let targets = [cjk_family.as_ptr()];
        builder
            .AddMapping(
                &CJK_RANGES,
                &targets,
                None,
                w!("zh-TW"),
                PCWSTR::null(),
                CJK_OPTICAL_SCALE,
            )
            .ok()?;
        if let Ok(system) = factory2.GetSystemFontFallback() {
            let _ = builder.AddMappings(&system);
        }
        builder.CreateFontFallback().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracking_tightens_as_size_grows() {
        assert!(tracking_for_size(10.0) > 0.0);
        assert!(tracking_for_size(13.0).abs() < f32::EPSILON);
        assert!(tracking_for_size(24.0) < 0.0);
        assert!(tracking_for_size(48.0) < tracking_for_size(24.0));
    }

    #[test]
    fn heavy_weights_are_softened() {
        assert_eq!(soften_weight(700), 600);
        assert_eq!(soften_weight(600), 600);
        assert_eq!(soften_weight(400), 400);
    }
}
