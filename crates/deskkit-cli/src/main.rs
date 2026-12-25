//! `wgt` — DeskKit 官方小工具套件開發、打包與獨立安裝/升級 CLI 工具。
//!
//! 支援小工具獨立於主程式的完整生命週期：
//! - `wgt new <dir> <widget-id> <display-name> [--template value|list|clock]`：以範本建立可獨立建置的小工具專案
//! - `wgt check [專案目錄] [--store]`：建置、沙盒、排版、預覽圖與測試一次跑完；`--store` 加上社群倉庫的規則
//! - `wgt preview [專案目錄] [--out <目錄>]`：每個樣式 × 尺寸 × 深淺色各一張圖與一頁總覽
//! - `wgt describe <專案目錄>`：以 JSON 印出清單的內容（社群倉庫的索引產生器使用）
//! - `wgt build [專案目錄] [--install] [--force]`：編譯、AOT 預編譯並打包成 `dist/<widget-id>`，可順便安裝
//! - `wgt verify <manifest.toml>`：驗證 Manifest 語法、權限、獨立設定 Schema 與宿主版本相容性
//! - `wgt pack <widget.wasm> <output.cwasm> [--trust-manifest <manifest.toml>]`：AOT 預編譯為單一 `.cwasm`
//!   （信任紀錄綁定 `.cwasm` 與 Manifest 兩者的 SHA-256）
//! - `wgt pack-pkg <widget.wasm> <manifest.toml> <out-pkg-dir>`：打包套件目錄（`widget.wasm` 供散佈，
//!   另附本機預編譯的 `widget.cwasm` 並記入本機信任紀錄）
//! - `wgt install <pkg-dir> [--force] [--yes]` / `wgt upgrade <pkg-dir> [--force] [--yes]`：從 `widget.wasm`
//!   在本機預編譯後原子化安裝或升級（來源資料夾的 `.cwasm` 一律不使用）。顯示權限說明後，互動式終端機
//!   必須輸入 `y` 才會安裝；非互動環境需 `--yes`，或同時提供兩個 `--expect-*-sha256`（管理中心的呼叫方式），
//!   否則拒絕且不寫入任何檔案
//! - `wgt uninstall <widget-id>`：移除使用者獨立安裝之套件
//! - `wgt list`：列出本機已探索之全部小工具套件與版本
//!
//! 共用選項：`--trust-store <檔案>` 改用指定的本機信任紀錄；`install` 另可用 `--packages-root <目錄>`
//! 指定安裝根目錄（預設 `%LOCALAPPDATA%\DeskKit\packages`），並可用
//! `--expect-manifest-sha256 <雜湊>` / `--expect-wasm-sha256 <雜湊>` 要求來源檔案必須與使用者審閱時相同
//! （管理中心在使用者同意後呼叫 `wgt install` 時一律帶上）。
//!
//! `com.deskkit.` 是官方保留的 ID 前綴：`wgt new` 與 `wgt install` 一律拒絕。

#![forbid(unsafe_code)]

mod check;
mod scaffold;
mod source_scan;
mod store_rules;

