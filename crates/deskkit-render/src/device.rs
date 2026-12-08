//! 單一共享原生 GPU 裝置（D3D11 + DXGI + Direct2D + DirectWrite + DirectComposition）。

#![allow(unsafe_code)]

use windows::Win32::Graphics::Direct2D::{
    D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1CreateFactory, ID2D1Device,
    ID2D1Factory1,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
};
use windows::Win32::Graphics::DirectComposition::{DCompositionCreateDevice, IDCompositionDevice};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory,
};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIFactory2};
use windows::core::Interface;

use crate::RenderError;

/// 全程序共享之唯一 GPU 渲染裝置集合（硬體加速優先，無硬體時自動降級 WARP）。
pub struct SharedGpuDevice {
    /// Direct3D 11 裝置
    pub d3d_device: ID3D11Device,
    /// DXGI 裝置介面
    pub dxgi_device: IDXGIDevice,
    /// DXGI Factory（用於建立 DirectComposition SwapChain）
    pub dxgi_factory: IDXGIFactory2,
    /// Direct2D 工廠
    pub d2d_factory: ID2D1Factory1,
    /// Direct2D 裝置
    pub d2d_device: ID2D1Device,
    /// DirectWrite 文字工廠
    pub dwrite_factory: IDWriteFactory,
    /// DirectComposition 合成裝置
    pub dcomp_device: IDCompositionDevice,
}

impl SharedGpuDevice {
    /// 初始化共享 GPU 管線裝置。
    ///
    /// # Errors
    /// 當硬體與軟體 WARP 皆無法建立 D3D11 / Direct2D / DirectComposition 裝置時回傳 [`RenderError::DeviceInit`]。
    pub fn new() -> Result<Self, RenderError> {
        // SAFETY: 所有 COM 工廠與裝置建立皆遵循 Microsoft DirectX/DirectComposition 規範，回傳智慧指標自動管理 `Release`。
        unsafe {
            let mut d3d_opt: Option<ID3D11Device> = None;
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;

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
                .map_err(|e| RenderError::DeviceInit(format!("D3D11CreateDevice failed: {e}")))?;
            }

            let d3d_device = d3d_opt
                .ok_or_else(|| RenderError::DeviceInit("D3D11 device handle is null".into()))?;
            let dxgi_device: IDXGIDevice = d3d_device
                .cast()
                .map_err(|e| RenderError::DeviceInit(format!("cast IDXGIDevice failed: {e}")))?;

            let dxgi_adapter = dxgi_device
                .GetAdapter()
                .map_err(|e| RenderError::DeviceInit(format!("GetAdapter failed: {e}")))?;
            let dxgi_factory: IDXGIFactory2 = dxgi_adapter
                .GetParent()
                .map_err(|e| RenderError::DeviceInit(format!("GetParent IDXGIFactory2: {e}")))?;

            let d2d_options = D2D1_FACTORY_OPTIONS::default();
            let d2d_factory: ID2D1Factory1 = D2D1CreateFactory(
                D2D1_FACTORY_TYPE_SINGLE_THREADED,
                Some(&raw const d2d_options),
            )
            .map_err(|e| RenderError::DeviceInit(format!("D2D1CreateFactory failed: {e}")))?;

            let d2d_device = d2d_factory
                .CreateDevice(&dxgi_device)
                .map_err(|e| RenderError::DeviceInit(format!("CreateDevice D2D failed: {e}")))?;

            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| RenderError::DeviceInit(format!("DWriteCreateFactory failed: {e}")))?;

            let dcomp_device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)
                .map_err(|e| {
                    RenderError::DeviceInit(format!("DCompositionCreateDevice failed: {e}"))
                })?;

            Ok(Self {
                d3d_device,
                dxgi_device,
                dxgi_factory,
                d2d_factory,
                d2d_device,
                dwrite_factory,
                dcomp_device,
            })
        }
    }
}
