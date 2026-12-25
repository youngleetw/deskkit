//! `wgt check` 與 `wgt preview`：作者送出前與社群倉庫 CI 用的同一套檢查。
//!
//! 順序：清單 →（`--store`）倉庫的靜態規則 → 從原始碼建置 → 大小 → 在沙盒執行 → 排版 → 預覽圖 → 測試。
//! 靜態規則沒過就不建置：建置會執行 `cargo`，而規則正是用來保證建置時沒有作者的程式會執行。
//! 測試是唯一會在這台電腦直接執行作者程式的一步，所以排在最後，`--skip-tests` 可以略過。
//!
//! 沙盒、排版與預覽圖由 `deskkit-app` 負責（繪圖在那裡）。子程序的 `LOCALAPPDATA` 指向暫存資料夾，
//! 並使用只含這個套件的信任紀錄：不讀也不寫使用者的 `DeskKit` 資料。

#![forbid(unsafe_code)]

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use deskkit_common::archive::write_zip;
use deskkit_common::package::{PACKAGE_MANIFEST_FILE, PACKAGE_WASM_FILE};
use deskkit_common::store_listing::{
    MAX_STORE_FILE_BYTES, PREVIEW_THEMES, listed_styles, preview_file_name, size_key,
};
use deskkit_common::{WidgetManifest, host_version, host_wit_version};

use crate::store_rules::{self, Finding, Outcome, Problem, StoreRules};

/// `previews.zip` 的限制（設計 3.2，與 `DeskKit` 端相同）。
const MAX_PREVIEW_FILES: usize = 224;
const MAX_PREVIEW_BYTES: u64 = 1024 * 1024;
const MAX_PREVIEWS_UNPACKED_BYTES: u64 = 4 * 1024 * 1024;
/// 錯誤訊息最多附上子程序輸出的幾行。
const SHOWN_LINES: usize = 12;

/// `wgt check` 的選項。
#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct CheckOptions {
    /// 加上社群倉庫的規則
    pub store: bool,
    /// 官方小工具：允許官方保留的 ID 前綴
    pub official: bool,
    /// 不執行 `cargo test`
    pub skip_tests: bool,
    /// 把套件與預覽圖留在這個資料夾
    pub out: Option<PathBuf>,
    /// `deskkit-app.exe` 的位置
    pub app: Option<PathBuf>,
}

