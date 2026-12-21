//! 桌面輕量提示（`FP-69`）的幾何與時間軸：純資料運算，繪製（`painter`）、視窗命中測試
//! （`deskkit-desktop::toast_window`）與宿主共用同一份計算，「畫在哪就點得到哪」。
//!
//! 外觀與 macOS／iOS 的復原提示相同：深色半透明膠囊（底下是自模糊桌布），13 DIP 白字，
//! 細分隔線後接強調色的動作（「復原」）；第一次使用時多一行說明，改為圓角卡片（動作靠右、與標題同一基線，
//! 不畫分隔線）。240 ms 進場（淡入、朝最終位置移動 6 DIP、0.97 → 1 縮放）、180 ms 退場（淡出並往遠離卡片的方向
//! 漂移 4 DIP）；游標停在提示上時暫停倒數。可重複使用（`FP-68` 的移除副本復原也用它）。

#![forbid(unsafe_code)]

use std::time::Duration;

use deskkit_common::ColorRgba;

/// 提示的材質與文字顏色（`FP-97`：依系統的淺色／深色模式選擇，見 [`material`]）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToastMaterial {
    /// 自模糊（並降低飽和度的）桌布上蓋的中性色
    pub tint_over_wallpaper: ColorRgba,
    /// 沒有桌布快取時的不透明底色
    pub tint_solid: ColorRgba,
    /// 主文字
    pub text: ColorRgba,
    /// 一次性說明
    pub detail: ColorRgba,
    /// 「復原」的強調色
    pub accent: ColorRgba,
    /// 游標停在「復原」上時的強調色：膠囊讓底色往文字的方向靠近，文字往反方向移一些，對比維持
    /// ≥ 4.5:1（[`action_colors`]，有測試）
    pub accent_hover: ColorRgba,
    /// 按住「復原」時的強調色（膠囊更濃，文字再往反方向移）
    pub accent_pressed: ColorRgba,
    /// 方向性玻璃切邊：頂緣高光（卡片詞彙 `surface_border`，Quiet Glass 規範）
    pub border_top: ColorRgba,
    /// 方向性玻璃切邊：底緣淡出（卡片詞彙 `surface_border_bottom`）
    pub border_bottom: ColorRgba,
    /// 頂部內高光（卡片詞彙 `surface_top_sheen`；`a ≤ 0.001` 時停用）
    pub sheen: ColorRgba,
    /// 游標停在「復原」上時的膠囊底色（按住時不透明度 ×[`PILL_PRESSED_GAIN`]）
    pub pill: ColorRgba,
    /// 投影的整體濃度倍率（淺色材質的投影較淡）
    pub shadow: f32,
    /// 底下桌布裁切的飽和度（[`WALLPAPER_SATURATION`]；1 = 不處理）
    pub saturation: f32,
}

/// 深色材質：通透玻璃——自模糊桌布（飽和度 [`WALLPAPER_SATURATION`]）上疊 0.78 的中性深灰
/// （帶一點藍灰色調）。不透明度的下限由純白桌布上「復原」的對比決定（0.75 只有 4.22:1，有測試）；
/// 降低飽和度後鮮豔桌布上也維持中性（`FP-110`）。
pub const DARK: ToastMaterial = ToastMaterial {
    tint_over_wallpaper: ColorRgba::new(0.094, 0.102, 0.133, 0.78),
    tint_solid: ColorRgba::new(0.11, 0.118, 0.145, 0.90),
    text: ColorRgba::new(1.0, 1.0, 1.0, 0.96),
    detail: ColorRgba::new(1.0, 1.0, 1.0, 0.70),
    // 深色材質上的系統藍：比 macOS 深色 `systemBlue`（0.25, 0.61, 1.0）亮，讓最壞情況（純白桌布）下
    // 對比仍 ≥ 4.5:1（有測試）。管理中心的「復原」在管理中心自己的底上，沿用管理中心主題的強調色（`G7`）。
    accent: ColorRgba::new(0.52, 0.78, 1.0, 1.0),
    // 膠囊把底色提亮：文字跟著再亮一些（純白桌布上懸停 4.59:1、按住 4.71:1）
    accent_hover: ColorRgba::new(0.68, 0.88, 1.0, 1.0),
    accent_pressed: ColorRgba::new(0.84, 0.95, 1.0, 1.0),
    // Quiet Glass 方向性玻璃切邊＋頂部內高光（卡片詞彙，僅提示使用）
    border_top: ColorRgba::new(1.0, 1.0, 1.0, 0.22),
    border_bottom: ColorRgba::new(1.0, 1.0, 1.0, 0.04),
    sheen: ColorRgba::new(1.0, 1.0, 1.0, 0.14),
    pill: ColorRgba::new(1.0, 1.0, 1.0, 0.10),
    shadow: 1.0,
    saturation: WALLPAPER_SATURATION,
};

/// 淺色材質（`FP-97`）：通透玻璃——自模糊桌布上疊 0.80 的近白、深色字。強調色比 macOS 淺色 `systemBlue`
/// （0, 0.48, 1.0）深，讓最壞情況（純黑桌布）下「復原」的對比仍 ≥ 4.5:1；不透明度的下限也由它決定
/// （0.78 只有 4.49:1，有測試）。
pub const LIGHT: ToastMaterial = ToastMaterial {
    tint_over_wallpaper: ColorRgba::new(0.985, 0.988, 0.995, 0.80),
    tint_solid: ColorRgba::new(0.96, 0.96, 0.97, 0.94),
    text: ColorRgba::new(0.0, 0.0, 0.0, 0.88),
    detail: ColorRgba::new(0.0, 0.0, 0.0, 0.62),
    accent: ColorRgba::new(0.0, 0.30, 0.70, 1.0),
    // 膠囊把底色壓暗：文字跟著再深一些（純黑桌布上懸停 4.82:1、按住 4.97:1）
    accent_hover: ColorRgba::new(0.0, 0.26, 0.62, 1.0),
    accent_pressed: ColorRgba::new(0.0, 0.23, 0.56, 1.0),
    // Quiet Glass 方向性玻璃切邊＋頂部內高光（卡片詞彙，僅提示使用）
    border_top: ColorRgba::new(1.0, 1.0, 1.0, 0.82),
    border_bottom: ColorRgba::new(1.0, 1.0, 1.0, 0.44),
    sheen: ColorRgba::new(1.0, 1.0, 1.0, 0.55),
    pill: ColorRgba::new(0.0, 0.0, 0.0, 0.07),
    shadow: 0.7,
    saturation: WALLPAPER_SATURATION,
};

/// 按住「復原」時膠囊不透明度的倍率。
pub const PILL_PRESSED_GAIN: f32 = 1.6;

