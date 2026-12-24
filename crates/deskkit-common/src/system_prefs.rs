//! Windows 系統偏好（強調色、「動畫效果」、文字大小）的單一真相來源（`FP-23`）。
//!
//! - 宿主只在收到系統變更通知（`WM_SETTINGCHANGE`、`WM_DWMCOLORIZATIONCOLORCHANGED`、
//!   `UISettings.TextScaleFactorChanged`）時讀取一次系統值並呼叫 [`store`]；
//!   繪製與動畫只讀這裡的快取，絕不逐影格讀登錄檔或呼叫系統 API。
//! - 本模組只含純邏輯（快取、色彩格式解析、對比度修正、文字縮放計算），可在任何執行緒呼叫。

#![forbid(unsafe_code)]

use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::ColorRgba;

/// 文字大小下限（Windows「文字大小」100%）。
pub const TEXT_SCALE_MIN: f32 = 1.0;
/// 文字大小上限（Windows「文字大小」最大 225%）。
pub const TEXT_SCALE_MAX: f32 = 2.25;

/// 白色文字需要的最小對比度（WCAG 2.1 一般文字 4.5:1）。
pub const MIN_TEXT_CONTRAST: f32 = 4.5;
/// 介面元件（開關、外框、焦點環）需要的最小對比度（WCAG 2.1 非文字 3:1）。
pub const MIN_UI_CONTRAST: f32 = 3.0;

/// 為了讓白字可讀而加深強調色時，最多只調整這麼多明度（HSL `L`）；超過就改用深色文字，
/// 以免黃、淺綠等系統強調色被壓成看不出原色的棕色。
const MAX_FILL_DARKEN: f32 = 0.12;

/// 強調色填色上的白色文字（與既有選取列文字一致，略帶透明的白在藍底上更柔和）。
const LIGHT_ON_FILL: ColorRgba = ColorRgba::new(1.0, 1.0, 1.0, 0.93);
/// 填色與所在材質的對比低於這個值時，主要按鈕與選取膠囊另加髮絲外框（淺黃在白卡上等）。
const FILL_BORDER_BELOW: f32 = 1.5;

/// Windows 強調色（DWM 著色色彩）改變的廣播訊息 `WM_DWMCOLORIZATIONCOLORCHANGED`
/// （系統匣與管理中心共用同一個定義）。
pub const WM_DWMCOLORIZATIONCOLORCHANGED: u32 = 0x0320;

/// 系統偏好需要重讀的私有訊息（`WM_APP + 0x0155`）：管理中心收到一連串 `WM_SETTINGCHANGE`
/// 時只投遞一次（合併重讀），系統匣在 `UISettings` 事件後也直接投遞這個訊息給管理中心。
pub const WM_SYSTEM_PREFS_CHANGED: u32 = 0x8000 + 0x0155;

/// `SPI_SETHIGHCONTRAST`
const SPI_SETHIGHCONTRAST: u32 = 0x0043;
/// `SPI_SETCLIENTAREAANIMATION`
const SPI_SETCLIENTAREAANIMATION: u32 = 0x1043;

/// `WM_SETTINGCHANGE` 的 `lParam` 字串中，會影響外觀、強調色或文字的區段；其他（環境變數、
/// 原則、地區設定…）不觸發重讀。
const APPEARANCE_SETTING_AREAS: [&str; 3] =
    ["ImmersiveColorSet", "WindowsThemeElement", "WindowMetrics"];

/// `WM_SETTINGCHANGE` 是否可能改變外觀、強調色、動畫或文字大小（`spi_action` 為 `wParam`，
/// `area` 為 `lParam` 指向的區段名稱）。
#[must_use]
pub fn setting_change_affects_appearance(spi_action: u32, area: Option<&str>) -> bool {
    spi_action == SPI_SETHIGHCONTRAST
        || spi_action == SPI_SETCLIENTAREAANIMATION
        || area.is_some_and(|a| APPEARANCE_SETTING_AREAS.contains(&a))
}

