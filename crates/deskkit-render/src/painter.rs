//! 每視窗 DirectComposition + Direct2D 繪製目標（圓角卡片、`tnum` 文字、`RingGauge`、`Sparkline`）。

#![allow(unsafe_code)]

use std::f32::consts::PI;

use deskkit_common::ColorRgba;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_OPEN,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_ROUND,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_SWEEP_DIRECTION_CLOCKWISE, ID2D1DeviceContext, ID2D1Factory,
};
use windows::Win32::Graphics::DirectComposition::{IDCompositionTarget, IDCompositionVisual};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_RANGE,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGISurface, IDXGISwapChain1,
};
use windows::core::w;
use windows_numerics::Vector2;

use crate::device::SharedGpuDevice;
use crate::layout::{DrawPrimitive, PrimitiveKind, compute_layout};
use crate::theme::ThemePalette;
use crate::{RenderError, RenderPacket};

/// 單一小工具視窗之 DirectComposition + Direct2D 渲染表面。
pub struct WidgetSurface {
    d2d_context: ID2D1DeviceContext,
    swap_chain: IDXGISwapChain1,
    _dcomp_target: IDCompositionTarget,
    _dcomp_visual: IDCompositionVisual,
    width_px: u32,
    height_px: u32,
}

impl WidgetSurface {
    /// 為指定 `HWND` 建立 DirectComposition 合成表面與翻轉鏈（SwapChain）。
    ///
    /// # Errors
    /// 建立 SwapChain、Direct2D Context 或 DirectComposition Visual 失敗時回傳 [`RenderError::DeviceInit`]。
    pub fn attach(
        gpu: &SharedGpuDevice,
        hwnd: HWND,
        width_px: u32,
        height_px: u32,
    ) -> Result<Self, RenderError> {
        let w = width_px.max(1);
        let h = height_px.max(1);

        // SAFETY: 所有 COM 介面透過共享 `SharedGpuDevice` 建立且生命週期綁定於 `WidgetSurface`。
        unsafe {
            let d2d_context = gpu
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| RenderError::DeviceInit(format!("CreateDeviceContext: {e}")))?;

            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };

            let swap_chain = gpu
                .dxgi_factory
                .CreateSwapChainForComposition(&gpu.dxgi_device, &raw const desc, None)
                .map_err(|e| {
                    RenderError::DeviceInit(format!("CreateSwapChainForComposition: {e}"))
                })?;

            let dcomp_target = gpu
                .dcomp_device
                .CreateTargetForHwnd(hwnd, true)
                .map_err(|e| RenderError::DeviceInit(format!("CreateTargetForHwnd: {e}")))?;
            let dcomp_visual = gpu
                .dcomp_device
                .CreateVisual()
                .map_err(|e| RenderError::DeviceInit(format!("CreateVisual: {e}")))?;
            dcomp_visual
                .SetContent(&swap_chain)
                .map_err(|e| RenderError::DeviceInit(format!("SetContent: {e}")))?;
            dcomp_target
                .SetRoot(&dcomp_visual)
                .map_err(|e| RenderError::DeviceInit(format!("SetRoot: {e}")))?;
            gpu.dcomp_device
                .Commit()
                .map_err(|e| RenderError::DeviceInit(format!("DComp Commit: {e}")))?;

