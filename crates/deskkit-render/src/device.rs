//! 單一共享原生 GPU 裝置（D3D11 + DXGI + Direct2D + DirectWrite + `IDCompositionDevice3`）。

#![allow(unsafe_code)]

use windows::Win32::Foundation::D2DERR_RECREATE_TARGET;
use windows::Win32::Graphics::Direct2D::{
    D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1CreateFactory, ID2D1Device,
    ID2D1Factory1,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, DCompositionCreateDevice2, IDCompositionDesktopDevice,
    IDCompositionDevice,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, IDXGIDevice, IDXGIDevice3, IDXGIFactory2,
};
use windows::core::Interface;

use crate::RenderError;

/// 將 Win32 / `DirectX` `HRESULT` 錯誤分類為 [`RenderError::DeviceLost`] 或 [`RenderError::DeviceInit`]。
#[must_use]
pub fn classify_dx_error(context: &str, err: &windows::core::Error) -> RenderError {
    let code = err.code();
    if code == D2DERR_RECREATE_TARGET
        || code == DXGI_ERROR_DEVICE_REMOVED
        || code == DXGI_ERROR_DEVICE_RESET
    {
        RenderError::DeviceLost(format!("{context}: {err}"))
    } else {
        RenderError::DeviceInit(format!("{context}: {err}"))
    }
}

/// 全程序共享之唯一 GPU 渲染裝置集合（硬體加速優先，無硬體時自動降級 WARP；另提供純 WARP 離屏模式）。
pub struct SharedGpuDevice {
    /// Direct3D 11 裝置
    pub d3d_device: ID3D11Device,
    /// DXGI 裝置介面
    pub dxgi_device: IDXGIDevice,
    /// DXGI Factory
    pub dxgi_factory: IDXGIFactory2,
    /// Direct2D 工廠
    pub d2d_factory: ID2D1Factory1,
    /// Direct2D 裝置
    pub d2d_device: ID2D1Device,
    /// DirectWrite 文字工廠
    pub dwrite_factory: IDWriteFactory,
    /// DirectComposition Desktop 合成裝置（支援 `CreateTargetForHwnd`、`IDCompositionSurface` 與單次全域 `Commit()`）
    pub dcomp_desktop: Option<IDCompositionDesktopDevice>,
    /// 是否使用軟體 WARP 驅動
    pub is_warp: bool,
}

impl SharedGpuDevice {
    /// 初始化共享 GPU 管線裝置（優先硬體加速，失敗時自動降級 WARP）。
    ///
    /// # Errors
    /// 當硬體與軟體 WARP 皆無法建立 D3D11 / Direct2D / DirectComposition 裝置時回傳 [`RenderError::DeviceInit`]。
    pub fn new() -> Result<Self, RenderError> {
        Self::create_with_mode(false)
    }

    /// 初始化純 WARP 軟體離屏渲染裝置（供無真實螢幕之自動化 CI 與視覺快照測試使用）。
    ///
    /// # Errors
    /// 無法建立 WARP D3D11 / Direct2D / DirectWrite 裝置時回傳 [`RenderError::DeviceInit`]。
    pub fn new_warp() -> Result<Self, RenderError> {
        Self::create_with_mode(true)
    }

    fn create_with_mode(force_warp: bool) -> Result<Self, RenderError> {
        // SAFETY: 所有 COM 工廠與裝置建立皆遵循 Microsoft DirectX/DirectComposition 規範，回傳智慧指標自動管理 `Release`。
        unsafe {
            let mut d3d_opt: Option<ID3D11Device> = None;
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
            let mut is_warp = force_warp;

            if !force_warp {
                let hw_result = D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    windows::Win32::Foundation::HMODULE::default(),
                    flags,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&raw mut d3d_opt),
                    None,
                    None,
                );
                if hw_result.is_err() {
                    is_warp = true;
                }
            }

