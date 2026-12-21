//! Quiet Glass / Apple SF Symbols 風格圓潤向量圖示繪製引擎（純 Direct2D 圓頭路徑，零點陣失真、零 Emoji 缺字）。
//!
//! 支援小工具透過：
//! - `UiNode::Button { icon: Some("play" | "pause" | "vol_down" | ...), .. }`
//! - `UiNode::Image { asset_id: "icon:<name>", .. }`
//! - 行內標記語法 `"[cpu]"`、`"[mouse] MX Master 3S"`、`"[clock] 台北"`
//! - 裝置電量進度環中央純白實心剪影：[`draw_vector_icon_silhouette_on`]
//!
//! 全域統一 `1.5–1.75 DIP` 圓角線性筆畫（`D2D1_CAP_STYLE_ROUND` + `D2D1_LINE_JOIN_ROUND`），
//! 清除雜亂雙色半透明內填，維持乾淨俐落的極簡視覺語言。

#![allow(unsafe_code)]

use deskkit_common::ColorRgba;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
    D2D1_FILL_MODE_ALTERNATE, D2D1_FILL_MODE_WINDING,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL, D2D1_CAP_STYLE_ROUND, D2D1_ELLIPSE,
    D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
    D2D1_SWEEP_DIRECTION_CLOCKWISE, ID2D1DeviceContext, ID2D1Factory, ID2D1GeometrySink,
    ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows_numerics::Vector2;

use crate::RenderError;
use crate::device::{SharedGpuDevice, classify_dx_error};

/// 四分之一圓弧以三次貝茲逼近的控制點係數（`4/3 * tan(pi/8)`）。
const BEZIER_CIRCLE_K: f32 = 0.552_284_8;

/// 按鈕外觀（由圖示名稱的後綴決定，見 [`button_style`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    /// 一般灰色膠囊
    Standard,
    /// `:primary`：強調色實心膠囊、白色圖示與文字（主要動作）
    Primary,
    /// `:plain`：只有圖示，平時不畫底色（次要的媒體控制等）
    Plain,
}

/// 拆出按鈕圖示名稱與樣式後綴：`"play:primary"` → `(Some("play"), Primary)`；
/// 純文字主要按鈕寫 `":primary"` → `(None, Primary)`。
#[must_use]
pub fn button_style(icon: Option<&str>) -> (Option<&str>, ButtonStyle) {
    let Some(name) = icon else {
        return (None, ButtonStyle::Standard);
    };
    let (base, style) = if let Some(base) = name.strip_suffix(":primary") {
        (base, ButtonStyle::Primary)
    } else if let Some(base) = name.strip_suffix(":plain") {
        (base, ButtonStyle::Plain)
    } else {
        (name, ButtonStyle::Standard)
    };
    ((!base.is_empty()).then_some(base), style)
}

/// 解析行內圖示前綴（如 `"[mouse] MX Master 3S"` -> `(Some("mouse"), "MX Master 3S")`）。
#[must_use]
pub fn split_inline_icon(raw: &str) -> (Option<&str>, &str) {
    let trimmed = raw.trim_start();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((icon_name, after)) = rest.split_once(']') {
            let name = icon_name.trim();
            if is_supported_icon(name) {
                return (Some(name), after.trim_start());
            }
        }
    }
    (None, raw)
}

/// 依圖示尺寸計算 Quiet Glass 統一線性筆畫寬度（DIP）。
///
/// - 極小尺寸（`<= 14 DIP`）：平滑保底 `1.5 DIP`；
/// - 常規尺寸（`14..=28 DIP`）：嚴格線性落在 `1.5..=1.75 DIP`；
/// - 過渡尺寸（`28..=32 DIP`）：維持 `1.75 DIP`；
/// - 超大尺寸（`> 32 DIP`）：溫和縮放並上限 `2.6 DIP`，避免筆畫失衡。
#[must_use]
pub fn icon_stroke_width(size_dip: f32) -> f32 {
    if size_dip <= 14.0 {
        1.5
    } else if size_dip <= 28.0 {
        1.5 + ((size_dip - 14.0) / 14.0) * 0.25
    } else if size_dip <= 32.0 {
        1.75
    } else {
        (1.75 + (size_dip - 32.0) * 0.035).min(2.6)
    }
}

/// 檢查名稱是否支援「進度環中央純白實心剪影」模式（供裝置電量圓環等 Quiet Glass 元件使用）。
#[must_use]
pub fn is_silhouette_icon(name: &str) -> bool {
    matches!(
        name,
        "mouse" | "gamepad" | "headset" | "keyboard" | "laptop" | "battery" | "devices"
    )
}

/// 檢查名稱是否為內建支援之圓潤向量圖示。
#[must_use]
pub fn is_supported_icon(name: &str) -> bool {
    matches!(
        name,
        "cpu"
            | "gpu"
            | "ram"
            | "wifi"
            | "ethernet"
            | "down"
            | "up"
            | "drive"
            | "battery"
            | "bolt"
            | "mouse"
            | "keyboard"
            | "headset"
            | "gamepad"
            | "clock"
            | "moon"
            | "flame"
            | "coffee"
            | "play"
            | "pause"
            | "speaker"
            | "speaker_mute"
            | "vol_down"
            | "vol_up"
            | "checklist"
            | "check"
            | "circle"
            | "uptime"
            | "calendar"
            | "spark"
            | "devices"
            | "laptop"
            | "sun"
            | "cloud"
            | "cloud_sun"
            | "rain"
            | "snow"
            | "storm"
            | "wind"
            | "music"
            | "prev"
            | "next"
            | "stocks"
            | "hourglass"
            | "stopwatch"
            | "processes"
            | "disk_io"
    ) || crate::icons_actions::is_action_icon(name)
}

/// 圖示繪製所處的表面語境（決定多色天氣圖示在高對比、深色與淺色表面上的對比策略）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IconSurface {
    /// 系統高對比模式：強制停用所有硬編碼彩度，全數以呼叫端系統色單色繪製
    pub high_contrast: bool,
    /// 繪製於淺色卡片表面（如淺色主題卡片）：雲朵與天氣飾色自動調整為高對比淺色系
    pub light_surface: bool,
}

/// 在指定矩形範圍內置中繪製圓潤 SF Symbols 風格 Direct2D 向量圖示（預設深色／彩色徽章語境）。
///
/// # Errors
/// 建立 Direct2D 筆刷或向量路徑失敗時回傳 [`RenderError`]。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_vector_icon(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    round_stroke: Option<&ID2D1StrokeStyle>,
    name: &str,
    rect: D2D_RECT_F,
    color: ColorRgba,
) -> Result<(), RenderError> {
    // SAFETY: 與呼叫端相同的 Direct2D 繪製階段不變式。
    unsafe {
        draw_vector_icon_on(
            ctx,
            gpu,
            round_stroke,
            name,
            rect,
            color,
            IconSurface::default(),
        )
    }
}

/// 在指定矩形範圍內以「實心簡約剪影」風格繪製裝置圖示（無外框雜線，內細節採 `D2D1_FILL_MODE_ALTERNATE` 真正鏤空）。
///
/// - 支援 `mouse`、`gamepad`、`headset`、`keyboard`、`laptop`、`battery`、`devices` 七種裝置剪影；
/// - 供進度環中央以 `ColorRgba::new(1.0, 1.0, 1.0, 0.90)` 繪製簡潔實心剪影（高對比模式沿用呼叫色）；
/// - 非剪影清單中的圖示安全回退至 [`draw_vector_icon_on`]。
///
/// # Errors
/// 建立 Direct2D 筆刷或向量路徑失敗時回傳 [`RenderError`]。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_vector_icon_silhouette_on(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    round_stroke: Option<&ID2D1StrokeStyle>,
    name: &str,
    rect: D2D_RECT_F,
    color: ColorRgba,
    surface: IconSurface,
) -> Result<(), RenderError> {
    if !is_silhouette_icon(name) {
        // SAFETY: 與呼叫端相同的 Direct2D 繪製階段不變式。
        return unsafe { draw_vector_icon_on(ctx, gpu, round_stroke, name, rect, color, surface) };
    }

    let w = (rect.right - rect.left).max(1.0);
    let h = (rect.bottom - rect.top).max(1.0);
    let s = w.min(h);
    let cx = rect.left + w * 0.5;
    let cy = rect.top + h * 0.5;
    let r = s * 0.44;

    // SAFETY: 呼叫端確保位於有效 Direct2D 繪製階段；所有路徑於本區塊建立並立即填色。
    unsafe {
        let brush = make_brush(ctx, color)?;
        draw_device_silhouette(ctx, gpu, name, cx, cy, r, &brush)
    }
}

