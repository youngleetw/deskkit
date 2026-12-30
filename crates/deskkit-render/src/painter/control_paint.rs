//! 卡片控制項的小零件：開關、直條圖的一根，以及透明卡片上強調色控制項的細邊。

#![allow(unsafe_code)]

use deskkit_common::{ColorRgba, SemanticColor, ThemeMode};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
    D2D1_GRADIENT_STOP,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    ID2D1DeviceContext, ID2D1RenderTarget,
};

use windows_numerics::Vector2;

use super::{make_brush, mix_color};
use crate::RenderError;
use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::glass::luma;
use crate::layout::{DrawPrimitive, PrimitiveKind};
use crate::theme::ThemePalette;

/// 開關的膠囊寬、高與圓鈕直徑 (DIP)。
const SWITCH: (f32, f32, f32) = (30.0, 18.0, 14.0);
/// 透明卡片上細邊的不透明度：亮墨色與暗墨色。
const EDGE_ALPHA: (f32, f32) = (0.22, 0.14);
/// 可以點的一列在滑過與按下時的底色不透明度。
const COVER_ALPHA: (f32, f32) = (0.08, 0.14);
/// 可以點的一列的底色圓角 (DIP)。
const COVER_RADIUS: f32 = 6.0;
/// 底板（`panel:cover`）的圓角（DIP）。
const PANEL_RADIUS: f32 = 14.0;
/// 強調色與後方桌布幾乎同色時，細邊改用這麼濃的白色。
const EDGE_STRONG: f32 = 0.62;
/// 強調色與桌布的顏色相差（RGB 距離）：低於第一個值算同色，超過第二個值就夠分明。
const EDGE_NEAR: (f32, f32) = (0.22, 0.62);
/// 直條上方的圓角 (DIP)。
const COLUMN_RADIUS: f32 = 2.0;

/// 按到底時縮小的比例，全部按鈕共用兩級：有文字的鍵與底板縮得少，只有圖示的鍵縮得多。
pub(super) const PRESS_SOFT: f32 = 0.03;
pub(super) const PRESS_ICON: f32 = 0.06;
/// 按著開關時圓鈕變寬多少 (DIP)。
const KNOB_STRETCH: f32 = 3.0;

/// 主要按鈕與開啟的開關的底色：透明卡片上維持原本的強調色，不隨桌布調亮或調暗，上面的白字才清楚。
pub(super) fn accent_fill(palette: &ThemePalette) -> ColorRgba {
    palette.place.map_or(palette.accent, |place| place.accent)
}

/// 透明卡片上強調色控制項（主要按鈕、開啟的開關、圓環）外圍的細邊；一般卡片與高對比不需要。
///
/// 顏色跟著所在位置的墨色；`color` 與後方桌布越接近，細邊越白越清楚。
pub(super) fn accent_edge(palette: &ThemePalette, color: ColorRgba) -> Option<ColorRgba> {
    if palette.high_contrast || palette.clear <= 0.001 {
        return None;
    }
    let bright = luma(palette.text_primary) > 0.5;
    let alpha = if bright { EDGE_ALPHA.0 } else { EDGE_ALPHA.1 };
    let apart = palette.place.map_or(1.0, |place| {
        let under = place.under;
        ((color.r - under.r).powi(2) + (color.g - under.g).powi(2) + (color.b - under.b).powi(2))
            .sqrt()
    });
    let near = ((EDGE_NEAR.1 - apart) / (EDGE_NEAR.1 - EDGE_NEAR.0)).clamp(0.0, 1.0);
    let ink = palette.text_primary;
    let (rgb, alpha) = if near > 0.0 {
        let from = EDGE_ALPHA.0;
        (
            ColorRgba::new(1.0, 1.0, 1.0, 1.0),
            from + (EDGE_STRONG - from) * near,
        )
    } else {
        (ink, alpha)
    };
    Some(ColorRgba {
        a: alpha * palette.clear,
        ..rgb
    })
}