/// DeskKit 藍（淺色外觀；與 macOS `systemBlue` 相同 `#007AFF`）。
pub const DESKKIT_BLUE_LIGHT: ColorRgba = ColorRgba::new(0.0, 0.478, 1.0, 1.0);
/// DeskKit 藍（深色外觀；`#0A84FF`）。
pub const DESKKIT_BLUE_DARK: ColorRgba = ColorRgba::new(0.039, 0.518, 1.0, 1.0);

/// 目前快取的系統偏好。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SystemPrefs {
    /// 系統關閉了「動畫效果」（`SPI_GETCLIENTAREAANIMATION` 為 `FALSE`）
    pub reduce_motion: bool,
    /// Windows 強調色（`UISettings` 的 `Accent`；讀不到時為 `None`，改用 DeskKit 藍）
    pub system_accent: Option<ColorRgba>,
    /// Windows 強調色的淺一階（`AccentLight1`）：深色外觀用它，與 Windows 自己的深色介面一致
    pub system_accent_light: Option<ColorRgba>,
    /// Windows「文字大小」倍率（`1.0..=2.25`）
    pub text_scale: f32,
    /// Windows「透明效果」是否開啟（省電模式與遠端桌面時系統也會關閉）
    pub transparency: bool,
}

impl SystemPrefs {
    /// 讀不到任何系統值時的預設：保留動畫、DeskKit 藍、100% 文字。
    pub const DEFAULT: Self = Self {
        reduce_motion: false,
        system_accent: None,
        system_accent_light: None,
        text_scale: 1.0,
        transparency: true,
    };
}

impl Default for SystemPrefs {
    fn default() -> Self {
        Self::DEFAULT
    }
}

static PREFS: RwLock<SystemPrefs> = RwLock::new(SystemPrefs::DEFAULT);
/// 動畫熱路徑直接讀這個旗標（不取鎖）
static REDUCE_MOTION: AtomicBool = AtomicBool::new(false);
/// 省電模式或遠端桌面
static PLAIN_MOTION: AtomicBool = AtomicBool::new(false);
/// 使用者在管理中心選擇「強調色：跟隨系統」（預設）或「DeskKit 藍」
static ACCENT_FOLLOWS_SYSTEM: AtomicBool = AtomicBool::new(true);
/// 每次偏好實際改變就加一；需要重建快取圖（例如落點框位圖）的地方以此判斷是否過期
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// 目前快取的系統偏好。
#[must_use]
pub fn current() -> SystemPrefs {
    PREFS
        .read()
        .map_or_else(|poisoned| *poisoned.into_inner(), |guard| *guard)
}

/// 寫入新讀到的系統偏好（文字大小會先夾到合法範圍）；有改變時回傳 `true`。
///
/// 快取、動畫旗標與版本號都在持有寫入鎖時更新，任何讀者看到新版本號時快取必定已是新值。
pub fn store(prefs: SystemPrefs) -> bool {
    let prefs = SystemPrefs {
        text_scale: sanitize_text_scale(f64::from(prefs.text_scale)),
        ..prefs
    };
    let mut guard = PREFS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let changed = *guard != prefs;
    *guard = prefs;
    REDUCE_MOTION.store(prefs.reduce_motion, Ordering::Release);
    if changed {
        GENERATION.fetch_add(1, Ordering::Release);
    }
    drop(guard);
    changed
}

/// 系統是否要求減少動態（所有位移、縮放、彈簧動畫改為淡入淡出或立即切換）。
#[must_use]
#[inline]
pub fn reduce_motion() -> bool {
    REDUCE_MOTION.load(Ordering::Relaxed)
}

/// 設定目前是否為省電模式或遠端桌面（宿主隨遙測更新）。
pub fn set_plain_motion(plain: bool) {
    PLAIN_MOTION.store(plain, Ordering::Relaxed);
}

/// 省電模式或遠端桌面：持續的裝飾動態（走勢圖平移）改為直接到位，不影響互動回饋。
#[must_use]
#[inline]
pub fn plain_motion() -> bool {
    PLAIN_MOTION.load(Ordering::Relaxed)
}

