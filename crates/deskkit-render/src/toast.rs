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

/// 提示材質：自模糊桌布上蓋的中性深灰（`G3`：0.86，鮮豔桌布上也維持中性；降低飽和度見 `FP-110`）。
pub const TINT_OVER_WALLPAPER: ColorRgba = ColorRgba::new(0.09, 0.09, 0.10, 0.86);
/// 沒有桌布快取時的不透明底色。
pub const TINT_SOLID: ColorRgba = ColorRgba::new(0.12, 0.12, 0.13, 0.90);
/// 主文字。
pub const TEXT: ColorRgba = ColorRgba::new(1.0, 1.0, 1.0, 0.94);
/// 一次性說明。
pub const DETAIL_TEXT: ColorRgba = ColorRgba::new(1.0, 1.0, 1.0, 0.70);
/// 「復原」的強調色：深色材質上的系統藍，比 macOS 深色 `systemBlue`（0.25, 0.61, 1.0）略亮，
/// 讓最壞情況（純白桌布）下對比仍 ≥ 4.5:1（有測試）。管理中心的「復原」在管理中心自己的
/// 淺色／深色底上，沿用管理中心主題的強調色（不同材質，`G7`）。
pub const ACCENT: ColorRgba = ColorRgba::new(0.35, 0.68, 1.0, 1.0);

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
/// 主文字與分隔線、分隔線與動作之間的距離 (DIP)。
pub const DIVIDER_GAP: f32 = 12.0;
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
    /// 進場與退場位移 (DIP；正值向下)：提示在卡片下方時由下往上滑到定位、退場時再往下漂移
    pub offset_y: f32,
    /// 進場縮放（0.97 → 1，以本體中心為準）
    pub scale: f32,
    /// 游標停在動作上
    pub action_hover: bool,
    /// 正在按住動作
    pub action_pressed: bool,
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
    let line_w = message_w + action_w.map_or(0.0, |a| 2.0 * DIVIDER_GAP + 1.0 + a);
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
    // 單行：動作緊接在分隔線後；有說明的卡片：動作靠右對齊，分隔線在它左邊 12 DIP
    let action = action_w.map(|a| {
        let left = if detail_lines.is_some() {
            width - PAD_X - a
        } else {
            message.right + 2.0 * DIVIDER_GAP + 1.0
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
        .map(|a| a.left - DIVIDER_GAP - 0.5);
    let action_hit = action.map(|a| ToastRect {
        left: a.left - DIVIDER_GAP,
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

    /// `top` 以它的不透明度疊在不透明的 `under` 上。
    fn over(top: ColorRgba, under: ColorRgba) -> ColorRgba {
        let mix = |a: f32, b: f32| a * top.a + b * (1.0 - top.a);
        ColorRgba::new(
            mix(top.r, under.r),
            mix(top.g, under.g),
            mix(top.b, under.b),
            1.0,
        )
    }

    #[test]
    fn toast_text_keeps_its_contrast_on_a_white_wallpaper() {
        // `G3`：最壞情況（模糊後的純白桌布）下主文字、「復原」與說明都 ≥ 4.5:1
        let ratio = |a: ColorRgba, b: ColorRgba| {
            let (la, lb) = (luminance(a), luminance(b));
            (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
        };
        let bg = over(TINT_OVER_WALLPAPER, ColorRgba::new(1.0, 1.0, 1.0, 1.0));
        for (name, fg) in [("主文字", TEXT), ("復原", ACCENT), ("說明", DETAIL_TEXT)] {
            let r = ratio(over(fg, bg), bg);
            assert!(r >= 4.5, "{name} 對比 {r:.2}");
        }
    }

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn single_line_toast_is_a_capsule_with_the_action_after_a_divider() {
        let l = layout(70.0, Some(26.0), None);
        assert!((l.height - SINGLE_LINE_HEIGHT).abs() < 0.001);
        assert!((l.radius - l.height * 0.5).abs() < 0.001);
        assert!((l.width - (70.0 + 2.0 * DIVIDER_GAP + 1.0 + 26.0 + 2.0 * PAD_X)).abs() < 0.001);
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