/// 可以點的一列：平時不畫，滑鼠移上去或按下時整塊變淡色。
///
/// 畫在內容之上，所以只用很低的不透明度，文字的對比幾乎不變。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
pub(super) unsafe fn draw_cover(
    ctx: &ID2D1DeviceContext,
    primitive: &DrawPrimitive,
    palette: &ThemePalette,
    hover: f32,
    press: f32,
) -> Result<(), RenderError> {
    let strength = (hover * COVER_ALPHA.0).max(press * COVER_ALPHA.1);
    if strength <= 0.001 {
        return Ok(());
    }
    let radius = (primitive.height / 2.0).min(COVER_RADIUS);
    let shape = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: primitive.x,
            top: primitive.y,
            right: primitive.x + primitive.width,
            bottom: primitive.y + primitive.height,
        },
        radiusX: radius,
        radiusY: radius,
    };
    let color = ColorRgba {
        a: strength,
        ..palette.text_primary
    };
    // SAFETY: 呼叫端保證位於 BeginDraw / EndDraw 之間；shape 為區域變數，筆刷由同一個 ctx 建立。
    unsafe {
        let brush = make_brush(ctx, color)?;
        ctx.FillRoundedRectangle(&raw const shape, &brush);
    }
    Ok(())
}

/// 這一張卡片上點亮的底板；沒有時不配置記憶體。
pub(super) struct LitPanels(Vec<[f32; 4]>);

impl LitPanels {
    pub(super) fn new(primitives: &[DrawPrimitive]) -> Self {
        let lit = |p: &&DrawPrimitive| {
            matches!(&p.kind, PrimitiveKind::Button { icon, .. }
                if crate::icons::panel(icon.as_deref()).is_some_and(|p| p.lit.is_some()))
        };
        let edges = |p: &DrawPrimitive| [p.x, p.y, p.x + p.width, p.y + p.height];
        Self(primitives.iter().filter(lit).map(edges).collect())
    }

    /// 這個原語畫在點亮的底板上（底板本身不算）。
    pub(super) fn holds(&self, p: &DrawPrimitive) -> bool {
        let is_panel = || {
            matches!(&p.kind, PrimitiveKind::Button { icon, .. }
                if crate::icons::panel(icon.as_deref()).is_some())
        };
        let (x, y) = (p.x + p.width * 0.5, p.y + p.height * 0.5);
        let inside = |[left, top, right, bottom]: &[f32; 4]| {
            (*left..=*right).contains(&x) && (*top..=*bottom).contains(&y)
        };
        self.0.iter().any(inside) && !is_panel()
    }
}

/// 點亮的底板上的配色：不論卡片是深是淺，一律是淺色底配深色字；高對比維持系統的顏色。
pub(super) fn lit_palette(palette: &ThemePalette) -> ThemePalette {
    if palette.high_contrast {
        return *palette;
    }
    ThemePalette {
        // 線條圖示在淺色底上要比系統的橘色深一點才清楚
        warning: ColorRgba::new(0.88, 0.48, 0.0, 1.0),
        ..ThemePalette::for_mode(ThemeMode::Light)
    }
}

/// 點亮的底板底色：深色與透明卡片上是接近白色的亮底；淺色卡片本身就是白的，改用淡淡的色調。
fn lit_fill(palette: &ThemePalette, tone: &str) -> ColorRgba {
    if palette.clear <= 0.001 && !palette.has_dark_ink() {
        return ColorRgba::new(0.955, 0.96, 0.97, 1.0);
    }
    if palette.clear > 0.001 {
        return ColorRgba::new(1.0, 1.0, 1.0, 0.88);
    }
    let light = ThemePalette::for_mode(ThemeMode::Light);
    let hue = match tone {
        "warning" => light.warning,
        "success" => light.success,
        "coral" => light.coral,
        "water" => light.water,
        _ => light.accent,
    };
    mix_color(ColorRgba::new(1.0, 1.0, 1.0, 1.0), hue, 0.24)
}