/// 「復原」這一幀的 (膠囊底色, 文字色)（純函式；繪製與對比測試共用）。沒有懸停也沒有按住時沒有膠囊、
/// 文字為 [`ToastMaterial::accent`]；懸停與按住時膠囊與文字一起改變，對比都 ≥ 4.5:1（有測試）。
#[must_use]
pub fn action_colors(
    m: &ToastMaterial,
    hover: bool,
    pressed: bool,
) -> (Option<ColorRgba>, ColorRgba) {
    if pressed {
        let pill = ColorRgba {
            a: (m.pill.a * PILL_PRESSED_GAIN).min(1.0),
            ..m.pill
        };
        (Some(pill), m.accent_pressed)
    } else if hover {
        (Some(m.pill), m.accent_hover)
    } else {
        (None, m.accent)
    }
}

/// 依系統的淺色／深色模式選擇材質（純函式；高對比時繪製端改用系統色，不使用這裡的顏色）。
#[must_use]
pub const fn material(system_light: bool) -> ToastMaterial {
    if system_light { LIGHT } else { DARK }
}

/// 提示底下自模糊桌布裁切的飽和度（`FP-110`；1 = 原圖，0 = 灰階）。每次顯示以 Direct2D 飽和度效果
/// 處理一次並快取，之後每幀只畫快取的點陣圖。
pub const WALLPAPER_SATURATION: f32 = 0.2;

/// 以 Direct2D 飽和度效果的矩陣（亮度權重 0.213／0.715／0.072）降低飽和度（純函式；測試與量測用，
/// 繪製端由 `CLSID_D2D1Saturation` 計算）。
#[must_use]
pub fn desaturate(c: ColorRgba, saturation: f32) -> ColorRgba {
    let s = saturation.clamp(0.0, 1.0);
    let luma = 0.072_f32.mul_add(c.b, 0.213_f32.mul_add(c.r, 0.715 * c.g));
    let mix = |v: f32| (v - luma).mul_add(s, luma).clamp(0.0, 1.0);
    ColorRgba::new(mix(c.r), mix(c.g), mix(c.b), c.a)
}

/// 色彩的彩度（RGB 最大值減最小值，0 = 完全中性；材質中性程度的量測用）。
#[must_use]
pub fn chroma(c: ColorRgba) -> f32 {
    c.r.max(c.g).max(c.b) - c.r.min(c.g).min(c.b)
}

/// `top` 以它的不透明度疊在不透明的 `under` 上（材質量測用）。
#[must_use]
pub fn over(top: ColorRgba, under: ColorRgba) -> ColorRgba {
    let mix = |a: f32, b: f32| (a - b).mul_add(top.a, b);
    ColorRgba::new(
        mix(top.r, under.r),
        mix(top.g, under.g),
        mix(top.b, under.b),
        1.0,
    )
}

/// 懸停時「復原」的文字往遠離膠囊的方向（深色材質提亮、淺色材質壓暗）混合的比例（跟隨 Windows
/// 強調色時，比照 [`DARK`]／[`LIGHT`] 調校過的懸停色）。
const ACCENT_HOVER_SHIFT: f32 = 0.35;
/// 按住時的混合比例。
const ACCENT_PRESSED_SHIFT: f32 = 0.5;

/// 材質對比度最差的底色：深色材質疊在（模糊後的）純白桌布上，淺色材質疊在純黑桌布上。
fn worst_case_backdrop(m: &ToastMaterial, light: bool) -> ColorRgba {
    let wallpaper = if light {
        ColorRgba::new(0.0, 0.0, 0.0, 1.0)
    } else {
        ColorRgba::new(1.0, 1.0, 1.0, 1.0)
    };
    over(m.tint_over_wallpaper, wallpaper)
}

/// 以 Windows 強調色取代材質的「復原」三種顏色（`FP-23` × `FP-97`，純函式）：平常、懸停、按住各自以
/// 對比度守門只調整明度，在材質最壞的底色（含懸停與按住的膠囊）上仍 ≥ 4.5:1；懸停與按住時文字再往
/// 遠離膠囊的方向移一些，與調校過的藍色相同有回饋。`system` 為 `None` 時原樣回傳。
#[must_use]
pub fn with_system_accent(
    m: ToastMaterial,
    light: bool,
    system: Option<ColorRgba>,
) -> ToastMaterial {
    use deskkit_common::system_prefs::{MIN_TEXT_CONTRAST, ensure_contrast};
    let Some(system) = system else {
        return m;
    };
    let base = ColorRgba { a: 1.0, ..system };
    let bg = worst_case_backdrop(&m, light);
    let toward = if light {
        ColorRgba::new(0.0, 0.0, 0.0, 1.0)
    } else {
        ColorRgba::new(1.0, 1.0, 1.0, 1.0)
    };
    let (hover_pill, _) = action_colors(&m, true, false);
    let (pressed_pill, _) = action_colors(&m, true, true);
    let shifted = |amount: f32, pill: Option<ColorRgba>| {
        let under = pill.map_or(bg, |p| over(p, bg));
        ensure_contrast(
            over(
                ColorRgba {
                    a: amount,
                    ..toward
                },
                base,
            ),
            under,
            MIN_TEXT_CONTRAST,
        )
    };
    ToastMaterial {
        accent: ensure_contrast(base, bg, MIN_TEXT_CONTRAST),
        accent_hover: shifted(ACCENT_HOVER_SHIFT, hover_pill),
        accent_pressed: shifted(ACCENT_PRESSED_SHIFT, pressed_pill),
        ..m
    }
}

/// 卡片主題對應的材質，強調色跟隨系統且讀得到 Windows 強調色時「復原」改用它（深色材質用淺一階
/// `AccentLight1`，與 Windows 深色外觀相同）；否則為調校過的 [`DARK`]／[`LIGHT`]。結果依系統偏好
/// 版本號快取，提示的每個影格不重跑對比度搜尋（主迴圈只在顯示、換主題與系統偏好改變時取用）。
#[must_use]
pub fn themed_material(light: bool) -> ToastMaterial {
    use deskkit_common::system_prefs;
    thread_local! {
        static CACHE: std::cell::Cell<[Option<(u64, ToastMaterial)>; 2]> =
            const { std::cell::Cell::new([None, None]) };
    }
    let generation = system_prefs::generation();
    let slot = usize::from(light);
    if let Some((cached_gen, m)) = CACHE.with(std::cell::Cell::get)[slot] {
        if cached_gen == generation {
            return m;
        }
    }
    let m = with_system_accent(
        material(light),
        light,
        system_prefs::system_accent_for(!light),
    );
    CACHE.with(|c| {
        let mut entries = c.get();
        entries[slot] = Some((generation, m));
        c.set(entries);
    });
    m
}