use std::env;
use std::fs;
use std::io::{self, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use deskkit_common::archive::{ArchiveLimits, extract_file_to_new_dir, write_zip};
use deskkit_common::package::{
    ExpectedSourceDigests, PACKAGE_CWASM_FILE, PACKAGE_MANIFEST_FILE, PACKAGE_WASM_FILE,
    PackageRegistry, PackageSource, check_installable, default_user_packages_dir,
    install_or_upgrade_package, load_package_dir, load_package_source_dir, uninstall_package,
};
use deskkit_common::trust::{default_local_trust_path, record_local_trust, sha256_hex};
use deskkit_common::{
    WidgetManifest, build_consent_summary, format_consent_summary_text, host_version,
    host_wit_version,
};
use deskkit_runtime::{SandboxLimits, WasmComponentHost};

/// 本機信任紀錄位置（`--trust-store` 可覆寫）。
fn trust_store_path(args: &[String]) -> PathBuf {
    flag_value(args, "--trust-store").map_or_else(default_local_trust_path, PathBuf::from)
}

fn main() -> Result<()> {
    let result = run();
    if let Err(ref err) = result {
        // 給管理中心顯示的中文說明（英文細節仍由下方錯誤鏈輸出，供日誌與除錯）
        if let Some(message) = deskkit_common::user_messages::user_message_for_chain(err.chain()) {
            eprintln!(
                "{}{message}",
                deskkit_common::user_messages::USER_MESSAGE_PREFIX
            );
        }
    }
    result
}

/// `wgt new`：以範本建立專案。
fn new_project(args: &[String]) -> Result<()> {
    let (Some(dir), Some(id), Some(name)) = (args.get(2), args.get(3), args.get(4)) else {
        bail!(
            "用法: wgt new <目錄> <widget-id> <顯示名稱> [--template value|list|clock] [--sdk <DeskKit 原始碼目錄>]"
        );
    };
    let template = scaffold::Template::parse(flag_value(args, "--template").unwrap_or("value"))?;
    let sdk = scaffold::SdkSource::from_args(
        flag_value(args, "--sdk"),
        flag_value(args, "--sdk-git"),
        flag_value(args, "--sdk-tag"),
        env::var_os("DESKKIT_SDK_DIR").map(PathBuf::from),
    )?;
    scaffold::create(Path::new(dir), id, name, template, &sdk)
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("new") => new_project(&args)?,
        Some("build") => {
            let dir = project_arg(&args);
            let pkg_dir = build_widget_project(&dir, &trust_store_path(&args))?;
            if args.iter().any(|a| a == "--install") {
                install_or_upgrade_cli(&pkg_dir, &args)?;
            } else {
                println!("  安裝到本機: wgt install {}", pkg_dir.display());
            }
        }
        Some("check") => {
            let has = |flag: &str| args.iter().any(|a| a == flag);
            let options = check::CheckOptions {
                store: has("--store"),
                official: has("--official"),
                skip_tests: has("--skip-tests"),
                out: flag_value(&args, "--out").map(PathBuf::from),
                app: flag_value(&args, "--app").map(PathBuf::from),
            };
            check::run(&project_arg(&args), &options)?;
        }
        Some("preview") => check::preview(
            &project_arg(&args),
            flag_value(&args, "--out").map(Path::new),
            flag_value(&args, "--app").map(Path::new),
        )?,
        Some("describe") => check::describe(&project_arg(&args))?,
        Some("verify") => {
            let Some(path_str) = args.get(2) else {
                bail!("用法: wgt verify <manifest.toml>");
            };
            verify_manifest(Path::new(path_str))?;
        }
        Some("pack") => {
            let (Some(input_str), Some(output_str)) = (args.get(2), args.get(3)) else {
                bail!(
                    "用法: wgt pack <widget.wasm> <output.cwasm> [--trust-manifest <manifest.toml>]"
                );
            };
            if flag_value(&args, "--trust-id").is_some() {
                bail!(
                    "--trust-id 已移除：信任紀錄現在同時綁定 manifest.toml，請改用 --trust-manifest <manifest.toml>"
                );
            }
            let sha256 = pack_aot_component(Path::new(input_str), Path::new(output_str))?;
            if let Some(manifest_str) = flag_value(&args, "--trust-manifest") {
                let (manifest, manifest_sha256) =
                    read_manifest_with_digest(Path::new(manifest_str))?;
                let id = &manifest.widget.id;
                let trust = trust_store_path(&args);
                record_local_trust(&trust, id, &sha256, &manifest_sha256)
                    .with_context(|| format!("無法寫入本機信任紀錄: {}", trust.display()))?;
                println!("[OK] 已將 {id} 的此份 .cwasm（連同 {manifest_str}）記入本機信任紀錄");
            } else {
                println!(
                    "  注意：此 .cwasm 未記入信任紀錄，DeskKit 不會載入它；要安裝請用 wgt pack-pkg / wgt install"
                );
            }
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
                &trust_store_path(&args),
            )?;
        }
        Some("pack-dkwidget") => pack_dkwidget_cli(&args)?,
        Some("install" | "upgrade") => {
            let Some(pkg_str) = args.get(2) else {
                bail!(
                    "用法: wgt install <pkg-dir|檔案.dkwidget> [--force] [--yes] [--packages-root <目錄>] [--trust-store <檔案>] [--expect-manifest-sha256 <雜湊>] [--expect-wasm-sha256 <雜湊>]"
                );
            };
            install_source_cli(Path::new(pkg_str), &args)?;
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
        _ => print_usage(),
    }
    Ok(())
}