/// 在指定矩形範圍與表面語境內置中繪製圓潤 SF Symbols 風格 Direct2D 向量圖示。
///
/// # Errors
/// 建立 Direct2D 筆刷或向量路徑失敗時回傳 [`RenderError`]。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::many_single_char_names
)]
pub unsafe fn draw_vector_icon_on(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    round_stroke: Option<&ID2D1StrokeStyle>,
    name: &str,
    rect: D2D_RECT_F,
    color: ColorRgba,
    surface: IconSurface,
) -> Result<(), RenderError> {
    let w = (rect.right - rect.left).max(1.0);
    let h = (rect.bottom - rect.top).max(1.0);
    let s = w.min(h);
    let cx = rect.left + w * 0.5;
    let cy = rect.top + h * 0.5;
    let r = s * 0.44;
    let sw = icon_stroke_width(s);
    // 若呼叫端未提供圓角筆畫樣式，於此建立本地圓頭圓角備援，確保所有線性圖示一致圓潤
    let fallback_stroke = if round_stroke.is_none() {
        create_round_stroke_style(gpu)
    } else {
        None
    };
    let active_stroke = round_stroke.or(fallback_stroke.as_ref());

    // SAFETY: 呼叫端確保位於有效 Direct2D 繪製階段。
    unsafe {
        let brush = make_brush(ctx, color)?;
        let pen = crate::icons_actions::IconPen {
            ctx,
            gpu,
            stroke: active_stroke,
            brush: &brush,
            cx,
            cy,
            r,
            sw,
        };
        if crate::icons_actions::draw_action_icon(&pen, name)? {
            return Ok(());
        }
        if crate::icons_weather::draw_weather_icon(&pen, name, color, surface)? {
            return Ok(());
        }

        match name {
            "gpu" => {
                // 獨立顯示卡：左側 L 型 PCIe 檔板 + 圓角外殼 + 三葉渦輪風扇 + 底部金手指（純線性無底填）
                pen.polyline(&[(-0.66, -0.68), (-0.90, -0.68), (-0.90, 0.70)])?;
                let card = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.64,
                        top: cy - r * 0.46,
                        right: cx + r * 0.92,
                        bottom: cy + r * 0.44,
                    },
                    radiusX: r * 0.20,
                    radiusY: r * 0.20,
                };
                ctx.DrawRoundedRectangle(&raw const card, &brush, sw, active_stroke);
                let fan_c = Vector2 {
                    X: cx - r * 0.10,
                    Y: cy - r * 0.01,
                };
                let fan_r = r * 0.27;
                let fan = D2D1_ELLIPSE {
                    point: fan_c,
                    radiusX: fan_r,
                    radiusY: fan_r,
                };
                ctx.DrawEllipse(&raw const fan, &brush, sw * 0.92, active_stroke);
                for k in 0..3u8 {
                    let ang = f32::from(k) * std::f32::consts::TAU / 3.0 - 0.5;
                    let (sa, ca) = ang.sin_cos();
                    ctx.DrawLine(
                        fan_c,
                        Vector2 {
                            X: fan_c.X + fan_r * 0.85 * ca,
                            Y: fan_c.Y + fan_r * 0.85 * sa,
                        },
                        &brush,
                        sw * 0.90,
                        active_stroke,
                    );
                }
                let hub = D2D1_ELLIPSE {
                    point: fan_c,
                    radiusX: r * 0.09,
                    radiusY: r * 0.09,
                };
                ctx.FillEllipse(&raw const hub, &brush);
                for ry in [-0.20_f32, 0.0, 0.20] {
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + r * 0.40,
                            Y: cy + r * ry,
                        },
                        Vector2 {
                            X: cx + r * 0.68,
                            Y: cy + r * ry,
                        },
                        &brush,
                        sw * 0.90,
                        active_stroke,
                    );
                }
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.48,
                        Y: cy + r * 0.72,
                    },
                    Vector2 {
                        X: cx + r * 0.48,
                        Y: cy + r * 0.72,
                    },
                    &brush,
                    sw,
                    active_stroke,
                );
            }
            "cpu" => {
                // 圓角晶片本體 + 四面圓頭接腳
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.62,
                        top: cy - r * 0.62,
                        right: cx + r * 0.62,
                        bottom: cy + r * 0.62,
                    },
                    radiusX: r * 0.26,
                    radiusY: r * 0.26,
                };
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, active_stroke);
                let core = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.22,
                        top: cy - r * 0.22,
                        right: cx + r * 0.22,
                        bottom: cy + r * 0.22,
                    },
                    radiusX: r * 0.10,
                    radiusY: r * 0.10,
                };
                ctx.FillRoundedRectangle(&raw const core, &brush);
                for offset in [-r * 0.26, r * 0.26] {
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + offset,
                            Y: cy - r * 0.94,
                        },
                        Vector2 {
                            X: cx + offset,
                            Y: cy - r * 0.64,
                        },
                        &brush,
                        sw,
                        active_stroke,
                    );
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + offset,
                            Y: cy + r * 0.64,
                        },
                        Vector2 {
                            X: cx + offset,
                            Y: cy + r * 0.94,
                        },
                        &brush,
                        sw,
                        active_stroke,
                    );
                    ctx.DrawLine(
                        Vector2 {
                            X: cx - r * 0.94,
                            Y: cy + offset,
                        },
                        Vector2 {
                            X: cx - r * 0.64,
                            Y: cy + offset,
                        },
                        &brush,
                        sw,
                        active_stroke,
                    );
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + r * 0.64,
                            Y: cy + offset,
                        },
                        Vector2 {
                            X: cx + r * 0.94,
                            Y: cy + offset,
                        },
                        &brush,
                        sw,
                        active_stroke,
                    );
                }
            }
            "ram" => {
                // DIMM 條狀記憶體：純線性圓角 PCB + 三顆直立顆粒 + 帶防呆缺口的底部金手指
                let bar = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.92,
                        top: cy - r * 0.38,
                        right: cx + r * 0.92,
                        bottom: cy + r * 0.30,
                    },
                    radiusX: r * 0.18,
                    radiusY: r * 0.18,
                };
                ctx.DrawRoundedRectangle(&raw const bar, &brush, sw, active_stroke);
                for ox in [-r * 0.50, 0.0, r * 0.50] {
                    let chip = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cx + ox - r * 0.12,
                            top: cy - r * 0.18,
                            right: cx + ox + r * 0.12,
                            bottom: cy + r * 0.10,
                        },
                        radiusX: r * 0.05,
                        radiusY: r * 0.05,
                    };
                    ctx.FillRoundedRectangle(&raw const chip, &brush);
                }
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.74,
                        Y: cy + r * 0.62,
                    },
                    Vector2 {
                        X: cx - r * 0.14,
                        Y: cy + r * 0.62,
                    },
                    &brush,
                    sw,
                    active_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx + r * 0.14,
                        Y: cy + r * 0.62,
                    },
                    Vector2 {
                        X: cx + r * 0.74,
                        Y: cy + r * 0.62,
                    },
                    &brush,
                    sw,
                    active_stroke,
                );
            }
            "wifi" => {
                // 三層圓潤 Wi-Fi 弧線 + 底部圓點
                let dot = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx,
                        Y: cy + r * 0.62,
                    },
                    radiusX: sw * 0.68,
                    radiusY: sw * 0.68,
                };
                ctx.FillEllipse(&raw const dot, &brush);
                for rad in [r * 0.52, r * 0.92, r * 1.32] {
                    draw_wifi_arc(ctx, gpu, active_stroke, cx, cy + r * 0.62, rad, sw, &brush)?;
                }
            }
            "ethernet" => {
                // 簡約圓潤網路地球儀節點
                let globe = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.84,
                    radiusY: r * 0.84,
                };
                ctx.DrawEllipse(&raw const globe, &brush, sw, active_stroke);
                let inner = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.40,
                    radiusY: r * 0.84,
                };
                ctx.DrawEllipse(&raw const inner, &brush, sw * 0.90, active_stroke);
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.82,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx + r * 0.82,
                        Y: cy,
                    },
                    &brush,
                    sw * 0.90,
                    active_stroke,
                );
            }
            "down" => {
                // Quiet Glass 極簡對稱下行箭頭：俐落直線軸＋單一圓角連續 V 翼
                pen.line(0.0, -0.68, 0.0, 0.60);
                pen.polyline(&[(-0.40, 0.24), (0.0, 0.64), (0.40, 0.24)])?;
            }
            "up" => {
                // Quiet Glass 極簡對稱上行箭頭：俐落直線軸＋單一圓角連續 ^ 翼
                pen.line(0.0, 0.68, 0.0, -0.60);
                pen.polyline(&[(-0.40, -0.24), (0.0, -0.64), (0.40, -0.24)])?;
            }
            "drive" => {
                // Quiet Glass 極簡單層磁碟機輪廓＋單一狀態點（無雜線、無底填，縮小時不糊）
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.84,
                        top: cy - r * 0.48,
                        right: cx + r * 0.84,
                        bottom: cy + r * 0.48,
                    },
                    radiusX: r * 0.30,
                    radiusY: r * 0.30,
                };
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, active_stroke);
                let led_r = (sw * 0.58).max(1.0);
                let led = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx + r * 0.44,
                        Y: cy,
                    },
                    radiusX: led_r,
                    radiusY: led_r,
                };
                ctx.FillEllipse(&raw const led, &brush);
            }
            "battery" => {
                // 圓角線性電池本體 + 電量芯 + 右側電極
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.92,
                        top: cy - r * 0.50,
                        right: cx + r * 0.72,
                        bottom: cy + r * 0.50,
                    },
                    radiusX: r * 0.26,
                    radiusY: r * 0.26,
                };
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, active_stroke);
                let fill = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.64,
                        top: cy - r * 0.24,
                        right: cx + r * 0.34,
                        bottom: cy + r * 0.24,
                    },
                    radiusX: r * 0.12,
                    radiusY: r * 0.12,
                };
                ctx.FillRoundedRectangle(&raw const fill, &brush);
                ctx.DrawLine(
                    Vector2 {
                        X: cx + r * 0.94,
                        Y: cy - r * 0.20,
                    },
                    Vector2 {
                        X: cx + r * 0.94,
                        Y: cy + r * 0.20,
                    },
                    &brush,
                    sw,
                    active_stroke,
                );
            }
            "bolt" => {
                // 圓潤充電閃電
                let pts = [
                    Vector2 {
                        X: cx + r * 0.18,
                        Y: cy - r * 0.92,
                    },
                    Vector2 {
                        X: cx - r * 0.54,
                        Y: cy + r * 0.06,
                    },
                    Vector2 {
                        X: cx + r * 0.04,
                        Y: cy + r * 0.06,
                    },
                    Vector2 {
                        X: cx - r * 0.18,
                        Y: cy + r * 0.92,
                    },
                    Vector2 {
                        X: cx + r * 0.54,
                        Y: cy - r * 0.08,
                    },
                    Vector2 {
                        X: cx - r * 0.04,
                        Y: cy - r * 0.08,
                    },
                ];
                draw_filled_polygon(ctx, gpu, &pts, &brush)?;
            }
            "mouse" => {
                // 線性無線滑鼠輪廓 + 滾輪短線
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.56,
                        top: cy - r * 0.86,
                        right: cx + r * 0.56,
                        bottom: cy + r * 0.86,
                    },
                    radiusX: r * 0.54,
                    radiusY: r * 0.54,
                };
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, active_stroke);
                ctx.DrawLine(
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.46,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.16,
                    },
                    &brush,
                    sw,
                    active_stroke,
                );
            }
            "keyboard" => {
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.92,
                        top: cy - r * 0.52,
                        right: cx + r * 0.92,
                        bottom: cy + r * 0.52,
                    },
                    radiusX: r * 0.24,
                    radiusY: r * 0.24,
                };
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, active_stroke);
                for kx in [-r * 0.46, 0.0, r * 0.46] {
                    let dot = D2D1_ELLIPSE {
                        point: Vector2 {
                            X: cx + kx,
                            Y: cy - r * 0.12,
                        },
                        radiusX: sw * 0.52,
                        radiusY: sw * 0.52,
                    };
                    ctx.FillEllipse(&raw const dot, &brush);
                }
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.36,
                        Y: cy + r * 0.22,
                    },
                    Vector2 {
                        X: cx + r * 0.36,
                        Y: cy + r * 0.22,
                    },
                    &brush,
                    sw,
                    active_stroke,
                );
            }
            "headset" => {
                // 頭戴耳機圓潤弧線 + 雙耳罩
                draw_semicircle(
                    ctx,
                    gpu,
                    active_stroke,
                    cx,
                    cy + r * 0.08,
                    r * 0.72,
                    sw,
                    &brush,
                )?;
                for sx in [-r * 0.72, r * 0.72] {
                    let cup = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cx + sx - r * 0.20,
                            top: cy + r * 0.02,
                            right: cx + sx + r * 0.20,
                            bottom: cy + r * 0.72,
                        },
                        radiusX: r * 0.18,
                        radiusY: r * 0.18,
                    };
                    ctx.FillRoundedRectangle(&raw const cup, &brush);
                }
            }
            "gamepad" => {
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.92,
                        top: cy - r * 0.52,
                        right: cx + r * 0.92,
                        bottom: cy + r * 0.52,
                    },
                    radiusX: r * 0.46,
                    radiusY: r * 0.46,
                };
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, active_stroke);
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.54,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx - r * 0.20,
                        Y: cy,
                    },
                    &brush,
                    sw * 0.92,
                    active_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.37,
                        Y: cy - r * 0.17,
                    },
                    Vector2 {
                        X: cx - r * 0.37,
                        Y: cy + r * 0.17,
                    },
                    &brush,
                    sw * 0.92,
                    active_stroke,
                );
                for (dx, dy) in [(r * 0.30, -r * 0.10), (r * 0.50, r * 0.10)] {
                    let dot = D2D1_ELLIPSE {
                        point: Vector2 {
                            X: cx + dx,
                            Y: cy + dy,
                        },
                        radiusX: sw * 0.55,
                        radiusY: sw * 0.55,
                    };
                    ctx.FillEllipse(&raw const dot, &brush);
                }
            }
            "clock" | "uptime" => {
                let face = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.84,
                    radiusY: r * 0.84,
                };
                ctx.DrawEllipse(&raw const face, &brush, sw, active_stroke);
                pen.polyline(&[(0.0, -0.48), (0.0, 0.0), (0.36, 0.22)])?;
            }
            "moon" => {
                // Apple SF Symbols 風格真實新月（雙三次貝茲平滑弦月）
                if let Ok(path) = gpu.d2d_factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        let top = Vector2 {
                            X: cx + r * 0.12,
                            Y: cy - r * 0.82,
                        };
                        let bot = Vector2 {
                            X: cx + r * 0.78,
                            Y: cy + r * 0.42,
                        };
                        sink.BeginFigure(top, D2D1_FIGURE_BEGIN_FILLED);
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx - r * 0.88,
                                Y: cy - r * 0.72,
                            },
                            point2: Vector2 {
                                X: cx - r * 0.92,
                                Y: cy + r * 0.92,
                            },
                            point3: bot,
                        });
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx - r * 0.10,
                                Y: cy + r * 0.56,
                            },
                            point2: Vector2 {
                                X: cx - r * 0.36,
                                Y: cy - r * 0.30,
                            },
                            point3: top,
                        });
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        let _ = sink.Close();
                        ctx.FillGeometry(&path, &brush, None);
                    }
                }
            }
            "flame" => {
                // Apple SF Symbols flame.fill：不對稱 S 曲線躍動火舌 + 真正鏤空內焰
                if let Ok(path) = gpu.d2d_factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
                        let tip = Vector2 {
                            X: cx + r * 0.16,
                            Y: cy - r * 0.90,
                        };
                        let bot = Vector2 {
                            X: cx,
                            Y: cy + r * 0.86,
                        };
                        let left_notch = Vector2 {
                            X: cx - r * 0.38,
                            Y: cy - r * 0.30,
                        };
                        sink.BeginFigure(tip, D2D1_FIGURE_BEGIN_FILLED);
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx + r * 0.54,
                                Y: cy - r * 0.42,
                            },
                            point2: Vector2 {
                                X: cx + r * 0.86,
                                Y: cy + r * 0.52,
                            },
                            point3: bot,
                        });
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx - r * 0.76,
                                Y: cy + r * 0.84,
                            },
                            point2: Vector2 {
                                X: cx - r * 0.84,
                                Y: cy + r * 0.04,
                            },
                            point3: left_notch,
                        });
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx - r * 0.30,
                                Y: cy - r * 0.02,
                            },
                            point2: Vector2 {
                                X: cx - r * 0.16,
                                Y: cy - r * 0.48,
                            },
                            point3: tip,
                        });
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);

                        let inner_tip = Vector2 {
                            X: cx + r * 0.06,
                            Y: cy - r * 0.06,
                        };
                        let inner_bot = Vector2 {
                            X: cx + r * 0.02,
                            Y: cy + r * 0.62,
                        };
                        sink.BeginFigure(inner_tip, D2D1_FIGURE_BEGIN_FILLED);
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx + r * 0.36,
                                Y: cy + r * 0.22,
                            },
                            point2: Vector2 {
                                X: cx + r * 0.34,
                                Y: cy + r * 0.60,
                            },
                            point3: inner_bot,
                        });
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx - r * 0.30,
                                Y: cy + r * 0.60,
                            },
                            point2: Vector2 {
                                X: cx - r * 0.28,
                                Y: cy + r * 0.20,
                            },
                            point3: inner_tip,
                        });
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);

                        let _ = sink.Close();
                        ctx.FillGeometry(&path, &brush, None);
                    }
                }
            }
            "coffee" => {
                // 圓潤休息咖啡杯
                let cup = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.76,
                        top: cy - r * 0.28,
                        right: cx + r * 0.44,
                        bottom: cy + r * 0.74,
                    },
                    radiusX: r * 0.32,
                    radiusY: r * 0.32,
                };
                ctx.DrawRoundedRectangle(&raw const cup, &brush, sw, active_stroke);
                let handle = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx + r * 0.54,
                        Y: cy + r * 0.16,
                    },
                    radiusX: r * 0.26,
                    radiusY: r * 0.26,
                };
                ctx.DrawEllipse(&raw const handle, &brush, sw, active_stroke);
            }
            "play" => {
                // Apple SF Symbols play.fill：平滑圓角播放三角
                let pts = [
                    Vector2 {
                        X: cx - r * 0.46,
                        Y: cy - r * 0.68,
                    },
                    Vector2 {
                        X: cx + r * 0.72,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx - r * 0.46,
                        Y: cy + r * 0.68,
                    },
                ];
                draw_rounded_triangle(ctx, gpu, pts, r * 0.18, &brush)?;
            }
            "pause" => {
                for ox in [-r * 0.34, r * 0.34] {
                    let bar = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cx + ox - r * 0.18,
                            top: cy - r * 0.62,
                            right: cx + ox + r * 0.18,
                            bottom: cy + r * 0.62,
                        },
                        radiusX: r * 0.16,
                        radiusY: r * 0.16,
                    };
                    ctx.FillRoundedRectangle(&raw const bar, &brush);
                }
            }
            "speaker" | "speaker_mute" => {
                // Apple Control Center 圓潤喇叭
                let cone = [
                    Vector2 {
                        X: cx - r * 0.82,
                        Y: cy - r * 0.28,
                    },
                    Vector2 {
                        X: cx - r * 0.34,
                        Y: cy - r * 0.28,
                    },
                    Vector2 {
                        X: cx + r * 0.14,
                        Y: cy - r * 0.68,
                    },
                    Vector2 {
                        X: cx + r * 0.14,
                        Y: cy + r * 0.68,
                    },
                    Vector2 {
                        X: cx - r * 0.34,
                        Y: cy + r * 0.28,
                    },
                    Vector2 {
                        X: cx - r * 0.82,
                        Y: cy + r * 0.28,
                    },
                ];
                draw_filled_polygon(ctx, gpu, &cone, &brush)?;
                if name == "speaker" {
                    draw_sound_wave(
                        ctx,
                        gpu,
                        active_stroke,
                        cx + r * 0.26,
                        cy,
                        r * 0.40,
                        sw,
                        &brush,
                    )?;
                    draw_sound_wave(
                        ctx,
                        gpu,
                        active_stroke,
                        cx + r * 0.26,
                        cy,
                        r * 0.70,
                        sw,
                        &brush,
                    )?;
                } else {
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + r * 0.38,
                            Y: cy - r * 0.32,
                        },
                        Vector2 {
                            X: cx + r * 0.88,
                            Y: cy + r * 0.32,
                        },
                        &brush,
                        sw,
                        active_stroke,
                    );
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + r * 0.88,
                            Y: cy - r * 0.32,
                        },
                        Vector2 {
                            X: cx + r * 0.38,
                            Y: cy + r * 0.32,
                        },
                        &brush,
                        sw,
                        active_stroke,
                    );
                }
            }
            "vol_down" => {
                pen.line(-0.56, 0.0, 0.56, 0.0);
            }
            "vol_up" => {
                pen.line(-0.56, 0.0, 0.56, 0.0);
                pen.line(0.0, -0.56, 0.0, 0.56);
            }
            "checklist" => {
                let box_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.80,
                        top: cy - r * 0.80,
                        right: cx + r * 0.80,
                        bottom: cy + r * 0.80,
                    },
                    radiusX: r * 0.34,
                    radiusY: r * 0.34,
                };
                ctx.DrawRoundedRectangle(&raw const box_rr, &brush, sw, active_stroke);
                pen.polyline(&[(-0.36, 0.02), (-0.08, 0.30), (0.40, -0.28)])?;
            }
            "check" => {
                let el = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.82,
                    radiusY: r * 0.82,
                };
                ctx.FillEllipse(&raw const el, &brush);
                let white = make_brush(ctx, ColorRgba::new(1.0, 1.0, 1.0, 0.96))?;
                let white_pen = pen.with_brush(&white);
                white_pen.polyline(&[(-0.34, 0.02), (-0.08, 0.28), (0.36, -0.26)])?;
            }
            "circle" => {
                let el = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.78,
                    radiusY: r * 0.78,
                };
                ctx.DrawEllipse(&raw const el, &brush, sw, active_stroke);
            }
            "calendar" => {
                // macOS 行事曆向量圖示（頂部裝訂環＋圓角外框＋橫線＋日期亮點）
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.82,
                        top: cy - r * 0.66,
                        right: cx + r * 0.82,
                        bottom: cy + r * 0.84,
                    },
                    radiusX: r * 0.28,
                    radiusY: r * 0.28,
                };
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, active_stroke);
                for ox in [-r * 0.38, r * 0.38] {
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + ox,
                            Y: cy - r * 0.88,
                        },
                        Vector2 {
                            X: cx + ox,
                            Y: cy - r * 0.44,
                        },
                        &brush,
                        sw,
                        active_stroke,
                    );
                }
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.78,
                        Y: cy - r * 0.18,
                    },
                    Vector2 {
                        X: cx + r * 0.78,
                        Y: cy - r * 0.18,
                    },
                    &brush,
                    sw * 0.92,
                    active_stroke,
                );
                let dot = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx,
                        Y: cy + r * 0.30,
                    },
                    radiusX: r * 0.18,
                    radiusY: r * 0.18,
                };
                ctx.FillEllipse(&raw const dot, &brush);
            }
            "spark" => {
                // Apple Intelligence 風格四角星芒（平滑內凹貝茲星）
                if let Ok(path) = gpu.d2d_factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        let top = Vector2 {
                            X: cx,
                            Y: cy - r * 0.88,
                        };
                        let right = Vector2 {
                            X: cx + r * 0.88,
                            Y: cy,
                        };
                        let bottom = Vector2 {
                            X: cx,
                            Y: cy + r * 0.88,
                        };
                        let left = Vector2 {
                            X: cx - r * 0.88,
                            Y: cy,
                        };
                        let c = r * 0.16;
                        sink.BeginFigure(top, D2D1_FIGURE_BEGIN_FILLED);
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx + c,
                                Y: cy - c,
                            },
                            point2: Vector2 {
                                X: cx + c,
                                Y: cy - c,
                            },
                            point3: right,
                        });
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx + c,
                                Y: cy + c,
                            },
                            point2: Vector2 {
                                X: cx + c,
                                Y: cy + c,
                            },
                            point3: bottom,
                        });
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx - c,
                                Y: cy + c,
                            },
                            point2: Vector2 {
                                X: cx - c,
                                Y: cy + c,
                            },
                            point3: left,
                        });
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx - c,
                                Y: cy - c,
                            },
                            point2: Vector2 {
                                X: cx - c,
                                Y: cy - c,
                            },
                            point3: top,
                        });
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        let _ = sink.Close();
                        ctx.FillGeometry(&path, &brush, None);
                    }
                }
            }
            "devices" => {
                // Apple SF Symbols laptopcomputer.and.iphone：統一純線性空心輪廓
                let laptop_screen = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.90,
                        top: cy - r * 0.58,
                        right: cx + r * 0.14,
                        bottom: cy + r * 0.24,
                    },
                    radiusX: r * 0.16,
                    radiusY: r * 0.16,
                };
                ctx.DrawRoundedRectangle(&raw const laptop_screen, &brush, sw, active_stroke);
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.96,
                        Y: cy + r * 0.48,
                    },
                    Vector2 {
                        X: cx + r * 0.18,
                        Y: cy + r * 0.48,
                    },
                    &brush,
                    sw,
                    active_stroke,
                );
                let phone = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx + r * 0.40,
                        top: cy - r * 0.28,
                        right: cx + r * 0.92,
                        bottom: cy + r * 0.64,
                    },
                    radiusX: r * 0.16,
                    radiusY: r * 0.16,
                };
                ctx.DrawRoundedRectangle(&raw const phone, &brush, sw, active_stroke);
                ctx.DrawLine(
                    Vector2 {
                        X: cx + r * 0.56,
                        Y: cy + r * 0.44,
                    },
                    Vector2 {
                        X: cx + r * 0.76,
                        Y: cy + r * 0.44,
                    },
                    &brush,
                    sw * 0.90,
                    active_stroke,
                );
            }
            "laptop" => {
                // 簡約筆電螢幕＋底座
                let screen = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.76,
                        top: cy - r * 0.62,
                        right: cx + r * 0.76,
                        bottom: cy + r * 0.32,
                    },
                    radiusX: r * 0.20,
                    radiusY: r * 0.20,
                };
                ctx.DrawRoundedRectangle(&raw const screen, &brush, sw, active_stroke);
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.92,
                        Y: cy + r * 0.56,
                    },
                    Vector2 {
                        X: cx + r * 0.92,
                        Y: cy + r * 0.56,
                    },
                    &brush,
                    sw,
                    active_stroke,
                );
            }
            "wind" => {
                pen.line(-0.82, -0.24, 0.58, -0.24);
                pen.line(-0.62, 0.24, 0.82, 0.24);
            }
            "music" => {
                // Apple Music 風格雙音符
                let note_l = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx - r * 0.40,
                        Y: cy + r * 0.48,
                    },
                    radiusX: r * 0.24,
                    radiusY: r * 0.18,
                };
                let note_r = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx + r * 0.36,
                        Y: cy + r * 0.34,
                    },
                    radiusX: r * 0.24,
                    radiusY: r * 0.18,
                };
                ctx.FillEllipse(&raw const note_l, &brush);
                ctx.FillEllipse(&raw const note_r, &brush);
                pen.polyline(&[(-0.18, 0.44), (-0.18, -0.52), (0.58, -0.66), (0.58, 0.30)])?;
            }
            "prev" => {
                let bar = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.66,
                        top: cy - r * 0.50,
                        right: cx - r * 0.42,
                        bottom: cy + r * 0.50,
                    },
                    radiusX: r * 0.12,
                    radiusY: r * 0.12,
                };
                ctx.FillRoundedRectangle(&raw const bar, &brush);
                let tri = [
                    Vector2 {
                        X: cx - r * 0.34,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx + r * 0.60,
                        Y: cy - r * 0.54,
                    },
                    Vector2 {
                        X: cx + r * 0.60,
                        Y: cy + r * 0.54,
                    },
                ];
                draw_rounded_triangle(ctx, gpu, tri, r * 0.14, &brush)?;
            }
            "next" => {
                let tri = [
                    Vector2 {
                        X: cx + r * 0.34,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx - r * 0.60,
                        Y: cy - r * 0.54,
                    },
                    Vector2 {
                        X: cx - r * 0.60,
                        Y: cy + r * 0.54,
                    },
                ];
                draw_rounded_triangle(ctx, gpu, tri, r * 0.14, &brush)?;
                let bar = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx + r * 0.42,
                        top: cy - r * 0.50,
                        right: cx + r * 0.66,
                        bottom: cy + r * 0.50,
                    },
                    radiusX: r * 0.12,
                    radiusY: r * 0.12,
                };
                ctx.FillRoundedRectangle(&raw const bar, &brush);
            }
            "stocks" => {
                // Apple Stocks 風格上升折線走勢 + 端點圓珠
                pen.polyline(&[(-0.80, 0.44), (-0.24, -0.08), (0.12, 0.20), (0.74, -0.46)])?;
                let tip = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx + r * 0.74,
                        Y: cy - r * 0.46,
                    },
                    radiusX: sw * 0.72,
                    radiusY: sw * 0.72,
                };
                ctx.FillEllipse(&raw const tip, &brush);
            }
            "hourglass" => {
                // 上下橫蓋 + 對稱沙漏線條 + 底部實心沙丘
                pen.line(-0.58, -0.82, 0.58, -0.82);
                pen.line(-0.58, 0.82, 0.58, 0.82);
                pen.line(-0.48, -0.78, 0.48, 0.78);
                pen.line(0.48, -0.78, -0.48, 0.78);
                let sand = [
                    Vector2 {
                        X: cx,
                        Y: cy + r * 0.24,
                    },
                    Vector2 {
                        X: cx + r * 0.34,
                        Y: cy + r * 0.76,
                    },
                    Vector2 {
                        X: cx - r * 0.34,
                        Y: cy + r * 0.76,
                    },
                ];
                draw_filled_polygon(ctx, gpu, &sand, &brush)?;
            }
            "stopwatch" => {
                // 碼錶：頂部按鈕 + 錶面 + 指針
                let face = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx,
                        Y: cy + r * 0.10,
                    },
                    radiusX: r * 0.70,
                    radiusY: r * 0.70,
                };
                ctx.DrawEllipse(&raw const face, &brush, sw, active_stroke);
                pen.line(-0.26, -0.86, 0.26, -0.86);
                pen.line(0.0, -0.84, 0.0, -0.62);
                pen.line(0.0, 0.10, 0.34, -0.22);
            }
            "processes" => {
                // 處理序排行：三道由長到短圓角橫條
                for (ry, right_factor) in [(-0.48_f32, 0.84_f32), (0.0, 0.34), (0.48, -0.06)] {
                    let bar = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cx - r * 0.84,
                            top: cy + r * ry - sw * 0.58,
                            right: cx + r * right_factor,
                            bottom: cy + r * ry + sw * 0.58,
                        },
                        radiusX: sw * 0.58,
                        radiusY: sw * 0.58,
                    };
                    ctx.FillRoundedRectangle(&raw const bar, &brush);
                }
            }
            "disk_io" => {
                // 磁碟讀寫活動圖示：上方極簡單層 SSD 輪廓＋狀態點，下方俐落對稱 ↓ / ↑ 雙翼箭頭
                let bar = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.84,
                        top: cy - r * 0.78,
                        right: cx + r * 0.84,
                        bottom: cy - r * 0.10,
                    },
                    radiusX: r * 0.24,
                    radiusY: r * 0.24,
                };
                ctx.DrawRoundedRectangle(&raw const bar, &brush, sw, active_stroke);
                let led = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx + r * 0.44,
                        Y: cy - r * 0.44,
                    },
                    radiusX: (sw * 0.54).max(1.0),
                    radiusY: (sw * 0.54).max(1.0),
                };
                ctx.FillEllipse(&raw const led, &brush);
                // 左側 ↓ 讀取箭頭
                pen.line(-0.36, 0.22, -0.36, 0.80);
                pen.polyline(&[(-0.60, 0.56), (-0.36, 0.82), (-0.12, 0.56)])?;
                // 右側 ↑ 寫入箭頭
                pen.line(0.36, 0.82, 0.36, 0.24);
                pen.polyline(&[(0.12, 0.48), (0.36, 0.22), (0.60, 0.48)])?;
            }
            _ => {}
        }
        Ok(())
    }
}

