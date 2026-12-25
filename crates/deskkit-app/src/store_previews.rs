//! `--render-store-previews`：社群倉庫用的預覽圖（`docs/WIDGET_STORE_DESIGN.md` 3.2、4.2）。
//!
//! 每個樣式 × 支援的尺寸 × 深淺色各一張 PNG，檔名固定為 `<樣式>_<尺寸>_<dark|light>.png`，放在
//! `<目錄>/<小工具 ID>/`。圖片只有卡片本身：沒有陰影，圓角外透明。
//!
//! 內容不取自這台電腦：遙測、時間與時區都是固定的示意值，設定只有預設值加上清單的 `[preview]`，
//! 不讀使用者的設定與小工具資料。小工具自己存的資料因此是空的。

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use deskkit_common::package::{InstalledWidgetPackage, PackageRegistry, serialize_config_kv};
use deskkit_common::store_listing::{
    ListedStyle, PREVIEW_THEMES, listed_styles, preview_config, preview_file_name,
};
use deskkit_common::{MaskedTelemetryBatch, PerformanceBatch, WidgetToneConfig};
use deskkit_render::{OffscreenRenderer, RenderPacket, SharedGpuDevice};
use deskkit_runtime::{ComponentFrameContext, WasmComponentHost, set_host_utc_offset_minutes};

use crate::{CliOptions, album_host, thumbnails};

/// 一般的輸出倍率（DIP → 像素）。
const FULL_SCALE_PCT: u32 = 150;
/// 示意時區：UTC+8（示意時間 [`thumbnails::DEMO_NOW_MS`] 依它選的）。
const DEMO_UTC_OFFSET_MINUTES: i32 = 480;

/// `--render-store-previews <目錄> [100|150]`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorePreviewOptions {
    dir: PathBuf,
    scale_pct: u32,
}

impl StorePreviewOptions {
    /// 解析旗標後面的參數；回傳選項與用掉的參數個數。缺少目錄時為 `None`。
    pub fn parse(rest: &[String]) -> Option<(Self, usize)> {
        let dir = rest.first().filter(|a| !a.starts_with('-'))?;
        let scale = match rest.get(1).map(String::as_str) {
            Some("100") => Some(100),
            Some("150") => Some(FULL_SCALE_PCT),
            _ => None,
        };
        let options = Self {
            dir: PathBuf::from(dir),
            scale_pct: scale.unwrap_or(FULL_SCALE_PCT),
        };
        Some((options, 1 + usize::from(scale.is_some())))
    }
}

/// 固定的示意資料。
struct Demo {
    batch: MaskedTelemetryBatch,
    performance: PerformanceBatch,
    configs_dir: PathBuf,
}

/// 輸出所有已探索套件的預覽圖。
///
/// # Errors
/// 無法建立繪圖裝置、載入或繪製小工具、寫入檔案時回傳錯誤。
pub fn run(
    opts: &CliOptions,
    registry: &PackageRegistry,
    preview: &StorePreviewOptions,
) -> Result<()> {
    let gpu = SharedGpuDevice::new().or_else(|_| SharedGpuDevice::new_warp())?;
    let mut offscreen = OffscreenRenderer::new(&gpu);
    let _ = set_host_utc_offset_minutes(DEMO_UTC_OFFSET_MINUTES);
    let host = crate::new_wasm_host(opts, None)?;
    let demo = Demo {
        batch: thumbnails::demo_telemetry_batch(thumbnails::DEMO_NOW_MS),
        performance: thumbnails::demo_performance_batch(),
        configs_dir: crate::audit_configs_dir(),
    };
    for pkg in registry.all() {
        let out = preview.dir.join(pkg.id());
        fs::create_dir_all(&out).with_context(|| format!("無法建立 {}", out.display()))?;
        let mut written = 0usize;
        for style in listed_styles(&pkg.manifest) {
            written += render_style(
                &gpu,
                &mut offscreen,
                &host,
                pkg,
                &style,
                &demo,
                preview.scale_pct,
                &out,
            )
            .with_context(|| format!("{} 的樣式「{}」無法產生預覽圖", pkg.id(), style.value))?;
        }
        if written == 0 {
            bail!("{} 沒有任何可以預覽的樣式", pkg.id());
        }
        println!("[PREVIEW] {} {written} 張 -> {}", pkg.id(), out.display());
    }
    Ok(())
}

/// 在全新的沙盒畫出一種樣式的全部尺寸與主題；回傳張數。
#[allow(clippy::too_many_arguments)]
fn render_style(
    gpu: &SharedGpuDevice,
    offscreen: &mut OffscreenRenderer,
    host: &WasmComponentHost,
    pkg: &InstalledWidgetPackage,
    style: &ListedStyle,
    demo: &Demo,
    scale_pct: u32,
    out: &Path,
) -> Result<usize> {
    let config = preview_config(&pkg.manifest, style);
    let now_ms = thumbnails::DEMO_NOW_MS;
    let (mut sandbox, _) = crate::load_preview_sandbox(host, pkg, &demo.configs_dir)?;
    sandbox.on_config_changed(&serialize_config_kv(&config))?;
    crate::feed_preview_samples(
        &mut sandbox,
        pkg,
        &demo.batch,
        &demo.performance,
        now_ms,
        &config,
        false,
    );
    let dpi_scale = if scale_pct == FULL_SCALE_PCT {
        1.5
    } else {
        1.0
    };
    let mut written = 0;
    for &size in &style.sizes {
        let (width_dip, height_dip) = size.dip_dimensions();
        for (tag, theme) in PREVIEW_THEMES {
            let (nodes, _) = sandbox.on_render(ComponentFrameContext {
                size,
                width_dip,
                height_dip,
                dpi_scale,
                theme,
                accent_rgba: 0x0A84_FFFF,
                timestamp_ms: now_ms,
            })?;
            let packet = RenderPacket {
                width_dip,
                height_dip,
                dpi_scale,
                theme,
                screen_origin_px: (0, 0),
                photos: album_host::sample_photos(&nodes),
                cover: crate::media_host::sample_cover(&nodes),
                card_hover: 0.0,
                nodes: nodes.into(),
                opacity: 1.0,
                sonoma_fade: 0.0,
                stack: deskkit_render::StackVisual::default(),
                scale: 1.0,
                outset_dip: 0.0,
                lift: 0.0,
                button_states: Vec::new(),
                high_contrast: None,
                tone: WidgetToneConfig::default(),
                font_family: None,
                tile_images: None,
            };
            offscreen
                .render_to_frame(gpu, &packet, None)?
                .save_png(&out.join(preview_file_name(&style.value, size, tag)))?;
            written += 1;
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Option<(StorePreviewOptions, usize)> {
        let args: Vec<String> = args.iter().map(ToString::to_string).collect();
        StorePreviewOptions::parse(&args)
    }

    #[test]
    fn the_scale_is_optional_and_the_folder_is_not() {
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&["--trust-store"]), None);
        let (opts, used) = parse(&["out", "--packages-dir"]).expect("dir only");
        assert_eq!((opts.scale_pct, used), (150, 1));
        let (opts, used) = parse(&["out", "100"]).expect("scale");
        assert_eq!((opts.scale_pct, used), (100, 2));
    }
}