            let surface = Self {
                d2d_context,
                swap_chain,
                _dcomp_target: dcomp_target,
                _dcomp_visual: dcomp_visual,
                width_px: w,
                height_px: h,
            };
            surface.bind_backbuffer(96.0)?;
            Ok(surface)
        }
    }

    fn bind_backbuffer(&self, dpi: f32) -> Result<(), RenderError> {
        // SAFETY: `GetBuffer::<IDXGISurface>(0)` 回傳有效後端緩衝表面並綁定為 Direct2D 目標。
        unsafe {
            let dxgi_surface: IDXGISurface = self
                .swap_chain
                .GetBuffer(0)
                .map_err(|e| RenderError::DeviceInit(format!("SwapChain GetBuffer: {e}")))?;

            let bitmap_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: windows::Win32::Graphics::Direct2D::Common::D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };

            let bitmap = self
                .d2d_context
                .CreateBitmapFromDxgiSurface(&dxgi_surface, Some(&raw const bitmap_props))
                .map_err(|e| {
                    RenderError::DeviceInit(format!("CreateBitmapFromDxgiSurface: {e}"))
                })?;

            self.d2d_context.SetTarget(&bitmap);
            self.d2d_context.SetDpi(dpi, dpi);
            Ok(())
        }
    }

    /// 繪製完整 [`RenderPacket`] 至後端緩衝並提交呈現（VSync 同步）。
    ///
    /// # Errors
    /// 排版或 GPU 繪製/呈現失敗時回傳 [`RenderError`]。
    pub fn render_frame(
        &self,
        gpu: &SharedGpuDevice,
        packet: &RenderPacket,
    ) -> Result<(), RenderError> {
        let primitives = compute_layout(&packet.root, packet.width_dip, packet.height_dip)?;
        let palette = ThemePalette::for_mode(packet.theme);
        let dpi = (packet.dpi_scale.max(0.5)) * 96.0;

        // SAFETY: `BeginDraw` / `EndDraw` 成對呼叫，所有幾何與筆刷皆於有效 `d2d_context` 內建立並使用。
        unsafe {
            self.d2d_context.SetDpi(dpi, dpi);
            self.d2d_context.BeginDraw();
            self.d2d_context.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let bg_brush = self
                .d2d_context
                .CreateSolidColorBrush(&to_d2d_color(palette.surface_bg), None)
                .map_err(|e| RenderError::DeviceInit(format!("CreateSolidColorBrush bg: {e}")))?;
            let border_brush = self
                .d2d_context
                .CreateSolidColorBrush(&to_d2d_color(palette.surface_border), None)
                .map_err(|e| {
                    RenderError::DeviceInit(format!("CreateSolidColorBrush border: {e}"))
                })?;

            let card = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 1.0,
                    top: 1.0,
                    right: packet.width_dip - 1.0,
                    bottom: packet.height_dip - 1.0,
                },
                radiusX: 20.0,
                radiusY: 20.0,
            };
            self.d2d_context
                .FillRoundedRectangle(&raw const card, &bg_brush);
            self.d2d_context
                .DrawRoundedRectangle(&raw const card, &border_brush, 1.0, None);

            for primitive in &primitives {
                self.draw_primitive(gpu, primitive, palette)?;
            }

            self.d2d_context
                .EndDraw(None, None)
                .map_err(|e| RenderError::DeviceInit(format!("D2D EndDraw: {e}")))?;

            self.swap_chain
                .Present(1, windows::Win32::Graphics::Dxgi::DXGI_PRESENT(0))
                .ok()
                .map_err(|e| RenderError::DeviceInit(format!("SwapChain Present: {e}")))?;
            Ok(())
        }
    }

    #[allow(clippy::too_many_lines)]
    unsafe fn draw_primitive(
        &self,
        gpu: &SharedGpuDevice,
        primitive: &DrawPrimitive,
        palette: ThemePalette,
    ) -> Result<(), RenderError> {
        // SAFETY: 由 `render_frame` 於 `BeginDraw` 與 `EndDraw` 區間內呼叫。
        unsafe {
            match &primitive.kind {
                PrimitiveKind::Text {
                    content,
                    size,
                    tabular_nums,
                } => {
                    self.draw_text(
                        gpu,
                        content,
                        *size,
                        *tabular_nums,
                        D2D_RECT_F {
                            left: primitive.x,
                            top: primitive.y,
                            right: primitive.x + primitive.width,
                            bottom: primitive.y + primitive.height,
                        },
                        palette.text_primary,
                        false,
                    )?;
                }
                PrimitiveKind::RingGauge {
                    label,
                    ratio,
                    value_text,
                } => {
                    let diameter = primitive.width.min(primitive.height) - 18.0;
                    let radius = (diameter * 0.5).max(16.0);
                    let cx = primitive.x + primitive.width * 0.5;
                    let cy = primitive.y + primitive.height * 0.46;

                    let track_brush = self
                        .d2d_context
                        .CreateSolidColorBrush(&to_d2d_color(palette.gauge_track), None)
                        .map_err(|e| RenderError::DeviceInit(format!("track brush: {e}")))?;
                    let accent_brush = self
                        .d2d_context
                        .CreateSolidColorBrush(&to_d2d_color(palette.accent), None)
                        .map_err(|e| RenderError::DeviceInit(format!("accent brush: {e}")))?;

                    let ellipse = D2D1_ELLIPSE {
                        point: Vector2 { X: cx, Y: cy },
                        radiusX: radius,
                        radiusY: radius,
                    };
                    self.d2d_context
                        .DrawEllipse(&raw const ellipse, &track_brush, 6.0, None);

                    let clamped = ratio.clamp(0.01, 0.999);
                    let start_angle = -PI * 0.5;
                    let sweep = clamped * 2.0 * PI;
                    let end_angle = start_angle + sweep;

                    let start_pt = Vector2 {
                        X: cx + radius * start_angle.cos(),
                        Y: cy + radius * start_angle.sin(),
                    };
                    let end_pt = Vector2 {
                        X: cx + radius * end_angle.cos(),
                        Y: cy + radius * end_angle.sin(),
                    };

                    let path = gpu
                        .d2d_factory
                        .CreatePathGeometry()
                        .map_err(|e| RenderError::DeviceInit(format!("CreatePathGeometry: {e}")))?;
                    let sink = path
                        .Open()
                        .map_err(|e| RenderError::DeviceInit(format!("PathGeometry Open: {e}")))?;
                    sink.BeginFigure(start_pt, D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: end_pt,
                        size: D2D_SIZE_F {
                            width: radius,
                            height: radius,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: if sweep > PI {
                            D2D1_ARC_SIZE_LARGE
                        } else {
                            D2D1_ARC_SIZE_SMALL
                        },
                    });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    sink.Close()
                        .map_err(|e| RenderError::DeviceInit(format!("PathGeometry Close: {e}")))?;

                    let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                        startCap: D2D1_CAP_STYLE_ROUND,
                        endCap: D2D1_CAP_STYLE_ROUND,
                        ..Default::default()
                    };
                    let stroke_style = ID2D1Factory::CreateStrokeStyle(
                        &gpu.d2d_factory,
                        &raw const stroke_props,
                        None,
                    )
                    .map_err(|e| RenderError::DeviceInit(format!("CreateStrokeStyle: {e}")))?;

                    self.d2d_context
                        .DrawGeometry(&path, &accent_brush, 6.0, &stroke_style);

                    self.draw_text(
                        gpu,
                        value_text,
                        15.0,
                        true,
                        D2D_RECT_F {
                            left: cx - radius,
                            top: cy - 10.0,
                            right: cx + radius,
                            bottom: cy + 12.0,
                        },
                        palette.text_primary,
                        true,
                    )?;

                    self.draw_text(
                        gpu,
                        label,
                        11.0,
                        false,
                        D2D_RECT_F {
                            left: primitive.x,
                            top: cy + radius + 4.0,
                            right: primitive.x + primitive.width,
                            bottom: primitive.y + primitive.height,
                        },
                        palette.text_secondary,
                        true,
                    )?;
                }
                PrimitiveKind::Sparkline { points } => {
                    if points.len() < 2 {
                        return Ok(());
                    }
                    let accent_brush = self
                        .d2d_context
                        .CreateSolidColorBrush(&to_d2d_color(palette.accent), None)
                        .map_err(|e| RenderError::DeviceInit(format!("sparkline brush: {e}")))?;

                    let path = gpu
                        .d2d_factory
                        .CreatePathGeometry()
                        .map_err(|e| RenderError::DeviceInit(format!("sparkline path: {e}")))?;
                    let sink = path
                        .Open()
                        .map_err(|e| RenderError::DeviceInit(format!("sparkline open: {e}")))?;

                    #[allow(clippy::cast_precision_loss)]
                    let step_x = primitive.width / ((points.len() - 1) as f32);
                    for (idx, val) in points.iter().enumerate() {
                        #[allow(clippy::cast_precision_loss)]
                        let px = primitive.x + (idx as f32) * step_x;
                        let py = primitive.y + primitive.height * (1.0 - val.clamp(0.0, 1.0));
                        let pt = Vector2 { X: px, Y: py };
                        if idx == 0 {
                            sink.BeginFigure(pt, D2D1_FIGURE_BEGIN_HOLLOW);
                        } else {
                            sink.AddLine(pt);
                        }
                    }
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    sink.Close()
                        .map_err(|e| RenderError::DeviceInit(format!("sparkline close: {e}")))?;
                    self.d2d_context
                        .DrawGeometry(&path, &accent_brush, 2.0, None);
                }
            }
            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_text(
        &self,
        gpu: &SharedGpuDevice,
        content: &str,
        font_size: f32,
        tabular_nums: bool,
        rect: D2D_RECT_F,
        color: ColorRgba,
        centered: bool,
    ) -> Result<(), RenderError> {
        let wide: Vec<u16> = content.encode_utf16().collect();
        // SAFETY: `wide` 生命週期涵蓋 `CreateTextLayout` 與 `DrawTextLayout` 完整呼叫。
        unsafe {
            let format = gpu
                .dwrite_factory
                .CreateTextFormat(
                    w!("Segoe UI Variable Text"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    font_size,
                    w!("zh-TW"),
                )
                .map_err(|e| RenderError::DeviceInit(format!("CreateTextFormat: {e}")))?;

            let _ = format.SetTextAlignment(if centered {
                DWRITE_TEXT_ALIGNMENT_CENTER
            } else {
                DWRITE_TEXT_ALIGNMENT_LEADING
            });

            let layout = gpu
                .dwrite_factory
                .CreateTextLayout(
                    &wide,
                    &format,
                    (rect.right - rect.left).max(1.0),
                    (rect.bottom - rect.top).max(1.0),
                )
                .map_err(|e| RenderError::DeviceInit(format!("CreateTextLayout: {e}")))?;

            if tabular_nums && !wide.is_empty() {
                if let Ok(typography) = gpu.dwrite_factory.CreateTypography() {
                    let _ = typography.AddFontFeature(DWRITE_FONT_FEATURE {
                        nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                        parameter: 1,
                    });
                    let _ = layout.SetTypography(
                        &typography,
                        DWRITE_TEXT_RANGE {
                            startPosition: 0,
                            length: u32::try_from(wide.len()).unwrap_or(0),
                        },
                    );
                }
            }

            let brush = self
                .d2d_context
                .CreateSolidColorBrush(&to_d2d_color(color), None)
                .map_err(|e| RenderError::DeviceInit(format!("text brush: {e}")))?;

            self.d2d_context.DrawTextLayout(
                Vector2 {
                    X: rect.left,
                    Y: rect.top,
                },
                &layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
            Ok(())
        }
    }

    /// 取得目前表面像素尺寸 `(width_px, height_px)`。
    #[must_use]
    pub const fn pixel_size(&self) -> (u32, u32) {
        (self.width_px, self.height_px)
    }
}

const fn to_d2d_color(c: ColorRgba) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}
