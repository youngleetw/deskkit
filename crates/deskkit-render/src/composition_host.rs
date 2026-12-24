//! 管理中心視窗的 `Windows.UI.Composition` 承載層（非常駐視窗專用）。
//!
//! 由兩個視窗、同一個合成器組成：
//! ```text
//! 陰影視窗（較大、滑鼠完全穿透、位於卡片視窗正下方）
//! └─ shadow stage ─ 陰影圖（卡片範圍內挖空）
//! 卡片視窗（與卡片同大，接收所有輸入）
//! └─ card stage
//!    └─ card（圓角幾何裁切）
//!       ├─ backdrop（系統已模糊的視窗後方內容；系統關閉透明效果時不建立）
//!       └─ content（Direct2D 繪製的 `CompositionDrawingSurface`）
//! ```
//!
//! 陰影獨立成一個滑鼠穿透的視窗，卡片外的點擊才能落到後方的其他程式；
//! 陰影在卡片範圍內挖空，材質層取樣視窗後方內容時才不會被自己的陰影染黑。
//! 圓角、材質與進出場動畫由系統合成器處理：動畫在合成器執行緒上推進，不需要逐幀重繪內容。

#![allow(unsafe_code)]

use std::time::Duration;

use windows::Foundation::Size;
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::System::DispatcherQueueController;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionDrawingSurface, CompositionGraphicsDevice, CompositionRoundedRectangleGeometry,
    CompositionStretch, CompositionSurfaceBrush, Compositor, ContainerVisual, SpriteVisual, Visual,
};
use windows::UI::ViewManagement::UISettings;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_PRIMITIVE_BLEND_COPY,
    D2D1_PRIMITIVE_BLEND_SOURCE_OVER, D2D1_ROUNDED_RECT, ID2D1Bitmap1, ID2D1DeviceContext,
};
use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::System::WinRT::Composition::{
    ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop,
};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
};
use windows::core::Interface;
use windows_numerics::{Matrix3x2, Vector2, Vector3};

use crate::RenderError;
use crate::device::SharedGpuDevice;

/// `DWMWA_USE_HOSTBACKDROPBRUSH`：允許 Win32 視窗使用視窗後方內容的筆刷。
const DWMWA_USE_HOSTBACKDROPBRUSH: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(17);

/// 進場動畫時長。
const ENTER_MS: u64 = 280;
/// 拖移小工具時淡出與恢復的動畫時長。
const DRAG_FADE_MS: u64 = 160;
/// 退場動畫時長（呼叫端需等待這麼久再銷毀視窗）。
pub(crate) const EXIT_MS: u64 = 140;

/// 卡片外形與陰影參數。
#[derive(Debug, Clone, Copy)]
pub(crate) struct HostMetrics {
    /// 卡片寬度 (DIP)
    pub card_width: f32,
    /// 卡片高度 (DIP)
    pub card_height: f32,
    /// 卡片四周保留給陰影的外距 (DIP)
    pub margin: f32,
    /// 圓角半徑 (DIP)
    pub radius: f32,
    /// DIP 到實體像素的倍率
    pub scale: f32,
}

impl HostMetrics {
    /// 卡片的像素大小（內容表面的大小）。
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(crate) fn card_px(self) -> (u32, u32) {
        let px = |dip: f32| self.px(dip).max(1.0) as u32;
        (px(self.card_width), px(self.card_height))
    }

    fn px(self, dip: f32) -> f32 {
        (dip * self.scale).round()
    }
}