/// 繪製七種 Quiet Glass 裝置實心剪影（單一 `ID2D1PathGeometry` 單次填色，無透明疊色接縫）。
#[allow(clippy::too_many_lines)]
unsafe fn draw_device_silhouette(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    name: &str,
    cx: f32,
    cy: f32,
    r: f32,
    brush: &ID2D1SolidColorBrush,
) -> Result<(), RenderError> {
    let pt = |x: f32, y: f32| Vector2 {
        X: cx + r * x,
        Y: cy + r * y,
    };
    // SAFETY: 呼叫端位於有效繪製階段；路徑建立、關閉並立即單次填色。
    unsafe {
        let path = gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("silhouette path", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("silhouette open", &e))?;

        match name {
            "mouse" => {
                // Apple computermouse.fill：飽滿橢圓滑鼠本體 + ALTERNATE 鏤空滾輪槽
                sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
                add_rounded_rect_figure(
                    &sink,
                    cx - r * 0.54,
                    cy - r * 0.86,
                    cx + r * 0.54,
                    cy + r * 0.86,
                    r * 0.52,
                    r * 0.52,
                );
                add_rounded_rect_figure(
                    &sink,
                    cx - r * 0.10,
                    cy - r * 0.50,
                    cx + r * 0.10,
                    cy - r * 0.12,
                    r * 0.10,
                    r * 0.10,
                );
            }
            "gamepad" => {
                // Apple gamecontroller.fill：流線手把剪影 + ALTERNATE 鏤空單一十字鍵與雙按鍵
                sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
                sink.BeginFigure(pt(-0.50, -0.46), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddLine(pt(0.50, -0.46));
                // 右側肩部至右手把弧線
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: pt(0.88, -0.46),
                    point2: pt(0.98, 0.04),
                    point3: pt(0.84, 0.44),
                });
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: pt(0.74, 0.64),
                    point2: pt(0.46, 0.58),
                    point3: pt(0.32, 0.30),
                });
                // 中央下凹拱橋
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: pt(0.24, 0.20),
                    point2: pt(-0.24, 0.20),
                    point3: pt(-0.32, 0.30),
                });
                // 左手把至左側肩部弧線
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: pt(-0.46, 0.58),
                    point2: pt(-0.74, 0.64),
                    point3: pt(-0.84, 0.44),
                });
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: pt(-0.98, 0.04),
                    point2: pt(-0.88, -0.46),
                    point3: pt(-0.50, -0.46),
                });
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);

                // 左側單一 12 點十字鍵鏤空（避免雙矩形重疊導致中心反填）
                let (dx, dy) = (-0.42_f32, -0.02_f32);
                let (arm, thick) = (0.21_f32, 0.068_f32);
                let cross = [
                    (dx - thick, dy - arm),
                    (dx + thick, dy - arm),
                    (dx + thick, dy - thick),
                    (dx + arm, dy - thick),
                    (dx + arm, dy + thick),
                    (dx + thick, dy + thick),
                    (dx + thick, dy + arm),
                    (dx - thick, dy + arm),
                    (dx - thick, dy + thick),
                    (dx - arm, dy + thick),
                    (dx - arm, dy - thick),
                    (dx - thick, dy - thick),
                ];
                sink.BeginFigure(pt(cross[0].0, cross[0].1), D2D1_FIGURE_BEGIN_FILLED);
                for &(px, py) in &cross[1..] {
                    sink.AddLine(pt(px, py));
                }
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);

                // 右側雙圓點按鍵鏤空
                add_ellipse_figure(&sink, cx + r * 0.34, cy - r * 0.10, r * 0.09, r * 0.09);
                add_ellipse_figure(&sink, cx + r * 0.54, cy + r * 0.08, r * 0.09, r * 0.09);
            }
            "headset" => {
                // Apple headphones 實心剪影：WINDING 聯集厚圓弧頭樑＋雙飽滿圓角耳罩（無重疊疊色）
                sink.SetFillMode(D2D1_FILL_MODE_WINDING);
                let arch_cy = cy + r * 0.08;
                let outer_r = r * 0.80;
                let inner_r = r * 0.60;
                sink.BeginFigure(
                    Vector2 {
                        X: cx - outer_r,
                        Y: arch_cy,
                    },
                    D2D1_FIGURE_BEGIN_FILLED,
                );
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: Vector2 {
                        X: cx + outer_r,
                        Y: arch_cy,
                    },
                    size: D2D_SIZE_F {
                        width: outer_r,
                        height: outer_r,
                    },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                });
                sink.AddLine(Vector2 {
                    X: cx + inner_r,
                    Y: arch_cy,
                });
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: Vector2 {
                        X: cx - inner_r,
                        Y: arch_cy,
                    },
                    size: D2D_SIZE_F {
                        width: inner_r,
                        height: inner_r,
                    },
                    rotationAngle: 0.0,
                    sweepDirection:
                        windows::Win32::Graphics::Direct2D::D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                });
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);

                // 左、右飽滿實心耳罩（與頭樑端點順暢銜接）
                add_rounded_rect_figure(
                    &sink,
                    cx - r * 0.86,
                    cy - r * 0.02,
                    cx - r * 0.46,
                    cy + r * 0.74,
                    r * 0.19,
                    r * 0.19,
                );
                add_rounded_rect_figure(
                    &sink,
                    cx + r * 0.46,
                    cy - r * 0.02,
                    cx + r * 0.86,
                    cy + r * 0.74,
                    r * 0.19,
                    r * 0.19,
                );
            }
            "keyboard" => {
                // Apple keyboard.fill：實心鍵盤底座 + ALTERNATE 鏤空按鍵列與空白鍵
                sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
                add_rounded_rect_figure(
                    &sink,
                    cx - r * 0.92,
                    cy - r * 0.52,
                    cx + r * 0.92,
                    cy + r * 0.52,
                    r * 0.22,
                    r * 0.22,
                );
                for kx in [-0.60_f32, -0.20, 0.20, 0.60] {
                    add_rounded_rect_figure(
                        &sink,
                        cx + r * (kx - 0.12),
                        cy - r * 0.28,
                        cx + r * (kx + 0.12),
                        cy - r * 0.10,
                        r * 0.06,
                        r * 0.06,
                    );
                }
                // 下排：左修飾鍵、中央寬空白鍵、右修飾鍵
                add_rounded_rect_figure(
                    &sink,
                    cx - r * 0.72,
                    cy + r * 0.08,
                    cx - r * 0.48,
                    cy + r * 0.26,
                    r * 0.06,
                    r * 0.06,
                );
                add_rounded_rect_figure(
                    &sink,
                    cx - r * 0.36,
                    cy + r * 0.08,
                    cx + r * 0.36,
                    cy + r * 0.26,
                    r * 0.07,
                    r * 0.07,
                );
                add_rounded_rect_figure(
                    &sink,
                    cx + r * 0.48,
                    cy + r * 0.08,
                    cx + r * 0.72,
                    cy + r * 0.26,
                    r * 0.06,
                    r * 0.06,
                );
            }
            "laptop" => {
                // Apple laptopcomputer 實心剪影：實心圓角螢幕蓋＋底部寬底座膠囊
                sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
                add_rounded_rect_figure(
                    &sink,
                    cx - r * 0.74,
                    cy - r * 0.58,
                    cx + r * 0.74,
                    cy + r * 0.30,
                    r * 0.16,
                    r * 0.16,
                );
                add_rounded_rect_figure(
                    &sink,
                    cx - r * 0.94,
                    cy + r * 0.40,
                    cx + r * 0.94,
                    cy + r * 0.60,
                    r * 0.10,
                    r * 0.10,
                );
            }
            "battery" => {
                // Apple battery.75 實心剪影：ALTERNATE 三層奇偶（實心外殼 / 透明空隙 / 實心電量芯）+ 右電極凸起
                sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
                add_rounded_rect_figure(
                    &sink,
                    cx - r * 0.90,
                    cy - r * 0.48,
                    cx + r * 0.72,
                    cy + r * 0.48,
                    r * 0.24,
                    r * 0.24,
                );
                add_rounded_rect_figure(
                    &sink,
                    cx - r * 0.72,
                    cy - r * 0.30,
                    cx + r * 0.54,
                    cy + r * 0.30,
                    r * 0.12,
                    r * 0.12,
                );
                add_rounded_rect_figure(
                    &sink,
                    cx - r * 0.58,
                    cy - r * 0.18,
                    cx + r * 0.34,
                    cy + r * 0.18,
                    r * 0.08,
                    r * 0.08,
                );
                add_rounded_rect_figure(
                    &sink,
                    cx + r * 0.82,
                    cy - r * 0.20,
                    cx + r * 0.98,
                    cy + r * 0.20,
                    r * 0.08,
                    r * 0.08,
                );
            }
            "devices" => {
                // Apple laptopcomputer.and.iphone 實心剪影：左實心筆電＋右實心手機（含鏤空 Home 條）
                sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
                add_rounded_rect_figure(
                    &sink,
                    cx - r * 0.92,
                    cy - r * 0.54,
                    cx + r * 0.16,
                    cy + r * 0.22,
                    r * 0.14,
                    r * 0.14,
                );
                add_rounded_rect_figure(
                    &sink,
                    cx - r * 0.98,
                    cy + r * 0.32,
                    cx + r * 0.22,
                    cy + r * 0.50,
                    r * 0.09,
                    r * 0.09,
                );
                add_rounded_rect_figure(
                    &sink,
                    cx + r * 0.36,
                    cy - r * 0.26,
                    cx + r * 0.94,
                    cy + r * 0.56,
                    r * 0.14,
                    r * 0.14,
                );
                add_rounded_rect_figure(
                    &sink,
                    cx + r * 0.52,
                    cy + r * 0.38,
                    cx + r * 0.78,
                    cy + r * 0.46,
                    r * 0.04,
                    r * 0.04,
                );
            }
            _ => {}
        }

        sink.Close()
            .map_err(|e| classify_dx_error("silhouette close", &e))?;
        ctx.FillGeometry(&path, brush, None);
    }
    Ok(())
}

