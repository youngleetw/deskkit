//! Apple SF Symbols 風格圓潤向量圖示繪製引擎（純 Direct2D 圓頭路徑，零點陣失真、零 Emoji 缺字）。
//!
//! 支援小工具透過：
//! - `UiNode::Button { icon: Some("play" | "pause" | "vol_down" | ...), .. }`
//! - `UiNode::Image { asset_id: "icon:<name>", .. }`
//! - 行內標記語法 `"[cpu]"`、`"[mouse] MX Master 3S"`、`"[clock] 台北"`
//!
//! 以極簡視覺圖形取代冗長文字。

#![allow(unsafe_code)]

use deskkit_common::ColorRgba;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
    D2D1_FILL_MODE_ALTERNATE,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL, D2D1_ELLIPSE, D2D1_ROUNDED_RECT,
    D2D1_SWEEP_DIRECTION_CLOCKWISE, ID2D1DeviceContext, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows_numerics::Vector2;

use crate::RenderError;
use crate::device::{SharedGpuDevice, classify_dx_error};

/// 按鈕外觀（由圖示名稱的後綴決定，見 [`button_style`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    /// 一般灰色膠囊
    Standard,
    /// `:primary`：強調色實心膠囊、白色圖示與文字（主要動作）
    Primary,
    /// `:danger`：與 `:primary` 相同但用警示紅（再按一次就刪除）
    Danger,
    /// `:plain`：只有圖示，平時不畫底色（次要的媒體控制等）
    Plain,
    /// `:quiet`：與 `:plain` 相同但更安靜：14 DIP 的淡色圖示，滑鼠移上去才變清楚（更新按鈕）
    Quiet,
    /// `:busy`：進行中，圖示慢慢轉動（減少動態效果時改為變淡）
    Busy,
    /// `:done`：剛完成，短暫顯示勾號後回到 `:quiet`
    Done,
    /// `:hover`：滑鼠停在卡片上時才淡入，後面可再加 `:disabled`（照片上的播放鍵）
    Hover,
    /// `:disabled`：變淡、不回應滑鼠與鍵盤（目前沒有作用對象的動作）；`:plain` 的鍵寫 `:plain:disabled`，不畫底色
    Disabled,
    /// `:cover`：蓋住所在的容器、平時看不見；滑鼠移上去或按下時整塊變淡色（點一列就打開）
    Cover,
}

/// 拆出按鈕圖示名稱與樣式後綴：`"play:primary"` → `(Some("play"), Primary)`；
/// 純文字主要按鈕寫 `":primary"` → `(None, Primary)`。
///
/// 注意：此路徑不驗證名稱——未知的圖示名稱在繪製分派鏈末端無聲跳過，按鈕降級為僅顯示標籤；
/// `Image` 的 `icon:<名稱>` 路徑則會畫出沒有圖形的淡色徽章。行內 `[圖示]` 路徑（[`split_inline_icon`]）
/// 不同：它以 [`is_supported_icon`] 驗證，不支援時退回純文字。
#[must_use]
pub fn button_style(icon: Option<&str>) -> (Option<&str>, ButtonStyle) {
    let Some(name) = icon else {
        return (None, ButtonStyle::Standard);
    };
    let (base, style) = if let Some(base) = name.strip_suffix(":primary") {
        (base, ButtonStyle::Primary)
    } else if let Some(base) = name.strip_suffix(":danger") {
        (base, ButtonStyle::Danger)
    } else if let Some(base) = name.strip_suffix(":plain") {
        (base, ButtonStyle::Plain)
    } else if let Some(base) = name.strip_suffix(":quiet") {
        (base, ButtonStyle::Quiet)
    } else if let Some(base) = name.strip_suffix(":busy") {
        (base, ButtonStyle::Busy)
    } else if let Some(base) = name.strip_suffix(":done") {
        (base, ButtonStyle::Done)
    } else if let Some(base) = name.strip_suffix(":hover") {
        (base, ButtonStyle::Hover)
    } else if let Some(base) = name.strip_suffix(":disabled") {
        (
            base.strip_suffix(":hover")
                .or_else(|| base.strip_suffix(":plain"))
                .unwrap_or(base),
            ButtonStyle::Disabled,
        )
    } else if let Some(base) = name.strip_suffix(":cover") {
        (base, ButtonStyle::Cover)
    } else {
        (name, ButtonStyle::Standard)
    };
    ((!base.is_empty()).then_some(base), style)
}