/// 把 `source` 的 `area` 原樣換到目標上以 `to` 為左上角的位置（像素）。
///
/// # Safety
/// `ctx` 必須位於有效的 `BeginDraw`/`EndDraw` 區間內，且 `source` 屬於同一個 Direct2D 裝置。
#[allow(clippy::cast_precision_loss)]
pub(crate) unsafe fn copy_pixels(
    ctx: &ID2D1DeviceContext,
    source: &ID2D1Bitmap1,
    area: RECT,
    to: POINT,
) {
    let from = D2D_RECT_F {
        left: area.left as f32,
        top: area.top as f32,
        right: area.right as f32,
        bottom: area.bottom as f32,
    };
    let dest = D2D_RECT_F {
        left: to.x as f32,
        top: to.y as f32,
        right: (to.x + area.right - area.left) as f32,
        bottom: (to.y + area.bottom - area.top) as f32,
    };
    // SAFETY: 呼叫端保證位於有效繪製區間；矩形在呼叫期間有效。來源位圖為 96 DPI，單位即像素。
    unsafe {
        ctx.SetDpi(96.0, 96.0);
        ctx.SetTransform(&Matrix3x2::identity());
        ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        ctx.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
        ctx.DrawBitmap(
            source,
            Some(&raw const dest),
            1.0,
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            Some(&raw const from),
            None,
        );
        ctx.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
        ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    }
}

fn wrap<T>(what: &str, result: windows::core::Result<T>) -> Result<T, RenderError> {
    result.map_err(|e| RenderError::DeviceInit(format!("{what}: {e}")))
}

/// 系統是否啟用透明效果（使用者關閉、遠端桌面、省電模式時為 `false`）。
#[must_use]
pub(crate) fn system_transparency_enabled() -> bool {
    UISettings::new()
        .and_then(|settings| settings.AdvancedEffectsEnabled())
        .unwrap_or(false)
}

/// 管理中心視窗的合成承載層。
pub(crate) struct CompositionHost {
    // 欄位依釋放順序排列：先放掉視覺樹與目標，最後才是合成器與佇列
    surface: CompositionDrawingSurface,
    content_brush: CompositionSurfaceBrush,
    content_sprite: SpriteVisual,
    /// 拖移淡出期間保持不透明的側邊欄（見 [`Self::fade_to`]）
    kept: Option<SpriteVisual>,
    card: ContainerVisual,
    geometry: CompositionRoundedRectangleGeometry,
    card_stage: ContainerVisual,
    shadow_brush: Option<CompositionSurfaceBrush>,
    shadow_sprite: Option<SpriteVisual>,
    shadow_stage: Option<ContainerVisual>,
    _card_target: DesktopWindowTarget,
    _shadow_target: Option<DesktopWindowTarget>,
    graphics: CompositionGraphicsDevice,
    compositor: Compositor,
    _queue: Option<DispatcherQueueController>,
    /// 是否有視窗後方內容的材質層
    pub has_material: bool,
}

