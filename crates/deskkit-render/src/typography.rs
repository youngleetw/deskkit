//! Apple 風格字體系統（光學尺寸字族、中日韓字元後備鏈、字級連動字距與等寬數字），供桌面卡片與管理中心共用。
//!
//! 設計準則（對齊 Apple Human Interface Guidelines 之 SF Pro 排印規則）：
//! - **單一拉丁字族貫穿全介面**：數字與英文一律使用同一組字族，中日韓字元才交由後備鏈處理，
//!   杜絕「同一行內數字忽胖忽瘦」的混排破綻。
//! - **光學尺寸**：大字級採 Display 字型、內文採 Text 字型（對應 SF Pro Display / SF Pro Text）。
//! - **字級連動字距（Tracking）**：大字收緊、小字微放，重現 SF Pro 的動態字距表。

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;

use deskkit_common::{MAX_FONT_FILE_BYTES, parse_font_names, sanitize_font_family};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_AXIS_TAG_OPTICAL_SIZE, DWRITE_FONT_AXIS_TAG_WEIGHT, DWRITE_FONT_AXIS_VALUE,
    DWRITE_FONT_FAMILY_MODEL_TYPOGRAPHIC, DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG,
    DWRITE_FONT_FEATURE_TAG_LINING_FIGURES, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
    DWRITE_FONT_SIMULATIONS_BOLD, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_TEXT_RANGE, DWRITE_UNICODE_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP,
    IDWriteFactory, IDWriteFactory2, IDWriteFactory5, IDWriteFactory6, IDWriteFontCollection,
    IDWriteFontCollection1, IDWriteFontCollection2, IDWriteFontFallback, IDWriteFontFileLoader,
    IDWriteInMemoryFontFileLoader, IDWriteTextFormat, IDWriteTextFormat1, IDWriteTextLayout,
    IDWriteTextLayout1, IDWriteTypography,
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

/// 共用字體系統：拉丁 Display / Text 光學尺寸字族、CJK 後備鏈、等寬數字 Typography，
/// 以及 `FP-29b` 執行期記憶體內免安裝自訂字型集合（`IDWriteFactory5::CreateInMemoryFontFileLoader`）。
pub struct FontSystem {
    dwrite: IDWriteFactory,
    display_family: HSTRING,
    text_family: HSTRING,
    /// 可變字型通道（`wght` + `opsz` 軸）：存在時可取得真正的 Medium (500) 字重與連續光學尺寸
    variable: Option<VariableFace>,
    /// 選用的 CJK 後備字族是否具備真正 Medium (500) 字重（例如 `PingFang` TC、Noto Sans TC 可變字型；
    /// 微軟正黑體只有 Regular 400 與 Bold 700，為 `false`）
    cjk_has_true_medium: bool,
    fallback: Option<IDWriteFontFallback>,
    tabular: Option<IDWriteTypography>,
    /// 自訂字型用：等高數字（`lnum`）
    lining: Option<IDWriteTypography>,
    /// 自訂字型用：等高＋等寬數字（`lnum` + `tnum`）
    lining_tabular: Option<IDWriteTypography>,
    /// 系統字型集合（自訂字型排版中把分隔符號換回系統字型時使用）
    system_collection: Option<IDWriteFontCollection>,
    /// 執行期記憶體內載入的使用者自訂字型載入器（銷毀時自動自 `dwrite` 反註冊）
    custom_loader: Option<IDWriteInMemoryFontFileLoader>,
    /// 由已匯入字型建置的記憶體內 DirectWrite 字型集合（免管理員權限、免系統安裝）
    custom_collection: Option<IDWriteFontCollection1>,
    /// 排版字族（小寫，`nameID = 16`）→ 自訂集合實際比對用的 WWS 字族名稱（`nameID = 21`／`1`）。
    ///
    /// 只匯入單一非 RIBBI 字重（例如 `Inter-SemiBold.otf`）時，DirectWrite 的 WWS 集合只認得
    /// `Inter SemiBold`，介面儲存的卻是 `Inter`；查找時經此表轉換才不會悄悄退回系統字型。
    custom_aliases: HashMap<String, HSTRING>,
    /// `(是否自訂集合, 小寫字族名)` → 該字族是否具備真正 Medium／Semibold 字重（無則於 500–600 改用 400，避免 Georgia 跳成 Bold 700，對應 B6）
    semibold_cache: RefCell<HashMap<(bool, String), bool>>,
}