/// 暫存資料夾；結束時刪除。
struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = env::temp_dir().join(format!("wgt-check-{}-{nanos:x}", std::process::id()));
        fs::create_dir_all(&dir).with_context(|| format!("無法建立 {}", dir.display()))?;
        Ok(Self(dir))
    }

    fn trust(&self) -> PathBuf {
        self.0.join("trust.sha256")
    }

    /// 只放這一個套件的資料夾。
    fn packages(&self) -> PathBuf {
        self.0.join("packages")
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 邊檢查邊印出結果。
#[derive(Default)]
struct Report {
    passed: usize,
    failed: usize,
    skipped: usize,
}

impl Report {
    fn add(&mut self, finding: &Finding) {
        match finding.outcome {
            Outcome::Pass(_) => self.passed += 1,
            Outcome::Skip(_) => self.skipped += 1,
            Outcome::Fail(_) => self.failed += 1,
        }
        println!("{}", finding.text());
    }

    fn pass(&mut self, rule: &'static str, note: impl Into<String>) {
        self.add(&Finding {
            rule,
            outcome: Outcome::Pass(note.into()),
        });
    }

    fn fail(&mut self, rule: &'static str, what: impl Into<String>, fix: impl Into<String>) {
        self.add(&Finding {
            rule,
            outcome: Outcome::Fail(vec![Problem::new(what, fix)]),
        });
    }

    fn skip(&mut self, rule: &'static str, why: &str) {
        self.add(&Finding {
            rule,
            outcome: Outcome::Skip(why.to_string()),
        });
    }

    fn finish(&self) -> Result<()> {
        println!(
            "\n通過 {} 項，不通過 {} 項，略過 {} 項",
            self.passed, self.failed, self.skipped
        );
        if self.failed > 0 {
            bail!("檢查沒有通過，請依上面的「修法」修改後再執行一次");
        }
        Ok(())
    }
}

/// 執行 `wgt check`。
///
/// # Errors
/// 有任何一項沒過，或檢查本身無法執行時回傳錯誤。
pub fn run(project: &Path, options: &CheckOptions) -> Result<()> {
    let mut report = Report::default();
    println!("檢查 {}\n", project.display());
    let Some(manifest) = check_manifest(project, &mut report) else {
        return report.finish();
    };
    if options.store {
        let rules = StoreRules::find(project)?;
        if rules.root.is_none() {
            println!("（不在倉庫裡：使用這一版 wgt 內建的允許名單）");
        }
        for finding in store_rules::check(project, &manifest, &rules, options.official) {
            report.add(&finding);
        }
        if report.failed > 0 {
            report.skip("建置與執行", "先修好上面的問題");
            return report.finish();
        }
    }

    let app = find_app(options.app.as_deref())?;
    let work = Workspace::new()?;
    let pkg_dir = work.packages().join(&manifest.widget.id);
    println!();
    if let Err(err) = crate::build_package(project, &pkg_dir, &work.trust(), options.store) {
        report.fail(
            "建置",
            format!("{err:#}"),
            "先讓 wgt build 成功；錯誤的細節在上面 cargo 的輸出",
        );
        return report.finish();
    }
    println!();
    report.pass("建置", "");

    let package = check_size(&pkg_dir, &mut report)?;
    check_sandbox(&app, &work, &mut report)?;
    check_layout(&app, &work, &mut report)?;
    let previews = check_previews(&app, &work, &manifest, options.store, &mut report)?;
    if let (Some(out), Some(previews)) = (&options.out, previews) {
        write_outputs(out, &manifest, &package, &previews)?;
    }
    if options.skip_tests {
        report.skip("測試", "指定了 --skip-tests");
    } else {
        check_tests(project, options.store, &mut report)?;
    }
    report.finish()
}

/// 執行 `wgt preview`：只建置並產生預覽圖與總覽頁。
///
/// # Errors
/// 清單不合規、建置失敗或無法產生圖片時回傳錯誤。
pub fn preview(project: &Path, out: Option<&Path>, app: Option<&Path>) -> Result<()> {
    let manifest = read_manifest(project).map_err(|p| anyhow::anyhow!("{}", p.what))?;
    let app = find_app(app)?;
    let work = Workspace::new()?;
    let pkg_dir = work.packages().join(&manifest.widget.id);
    crate::build_package(project, &pkg_dir, &work.trust(), false)?;
    let images = render_previews(&app, &work, &manifest.widget.id, 150)?;
    let out = out.map_or_else(|| project.join("dist").join("previews"), Path::to_path_buf);
    write_images(&out, &images)?;
    let page = out.join("overview.html");
    fs::write(&page, overview_html(&manifest, ""))
        .with_context(|| format!("無法寫入 {}", page.display()))?;
    println!(
        "[OK] {} 張預覽圖 -> {}\n     用瀏覽器打開 {} 一次看完",
        images.len(),
        out.display(),
        page.display()
    );
    Ok(())
}

fn read_manifest(project: &Path) -> Result<WidgetManifest, Problem> {
    let path = project.join(PACKAGE_MANIFEST_FILE);
    let raw = fs::read_to_string(&path).map_err(|_| {
        Problem::new(
            format!("{} 裡沒有 {PACKAGE_MANIFEST_FILE}", project.display()),
            "在小工具專案的資料夾執行，或用 wgt new 建立一個",
        )
    })?;
    WidgetManifest::from_toml_str(&raw).map_err(|e| {
        Problem::new(
            format!("{PACKAGE_MANIFEST_FILE} 不合規：{e}"),
            "照 SDK 說明第 8 節（manifest.toml 完整欄位）修正",
        )
    })
}

fn manifest_problem(manifest: &WidgetManifest) -> Option<Problem> {
    if manifest.widget.wit_version.is_none() {
        return Some(Problem::new(
            "沒有填 [widget] wit_version",
            format!("加上 wit_version = \"{}\"", host_wit_version()),
        ));
    }
    manifest.check_host_compatibility().err().map(|e| {
        Problem::new(
            format!("這一版 DeskKit 裝不了它：{e}"),
            format!(
                "把 min_host_version 改成 {} 以下、wit_version 改成 \"{}\"",
                host_version(),
                host_wit_version()
            ),
        )
    })
}

fn check_manifest(project: &Path, report: &mut Report) -> Option<WidgetManifest> {
    const RULE: &str = "清單";
    let manifest = match read_manifest(project) {
        Ok(manifest) => manifest,
        Err(problem) => {
            report.fail(RULE, problem.what, problem.fix);
            return None;
        }
    };
    if let Some(problem) = manifest_problem(&manifest) {
        report.fail(RULE, problem.what, problem.fix);
        return None;
    }
    report.pass(
        RULE,
        format!("{} {}", manifest.widget.name, manifest.widget.version),
    );
    Some(manifest)
}

/// 套件大小；回傳 `.dkwidget` 的內容。
fn check_size(pkg_dir: &Path, report: &mut Report) -> Result<Vec<u8>> {
    let read =
        |name: &str| fs::read(pkg_dir.join(name)).with_context(|| format!("建置後找不到 {name}"));
    let (manifest, wasm) = (read(PACKAGE_MANIFEST_FILE)?, read(PACKAGE_WASM_FILE)?);
    let package = write_zip(&[
        (PACKAGE_MANIFEST_FILE, manifest.as_slice()),
        (PACKAGE_WASM_FILE, &wasm),
    ])
    .context("無法打包 .dkwidget")?;
    match size_problem(wasm.len() as u64, package.len() as u64) {
        None => report.pass("大小", format!("widget.wasm {} KiB", wasm.len() / 1024)),
        Some(p) => report.fail("大小", p.what, p.fix),
    }
    Ok(package)
}

fn size_problem(wasm: u64, package: u64) -> Option<Problem> {
    let largest = wasm.max(package);
    (largest > MAX_STORE_FILE_BYTES).then(|| {
        Problem::new(
            format!("套件有 {} KiB", largest / 1024),
            format!(
                "縮小到 {} KiB 以下：拿掉不需要的相依與內嵌資料，並確認 Cargo.toml 的 [profile.release] 有 opt-level = \"z\"、lto = true、strip = true",
                MAX_STORE_FILE_BYTES / 1024
            ),
        )
    })
}

fn check_sandbox(app: &Path, work: &Workspace, report: &mut Report) -> Result<()> {
    let output = run_app(app, work, &["--dry-run"])?;
    match sandbox_problem(output.ok, &output.text) {
        None => {
            let timing = output.text.lines().find(|l| l.starts_with("[TIMING]"));
            report.pass(
                "沙盒",
                timing.unwrap_or_default().trim_start_matches("[TIMING] "),
            );
        }
        Some(p) => report.fail("沙盒", p.what, p.fix),
    }
    Ok(())
}

fn sandbox_problem(ok: bool, text: &str) -> Option<Problem> {
    if let Some(line) = text.lines().find(|l| l.contains(" | FAULTS ")) {
        return Some(Problem::new(
            format!("執行太慢或輸出超過上限：{line}"),
            "減少單次回呼的工作與節點數；上限見 SDK 說明第 9 節（沙盒限制）",
        ));
    }
    // 套件沒有載入時程式仍可能正常結束，所以一定要看到這個小工具的結果
    (!ok || !text.lines().any(|l| l.starts_with("[TIMING]"))).then(|| {
        Problem::new(
            format!("無法在沙盒裡執行：\n{}", tail(text)),
            "看上面的錯誤；on_init 與 on_render 在沒有任何資料時也必須成功",
        )
    })
}

fn check_layout(app: &Path, work: &Workspace, report: &mut Report) -> Result<()> {
    let output = run_app(app, work, &["--audit-layout", "--audit-strict"])?;
    match layout_problem(output.ok, &output.text) {
        None => report.pass("排版", layout_note(&output.text)),
        Some(p) => report.fail("排版", p.what, p.fix),
    }
    Ok(())
}

fn layout_problem(ok: bool, text: &str) -> Option<Problem> {
    if ok && text.contains("（1 個套件") {
        return None;
    }
    // 只留下會判定失敗的那幾行（「截斷」與「偏緊」只是提醒）；一行也沒有時代表稽核本身沒有跑完
    let failures = ["跑版", "字小", "抖動", "無效", "樣式", "高對比色彩不合格"];
    let findings: Vec<&str> = text
        .lines()
        .filter(|l| {
            l.strip_prefix("[AUDIT] ")
                .is_some_and(|rest| failures.iter().any(|kind| rest.starts_with(kind)))
        })
        .collect();
    let shown = if findings.is_empty() {
        tail(text)
    } else {
        tail(&findings.join("\n"))
    };
    let fix = if findings.iter().any(|l| l.contains("same_at")) {
        "兩種樣式在那個尺寸畫出來相同：讓它們不同，或在後面那個選項加上 same_at = [\"尺寸\"]。預設是空白狀態時，在 [preview.all] 填示意內容"
    } else {
        "減少那個尺寸的內容、縮短文字或改用較大的尺寸；規則見開發指南第 7 節（版面規則）"
    };
    Some(Problem::new(
        format!("有內容放不下、字太小，或樣式看不出差別：\n{shown}"),
        fix,
    ))
}

/// 通過時仍值得一看的數字：內容偏緊與被省略號截斷的處數。
fn layout_note(text: &str) -> String {
    text.lines()
        .find(|l| l.contains("已稽核"))
        .and_then(|l| l.split_once("，內容偏緊"))
        .and_then(|(_, rest)| rest.split_once('；'))
        .map(|(counts, _)| format!("內容偏緊{counts}"))
        .filter(|note| note != "內容偏緊 0 處，省略號截斷 0 處")
        .map(|note| format!("{note}（不影響結果；看預覽圖確認）"))
        .unwrap_or_default()
}

/// 檔名與內容。
type Images = Vec<(String, Vec<u8>)>;

struct Previews {
    images: Images,
    zip: Vec<u8>,
}

fn check_previews(
    app: &Path,
    work: &Workspace,
    manifest: &WidgetManifest,
    store: bool,
    report: &mut Report,
) -> Result<Option<Previews>> {
    const RULE: &str = "預覽圖";
    let expected = expected_previews(manifest);
    let mut last = None;
    // 先用 150%；整包太大時全部改用 100%
    for scale in [150, 100] {
        let images = match render_previews(app, work, &manifest.widget.id, scale) {
            Ok(images) => images,
            Err(err) => {
                report.fail(
                    RULE,
                    format!("無法產生：{err:#}"),
                    "確認每種樣式與尺寸在預設設定加上 [preview] 時都能繪製",
                );
                return Ok(None);
            }
        };
        let entries: Vec<(&str, &[u8])> = images
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
            .collect();
        let zip = write_zip(&entries).context("無法打包預覽圖")?;
        if let Some(p) = missing_previews(&expected, &images) {
            report.fail(RULE, p.what, p.fix);
            return Ok(None);
        }
        last = oversized_previews(&images, zip.len() as u64);
        // 上限來自倉庫的 previews.zip：不投稿的小工具只提醒
        if last.is_none() || !store {
            let note = last.map_or_else(String::new, |p| {
                format!("；{}，投稿到社群倉庫時不會通過", p.what)
            });
            report.pass(
                RULE,
                format!(
                    "{} 張，{scale}%，{} KiB{note}",
                    images.len(),
                    zip.len() / 1024
                ),
            );
            return Ok(Some(Previews { images, zip }));
        }
    }
    if let Some(p) = last {
        report.fail(RULE, p.what, p.fix);
    }
    Ok(None)
}

/// 這份清單應該有的預覽圖檔名（排序過）。
fn expected_previews(manifest: &WidgetManifest) -> Vec<String> {
    let mut names: Vec<String> = listed_styles(manifest)
        .iter()
        .flat_map(|style| {
            style.sizes.iter().flat_map(|size| {
                PREVIEW_THEMES.map(|(theme, _)| preview_file_name(&style.value, *size, theme))
            })
        })
        .collect();
    names.sort_unstable();
    names
}

fn missing_previews(expected: &[String], images: &Images) -> Option<Problem> {
    let names: Vec<&String> = images.iter().map(|(name, _)| name).collect();
    (names != expected.iter().collect::<Vec<_>>()).then(|| {
        Problem::new(
            format!("應該有 {} 張，實際有 {} 張", expected.len(), names.len()),
            "確認每種樣式與尺寸都能繪製",
        )
    })
}

/// 倉庫對 `previews.zip` 的上限。
fn oversized_previews(images: &Images, zip_bytes: u64) -> Option<Problem> {
    if images.len() > MAX_PREVIEW_FILES {
        return Some(Problem::new(
            format!("有 {} 張，超過 {MAX_PREVIEW_FILES} 張", images.len()),
            "減少樣式或尺寸，或以 same_at 標出看起來相同的尺寸",
        ));
    }
    let largest = images
        .iter()
        .map(|(_, b)| b.len() as u64)
        .max()
        .unwrap_or(0);
    let total: u64 = images.iter().map(|(_, b)| b.len() as u64).sum();
    (largest > MAX_PREVIEW_BYTES
        || total > MAX_PREVIEWS_UNPACKED_BYTES
        || zip_bytes > MAX_STORE_FILE_BYTES)
        .then(|| {
            Problem::new(
                format!("預覽圖太大（合計 {} KiB）", total / 1024),
                "減少樣式或尺寸，或簡化畫面",
            )
        })
}

fn check_tests(project: &Path, locked: bool, report: &mut Report) -> Result<()> {
    println!();
    let mut command = Command::new("cargo");
    command.arg("test").current_dir(project);
    if locked {
        command.arg("--locked");
    }
    let ok = command.status().context("無法執行 cargo test")?.success();
    println!();
    if ok {
        report.pass("測試", "");
    } else {
        report.fail(
            "測試",
            "cargo test 沒有通過",
            "看上面的輸出，修好失敗的測試",
        );
    }
    Ok(())
}

/// 找出 `deskkit-app.exe`：`--app` 指定，否則是 `wgt` 旁邊的那一個。
fn find_app(explicit: Option<&Path>) -> Result<PathBuf> {
    let name = format!("deskkit-app{}", env::consts::EXE_SUFFIX);
    let path = match explicit {
        Some(path) => path.to_path_buf(),
        None => env::current_exe()
            .context("無法取得 wgt 的位置")?
            .with_file_name(&name),
    };
    // 子程序在別的工作目錄執行，所以要絕對路徑
    let absolute = env::current_dir().map_or_else(|_| path.clone(), |cwd| cwd.join(&path));
    if absolute.is_file() {
        return Ok(absolute);
    }
    bail!(
        "找不到 {}。沙盒、排版與預覽圖需要它：請使用 DeskKit 安裝資料夾裡的 wgt，或以 --app <{name} 的位置> 指定",
        path.display()
    )
}

struct AppOutput {
    ok: bool,
    text: String,
}

/// 執行 `deskkit-app` 的檢查模式；它只看得到暫存資料夾裡的套件與資料。
fn run_app(app: &Path, work: &Workspace, args: &[&str]) -> Result<AppOutput> {
    let output = Command::new(app)
        .args(args)
        .arg("--packages-dir")
        .arg(work.packages())
        .arg("--trust-store")
        .arg(work.trust())
        .current_dir(&work.0)
        .env("LOCALAPPDATA", work.0.join("data"))
        .env("NO_COLOR", "1")
        .output()
        .with_context(|| format!("無法執行 {}", app.display()))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok(AppOutput {
        ok: output.status.success(),
        text,
    })
}

/// 錯誤訊息用的最後幾行。
fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(SHOWN_LINES)..]
        .iter()
        .map(|line| format!("           {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 產生預覽圖並讀回（依檔名排序）。
fn render_previews(app: &Path, work: &Workspace, id: &str, scale: u32) -> Result<Images> {
    let root = work.0.join(format!("previews-{scale}"));
    let (dir, scale) = (root.to_string_lossy().into_owned(), scale.to_string());
    let output = run_app(app, work, &["--render-store-previews", &dir, &scale])?;
    if !output.ok {
        bail!("繪製失敗\n{}", tail(&output.text));
    }
    let dir = root.join(id);
    let mut images = Vec::new();
    for entry in fs::read_dir(&dir).with_context(|| format!("沒有產生 {id} 的預覽圖"))? {
        let entry = entry?;
        images.push((
            entry.file_name().to_string_lossy().into_owned(),
            fs::read(entry.path())?,
        ));
    }
    images.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(images)
}

fn write_images(dir: &Path, images: &Images) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("無法建立 {}", dir.display()))?;
    for (name, bytes) in images {
        let path = dir.join(name);
        fs::write(&path, bytes).with_context(|| format!("無法寫入 {}", path.display()))?;
    }
    Ok(())
}