/// 在 `ID2D1GeometrySink` 中寫入一個順時針封閉圓角矩形子路徑（供 `ALTERNATE` / `WINDING` 複合剪影使用）。
unsafe fn add_rounded_rect_figure(
    sink: &ID2D1GeometrySink,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    rx: f32,
    ry: f32,
) {
    let rx = rx.min((right - left) * 0.5).max(0.0);
    let ry = ry.min((bottom - top) * 0.5).max(0.0);
    let kx = rx * BEZIER_CIRCLE_K;
    let ky = ry * BEZIER_CIRCLE_K;

    // SAFETY: `sink` 為呼叫端已開啟之有效幾何寫入器。
    unsafe {
        sink.BeginFigure(
            Vector2 {
                X: left + rx,
                Y: top,
            },
            D2D1_FIGURE_BEGIN_FILLED,
        );
        sink.AddLine(Vector2 {
            X: right - rx,
            Y: top,
        });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: Vector2 {
                X: right - rx + kx,
                Y: top,
            },
            point2: Vector2 {
                X: right,
                Y: top + ry - ky,
            },
            point3: Vector2 {
                X: right,
                Y: top + ry,
            },
        });
        sink.AddLine(Vector2 {
            X: right,
            Y: bottom - ry,
        });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: Vector2 {
                X: right,
                Y: bottom - ry + ky,
            },
            point2: Vector2 {
                X: right - rx + kx,
                Y: bottom,
            },
            point3: Vector2 {
                X: right - rx,
                Y: bottom,
            },
        });
        sink.AddLine(Vector2 {
            X: left + rx,
            Y: bottom,
        });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: Vector2 {
                X: left + rx - kx,
                Y: bottom,
            },
            point2: Vector2 {
                X: left,
                Y: bottom - ry + ky,
            },
            point3: Vector2 {
                X: left,
                Y: bottom - ry,
            },
        });
        sink.AddLine(Vector2 {
            X: left,
            Y: top + ry,
        });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: Vector2 {
                X: left,
                Y: top + ry - ky,
            },
            point2: Vector2 {
                X: left + rx - kx,
                Y: top,
            },
            point3: Vector2 {
                X: left + rx,
                Y: top,
            },
        });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
    }
}