fn print_usage() {
    println!(
        "DeskKit Widget Package CLI (wgt) v{}",
        env!("CARGO_PKG_VERSION")
    );
    println!("可用指令:");
    println!(
        "  wgt new <dir> <id> <name> [--template value|list|clock] 以範本建立可獨立建置的小工具專案"
    );
    println!(
        "  wgt check [專案目錄] [--store] [--skip-tests] [--out <目錄>] 一次跑完全部檢查；--store 加上社群倉庫的規則"
    );
    println!(
        "  wgt preview [專案目錄] [--out <目錄>]              產生每個樣式與尺寸的預覽圖與總覽頁"
    );
    println!("  wgt describe [專案目錄]                           以 JSON 印出清單內容");
    println!(
        "  wgt build [專案目錄] [--install] [--force]        編譯並打包成 dist/<id>（可順便安裝）"
    );
    println!("  wgt verify <manifest.toml>                        驗證 Manifest 與設定 Schema");
    println!("  wgt pack <widget.wasm> <output.cwasm>             AOT 預編譯為單一 .cwasm");
    println!("  wgt pack-pkg <wasm> <manifest.toml> <pkg-dir>     打包可散佈套件（widget.wasm）");
    println!(
        "  wgt pack-dkwidget <pkg-dir> [輸出.dkwidget]       把套件資料夾打包成單一 .dkwidget 檔（雙擊即可安裝）"
    );
    println!(
        "  wgt install <pkg-dir|.dkwidget> [--force] [--yes] 在本機預編譯並安裝或升級小工具套件（需輸入 y 同意）"
    );
    println!(
        "  wgt upgrade <pkg-dir> [--force] [--yes]           獨立升級已安裝套件（驗證 SemVer）"
    );
    println!("  wgt uninstall <widget-id>                         移除使用者獨立安裝套件");
    println!("  wgt list                                          列出全部已發現之小工具套件");
    println!(
        "  共用選項: --trust-store <檔案>（本機信任紀錄）；install 另有 --packages-root <目錄>"
    );
    println!(
        "  install 安全選項: --expect-manifest-sha256 <雜湊> --expect-wasm-sha256 <雜湊>（內容與審閱時不同即拒絕）"
    );
    println!(
        "  install 同意: 互動式終端機需輸入 y；非互動環境需 --yes 或同時提供上述兩個雜湊，否則不安裝"
    );
    println!("  注意: com.deskkit. 為官方保留的 ID 前綴，第三方套件不得使用");
}

/// 從命令列讀出使用者審閱時的來源檔案指紋（未提供的欄位不檢查）。
fn expected_digests_from_args(args: &[String]) -> ExpectedSourceDigests {
    ExpectedSourceDigests {
        manifest_sha256: flag_value(args, "--expect-manifest-sha256").map(str::to_string),
        wasm_sha256: flag_value(args, "--expect-wasm-sha256").map(str::to_string),
    }
}

fn install_or_upgrade_cli(pkg_dir: &Path, args: &[String]) -> Result<()> {
    install_or_upgrade_cli_with(pkg_dir, args, io::stdin().is_terminal(), &mut || {
        let mut answer = String::new();
        io::stdin().read_line(&mut answer).map(|_| answer)
    })
}

/// 安裝前的使用者同意：
/// - `--yes`：使用者已在別處同意（腳本）；
/// - 同時提供 `--expect-manifest-sha256` 與 `--expect-wasm-sha256`：呼叫端（DeskKit 管理中心）已讓使用者
///   審閱並同意這兩個檔案的內容，安裝時再比對；
/// - 互動式終端機：顯示權限說明後必須輸入 `y`；
/// - 其他（非互動且未提供上述任何一種）：拒絕，且不寫入任何檔案。
fn confirm_install_consent(
    args: &[String],
    interactive: bool,
    read_answer: &mut dyn FnMut() -> io::Result<String>,
) -> Result<()> {
    let has_flag = |name: &str| args.iter().any(|a| a == name);
    if has_flag("--yes") {
        return Ok(());
    }
    let expected = expected_digests_from_args(args);
    if expected.manifest_sha256.is_some() && expected.wasm_sha256.is_some() {
        return Ok(());
    }
    if !interactive {
        bail!(
            "非互動模式安裝需要明確同意：請加上 --yes，或同時提供 --expect-manifest-sha256 與 --expect-wasm-sha256（未寫入任何檔案）"
        );
    }
    print!("確定要安裝並授予上述權限嗎？輸入 y 確認，其他任何輸入取消：");
    let _ = io::stdout().flush();
    let answer = read_answer().context("無法讀取確認輸入")?;
    if matches!(answer.trim(), "y" | "Y" | "yes" | "YES" | "Yes") {
        Ok(())
    } else {
        bail!("已取消安裝（未寫入任何檔案）");
    }
}

