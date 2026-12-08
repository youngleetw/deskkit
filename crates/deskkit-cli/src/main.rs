//! `wgt` — DeskKit 官方小工具開發者 CLI 工具（init / dev / pack / verify）。

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use deskkit_common::WidgetManifest;

fn main() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    if let Some("verify") = args.get(1).map(String::as_str) {
        let Some(path_str) = args.get(2) else {
            bail!("用法: wgt verify <manifest.toml>");
        };
        verify_manifest(Path::new(path_str))?;
    } else {
        println!("DeskKit Widget CLI (wgt) v{}", env!("CARGO_PKG_VERSION"));
        println!("可用指令:");
        println!("  wgt verify <manifest.toml>  驗證小工具 Manifest 語法與權限規範");
        println!("規劃中指令: init | dev | pack");
    }
    Ok(())
}

fn verify_manifest(path: &Path) -> Result<()> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("無法讀取 Manifest 檔案: {}", path.display()))?;
    let manifest = WidgetManifest::from_toml_str(&raw)
        .with_context(|| format!("Manifest 驗證失敗: {}", path.display()))?;

    println!(
        "[OK] {} v{} ({} 種支援尺寸, {} 項遙測權限)",
        manifest.widget.id,
        manifest.widget.version,
        manifest.widget.sizes.len(),
        manifest.permissions.telemetry.len()
    );
    Ok(())
}