/// 在 `ID2D1GeometrySink` 中寫入一個順時針封閉橢圓子路徑（供 `ALTERNATE` 圓形鏤空使用）。
unsafe fn add_ellipse_figure(sink: &ID2D1GeometrySink, cx: f32, cy: f32, rx: f32, ry: f32) {
    let kx = rx * BEZIER_CIRCLE_K;
    let ky = ry * BEZIER_CIRCLE_K;
    // SAFETY: `sink` 為呼叫端已開啟之有效幾何寫入器。
    unsafe {
        sink.BeginFigure(Vector2 { X: cx, Y: cy - ry }, D2D1_FIGURE_BEGIN_FILLED);
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: Vector2 {
                X: cx + kx,
                Y: cy - ry,
            },
            point2: Vector2 {
                X: cx + rx,
                Y: cy - ky,
            },
            point3: Vector2 { X: cx + rx, Y: cy },
        });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: Vector2 {
                X: cx + rx,
                Y: cy + ky,
            },
            point2: Vector2 {
                X: cx + kx,
                Y: cy + ry,
            },
            point3: Vector2 { X: cx, Y: cy + ry },
        });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: Vector2 {
                X: cx - kx,
                Y: cy + ry,
            },
            point2: Vector2 {
                X: cx - rx,
                Y: cy + ky,
            },
            point3: Vector2 { X: cx - rx, Y: cy },
        });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: Vector2 {
                X: cx - rx,
                Y: cy - ky,
            },
            point2: Vector2 {
                X: cx - kx,
                Y: cy - ry,
            },
            point3: Vector2 { X: cx, Y: cy - ry },
        });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
    }
}