fn install_or_upgrade_cli_with(
    pkg_dir: &Path,
    args: &[String],
    interactive: bool,
    read_answer: &mut dyn FnMut() -> io::Result<String>,
) -> Result<()> {
    let force = args.iter().any(|a| a == "--force");
    let expected = expected_digests_from_args(args);
    let candidate = load_package_source_dir(pkg_dir)
        .with_context(|| format!("候選套件驗證失敗: {}", pkg_dir.display()))?;
    check_installable(&candidate).with_context(|| format!("拒絕安裝: {}", pkg_dir.display()))?;
    let user_root =
        flag_value(args, "--packages-root").map_or_else(default_user_packages_dir, PathBuf::from);
    // 升級時與已安裝版本比較，標出新增的權限（與管理中心同意面板同一份資料）
    let installed = load_package_dir(
        &user_root.join(&candidate.manifest.widget.id),
        PackageSource::UserInstalled,
    )
    .ok();
    let summary =
        build_consent_summary(&candidate.manifest, installed.as_ref().map(|p| &p.manifest));
    println!("[權限審核]\n{}\n", format_consent_summary_text(&summary));
    confirm_install_consent(args, interactive, read_answer)?;
    let trust = trust_store_path(args);
    let host = WasmComponentHost::new(SandboxLimits::default())
        .context("無法初始化 WASM Component AOT 預編譯引擎")?;
    let precompile = |wasm: &[u8]| host.precompile_component(wasm).map_err(|e| e.to_string());
    let outcome =
        install_or_upgrade_package(pkg_dir, &user_root, &trust, force, &expected, &precompile)
            .with_context(|| format!("安裝/升級套件失敗: {}", pkg_dir.display()))?;
    println!(
        "[OK] 已在本機從 {PACKAGE_WASM_FILE} 預編譯，SHA-256 {} 已記入 {}",
        outcome.cwasm_sha256,
        trust.display()
    );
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
    Ok(())
}

fn verify_manifest(path: &Path) -> Result<()> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("無法讀取 Manifest 檔案: {}", path.display()))?;
    let manifest = WidgetManifest::from_toml_str(&raw)
        .with_context(|| format!("Manifest 驗證失敗: {}", path.display()))?;

    manifest
        .check_host_compatibility()
        .with_context(|| format!("Manifest 與此版 DeskKit 不相容: {}", path.display()))?;
    if manifest.widget.wit_version.is_none() {
        println!(
            "[提醒] 未填 widget.wit_version，視為 {}；建議填入 wit_version = \"{}\"",
            deskkit_common::LEGACY_WIT_VERSION,
            host_wit_version()
        );
    }

    println!(
        "[OK] {} v{} ({} 種尺寸, {} 項遙測權限, {} 項宿主動作權限, {} 項獨立設定, {} 項動作；需要 DeskKit ≥ {}，WIT {}；目前宿主 {}、WIT {})",
        manifest.widget.id,
        manifest.widget.version,
        manifest.widget.sizes.len(),
        manifest.permissions.telemetry.len(),
        manifest.permissions.host_actions.len(),
        manifest.config.len(),
        manifest.actions.len(),
        manifest.widget.min_host_version,
        manifest.effective_wit_version(),
        host_version(),
        host_wit_version()
    );
    Ok(())
}

/// 讀取並驗證 Manifest，回傳解析結果與原始位元組的 SHA-256（信任紀錄綁定用）。
fn read_manifest_with_digest(path: &Path) -> Result<(WidgetManifest, String)> {
    let raw = fs::read(path).with_context(|| format!("無法讀取 Manifest: {}", path.display()))?;
    let text = std::str::from_utf8(&raw)
        .with_context(|| format!("Manifest 不是 UTF-8: {}", path.display()))?;
    let manifest = WidgetManifest::from_toml_str(text)
        .with_context(|| format!("Manifest 驗證失敗: {}", path.display()))?;
    Ok((manifest, sha256_hex(&raw)))
}

/// AOT 預編譯單一元件；回傳輸出 `.cwasm` 的 SHA-256。
fn pack_aot_component(input: &Path, output: &Path) -> Result<String> {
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
    Ok(sha256_hex(&cwasm))
}