impl CompositionHost {
    /// 為卡片視窗（與選配的陰影視窗）建立合成視覺樹。
    ///
    /// `want_material` 為 `true` 時加入視窗後方內容的材質層；`shadow_alpha` 為陰影最深處的不透明度。
    ///
    /// # Errors
    /// 系統合成器或繪圖介面建立失敗時回傳 [`RenderError`]。
    #[allow(clippy::too_many_lines)]
    pub(crate) fn attach(
        gpu: &SharedGpuDevice,
        card_hwnd: HWND,
        shadow_hwnd: Option<HWND>,
        metrics: HostMetrics,
        want_material: bool,
        shadow_alpha: f32,
    ) -> Result<Self, RenderError> {
        // 合成器需要所在執行緒有訊息佇列；執行緒已有佇列時建立會失敗，沿用既有的即可
        let options = DispatcherQueueOptions {
            dwSize: u32::try_from(std::mem::size_of::<DispatcherQueueOptions>()).unwrap_or(0),
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_NONE,
        };
        // SAFETY: `options` 為完整初始化的結構，僅在本次呼叫期間被讀取。
        let queue = unsafe { CreateDispatcherQueueController(options) }.ok();

        let compositor = wrap("Compositor::new", Compositor::new())?;
        let desktop_interop: ICompositorDesktopInterop =
            wrap("ICompositorDesktopInterop", compositor.cast())?;
        let compositor_interop: ICompositorInterop = wrap("ICompositorInterop", compositor.cast())?;
        // SAFETY: `d2d_device` 為有效的 Direct2D 裝置，回傳的圖形裝置持有它的參考。
        let graphics = wrap("CreateGraphicsDevice", unsafe {
            compositor_interop.CreateGraphicsDevice(&gpu.d2d_device)
        })?;

        let card_w = metrics.px(metrics.card_width);
        let card_h = metrics.px(metrics.card_height);
        let card_size = Vector2::new(card_w, card_h);

        // ── 卡片視窗 ──
        // SAFETY: `card_hwnd` 為呼叫端擁有的有效頂層視窗，目標物件的生命週期由 `Self` 持有。
        let card_target = wrap("CreateDesktopWindowTarget(card)", unsafe {
            desktop_interop.CreateDesktopWindowTarget(card_hwnd, false)
        })?;
        let card_stage = wrap("card stage", compositor.CreateContainerVisual())?;
        wrap("card stage size", card_stage.SetSize(card_size))?;
        wrap(
            "card stage center",
            card_stage.SetCenterPoint(Vector3::new(card_w / 2.0, card_h / 2.0, 0.0)),
        )?;
        wrap("card root", card_target.SetRoot(&card_stage))?;

        // 圓角幾何裁切：內容與材質都被裁成同一個外形
        let card = wrap("card", compositor.CreateContainerVisual())?;
        wrap("card size", card.SetSize(card_size))?;
        let geometry = wrap(
            "rounded rect geometry",
            compositor.CreateRoundedRectangleGeometry(),
        )?;
        wrap("geometry size", geometry.SetSize(card_size))?;
        let radius = metrics.radius * metrics.scale;
        wrap(
            "geometry radius",
            geometry.SetCornerRadius(Vector2::new(radius, radius)),
        )?;
        let clip = wrap(
            "geometric clip",
            compositor.CreateGeometricClipWithGeometry(&geometry),
        )?;
        wrap("card clip", card.SetClip(&clip))?;
        wrap("card stage children", card_stage.Children())
            .and_then(|children| wrap("insert card", children.InsertAtTop(&card)))?;
        let card_children = wrap("card children", card.Children())?;

        let mut has_material = false;
        if want_material {
            let enabled: i32 = 1;
            // SAFETY: 以有效視窗與正確大小的整數指標設定 DWM 屬性。
            let allowed = unsafe {
                DwmSetWindowAttribute(
                    card_hwnd,
                    DWMWA_USE_HOSTBACKDROPBRUSH,
                    (&raw const enabled).cast(),
                    u32::try_from(std::mem::size_of::<i32>()).unwrap_or(0),
                )
            }
            .is_ok();
            if allowed {
                has_material = compositor
                    .CreateHostBackdropBrush()
                    .and_then(|brush| {
                        let sprite = compositor.CreateSpriteVisual()?;
                        sprite.SetRelativeSizeAdjustment(Vector2::one())?;
                        sprite.SetBrush(&brush)?;
                        card_children.InsertAtBottom(&sprite)
                    })
                    .is_ok();
            }
        }

        let surface = Self::create_surface(&graphics, card_w, card_h)?;
        let (content_brush, content_sprite) =
            Self::surface_sprite_parts(&compositor, &surface, card_size)?;
        let content: Visual = wrap("sprite cast", content_sprite.cast())?;
        wrap("insert content", card_children.InsertAtTop(&content))?;

        // ── 陰影視窗 ──
        let mut shadow_target = None;
        let mut shadow_stage = None;
        let mut shadow_brush = None;
        let mut shadow_sprite = None;
        if let Some(shadow_hwnd) = shadow_hwnd {
            let margin = metrics.px(metrics.margin);
            let (full_w, full_h) = (card_w + 2.0 * margin, card_h + 2.0 * margin);
            // SAFETY: `shadow_hwnd` 為呼叫端擁有的有效頂層視窗。
            let target = wrap("CreateDesktopWindowTarget(shadow)", unsafe {
                desktop_interop.CreateDesktopWindowTarget(shadow_hwnd, false)
            })?;
            let stage = wrap("shadow stage", compositor.CreateContainerVisual())?;
            wrap(
                "shadow stage size",
                stage.SetSize(Vector2::new(full_w, full_h)),
            )?;
            wrap(
                "shadow stage center",
                stage.SetCenterPoint(Vector3::new(full_w / 2.0, full_h / 2.0, 0.0)),
            )?;
            wrap("shadow root", target.SetRoot(&stage))?;

            let shadow_surface = Self::create_surface(&graphics, full_w, full_h)?;
            Self::paint_shadow(&shadow_surface, metrics, shadow_alpha)?;
            let (s_brush, s_sprite) = Self::surface_sprite_parts(
                &compositor,
                &shadow_surface,
                Vector2::new(full_w, full_h),
            )?;
            let sprite: Visual = wrap("shadow sprite cast", s_sprite.cast())?;
            wrap("shadow children", stage.Children())
                .and_then(|children| wrap("insert shadow", children.InsertAtTop(&sprite)))?;
            shadow_target = Some(target);
            shadow_stage = Some(stage);
            shadow_brush = Some(s_brush);
            shadow_sprite = Some(s_sprite);
        }

        Ok(Self {
            surface,
            content_brush,
            content_sprite,
            kept: None,
            card,
            geometry,
            card_stage,
            shadow_brush,
            shadow_sprite,
            shadow_stage,
            _card_target: card_target,
            _shadow_target: shadow_target,
            graphics,
            compositor,
            _queue: queue,
            has_material,
        })
    }

