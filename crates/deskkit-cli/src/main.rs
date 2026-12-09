//! `wgt` — DeskKit 官方小工具套件開發、打包與獨立安裝/升級 CLI 工具。
//!
//! 支援小工具獨立於主程式的完整生命週期：
//! - `wgt new <dir> <widget-id> <display-name>`：建立獨立小工具專案範本
//! - `wgt verify <manifest.toml>`：驗證 Manifest 語法、權限與獨立設定 Schema
//! - `wgt pack <widget.wasm> <output.cwasm>`：AOT 預編譯為單一 `.cwasm`
//! - `wgt pack-pkg <widget.wasm> <manifest.toml> <out-pkg-dir>`：打包自包含獨立套件目錄
//! - `wgt install <pkg-dir> [--force]` / `wgt upgrade <pkg-dir> [--force]`：原子化獨立安裝或升級套件
//! - `wgt uninstall <widget-id>`：移除使用者獨立安裝之套件
//! - `wgt list`：列出本機已探索之全部小工具套件與版本

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use deskkit_common::WidgetManifest;
use deskkit_common::package::{
    PACKAGE_CWASM_FILE, PACKAGE_MANIFEST_FILE, PackageRegistry, PackageSource,
    default_user_packages_dir, install_or_upgrade_package, uninstall_package,
};
use deskkit_runtime::{SandboxLimits, WasmComponentHost};

fn main() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("new") => {
            let (Some(dir), Some(id), Some(name)) = (args.get(2), args.get(3), args.get(4)) else {
                bail!("用法: wgt new <目錄> <widget-id> <顯示名稱>");
            };
            scaffold_widget_project(Path::new(dir), id, name)?;
        }
        Some("verify") => {
            let Some(path_str) = args.get(2) else {
                bail!("用法: wgt verify <manifest.toml>");
            };
            verify_manifest(Path::new(path_str))?;
        }
        Some("pack") => {
            let (Some(input_str), Some(output_str)) = (args.get(2), args.get(3)) else {
                bail!("用法: wgt pack <widget.wasm> <output.cwasm>");
            };
            pack_aot_component(Path::new(input_str), Path::new(output_str))?;
        }
        Some("pack-pkg") => {
            let (Some(wasm_str), Some(manifest_str), Some(out_dir_str)) =
                (args.get(2), args.get(3), args.get(4))
            else {
                bail!("用法: wgt pack-pkg <widget.wasm> <manifest.toml> <out-pkg-dir>");
            };
            pack_widget_package(
                Path::new(wasm_str),
                Path::new(manifest_str),
                Path::new(out_dir_str),
            )?;
        }
        Some("install" | "upgrade") => {
            let Some(pkg_str) = args.get(2) else {
                bail!("用法: wgt install <pkg-dir> [--force]");
            };
            let force = args.iter().any(|a| a == "--force");
            let user_root = default_user_packages_dir();
            let outcome = install_or_upgrade_package(Path::new(pkg_str), &user_root, force)
                .with_context(|| format!("安裝/升級套件失敗: {pkg_str}"))?;
            if let Some(prev) = outcome.previous_version {
                println!(
                    "[OK] 已獨立升級 {} (v{} -> v{}) 至 {}",
                    outcome.widget_id,
                    prev,
                    outcome.new_version,
                    outcome.installed_dir.display()
                );
            } else {
                println!(
                    "[OK] 已獨立安裝 {} v{} 至 {}",
                    outcome.widget_id,
                    outcome.new_version,
                    outcome.installed_dir.display()
                );
            }
        }
        Some("uninstall") => {
            let Some(id) = args.get(2) else {
                bail!("用法: wgt uninstall <widget-id>");
            };
            let user_root = default_user_packages_dir();
            if uninstall_package(id, &user_root)? {
                println!("[OK] 已移除使用者獨立安裝套件: {id}");
            } else {
                println!("[INFO] 在使用者套件目錄找不到: {id}");
            }
        }
        Some("list") => {
            list_packages();
        }
        _ => {
            println!(
                "DeskKit Widget Package CLI (wgt) v{}",
                env!("CARGO_PKG_VERSION")
            );
            println!("可用指令:");
            println!("  wgt new <dir> <id> <name>                         建立獨立小工具開發範本");
            println!(
                "  wgt verify <manifest.toml>                        驗證 Manifest 與設定 Schema"
            );
            println!("  wgt pack <widget.wasm> <output.cwasm>             AOT 預編譯為單一 .cwasm");
            println!(
                "  wgt pack-pkg <wasm> <manifest.toml> <pkg-dir>     打包自包含可安裝套件目錄"
            );
            println!(
                "  wgt install <pkg-dir> [--force]                   獨立安裝或升級小工具套件"
            );
            println!(
                "  wgt upgrade <pkg-dir> [--force]                   獨立升級已安裝套件（驗證 SemVer）"
            );
            println!("  wgt uninstall <widget-id>                         移除使用者獨立安裝套件");
            println!(
                "  wgt list                                          列出全部已發現之小工具套件"
            );
        }
    }
    Ok(())
}