/// 打包套件目錄：`manifest.toml` + `widget.wasm`（散佈用）+ 本機預編譯的 `widget.cwasm`。
///
/// `widget.cwasm` 是在這台電腦從 `widget.wasm` 編譯出來的，因此記入本機信任紀錄，
/// 讓開發中的 `target\packages` 可直接由宿主載入；別台電腦安裝這個資料夾時會忽略它並重新編譯。
fn pack_widget_package(
    wasm_path: &Path,
    manifest_path: &Path,
    out_dir: &Path,
    trust_store: &Path,
) -> Result<()> {
    let (manifest, manifest_sha256) = read_manifest_with_digest(manifest_path)?;

    fs::create_dir_all(out_dir)?;
    let out_manifest = out_dir.join(PACKAGE_MANIFEST_FILE);
    let portable_component = out_dir.join(PACKAGE_WASM_FILE);
    let out_cwasm = out_dir.join(PACKAGE_CWASM_FILE);
    // 逐位元組複製 Manifest：信任紀錄綁定的是這份檔案的 SHA-256
    fs::copy(manifest_path, &out_manifest)
        .with_context(|| format!("無法複製 Manifest: {}", manifest_path.display()))?;
    if sha256_hex(&fs::read(&out_manifest)?) != manifest_sha256 {
        bail!("Manifest 在打包期間被修改: {}", manifest_path.display());
    }
    fs::copy(wasm_path, &portable_component)
        .with_context(|| format!("無法複製 WASM 元件: {}", wasm_path.display()))?;
    let sha256 = pack_aot_component(wasm_path, &out_cwasm)?;
    record_local_trust(trust_store, &manifest.widget.id, &sha256, &manifest_sha256)
        .with_context(|| format!("無法寫入本機信任紀錄: {}", trust_store.display()))?;

    println!(
        "[OK] 已打包獨立套件 {} v{} -> {}（散佈時交出整個資料夾；對方安裝時會從 {PACKAGE_WASM_FILE} 重新編譯）",
        manifest.widget.id,
        manifest.widget.version,
        out_dir.display()
    );
    Ok(())
}

/// `wgt pack-dkwidget <pkg-dir> [輸出.dkwidget]`
fn pack_dkwidget_cli(args: &[String]) -> Result<()> {
    let Some(pkg_str) = args.get(2) else {
        bail!("用法: wgt pack-dkwidget <pkg-dir> [輸出.dkwidget]");
    };
    let out = args
        .get(3)
        .filter(|a| !a.starts_with("--"))
        .map(PathBuf::from);
    let written = pack_dkwidget(Path::new(pkg_str), out.as_deref())?;
    println!(
        "[OK] 已產生單檔套件 {}（使用者可雙擊或拖到管理中心安裝）",
        written.display()
    );
    Ok(())
}

/// `wgt install` 的來源可以是套件資料夾或 `.dkwidget` 檔（先解到暫存資料夾，結束後刪除）。
fn install_source_cli(source: &Path, args: &[String]) -> Result<()> {
    if !source.is_file() {
        return install_or_upgrade_cli(source, args);
    }
    let staged = unpack_dkwidget(source)?;
    let result = install_or_upgrade_cli(&staged, args);
    let _ = fs::remove_dir_all(&staged);
    result
}

/// 單檔套件的副檔名。
const DKWIDGET_EXTENSION: &str = "dkwidget";

/// 把套件資料夾（`manifest.toml` + `widget.wasm`）打包成 `.dkwidget`（`FP-33`）。
///
/// 只放這兩個檔案：`widget.cwasm` 是本機原生碼，安裝端一律重新編譯；Manifest 逐位元組放入，
/// 使用者在同意面板看到的雜湊與作者這份相同。未指定輸出時寫到目前目錄的 `<id>-<版本>.dkwidget`。
fn pack_dkwidget(pkg_dir: &Path, out: Option<&Path>) -> Result<PathBuf> {
    let source = load_package_source_dir(pkg_dir)
        .with_context(|| format!("套件驗證失敗: {}", pkg_dir.display()))?;
    let wasm = fs::read(&source.wasm_path)
        .with_context(|| format!("無法讀取 {}", source.wasm_path.display()))?;
    let limits = ArchiveLimits::WIDGET_PACKAGE;
    if wasm.len() as u64 > limits.max_file_bytes {
        bail!(
            "{PACKAGE_WASM_FILE} 超過單檔套件上限（{} MiB）",
            limits.max_file_bytes / (1024 * 1024)
        );
    }
    let zip = write_zip(&[
        (PACKAGE_MANIFEST_FILE, source.manifest_raw.as_bytes()),
        (PACKAGE_WASM_FILE, &wasm),
    ])
    .context("無法產生 .dkwidget")?;
    if zip.len() as u64 > limits.max_archive_bytes {
        bail!("產生的 .dkwidget 超過安裝端的大小上限");
    }
    let out = out.map_or_else(
        || {
            PathBuf::from(format!(
                "{}-{}.{DKWIDGET_EXTENSION}",
                source.manifest.widget.id, source.manifest.widget.version
            ))
        },
        Path::to_path_buf,
    );
    let is_dkwidget = out
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(DKWIDGET_EXTENSION));
    if !is_dkwidget {
        bail!(
            "輸出檔名必須以 .{DKWIDGET_EXTENSION} 結尾: {}",
            out.display()
        );
    }
    fs::write(&out, &zip).with_context(|| format!("無法寫入 {}", out.display()))?;
    Ok(out)
}