            if is_warp {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    windows::Win32::Foundation::HMODULE::default(),
                    flags,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&raw mut d3d_opt),
                    None,
                    None,
                )
                .map_err(|e| classify_dx_error("D3D11CreateDevice(WARP)", &e))?;
            }

            let d3d_device = d3d_opt
                .ok_or_else(|| RenderError::DeviceInit("D3D11 device handle is null".into()))?;
            let dxgi_device: IDXGIDevice = d3d_device
                .cast()
                .map_err(|e| classify_dx_error("cast IDXGIDevice", &e))?;

            let dxgi_adapter = dxgi_device
                .GetAdapter()
                .map_err(|e| classify_dx_error("GetAdapter", &e))?;
            let dxgi_factory: IDXGIFactory2 = dxgi_adapter
                .GetParent()
                .map_err(|e| classify_dx_error("GetParent IDXGIFactory2", &e))?;

            let d2d_options = D2D1_FACTORY_OPTIONS::default();
            let d2d_factory: ID2D1Factory1 = D2D1CreateFactory(
                D2D1_FACTORY_TYPE_SINGLE_THREADED,
                Some(&raw const d2d_options),
            )
            .map_err(|e| classify_dx_error("D2D1CreateFactory", &e))?;

            let d2d_device = d2d_factory
                .CreateDevice(&dxgi_device)
                .map_err(|e| classify_dx_error("CreateDevice D2D", &e))?;

            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| classify_dx_error("DWriteCreateFactory", &e))?;

            // 離屏 WARP 模式不需要桌面 DComp 合成裝置；互動模式建立 IDCompositionDesktopDevice（支援 CreateTargetForHwnd + IDCompositionSurface + Commit）
            let dcomp_desktop = if force_warp {
                None
            } else {
                let desktop: IDCompositionDesktopDevice = DCompositionCreateDevice2(&d2d_device)
                    .or_else(|_| DCompositionCreateDevice2(&dxgi_device))
                    .or_else(|_| {
                        let v1: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)?;
                        v1.cast()
                    })
                    .map_err(|e| classify_dx_error("DCompositionCreateDevice2", &e))?;
                Some(desktop)
            };

            Ok(Self {
                d3d_device,
                dxgi_device,
                dxgi_factory,
                d2d_factory,
                d2d_device,
                dwrite_factory,
                dcomp_desktop,
                is_warp,
            })
        }
    }

    /// 取得 `IDCompositionDesktopDevice` 參考（供建立視窗合成 Target、Visual 與 `IDCompositionSurface`）。
    ///
    /// # Errors
    /// 若裝置以純 WARP 離屏模式初始化則回傳 [`RenderError::DeviceInit`]。
    pub fn dcomp_desktop(&self) -> Result<&IDCompositionDesktopDevice, RenderError> {
        self.dcomp_desktop.as_ref().ok_or_else(|| {
            RenderError::DeviceInit(
                "DirectComposition desktop device unavailable in offscreen mode".into(),
            )
        })
    }

    /// 單次全域 `IDCompositionDevice2::Commit()`：所有更新過的小工具表面於幀尾一次原子提交，完全零 `VSync` 阻塞。
    ///
    /// # Errors
    /// 提交失敗或發生裝置遺失時回傳 [`RenderError`]。
    pub fn commit(&self) -> Result<(), RenderError> {
        let dcomp = self.dcomp_desktop()?;
        // SAFETY: `dcomp` 為有效 `IDCompositionDesktopDevice`，單執行緒 UI 迴圈安全呼叫 `Commit`。
        unsafe {
            dcomp
                .Commit()
                .map_err(|e| classify_dx_error("IDCompositionDesktopDevice::Commit", &e))
        }
    }

    /// 桌面長時間看不到：請 Direct2D 與驅動程式放掉暫存，之後繪製時自動重新配置。
    /// 只能在兩次繪製之間呼叫。
    pub fn release_unused(&self) {
        // SAFETY: 裝置有效，且沒有進行中的繪製；`Trim` 之前依文件先清除裝置內容的狀態。
        unsafe {
            self.d2d_device.ClearResources(0);
            if let Ok(context) = self.d3d_device.GetImmediateContext() {
                context.ClearState();
                context.Flush();
            }
            if let Ok(device) = self.dxgi_device.cast::<IDXGIDevice3>() {
                device.Trim();
            }
        }
    }
}