/// 卡片裡的一格底板，見 [`panel`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Panel<'a> {
    /// 可以點
    pub clickable: bool,
    /// 點亮的底板與它的色調；平時的底板為 `None`
    pub lit: Option<&'a str>,
}

/// 卡片裡的一格底板：與 `:cover` 一樣蓋住所在的容器，但平時就畫出圓角底色。要放在容器的
/// **第一個**子節點，內容與裡面的按鈕畫在它上面、也先收到點擊。
///
/// `panel:cover` 是安靜的底板，`panel_off:cover` 不能點；`panel_on.<色調>:cover` 與
/// `panel_hold.<色調>:cover`（不能點）是點亮的底板：淺色底，上面的內容一律改用深色字。
#[must_use]
pub(crate) fn panel(icon: Option<&str>) -> Option<Panel<'_>> {
    let name = icon?.strip_suffix(":cover")?;
    let (kind, tone) = name.split_once('.').unwrap_or((name, ""));
    let (clickable, lit) = match kind {
        "panel" => (true, None),
        "panel_off" => (false, None),
        "panel_on" => (true, Some(tone)),
        "panel_hold" => (false, Some(tone)),
        _ => return None,
    };
    Some(Panel { clickable, lit })
}

/// 按鈕是否只在滑鼠停在卡片上時出現（`:hover` 或 `:hover:disabled`）。
#[must_use]
pub fn is_hover_only(icon: Option<&str>) -> bool {
    icon.is_some_and(|name| {
        name.strip_suffix(":disabled")
            .unwrap_or(name)
            .ends_with(":hover")
    })
}

/// 停用的 `:plain` 鍵（`:plain:disabled`）：只把圖示變淡，不畫底色。
#[must_use]
pub(crate) fn is_plain_disabled(icon: Option<&str>) -> bool {
    icon.is_some_and(|name| name.ends_with(":plain:disabled"))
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
            | "progress"
            | "stopwatch"
            | "processes"
            | "disk_io"
    ) || crate::icons_actions::is_action_icon(name)
        || crate::icons_metrics::is_metric_icon(name)
        || crate::icons_services::is_service_icon(name)
}

/// 圖示繪製所處的表面語境（決定多色天氣圖示在高對比、深色與淺色表面上的對比策略）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IconSurface {
    /// 系統高對比模式：強制停用所有硬編碼彩度，全數以呼叫端系統色單色繪製
    pub high_contrast: bool,
    /// 繪製於淺色卡片表面（如淺色主題卡片）：雲朵與天氣飾色自動調整為高對比淺色系
    pub light_surface: bool,
}

impl IconSurface {
    /// 由單色圖示在這個表面上的顏色推得明暗：深色圖示代表淺色表面（含選取列的強調色底槽）。
    #[must_use]
    pub fn behind(glyph: ColorRgba, high_contrast: bool) -> Self {
        let luma = glyph.r * 0.299 + glyph.g * 0.587 + glyph.b * 0.114;
        Self {
            high_contrast,
            light_surface: !high_contrast && luma < 0.45,
        }
    }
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
    // 小徽章尺寸（<= 16 DIP）採光學加粗筆畫並減少柔霧底色，確保白底線條銳利俐落
    let sw = if s <= 16.0 {
        (s * 0.128).clamp(1.45, 2.5)
    } else {
        (s * 0.115).clamp(1.35, 2.5)
    };
    let soft_alpha = if surface.high_contrast {
        0.0
    } else if s <= 16.0 {
        0.14
    } else {
        0.24
    };