/// 主文字字級 (DIP)。
pub const MESSAGE_SIZE: f32 = 13.0;
/// 主文字字重。
pub const MESSAGE_WEIGHT: u16 = 500;
/// 動作字重（強調色）。
pub const ACTION_WEIGHT: u16 = 600;
/// 說明字級 (DIP)。
pub const DETAIL_SIZE: f32 = 12.0;
/// 單行提示的高度 (DIP)；圓角半徑為一半（膠囊）。
pub const SINGLE_LINE_HEIGHT: f32 = 34.0;
/// 左右內距 (DIP)。
pub const PAD_X: f32 = 16.0;
/// 主文字與分隔線之間的距離 (DIP)。
pub const DIVIDER_GAP: f32 = 12.0;
/// 分隔線與動作之間的距離 (DIP)：等於左右內距，懸停時的膠囊（四周內縮 [`PILL_INSET`]）左右對稱、
/// 「復原」置中，膠囊與分隔線之間也留 5 DIP。
pub const ACTION_GAP: f32 = PAD_X;
/// 懸停膠囊與本體上、下、右緣的距離 (DIP)：與本體同心（半徑 = 本體半徑 − 5）。
pub const PILL_INSET: f32 = 5.0;
/// 主文字最寬 (DIP)；超過時以省略號結尾（`DWRITE_TRIMMING`）。
pub const MESSAGE_MAX_W: f32 = 280.0;
/// 提示與工作區邊緣至少保留的距離 (DIP)。
pub const EDGE_MARGIN: f32 = 8.0;
/// 有說明時的上下內距 (DIP)。
const PAD_Y: f32 = 10.0;
/// 第一行的高度 (DIP)。
const LINE_H: f32 = 18.0;
/// 說明每行的高度 (DIP)。
const DETAIL_LINE_H: f32 = 17.0;
/// 第一行與說明之間的距離 (DIP)。
const DETAIL_GAP: f32 = 4.0;
/// 說明最寬 (DIP)；超過時換行。
pub const DETAIL_MAX_W: f32 = 300.0;
/// 有說明時的圓角半徑 (DIP)。
const CARD_RADIUS: f32 = 14.0;
/// 視窗四周留給投影的透明外擴邊 (DIP)；這一圈一律透傳給桌面。
pub const SHADOW_OUTSET: f32 = 14.0;
/// 提示與卡片之間的距離 (DIP)。
pub const CARD_GAP: f32 = 10.0;

/// 預設顯示時間（不含懸停）。
pub const LIFETIME: Duration = Duration::from_secs(6);
/// 附一次性說明時的顯示時間（多一行字要讀）。
pub const LIFETIME_WITH_DETAIL: Duration = Duration::from_secs(9);
/// 進場（淡入、位移、縮放）的時間。
pub const FADE_IN: Duration = Duration::from_millis(240);
/// 退場（淡出並漂移）的時間。
pub const FADE: Duration = Duration::from_millis(180);
/// 退場時往遠離卡片的方向漂移的距離 (DIP)。
pub const EXIT_DRIFT: f32 = 4.0;
/// 進場時朝最終位置移動的距離 (DIP)。
pub const ENTRANCE_SHIFT: f32 = 6.0;
/// 進場開始時的縮放。
pub const ENTRANCE_SCALE: f32 = 0.97;
/// 淡出途中游標移回提示：淡回來，離開後再給這麼多時間。
pub const RESUME_AFTER_HOVER: Duration = Duration::from_millis(1500);

/// 矩形（提示座標，DIP；原點為提示本體左上角，不含投影外擴邊）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToastRect {
    /// 左
    pub left: f32,
    /// 上
    pub top: f32,
    /// 右
    pub right: f32,
    /// 下
    pub bottom: f32,
}

impl ToastRect {
    /// 點是否在矩形內（含邊界）。
    #[must_use]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

/// 提示的版面（DIP）。
#[derive(Debug, Clone, PartialEq)]
pub struct ToastLayout {
    /// 本體寬度
    pub width: f32,
    /// 本體高度
    pub height: f32,
    /// 圓角半徑（單行時為高度的一半）
    pub radius: f32,
    /// 主文字
    pub message: ToastRect,
    /// 分隔線的 x（單行且有動作時；有說明的卡片不畫分隔線）
    pub divider_x: Option<f32>,
    /// 動作文字（有動作時）
    pub action: Option<ToastRect>,
    /// 動作的點擊範圍：分隔線（卡片為動作左側 12 DIP）到右緣、第一行整個高度（比文字大，好點）
    pub action_hit: Option<ToastRect>,
    /// 說明文字（有說明時）
    pub detail: Option<ToastRect>,
}

impl ToastLayout {
    /// 點（提示座標）是否落在動作上。
    #[must_use]
    pub fn hits_action(&self, x: f32, y: f32) -> bool {
        self.action_hit.is_some_and(|r| r.contains(x, y))
    }
}

/// 一幀提示的繪製內容（[`crate::WidgetSurface::draw_toast`] 與離屏預覽共用）。
#[derive(Debug, Clone, Copy)]
pub struct ToastPacket<'a> {
    /// 版面（[`layout`] 的結果）
    pub layout: &'a ToastLayout,
    /// 主文字
    pub message: &'a str,
    /// 動作文字（「復原」）
    pub action: Option<&'a str>,
    /// 一次性說明
    pub detail: Option<&'a str>,
    /// 視窗 DPI 縮放比
    pub dpi_scale: f32,
    /// 提示本體左上角的螢幕座標（實體像素；自模糊桌布裁切用）
    pub screen_origin_px: (i32, i32),
    /// 整體不透明度（淡入淡出）
    pub alpha: f32,
    /// 進場與退場的水平位移 (DIP；正值向右)：提示在卡片側邊時使用
    pub offset_x: f32,
    /// 進場與退場位移 (DIP；正值向下)：提示在卡片下方時由下往上滑到定位、退場時再往下漂移
    pub offset_y: f32,
    /// 進場縮放（0.97 → 1，以本體中心為準）
    pub scale: f32,
    /// 游標停在動作上
    pub action_hover: bool,
    /// 正在按住動作
    pub action_pressed: bool,
    /// 材質與文字顏色（[`material`]，依系統的淺色／深色模式）
    pub material: ToastMaterial,
    /// 高對比時的系統色（`None` = 一般外觀）：不透明底色、`COLOR_WINDOW`／`COLOR_WINDOWTEXT`／`COLOR_HOTLIGHT`
    pub high_contrast: Option<crate::HighContrastPalette>,
    /// 這則提示的幾何與文字版面快取（每次顯示建立一個；`None` = 每幀重建，離屏預覽用）
    pub cache: Option<&'a crate::ToastDrawCache>,
}

