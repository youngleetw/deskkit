//! DeskKit 應用程式圖示的程式化繪製（系統匣圖示與內嵌於 `deskkit-app.exe` 的 `.ico` 共用同一份幾何）。
//!
//! 圖示以 32 單位的設計格繪製（藍紫漸層圓角方塊＋三格小工具幾何），任意尺寸皆依比例縮放後
//! 以有符號距離場做抗鋸齒，因此 16 px 系統匣與 256 px 檔案總管大圖示外觀一致。
//! `crates/deskkit-app/assets/deskkit.ico` 由 [`encode_ico`] 產生並納入版控，
//! 單元測試會確認檔案與程式輸出一致（設 `DESKKIT_REGEN_ICON=1` 執行測試即可重新產生）。

#![forbid(unsafe_code)]

/// 內嵌於主程式之 `.ico` 所含的尺寸（px）。
pub const APP_ICON_SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

/// 距離圓角矩形邊界的有符號距離（設計格單位）。
fn sdf_rounded_box(px: f32, py: f32, cx: f32, cy: f32, half_w: f32, half_h: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (half_w - r);
    let qy = (py - cy).abs() - (half_h - r);
    let out_dist = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let in_dist = qx.max(qy).min(0.0);
    out_dist + in_dist - r
}

/// 繪製 `dim`×`dim` 的 DeskKit 圖示，回傳由上而下、每像素 BGRA（未預乘）的位元組。
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
pub fn render_app_icon_bgra(dim: u32) -> Vec<u8> {
    let dim = dim.max(1);
    let scale = dim as f32 / 32.0;
    let mut pixels = vec![0u8; (dim as usize) * (dim as usize) * 4];
    for y in 0..dim {
        for x in 0..dim {
            // 像素中心換算回 32 單位的設計格；距離乘回像素尺度做 1 px 寬的抗鋸齒
            let fx = (x as f32 + 0.5) / scale;
            let fy = (y as f32 + 0.5) / scale;
            let d_bg = sdf_rounded_box(fx, fy, 16.0, 16.0, 14.8, 14.8, 7.6) * scale;
            let bg_cov = (0.5 - d_bg).clamp(0.0, 1.0);
            if bg_cov <= 0.001 {
                continue;
            }
            let t = ((fx + fy) / 64.0).clamp(0.0, 1.0);
            let top_glow = (1.0 - (fy / 16.0)).clamp(0.0, 1.0) * 0.14;
            let mut r = (0.04 * (1.0 - t) + 0.37 * t + top_glow).min(1.0);
            let mut g = (0.52 * (1.0 - t) + 0.36 * t + top_glow).min(1.0);
            let mut b = (1.00 * (1.0 - t) + 0.92 * t + top_glow).min(1.0);

            let dist_left = sdf_rounded_box(fx, fy, 11.2, 16.0, 4.3, 7.6, 2.2) * scale;
            let dist_upper = sdf_rounded_box(fx, fy, 21.2, 11.8, 4.1, 3.3, 1.8) * scale;
            let dist_lower = sdf_rounded_box(fx, fy, 21.2, 20.2, 4.1, 3.3, 1.8) * scale;
            let cov_left = (0.5 - dist_left).clamp(0.0, 1.0) * 0.95;
            let cov_upper = (0.5 - dist_upper).clamp(0.0, 1.0) * 0.78;
            let cov_lower = (0.5 - dist_lower).clamp(0.0, 1.0) * 0.92;
            let tile_alpha = cov_left.max(cov_upper).max(cov_lower);
            r = r * (1.0 - tile_alpha) + tile_alpha;
            g = g * (1.0 - tile_alpha) + tile_alpha;
            b = b * (1.0 - tile_alpha) + tile_alpha;

            let idx = ((y * dim + x) * 4) as usize;
            pixels[idx] = (b * 255.0).round() as u8;
            pixels[idx + 1] = (g * 255.0).round() as u8;
            pixels[idx + 2] = (r * 255.0).round() as u8;
            pixels[idx + 3] = (bg_cov * 255.0).round() as u8;
        }
    }
    pixels
}

/// 單一尺寸的 ICO 影像資料（`BITMAPINFOHEADER` + 由下而上的 32bpp BGRA + 全零 AND 遮罩）。
fn encode_ico_bitmap(dim: u32) -> Vec<u8> {
    let bgra = render_app_icon_bgra(dim);
    let row_bytes = dim as usize * 4;
    let mask_row = (dim as usize).div_ceil(32) * 4;
    let mut out = Vec::with_capacity(40 + bgra.len() + mask_row * dim as usize);
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&dim.to_le_bytes());
    out.extend_from_slice(&(dim * 2).to_le_bytes()); // ICO 的高度含 AND 遮罩
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    let image_size = u32::try_from(bgra.len() + mask_row * dim as usize).unwrap_or(0);
    out.extend_from_slice(&image_size.to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);
    for row in bgra.chunks_exact(row_bytes).rev() {
        out.extend_from_slice(row);
    }
    out.resize(out.len() + mask_row * dim as usize, 0);
    out
}

/// 產生含 [`APP_ICON_SIZES`] 全部尺寸的 `.ico` 檔內容。
#[must_use]
pub fn encode_ico() -> Vec<u8> {
    let images: Vec<(u32, Vec<u8>)> = APP_ICON_SIZES
        .iter()
        .map(|&dim| (dim, encode_ico_bitmap(dim)))
        .collect();
    let count = u16::try_from(images.len()).unwrap_or(0);
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    let mut offset = 6 + 16 * images.len();
    for (dim, data) in &images {
        // 256 px 在目錄項目中記為 0
        let side = u8::try_from(*dim).unwrap_or(0);
        out.extend_from_slice(&[side, side, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&u32::try_from(data.len()).unwrap_or(0).to_le_bytes());
        out.extend_from_slice(&u32::try_from(offset).unwrap_or(0).to_le_bytes());
        offset += data.len();
    }
    for (_, data) in images {
        out.extend_from_slice(&data);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn committed_icon_path() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("deskkit-app")
            .join("assets")
            .join("deskkit.ico")
    }

    #[test]
    fn icon_has_transparent_corners_and_opaque_center() {
        for dim in APP_ICON_SIZES {
            let px = render_app_icon_bgra(dim);
            assert_eq!(px[3], 0, "{dim}px 左上角應透明");
            let center = ((dim / 2 * dim + dim / 2) * 4 + 3) as usize;
            assert_eq!(px[center], 255, "{dim}px 中心應不透明");
        }
    }

    #[test]
    fn ico_directory_lists_every_size() {
        let ico = encode_ico();
        assert_eq!(&ico[0..4], &[0, 0, 1, 0]);
        assert_eq!(
            usize::from(u16::from_le_bytes([ico[4], ico[5]])),
            APP_ICON_SIZES.len()
        );
        let last = 6 + 16 * (APP_ICON_SIZES.len() - 1);
        assert_eq!(ico[last], 0, "256 px 在目錄中記為 0");
    }

    #[test]
    fn committed_ico_matches_generator() {
        let path = committed_icon_path();
        let generated = encode_ico();
        if std::env::var("DESKKIT_REGEN_ICON").is_ok_and(|v| v == "1") {
            std::fs::write(&path, &generated).expect("寫入 deskkit.ico");
        }
        let committed = std::fs::read(&path).expect("讀取 crates/deskkit-app/assets/deskkit.ico");
        assert!(
            committed == generated,
            "deskkit.ico 與圖示產生器不一致；以 DESKKIT_REGEN_ICON=1 重新產生"
        );
    }
}