/// 卡片裡一格的底板：與一般按鍵同一套底色、細邊與回饋，圓角固定。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
pub(super) unsafe fn draw_panel(
    ctx: &ID2D1DeviceContext,
    primitive: &DrawPrimitive,
    palette: &ThemePalette,
    lit: Option<&str>,
    hover: f32,
    press: f32,
) -> Result<(), RenderError> {
    // 四邊縮進同樣的距離；大的底板不超過 1.5 DIP，整塊才不會跳動
    let side = primitive.width.max(primitive.height);
    let shrink = press * (side * PRESS_SOFT * 0.5).min(1.5);
    let radius = (primitive.height / 2.0).min(PANEL_RADIUS);
    let shape = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: primitive.x + shrink,
            top: primitive.y + shrink,
            right: primitive.x + primitive.width - shrink,
            bottom: primitive.y + primitive.height - shrink,
        },
        radiusX: radius,
        radiusY: radius,
    };
    let color = match lit.filter(|_| !palette.high_contrast) {
        Some(tone) => {
            let darker = ColorRgba::new(0.35, 0.35, 0.40, 1.0);
            mix_color(lit_fill(palette, tone), darker, hover * 0.06 + press * 0.12)
        }
        None => match palette.place.and_then(|place| place.fill) {
            // 加濃過的底：滑過與按下再濃一點
            Some(fill) => ColorRgba {
                a: (fill.a + hover * 0.08 + press * 0.08).min(1.0),
                ..fill
            },
            None => mix_color(
                mix_color(palette.button_bg, palette.button_hover_bg, hover),
                palette.button_pressed_bg,
                press,
            ),
        },
    };
    // SAFETY: 呼叫端保證位於 BeginDraw / EndDraw 之間；shape 為區域變數，筆刷由同一個 ctx 建立。
    unsafe {
        let brush = make_brush(ctx, color)?;
        ctx.FillRoundedRectangle(&raw const shape, &brush);
        if palette.button_border.a > 0.001 {
            draw_edge(ctx, &shape, palette.button_border)?;
        }
    }
    Ok(())
}

/// 色溫滑桿的軌道：左邊暖、右邊冷；`held` 為等待確認時的淡色。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
pub(super) unsafe fn draw_warmth(
    ctx: &ID2D1DeviceContext,
    track: &D2D1_ROUNDED_RECT,
    held: bool,
) -> Result<(), RenderError> {
    let alpha = if held { 0.45 } else { 1.0 };
    let stop = |position, r, g, b| D2D1_GRADIENT_STOP {
        position,
        color: D2D1_COLOR_F { r, g, b, a: alpha },
    };
    let stops = [
        stop(0.0, 1.0, 0.64, 0.30),
        stop(0.5, 1.0, 0.92, 0.80),
        stop(1.0, 0.60, 0.77, 1.0),
    ];
    let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
        startPoint: Vector2 {
            X: track.rect.left,
            Y: track.rect.top,
        },
        endPoint: Vector2 {
            X: track.rect.right,
            Y: track.rect.top,
        },
    };
    // SAFETY: 呼叫端保證位於 BeginDraw / EndDraw 之間；色標與屬性為區域變數，筆刷由同一個 ctx 建立。
    unsafe {
        let stops = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            &stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        )
        .map_err(|e| classify_dx_error("CreateGradientStopCollection(warmth)", &e))?;
        let brush = ctx
            .CreateLinearGradientBrush(&raw const props, None, &stops)
            .map_err(|e| classify_dx_error("CreateLinearGradientBrush(warmth)", &e))?;
        ctx.FillRoundedRectangle(track, &brush);
    }
    Ok(())
}

/// 沿著膠囊內緣畫 1 DIP 的細邊。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
pub(super) unsafe fn draw_edge(
    ctx: &ID2D1DeviceContext,
    pill: &D2D1_ROUNDED_RECT,
    edge: ColorRgba,
) -> Result<(), RenderError> {
    let inner = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: pill.rect.left + 0.5,
            top: pill.rect.top + 0.5,
            right: pill.rect.right - 0.5,
            bottom: pill.rect.bottom - 0.5,
        },
        radiusX: (pill.radiusX - 0.5).max(0.0),
        radiusY: (pill.radiusY - 0.5).max(0.0),
    };
    // SAFETY: 由呼叫端保證位於繪製區間內。
    unsafe {
        ctx.DrawRoundedRectangle(&raw const inner, &make_brush(ctx, edge)?, 1.0, None);
    }
    Ok(())
}