/// 依量測好的文字寬度計算版面。`detail` 為說明換行後的 `(最寬一行, 行數)`（見
/// `PaintResourceCache::measure_balanced_wrap`；繪製端以說明框的寬度換行，行數一致）。主文字超過
/// [`MESSAGE_MAX_W`] 時截在該寬度（繪製端以省略號結尾）。
#[must_use]
pub fn layout(message_w: f32, action_w: Option<f32>, detail: Option<(f32, u32)>) -> ToastLayout {
    let message_w = message_w.clamp(0.0, MESSAGE_MAX_W).ceil();
    let action_w = action_w.map(|w| w.max(0.0).ceil());
    let line_w = message_w + action_w.map_or(0.0, |a| DIVIDER_GAP + 1.0 + ACTION_GAP + a);
    #[allow(clippy::cast_precision_loss)]
    let detail_lines = detail.map(|(_, lines)| lines.clamp(1, 6) as f32);
    let detail_box_w = detail.map(|(w, _)| w.clamp(0.0, DETAIL_MAX_W).ceil());
    let width = (line_w.max(detail_box_w.unwrap_or(0.0)) + 2.0 * PAD_X).ceil();
    let (height, line_top, radius) = match detail_lines {
        None => (SINGLE_LINE_HEIGHT, 0.0, SINGLE_LINE_HEIGHT * 0.5),
        Some(lines) => (
            (PAD_Y + LINE_H + DETAIL_GAP + lines * DETAIL_LINE_H + PAD_Y).ceil(),
            PAD_Y,
            CARD_RADIUS,
        ),
    };
    let line_h = if detail_lines.is_some() {
        LINE_H
    } else {
        SINGLE_LINE_HEIGHT
    };
    let message = ToastRect {
        left: PAD_X,
        top: line_top,
        right: PAD_X + message_w,
        bottom: line_top + line_h,
    };
    // 單行：動作在分隔線後 16 DIP；有說明的卡片：動作靠右對齊（不畫分隔線）
    let action = action_w.map(|a| {
        let left = if detail_lines.is_some() {
            width - PAD_X - a
        } else {
            message.right + DIVIDER_GAP + 1.0 + ACTION_GAP
        };
        ToastRect {
            left,
            top: line_top,
            right: left + a,
            bottom: line_top + line_h,
        }
    });
    let divider_x = action
        .filter(|_| detail_lines.is_none())
        .map(|a| a.left - ACTION_GAP - 0.5);
    let action_hit = action.map(|a| ToastRect {
        left: a.left - ACTION_GAP,
        top: 0.0,
        right: width,
        bottom: if detail_lines.is_some() {
            line_top + line_h + DETAIL_GAP
        } else {
            height
        },
    });
    let detail = detail_lines.map(|lines| {
        let top = line_top + line_h + DETAIL_GAP;
        // 說明框的寬度就是量測時換行的寬度：繪製端以它換行，行數與量測相同
        ToastRect {
            left: PAD_X,
            top,
            right: PAD_X + detail_box_w.unwrap_or(0.0),
            bottom: top + lines * DETAIL_LINE_H,
        }
    });
    ToastLayout {
        width,
        height,
        radius,
        message,
        divider_x,
        action,
        action_hit,
        detail,
    }
}

/// 游標停在「復原」上時的膠囊 (矩形, 圓角半徑)（純函式；繪製用）：與本體同心——上、右緣內縮
/// [`PILL_INSET`]，左右對稱讓「復原」置中；單行時下緣同樣內縮（半徑 = 本體半徑 − 5），有說明的卡片
/// 以第一行為中心上下對稱（半徑 = 卡片圓角 − 5）。
#[must_use]
pub fn action_pill(l: &ToastLayout) -> Option<(ToastRect, f32)> {
    let a = l.action?;
    let right = l.width - PILL_INSET;
    let left = a.left - (right - a.right);
    let top = PILL_INSET;
    let bottom = if l.detail.is_some() {
        a.top + a.bottom - top
    } else {
        l.height - PILL_INSET
    };
    Some((
        ToastRect {
            left,
            top,
            right,
            bottom,
        },
        (l.radius - PILL_INSET).max(0.0),
    ))
}

/// 提示本體在螢幕上的左上角（實體像素）：卡片正下方置中、隔 [`CARD_GAP`]；下方到工作區底（內縮
/// [`EDGE_MARGIN`]）放不下時改放卡片上方；左右夾在內縮後的工作區內。會蓋到桌面圖示（`icons`）時
/// 依序改試上方、右側、左側（側邊與卡片垂直置中），都會蓋到（或放不下）時維持原規則。
/// 所有矩形為 `(x, y, 寬, 高)`。
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub fn place_near_card(
    card: (i32, i32, i32, i32),
    toast_px: (i32, i32),
    work_area: (i32, i32, i32, i32),
    scale: f32,
    icons: &[(i32, i32, i32, i32)],
) -> (i32, i32) {
    let (cx, cy, cw, ch) = card;
    let (tw, th) = toast_px;
    let (wx, wy, ww, wh) = work_area;
    let gap = (CARD_GAP * scale.max(0.5)).round() as i32;
    let m = (EDGE_MARGIN * scale.max(0.5)).round() as i32;
    let (top, bottom) = (wy + m, wy + wh - m);
    let (left, right) = (wx + m, wx + ww - m);
    let below = cy + ch + gap;
    let above = cy - gap - th;
    let x = (cx + (cw - tw) / 2).clamp(left, (right - tw).max(left));
    let covers_icon = |(x, y): (i32, i32)| {
        icons
            .iter()
            .any(|&(ix, iy, iw, ih)| x < ix + iw && ix < x + tw && y < iy + ih && iy < y + th)
    };
    let fits = |(x, y): (i32, i32)| x >= left && x + tw <= right && y >= top && y + th <= bottom;
    // 側邊：與卡片垂直置中（夾在工作區內）
    let side_y = (cy + (ch - th) / 2).clamp(top, (bottom - th).max(top));
    let candidates = [
        (x, below),
        (x, above),
        (cx + cw + gap, side_y),
        (cx - gap - tw, side_y),
    ];
    if let Some(&spot) = candidates.iter().find(|&&p| fits(p) && !covers_icon(p)) {
        return spot;
    }
    // 每一邊都會蓋到圖示或放不下：下方、上方，最後疊在卡片底部內側（卡片幾乎佔滿工作區高度）
    let y = if fits((x, below)) {
        below
    } else if fits((x, above)) {
        above
    } else {
        (cy + ch - gap - th).clamp(top, (bottom - th).max(top))
    };
    (x, y)
}