fn create_round_stroke_style(gpu: &SharedGpuDevice) -> Option<ID2D1StrokeStyle> {
    let props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        ..Default::default()
    };
    // SAFETY: `gpu.d2d_factory` 為有效共享 Direct2D 工廠。
    unsafe { ID2D1Factory::CreateStrokeStyle(&gpu.d2d_factory, &raw const props, None).ok() }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_wifi_arc(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    round_stroke: Option<&ID2D1StrokeStyle>,
    cx: f32,
    cy: f32,
    radius: f32,
    sw: f32,
    brush: &ID2D1SolidColorBrush,
) -> Result<(), RenderError> {
    let start_a = (-135.0_f32).to_radians();
    let end_a = (-45.0_f32).to_radians();
    let p1 = Vector2 {
        X: cx + radius * start_a.cos(),
        Y: cy + radius * start_a.sin(),
    };
    let p2 = Vector2 {
        X: cx + radius * end_a.cos(),
        Y: cy + radius * end_a.sin(),
    };
    // SAFETY: 建立圓潤弧線路徑並立即繪製。
    unsafe {
        let path = gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("wifi arc", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("wifi open", &e))?;
        sink.BeginFigure(p1, D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: p2,
            size: D2D_SIZE_F {
                width: radius,
                height: radius,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()
            .map_err(|e| classify_dx_error("wifi close", &e))?;
        ctx.DrawGeometry(&path, brush, sw, round_stroke);
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_semicircle(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    round_stroke: Option<&ID2D1StrokeStyle>,
    cx: f32,
    cy: f32,
    radius: f32,
    sw: f32,
    brush: &ID2D1SolidColorBrush,
) -> Result<(), RenderError> {
    let p1 = Vector2 {
        X: cx - radius,
        Y: cy,
    };
    let p2 = Vector2 {
        X: cx + radius,
        Y: cy,
    };
    // SAFETY: 建立半圓路徑並立即繪製。
    unsafe {
        let path = gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("semicircle", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("semicircle open", &e))?;
        sink.BeginFigure(p1, D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: p2,
            size: D2D_SIZE_F {
                width: radius,
                height: radius,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()
            .map_err(|e| classify_dx_error("semicircle close", &e))?;
        ctx.DrawGeometry(&path, brush, sw, round_stroke);
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_sound_wave(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    round_stroke: Option<&ID2D1StrokeStyle>,
    cx: f32,
    cy: f32,
    radius: f32,
    sw: f32,
    brush: &ID2D1SolidColorBrush,
) -> Result<(), RenderError> {
    let start_a = (-42.0_f32).to_radians();
    let end_a = (42.0_f32).to_radians();
    let p1 = Vector2 {
        X: cx + radius * start_a.cos(),
        Y: cy + radius * start_a.sin(),
    };
    let p2 = Vector2 {
        X: cx + radius * end_a.cos(),
        Y: cy + radius * end_a.sin(),
    };
    // SAFETY: 建立聲波弧線並立即繪製。
    unsafe {
        let path = gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("wave arc", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("wave open", &e))?;
        sink.BeginFigure(p1, D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: p2,
            size: D2D_SIZE_F {
                width: radius,
                height: radius,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()
            .map_err(|e| classify_dx_error("wave close", &e))?;
        ctx.DrawGeometry(&path, brush, sw, round_stroke);
        Ok(())
    }
}

/// 以三次貝茲圓角繪製實心圓角三角形（Apple SF Symbols 播放／切歌鍵質感）。
unsafe fn draw_rounded_triangle(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    pts: [Vector2; 3],
    corner_r: f32,
    brush: &ID2D1SolidColorBrush,
) -> Result<(), RenderError> {
    let lerp = |a: Vector2, b: Vector2, dist: f32| {
        let dx = b.X - a.X;
        let dy = b.Y - a.Y;
        let len = dx.hypot(dy).max(0.001);
        let t = (dist / len).min(0.45);
        Vector2 {
            X: a.X + dx * t,
            Y: a.Y + dy * t,
        }
    };
    let mut starts = [Vector2::default(); 3];
    let mut ends = [Vector2::default(); 3];
    for i in 0..3 {
        let prev = pts[(i + 2) % 3];
        let curr = pts[i];
        let next = pts[(i + 1) % 3];
        starts[i] = lerp(curr, prev, corner_r);
        ends[i] = lerp(curr, next, corner_r);
    }
    // SAFETY: 建立封閉圓角三角路徑並立即填色。
    unsafe {
        let path = gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("rtri", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("rtri open", &e))?;
        sink.BeginFigure(starts[0], D2D1_FIGURE_BEGIN_FILLED);
        for i in 0..3 {
            let corner = pts[i];
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: corner,
                point2: corner,
                point3: ends[i],
            });
            sink.AddLine(starts[(i + 1) % 3]);
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| classify_dx_error("rtri close", &e))?;
        ctx.FillGeometry(&path, brush, None);
        Ok(())
    }
}

unsafe fn draw_filled_polygon(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    pts: &[Vector2],
    brush: &ID2D1SolidColorBrush,
) -> Result<(), RenderError> {
    if pts.len() < 3 {
        return Ok(());
    }
    // SAFETY: 建立封閉多邊形路徑並立即填色。
    unsafe {
        let path = gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("poly", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("poly open", &e))?;
        sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_FILLED);
        for &pt in &pts[1..] {
            sink.AddLine(pt);
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| classify_dx_error("poly close", &e))?;
        ctx.FillGeometry(&path, brush, None);
        Ok(())
    }
}

unsafe fn make_brush(
    ctx: &ID2D1DeviceContext,
    c: ColorRgba,
) -> Result<ID2D1SolidColorBrush, RenderError> {
    // SAFETY: `ctx` 為有效 Direct2D 裝置內容。
    unsafe {
        ctx.CreateSolidColorBrush(
            &D2D1_COLOR_F {
                r: c.r,
                g: c.g,
                b: c.b,
                a: c.a,
            },
            None,
        )
        .map_err(|e| classify_dx_error("CreateSolidColorBrush(icon)", &e))
    }
}

#[cfg(test)]
mod tests {
    use deskkit_common::ColorRgba;
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_TARGET,
        D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_MAP_OPTIONS_READ,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

    use super::{
        ButtonStyle, IconSurface, button_style, create_round_stroke_style, draw_vector_icon_on,
        draw_vector_icon_silhouette_on, icon_stroke_width, is_silhouette_icon, is_supported_icon,
    };
    use crate::RenderError;
    use crate::device::{SharedGpuDevice, classify_dx_error};

    /// 全部內建支援之向量圖示清單（`icons.rs` 47 個 + `icons_actions.rs` 18 個 = 65 個）。
    const ALL_SUPPORTED_ICONS: &[&str] = &[
        "cpu",
        "gpu",
        "ram",
        "wifi",
        "ethernet",
        "down",
        "up",
        "drive",
        "battery",
        "bolt",
        "mouse",
        "keyboard",
        "headset",
        "gamepad",
        "clock",
        "moon",
        "flame",
        "coffee",
        "play",
        "pause",
        "speaker",
        "speaker_mute",
        "vol_down",
        "vol_up",
        "checklist",
        "check",
        "circle",
        "uptime",
        "calendar",
        "spark",
        "devices",
        "laptop",
        "sun",
        "cloud",
        "cloud_sun",
        "rain",
        "snow",
        "storm",
        "wind",
        "music",
        "prev",
        "next",
        "stocks",
        "hourglass",
        "stopwatch",
        "processes",
        "disk_io",
        // icons_actions.rs (18)
        "plus",
        "checkmark",
        "refresh",
        "lock",
        "copy",
        "gear",
        "chevron_right",
        "chevron_down",
        "swap",
        "eye",
        "eye_off",
        "appearance",
        "more",
        "activity",
        "link",
        "folder",
        "envelope",
        "app_grid",
    ];

    const SILHOUETTE_ICONS: &[&str] = &[
        "mouse", "gamepad", "headset", "keyboard", "laptop", "battery", "devices",
    ];

    const WEATHER_ICONS: &[&str] = &["sun", "cloud", "cloud_sun", "rain", "storm", "snow"];

    fn render_on_warp<F>(size_px: u32, draw: F) -> Result<Vec<u8>, RenderError>
    where
        F: FnOnce(
            &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
            &SharedGpuDevice,
        ) -> Result<(), RenderError>,
    {
        let gpu = SharedGpuDevice::new_warp()?;
        // SAFETY: 建立離屏 WARP Direct2D 裝置內容、繪製並讀回 BGRA 像素。
        unsafe {
            let ctx = gpu
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| classify_dx_error("CreateDeviceContext(icon test)", &e))?;
            let target_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                ..Default::default()
            };
            let target = ctx
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: size_px,
                        height: size_px,
                    },
                    None,
                    0,
                    &raw const target_props,
                )
                .map_err(|e| classify_dx_error("CreateBitmap(icon test target)", &e))?;
            ctx.SetTarget(&target);
            ctx.SetDpi(96.0, 96.0);
            ctx.BeginDraw();
            ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            let draw_res = draw(&ctx, &gpu);
            let end_res = ctx
                .EndDraw(None, None)
                .map_err(|e| classify_dx_error("EndDraw(icon test)", &e));
            draw_res?;
            end_res?;

            let staging_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let staging = ctx
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: size_px,
                        height: size_px,
                    },
                    None,
                    0,
                    &raw const staging_props,
                )
                .map_err(|e| classify_dx_error("CreateBitmap(icon test staging)", &e))?;
            staging
                .CopyFromBitmap(None, &target, None)
                .map_err(|e| classify_dx_error("CopyFromBitmap(icon test)", &e))?;
            let mapped = staging
                .Map(D2D1_MAP_OPTIONS_READ)
                .map_err(|e| classify_dx_error("Map(icon test)", &e))?;
            let row_bytes = (size_px as usize) * 4;
            let pitch = mapped.pitch as usize;
            let mut out = vec![0_u8; row_bytes * (size_px as usize)];
            let src = std::slice::from_raw_parts(mapped.bits, pitch * (size_px as usize));
            for y in 0..(size_px as usize) {
                let src_row = &src[y * pitch..y * pitch + row_bytes];
                let dst_row = &mut out[y * row_bytes..(y + 1) * row_bytes];
                dst_row.copy_from_slice(src_row);
            }
            staging
                .Unmap()
                .map_err(|e| classify_dx_error("Unmap(icon test)", &e))?;
            Ok(out)
        }
    }

    #[test]
    fn button_style_suffixes() {
        assert_eq!(
            button_style(Some("play:primary")),
            (Some("play"), ButtonStyle::Primary)
        );
        assert_eq!(button_style(Some(":primary")), (None, ButtonStyle::Primary));
        assert_eq!(
            button_style(Some("next:plain")),
            (Some("next"), ButtonStyle::Plain)
        );
        assert_eq!(
            button_style(Some("refresh")),
            (Some("refresh"), ButtonStyle::Standard)
        );
        assert_eq!(button_style(None), (None, ButtonStyle::Standard));
    }

    #[test]
    fn icon_stroke_width_stays_in_quiet_glass_band() {
        assert!((icon_stroke_width(10.0) - 1.5).abs() < 1e-5);
        assert!((icon_stroke_width(14.0) - 1.5).abs() < 1e-5);
        for size in 14_u16..=28_u16 {
            let sw = icon_stroke_width(f32::from(size));
            assert!(
                (1.5..=1.75).contains(&sw),
                "size {size} produced out-of-range stroke width {sw}"
            );
        }
        assert!((icon_stroke_width(28.0) - 1.75).abs() < 1e-5);
        assert!((icon_stroke_width(32.0) - 1.75).abs() < 1e-5);
        let large = icon_stroke_width(48.0);
        assert!(large > 1.75 && large <= 2.6);
    }

    #[test]
    fn silhouette_membership_matches_device_set() {
        for &name in SILHOUETTE_ICONS {
            assert!(is_silhouette_icon(name), "{name} should be silhouette");
            assert!(is_supported_icon(name), "{name} should be supported");
        }
        for non in ["cpu", "drive", "sun", "up", "down", "refresh"] {
            assert!(!is_silhouette_icon(non), "{non} should not be silhouette");
        }
    }

    #[test]
    fn all_supported_icons_render_on_warp() -> Result<(), RenderError> {
        for &name in ALL_SUPPORTED_ICONS {
            assert!(is_supported_icon(name), "missing icon {name}");
        }
        let color = ColorRgba::new(1.0, 1.0, 1.0, 0.92);
        let pixels = render_on_warp(64, |ctx, gpu| {
            let stroke = create_round_stroke_style(gpu);
            let rect = D2D_RECT_F {
                left: 16.0,
                top: 16.0,
                right: 40.0,
                bottom: 40.0,
            };
            for &name in ALL_SUPPORTED_ICONS {
                // SAFETY: 處於 `render_on_warp` 的 `BeginDraw` / `EndDraw` 區間內。
                unsafe {
                    draw_vector_icon_on(
                        ctx,
                        gpu,
                        stroke.as_ref(),
                        name,
                        rect,
                        color,
                        IconSurface::default(),
                    )?;
                }
            }
            // 驗證 `round_stroke = None` 備援路徑同樣安全
            // SAFETY: 同上。
            unsafe {
                draw_vector_icon_on(
                    ctx,
                    gpu,
                    None,
                    "drive",
                    D2D_RECT_F {
                        left: 4.0,
                        top: 4.0,
                        right: 18.0,
                        bottom: 18.0,
                    },
                    color,
                    IconSurface::default(),
                )?;
                draw_vector_icon_on(ctx, gpu, None, "up", rect, color, IconSurface::default())?;
                draw_vector_icon_on(ctx, gpu, None, "down", rect, color, IconSurface::default())?;
            }
            Ok(())
        })?;
        assert!(
            pixels.chunks_exact(4).any(|px| px[3] > 0),
            "WARP icon render should produce visible pixels"
        );
        Ok(())
    }

    #[test]
    fn silhouette_icons_render_solid_with_transparent_cutouts_on_warp() -> Result<(), RenderError> {
        let ring_white = ColorRgba::new(1.0, 1.0, 1.0, 0.90);
        let rect = D2D_RECT_F {
            left: 8.0,
            top: 8.0,
            right: 56.0,
            bottom: 56.0,
        };
        for &name in SILHOUETTE_ICONS {
            let pixels = render_on_warp(64, |ctx, gpu| {
                let stroke = create_round_stroke_style(gpu);
                // SAFETY: 處於 `render_on_warp` 的 `BeginDraw` / `EndDraw` 區間內。
                unsafe {
                    draw_vector_icon_silhouette_on(
                        ctx,
                        gpu,
                        stroke.as_ref(),
                        name,
                        rect,
                        ring_white,
                        IconSurface::default(),
                    )
                }
            })?;
            let opaque_count = pixels.chunks_exact(4).filter(|px| px[3] >= 180).count();
            assert!(
                opaque_count > 60,
                "silhouette icon {name} should render a crisp solid glyph (got {opaque_count} px)"
            );
            // 驗證 `mouse` 滾輪槽中央為真正透明鏤空（alpha == 0）
            if name == "mouse" {
                let cx = 32usize;
                let scroll_y = 25usize; // cy(32) - r(21.12) * 0.31 ≈ 25.4
                let alpha = pixels[(scroll_y * 64 + cx) * 4 + 3];
                assert_eq!(
                    alpha, 0,
                    "mouse silhouette scroll wheel cutout should be transparent"
                );
            }
        }
        // 非剪影圖示安全回退至一般繪製且支援高對比模式
        let _ = render_on_warp(64, |ctx, gpu| {
            let stroke = create_round_stroke_style(gpu);
            let hc = IconSurface {
                high_contrast: true,
                light_surface: false,
            };
            for fallback in ["cpu", "sun", "refresh", "mouse"] {
                // SAFETY: 處於 `render_on_warp` 的 `BeginDraw` / `EndDraw` 區間內。
                unsafe {
                    draw_vector_icon_silhouette_on(
                        ctx,
                        gpu,
                        stroke.as_ref(),
                        fallback,
                        rect,
                        ColorRgba::new(1.0, 1.0, 0.0, 1.0),
                        hc,
                    )?;
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    #[test]
    fn weather_icons_render_across_dark_light_and_high_contrast_surfaces() -> Result<(), RenderError>
    {
        let surfaces = [
            (
                IconSurface {
                    high_contrast: false,
                    light_surface: false,
                },
                ColorRgba::new(1.0, 1.0, 1.0, 0.92),
            ),
            (
                IconSurface {
                    high_contrast: false,
                    light_surface: true,
                },
                ColorRgba::new(0.12, 0.14, 0.18, 0.92),
            ),
            (
                IconSurface {
                    high_contrast: true,
                    light_surface: true,
                },
                ColorRgba::new(0.0, 0.0, 0.0, 1.0),
            ),
        ];
        for (surface, color) in surfaces {
            for &name in WEATHER_ICONS {
                for size in [16.0_f32, 28.0_f32] {
                    let pixels = render_on_warp(48, |ctx, gpu| {
                        let stroke = create_round_stroke_style(gpu);
                        let rect = D2D_RECT_F {
                            left: 8.0,
                            top: 8.0,
                            right: 8.0 + size,
                            bottom: 8.0 + size,
                        };
                        // SAFETY: 處於 `render_on_warp` 的 `BeginDraw` / `EndDraw` 區間內。
                        unsafe {
                            draw_vector_icon_on(
                                ctx,
                                gpu,
                                stroke.as_ref(),
                                name,
                                rect,
                                color,
                                surface,
                            )
                        }
                    })?;
                    assert!(
                        pixels.chunks_exact(4).any(|px| px[3] > 0),
                        "weather icon {name} at {size} DIP ({surface:?}) should render pixels"
                    );
                }
            }
        }
        Ok(())
    }
}