    /// 原地調整合成表面與圓角幾何尺寸（視窗拖曳縮放／最大化時不拆解合成目標，零閃爍）。
    ///
    /// # Errors
    /// 建立新尺寸表面或更新合成視覺尺寸失敗時回傳 [`RenderError`]。
    pub(crate) fn resize(
        &mut self,
        metrics: HostMetrics,
        shadow_alpha: f32,
        repaint_shadow: bool,
    ) -> Result<(), RenderError> {
        let card_w = metrics.px(metrics.card_width).max(1.0);
        let card_h = metrics.px(metrics.card_height).max(1.0);
        let card_size = Vector2::new(card_w, card_h);
        let radius = metrics.radius * metrics.scale;

        let new_surface = Self::create_surface(&self.graphics, card_w, card_h)?;
        if let Some(kept) = self.kept.as_ref() {
            wrap("kept size", kept.SetSize(card_size))?;
        }
        wrap("card stage size", self.card_stage.SetSize(card_size))?;
        wrap(
            "card stage center",
            self.card_stage
                .SetCenterPoint(Vector3::new(card_w / 2.0, card_h / 2.0, 0.0)),
        )?;
        wrap("card size", self.card.SetSize(card_size))?;
        wrap("geometry size", self.geometry.SetSize(card_size))?;
        wrap(
            "geometry radius",
            self.geometry.SetCornerRadius(Vector2::new(radius, radius)),
        )?;
        wrap(
            "content sprite size",
            self.content_sprite.SetSize(card_size),
        )?;
        wrap(
            "content brush surface",
            self.content_brush.SetSurface(&new_surface),
        )?;
        self.surface = new_surface;

        if repaint_shadow {
            if let (Some(stage), Some(brush), Some(sprite)) = (
                self.shadow_stage.as_ref(),
                self.shadow_brush.as_ref(),
                self.shadow_sprite.as_ref(),
            ) {
                let margin = metrics.px(metrics.margin);
                let (full_w, full_h) = (card_w + 2.0 * margin, card_h + 2.0 * margin);
                let full_size = Vector2::new(full_w, full_h);
                let shadow_surface = Self::create_surface(&self.graphics, full_w, full_h)?;
                Self::paint_shadow(&shadow_surface, metrics, shadow_alpha)?;
                wrap("shadow stage size", stage.SetSize(full_size))?;
                wrap(
                    "shadow stage center",
                    stage.SetCenterPoint(Vector3::new(full_w / 2.0, full_h / 2.0, 0.0)),
                )?;
                wrap("shadow sprite size", sprite.SetSize(full_size))?;
                wrap("shadow brush surface", brush.SetSurface(&shadow_surface))?;
            }
        }
        Ok(())
    }