/// 一幀的進退場動態：整體不透明度、位移 (DIP) 與以本體中心為準的縮放。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToastMotion {
    /// 整體不透明度
    pub alpha: f32,
    /// 位移 (DIP)
    pub offset: (f32, f32),
    /// 縮放（0.97 → 1）
    pub scale: f32,
}

/// 依時間軸求出這一幀的動態（純函式）：進場時從遠離卡片 [`ENTRANCE_SHIFT`] 的位置滑到定位並由
/// [`ENTRANCE_SCALE`] 放大到 1，退場時往遠離卡片的方向漂移 [`EXIT_DRIFT`]。`motion` 為系統的
/// 「動畫效果」（關閉時只淡入淡出）；`away` 見 [`crate::toast_gesture::away_from_card`]。
#[must_use]
pub fn motion(timeline: &ToastTimeline, motion: bool, away: (f32, f32)) -> ToastMotion {
    let (rest, drift) = if motion {
        (1.0 - timeline.entrance(), EXIT_DRIFT * timeline.exit())
    } else {
        (0.0, 0.0)
    };
    let shift = ENTRANCE_SHIFT.mul_add(rest, drift);
    ToastMotion {
        alpha: timeline.alpha(),
        offset: (away.0 * shift, away.1 * shift),
        scale: (ENTRANCE_SCALE - 1.0).mul_add(rest, 1.0),
    }
}

/// DirectComposition 視覺物件的 2D 轉換（實體像素，`[m11, m12, m21, m22, dx, dy]`；純函式）：以提示本體
/// 中心縮放、再位移（`FP-100`）。`body` 為本體大小 (DIP)，表面四周有 [`SHADOW_OUTSET`]。
#[must_use]
pub fn composition_matrix(m: ToastMotion, body: (f32, f32), dpi_scale: f32) -> [f32; 6] {
    let d = dpi_scale.max(0.5);
    let cx = (SHADOW_OUTSET + body.0 * 0.5) * d;
    let cy = (SHADOW_OUTSET + body.1 * 0.5) * d;
    let s = m.scale.clamp(0.5, 1.0);
    [
        s,
        0.0,
        0.0,
        s,
        cx.mul_add(1.0 - s, m.offset.0 * d),
        cy.mul_add(1.0 - s, m.offset.1 * d),
    ]
}

/// 提示的時間軸：淡入、倒數（懸停時暫停）、淡出。以經過時間推進（純資料，可測試）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastTimeline {
    lifetime: Duration,
    /// 已倒數的時間（游標停在提示上時不算）
    shown: Duration,
    /// 淡入已進行的時間
    fade_in: Duration,
    /// 淡出已進行的時間（`None` = 尚未開始淡出）
    fade_out: Option<Duration>,
    /// 使用者或宿主已要求關閉（不再因懸停而留下）
    dismissed: bool,
    /// 上一次推進時游標是否停在提示上
    was_hovered: bool,
}

impl ToastTimeline {
    /// 新的時間軸（從完全透明開始淡入）。
    #[must_use]
    pub const fn new(lifetime: Duration) -> Self {
        Self {
            lifetime,
            shown: Duration::ZERO,
            fade_in: Duration::ZERO,
            fade_out: None,
            dismissed: false,
            was_hovered: false,
        }
    }

    /// 推進 `dt`。`hovered` 時倒數暫停；淡出途中游標移回提示時淡回來，離開後再給
    /// [`RESUME_AFTER_HOVER`]。
    pub fn advance(&mut self, dt: Duration, hovered: bool) {
        self.fade_in = (self.fade_in + dt).min(FADE_IN);
        // 游標離開時至少再留 1.5 秒（即使停在上面時倒數已接近結束）
        if self.was_hovered && !hovered && self.fade_out.is_none() {
            self.shown = self
                .shown
                .min(self.lifetime.saturating_sub(RESUME_AFTER_HOVER));
        }
        self.was_hovered = hovered;
        match self.fade_out {
            Some(out) if hovered && !self.dismissed => {
                let back = out.saturating_sub(dt);
                if back.is_zero() {
                    self.fade_out = None;
                    self.shown = self.lifetime.saturating_sub(RESUME_AFTER_HOVER);
                } else {
                    self.fade_out = Some(back);
                }
            }
            Some(out) => self.fade_out = Some((out + dt).min(FADE)),
            None if hovered && !self.dismissed => {}
            None => {
                self.shown += dt;
                if self.shown >= self.lifetime || self.dismissed {
                    self.fade_out = Some(Duration::ZERO);
                }
            }
        }
    }

    /// 立即開始淡出（點了動作、或被新的提示取代）。
    pub fn dismiss(&mut self) {
        self.dismissed = true;
        self.fade_out.get_or_insert(Duration::ZERO);
    }

    /// 進場進度（0 → 1，ease-out）：不透明度、位移與縮放共用。
    #[must_use]
    pub fn entrance(&self) -> f32 {
        let t = (self.fade_in.as_secs_f32() / FADE_IN.as_secs_f32()).clamp(0.0, 1.0);
        1.0 - (1.0 - t).powi(3)
    }

    /// 退場進度（0 → 1，ease-in；尚未退場為 0）：淡出與漂移共用。
    #[must_use]
    pub fn exit(&self) -> f32 {
        self.fade_out.map_or(0.0, |out| {
            let t = (out.as_secs_f32() / FADE.as_secs_f32()).clamp(0.0, 1.0);
            t * t
        })
    }

    /// 目前的不透明度：淡入為 ease-out、淡出為 ease-in。
    #[must_use]
    pub fn alpha(&self) -> f32 {
        let a_in = self.entrance();
        a_in * (1.0 - self.exit())
    }

    /// 淡出已完成（可以隱藏視窗）。
    #[must_use]
    pub fn finished(&self) -> bool {
        self.fade_out.is_some_and(|out| out >= FADE)
    }

    /// 正在淡入或淡出（主迴圈以畫面更新率推進）。
    #[must_use]
    pub fn is_animating(&self) -> bool {
        !self.finished() && (self.fade_in < FADE_IN || self.fade_out.is_some())
    }

