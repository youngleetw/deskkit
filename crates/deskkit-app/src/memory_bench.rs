//! 量測：卡片沙盒、匯入的字型與相簿照片各占多少私有記憶體。不開視窗。
//!
//! `DESKKIT_MEMORY_BENCH` 指向放有打包好套件的資料夾，`DESKKIT_MEMORY_FONT` 指向一個字型檔：
//! `cargo test -p deskkit-app memory_bench -- --ignored --nocapture --test-threads 1`

#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use deskkit_common::trust::sha256_hex;
use deskkit_common::{UiNode, WidgetManifest};
use deskkit_desktop::PerfProcessSample;
use deskkit_render::photo::{PhotoImage, PhotoSet};
use deskkit_render::{FontSystem, OffscreenRenderer, RenderPacket, SharedGpuDevice};
use deskkit_runtime::{SandboxLimits, WasmComponentHost};

const CARDS: usize = 18;

#[allow(clippy::cast_precision_loss)]
fn private_mib() -> f64 {
    PerfProcessSample::capture().private_bytes as f64 / 1_048_576.0
}

#[test]
#[ignore = "量測用：需要打包好的套件"]
fn sandboxes() {
    let Some(root) = std::env::var_os("DESKKIT_MEMORY_BENCH").map(PathBuf::from) else {
        return;
    };
    let host = WasmComponentHost::new(SandboxLimits::default()).expect("host");
    let mut packages: Vec<_> = fs::read_dir(&root)
        .expect("packages")
        .map(|entry| entry.expect("entry").path())
        .map(|dir| {
            let raw = fs::read(dir.join("manifest.toml")).expect("manifest");
            let manifest = WidgetManifest::from_toml_str(std::str::from_utf8(&raw).expect("utf8"));
            let manifest = manifest.expect("valid");
            let (code, digest) = (dir.join("widget.cwasm"), sha256_hex(&raw));
            let bytes = fs::read(&code).expect("cwasm");
            host.trust_artifact(&manifest.widget.id, &sha256_hex(&bytes), &digest);
            (manifest, digest, code)
        })
        .collect();
    packages.sort_by(|a, b| a.0.widget.id.cmp(&b.0.widget.id));
    let mount = |packages: &[(WidgetManifest, String, PathBuf)], count: usize| {
        let (before, started) = (private_mib(), Instant::now());
        let cards: Vec<_> = packages
            .iter()
            .cycle()
            .take(count)
            .map(|(manifest, digest, code)| {
                host.instantiate_precompiled_cached(manifest.clone(), digest, || {
                    Ok(fs::read(code).expect("cwasm"))
                })
                .expect("sandbox")
            })
            .collect();
        let took = started.elapsed();
        (cards, private_mib() - before, took)
    };
    // 第一輪連機器碼一起載入，第二輪只有沙盒
    let (first, with_code, _) = mount(&packages, packages.len());
    let (second, only_cards, took) = mount(&packages, CARDS);
    println!(
        "{} 個套件含機器碼 {with_code:.2} MiB；再加 {CARDS} 張卡片 {only_cards:.2} MiB、{took:?}",
        packages.len()
    );
    drop((first, second));
}

#[test]
#[ignore = "量測用：需要一個字型檔"]
fn imported_font() {
    let Some(path) = std::env::var_os("DESKKIT_MEMORY_FONT").map(PathBuf::from) else {
        return;
    };
    let gpu = SharedGpuDevice::new_warp().expect("gpu");
    let mut fonts = FontSystem::new(&gpu.dwrite_factory);
    let size = fs::metadata(&path).expect("font").len();
    let (before, started) = (private_mib(), Instant::now());
    fonts.reload_custom_fonts(&[path]);
    println!(
        "字型檔 {size} 位元組：私有記憶體增加 {:.2} MiB、{:?}",
        private_mib() - before,
        started.elapsed()
    );
}

#[test]
#[ignore = "量測用"]
fn photos() {
    let gpu = SharedGpuDevice::new_warp().expect("gpu");
    let tree = UiNode::Image {
        asset_id: "photo:0:fill".into(),
        corner_radius: 0.0,
    };
    let mut held = Vec::new();
    for release in [false, true, false, true] {
        let mut offscreen = OffscreenRenderer::new(&gpu);
        let photo = |shade: u8| {
            let photo = PhotoImage::new(1_024, 672, vec![shade; 1_024 * 672 * 4]).expect("photo");
            if release {
                photo.release_after_upload()
            } else {
                photo
            }
        };
        let theme = deskkit_common::ThemeMode::Dark;
        let mut show = |set: Option<Arc<PhotoSet>>| {
            let mut packet = RenderPacket::from_tree(512.0, 336.0, 2.0, theme, (0, 0), &tree);
            packet.photos = set;
            offscreen
                .render_to_frame(&gpu, &packet, None)
                .expect("draw");
        };
        show(None);
        let before = private_mib();
        let sets: Vec<_> = (0..4_u8)
            .map(|shade| Arc::new(PhotoSet::still([Arc::new(photo(shade * 60))])))
            .collect();
        for set in &sets {
            show(Some(Arc::clone(set)));
        }
        println!(
            "4 張 2.63 MiB 的照片，畫完放掉像素 = {release}：{:.2} MiB",
            private_mib() - before
        );
        held.push((offscreen, sets));
    }
}