/// 偏好的版本號：每次實際改變（含強調色選項）就遞增。
#[must_use]
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// 設定「強調色：跟隨系統／DeskKit 藍」；有改變時回傳 `true`。
pub fn set_accent_follows_system(follow: bool) -> bool {
    let changed = ACCENT_FOLLOWS_SYSTEM.swap(follow, Ordering::Relaxed) != follow;
    if changed {
        GENERATION.fetch_add(1, Ordering::Relaxed);
    }
    changed
}

/// 強調色是否跟隨系統。
#[must_use]
pub fn accent_follows_system() -> bool {
    ACCENT_FOLLOWS_SYSTEM.load(Ordering::Relaxed)
}

/// 目前要套用的 Windows 強調色：使用者選「跟隨系統」且讀得到系統色時回傳 `Some`
/// （深色外觀用 `AccentLight1`）；`None` 代表維持 DeskKit 藍原本的配色，不做任何修正。
#[must_use]
pub fn system_accent_for(dark_ui: bool) -> Option<ColorRgba> {
    let prefs = current();
    resolve_system_accent(
        accent_follows_system(),
        prefs.system_accent,
        prefs.system_accent_light,
        dark_ui,
    )
}

/// [`system_accent_for`] 的純函式版本（供測試與預覽）。
#[must_use]
pub fn resolve_system_accent(
    follow_system: bool,
    accent: Option<ColorRgba>,
    accent_light: Option<ColorRgba>,
    dark_ui: bool,
) -> Option<ColorRgba> {
    if !follow_system {
        return None;
    }
    let chosen = if dark_ui {
        accent_light.or(accent)
    } else {
        accent
    };
    chosen.map(|c| ColorRgba { a: 1.0, ..c })
}

/// 目前生效的強調色基準：Windows 強調色（見 [`system_accent_for`]）或 DeskKit 藍。
#[must_use]
pub fn effective_accent(dark_ui: bool) -> ColorRgba {
    system_accent_for(dark_ui).unwrap_or(if dark_ui {
        DESKKIT_BLUE_DARK
    } else {
        DESKKIT_BLUE_LIGHT
    })
}

// ---------------------------------------------------------------------------
// 系統值格式解析
// ---------------------------------------------------------------------------

/// `UISettings.GetColorValue` 回傳的 `Color { A, R, G, B }` 轉成不透明 [`ColorRgba`]。
#[must_use]
pub fn color_from_argb_bytes(_a: u8, r: u8, g: u8, b: u8) -> ColorRgba {
    ColorRgba::new(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        1.0,
    )
}

/// `DwmGetColorizationColor` 回傳的 `0xAARRGGBB` 轉成不透明 [`ColorRgba`]（忽略 DWM 的混合 alpha）。
#[must_use]
pub fn color_from_dwm_argb(argb: u32) -> ColorRgba {
    let [b, g, r, a] = argb.to_le_bytes();
    color_from_argb_bytes(a, r, g, b)
}

/// 把系統回報的文字大小（`UISettings.TextScaleFactor`，`1.0..=2.25`）夾到合法範圍；
/// 非有限值一律視為 100%。
#[must_use]
pub fn sanitize_text_scale(raw: f64) -> f32 {
    if !raw.is_finite() {
        return 1.0;
    }
    #[allow(clippy::cast_possible_truncation)]
    let value = raw as f32;
    value.clamp(TEXT_SCALE_MIN, TEXT_SCALE_MAX)
}