fn verify_manifest(path: &Path) -> Result<()> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("無法讀取 Manifest 檔案: {}", path.display()))?;
    let manifest = WidgetManifest::from_toml_str(&raw)
        .with_context(|| format!("Manifest 驗證失敗: {}", path.display()))?;

    println!(
        "[OK] {} v{} ({} 種尺寸, {} 項遙測權限, {} 項獨立設定, {} 項動作)",
        manifest.widget.id,
        manifest.widget.version,
        manifest.widget.sizes.len(),
        manifest.permissions.telemetry.len(),
        manifest.config.len(),
        manifest.actions.len()
    );
    Ok(())
}

fn pack_aot_component(input: &Path, output: &Path) -> Result<()> {
    let started = Instant::now();
    let wasm_bytes =
        fs::read(input).with_context(|| format!("無法讀取 WASM 元件: {}", input.display()))?;
    let host = WasmComponentHost::new(SandboxLimits::default())
        .context("無法初始化 WASM Component AOT 預編譯引擎")?;
    let cwasm = host
        .precompile_component(&wasm_bytes)
        .context("AOT 預編譯失敗（請確認輸入為 wasm32-wasip2 Component 產物）")?;

    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(output, &cwasm)
        .with_context(|| format!("無法寫入 AOT 產物: {}", output.display()))?;

    println!(
        "[OK] AOT 預編譯完成: {} ({} KiB) -> {} ({} KiB) 耗時 {:.1} ms",
        input.display(),
        wasm_bytes.len() / 1024,
        output.display(),
        cwasm.len() / 1024,
        started.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

fn pack_widget_package(wasm_path: &Path, manifest_path: &Path, out_dir: &Path) -> Result<()> {
    let raw_manifest = fs::read_to_string(manifest_path)
        .with_context(|| format!("無法讀取 Manifest: {}", manifest_path.display()))?;
    let manifest = WidgetManifest::from_toml_str(&raw_manifest)
        .with_context(|| format!("Manifest 驗證失敗: {}", manifest_path.display()))?;

    fs::create_dir_all(out_dir)?;
    let out_manifest = out_dir.join(PACKAGE_MANIFEST_FILE);
    let out_cwasm = out_dir.join(PACKAGE_CWASM_FILE);
    fs::write(&out_manifest, &raw_manifest)?;
    pack_aot_component(wasm_path, &out_cwasm)?;

    println!(
        "[OK] 已打包獨立套件 {} v{} -> {}",
        manifest.widget.id,
        manifest.widget.version,
        out_dir.display()
    );
    Ok(())
}

fn list_packages() {
    let mut dirs = vec![(default_user_packages_dir(), PackageSource::UserInstalled)];
    if let Ok(cwd) = env::current_dir() {
        dirs.push((cwd.join("target").join("packages"), PackageSource::Bundled));
        dirs.push((cwd.join("packages"), PackageSource::Bundled));
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            dirs.push((exe_dir.join("packages"), PackageSource::Bundled));
            if let Some(target_dir) = exe_dir.parent() {
                dirs.push((target_dir.join("packages"), PackageSource::Bundled));
            }
        }
    }
    let reg = PackageRegistry::discover(&dirs);
    if reg.is_empty() {
        println!(
            "尚未發現任何已安裝小工具套件（請先執行 scripts/build-widgets-aot.ps1 或 wgt install）。"
        );
        return;
    }
    println!("已發現 {} 個獨立小工具套件：", reg.len());
    for pkg in reg.all() {
        println!(
            "  - {:<28} v{:<8} [{}]  設定={}  權限={}  ({})",
            pkg.id(),
            pkg.version(),
            pkg.source.label_zh(),
            pkg.manifest.config.len(),
            pkg.manifest.permissions.telemetry.len(),
            pkg.package_dir.display()
        );
    }
}

#[allow(clippy::too_many_lines)]
fn scaffold_widget_project(dir: &Path, widget_id: &str, display_name: &str) -> Result<()> {
    let crate_name = widget_id
        .rsplit('.')
        .next()
        .unwrap_or("custom-widget")
        .replace('_', "-");
    let src_dir = dir.join("src");
    fs::create_dir_all(&src_dir)?;

    let cargo_toml = format!(
        r#"[package]
name = "widget-{crate_name}"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["rlib", "cdylib"]

[features]
default = []
wasm-component = ["deskkit-sdk/wasm-component"]

[dependencies]
deskkit-sdk = {{ path = "../../crates/deskkit-sdk" }}
"#
    );

    let manifest_toml = format!(
        r##"[widget]
id = "{widget_id}"
name = "{display_name}"
version = "0.1.0"
min_host_version = "0.1.0"
sizes = ["small_2x2", "medium_4x2"]
default_size = "small_2x2"
description = "獨立開發與安裝的 DeskKit 小工具套件"
author = "Third-Party Developer"
accent_color = "#0A84FF"

[permissions]
telemetry = []
network_http = []
filesystem = "none"

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 60000

[[config]]
key = "subtitle"
label = "自訂副標文字"
type = "text"
default = "Hello DeskKit"
"##
    );

    let lib_rs = format!(
        r#"//! 獨立開發的 DeskKit 小工具套件：`{widget_id}`。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{{FrameContext, SemanticColor, UiNode, Widget}};

#[derive(Debug)]
pub struct CustomWidget {{
    subtitle: String,
}}

impl Default for CustomWidget {{
    fn default() -> Self {{
        Self {{
            subtitle: "Hello DeskKit".to_string(),
        }}
    }}
}}

impl CustomWidget {{
    fn apply_config(&mut self, config: &str) {{
        for line in config.lines() {{
            if let Some((k, v)) = line.split_once('=') {{
                if k.trim() == "subtitle" {{
                    self.subtitle = v.trim().to_string();
                }}
            }}
        }}
    }}
}}

impl Widget for CustomWidget {{
    fn id(&self) -> &'static str {{
        "{widget_id}"
    }}

    fn on_init(&mut self, config: &str) -> Result<(), String> {{
        self.apply_config(config);
        Ok(())
    }}

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {{
        self.apply_config(config);
        Ok(())
    }}

    fn on_render(&self, _ctx: &FrameContext) -> UiNode {{
        UiNode::VStack {{
            gap: 6.0,
            padding: 16.0,
            children: vec![
                UiNode::Text {{
                    content: "{display_name}".to_string(),
                    size: 13.0,
                    weight: 600,
                    color: SemanticColor::Accent,
                    tabular_nums: false,
                    ellipsis: true,
                }},
                UiNode::Spacer,
                UiNode::text(self.subtitle.clone(), 16.0, false),
            ],
        }}
    }}
}}

deskkit_sdk::export_widget!(CustomWidget);
"#
    );

    fs::write(dir.join("Cargo.toml"), cargo_toml)?;
    fs::write(dir.join(PACKAGE_MANIFEST_FILE), manifest_toml)?;
    fs::write(src_dir.join("lib.rs"), lib_rs)?;

    let out_pkg_hint: PathBuf = PathBuf::from("dist").join(widget_id);
    println!("[OK] 已建立獨立小工具套件範本: {}", dir.display());
    println!("  後續建置與安裝步驟:");
    println!(
        "  1. cargo build --target wasm32-wasip2 --profile release-wasm --features wasm-component"
    );
    println!(
        "  2. wgt pack-pkg <widget.wasm> {}/manifest.toml {}",
        dir.display(),
        out_pkg_hint.display()
    );
    println!("  3. wgt install {}", out_pkg_hint.display());
    Ok(())
}