    // SAFETY: 呼叫端確保位於有效 Direct2D 繪製階段。
    unsafe {
        let brush = make_brush(ctx, color)?;
        let soft_brush = make_brush(
            ctx,
            ColorRgba::new(color.r, color.g, color.b, color.a * soft_alpha),
        )?;
        let pen = crate::icons_actions::IconPen {
            ctx,
            gpu,
            stroke: round_stroke,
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
        if crate::icons_metrics::draw_metric_icon(&pen, name)? {
            return Ok(());
        }
        if crate::icons_services::draw_service_icon(&pen, name, color, surface)? {
            return Ok(());
        }

        match name {
            "gpu" => {
                // Apple SF Symbols 風格獨立顯示卡：左側 L 型 PCIe 檔板 + 圓角外殼 + 三葉渦輪風扇 + 底部金手指
                // 左側 L 型 I/O 檔板（一眼與卡帶/螢幕區別）
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.90,
                        Y: cy - r * 0.68,
                    },
                    Vector2 {
                        X: cx - r * 0.90,
                        Y: cy + r * 0.70,
                    },
                    &brush,
                    sw * 1.05,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.90,
                        Y: cy - r * 0.68,
                    },
                    Vector2 {
                        X: cx - r * 0.66,
                        Y: cy - r * 0.68,
                    },
                    &brush,
                    sw * 1.0,
                    round_stroke,
                );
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
                ctx.FillRoundedRectangle(&raw const card, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const card, &brush, sw * 0.95, round_stroke);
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
                ctx.DrawEllipse(&raw const fan, &brush, sw * 0.85, round_stroke);
                // 三道均分渦輪扇葉 + 軸心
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
                        sw * 0.72,
                        round_stroke,
                    );
                }
                let hub = D2D1_ELLIPSE {
                    point: fan_c,
                    radiusX: r * 0.09,
                    radiusY: r * 0.09,
                };
                ctx.FillEllipse(&raw const hub, &brush);
                // 右側散熱出風短鰭片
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
                        sw * 0.75,
                        round_stroke,
                    );
                }
                // 底部 PCIe 金手指匯流排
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
                    sw * 1.0,
                    round_stroke,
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
                ctx.FillRoundedRectangle(&raw const body, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, round_stroke);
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
                            Y: cy - r * 0.96,
                        },
                        Vector2 {
                            X: cx + offset,
                            Y: cy - r * 0.66,
                        },
                        &brush,
                        sw * 0.85,
                        round_stroke,
                    );
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + offset,
                            Y: cy + r * 0.66,
                        },
                        Vector2 {
                            X: cx + offset,
                            Y: cy + r * 0.96,
                        },
                        &brush,
                        sw * 0.85,
                        round_stroke,
                    );
                    ctx.DrawLine(
                        Vector2 {
                            X: cx - r * 0.96,
                            Y: cy + offset,
                        },
                        Vector2 {
                            X: cx - r * 0.66,
                            Y: cy + offset,
                        },
                        &brush,
                        sw * 0.85,
                        round_stroke,
                    );
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + r * 0.66,
                            Y: cy + offset,
                        },
                        Vector2 {
                            X: cx + r * 0.96,
                            Y: cy + offset,
                        },
                        &brush,
                        sw * 0.85,
                        round_stroke,
                    );
                }
            }
            "ram" => {
                // Apple SF Symbols memorychip / DIMM 條狀記憶體：扁平 PCB + 三顆直立顆粒 + 帶防呆缺口的底部金手指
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
                ctx.FillRoundedRectangle(&raw const bar, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const bar, &brush, sw * 0.95, round_stroke);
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
                // 底部帶中央防呆缺口的雙段金手指（清楚傳達 DIMM 結構，完全不像外星人臉）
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
                    sw * 1.05,
                    round_stroke,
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
                    sw * 1.05,
                    round_stroke,
                );
            }
            "wifi" => {
                // 三層圓潤 Wi-Fi 弧線 + 底部圓點
                let dot = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx,
                        Y: cy + r * 0.62,
                    },
                    radiusX: sw * 0.75,
                    radiusY: sw * 0.75,
                };
                ctx.FillEllipse(&raw const dot, &brush);
                for rad in [r * 0.52, r * 0.92, r * 1.32] {
                    draw_wifi_arc(ctx, gpu, round_stroke, cx, cy + r * 0.62, rad, sw, &brush)?;
                }
            }
            "ethernet" => {
                // 簡約圓潤網路連線節點
                let globe = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.84,
                    radiusY: r * 0.84,
                };
                ctx.FillEllipse(&raw const globe, &soft_brush);
                ctx.DrawEllipse(&raw const globe, &brush, sw, round_stroke);
                let inner = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.40,
                    radiusY: r * 0.84,
                };
                ctx.DrawEllipse(&raw const inner, &brush, sw * 0.8, round_stroke);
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
                    sw * 0.8,
                    round_stroke,
                );
            }
            "down" => {
                ctx.DrawLine(
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.75,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy + r * 0.72,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.48,
                        Y: cy + r * 0.22,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy + r * 0.74,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx + r * 0.48,
                        Y: cy + r * 0.22,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy + r * 0.74,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
            }
            "up" => {
                ctx.DrawLine(
                    Vector2 {
                        X: cx,
                        Y: cy + r * 0.75,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.72,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.48,
                        Y: cy - r * 0.22,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.74,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx + r * 0.48,
                        Y: cy - r * 0.22,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.74,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
            }
            "drive" => {
                // Apple 風格圓潤 SSD 外接碟圖示
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.90,
                        top: cy - r * 0.56,
                        right: cx + r * 0.90,
                        bottom: cy + r * 0.56,
                    },
                    radiusX: r * 0.34,
                    radiusY: r * 0.34,
                };
                ctx.FillRoundedRectangle(&raw const body, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, round_stroke);
                let led = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx + r * 0.46,
                        Y: cy,
                    },
                    radiusX: sw * 0.72,
                    radiusY: sw * 0.72,
                };
                ctx.FillEllipse(&raw const led, &brush);
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.50,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx + r * 0.08,
                        Y: cy,
                    },
                    &brush,
                    sw * 0.9,
                    round_stroke,
                );
            }
            "battery" => {
                // Apple 圓角電池本體 + 右側電極凸起
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.92,
                        top: cy - r * 0.52,
                        right: cx + r * 0.72,
                        bottom: cy + r * 0.52,
                    },
                    radiusX: r * 0.28,
                    radiusY: r * 0.28,
                };
                ctx.FillRoundedRectangle(&raw const body, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, round_stroke);
                let fill = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.66,
                        top: cy - r * 0.26,
                        right: cx + r * 0.34,
                        bottom: cy + r * 0.26,
                    },
                    radiusX: r * 0.14,
                    radiusY: r * 0.14,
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
                    sw * 1.1,
                    round_stroke,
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
                // Apple 無線滑鼠圓潤橢圓 + 滾輪點
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.58,
                        top: cy - r * 0.88,
                        right: cx + r * 0.58,
                        bottom: cy + r * 0.88,
                    },
                    radiusX: r * 0.56,
                    radiusY: r * 0.56,
                };
                ctx.FillRoundedRectangle(&raw const body, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, round_stroke);
                ctx.DrawLine(
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.46,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.14,
                    },
                    &brush,
                    sw * 1.05,
                    round_stroke,
                );
            }
            "keyboard" => {
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.95,
                        top: cy - r * 0.54,
                        right: cx + r * 0.95,
                        bottom: cy + r * 0.54,
                    },
                    radiusX: r * 0.24,
                    radiusY: r * 0.24,
                };
                ctx.FillRoundedRectangle(&raw const body, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, round_stroke);
                for kx in [-r * 0.46, 0.0, r * 0.46] {
                    let dot = D2D1_ELLIPSE {
                        point: Vector2 {
                            X: cx + kx,
                            Y: cy - r * 0.12,
                        },
                        radiusX: sw * 0.55,
                        radiusY: sw * 0.55,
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
                    sw * 0.9,
                    round_stroke,
                );
            }
            "headset" => {
                // Apple AirPods Max / 頭戴耳機圓潤弧線 + 雙耳罩
                draw_semicircle(
                    ctx,
                    gpu,
                    round_stroke,
                    cx,
                    cy + r * 0.08,
                    r * 0.72,
                    sw,
                    &brush,
                )?;
                for sx in [-r * 0.72, r * 0.72] {
                    let cup = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cx + sx - r * 0.22,
                            top: cy + r * 0.02,
                            right: cx + sx + r * 0.22,
                            bottom: cy + r * 0.74,
                        },
                        radiusX: r * 0.20,
                        radiusY: r * 0.20,
                    };
                    ctx.FillRoundedRectangle(&raw const cup, &brush);
                }
            }
            "gamepad" => {
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.94,
                        top: cy - r * 0.54,
                        right: cx + r * 0.94,
                        bottom: cy + r * 0.54,
                    },
                    radiusX: r * 0.48,
                    radiusY: r * 0.48,
                };
                ctx.FillRoundedRectangle(&raw const body, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, round_stroke);
                // 左十字與右按鍵圓點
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
                    sw * 0.85,
                    round_stroke,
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
                    sw * 0.85,
                    round_stroke,
                );
                for (dx, dy) in [(r * 0.30, -r * 0.10), (r * 0.50, r * 0.10)] {
                    let dot = D2D1_ELLIPSE {
                        point: Vector2 {
                            X: cx + dx,
                            Y: cy + dy,
                        },
                        radiusX: sw * 0.6,
                        radiusY: sw * 0.6,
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
                ctx.FillEllipse(&raw const face, &soft_brush);
                ctx.DrawEllipse(&raw const face, &brush, sw, round_stroke);
                ctx.DrawLine(
                    Vector2 { X: cx, Y: cy },
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.48,
                    },
                    &brush,
                    sw * 0.95,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 { X: cx, Y: cy },
                    Vector2 {
                        X: cx + r * 0.36,
                        Y: cy + r * 0.22,
                    },
                    &brush,
                    sw * 0.95,
                    round_stroke,
                );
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
                        // 外側飽滿圓弧（經左下方至底部尖角）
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
                        // 內側凹月弧（自底部尖角回頂端尖角）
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
                // Apple SF Symbols flame.fill：不對稱 S 曲線躍動火舌 + 真正鏤空內焰（深淺與高對比皆極清晰）
                if let Ok(path) = gpu.d2d_factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
                        // 外焰輪廓：微向右揚的主火舌 + 左肩小側焰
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

                        // 內焰鏤空（偏移中下的小火舌，避免高對比下像雞蛋或水滴）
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
                ctx.FillRoundedRectangle(&raw const cup, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const cup, &brush, sw, round_stroke);
                let handle = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx + r * 0.54,
                        Y: cy + r * 0.16,
                    },
                    radiusX: r * 0.28,
                    radiusY: r * 0.28,
                };
                ctx.DrawEllipse(&raw const handle, &brush, sw * 0.9, round_stroke);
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
                        round_stroke,
                        cx + r * 0.26,
                        cy,
                        r * 0.40,
                        sw,
                        &brush,
                    )?;
                    draw_sound_wave(
                        ctx,
                        gpu,
                        round_stroke,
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
                        round_stroke,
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
                        round_stroke,
                    );
                }
            }
            "vol_down" => {
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.56,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx + r * 0.56,
                        Y: cy,
                    },
                    &brush,
                    sw * 1.15,
                    round_stroke,
                );
            }
            "vol_up" => {
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.56,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx + r * 0.56,
                        Y: cy,
                    },
                    &brush,
                    sw * 1.15,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.56,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy + r * 0.56,
                    },
                    &brush,
                    sw * 1.15,
                    round_stroke,
                );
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
                ctx.FillRoundedRectangle(&raw const box_rr, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const box_rr, &brush, sw, round_stroke);
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.36,
                        Y: cy + r * 0.02,
                    },
                    Vector2 {
                        X: cx - r * 0.08,
                        Y: cy + r * 0.30,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.08,
                        Y: cy + r * 0.30,
                    },
                    Vector2 {
                        X: cx + r * 0.40,
                        Y: cy - r * 0.28,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
            }
            "check" => {
                let el = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.82,
                    radiusY: r * 0.82,
                };
                ctx.FillEllipse(&raw const el, &brush);
                let white = make_brush(ctx, ColorRgba::new(1.0, 1.0, 1.0, 0.96))?;
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.34,
                        Y: cy + r * 0.02,
                    },
                    Vector2 {
                        X: cx - r * 0.08,
                        Y: cy + r * 0.28,
                    },
                    &white,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.08,
                        Y: cy + r * 0.28,
                    },
                    Vector2 {
                        X: cx + r * 0.36,
                        Y: cy - r * 0.26,
                    },
                    &white,
                    sw,
                    round_stroke,
                );
            }
            "circle" => {
                let el = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.78,
                    radiusY: r * 0.78,
                };
                ctx.DrawEllipse(&raw const el, &brush, sw, round_stroke);
            }
            "calendar" => {
                // macOS 行事曆向量圖示（頂部色條＋圓角外框＋日期格點）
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
                ctx.FillRoundedRectangle(&raw const body, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, round_stroke);
                // 頂部裝訂環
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
                        sw * 1.05,
                        round_stroke,
                    );
                }
                // 頂部橫分隔線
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
                    sw * 0.85,
                    round_stroke,
                );
                // 日期亮點
                let dot = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx,
                        Y: cy + r * 0.30,
                    },
                    radiusX: r * 0.20,
                    radiusY: r * 0.20,
                };
                ctx.FillEllipse(&raw const dot, &brush);
            }
            "spark" => {
                // Apple Intelligence / AI 訂閱風格四角星芒（平滑內凹貝茲星）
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
                // Apple SF Symbols laptopcomputer.and.iphone：統一空心線條筆重、清楚間距、手機附底部橫條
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
                ctx.FillRoundedRectangle(&raw const laptop_screen, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const laptop_screen, &brush, sw * 0.92, round_stroke);
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.98,
                        Y: cy + r * 0.48,
                    },
                    Vector2 {
                        X: cx + r * 0.18,
                        Y: cy + r * 0.48,
                    },
                    &brush,
                    sw * 1.05,
                    round_stroke,
                );
                // 右側空心圓角手機（與筆電同筆畫粗細，附底部 Home Indicator）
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
                ctx.FillRoundedRectangle(&raw const phone, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const phone, &brush, sw * 0.92, round_stroke);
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
                    sw * 0.75,
                    round_stroke,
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
                ctx.FillRoundedRectangle(&raw const screen, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const screen, &brush, sw, round_stroke);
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
                    sw * 1.25,
                    round_stroke,
                );
            }
            "wind" => {
                // 兩道流暢微風線條
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.82,
                        Y: cy - r * 0.24,
                    },
                    Vector2 {
                        X: cx + r * 0.58,
                        Y: cy - r * 0.24,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.62,
                        Y: cy + r * 0.24,
                    },
                    Vector2 {
                        X: cx + r * 0.82,
                        Y: cy + r * 0.24,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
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
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.18,
                        Y: cy + r * 0.44,
                    },
                    Vector2 {
                        X: cx - r * 0.18,
                        Y: cy - r * 0.52,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx + r * 0.58,
                        Y: cy + r * 0.30,
                    },
                    Vector2 {
                        X: cx + r * 0.58,
                        Y: cy - r * 0.66,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.18,
                        Y: cy - r * 0.52,
                    },
                    Vector2 {
                        X: cx + r * 0.58,
                        Y: cy - r * 0.66,
                    },
                    &brush,
                    sw * 1.25,
                    round_stroke,
                );
            }
            "prev" => {
                // Apple Music 上一首（左圓頭豎條 + 圓角左向實心三角）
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
                // Apple Music 下一首（圓角右向實心三角 + 右圓頭豎條）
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
                let pts = [
                    Vector2 {
                        X: cx - r * 0.80,
                        Y: cy + r * 0.44,
                    },
                    Vector2 {
                        X: cx - r * 0.24,
                        Y: cy - r * 0.08,
                    },
                    Vector2 {
                        X: cx + r * 0.12,
                        Y: cy + r * 0.20,
                    },
                    Vector2 {
                        X: cx + r * 0.74,
                        Y: cy - r * 0.46,
                    },
                ];
                for pair in pts.windows(2) {
                    ctx.DrawLine(pair[0], pair[1], &brush, sw * 1.15, round_stroke);
                }
                let tip = D2D1_ELLIPSE {
                    point: pts[3],
                    radiusX: sw * 0.82,
                    radiusY: sw * 0.82,
                };
                ctx.FillEllipse(&raw const tip, &brush);
            }
            "hourglass" => {
                // Apple SF Symbols hourglass：上下橫蓋 + 對稱沙漏線條 + 底部實心沙丘
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.58,
                        Y: cy - r * 0.82,
                    },
                    Vector2 {
                        X: cx + r * 0.58,
                        Y: cy - r * 0.82,
                    },
                    &brush,
                    sw * 1.05,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.58,
                        Y: cy + r * 0.82,
                    },
                    Vector2 {
                        X: cx + r * 0.58,
                        Y: cy + r * 0.82,
                    },
                    &brush,
                    sw * 1.05,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.48,
                        Y: cy - r * 0.78,
                    },
                    Vector2 {
                        X: cx + r * 0.48,
                        Y: cy + r * 0.78,
                    },
                    &brush,
                    sw * 0.95,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx + r * 0.48,
                        Y: cy - r * 0.78,
                    },
                    Vector2 {
                        X: cx - r * 0.48,
                        Y: cy + r * 0.78,
                    },
                    &brush,
                    sw * 0.95,
                    round_stroke,
                );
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
            "progress" => {
                // 進度圓環：淡色底軌與七成的粗弧線
                const RADIUS: f32 = 0.77;
                let width = r * 0.32;
                let track = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * RADIUS,
                    radiusY: r * RADIUS,
                };
                ctx.DrawEllipse(&raw const track, &soft_brush, width, round_stroke);
                let ring = crate::icons_actions::IconPen { sw: width, ..pen };
                ring.arc(RADIUS, -90.0, 162.0)?;
            }
            "stopwatch" => {
                // Apple SF Symbols stopwatch（與時鐘清楚區別）：頂部按鈕 + 側按鈕 + 錶面指針
                let face = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx,
                        Y: cy + r * 0.10,
                    },
                    radiusX: r * 0.70,
                    radiusY: r * 0.70,
                };
                ctx.FillEllipse(&raw const face, &soft_brush);
                ctx.DrawEllipse(&raw const face, &brush, sw, round_stroke);
                // 頂部碼錶按鈕
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.26,
                        Y: cy - r * 0.86,
                    },
                    Vector2 {
                        X: cx + r * 0.26,
                        Y: cy - r * 0.86,
                    },
                    &brush,
                    sw * 1.05,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.84,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.62,
                    },
                    &brush,
                    sw * 0.9,
                    round_stroke,
                );
                // 錶面斜指針
                ctx.DrawLine(
                    Vector2 {
                        X: cx,
                        Y: cy + r * 0.10,
                    },
                    Vector2 {
                        X: cx + r * 0.34,
                        Y: cy - r * 0.22,
                    },
                    &brush,
                    sw * 1.0,
                    round_stroke,
                );
            }
            "processes" => {
                // Apple 排行橫條圖（處理序排行專用：三道由長到短圓角橫條）
                for (ry, right_factor) in [(-0.48_f32, 0.84_f32), (0.0, 0.34), (0.48, -0.06)] {
                    let bar = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cx - r * 0.84,
                            top: cy + r * ry - sw * 0.62,
                            right: cx + r * right_factor,
                            bottom: cy + r * ry + sw * 0.62,
                        },
                        radiusX: sw * 0.62,
                        radiusY: sw * 0.62,
                    };
                    ctx.FillRoundedRectangle(&raw const bar, &brush);
                }
            }
            "disk_io" => {
                // 磁碟讀寫活動圖示：上方俐落 SSD 機身 + 下方完整對稱 ↓ / ↑ 雙翼箭頭（一眼識別 I/O）
                let bar = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.86,
                        top: cy - r * 0.78,
                        right: cx + r * 0.86,
                        bottom: cy - r * 0.08,
                    },
                    radiusX: r * 0.24,
                    radiusY: r * 0.24,
                };
                ctx.FillRoundedRectangle(&raw const bar, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const bar, &brush, sw * 0.95, round_stroke);
                let led = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx + r * 0.46,
                        Y: cy - r * 0.43,
                    },
                    radiusX: sw * 0.58,
                    radiusY: sw * 0.58,
                };
                ctx.FillEllipse(&raw const led, &brush);
                // 左側 ↓ 讀取箭頭（完整對稱雙翼）
                let lx = cx - r * 0.36;
                ctx.DrawLine(
                    Vector2 {
                        X: lx,
                        Y: cy + r * 0.22,
                    },
                    Vector2 {
                        X: lx,
                        Y: cy + r * 0.82,
                    },
                    &brush,
                    sw * 0.92,
                    round_stroke,
                );
                for side in [-1.0_f32, 1.0] {
                    ctx.DrawLine(
                        Vector2 {
                            X: lx + side * r * 0.24,
                            Y: cy + r * 0.56,
                        },
                        Vector2 {
                            X: lx,
                            Y: cy + r * 0.84,
                        },
                        &brush,
                        sw * 0.88,
                        round_stroke,
                    );
                }
                // 右側 ↑ 寫入箭頭（完整對稱雙翼）
                let rx = cx + r * 0.36;
                ctx.DrawLine(
                    Vector2 {
                        X: rx,
                        Y: cy + r * 0.22,
                    },
                    Vector2 {
                        X: rx,
                        Y: cy + r * 0.82,
                    },
                    &brush,
                    sw * 0.92,
                    round_stroke,
                );
                for side in [-1.0_f32, 1.0] {
                    ctx.DrawLine(
                        Vector2 {
                            X: rx + side * r * 0.24,
                            Y: cy + r * 0.48,
                        },
                        Vector2 {
                            X: rx,
                            Y: cy + r * 0.20,
                        },
                        &brush,
                        sw * 0.88,
                        round_stroke,
                    );
                }
            }
            _ => {}
        }
        Ok(())
    }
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
        ctx.DrawGeometry(&path, brush, sw * 0.9, round_stroke);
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