/// 把 `.dkwidget` 以與管理中心相同的限制解到全新的暫存資料夾（呼叫端負責刪除）。
fn unpack_dkwidget(file: &Path) -> Result<PathBuf> {
    let is_dkwidget = file
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(DKWIDGET_EXTENSION));
    if !is_dkwidget {
        bail!(
            "只能安裝 .{DKWIDGET_EXTENSION} 檔或套件資料夾: {}",
            file.display()
        );
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = env::temp_dir().join(format!("wgt-dkwidget-{}-{nanos:x}", std::process::id()));
    let entries = extract_file_to_new_dir(file, &dir, &ArchiveLimits::WIDGET_PACKAGE)
        .with_context(|| format!("拒絕不安全或損毀的套件檔: {}", file.display()))?;
    let unexpected = entries
        .iter()
        .find(|e| e.is_dir || (e.path != PACKAGE_MANIFEST_FILE && e.path != PACKAGE_WASM_FILE));
    if let Some(extra) = unexpected {
        let _ = fs::remove_dir_all(&dir);
        bail!(
            "套件檔只能包含 manifest.toml 與 widget.wasm，卻含有「{}」",
            extra.path
        );
    }
    Ok(dir)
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
    for rejected in reg.rejected() {
        println!(
            "  ! {:<28} 已略過（{}）：{}",
            rejected.widget_id,
            rejected.package_dir.display(),
            rejected.reason
        );
    }
}

/// 取出 `--flag <值>` 形式的參數值。
fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

/// 專案目錄參數；省略時是目前目錄。
fn project_arg(args: &[String]) -> PathBuf {
    args.get(2)
        .filter(|a| !a.starts_with("--"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
}

/// 讀出專案 Cargo.toml 的套件名稱（`[package]` 區段的 `name`）。
fn cargo_package_name(cargo_toml: &str) -> Option<String> {
    let mut in_package = false;
    for line in cargo_toml.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            if key.trim() == "name" {
                return Some(value.trim().trim_matches('"').to_string());
            }
        }
    }
    None
}

/// 專案的 cargo 輸出目錄（由 cargo 回答：工作區成員、`CARGO_TARGET_DIR` 與 cargo 設定都算在內）。
fn project_target_dir(project: &Path) -> Result<PathBuf> {
    let output = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(project)
        .output()
        .context("無法執行 cargo（請確認已安裝 Rust 工具鏈）")?;
    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).with_context(|| {
            format!(
                "cargo 讀不懂這個專案: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )
        })?;
    metadata["target_directory"]
        .as_str()
        .map(PathBuf::from)
        .context("cargo metadata 沒有回報輸出目錄")
}

/// 編譯小工具專案為 WASM Component、AOT 預編譯並打包成 `<專案>/dist/<widget-id>`；回傳套件目錄。
fn build_widget_project(project: &Path, trust_store: &Path) -> Result<PathBuf> {
    let manifest_path = project.join(PACKAGE_MANIFEST_FILE);
    if !manifest_path.is_file() {
        bail!(
            "{} 不是小工具專案（找不到 {PACKAGE_MANIFEST_FILE}）",
            project.display()
        );
    }
    let (manifest, _) = read_manifest_with_digest(&manifest_path)?;
    let pkg_dir = project.join("dist").join(&manifest.widget.id);
    build_package(project, &pkg_dir, trust_store, false)?;
    Ok(pkg_dir)
}