/// 命令列的文字大小百分比（例如 `150`）轉成倍率；超出 100–225 回傳 `None`。
#[must_use]
pub fn text_scale_from_percent(percent: u32) -> Option<f32> {
    if (100..=225).contains(&percent) {
        #[allow(clippy::cast_precision_loss)]
        Some(percent as f32 / 100.0)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// 對比度與強調色衍生
// ---------------------------------------------------------------------------

/// WCAG 2.1 相對亮度（忽略 alpha）。
#[must_use]
pub fn relative_luminance(c: ColorRgba) -> f32 {
    let lin = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

/// WCAG 2.1 對比度（`1.0..=21.0`，忽略 alpha）。
#[must_use]
pub fn contrast_ratio(a: ColorRgba, b: ColorRgba) -> f32 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// RGB 轉 HSL（`h` 為 `0.0..1.0`）。
#[must_use]
#[allow(clippy::many_single_char_names)] // 沿用 HSL 公式的標準符號（r g b h s l）
pub fn rgb_to_hsl(c: ColorRgba) -> (f32, f32, f32) {
    let (r, g, b) = (
        c.r.clamp(0.0, 1.0),
        c.g.clamp(0.0, 1.0),
        c.b.clamp(0.0, 1.0),
    );
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = f32::midpoint(max, min);
    let d = max - min;
    if d <= f32::EPSILON {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if (max - r).abs() <= f32::EPSILON {
        ((g - b) / d).rem_euclid(6.0)
    } else if (max - g).abs() <= f32::EPSILON {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h / 6.0, s, l)
}

/// HSL 轉 RGB（保留 `alpha`）。
#[must_use]
#[allow(clippy::many_single_char_names)] // 沿用 HSL 公式的標準符號（h s l p q t）
pub fn hsl_to_rgb(h: f32, s: f32, l: f32, alpha: f32) -> ColorRgba {
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    if s <= f32::EPSILON {
        return ColorRgba::new(l, l, l, alpha);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let channel = |t: f32| {
        let t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    ColorRgba::new(
        channel(h + 1.0 / 3.0),
        channel(h),
        channel(h - 1.0 / 3.0),
        alpha,
    )
}

/// 只沿明度方向（`target_l`）找出與 `color` 最接近、且對 `bg` 達到 `min_ratio` 的顏色；
/// 走到底仍不足時回傳 `None`。
fn search_lightness(
    color: ColorRgba,
    bg: ColorRgba,
    min_ratio: f32,
    target_l: f32,
) -> Option<ColorRgba> {
    let (h, s, l) = rgb_to_hsl(color);
    let at = |lightness: f32| hsl_to_rgb(h, s, lightness, color.a);
    if contrast_ratio(at(target_l), bg) < min_ratio {
        return None;
    }
    // 二分搜尋最小的明度改變量
    let (mut ok, mut bad) = (target_l, l);
    for _ in 0..24 {
        let mid = f32::midpoint(ok, bad);
        if contrast_ratio(at(mid), bg) >= min_ratio {
            ok = mid;
        } else {
            bad = mid;
        }
    }
    Some(at(ok))
}

/// 對比度守門：`color` 對 `bg` 未達 `min_ratio` 時，只調整明度（保留色相與飽和度）到剛好達標。
///
/// 先往遠離背景的方向（淺底變暗、深底變亮）找；做不到就試另一個方向；兩邊都做不到時回傳
/// 對比度最高的極端值。
#[must_use]
pub fn ensure_contrast(color: ColorRgba, bg: ColorRgba, min_ratio: f32) -> ColorRgba {
    if contrast_ratio(color, bg) >= min_ratio {
        return color;
    }
    let bg_is_lighter = relative_luminance(bg) >= relative_luminance(color);
    let (first, second) = if bg_is_lighter {
        (0.0, 1.0)
    } else {
        (1.0, 0.0)
    };
    search_lightness(color, bg, min_ratio, first)
        .or_else(|| search_lightness(color, bg, min_ratio, second))
        .unwrap_or_else(|| {
            let (h, s, _) = rgb_to_hsl(color);
            let dark = hsl_to_rgb(h, s, 0.0, color.a);
            let light = hsl_to_rgb(h, s, 1.0, color.a);
            if contrast_ratio(dark, bg) >= contrast_ratio(light, bg) {
                dark
            } else {
                light
            }
        })
}

/// 半透明元件的對比度守門：`color` 以不透明度 `alpha` 疊在 `bg` 上「實際畫出的顏色」對 `bg` 至少
/// `min_ratio`（例如 90% 的焦點環）。只調整明度；逐步提高純色的目標對比度直到疊色達標。
#[must_use]
pub fn ensure_translucent_contrast(
    color: ColorRgba,
    alpha: f32,
    bg: ColorRgba,
    min_ratio: f32,
) -> ColorRgba {
    let alpha = alpha.clamp(0.05, 1.0);
    let painted = |c: ColorRgba| composite(ColorRgba { a: alpha, ..c }, bg);
    let mut target = min_ratio;
    for _ in 0..80 {
        let candidate = ensure_contrast(color, bg, target);
        if contrast_ratio(painted(candidate), bg) >= min_ratio {
            return candidate;
        }
        target += 0.1;
    }
    ensure_contrast(color, bg, 21.0)
}

/// 由強調色基準衍生的整組介面色（已通過對比度守門）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AccentSet {
    /// 主要按鈕、選取列、選中分段、徽章、開關開啟軌道的填色
    pub fill: ColorRgba,
    /// 主要按鈕懸停時的填色（與 `on_fill` 的對比不低於 `fill`）
    pub fill_hover: ColorRgba,
    /// 填色上的文字（略透明的白或同色相的深色；以實際畫出的顏色計算，對 `fill` 至少 4.5:1）
    pub on_fill: ColorRgba,
    /// 開關開啟時的圓鈕（白鈕在軌道上不到 3:1 時改用深色）
    pub knob: ColorRgba,
    /// 焦點環、輸入欄外框、落點外框等元件色（對材質至少 3:1）
    pub ui: ColorRgba,
    /// 材質上的強調色文字（連結、「+ 新增類別」；對材質至少 4.5:1）
    pub link: ColorRgba,
    /// 填色與材質對比過低（< 1.5:1）：主要按鈕與選取膠囊需要髮絲外框才看得出邊界
    pub fill_needs_border: bool,
}

/// `top` 以它的不透明度疊在不透明的 `under` 上（實際畫出的顏色）。
fn composite(top: ColorRgba, under: ColorRgba) -> ColorRgba {
    let mix = |a: f32, b: f32| a * top.a + b * (1.0 - top.a);
    ColorRgba::new(
        mix(top.r, under.r),
        mix(top.g, under.g),
        mix(top.b, under.b),
        1.0,
    )
}

/// 文字畫在 `fill` 上的實際對比度（文字可能略透明）。
fn painted_contrast(text: ColorRgba, fill: ColorRgba) -> f32 {
    contrast_ratio(composite(text, fill), fill)
}

/// 由強調色基準與它所在的材質（不透明底色）衍生 [`AccentSet`]：
///
/// - 填色上的文字須達 4.5:1（以實際畫出的 93% 白計算）：只差一點就把填色加深（明度最多降 0.12）；
///   差太多（黃、淺綠）就保留原色，改用同色相的深色文字 `hsl(h, 0.6, 0.09)`。
/// - 開關圓鈕：白鈕對填色不到 3:1 時改用深色鈕。
/// - 元件色對材質須達 3:1、連結文字須達 4.5:1，不足時沿明度方向修正。
#[must_use]
pub fn derive_accent_set(base: ColorRgba, material: ColorRgba) -> AccentSet {
    let base = ColorRgba { a: 1.0, ..base };
    let (h, _, _) = rgb_to_hsl(base);
    let dark_on_fill = hsl_to_rgb(h, 0.6, 0.09, 1.0);
    let (fill, on_fill) = if painted_contrast(LIGHT_ON_FILL, base) >= MIN_TEXT_CONTRAST {
        (base, LIGHT_ON_FILL)
    } else {
        // 以實際畫出的 93% 白為準加深填色（略多一點餘裕，抵銷白字透明度造成的偏差）
        let darker = darken_for_text(base);
        let drop = rgb_to_hsl(base).2 - rgb_to_hsl(darker).2;
        if drop <= MAX_FILL_DARKEN || contrast_ratio(dark_on_fill, base) < MIN_TEXT_CONTRAST {
            (darker, LIGHT_ON_FILL)
        } else {
            (base, dark_on_fill)
        }
    };
    let white = ColorRgba::new(1.0, 1.0, 1.0, 1.0);
    let knob = if contrast_ratio(white, fill) >= MIN_UI_CONTRAST {
        white
    } else {
        dark_on_fill
    };
    // 懸停：白字時再暗一點、深字時再亮一點，文字對比只會更好
    let (fh, fs, fl) = rgb_to_hsl(fill);
    let hover_l = if on_fill == LIGHT_ON_FILL {
        (fl - 0.05).max(0.0)
    } else {
        (fl + 0.05).min(1.0)
    };
    AccentSet {
        fill,
        fill_hover: hsl_to_rgb(fh, fs, hover_l, 1.0),
        on_fill,
        knob,
        ui: ensure_contrast(base, material, MIN_UI_CONTRAST),
        link: ensure_contrast(base, material, MIN_TEXT_CONTRAST),
        fill_needs_border: contrast_ratio(fill, material) < FILL_BORDER_BELOW,
    }
}

/// 沿明度加深 `base`，直到略透明的白字（實際畫出的顏色）達到 4.5:1。
fn darken_for_text(base: ColorRgba) -> ColorRgba {
    let (h, s, l) = rgb_to_hsl(base);
    let at = |lightness: f32| hsl_to_rgb(h, s, lightness, 1.0);
    if painted_contrast(LIGHT_ON_FILL, at(0.0)) < MIN_TEXT_CONTRAST {
        return at(0.0);
    }
    let (mut ok, mut bad) = (0.0_f32, l);
    for _ in 0..24 {
        let mid = f32::midpoint(ok, bad);
        if painted_contrast(LIGHT_ON_FILL, at(mid)) >= MIN_TEXT_CONTRAST {
            ok = mid;
        } else {
            bad = mid;
        }
    }
    at(ok)
}

// ---------------------------------------------------------------------------
// 文字大小與非常駐介面縮放
// ---------------------------------------------------------------------------

/// 非常駐介面（管理中心）實際採用的整體縮放：依 Windows 文字大小放大，但不讓最小版面超出工作區。
///
/// `avail_dip` 是工作區在 100% 介面縮放下可用的 DIP 大小（已扣掉邊距），`min_dip` 是版面的最小
/// DIP 大小。回傳值 `>= 1.0`；工作區連 100% 的最小版面都放不下時維持 1.0（交給視窗自身的捲動）。
#[must_use]
pub fn fit_ui_scale(text_scale: f32, avail_dip: (f32, f32), min_dip: (f32, f32)) -> f32 {
    let wanted = sanitize_text_scale(f64::from(text_scale));
    let fit_w = avail_dip.0 / min_dip.0.max(1.0);
    let fit_h = avail_dip.1 / min_dip.1.max(1.0);
    wanted.min(fit_w).min(fit_h).max(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(r: u8, g: u8, b: u8) -> ColorRgba {
        color_from_argb_bytes(255, r, g, b)
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.005
    }

    #[test]
    fn parses_uisettings_and_dwm_colour_formats() {
        let c = color_from_argb_bytes(0x80, 0xFF, 0x8C, 0x00);
        assert!(close(c.r, 1.0) && close(c.g, 140.0 / 255.0) && close(c.b, 0.0));
        assert!(close(c.a, 1.0), "accent is always opaque");
        // DWM：0xAARRGGBB
        let d = color_from_dwm_argb(0xC4_10_7C_10);
        assert!(close(d.r, 16.0 / 255.0) && close(d.g, 124.0 / 255.0) && close(d.b, 16.0 / 255.0));
        assert!(close(d.a, 1.0));
    }

    #[test]
    fn text_scale_is_clamped_and_percent_parsed() {
        assert!(close(sanitize_text_scale(1.5), 1.5));
        assert!(close(sanitize_text_scale(0.5), 1.0));
        assert!(close(sanitize_text_scale(9.0), 2.25));
        assert!(close(sanitize_text_scale(f64::NAN), 1.0));
        assert_eq!(text_scale_from_percent(150), Some(1.5));
        assert_eq!(text_scale_from_percent(99), None);
        assert_eq!(text_scale_from_percent(226), None);
    }

    #[test]
    fn hsl_round_trip() {
        for c in [
            rgb(0, 122, 255),
            rgb(255, 140, 0),
            rgb(16, 124, 16),
            rgb(128, 128, 128),
        ] {
            let (h, s, l) = rgb_to_hsl(c);
            let back = hsl_to_rgb(h, s, l, 1.0);
            assert!(
                close(back.r, c.r) && close(back.g, c.g) && close(back.b, c.b),
                "{c:?}"
            );
        }
    }

    #[test]
    fn contrast_ratio_matches_wcag_reference_values() {
        let white = rgb(255, 255, 255);
        let black = rgb(0, 0, 0);
        assert!((contrast_ratio(white, black) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(white, white) - 1.0).abs() < 0.001);
        // #767676 on white is the classic 4.54:1 grey
        assert!((contrast_ratio(rgb(0x76, 0x76, 0x76), white) - 4.54).abs() < 0.02);
    }

    #[test]
    fn ensure_contrast_moves_only_lightness_and_stops_at_threshold() {
        let white = rgb(255, 255, 255);
        let yellow = rgb(255, 185, 0);
        let fixed = ensure_contrast(yellow, white, MIN_UI_CONTRAST);
        let ratio = contrast_ratio(fixed, white);
        assert!(
            (MIN_UI_CONTRAST..MIN_UI_CONTRAST + 0.1).contains(&ratio),
            "{ratio}"
        );
        let (h0, s0, _) = rgb_to_hsl(yellow);
        let (h1, s1, _) = rgb_to_hsl(fixed);
        assert!(
            close(h0, h1) && close(s0, s1),
            "hue and saturation are preserved"
        );
        // 已達標的顏色原樣返回
        let blue = rgb(0, 90, 200);
        assert_eq!(ensure_contrast(blue, white, MIN_UI_CONTRAST), blue);
        // 深色底：往亮的方向修
        let dark_bg = rgb(30, 30, 32);
        let navy = rgb(0, 30, 90);
        let lifted = ensure_contrast(navy, dark_bg, MIN_UI_CONTRAST);
        assert!(contrast_ratio(lifted, dark_bg) >= MIN_UI_CONTRAST);
        assert!(relative_luminance(lifted) > relative_luminance(navy));
    }

    #[test]
    fn translucent_guard_checks_the_painted_colour() {
        // 90% 焦點環：純色剛好 3:1 時，疊在卡片上畫出來會掉到 3:1 以下；守門以疊色計算
        for (bg, accents) in [
            (
                rgb(252, 252, 253),
                [rgb(255, 185, 0), rgb(255, 140, 0), rgb(0, 204, 106)],
            ),
            (
                rgb(41, 41, 42),
                [rgb(16, 124, 16), rgb(0, 50, 120), rgb(232, 17, 35)],
            ),
        ] {
            for accent in accents {
                for alpha in [0.9, 0.55] {
                    let fixed = ensure_translucent_contrast(accent, alpha, bg, MIN_UI_CONTRAST);
                    let painted = composite(ColorRgba { a: alpha, ..fixed }, bg);
                    let ratio = contrast_ratio(painted, bg);
                    assert!(ratio >= MIN_UI_CONTRAST, "{accent:?} @ {alpha}: {ratio}");
                    let (h0, _, _) = rgb_to_hsl(accent);
                    let (h1, _, _) = rgb_to_hsl(fixed);
                    assert!(close(h0, h1), "hue is preserved");
                }
            }
        }
    }

    #[test]
    fn accent_set_meets_text_knob_and_ui_contrast_for_any_hue() {
        let light_card = rgb(252, 252, 253);
        let dark_card = rgb(41, 41, 42);
        let accents = [
            DESKKIT_BLUE_LIGHT,
            DESKKIT_BLUE_DARK,
            rgb(0, 120, 212),
            rgb(255, 140, 0),
            rgb(255, 185, 0),
            rgb(16, 124, 16),
            rgb(0, 204, 106),
            rgb(0, 153, 188),
            rgb(232, 17, 35),
            rgb(0, 30, 90),
            rgb(194, 57, 179),
            rgb(118, 118, 118),
        ];
        for accent in accents {
            for material in [light_card, dark_card] {
                let set = derive_accent_set(accent, material);
                // 以實際畫出的（略透明）文字計算
                assert!(
                    painted_contrast(set.on_fill, set.fill) >= MIN_TEXT_CONTRAST - 0.01,
                    "text on {accent:?}"
                );
                assert!(
                    contrast_ratio(set.knob, set.fill) >= MIN_UI_CONTRAST - 0.01,
                    "knob on {accent:?}"
                );
                assert!(
                    contrast_ratio(set.ui, material) >= MIN_UI_CONTRAST - 0.01,
                    "ui {accent:?} on {material:?}"
                );
                assert!(
                    contrast_ratio(set.link, material) >= MIN_TEXT_CONTRAST - 0.01,
                    "link {accent:?} on {material:?}"
                );
                assert!(
                    painted_contrast(set.on_fill, set.fill_hover)
                        >= painted_contrast(set.on_fill, set.fill) - 0.01
                );
            }
        }
    }

    #[test]
    fn light_accents_keep_their_hue_and_use_hue_tinted_dark_text() {
        let yellow = rgb(255, 185, 0);
        let set = derive_accent_set(yellow, rgb(255, 255, 255));
        assert_eq!(set.fill, yellow, "yellow is not turned brown");
        assert!(relative_luminance(set.on_fill) < 0.05);
        let (h_text, s_text, _) = rgb_to_hsl(set.on_fill);
        assert!(close(h_text, rgb_to_hsl(yellow).0) && close(s_text, 0.6));
        assert!(
            set.knob != rgb(255, 255, 255),
            "white knob is too faint on yellow"
        );
        // 很淡的強調色在白卡上幾乎看不出邊界：加髮絲外框
        assert!(derive_accent_set(rgb(255, 230, 120), rgb(255, 255, 255)).fill_needs_border);
        // 藍綠（teal）只需小幅加深就能保留白字
        let teal = derive_accent_set(rgb(0, 153, 188), rgb(255, 255, 255));
        assert!(relative_luminance(teal.on_fill) > 0.9);
        assert!(!teal.fill_needs_border);
    }

    #[test]
    fn system_accent_resolution_honours_choice_and_dark_variant() {
        let orange = rgb(255, 140, 0);
        let orange_light = rgb(255, 170, 60);
        assert_eq!(
            resolve_system_accent(true, Some(orange), Some(orange_light), false),
            Some(orange)
        );
        assert_eq!(
            resolve_system_accent(true, Some(orange), Some(orange_light), true),
            Some(orange_light),
            "dark UI uses AccentLight1 like Windows"
        );
        assert_eq!(
            resolve_system_accent(true, Some(orange), None, true),
            Some(orange)
        );
        assert_eq!(resolve_system_accent(false, Some(orange), None, true), None);
        assert_eq!(resolve_system_accent(true, None, None, false), None);
    }

    #[test]
    fn only_appearance_related_setting_changes_trigger_a_refresh() {
        assert!(setting_change_affects_appearance(
            0,
            Some("ImmersiveColorSet")
        ));
        assert!(setting_change_affects_appearance(0, Some("WindowMetrics")));
        assert!(setting_change_affects_appearance(0x0043, None));
        assert!(setting_change_affects_appearance(0x1043, None));
        assert!(!setting_change_affects_appearance(0, Some("Environment")));
        assert!(!setting_change_affects_appearance(0, Some("intl")));
        assert!(!setting_change_affects_appearance(0, None));
    }

    #[test]
    fn ui_scale_follows_text_size_but_keeps_min_layout_on_screen() {
        let min = (720.0, 480.0);
        assert!(close(fit_ui_scale(1.5, (1896.0, 1016.0), min), 1.5));
        assert!(close(fit_ui_scale(1.0, (1896.0, 1016.0), min), 1.0));
        // 1366×768 工作區：高度只容得下約 1.53 倍
        let capped = fit_ui_scale(2.25, (1342.0, 704.0), min);
        assert!(capped < 2.25 && capped * min.1 <= 704.0 + 0.01, "{capped}");
        // 連 100% 都放不下：維持 1.0，不縮小
        assert!(close(fit_ui_scale(1.5, (600.0, 400.0), min), 1.0));
    }
}