    /// 距離開始淡出還有多久（懸停中或已在淡出時 `None`；主迴圈據此準時醒來）。
    #[must_use]
    pub fn until_fade_out(&self, hovered: bool) -> Option<Duration> {
        (!hovered && self.fade_out.is_none()).then(|| self.lifetime.saturating_sub(self.shown))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG 相對亮度（sRGB）。
    fn luminance(c: ColorRgba) -> f32 {
        let lin = |v: f32| {
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }

    fn ratio(a: ColorRgba, b: ColorRgba) -> f32 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    /// 材質在 `wallpaper`（模糊後、降低飽和度前）上的每段文字對比。
    fn contrasts(m: ToastMaterial, wallpaper: ColorRgba) -> [(&'static str, f32); 5] {
        let bg = over(m.tint_over_wallpaper, desaturate(wallpaper, m.saturation));
        // 「復原」在懸停與按住時：膠囊疊在底色上，文字換成對應的強調色
        let action = |hover: bool, pressed: bool| {
            let (pill, accent) = action_colors(&m, hover, pressed);
            let under = pill.map_or(bg, |p| over(p, bg));
            ratio(over(accent, under), under)
        };
        [
            ("主文字", ratio(over(m.text, bg), bg)),
            ("復原", action(false, false)),
            ("說明", ratio(over(m.detail, bg), bg)),
            ("復原（懸停）", action(true, false)),
            ("復原（按住）", action(true, true)),
        ]
    }

    const WHITE: ColorRgba = ColorRgba::new(1.0, 1.0, 1.0, 1.0);
    const BLACK: ColorRgba = ColorRgba::new(0.0, 0.0, 0.0, 1.0);
    /// 鮮豔的桌布（深藍、洋紅、綠、橘）
    const VIVID: [ColorRgba; 4] = [
        ColorRgba::new(0.05, 0.15, 0.60, 1.0),
        ColorRgba::new(0.85, 0.10, 0.55, 1.0),
        ColorRgba::new(0.10, 0.75, 0.25, 1.0),
        ColorRgba::new(0.95, 0.55, 0.05, 1.0),
    ];

    #[test]
    fn both_materials_keep_their_contrast_on_any_wallpaper() {
        // `G3`：最壞情況（純白、純黑與鮮豔桌布）下主文字、「復原」與說明都 ≥ 4.5:1
        for (mode, m) in [("深色", DARK), ("淺色", LIGHT)] {
            for wp in [WHITE, BLACK].into_iter().chain(VIVID) {
                for (name, r) in contrasts(m, wp) {
                    assert!(r >= 4.5, "{mode}材質 {name} 在 {wp:?} 上對比 {r:.2}");
                }
            }
        }
    }

    #[test]
    fn the_dark_tint_cannot_drop_to_0_75_without_losing_contrast_on_white() {
        // `FP-110`／Quiet Glass：通透玻璃把不透明度降到 0.78，但純白桌布上「復原」的對比
        // 決定不透明度的下限（0.72 只有 3.79:1、0.75 只有 4.22:1），0.78 才剛過 4.5:1
        let at = |alpha: f32| ToastMaterial {
            tint_over_wallpaper: ColorRgba {
                a: alpha,
                ..DARK.tint_over_wallpaper
            },
            ..DARK
        };
        assert!(contrasts(at(0.72), WHITE)[1].1 < 4.5);
        assert!(contrasts(at(0.75), WHITE)[1].1 < 4.5);
        assert!(contrasts(DARK, WHITE)[1].1 >= 4.5);
    }

    #[test]
    fn desaturating_the_wallpaper_keeps_the_material_neutral() {
        // `FP-110`：鮮豔桌布上，降低飽和度後的填色比原本（0.90、不降低飽和度）更中性
        let before = ColorRgba {
            a: 0.90,
            ..DARK.tint_over_wallpaper
        };
        for wp in VIVID {
            let old = chroma(over(before, wp));
            let new = chroma(over(
                DARK.tint_over_wallpaper,
                desaturate(wp, WALLPAPER_SATURATION),
            ));
            assert!(new < old, "{wp:?}: {new:.3} vs {old:.3}");
            assert!(new < 0.10, "{wp:?}: 彩度 {new:.3}");
        }
        // 灰階不變、飽和度 1 為原圖
        let grey = ColorRgba::new(0.4, 0.4, 0.4, 1.0);
        assert!(chroma(desaturate(grey, 0.4)) < 1e-6);
        let c = VIVID[0];
        assert!((desaturate(c, 1.0).b - c.b).abs() < 1e-6);
    }

    #[test]
    fn the_light_tint_cannot_drop_to_0_78_without_losing_contrast_on_black() {
        // 淺色材質：純黑桌布上「復原」的對比決定不透明度的下限（0.74 只有 4.03:1、
        // 0.76 只有 4.26:1、0.78 只有 4.49:1），0.80 才剛過 4.5:1
        let at = |alpha: f32| ToastMaterial {
            tint_over_wallpaper: ColorRgba {
                a: alpha,
                ..LIGHT.tint_over_wallpaper
            },
            ..LIGHT
        };
        assert!(contrasts(at(0.74), BLACK)[1].1 < 4.5);
        assert!(contrasts(at(0.76), BLACK)[1].1 < 4.5);
        assert!(contrasts(at(0.78), BLACK)[1].1 < 4.5);
        assert!(contrasts(LIGHT, BLACK)[1].1 >= 4.5);
    }

    #[test]
    fn the_hover_pill_is_concentric_and_centres_the_action() {
        for detail in [None, Some((DETAIL_MAX_W - 4.0, 2))] {
            let l = layout(70.0, Some(26.0), detail);
            let a = l.action.unwrap_or(l.message);
            let pill = action_pill(&l);
            assert!(pill.is_some(), "有動作就有膠囊");
            let Some((pill, radius)) = pill else {
                continue;
            };
            assert!(
                (l.width - pill.right - PILL_INSET).abs() < 1e-4,
                "右緣內縮 5"
            );
            assert!((pill.top - PILL_INSET).abs() < 1e-4, "上緣內縮 5");
            assert!((radius - (l.radius - PILL_INSET)).abs() < 1e-4, "同心");
            assert!(
                ((a.left - pill.left) - (pill.right - a.right)).abs() < 1e-4,
                "「復原」左右置中"
            );
            let mid = f32::midpoint(a.top, a.bottom);
            assert!((f32::midpoint(pill.top, pill.bottom) - mid).abs() < 1e-4);
            if let Some(divider) = l.divider_x {
                assert!(
                    pill.left - divider >= PILL_INSET - 0.5 - 1e-4,
                    "不碰到分隔線"
                );
                assert!((l.height - pill.bottom - PILL_INSET).abs() < 1e-4);
            }
        }
        assert!(action_pill(&layout(70.0, None, None)).is_none());
    }

    #[test]
    fn the_material_follows_the_system_theme() {
        assert_eq!(material(true), LIGHT);
        assert_eq!(material(false), DARK);
        // 淺色材質是深色字、深色材質是白字
        assert!(luminance(LIGHT.text) < 0.01 && luminance(DARK.text) > 0.9);
        assert!(luminance(LIGHT.tint_over_wallpaper) > luminance(DARK.tint_over_wallpaper));
    }

    #[test]
    fn composition_motion_scales_about_the_body_centre() {
        let mut t = ToastTimeline::new(LIFETIME);
        let m = motion(&t, true, (0.0, 1.0));
        assert!(m.alpha < 0.001);
        assert!(
            (m.offset.1 - ENTRANCE_SHIFT).abs() < 1e-4,
            "從遠離卡片的位置進場"
        );
        assert!((m.scale - ENTRANCE_SCALE).abs() < 1e-4);
        // 系統關閉動畫效果：只淡入淡出
        let still = motion(&t, false, (0.0, 1.0));
        assert_eq!((still.offset, still.scale), ((0.0, 0.0), 1.0));
        t.advance(FADE_IN, false);
        let m = motion(&t, true, (1.0, 0.0));
        assert_eq!((m.offset, m.scale), ((0.0, 0.0), 1.0));
        assert_eq!(
            composition_matrix(m, (200.0, 34.0), 1.5),
            [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
        );
        // 縮放時本體中心不動
        let half = ToastMotion {
            alpha: 1.0,
            offset: (0.0, 4.0),
            scale: 0.5,
        };
        let [m11, _, _, m22, dx, dy] = composition_matrix(half, (100.0, 40.0), 2.0);
        let (cx, cy) = ((SHADOW_OUTSET + 50.0) * 2.0, (SHADOW_OUTSET + 20.0) * 2.0);
        assert!((cx.mul_add(m11, dx) - cx).abs() < 1e-3);
        assert!((cy.mul_add(m22, dy) - (cy + 8.0)).abs() < 1e-3);
    }

    #[test]
    fn system_accent_on_either_material_keeps_every_contrast_on_any_wallpaper() {
        // `FP-23` × `FP-97`：Windows 強調色（深藍、深綠、橘、黃）換上兩種材質後，「復原」的平常、
        // 懸停與按住在純白、純黑與鮮豔桌布上仍 ≥ 4.5:1
        assert_eq!(with_system_accent(DARK, false, None), DARK);
        assert_eq!(with_system_accent(LIGHT, true, None), LIGHT);
        for accent in [
            ColorRgba::new(0.0, 0.12, 0.35, 1.0),
            ColorRgba::new(0.06, 0.49, 0.06, 1.0),
            ColorRgba::new(1.0, 0.55, 0.0, 1.0),
            ColorRgba::new(1.0, 0.73, 0.0, 1.0),
        ] {
            for (mode, light, m) in [("深色", false, DARK), ("淺色", true, LIGHT)] {
                let themed = with_system_accent(m, light, Some(accent));
                // 只換「復原」的顏色，材質本身不變
                assert_eq!(themed.tint_over_wallpaper, m.tint_over_wallpaper);
                assert_eq!(themed.text, m.text);
                for wp in [WHITE, BLACK].into_iter().chain(VIVID) {
                    for (name, r) in contrasts(themed, wp) {
                        assert!(
                            r >= 4.49,
                            "{mode}材質 {accent:?} {name} 在 {wp:?} 上對比 {r:.2}"
                        );
                    }
                }
                // 懸停與按住時文字往遠離膠囊的方向移（有回饋）
                let lum = luminance;
                if light {
                    assert!(lum(themed.accent_hover) <= lum(themed.accent));
                    assert!(lum(themed.accent_pressed) <= lum(themed.accent_hover));
                } else {
                    assert!(lum(themed.accent_hover) >= lum(themed.accent));
                    assert!(lum(themed.accent_pressed) >= lum(themed.accent_hover));
                }
            }
        }
        // 深色材質上本來就夠亮的橘黃色（新材質最壞底色上約 5.0:1）維持原色
        let orange = ColorRgba::new(1.0, 0.73, 0.0, 1.0);
        assert_eq!(with_system_accent(DARK, false, Some(orange)).accent, orange);
    }

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn single_line_toast_is_a_capsule_with_the_action_after_a_divider() {
        let l = layout(70.0, Some(26.0), None);
        assert!((l.height - SINGLE_LINE_HEIGHT).abs() < 0.001);
        assert!((l.radius - l.height * 0.5).abs() < 0.001);
        assert!(
            (l.width - (70.0 + DIVIDER_GAP + 1.0 + ACTION_GAP + 26.0 + 2.0 * PAD_X)).abs() < 0.001
        );
        let action = l.action.unwrap_or(l.message);
        let divider = l.divider_x.unwrap_or_default();
        assert!(divider > l.message.right && divider < action.left);
        // 左右內距相等
        assert!((l.message.left - (l.width - action.right)).abs() < 0.001);
        // 動作的點擊範圍從分隔線到右緣、整個高度
        assert!(l.hits_action(l.width - 2.0, 2.0));
        assert!(l.hits_action(divider + 1.0, l.height - 1.0));
        assert!(!l.hits_action(l.message.left + 4.0, l.height * 0.5));
    }

    #[test]
    fn the_first_time_tip_wraps_into_a_rounded_card() {
        let l = layout(70.0, Some(26.0), Some((DETAIL_MAX_W - 4.0, 2)));
        assert!(l.height > SINGLE_LINE_HEIGHT * 2.0);
        assert!(l.radius < l.height * 0.5);
        let detail = l.detail.unwrap_or(l.message);
        assert!((detail.bottom - detail.top - 2.0 * DETAIL_LINE_H).abs() < 0.001);
        assert!(detail.bottom <= l.height);
        assert!(l.width >= DETAIL_MAX_W - 4.0 + 2.0 * PAD_X);
        // 說明不屬於動作的點擊範圍
        assert!(!l.hits_action(l.width - 4.0, detail.top + 4.0));
        // 沒有動作：沒有分隔線也沒有點擊範圍
        let plain = layout(120.0, None, None);
        assert!(plain.action.is_none() && plain.divider_x.is_none());
        assert!(!plain.hits_action(plain.width - 2.0, 10.0));
    }

    #[test]
    fn the_toast_sits_below_the_card_or_flips_above_near_the_taskbar() {
        let work = (0, 0, 1920, 1040);
        // 卡片在中間：正下方置中、隔 10 DIP（150% = 15 px）
        let (x, y) = place_near_card((800, 300, 240, 240), (200, 51), work, 1.5, &[]);
        assert_eq!((x, y), (820, 555));
        // 最下面一排：改放上方
        let (_, y) = place_near_card((800, 760, 240, 240), (200, 51), work, 1.5, &[]);
        assert_eq!(y, 760 - 15 - 51);
        // 貼著右緣：夾在工作區內、離邊緣 8 DIP（12 px）
        let (x, _) = place_near_card((1800, 300, 120, 120), (200, 51), work, 1.5, &[]);
        assert_eq!(x, 1920 - 12 - 200);
        // 下方剛好放得下但會貼到工作區底：同樣要留 8 DIP，改放上方
        let card_bottom = 1040 - 15 - 51; // 下方剛好貼齊工作區底
        let (_, y) = place_near_card(
            (800, card_bottom - 240, 240, 240),
            (200, 51),
            work,
            1.5,
            &[],
        );
        assert_eq!(y, card_bottom - 240 - 15 - 51);
        let (_, y) = place_near_card(
            (800, card_bottom - 240 - 12, 240, 240),
            (200, 51),
            work,
            1.5,
            &[],
        );
        assert_eq!(y, card_bottom - 12 + 15, "留出 8 DIP 後仍放在下方");
        // 下方有桌面圖示、上方沒有：改放上方
        let icon_below = (850, 560, 60, 60);
        let (_, y) = place_near_card((800, 300, 240, 240), (200, 51), work, 1.5, &[icon_below]);
        assert_eq!(y, 300 - 15 - 51);
        // 上下都有：改放右側（與卡片垂直置中）
        let icon_above = (850, 240, 60, 60);
        let card = (800, 300, 240, 240);
        let side_y = 300 + (240 - 51) / 2;
        let both = [icon_below, icon_above];
        let spot = place_near_card(card, (200, 51), work, 1.5, &both);
        assert_eq!(spot, (800 + 240 + 15, side_y));
        // 右側也有：改放左側
        let icon_right = (1060, 400, 60, 60);
        let three = [icon_below, icon_above, icon_right];
        let spot = place_near_card(card, (200, 51), work, 1.5, &three);
        assert_eq!(spot, (800 - 15 - 200, side_y));
        // 四邊都有：維持原規則（下方）
        let icon_left = (600, 400, 60, 60);
        let four = [icon_below, icon_above, icon_right, icon_left];
        let (_, y) = place_near_card(card, (200, 51), work, 1.5, &four);
        assert_eq!(y, 555);
    }

    #[test]
    fn the_timeline_fades_in_counts_down_and_fades_out() {
        let mut t = ToastTimeline::new(LIFETIME);
        assert!(t.alpha() < 0.001);
        assert!(t.is_animating());
        t.advance(MS(120), false);
        assert!(t.alpha() > 0.5 && t.alpha() < 1.0);
        assert!(t.entrance() > 0.5 && t.entrance() < 1.0);
        t.advance(MS(120), false);
        assert!((t.alpha() - 1.0).abs() < 0.001);
        assert!(!t.is_animating());
        assert_eq!(t.until_fade_out(false), LIFETIME.checked_sub(MS(240)));
        t.advance(LIFETIME, false);
        assert!(t.is_animating(), "到時開始淡出");
        t.advance(MS(90), false);
        assert!(t.alpha() > 0.0 && t.alpha() < 1.0);
        assert!((t.entrance() - 1.0).abs() < 0.001, "退場不重播進場");
        assert!(t.exit() > 0.0 && t.exit() < 1.0, "退場漂移進行中");
        t.advance(MS(90), false);
        assert!(t.finished());
        assert!(!t.is_animating());
    }

    #[test]
    fn hovering_pauses_the_countdown_and_revives_a_fading_toast() {
        let mut t = ToastTimeline::new(LIFETIME);
        t.advance(MS(300), false);
        // 停在上面很久也不會消失
        for _ in 0..100 {
            t.advance(MS(200), true);
        }
        assert!(!t.finished());
        assert_eq!(t.until_fade_out(true), None);
        assert_eq!(t.until_fade_out(false), LIFETIME.checked_sub(MS(300)));
        // 淡出途中移回：淡回來，離開後再給 1.5 秒
        t.advance(LIFETIME, false);
        t.advance(MS(80), false);
        assert!(t.alpha() < 1.0);
        t.advance(MS(120), true);
        assert!((t.alpha() - 1.0).abs() < 0.001);
        assert_eq!(t.until_fade_out(false), Some(RESUME_AFTER_HOVER));
    }

    #[test]
    fn leaving_late_in_the_countdown_still_grants_the_resume_time() {
        let mut t = ToastTimeline::new(LIFETIME);
        t.advance(LIFETIME.saturating_sub(MS(100)), false);
        t.advance(MS(500), true);
        t.advance(MS(16), false);
        assert_eq!(
            t.until_fade_out(false),
            RESUME_AFTER_HOVER.checked_sub(MS(16)),
            "離開後至少再留 1.5 秒"
        );
    }

    #[test]
    fn the_two_line_card_right_aligns_the_action_without_a_divider() {
        let l = layout(70.0, Some(26.0), Some((DETAIL_MAX_W - 4.0, 2)));
        let action = l.action.unwrap_or(l.message);
        assert!((action.right - (l.width - PAD_X)).abs() < 0.001);
        assert!(l.divider_x.is_none());
        // 與標題同一行（同字級、同高度：基線相同）
        assert!((action.top - l.message.top).abs() < 0.001);
        assert!((action.bottom - l.message.bottom).abs() < 0.001);
        assert!(l.hits_action(action.left - 4.0, action.top + 2.0));
        // 說明框寬度等於量測寬度（繪製端以同一寬度換行）
        let detail = l.detail.unwrap_or(l.message);
        assert!((detail.right - detail.left - (DETAIL_MAX_W - 4.0)).abs() < 0.001);
    }

    #[test]
    fn left_and_right_padding_match_at_common_scales() {
        // 主文字（截斷後量測的寬度）與動作都靠左排，左右內距在 100%／150%／200% 相差不到 1 px
        for detail in [None, Some((DETAIL_MAX_W - 4.0, 2))] {
            let l = layout(263.4, Some(26.2), detail);
            let action = l.action.unwrap_or(l.message);
            for scale in [1.0_f32, 1.5, 2.0] {
                let left = (l.message.left * scale).round();
                let right = (l.width * scale).round() - (action.right * scale).round();
                assert!(
                    (left - right).abs() <= 1.0,
                    "scale {scale}: {left} vs {right}"
                );
            }
        }
    }

    #[test]
    fn long_messages_are_capped() {
        let l = layout(900.0, Some(26.0), None);
        assert!((l.message.right - l.message.left - MESSAGE_MAX_W).abs() < 0.001);
    }

    #[test]
    fn dismissing_fades_out_even_while_hovered() {
        let mut t = ToastTimeline::new(LIFETIME);
        t.advance(MS(400), true);
        t.dismiss();
        t.advance(MS(80), true);
        t.advance(MS(100), true);
        assert!(t.finished());
    }
}