/// 編譯專案並把套件放到 `pkg_dir`。`locked`：`Cargo.lock` 必須存在而且不必更新。
fn build_package(project: &Path, pkg_dir: &Path, trust_store: &Path, locked: bool) -> Result<()> {
    let manifest_path = project.join(PACKAGE_MANIFEST_FILE);
    let cargo_toml = fs::read_to_string(project.join("Cargo.toml"))
        .with_context(|| format!("{} 找不到 Cargo.toml", project.display()))?;
    let Some(package) = cargo_package_name(&cargo_toml) else {
        bail!("{} 的 Cargo.toml 沒有 [package] name", project.display());
    };

    println!("[1/2] 編譯 {package} 至 wasm32-wasip2 ...");
    let status = Command::new("cargo")
        .args([
            "build",
            "--release",
            "--target",
            "wasm32-wasip2",
            "--features",
            "wasm-component",
        ])
        .args(locked.then_some("--locked"))
        .current_dir(project)
        .status()
        .context("無法執行 cargo（請確認已安裝 Rust 工具鏈）")?;
    if !status.success() {
        bail!(
            "cargo build 失敗。若錯誤訊息提到找不到 wasm32-wasip2，請先執行: rustup target add wasm32-wasip2"
        );
    }

    let wasm = project_target_dir(project)?
        .join("wasm32-wasip2")
        .join("release")
        .join(format!("{}.wasm", package.replace('-', "_")));
    if !wasm.is_file() {
        bail!(
            "編譯成功但找不到 {}（Cargo.toml 的 [lib] crate-type 需包含 \"cdylib\"）",
            wasm.display()
        );
    }
    println!("[2/2] AOT 預編譯並打包 ...");
    pack_widget_package(&wasm, &manifest_path, pkg_dir, trust_store)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_package_name_only_from_the_package_section() {
        let toml =
            "[lib]\nname = \"other\"\n\n[package]\nname = \"widget-hello\"\nversion = \"0.1.0\"\n";
        assert_eq!(cargo_package_name(toml).as_deref(), Some("widget-hello"));
        assert_eq!(cargo_package_name("[lib]\nname = \"x\"\n"), None);
    }

    #[test]
    fn flag_value_returns_the_following_argument() {
        let args: Vec<String> = ["wgt", "new", "d", "id", "n", "--sdk", "C:/deskkit"]
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(flag_value(&args, "--sdk"), Some("C:/deskkit"));
        assert_eq!(flag_value(&args, "--force"), None);
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(ToString::to_string).collect()
    }

    fn write_source_package(dir: &Path, id: &str) {
        fs::create_dir_all(dir).expect("mkdir");
        let wit = host_wit_version();
        let manifest = format!(
            "[widget]\nid = \"{id}\"\nname = \"T\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nwit_version = \"{wit}\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[permissions]\ntelemetry = []\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 60000\n"
        );
        fs::write(dir.join(PACKAGE_MANIFEST_FILE), manifest).expect("manifest");
        fs::write(dir.join(PACKAGE_WASM_FILE), b"reviewed bytes").expect("wasm");
    }

    #[test]
    fn dkwidget_pack_unpack_round_trip_keeps_bytes_and_drops_native_code() {
        let root = env::temp_dir().join(format!("wgt-dkwidget-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let pkg = root.join("pkg");
        write_source_package(&pkg, "com.example.roundtrip");
        fs::write(pkg.join(PACKAGE_CWASM_FILE), b"native code").expect("cwasm");
        let out = root.join("hello.dkwidget");
        assert_eq!(pack_dkwidget(&pkg, Some(&out)).expect("pack"), out);
        let unpacked = unpack_dkwidget(&out).expect("unpack");
        for name in [PACKAGE_MANIFEST_FILE, PACKAGE_WASM_FILE] {
            assert_eq!(
                fs::read(unpacked.join(name)).expect("read"),
                fs::read(pkg.join(name)).expect("read"),
                "{name}"
            );
        }
        assert!(
            !unpacked.join(PACKAGE_CWASM_FILE).exists(),
            "native code never packed"
        );
        let reloaded = load_package_source_dir(&unpacked).expect("valid package");
        assert_eq!(reloaded.manifest.widget.id, "com.example.roundtrip");
        // 錯誤的輸出副檔名、含額外檔案的套件檔都拒絕
        assert!(pack_dkwidget(&pkg, Some(&root.join("x.zip"))).is_err());
        let extra = root.join("extra.dkwidget");
        fs::write(
            &extra,
            write_zip(&[
                (PACKAGE_MANIFEST_FILE, b"x".as_slice()),
                (PACKAGE_WASM_FILE, b"x".as_slice()),
                ("run.bat", b"x".as_slice()),
            ])
            .expect("zip"),
        )
        .expect("write");
        assert!(unpack_dkwidget(&extra).is_err());
        let _ = fs::remove_dir_all(&unpacked);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_expected_digest_flags() {
        let a = args(&[
            "wgt",
            "install",
            "C:/pkg",
            "--expect-manifest-sha256",
            "AA",
            "--expect-wasm-sha256",
            "bb",
        ]);
        let expected = expected_digests_from_args(&a);
        assert_eq!(expected.manifest_sha256.as_deref(), Some("AA"));
        assert_eq!(expected.wasm_sha256.as_deref(), Some("bb"));
        assert_eq!(
            expected_digests_from_args(&args(&["wgt", "install", "C:/pkg"])),
            ExpectedSourceDigests::default()
        );
    }

    #[test]
    fn install_cli_rejects_reserved_ids_and_swapped_files() {
        let root = env::temp_dir().join(format!("wgt-install-reject-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let packages = root.join("packages");
        let trust = root.join("trust.sha256");
        let common = |pkg: &Path| {
            args(&[
                "wgt",
                "install",
                &pkg.display().to_string(),
                "--packages-root",
                &packages.display().to_string(),
                "--trust-store",
                &trust.display().to_string(),
            ])
        };

        let mut never_asked = || -> io::Result<String> { Err(io::Error::other("must not prompt")) };

        let official = root.join("official");
        write_source_package(&official, "com.deskkit.calendar");
        let err =
            install_or_upgrade_cli_with(&official, &common(&official), false, &mut never_asked)
                .expect_err("reserved");
        assert!(format!("{err:#}").contains("reserved for official DeskKit widgets"));

        // 審閱後 widget.wasm 被替換：指紋不符，拒絕且不寫入任何東西
        let third = root.join("third");
        write_source_package(&third, "com.example.tool");
        let mut a = common(&third);
        a.extend(args(&[
            "--yes",
            "--expect-wasm-sha256",
            &sha256_hex(b"different bytes than reviewed"),
        ]));
        let err = install_or_upgrade_cli_with(&third, &a, false, &mut never_asked)
            .expect_err("digest mismatch");
        assert!(format!("{err:#}").contains("changed after it was reviewed"));
        assert!(!packages.join("com.example.tool").exists());
        assert!(!trust.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_cli_requires_explicit_consent() {
        let root = env::temp_dir().join(format!("wgt-install-consent-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let packages = root.join("packages");
        let trust = root.join("trust.sha256");
        let pkg = root.join("src");
        write_source_package(&pkg, "com.example.consent");
        let base = args(&[
            "wgt",
            "install",
            &pkg.display().to_string(),
            "--packages-root",
            &packages.display().to_string(),
            "--trust-store",
            &trust.display().to_string(),
        ]);
        let nothing_written = || !packages.exists() && !trust.exists();

        // 非互動、沒有 --yes、沒有兩個雜湊：拒絕，且不建立安裝目錄或信任紀錄
        let mut never_asked = || -> io::Result<String> { Err(io::Error::other("must not prompt")) };
        let err = install_or_upgrade_cli_with(&pkg, &base, false, &mut never_asked)
            .expect_err("non-interactive without consent");
        assert!(format!("{err:#}").contains("--yes"));
        assert!(nothing_written());
        // 只有其中一個雜湊也不算同意
        let mut one_digest = base.clone();
        one_digest.extend(args(&["--expect-manifest-sha256", &sha256_hex(b"x")]));
        assert!(install_or_upgrade_cli_with(&pkg, &one_digest, false, &mut never_asked).is_err());
        assert!(nothing_written());

        // 互動式：輸入 n（或直接 Enter）取消
        for answer in ["n\n", "\n", "yes please\n"] {
            let mut reply = || Ok(answer.to_string());
            let err =
                install_or_upgrade_cli_with(&pkg, &base, true, &mut reply).expect_err("declined");
            assert!(format!("{err:#}").contains("已取消"), "{answer:?}");
            assert!(nothing_written());
        }

        // 同意的三種方式都會通過同意這一關（之後才進入編譯；假的 widget.wasm 在編譯時失敗，
        // 所以這裡只確認錯誤不是「需要同意」）
        let mut reply_y = || Ok("y\r\n".to_string());
        let mut yes = base.clone();
        yes.push("--yes".into());
        let mut digests = base.clone();
        digests.extend(args(&[
            "--expect-manifest-sha256",
            &sha256_hex(&fs::read(pkg.join(PACKAGE_MANIFEST_FILE)).expect("m")),
            "--expect-wasm-sha256",
            &sha256_hex(b"reviewed bytes"),
        ]));
        for (a, interactive) in [(&base, true), (&yes, false), (&digests, false)] {
            let err = install_or_upgrade_cli_with(&pkg, a, interactive, &mut reply_y)
                .expect_err("fake wasm cannot be precompiled");
            let text = format!("{err:#}");
            assert!(
                !text.contains("--yes") && !text.contains("已取消"),
                "{text}"
            );
        }
        let _ = fs::remove_dir_all(&root);
    }
}