/// `--out`：套件、`previews.zip`、每張圖與總覽頁。
fn write_outputs(
    out: &Path,
    manifest: &WidgetManifest,
    package: &[u8],
    previews: &Previews,
) -> Result<()> {
    write_images(&out.join("previews"), &previews.images)?;
    for (name, bytes) in [
        (package_file_name(manifest), package),
        ("previews.zip".to_string(), &previews.zip),
        (
            "overview.html".to_string(),
            overview_html(manifest, "previews/").as_bytes(),
        ),
    ] {
        let path = out.join(name);
        fs::write(&path, bytes).with_context(|| format!("無法寫入 {}", path.display()))?;
    }
    println!("[OK] 套件與預覽圖 -> {}", out.display());
    Ok(())
}

/// 倉庫 Release 上的檔名：`<ID 最後一段>-<版本>.dkwidget`。
fn package_file_name(manifest: &WidgetManifest) -> String {
    let id = &manifest.widget.id;
    let last = id.rsplit('.').next().unwrap_or(id);
    format!("{last}-{}.dkwidget", manifest.widget.version)
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// 一頁看完全部樣式、尺寸與主題。
fn overview_html(manifest: &WidgetManifest, prefix: &str) -> String {
    let name = escape_html(&manifest.widget.name);
    let mut html = format!(
        "<!doctype html>\n<html lang=\"zh-Hant\">\n<meta charset=\"utf-8\">\n<title>{name} 預覽</title>\n<style>\n\
         body{{font:14px 'Segoe UI Variable','Microsoft JhengHei UI',sans-serif;margin:32px;color:#1d1d1f;background:#fff}}\n\
         h2{{margin:32px 0 8px;font-size:18px}}\n\
         .row{{display:flex;flex-wrap:wrap;gap:16px;padding:20px;border-radius:12px;margin-bottom:8px}}\n\
         .dark{{background:#2c3e57;color:#fff}}.light{{background:#cfdcec}}\n\
         figure{{margin:0}}figcaption{{font-size:12px;margin-bottom:6px;opacity:.8}}\n\
         </style>\n<h1>{name}</h1>\n<p>{}</p>\n",
        escape_html(&manifest.widget.description)
    );
    for style in listed_styles(manifest) {
        let _ = writeln!(html, "<h2>{}</h2>", escape_html(&style.label));
        for (theme, _) in PREVIEW_THEMES {
            let _ = writeln!(html, "<div class=\"row {theme}\">");
            for size in &style.sizes {
                let (cols, rows) = size.grid_span();
                let _ = writeln!(
                    html,
                    "<figure><figcaption>{cols}×{rows}</figcaption><img src=\"{prefix}{}\" width=\"{}\" alt=\"{} {}\"></figure>",
                    escape_html(&preview_file_name(&style.value, *size, theme)),
                    size.dip_dimensions().0,
                    escape_html(&style.label),
                    size_key(*size),
                );
            }
            html.push_str("</div>\n");
        }
    }
    html.push_str("</html>\n");
    html
}

/// 執行 `wgt describe`：印出索引產生器需要的欄位（JSON）。只讀檔案，不建置也不執行。
///
/// # Errors
/// 清單不合規時回傳錯誤。
pub fn describe(project: &Path) -> Result<()> {
    let manifest = read_manifest(project).map_err(|p| anyhow::anyhow!("{}", p.what))?;
    let license = store_rules::project_license(project);
    println!(
        "{}",
        serde_json::to_string_pretty(&facts(&manifest, license.as_deref()))
            .context("無法輸出 JSON")?
    );
    Ok(())
}

fn facts(manifest: &WidgetManifest, license: Option<&str>) -> serde_json::Value {
    let (widget, permissions) = (&manifest.widget, &manifest.permissions);
    let styles: Vec<_> = listed_styles(manifest)
        .iter()
        .map(|style| {
            serde_json::json!({
                "value": style.value,
                "label": style.label,
                "sizes": style.sizes.iter().map(|s| size_key(*s)).collect::<Vec<_>>(),
            })
        })
        .collect();
    serde_json::json!({
        "id": widget.id,
        "name": widget.name,
        "description": widget.description,
        "category": widget.category,
        "license": license,
        "version": widget.version.to_string(),
        "min_host_version": widget.min_host_version.to_string(),
        "wit_version": manifest.effective_wit_version().to_string(),
        "package_file": package_file_name(manifest),
        "permissions": {
            "telemetry": permissions.telemetry,
            "filesystem": permissions.filesystem,
            "clipboard_write": permissions.clipboard_write,
            "open_uri_domains": permissions.open_uri_domains,
            "host_actions": permissions.host_actions,
        },
        "styles": styles,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(extra: &str) -> WidgetManifest {
        let text = format!(
            "[widget]\nid = \"io.github.someone.water\"\nname = \"A<b>\"\nversion = \"1.2.0\"\nmin_host_version = \"0.1.0\"\nwit_version = \"{}\"\nsizes = [\"small_2x2\", \"medium_4x2\"]\ndefault_size = \"small_2x2\"\ncategory = \"life\"\n\n[permissions]\nfilesystem = \"isolated_data\"\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 60000\n{extra}",
            host_wit_version()
        );
        WidgetManifest::from_toml_str(&text).expect("manifest")
    }

    #[test]
    fn a_manifest_needs_a_matching_wit_version() {
        let mut m = manifest("");
        assert_eq!(manifest_problem(&m), None);
        m.widget.wit_version = None;
        assert!(manifest_problem(&m).is_some_and(|p| p.fix.contains("wit_version")));
        let mut newer = manifest("");
        newer.widget.min_host_version.major = 99;
        assert!(manifest_problem(&newer).is_some_and(|p| p.fix.contains("min_host_version")));
    }

    #[test]
    fn size_limit_counts_the_larger_file() {
        assert_eq!(size_problem(MAX_STORE_FILE_BYTES, 10), None);
        assert!(size_problem(MAX_STORE_FILE_BYTES + 1, 10).is_some());
        assert!(size_problem(10, MAX_STORE_FILE_BYTES + 1).is_some());
    }

    #[test]
    fn sandbox_result_needs_a_timing_line_without_faults() {
        assert_eq!(sandbox_problem(true, "x\n[TIMING] a 1ms\n"), None);
        for (ok, text) in [
            (true, "[TIMING] a 1ms | FAULTS 2"),
            (true, "[SKIP] a：untrusted"),
            (false, "[TIMING] a 1ms"),
        ] {
            assert!(sandbox_problem(ok, text).is_some(), "{text}");
        }
    }

    #[test]
    fn layout_result_needs_exactly_this_package() {
        let one = "[AUDIT] 已稽核 6 個版面（1 個套件 × …）";
        assert_eq!(layout_problem(true, one), None);
        assert!(layout_problem(false, one).is_some());
        assert!(layout_problem(true, "[AUDIT] 已稽核 0 個版面（0 個套件 × …）").is_some());
        let same = "[AUDIT] 螢幕 x\n[AUDIT] 截斷 a 2x1 [b=c] TextTruncated: d\n[AUDIT] 樣式 a 2x2「b」與「c」相同，沒有寫 same_at\n[AUDIT] 已稽核 1 個版面（1 個套件 …）";
        let problem = layout_problem(false, same).expect("problem");
        assert!(problem.fix.contains("same_at") && !problem.what.contains("螢幕"));
        assert!(!problem.what.contains("截斷"));
    }

    #[test]
    fn layout_warnings_are_mentioned_when_there_are_any() {
        let line = |tight, cut| {
            format!(
                "[AUDIT] 已稽核 1 個版面（1 個套件）：跑版 0 處，內容偏緊 {tight} 處，省略號截斷 {cut} 處；耗時 0.1 秒"
            )
        };
        assert_eq!(layout_note(&line(0, 0)), "");
        assert!(layout_note(&line(1, 4)).starts_with("內容偏緊 1 處，省略號截斷 4 處"));
        assert_eq!(layout_note("unrelated"), "");
    }

    #[test]
    fn previews_must_be_complete_and_small() {
        let expected = expected_previews(&manifest(""));
        assert_eq!(expected.len(), 4);
        assert_eq!(expected[0], "default_medium_4x2_dark.png");
        let images: Images = expected.iter().map(|n| (n.clone(), vec![0; 10])).collect();
        assert_eq!(missing_previews(&expected, &images), None);
        assert_eq!(oversized_previews(&images, 40), None);
        assert!(missing_previews(&expected, &images[1..].to_vec()).is_some());
        assert!(oversized_previews(&images, MAX_STORE_FILE_BYTES + 1).is_some());
        let mut big = images.clone();
        big[0].1 = vec![0; 1024 * 1024 + 1];
        assert!(oversized_previews(&big, 40).is_some());
        let many: Images = (0..=MAX_PREVIEW_FILES)
            .map(|i| (format!("{i:04}"), Vec::new()))
            .collect();
        assert!(oversized_previews(&many, 40).is_some());
    }

    #[test]
    fn the_overview_shows_every_picture_and_escapes_text() {
        let m = manifest("");
        let html = overview_html(&m, "previews/");
        for name in expected_previews(&m) {
            assert!(html.contains(&format!("src=\"previews/{name}\"")), "{name}");
        }
        assert!(html.contains("A&lt;b&gt;") && !html.contains("A<b>"));
    }

    #[test]
    fn facts_follow_the_index_format() {
        let facts = facts(&manifest(""), Some("MIT"));
        assert_eq!(facts["version"], "1.2.0");
        assert_eq!(facts["package_file"], "water-1.2.0.dkwidget");
        assert_eq!(facts["permissions"]["filesystem"], "isolated_data");
        assert_eq!(
            facts["permissions"].as_object().map(serde_json::Map::len),
            Some(5)
        );
        assert_eq!(facts["styles"][0]["value"], "default");
        assert_eq!(facts["styles"][0]["sizes"][1], "medium_4x2");
    }

    #[test]
    fn a_missing_app_is_explained() {
        let err = find_app(Some(Path::new("nope/deskkit-app.exe"))).expect_err("missing");
        assert!(err.to_string().contains("--app"));
    }
}
