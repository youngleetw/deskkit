//! 把圖示、版本資訊與應用程式資訊清單（PerMonitorV2 DPI、Common Controls v6、supportedOS）
//! 編入 `deskkit-app.exe`。
//!
//! 直接呼叫 Windows SDK 的 `rc.exe` 產生 `.res` 並交給連結器，不需要額外的 crate（可離線建置）。
//! 找不到 `rc.exe` 時：除錯建置只發出警告（主程式仍可執行，只是沒有圖示）；release 建置視為錯誤，
//! 避免發行一個沒有資訊清單的主程式。可用環境變數 `RC` 指定 `rc.exe` 的完整路徑。

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/deskkit.ico");
    println!("cargo:rerun-if-changed=assets/deskkit-app.manifest");
    println!("cargo:rerun-if-env-changed=RC");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }
    let release = env::var("PROFILE").is_ok_and(|p| p == "release");
    if let Err(message) = embed_resources() {
        if release {
            eprintln!("deskkit-app: 無法內嵌圖示與資訊清單：{message}");
            std::process::exit(1);
        }
        println!("cargo:warning=deskkit-app: 未內嵌圖示與資訊清單（{message}）");
    }
}

fn embed_resources() -> Result<(), String> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").map_err(|e| e.to_string())?);
    let out_dir = PathBuf::from(env::var("OUT_DIR").map_err(|e| e.to_string())?);
    let assets = manifest_dir.join("assets");
    let icon = assets.join("deskkit.ico");
    let app_manifest = assets.join("deskkit-app.manifest");
    for required in [&icon, &app_manifest] {
        if !required.is_file() {
            return Err(format!("找不到 {}", required.display()));
        }
    }

    let version = env::var("CARGO_PKG_VERSION").map_err(|e| e.to_string())?;
    let rc_path = out_dir.join("deskkit-app.rc");
    let res_path = out_dir.join("deskkit-app.res");
    fs::write(&rc_path, render_rc(&version, &icon, &app_manifest))
        .map_err(|e| format!("寫入 {}: {e}", rc_path.display()))?;

    let rc_exe = find_rc_exe().ok_or("找不到 Windows SDK 的 rc.exe（可用環境變數 RC 指定）")?;
    let output = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .output()
        .map_err(|e| format!("執行 {}: {e}", rc_exe.display()))?;
    if !output.status.success() {
        return Err(format!(
            "rc.exe 失敗：{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    // MSVC 連結器直接接受 .res 輸入
    println!("cargo:rustc-link-arg-bins={}", res_path.display());
    Ok(())
}

/// 把 `0.1.0`（可含 `-beta.1` 等後綴）轉成 `0,1,0,0`。
fn numeric_version(version: &str) -> String {
    let core = version.split(['-', '+']).next().unwrap_or_default();
    let mut parts: Vec<u16> = core
        .split('.')
        .map(|p| p.parse::<u16>().unwrap_or(0))
        .collect();
    parts.resize(4, 0);
    parts
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

fn rc_path_literal(path: &Path) -> String {
    path.display().to_string().replace('\\', "\\\\")
}

fn render_rc(version: &str, icon: &Path, app_manifest: &Path) -> String {
    let numeric = numeric_version(version);
    let icon = rc_path_literal(icon);
    let app_manifest = rc_path_literal(app_manifest);
    // 不 #include <winver.h>：常數以數值寫出（VOS_NT_WINDOWS32 = 0x40004、VFT_APP = 1、
    // RT_MANIFEST = 24、CREATEPROCESS_MANIFEST_RESOURCE_ID = 1），不需要 SDK 的 include 路徑。
    format!(
        r#"#pragma code_page(65001)
1 ICON "{icon}"
1 24 "{app_manifest}"
1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040404b0"
        BEGIN
            VALUE "CompanyName", "DeskKit Contributors"
            VALUE "FileDescription", "DeskKit"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "deskkit-app"
            VALUE "LegalCopyright", "MIT OR Apache-2.0"
            VALUE "OriginalFilename", "deskkit-app.exe"
            VALUE "ProductName", "DeskKit"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0404, 1200
    END
END
"#
    )
}

/// 依序找：環境變數 `RC`、`PATH` 上的 `rc.exe`、Windows 10/11 SDK 最新版本的 x64 `rc.exe`。
fn find_rc_exe() -> Option<PathBuf> {
    if let Some(explicit) = env::var_os("RC").map(PathBuf::from) {
        if explicit.is_file() {
            return Some(explicit);
        }
    }
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let kits_root = env::var_os("ProgramFiles(x86)")
        .map_or_else(|| PathBuf::from(r"C:\Program Files (x86)"), PathBuf::from)
        .join("Windows Kits")
        .join("10")
        .join("bin");
    let host_dir = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let mut versions: Vec<PathBuf> = fs::read_dir(&kits_root)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|p| p.join(host_dir).join("rc.exe").is_file())
        .collect();
    // 版本目錄名如 10.0.26100.0：依數值排序取最新
    versions.sort_by_key(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .map(|n| {
                n.split('.')
                    .map(|part| part.parse::<u32>().unwrap_or(0))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    versions.pop().map(|p| p.join(host_dir).join("rc.exe"))
}