pub(crate) unsafe fn draw_filled_polygon(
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

pub(crate) unsafe fn make_brush(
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
    use deskkit_common::UiNode;

    use super::{ButtonStyle, button_style, icon_stroke_width, is_supported_icon};

    #[test]
    fn panels_are_quiet_or_lit() {
        let read = |icon| super::panel(Some(icon)).map(|p| (p.clickable, p.lit));
        assert_eq!(read("panel:cover"), Some((true, None)));
        assert_eq!(read("panel_off:cover"), Some((false, None)));
        assert_eq!(read("panel_on.water:cover"), Some((true, Some("water"))));
        assert_eq!(read("panel_hold.coral:cover"), Some((false, Some("coral"))));
        for other in ["panel", ":cover", "play:cover", "panel:plain"] {
            assert_eq!(read(other), None, "{other}");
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
            button_style(Some("refresh:plain:disabled")),
            (Some("refresh"), ButtonStyle::Disabled)
        );
        assert_eq!(
            button_style(Some("vol_up:disabled")),
            (Some("vol_up"), ButtonStyle::Disabled)
        );
        assert_eq!(
            button_style(Some("next:hover:disabled")),
            (Some("next"), ButtonStyle::Disabled)
        );
        assert_eq!(
            button_style(Some("next:hover")),
            (Some("next"), ButtonStyle::Hover)
        );
        assert!(super::is_hover_only(Some("next:hover:disabled")));
        assert!(!super::is_hover_only(Some("next:disabled")));
        assert_eq!(
            button_style(Some("next:plain")),
            (Some("next"), ButtonStyle::Plain)
        );
        assert_eq!(
            button_style(Some("trash:danger")),
            (Some("trash"), ButtonStyle::Danger)
        );
        for (icon, style) in [
            ("refresh:quiet", ButtonStyle::Quiet),
            ("refresh:busy", ButtonStyle::Busy),
            ("refresh:done", ButtonStyle::Done),
        ] {
            assert_eq!(button_style(Some(icon)), (Some("refresh"), style));
        }
        assert_eq!(
            button_style(Some("refresh")),
            (Some("refresh"), ButtonStyle::Standard)
        );
        assert_eq!(button_style(Some(":cover")), (None, ButtonStyle::Cover));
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
    fn metric_and_reset_icons_draw_their_own_shape() {
        let gpu = crate::SharedGpuDevice::new_warp().expect("WARP");
        let mut renderer = crate::OffscreenRenderer::new(&gpu);
        let mut draw = |name: &str| {
            let ui = UiNode::VStack {
                gap: 0.0,
                padding: 16.0,
                children: vec![UiNode::Image {
                    asset_id: format!("icon:{name}:primary:plain@24"),
                    corner_radius: 0.0,
                }],
            };
            let theme = deskkit_common::ThemeMode::Dark;
            let packet = crate::RenderPacket::from_tree(56.0, 56.0, 1.0, theme, (0, 0), &ui);
            let frame = renderer
                .render_to_frame(&gpu, &packet, None)
                .expect("render");
            (16..40)
                .flat_map(|y| (16..40).map(move |x| (x, y)))
                .map(|(x, y)| frame.pixel_bgra(x, y).expect("pixel"))
                .collect::<Vec<_>>()
        };
        let names = ["", "refresh", "reset", "barometer", "hdr", "monitor"];
        let drawn = names.map(&mut draw);
        for (at, name) in names.iter().enumerate().skip(1) {
            assert!(is_supported_icon(name), "{name}");
            assert!(!drawn[..at].contains(&drawn[at]), "{name}");
        }
    }
}