    fn create_surface(
        graphics: &CompositionGraphicsDevice,
        width_px: f32,
        height_px: f32,
    ) -> Result<CompositionDrawingSurface, RenderError> {
        wrap(
            "CreateDrawingSurface",
            graphics.CreateDrawingSurface(
                Size {
                    Width: width_px.max(1.0),
                    Height: height_px.max(1.0),
                },
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                DirectXAlphaMode::Premultiplied,
            ),
        )
    }

    fn surface_sprite_parts(
        compositor: &Compositor,
        surface: &CompositionDrawingSurface,
        size: Vector2,
    ) -> Result<(CompositionSurfaceBrush, SpriteVisual), RenderError> {
        let brush = wrap(
            "surface brush",
            compositor.CreateSurfaceBrushWithSurface(surface),
        )?;
        wrap("brush stretch", brush.SetStretch(CompositionStretch::None))?;
        let sprite = wrap("sprite", compositor.CreateSpriteVisual())?;
        wrap("sprite size", sprite.SetSize(size))?;
        wrap("sprite brush", sprite.SetBrush(&brush))?;
        Ok((brush, sprite))
    }

    /// 在表面上開始繪製：回傳已套用 DPI、圖集位移與裁切範圍的繪圖內容（座標單位為 DIP）。
    fn begin_surface(
        surface: &CompositionDrawingSurface,
        scale: f32,
        width_dip: f32,
        height_dip: f32,
    ) -> Result<ID2D1DeviceContext, RenderError> {
        let interop: ICompositionDrawingSurfaceInterop =
            wrap("ICompositionDrawingSurfaceInterop", surface.cast())?;
        let mut offset = POINT::default();
        // SAFETY: `offset` 在呼叫期間有效；每次成功的 `BeginDraw` 都由 `end_surface` 成對結束。
        // 表面位於合成器共用的圖集內，必須套用回傳的位移並裁切，才不會畫到其他表面。
        unsafe {
            let ctx: ID2D1DeviceContext = wrap(
                "surface BeginDraw",
                interop.BeginDraw(None, &raw mut offset),
            )?;
            let dpi = scale * 96.0;
            ctx.SetDpi(dpi, dpi);
            #[allow(clippy::cast_precision_loss)]
            let (tx, ty) = ((offset.x as f32) / scale, (offset.y as f32) / scale);
            ctx.SetTransform(&Matrix3x2::translation(tx, ty));
            ctx.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: width_dip,
                    bottom: height_dip,
                },
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
            Ok(ctx)
        }
    }

    fn end_surface(surface: &CompositionDrawingSurface, ctx: &ID2D1DeviceContext) {
        // SAFETY: 僅在 `begin_surface` 成功後呼叫，與其中的 `PushAxisAlignedClip` / `BeginDraw` 成對。
        unsafe {
            ctx.PopAxisAlignedClip();
            if let Ok(interop) = surface.cast::<ICompositionDrawingSurfaceInterop>() {
                let _ = interop.EndDraw();
            }
        }
    }

    /// 繪製陰影圖：大範圍柔和的環境陰影 + 緊貼邊緣的接觸陰影，卡片範圍內挖空。
    fn paint_shadow(
        surface: &CompositionDrawingSurface,
        metrics: HostMetrics,
        alpha: f32,
    ) -> Result<(), RenderError> {
        let (w, h, m) = (metrics.card_width, metrics.card_height, metrics.margin);
        let ctx = Self::begin_surface(surface, metrics.scale, w + 2.0 * m, h + 2.0 * m)?;
        let transparent = D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        };
        // （模糊範圍, 垂直位移, 不透明度, 疊層數）
        let layers: [(f32, f32, f32, u8); 2] = [
            ((m - 20.0).max(8.0), 20.0, alpha, 44),
            (2.5, 1.0, alpha * 0.5, 4),
        ];
        // SAFETY: 位於 `begin_surface` / `end_surface` 之間的有效繪製區間。
        let drawn = unsafe {
            ctx.Clear(Some(&raw const transparent));
            let mut result = Ok(());
            'layers: for (blur, offset_y, total, steps) in layers {
                // 各層權重向外二次遞減，疊加後的衰減曲線近似高斯尾部
                let weight = |i: u8| {
                    let t = 1.0 - f32::from(i) / f32::from(steps);
                    t * t
                };
                let weight_sum: f32 = (0..steps).map(weight).sum();
                for i in 0..steps {
                    let spread = blur * f32::from(i + 1) / f32::from(steps);
                    let color = D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: total * weight(i) / weight_sum,
                    };
                    let brush = match ctx.CreateSolidColorBrush(&raw const color, None) {
                        Ok(brush) => brush,
                        Err(e) => {
                            result = Err(RenderError::DeviceInit(format!("shadow brush: {e}")));
                            break 'layers;
                        }
                    };
                    let rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: m - spread,
                            top: m - spread + offset_y,
                            right: m + w + spread,
                            bottom: m + h + spread + offset_y,
                        },
                        radiusX: metrics.radius + spread,
                        radiusY: metrics.radius + spread,
                    };
                    ctx.FillRoundedRectangle(&raw const rr, &brush);
                }
            }
            // 緊貼卡片外緣的一圈細線：在深色桌面上替淺色視窗交代邊界
            if result.is_ok() {
                let ring_color = D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.22,
                };
                match ctx.CreateSolidColorBrush(&raw const ring_color, None) {
                    Ok(ring_brush) => {
                        let ring = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: m - 0.5,
                                top: m - 0.5,
                                right: m + w + 0.5,
                                bottom: m + h + 0.5,
                            },
                            radiusX: metrics.radius + 0.5,
                            radiusY: metrics.radius + 0.5,
                        };
                        ctx.DrawRoundedRectangle(&raw const ring, &ring_brush, 1.0, None);
                    }
                    Err(e) => result = Err(RenderError::DeviceInit(format!("shadow ring: {e}"))),
                }
            }
            // 挖空卡片範圍（內縮 1 DIP，邊緣由卡片本身蓋住）
            if result.is_ok() {
                match ctx.CreateSolidColorBrush(&raw const transparent, None) {
                    Ok(clear_brush) => {
                        ctx.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
                        let hole = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: m + 1.0,
                                top: m + 1.0,
                                right: m + w - 1.0,
                                bottom: m + h - 1.0,
                            },
                            radiusX: (metrics.radius - 1.0).max(0.0),
                            radiusY: (metrics.radius - 1.0).max(0.0),
                        };
                        ctx.FillRoundedRectangle(&raw const hole, &clear_brush);
                        ctx.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
                    }
                    Err(e) => result = Err(RenderError::DeviceInit(format!("shadow hole: {e}"))),
                }
            }
            result
        };
        Self::end_surface(surface, &ctx);
        drawn
    }

    /// 開始繪製卡片內容；座標單位為 DIP，原點在卡片左上角。
    ///
    /// # Errors
    /// 表面無法取得繪圖內容時回傳 [`RenderError`]。
    pub(crate) fn begin_draw(
        &self,
        metrics: HostMetrics,
    ) -> Result<ID2D1DeviceContext, RenderError> {
        Self::begin_surface(
            &self.surface,
            metrics.scale,
            metrics.card_width,
            metrics.card_height,
        )
    }

    /// 把 `source` 的 `area`（像素；來源與內容表面一對一）換上內容表面，其餘維持原樣。
    ///
    /// # Errors
    /// 內容表面無法開始或結束繪製時回傳 [`RenderError`]。
    pub(crate) fn present(&self, source: &ID2D1Bitmap1, area: RECT) -> Result<(), RenderError> {
        let interop: ICompositionDrawingSurfaceInterop =
            wrap("ICompositionDrawingSurfaceInterop", self.surface.cast())?;
        let mut offset = POINT::default();
        // SAFETY: `area` 與 `offset` 在呼叫期間有效；`BeginDraw`/`EndDraw` 成對。表面位於合成器共用的
        // 圖集內，`copy_pixels` 只寫入回傳的位移起算、與 `area` 同大的範圍。
        unsafe {
            let ctx: ID2D1DeviceContext = wrap(
                "surface BeginDraw",
                interop.BeginDraw(Some(&raw const area), &raw mut offset),
            )?;
            copy_pixels(&ctx, source, area, offset);
            wrap("surface EndDraw", interop.EndDraw())
        }
    }

    /// 結束繪製並提交給合成器。
    pub(crate) fn end_draw(&self, ctx: &ID2D1DeviceContext) {
        Self::end_surface(&self.surface, ctx);
    }

    fn animate(&self, from_scale: f32, to_scale: f32, from_alpha: f32, to_alpha: f32, ms: u64) {
        let stages = std::iter::once(&self.card_stage).chain(self.shadow_stage.as_ref());
        for stage in stages {
            let run = || -> windows::core::Result<()> {
                // 接近 macOS 視窗開啟的減速曲線：起步快、收尾柔
                let easing = self.compositor.CreateCubicBezierEasingFunction(
                    Vector2::new(0.16, 1.0),
                    Vector2::new(0.3, 1.0),
                )?;
                let duration = Duration::from_millis(ms).into();

                let scale = self.compositor.CreateVector3KeyFrameAnimation()?;
                scale.InsertKeyFrame(0.0, Vector3::new(from_scale, from_scale, 1.0))?;
                scale.InsertKeyFrameWithEasingFunction(
                    1.0,
                    Vector3::new(to_scale, to_scale, 1.0),
                    &easing,
                )?;
                scale.SetDuration(duration)?;

                let opacity = self.compositor.CreateScalarKeyFrameAnimation()?;
                opacity.InsertKeyFrame(0.0, from_alpha)?;
                opacity.InsertKeyFrameWithEasingFunction(1.0, to_alpha, &easing)?;
                opacity.SetDuration(duration)?;

                stage.StartAnimation(&"Scale".into(), &scale)?;
                stage.StartAnimation(&"Opacity".into(), &opacity)?;
                Ok(())
            };
            if run().is_err() {
                // 動畫建立失敗時直接套用終值，視窗仍然正確顯示
                let _ = stage.SetScale(Vector3::new(to_scale, to_scale, 1.0));
                let _ = stage.SetOpacity(to_alpha);
            }
        }
    }

    /// 進場：由 96% 放大並淡入（在合成器執行緒上推進）。
    pub(crate) fn play_entrance(&self) {
        self.animate(0.96, 1.0, 0.0, 1.0, ENTER_MS);
    }

    /// 拖移小工具時把視窗淡到 `alpha`（`1.0` 為恢復）。`keep_left_px` 為左側保持不透明的寬度：
    /// 以同一張內容另放一個只露出左側的圖層，蓋在變淡的卡片上。
    pub(crate) fn fade_to(&mut self, alpha: f32, keep_left_px: Option<f32>, animate: bool) {
        if let Some(kept) = self.kept.take() {
            if let Ok(children) = self.card_stage.Children() {
                let _ = children.Remove(&kept);
            }
        }
        if let Some(width) = keep_left_px {
            self.kept = self.keep_left(width).ok();
        }
        let card: Option<Visual> = self.card.cast().ok();
        let shadow: Option<Visual> = self.shadow_stage.as_ref().and_then(|s| s.cast().ok());
        for visual in card.iter().chain(shadow.iter()) {
            let run = || -> windows::core::Result<()> {
                let opacity = self.compositor.CreateScalarKeyFrameAnimation()?;
                // 沒有起始影格：從目前的不透明度開始，來回移動時不會跳一下
                opacity.InsertKeyFrame(1.0, alpha)?;
                opacity.SetDuration(Duration::from_millis(DRAG_FADE_MS).into())?;
                visual.StartAnimation(&"Opacity".into(), &opacity)
            };
            if !animate || run().is_err() {
                let _ = visual.StopAnimation(&"Opacity".into());
                let _ = visual.SetOpacity(alpha);
            }
        }
    }

    fn keep_left(&self, width: f32) -> windows::core::Result<SpriteVisual> {
        let size = self.content_sprite.Size()?;
        let sprite = self.compositor.CreateSpriteVisual()?;
        sprite.SetSize(size)?;
        sprite.SetBrush(&self.content_brush)?;
        let clip = self.compositor.CreateInsetClip()?;
        clip.SetRightInset((size.X - width).max(0.0))?;
        sprite.SetClip(&clip)?;
        self.card_stage.Children()?.InsertAtTop(&sprite)?;
        Ok(sprite)
    }

    /// 退場：縮小並淡出；呼叫端應等待 [`EXIT_MS`] 後再銷毀視窗。
    pub(crate) fn play_exit(&self) {
        self.animate(1.0, 0.975, 1.0, 0.0, EXIT_MS);
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };
    use windows::core::w;

    use super::*;

    /// 以從不顯示的視窗驗證拖移淡出：圖層一定成對加入與移除，恢復後完全不透明。
    #[test]
    fn drag_fade_adds_one_layer_and_restores_everything() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        // SAFETY: 以系統內建類別建立隱藏視窗（沒有 WS_VISIBLE），測試結束前銷毀。
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                400,
                300,
                None,
                None,
                None,
                None,
            )
        }
        .expect("hidden window");
        let metrics = HostMetrics {
            card_width: 400.0,
            card_height: 300.0,
            margin: 20.0,
            radius: 16.0,
            scale: 1.0,
        };
        match CompositionHost::attach(&gpu, hwnd, None, metrics, false, 0.3) {
            Ok(mut host) => {
                let layers = |host: &CompositionHost| {
                    host.card_stage
                        .Children()
                        .and_then(|c| c.Count())
                        .unwrap_or(-1)
                };
                assert_eq!(layers(&host), 1);
                host.fade_to(0.3, Some(100.0), true);
                assert!(host.kept.is_some());
                assert_eq!(layers(&host), 2);
                // 重複淡出不會疊加圖層
                host.fade_to(0.3, Some(100.0), false);
                assert_eq!(layers(&host), 2);
                assert!((host.card.Opacity().unwrap_or(1.0) - 0.3).abs() < 0.001);
                host.fade_to(1.0, None, false);
                assert_eq!(layers(&host), 1);
                assert!((host.card.Opacity().unwrap_or(0.0) - 1.0).abs() < 0.001);
            }
            // 沒有桌面合成器的環境（部分 CI）：管理中心在那裡走後備呈現，沒有淡出
            Err(err) => eprintln!("composition unavailable, skipped: {err}"),
        }
        // SAFETY: 銷毀本測試建立的視窗。
        let _ = unsafe { DestroyWindow(hwnd) };
    }
}