impl Drop for FontSystem {
    fn drop(&mut self) {
        self.custom_collection = None;
        if let Some(loader) = self.custom_loader.take() {
            if let Ok(base_loader) = loader.cast::<IDWriteFontFileLoader>() {
                // SAFETY: `self.dwrite` 有效且 `base_loader` 先前已註冊於同一工廠；
                // `custom_collection` 已先釋放，不再持有字型檔參考。
                unsafe {
                    let _ = self.dwrite.UnregisterFontFileLoader(&base_loader);
                }
            }
        }
    }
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
        // 優先從排印字族集合偵測可變 CJK 字型（Win11 24H2+ 內建 Noto Sans TC 可變字型，支援真正 500/600 字重），
        // 其次退回系統 WWS 字型集合（微軟正黑體）
        // SAFETY: 唯讀查詢 DirectWrite 系統字型集合。
        let (cjk_family, cjk_collection, cjk_has_true_medium) =
            unsafe { detect_cjk_fallback_face(dwrite) };

        // SAFETY: `dwrite` 為有效共享工廠；所有傳入之寬字串指標與字型集合於呼叫期間皆有效。
        let (fallback, tabular) = unsafe {
            let fallback = build_cjk_fallback(dwrite, &cjk_family, cjk_collection.as_ref());
            let tabular = dwrite.CreateTypography().ok().inspect(|t| {
                let _ = t.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                });
            });
            (fallback, tabular)
        };
        let make_typography = |tags: &[DWRITE_FONT_FEATURE_TAG]| {
            // SAFETY: `dwrite` 為有效共享工廠。
            unsafe { dwrite.CreateTypography() }.ok().inspect(|t| {
                for &tag in tags {
                    // SAFETY: `t` 為剛建立的有效排印物件。
                    let _ = unsafe {
                        t.AddFontFeature(DWRITE_FONT_FEATURE {
                            nameTag: tag,
                            parameter: 1,
                        })
                    };
                }
            })
        };
        let lining = make_typography(&[DWRITE_FONT_FEATURE_TAG_LINING_FIGURES]);
        let lining_tabular = make_typography(&[
            DWRITE_FONT_FEATURE_TAG_LINING_FIGURES,
            DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
        ]);
        let mut system_collection: Option<IDWriteFontCollection> = None;
        // SAFETY: 唯讀取得系統字型集合，輸出指標為本地變數。
        let _ = unsafe { dwrite.GetSystemFontCollection(&raw mut system_collection, false) };

        // SAFETY: 唯讀查詢排印字族模型之系統字型集合。
        let variable = unsafe { detect_variable_face(dwrite) };

        Self {
            dwrite: dwrite.clone(),
            display_family,
            text_family,
            variable,
            cjk_has_true_medium,
            fallback,
            tabular,
            lining,
            lining_tabular,
            system_collection,
            custom_loader: None,
            custom_collection: None,
            custom_aliases: HashMap::new(),
            semibold_cache: RefCell::new(HashMap::new()),
        }
    }

    /// 重新載入使用者免安裝字型庫中的 `.ttf`/`.otf`/`.ttc` 檔案至 DirectWrite 記憶體內字型集合。
    ///
    /// 每個檔案均先經 32 MiB 有上限讀取與 OpenType 魔數驗證；損毀檔自動略過，不影響其餘字型或系統預設字體。
    pub fn reload_custom_fonts(&mut self, font_files: &[PathBuf]) {
        self.custom_collection = None;
        self.custom_aliases.clear();
        self.semibold_cache.borrow_mut().clear();
        if let Some(prev) = self.custom_loader.take() {
            if let Ok(base_loader) = prev.cast::<IDWriteFontFileLoader>() {
                // SAFETY: 反註冊先前由此 `FontSystem` 註冊於同一工廠的載入器。
                unsafe {
                    let _ = self.dwrite.UnregisterFontFileLoader(&base_loader);
                }
            }
        }
        if font_files.is_empty() {
            return;
        }
        // SAFETY: `IDWriteFactory5` 由有效 `self.dwrite` 轉換；`CreateInMemoryFontFileReference`
        // 傳入 `ownerObject = None` 時由 DirectWrite 自行複製位元組緩衝區，不依賴呼叫端切片存活。
        unsafe {
            let Ok(factory5) = self.dwrite.cast::<IDWriteFactory5>() else {
                return;
            };
            let Ok(loader) = factory5.CreateInMemoryFontFileLoader() else {
                return;
            };
            let Ok(base_loader) = loader.cast::<IDWriteFontFileLoader>() else {
                return;
            };
            if self.dwrite.RegisterFontFileLoader(&base_loader).is_err() {
                return;
            }
            let Ok(builder) = factory5.CreateFontSetBuilder() else {
                let _ = self.dwrite.UnregisterFontFileLoader(&base_loader);
                return;
            };
            let mut added = 0usize;
            for path in font_files {
                let Ok(bytes) = read_bounded_font_file(path) else {
                    continue;
                };
                let Ok(names) = parse_font_names(&bytes) else {
                    continue;
                };
                let Ok(len) = u32::try_from(bytes.len()) else {
                    continue;
                };
                if let Ok(font_file) = loader.CreateInMemoryFontFileReference(
                    &self.dwrite,
                    bytes.as_ptr().cast(),
                    len,
                    None,
                ) {
                    if builder.AddFontFile(&font_file).is_ok() {
                        added += 1;
                        let key = names.family.to_lowercase();
                        // 同一字族有多個檔案時，優先採用 WWS 名稱與排版名稱相同的那一個（通常是 Regular）
                        let exact = names.wws_family.eq_ignore_ascii_case(&names.family);
                        if exact || !self.custom_aliases.contains_key(&key) {
                            self.custom_aliases
                                .insert(key, HSTRING::from(names.wws_family.as_str()));
                        }
                    }
                }
            }
            if added == 0 {
                let _ = self.dwrite.UnregisterFontFileLoader(&base_loader);
                return;
            }
            if let Ok(font_set) = builder.CreateFontSet() {
                if let Ok(collection) = factory5.CreateFontCollectionFromFontSet(&font_set) {
                    self.custom_loader = Some(loader);
                    self.custom_collection = Some(collection);
                    return;
                }
            }
            let _ = self.dwrite.UnregisterFontFileLoader(&base_loader);
            self.custom_aliases.clear();
        }
    }

    /// 在自訂集合中找出字族實際的比對名稱（直接命中或經排版字族別名轉換）。
    fn resolve_custom_family(&self, family: &str) -> Option<HSTRING> {
        let direct = HSTRING::from(family);
        if self.find_in_custom_collection(&direct) {
            return Some(direct);
        }
        self.custom_aliases
            .get(&family.to_lowercase())
            .filter(|wws| self.find_in_custom_collection(wws))
            .cloned()
    }

    /// 判斷指定字族是否已載入於記憶體內自訂字型集合（不含系統字型）。
    #[must_use]
    pub fn has_custom_family(&self, family: &str) -> bool {
        let clean = sanitize_font_family(family);
        !clean.is_empty() && self.resolve_custom_family(&clean).is_some()
    }

    /// 判斷指定字族是否已載入於記憶體內自訂字型集合或 Windows 系統字型集合。
    #[must_use]
    pub fn has_family(&self, family: &str) -> bool {
        let clean = sanitize_font_family(family);
        if clean.is_empty() {
            return false;
        }
        self.resolve_custom_family(&clean).is_some()
            || find_in_system_collection(&self.dwrite, &HSTRING::from(clean))
    }

    fn find_in_custom_collection(&self, family: &HSTRING) -> bool {
        let Some(col) = self.custom_collection.as_ref() else {
            return false;
        };
        let mut idx = 0u32;
        let mut exists = windows::core::BOOL(0);
        // SAFETY: `col` 為有效字型集合，`family` 為 NUL 結尾 UTF-16 字串。
        unsafe {
            col.FindFamilyName(family, &raw mut idx, &raw mut exists)
                .is_ok()
                && exists.as_bool()
        }
    }

    /// 檢查目標字族在對應字型集合中是否真的有 Medium／Semibold 字重（非跳到 Bold 700、亦非合成粗體）。
    fn family_has_true_semibold(
        &self,
        custom_col: Option<&IDWriteFontCollection>,
        family: &HSTRING,
        family_lower: &str,
        is_custom: bool,
    ) -> bool {
        let cache_key = (is_custom, family_lower.to_string());
        if let Some(&cached) = self.semibold_cache.borrow().get(&cache_key) {
            return cached;
        }
        let col = if is_custom {
            custom_col
        } else {
            self.system_collection.as_ref()
        };
        let has_semibold = col.is_some_and(|collection| {
            let mut idx = 0u32;
            let mut exists = windows::core::BOOL(0);
            // SAFETY: `collection` 與 `family` 均有效，唯讀查詢該字族最接近 Semibold (600) 的實際字重與模擬旗標。
            unsafe {
                if collection
                    .FindFamilyName(family, &raw mut idx, &raw mut exists)
                    .is_err()
                    || !exists.as_bool()
                {
                    return false;
                }
                let Ok(fam) = collection.GetFontFamily(idx) else {
                    return false;
                };
                let Ok(font) = fam.GetFirstMatchingFont(
                    DWRITE_FONT_WEIGHT(600),
                    DWRITE_FONT_STRETCH_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                ) else {
                    return false;
                };
                let matched_weight = font.GetWeight().0;
                let simulated_bold = (font.GetSimulations() & DWRITE_FONT_SIMULATIONS_BOLD).0 != 0;
                resolve_custom_font_weight(600, matched_weight, simulated_bold) == 600
            }
        });
        self.semibold_cache
            .borrow_mut()
            .insert(cache_key, has_semibold);
        has_semibold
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

    /// 計算指定字族在要求 `weight` 時實際生效的字重（對應 B6：沒有真正 Semibold 的字族於 `480..=650` 退回 `400`）。
    ///
    /// 供 `create_format_for_family` 與 `soften_cjk_runs` 共用，確保 CJK 後處理不會在降級後反向升回 500。
    #[must_use]
    pub fn effective_weight_for_family(&self, family: Option<&str>, weight: u16) -> u16 {
        let Some(clean) = family
            .map(sanitize_font_family)
            .filter(|name| !name.is_empty())
        else {
            return weight;
        };
        if !(480..=650).contains(&weight) {
            return weight;
        }
        let lower = clean.to_lowercase();
        let custom_resolved = self.resolve_custom_family(&clean);
        let is_custom = custom_resolved.is_some();
        // 快取命中時直接回傳，免去每次量測／繪製都做 DirectWrite 系統字型集合 COM 查詢（P2-2）
        if let Some(&has_semibold) = self
            .semibold_cache
            .borrow()
            .get(&(is_custom, lower.clone()))
        {
            return if has_semibold { weight } else { 400 };
        }
        let (wide, custom_col) = if let Some(resolved) = custom_resolved {
            let col = self
                .custom_collection
                .as_ref()
                .and_then(|c| c.cast::<IDWriteFontCollection>().ok());
            (resolved, col)
        } else if find_in_system_collection(&self.dwrite, &HSTRING::from(clean.as_str())) {
            (HSTRING::from(clean.as_str()), None)
        } else {
            return weight;
        };
        if self.family_has_true_semibold(custom_col.as_ref(), &wide, &lower, is_custom) {
            weight
        } else {
            400
        }
    }

    /// 建立已套用指定自訂字族（優先自訂記憶體集合、其次系統集合，找不到時安全退回預設）與 CJK 後備鏈的 `IDWriteTextFormat`。
    ///
    /// # Errors
    /// DirectWrite 建立格式失敗時回傳底層 `windows::core::Error`。
    pub fn create_format_for_family(
        &self,
        dwrite: &IDWriteFactory,
        family: Option<&str>,
        size: f32,
        weight: u16,
    ) -> windows::core::Result<IDWriteTextFormat> {
        let Some(clean) = family
            .map(sanitize_font_family)
            .filter(|name| !name.is_empty())
        else {
            return self.create_format(dwrite, size, weight);
        };
        let (wide, custom_col, is_custom) =
            if let Some(resolved) = self.resolve_custom_family(&clean) {
                let col = self
                    .custom_collection
                    .as_ref()
                    .and_then(|c| c.cast::<IDWriteFontCollection>().ok());
                (resolved, col, true)
            } else if find_in_system_collection(dwrite, &HSTRING::from(clean.as_str())) {
                (HSTRING::from(clean.as_str()), None, false)
            } else {
                return self.create_format(dwrite, size, weight);
            };

        // B6：沒有真正 Semibold／Medium 字重的字族（如 Georgia、Consolas 或單字重匯入字型）在要求 500–600 時改用 Regular (400)，
        // 避免 DirectWrite 跳升到 Bold 700 或合成粗體造成卡片小標題顯得過粗。
        let effective_weight = if (480..=650).contains(&weight)
            && !self.family_has_true_semibold(
                custom_col.as_ref(),
                &wide,
                &clean.to_lowercase(),
                is_custom,
            ) {
            400
        } else {
            weight
        };

        // SAFETY: `dwrite` 有效；`wide` 與選配 `custom_col` 生命週期涵蓋 `CreateTextFormat` 呼叫。
        unsafe {
            let format = dwrite.CreateTextFormat(
                &wide,
                custom_col.as_ref(),
                DWRITE_FONT_WEIGHT(i32::from(effective_weight)),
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

    /// 自訂字型的排版修正（只在套用使用者字型時呼叫，系統預設字型不受影響）：
    ///
    /// 1. **等高數字**（`lnum`，必要時加 `tnum`）：Georgia 等舊式數字字型的「06」不會掉到基線下、
    ///    看成「o6」，數據卡的數字維持整齊；
    /// 2. **分隔符號用系統字型**：空白、「·」與時間的「:」改以系統內文字型繪製，等寬字型的寬空白
    ///    不會把「12/15 週二 · 冬月初七」撐成三格寬的空洞，「23:34」的冒號也不會左右各空一格。
    pub fn refine_custom_layout(
        &self,
        layout: &IDWriteTextLayout,
        wide: &[u16],
        size: f32,
        tabular_nums: bool,
    ) {
        let full = DWRITE_TEXT_RANGE {
            startPosition: 0,
            length: u32::try_from(wide.len()).unwrap_or(0),
        };
        let typography = if tabular_nums {
            self.lining_tabular.as_ref()
        } else {
            self.lining.as_ref()
        };
        // SAFETY: `layout` 為有效排版物件，所有範圍皆在文字長度內；字族字串於呼叫期間有效。
        unsafe {
            if let Some(typo) = typography {
                let _ = layout.SetTypography(typo, full);
            }
            let family = self.family_for_size(size);
            let mut start: Option<usize> = None;
            for idx in 0..=wide.len() {
                let is_sep = wide.get(idx).is_some_and(|u| {
                    matches!(*u, 0x0020 | 0x003A | 0x00A0 | 0x00B7 | 0x2009 | 0x2022)
                });
                match (is_sep, start) {
                    (true, None) => start = Some(idx),
                    (false, Some(s)) => {
                        let range = DWRITE_TEXT_RANGE {
                            startPosition: u32::try_from(s).unwrap_or(0),
                            length: u32::try_from(idx - s).unwrap_or(0),
                        };
                        let _ = layout.SetFontCollection(self.system_collection.as_ref(), range);
                        let _ = layout.SetFontFamilyName(family, range);
                        start = None;
                    }
                    _ => {}
                }
            }
        }
    }

    /// 調整 CJK 字元區段的字重，讓中文與同列拉丁字的視覺黑度一致（`FP-168`）：
    /// - 若 CJK 後備字族具備真正 Medium 字重（例如 `PingFang` TC、Win11 24H2+ Noto Sans TC 可變字型），
    ///   Semibold 標題降一級至 Medium (500)、Medium 內文微降至 450，重現 Apple `PingFang` + SF Pro 層次；
    /// - 若 CJK 後備字族只有 Regular 400 與 Bold 700（如微軟正黑體），480–650 字重一律明確落到
    ///   Regular (400)，杜絕 DirectWrite 跳升 Bold 700 或合成粗體造成中文標題過重。
    pub fn soften_cjk_runs(&self, layout: &IDWriteTextLayout, wide: &[u16], weight: u16) {
        let target = cjk_effective_weight(weight, self.cjk_has_true_medium);
        if target == weight {
            return;
        }
        let lighter = DWRITE_FONT_WEIGHT(i32::from(target));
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

/// 判斷 UTF-16 碼元是否為 CJK 表意文字、假名、諺文、注音或全形標點（與 `CJK_RANGES` 對齊）。
const fn is_cjk_unit(unit: u16) -> bool {
    matches!(
        unit,
        0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF
    )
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

/// 計算 CJK 字元在指定請求字重與後備字族能力下的目標字重（`FP-168`）。
#[must_use]
pub const fn cjk_effective_weight(requested_weight: u16, cjk_has_true_medium: bool) -> u16 {
    if requested_weight < 480 {
        return requested_weight;
    }
    let softened = soften_weight(requested_weight);
    if cjk_has_true_medium {
        if softened >= 580 { 500 } else { 450 }
    } else if requested_weight <= 650 {
        // 微軟正黑體缺少 Medium/Semibold：退回 Regular 400 避免 DirectWrite 跳升 Bold 700
        400
    } else {
        // 明確要求 700+ Bold 時仍保留 600（對應 Bold 層次）
        600
    }
}

/// 依字型實際配對到的字重與模擬旗標決定自訂字族的實際字重（對應 B6）。
///
/// 當要求 Medium／Semibold（`480..=650`）但字族只配對到 Bold（`>= 680`）或啟用了合成粗體時，
/// 退回 Regular（`400`），避免 Georgia 等只有 Regular + Bold 的字型在卡片小標題上顯得過粗。
#[must_use]
pub const fn resolve_custom_font_weight(
    requested_weight: u16,
    matched_weight: i32,
    has_bold_simulation: bool,
) -> u16 {
    if requested_weight >= 480
        && requested_weight <= 650
        && (has_bold_simulation || matched_weight >= 680)
    {
        return 400;
    }
    requested_weight
}

/// 有上限讀取字型檔位元組（`Read::take(MAX_FONT_FILE_BYTES + 1)`）。
fn read_bounded_font_file(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take(MAX_FONT_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_FONT_FILE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "font file exceeds 32 MiB limit",
        ));
    }
    Ok(buf)
}

/// 查詢指定字族名稱是否存在於 Windows 系統字型集合。
fn find_in_system_collection(dwrite: &IDWriteFactory, family: &HSTRING) -> bool {
    // SAFETY: 唯讀查詢 DirectWrite 系統字型集合。
    unsafe {
        let mut collection = None;
        if dwrite
            .GetSystemFontCollection(&raw mut collection, false)
            .is_ok()
        {
            if let Some(col) = collection {
                let mut idx = 0u32;
                let mut exists = windows::core::BOOL(0);
                return col
                    .FindFamilyName(family, &raw mut idx, &raw mut exists)
                    .is_ok()
                    && exists.as_bool();
            }
        }
    }
    false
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

/// CJK 字面相對拉丁字的光學縮放（黑體字面滿格略縮至 0.97，維持 11–12 DIP 中文筆畫清晰度，`FP-168`）。
const CJK_OPTICAL_SCALE: f32 = 0.97;

/// 偵測本機最佳 CJK 後備字族（優先排印集合之可變字型如 Noto Sans TC / `PingFang` TC，其次微軟正黑體），
/// 並判定該字族是否具備真正 Medium (500) 字重。
unsafe fn detect_cjk_fallback_face(
    dwrite: &IDWriteFactory,
) -> (HSTRING, Option<IDWriteFontCollection>, bool) {
    const CANDIDATES: &[&str] = &[
        "PingFang TC",
        "PingFang SC",
        "Noto Sans TC",
        "Noto Sans CJK TC",
        "Source Han Sans TC",
        "Microsoft JhengHei UI",
    ];
    // SAFETY: 呼叫端傳入有效工廠；集合與字型查詢皆為唯讀操作。
    unsafe {
        if let Ok(factory6) = dwrite.cast::<IDWriteFactory6>() {
            if let Ok(typo_col) =
                factory6.GetSystemFontCollection(false, DWRITE_FONT_FAMILY_MODEL_TYPOGRAPHIC)
            {
                if let Ok(base_col) = typo_col.cast::<IDWriteFontCollection>() {
                    for &name in CANDIDATES {
                        let family = HSTRING::from(name);
                        let mut idx = 0u32;
                        let mut exists = windows::core::BOOL(0);
                        if base_col
                            .FindFamilyName(&family, &raw mut idx, &raw mut exists)
                            .is_ok()
                            && exists.as_bool()
                        {
                            let has_medium = collection_family_has_medium(&base_col, idx);
                            return (family, Some(base_col), has_medium);
                        }
                    }
                }
            }
        }
        let family = pick_installed_font(dwrite, CANDIDATES, "Microsoft JhengHei UI");
        let mut sys_col: Option<IDWriteFontCollection> = None;
        let _ = dwrite.GetSystemFontCollection(&raw mut sys_col, false);
        let has_medium = sys_col.as_ref().is_some_and(|col| {
            let mut idx = 0u32;
            let mut exists = windows::core::BOOL(0);
            col.FindFamilyName(&family, &raw mut idx, &raw mut exists)
                .is_ok()
                && exists.as_bool()
                && collection_family_has_medium(col, idx)
        });
        (family, None, has_medium)
    }
}

/// 檢查集合中第 `family_idx` 個字族是否具備真正 Medium (500)／Semibold (600) 而不跳升 Bold 或合成粗體。
unsafe fn collection_family_has_medium(
    collection: &IDWriteFontCollection,
    family_idx: u32,
) -> bool {
    // SAFETY: `collection` 有效且 `family_idx` 來自剛成功的 `FindFamilyName`。
    unsafe {
        let Ok(fam) = collection.GetFontFamily(family_idx) else {
            return false;
        };
        let Ok(font) = fam.GetFirstMatchingFont(
            DWRITE_FONT_WEIGHT(500),
            DWRITE_FONT_STRETCH_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
        ) else {
            return false;
        };
        let matched = font.GetWeight().0;
        let sim_bold = (font.GetSimulations() & DWRITE_FONT_SIMULATIONS_BOLD).0 != 0;
        !sim_bold && (480..=620).contains(&matched)
    }
}

/// 建立「CJK 區段 → 指定黑體字族，其餘沿用系統後備」之自訂字型後備鏈。
unsafe fn build_cjk_fallback(
    dwrite: &IDWriteFactory,
    cjk_family: &HSTRING,
    cjk_collection: Option<&IDWriteFontCollection>,
) -> Option<IDWriteFontFallback> {
    // SAFETY: `cjk_family` 與 `cjk_collection` 於本函式期間有效；`targets` 內指標指向其內部緩衝區。
    unsafe {
        let factory2 = dwrite.cast::<IDWriteFactory2>().ok()?;
        let builder = factory2.CreateFontFallbackBuilder().ok()?;
        let targets = [cjk_family.as_ptr()];
        builder
            .AddMapping(
                &CJK_RANGES,
                &targets,
                cjk_collection,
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
    fn hero_numerals_track_at_minus_002em() {
        // Quiet Glass §5：Hero 數字（28–36 DIP）一律 −0.02em 字距
        for size in [28.0_f32, 30.0, 32.0, 36.0] {
            let em = tracking_for_size(size) / size;
            assert!((em - (-0.02)).abs() < 1e-6, "{size}: {em}");
        }
    }

    #[test]
    fn heavy_weights_are_softened() {
        assert_eq!(soften_weight(700), 600);
        assert_eq!(soften_weight(600), 600);
        assert_eq!(soften_weight(400), 400);
    }

    #[test]
    fn cjk_weight_uses_true_medium_when_available_and_avoids_jhenghei_bold_snap() {
        // 具備真正 Medium 的字族（PingFang TC / Noto Sans TC VF）：Semibold→500、Medium→450
        assert_eq!(cjk_effective_weight(600, true), 500);
        assert_eq!(cjk_effective_weight(500, true), 450);
        assert_eq!(cjk_effective_weight(400, true), 400);
        // 缺少 Medium/Semibold 的微軟正黑體：500–650 退回 Regular 400，杜絕跳升 Bold 700
        assert_eq!(cjk_effective_weight(600, false), 400);
        assert_eq!(cjk_effective_weight(500, false), 400);
        assert_eq!(cjk_effective_weight(400, false), 400);
    }

    #[test]
    fn custom_font_without_semibold_falls_back_to_regular() {
        // Georgia / Consolas 類只有 Regular(400) + Bold(700) 的字型：要求 Semibold(600) 時改用 Regular(400)
        assert_eq!(resolve_custom_font_weight(600, 700, false), 400);
        assert_eq!(resolve_custom_font_weight(500, 700, false), 400);
        // 單字重字型靠合成粗體模擬：一樣改用 Regular(400)
        assert_eq!(resolve_custom_font_weight(600, 400, true), 400);
        // 真正擁有 Semibold / Medium 的字型：保留原請求字重
        assert_eq!(resolve_custom_font_weight(600, 600, false), 600);
        assert_eq!(resolve_custom_font_weight(500, 500, false), 500);
        // Regular 與明確要求 Bold 的情況原樣保留
        assert_eq!(resolve_custom_font_weight(400, 400, false), 400);
        assert_eq!(resolve_custom_font_weight(700, 700, false), 700);
    }
}