/// 開關：開（`on` 為 1）= 強調色底、圓鈕在右；關（0）= 中性底軌、圓鈕在左；滑動中介於兩者之間。
/// 在按鈕範圍內置中。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
pub(super) unsafe fn draw_switch(
    ctx: &ID2D1DeviceContext,
    primitive: &DrawPrimitive,
    palette: &ThemePalette,
    on: f32,
    disabled: bool,
    press: f32,
) -> Result<(), RenderError> {
    let on = on.clamp(0.0, 1.0);
    let (width, height, knob) = SWITCH;
    let (cx, cy) = (
        primitive.x + primitive.width * 0.5,
        primitive.y + primitive.height * 0.5,
    );
    let pill = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: cx - width * 0.5,
            top: cy - height * 0.5,
            right: cx + width * 0.5,
            bottom: cy + height * 0.5,
        },
        radiusX: height * 0.5,
        radiusY: height * 0.5,
    };
    let fade = if disabled { 0.45 } else { 1.0 };
    let dim = |c: ColorRgba| ColorRgba { a: c.a * fade, ..c };
    // 按著時圓鈕往中間變寬，外框不動
    let stretch = KNOB_STRETCH * press;
    let travel = (width - height - stretch) * 0.5;
    let center = cx + travel * (2.0 * on - 1.0);
    let half = knob.midpoint(stretch);
    let handle = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: center - half,
            top: cy - knob * 0.5,
            right: center + half,
            bottom: cy + knob * 0.5,
        },
        radiusX: knob * 0.5,
        radiusY: knob * 0.5,
    };
    // SAFETY: 由呼叫端保證位於繪製區間內。
    unsafe {
        let knob_color = if palette.high_contrast {
            // 高對比：關的時候只畫外框，圓鈕用前景色
            let base = make_brush(ctx, dim(palette.text_primary))?;
            if on > 0.0 {
                let accent = palette.accent;
                let fill = ColorRgba {
                    a: accent.a * on,
                    ..accent
                };
                ctx.FillRoundedRectangle(&raw const pill, &make_brush(ctx, dim(fill))?);
            }
            ctx.DrawRoundedRectangle(&raw const pill, &base, 1.0, None);
            // 開著時圓鈕疊在強調色上
            let over = palette.solid_ink(SemanticColor::Accent);
            mix_color(
                palette.text_primary,
                over.unwrap_or(palette.text_primary),
                on,
            )
        } else {
            let accent = accent_fill(palette);
            let fill = mix_color(palette.gauge_track, accent, on);
            ctx.FillRoundedRectangle(&raw const pill, &make_brush(ctx, dim(fill))?);
            // 關的時候沒有強調色，細邊只跟著墨色
            let off = accent_edge(palette, ColorRgba::new(9.0, 9.0, 9.0, 1.0));
            if let Some((off, lit)) = off.zip(accent_edge(palette, accent)) {
                draw_edge(ctx, &pill, dim(mix_color(off, lit, on)))?;
            }
            ColorRgba::new(1.0, 1.0, 1.0, 1.0)
        };
        ctx.FillRoundedRectangle(&raw const handle, &make_brush(ctx, dim(knob_color))?);
    }
    Ok(())
}

/// `[col]`：直條圖的一根，佔滿節點寬度，上方圓角、下方平；上下各留 1 DIP（與 `[bar]` 相同）。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
pub(super) unsafe fn draw_column(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    primitive: &DrawPrimitive,
    color: ColorRgba,
) -> Result<(), RenderError> {
    let (left, right) = (primitive.x, primitive.x + primitive.width);
    let (top, bottom) = (primitive.y + 1.0, primitive.y + primitive.height - 1.0);
    let radius = COLUMN_RADIUS
        .min((right - left) * 0.5)
        .min(bottom - top)
        .max(0.0);
    let at = |x: f32, y: f32| Vector2 { X: x, Y: y };
    let corner = |x: f32, y: f32| D2D1_ARC_SEGMENT {
        point: at(x, y),
        size: D2D_SIZE_F {
            width: radius,
            height: radius,
        },
        rotationAngle: 0.0,
        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
        arcSize: D2D1_ARC_SIZE_SMALL,
    };
    // SAFETY: 路徑幾何於本區塊建立、關閉並立即填色；由呼叫端保證位於繪製區間內。
    unsafe {
        let path = gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("column", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("column open", &e))?;
        sink.BeginFigure(at(left, bottom), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(at(left, top + radius));
        sink.AddArc(&corner(left + radius, top));
        sink.AddLine(at(right - radius, top));
        sink.AddArc(&corner(right, top + radius));
        sink.AddLine(at(right, bottom));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| classify_dx_error("column close", &e))?;
        ctx.FillGeometry(&path, &make_brush(ctx, color)?, None);
    }
    Ok(())
}
