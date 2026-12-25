//! 社群倉庫的靜態規則（`docs/WIDGET_STORE_DESIGN.md` 3.3、3.4、3.9、4.3）。
//!
//! 每條規則都是只讀檔案的純檢查，不建置也不執行作者的程式。[`check`] 依序套用全部規則並回傳結果；
//! 有任何一條沒過，`wgt check --store` 就不會開始建置。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use deskkit_common::category::{CATEGORY_OTHER, find_builtin_category};
use deskkit_common::host_actions::{PERM_AUDIO_CONTROL, PERM_MEDIA_CONTROL};
use deskkit_common::package::{PACKAGE_MANIFEST_FILE, is_reserved_widget_id};
use deskkit_common::semver::{Version, VersionReq};
use deskkit_common::store_listing::{
    MAX_STORE_STYLES, MAX_STYLE_LABEL_CHARS, MAX_STYLE_VALUE_BYTES, clashing_styles, fold_name,
    has_invisible_chars, listed_styles,
};
use deskkit_common::{ManifestPermissionsSection, WidgetManifest};
use toml::{Table, Value};

use crate::source_scan;

/// 倉庫根目錄一定有的兩個檔案。
const OWNERS_FILE: &str = "owners.json";
const ALLOWED_CRATES_FILE: &str = "allowed-crates.toml";
/// 不在倉庫裡執行時使用的名單（與倉庫範本相同的一份）。
const BUILTIN_ALLOWED_CRATES: &str = include_str!("../../../community-repo/allowed-crates.toml");

/// 官方小工具的顯示名稱；社群小工具不能取相同的名字（測試會核對 `widgets/`）。
const OFFICIAL_NAMES: [&str; 16] = [
    "AI 使用量",
    "鬧鐘",
    "相簿",
    "待辦",
    "磁碟與網路",
    "啟動器",
    "媒體與音效",
    "電力與裝置",
    "股市資訊",
    "系統監測",
    "便條紙",
    "快速控制",
    "家庭",
    "日期與時間",
    "計時",
    "天氣預報",
];
/// 名稱裡不能出現的字（以 [`fold_name`] 的寫法比對）。
const FORBIDDEN_NAME_PARTS: [&str; 3] = ["deskkit", "官方", "official"];

/// 接受的授權（SPDX）。
const LICENSES: [&str; 11] = [
    "Apache-2.0",
    "MIT",
    "MIT OR Apache-2.0",
    "Apache-2.0 OR MIT",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "0BSD",
    "MPL-2.0",
    "Unlicense",
];
/// 授權檔至少要有的長度：擋掉空檔與只有一行的檔案。
const MIN_LICENSE_BYTES: u64 = 200;

/// 專案原始檔的上限。
const MAX_SOURCE_FILES: usize = 200;
const MAX_SOURCE_FILE_BYTES: u64 = 512 * 1024;
const MAX_SOURCE_TOTAL_BYTES: u64 = 1024 * 1024;
/// 建置產物資料夾：不屬於提交內容。
const IGNORED_DIRS: [&str; 3] = ["target", "dist", ".git"];

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

/// 一條規則的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 通過；附帶一句說明（可為空）
    Pass(String),
    /// 沒有檢查，附原因
    Skip(String),
    /// 不通過：每個問題與它的修法
    Fail(Vec<Problem>),
}

/// 一個問題與修法。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// 哪裡不對
    pub what: String,
    /// 怎麼修
    pub fix: String,
}

impl Problem {
    /// 建立。
    pub fn new(what: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            what: what.into(),
            fix: fix.into(),
        }
    }
}

/// 規則名稱與結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// 規則名稱
    pub rule: &'static str,
    /// 結果
    pub outcome: Outcome,
}

impl Finding {
    /// 是否不通過。
    #[cfg(test)]
    pub const fn failed(&self) -> bool {
        matches!(self.outcome, Outcome::Fail(_))
    }

    /// 印在畫面上的文字。
    pub fn text(&self) -> String {
        match &self.outcome {
            Outcome::Pass(note) if note.is_empty() => format!("[通過]   {}", self.rule),
            Outcome::Pass(note) => format!("[通過]   {}：{note}", self.rule),
            Outcome::Skip(why) => format!("[略過]   {}：{why}", self.rule),
            Outcome::Fail(problems) => {
                let mut out = format!("[不通過] {}", self.rule);
                for p in problems {
                    let _ = write!(out, "\n         問題：{}\n         修法：{}", p.what, p.fix);
                }
                out
            }
        }
    }
}

fn finding(rule: &'static str, problems: Vec<Problem>, note: impl Into<String>) -> Finding {
    Finding {
        rule,
        outcome: if problems.is_empty() {
            Outcome::Pass(note.into())
        } else {
            Outcome::Fail(problems)
        },
    }
}

/// 倉庫的位置與允許的相依套件。
#[derive(Debug)]
pub struct StoreRules {
    /// 倉庫根目錄；不在倉庫裡時為 `None`
    pub root: Option<PathBuf>,
    allowed: AllowedCrates,
}

impl StoreRules {
    /// 從專案往上找倉庫；找不到時使用內建的名單。
    ///
    /// # Errors
    /// 名單無法讀取或格式錯誤時回傳錯誤。
    pub fn find(project: &Path) -> Result<Self> {
        let full = fs::canonicalize(project)
            .with_context(|| format!("找不到專案資料夾 {}", project.display()))?;
        let root = full
            .ancestors()
            .skip(1)
            .find(|dir| dir.join(OWNERS_FILE).is_file() && dir.join(ALLOWED_CRATES_FILE).is_file())
            .map(Path::to_path_buf);
        let text = match &root {
            Some(root) => fs::read_to_string(root.join(ALLOWED_CRATES_FILE))
                .with_context(|| format!("無法讀取 {ALLOWED_CRATES_FILE}"))?,
            None => BUILTIN_ALLOWED_CRATES.to_string(),
        };
        Ok(Self {
            root,
            allowed: AllowedCrates::parse(&text)?,
        })
    }
}

/// `allowed-crates.toml`。
#[derive(Debug, Clone, Default)]
struct AllowedCrates {
    sdk_git: String,
    sdk_tag: String,
    /// 標籤對應的完整提交雜湊；空字串代表還沒設定
    sdk_rev: String,
    direct: BTreeMap<String, Vec<VersionReq>>,
    transitive: BTreeMap<String, Vec<VersionReq>>,
}

impl AllowedCrates {
    fn parse(text: &str) -> Result<Self> {
        let table: Table = toml::from_str(text)
            .with_context(|| format!("{ALLOWED_CRATES_FILE} 不是正確的 TOML"))?;
        let sdk = |key: &str| {
            table
                .get("sdk")
                .and_then(|sdk| sdk.get(key))
                .and_then(Value::as_str)
                .map(str::to_string)
                .with_context(|| format!("{ALLOWED_CRATES_FILE} 缺少 [sdk] {key}"))
        };
        let list = |section: &str| -> Result<BTreeMap<String, Vec<VersionReq>>> {
            let Some(entries) = table.get(section).and_then(Value::as_table) else {
                bail!("{ALLOWED_CRATES_FILE} 缺少 [{section}]");
            };
            entries
                .iter()
                .map(|(name, value)| {
                    let text = value.as_str().unwrap_or_default();
                    let reqs = text
                        .split("||")
                        .map(|req| VersionReq::parse(req.trim()))
                        .collect::<Result<Vec<_>, _>>()
                        .with_context(|| {
                            format!("{ALLOWED_CRATES_FILE} 的 {name} 版本條件「{text}」看不懂")
                        })?;
                    Ok((name.clone(), reqs))
                })
                .collect()
        };
        Ok(Self {
            sdk_git: sdk("git")?,
            sdk_tag: sdk("tag")?,
            sdk_rev: sdk("rev")?,
            direct: list("direct")?,
            transitive: list("transitive")?,
        })
    }

    fn accepts(&self, name: &str, version: &Version) -> bool {
        [&self.direct, &self.transitive]
            .into_iter()
            .filter_map(|list| list.get(name))
            .flatten()
            .any(|req| req.matches(version))
    }
}

/// 套用全部靜態規則。`official` 只免除 ID 的官方保留前綴（官方小工具自己使用）。
pub fn check(
    project: &Path,
    manifest: &WidgetManifest,
    rules: &StoreRules,
    official: bool,
) -> Vec<Finding> {
    let cargo = read_toml(&project.join("Cargo.toml"));
    vec![
        check_id(&manifest.widget.id, official),
        check_folder(project, &manifest.widget.id, rules.root.as_deref()),
        check_version(&manifest.widget.version),
        check_name(&manifest.widget.name, &other_names(project, rules)),
        check_description(manifest),
        check_styles(manifest),
        check_permissions(&manifest.permissions),
        check_files(project),
        check_sources(project),
        check_cargo_toml(&cargo),
        check_dependencies(&cargo, &rules.allowed),
        check_lock(project, &cargo, &rules.allowed, rules.root.is_some()),
        check_license(project, &cargo),
        check_readme(project),
    ]
}

/// ID 必須是 `io.github.<帳號>.<名稱>`。
fn check_id(id: &str, official: bool) -> Finding {
    const RULE: &str = "ID";
    if official && is_reserved_widget_id(id) {
        return finding(RULE, Vec::new(), "官方小工具（--official）");
    }
    let mut problems = Vec::new();
    let account = id
        .strip_prefix("io.github.")
        .and_then(|rest| rest.split_once('.'))
        .filter(|(_, name)| !name.contains('.'))
        .map(|(account, _)| account);
    if is_reserved_widget_id(id) {
        problems.push(Problem::new(
            format!("「{id}」用了官方保留的 com.deskkit. 前綴"),
            "改成 io.github.<你的 GitHub 帳號>.<名稱>",
        ));
    } else if account.is_none_or(|a| !is_github_account(a)) {
        problems.push(Problem::new(
            format!("「{id}」不是 io.github.<GitHub 帳號>.<名稱>"),
            "改成這個格式，全部小寫，例如 io.github.example-mochi.water；名稱只有一段，不能再有點",
        ));
    }
    finding(RULE, problems, id)
}

fn is_github_account(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 39
        && !text.starts_with('-')
        && !text.ends_with('-')
        && !text.contains("--")
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// 在倉庫裡，資料夾必須是 `widgets/<ID>`。
fn check_folder(project: &Path, id: &str, root: Option<&Path>) -> Finding {
    const RULE: &str = "資料夾";
    let Some(root) = root else {
        return Finding {
            rule: RULE,
            outcome: Outcome::Skip(format!("不在倉庫裡；提交時請放在 widgets/{id}/")),
        };
    };
    let expected = root.join("widgets").join(id);
    let actual = fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    let problems = if actual == expected {
        Vec::new()
    } else {
        vec![Problem::new(
            format!("資料夾是 {}，與 ID 不同", actual.display()),
            format!("移到倉庫的 widgets/{id}/"),
        )]
    };
    finding(RULE, problems, "")
}

fn check_version(version: &Version) -> Finding {
    let problems = if version.pre.is_empty() && version.build.is_empty() {
        Vec::new()
    } else {
        vec![Problem::new(
            format!("版本 {version} 帶有後綴"),
            format!(
                "只寫三個數字，例如 {}.{}.{}",
                version.major, version.minor, version.patch
            ),
        )]
    };
    finding("版本", problems, version.to_string())
}

/// 倉庫裡其他小工具的名稱（連同 ID）。
fn other_names(project: &Path, rules: &StoreRules) -> Vec<(String, String)> {
    let this = fs::canonicalize(project).ok();
    let Some(entries) = rules
        .root
        .as_ref()
        .and_then(|root| fs::read_dir(root.join("widgets")).ok())
    else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| fs::canonicalize(entry.path()).ok() != this)
        .filter_map(|entry| {
            let manifest = read_toml(&entry.path().join(PACKAGE_MANIFEST_FILE)).ok()?;
            let text = |key: &str| Some(manifest.get("widget")?.get(key)?.as_str()?.to_string());
            Some((text("name")?, text("id")?))
        })
        .collect()
}

fn check_name(name: &str, others: &[(String, String)]) -> Finding {
    let folded = fold_name(name);
    let mut problems = Vec::new();
    if folded.is_empty() || has_invisible_chars(name) {
        problems.push(Problem::new(
            "名稱是空的，或含有看不見的字元",
            "用看得見的文字重新輸入 [widget] name",
        ));
    }
    if FORBIDDEN_NAME_PARTS
        .iter()
        .any(|part| folded.contains(part))
    {
        problems.push(Problem::new(
            format!("名稱「{name}」含有「DeskKit」「官方」或「Official」"),
            "拿掉這些字；使用者會以為是官方小工具",
        ));
    }
    if let Some(known) = OFFICIAL_NAMES.iter().find(|n| fold_name(n) == folded) {
        problems.push(Problem::new(
            format!("名稱與官方小工具「{known}」相同"),
            "換一個看得出差別的名稱",
        ));
    }
    if let Some((known, id)) = others.iter().find(|(n, _)| fold_name(n) == folded) {
        problems.push(Problem::new(
            format!("名稱與已上架的「{known}」（{id}）相同"),
            "換一個看得出差別的名稱（空白、大小寫與全半形不算差別）",
        ));
    }
    finding("名稱", problems, name)
}

fn check_description(manifest: &WidgetManifest) -> Finding {
    let mut problems = Vec::new();
    let description = manifest.widget.description.trim();
    if description.is_empty() || has_invisible_chars(description) {
        problems.push(Problem::new(
            "說明是空的，或含有看不見的字元",
            "在 [widget] description 寫一句話，說明這個小工具顯示什麼",
        ));
    }
    let category = manifest.widget.category.as_str();
    if category == CATEGORY_OTHER
        || find_builtin_category(category).is_none_or(|c| c.id != category)
    {
        problems.push(Problem::new(
            format!("類別「{category}」不在清單裡"),
            "把 [widget] category 改成 system、storage、power、time、focus、media、life、finance、ai 或 tools 其中之一",
        ));
    }
    finding("說明與類別", problems, "")
}

fn check_styles(manifest: &WidgetManifest) -> Finding {
    let styles = listed_styles(manifest);
    let mut problems = Vec::new();
    if styles.is_empty() || styles.len() > MAX_STORE_STYLES {
        problems.push(Problem::new(
            format!("樣式有 {} 種", styles.len()),
            format!("樣式（模式 × 顯示風格）要在 1 到 {MAX_STORE_STYLES} 種之間"),
        ));
    }
    for style in &styles {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
        if style.value.is_empty()
            || style.value.len() > MAX_STYLE_VALUE_BYTES
            || !style.value.bytes().all(plain)
        {
            problems.push(Problem::new(
                format!("樣式「{}」的值「{}」不能當檔名", style.label, style.value),
                format!(
                    "選項的 value 只用英數字、- 與 _，模式與樣式合起來最長 {MAX_STYLE_VALUE_BYTES} 字元"
                ),
            ));
        }
        let chars = style.label.chars().count();
        if style.label.trim().is_empty()
            || chars > MAX_STYLE_LABEL_CHARS
            || has_invisible_chars(&style.label)
        {
            problems.push(Problem::new(
                format!(
                    "樣式「{}」的名稱是空的、太長或含有看不見的字元",
                    style.value
                ),
                format!("模式與樣式的 label 合起來最長 {MAX_STYLE_LABEL_CHARS} 字"),
            ));
        }
        if style.sizes.is_empty() {
            problems.push(Problem::new(
                format!("樣式「{}」沒有任何尺寸", style.label),
                "檢查 same_at：每種樣式至少要有一個看得出不同的尺寸",
            ));
        }
    }
    if let Some((a, b)) = clashing_styles(&styles) {
        problems.push(Problem::new(
            format!(
                "樣式「{}」與「{}」組出來的值都是「{}」，預覽圖會是同一個檔名",
                a.label, b.label, b.value
            ),
            "改掉其中一個模式或樣式選項的 value（不分大小寫也不能相同）",
        ));
    }
    finding("樣式", problems, format!("{} 種", styles.len()))
}

/// 第一版只收這些權限（設計 3.4）。
fn check_permissions(p: &ManifestPermissionsSection) -> Finding {
    let mut problems = Vec::new();
    if !p.network_http.is_empty() {
        problems.push(Problem::new(
            "宣告了連網（network_http）",
            "拿掉；社群小工具目前不能連網",
        ));
    }
    if p.open_uri && p.open_uri_domains.is_empty() {
        problems.push(Problem::new(
            "可以開啟任何網站（open_uri 沒有列出網域）",
            "加上 open_uri_domains = [\"example.com\"]，只列真的會開的網域；不開連結就拿掉 open_uri",
        ));
    }
    if let Some(domain) = p.open_uri_domains.iter().find(|d| !is_plain_domain(d)) {
        problems.push(Problem::new(
            format!("連結網域「{domain}」的寫法不收"),
            "用小寫的網域名稱，不要用 IP 位址，結尾不要加點，例如 \"example.com\"",
        ));
    }
    let refused: Vec<&str> = p
        .host_actions
        .iter()
        .map(String::as_str)
        .filter(|a| ![PERM_MEDIA_CONTROL, PERM_AUDIO_CONTROL].contains(a))
        .collect();
    if !refused.is_empty() {
        problems.push(Problem::new(
            format!("宣告了不收的宿主動作：{}", refused.join("、")),
            "只能用 media.control 與 audio.control",
        ));
    }
    if p.notifications {
        problems.push(Problem::new(
            "宣告了通知（notifications）",
            "拿掉；社群小工具目前不能傳送通知",
        ));
    }
    let note = if *p == ManifestPermissionsSection::default() {
        "不需要任何權限"
    } else {
        ""
    };
    finding("權限", problems, note)
}

/// 索引只收一種寫法：小寫、沒有結尾的點，而且不是 IP 位址（其餘格式由清單檢查）。
fn is_plain_domain(domain: &str) -> bool {
    !domain.ends_with('.')
        && !domain.contains(|c: char| c.is_ascii_uppercase() || c.is_whitespace())
        && domain
            .rsplit('.')
            .next()
            .is_some_and(|last| last.starts_with(|c: char| c.is_ascii_lowercase()))
}

/// 專案裡的一個檔案（相對路徑以 `/` 分隔）。
struct SourceFile {
    path: String,
    full: PathBuf,
    bytes: u64,
}

/// 列出專案的檔案；遇到連結時回傳它的相對路徑。
fn list_files(project: &Path) -> Result<Vec<SourceFile>, String> {
    let mut files = Vec::new();
    let mut pending = vec![(project.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = pending.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| format!("無法讀取 {}：{e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("無法讀取 {}：{e}", dir.display()))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = format!("{prefix}{name}");
            let meta =
                fs::symlink_metadata(entry.path()).map_err(|e| format!("無法讀取 {path}：{e}"))?;
            if meta.is_symlink() {
                return Err(format!("{path} 是連結，不是一般檔案"));
            }
            if meta.is_dir() {
                if !(prefix.is_empty() && IGNORED_DIRS.contains(&name.as_str())) {
                    pending.push((entry.path(), format!("{path}/")));
                }
            } else {
                files.push(SourceFile {
                    path,
                    full: entry.path(),
                    bytes: meta.len(),
                });
            }
            if files.len() > MAX_SOURCE_FILES {
                return Err(format!("檔案超過 {MAX_SOURCE_FILES} 個"));
            }
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// 這個位置能不能放這種檔案。
fn is_expected_file(path: &str) -> bool {
    let extension = path.rsplit_once('.').map(|(_, ext)| ext);
    match path.split_once('/') {
        None => {
            matches!(
                path,
                "Cargo.toml"
                    | "Cargo.lock"
                    | "manifest.toml"
                    | "README.md"
                    | "CHANGELOG.md"
                    | ".gitignore"
            ) || is_license_file(path)
        }
        Some(("src" | "tests", _)) => {
            matches!(extension, Some("rs" | "txt" | "csv" | "json" | "toml"))
        }
        Some(("assets", _)) => matches!(extension, Some("png" | "md")),
        Some(_) => false,
    }
}

fn is_license_file(name: &str) -> bool {
    matches!(
        name,
        "LICENSE" | "LICENSE.md" | "LICENSE.txt" | "LICENSE-MIT" | "LICENSE-APACHE"
    )
}

fn check_files(project: &Path) -> Finding {
    const RULE: &str = "檔案";
    let files = match list_files(project) {
        Ok(files) => files,
        Err(what) => {
            return finding(
                RULE,
                vec![Problem::new(what, "只提交一般檔案，而且不要超過數量上限")],
                "",
            );
        }
    };
    let mut problems = Vec::new();
    for file in &files {
        if file.path.eq_ignore_ascii_case("build.rs") {
            problems.push(Problem::new(
                format!("有建置腳本 {}", file.path),
                "刪掉它；倉庫不收會在建置時執行的程式",
            ));
        } else if !is_expected_file(&file.path) {
            problems.push(Problem::new(
                format!("{} 不是小工具專案需要的檔案", file.path),
                "刪掉它；可以有的是 Cargo.toml、Cargo.lock、manifest.toml、README.md、CHANGELOG.md、LICENSE、src/、tests/ 與 assets/（只放 PNG）",
            ));
        }
        if file.bytes > MAX_SOURCE_FILE_BYTES {
            problems.push(Problem::new(
                format!("{} 有 {} KiB", file.path, file.bytes / 1024),
                format!("單一檔案不要超過 {} KiB", MAX_SOURCE_FILE_BYTES / 1024),
            ));
        }
    }
    let total: u64 = files.iter().map(|f| f.bytes).sum();
    if total > MAX_SOURCE_TOTAL_BYTES {
        problems.push(Problem::new(
            format!("全部檔案合計 {} KiB", total / 1024),
            format!("縮小到 {} KiB 以下", MAX_SOURCE_TOTAL_BYTES / 1024),
        ));
    }
    finding(
        RULE,
        problems,
        format!("{} 個，合計 {} KiB", files.len(), total.div_ceil(1024)),
    )
}

fn check_sources(project: &Path) -> Finding {
    const RULE: &str = "原始碼";
    let mut problems = Vec::new();
    let lib = fs::read_to_string(project.join("src").join("lib.rs")).unwrap_or_default();
    if !source_scan::forbids_unsafe(&lib) {
        problems.push(Problem::new(
            "src/lib.rs 沒有宣告禁止 unsafe",
            "在檔案開頭加上 #![cfg_attr(not(feature = \"wasm-component\"), forbid(unsafe_code))]",
        ));
    }
    let mut scanned = 0;
    for file in list_files(project).unwrap_or_default() {
        if !file.path.to_ascii_lowercase().ends_with(".rs") {
            continue;
        }
        scanned += 1;
        match fs::read_to_string(&file.full) {
            Ok(source) => {
                problems.extend(source_scan::scan(&source).into_iter().map(|issue| {
                    Problem::new(
                        format!("{} 第 {} 行{}", file.path, issue.line, issue.problem),
                        issue.fix,
                    )
                }));
            }
            Err(_) => problems.push(Problem::new(
                format!("{} 不是 UTF-8 文字", file.path),
                "以 UTF-8 重新存檔",
            )),
        }
    }
    finding(RULE, problems, format!("{scanned} 個檔案，沒有 unsafe"))
}

/// 讀取 TOML；錯誤以中文說明。
fn read_toml(path: &Path) -> Result<Table, String> {
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let text = fs::read_to_string(path).map_err(|_| format!("讀不到 {name}"))?;
    toml::from_str(&text).map_err(|e| format!("{name} 不是正確的 TOML：{}", e.message()))
}

fn unreadable(rule: &'static str, what: &str) -> Finding {
    finding(
        rule,
        vec![Problem::new(what, "用 wgt new 建立一個新專案對照格式")],
        "",
    )
}

fn check_cargo_toml(cargo: &Result<Table, String>) -> Finding {
    const RULE: &str = "Cargo.toml";
    let cargo = match cargo {
        Ok(cargo) => cargo,
        Err(what) => return unreadable(RULE, what),
    };
    let mut problems = Vec::new();
    for key in cargo.keys() {
        if ![
            "package",
            "lib",
            "features",
            "dependencies",
            "dev-dependencies",
            "workspace",
            "profile",
            "lints",
        ]
        .contains(&key.as_str())
        {
            problems.push(Problem::new(
                format!("有 [{key}]"),
                "刪掉這一段；只能有 package、lib、features、dependencies、dev-dependencies、workspace、profile 與 lints",
            ));
        }
    }
    let package = cargo.get("package").and_then(Value::as_table);
    if package
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        .is_none()
    {
        problems.push(Problem::new("[package] 沒有 name", "填上套件名稱"));
    }
    for key in ["build", "links", "workspace"] {
        if package.is_some_and(|p| p.contains_key(key)) {
            problems.push(Problem::new(
                format!("[package] 有 {key}"),
                "刪掉它；倉庫不收建置腳本，也不和其他專案共用工作區",
            ));
        }
    }
    let lib = cargo.get("lib").and_then(Value::as_table);
    if let Some(key) = lib
        .into_iter()
        .flat_map(Table::keys)
        .find(|key| !["crate-type", "doctest"].contains(&key.as_str()))
    {
        problems.push(Problem::new(
            format!("[lib] 有 {key}"),
            "刪掉它；程式一定放在 src/lib.rs，也不能是程序巨集",
        ));
    }
    let is_cdylib = lib
        .and_then(|lib| lib.get("crate-type"))
        .and_then(Value::as_array)
        .is_some_and(|kinds| kinds.iter().any(|k| k.as_str() == Some("cdylib")));
    if !is_cdylib {
        problems.push(Problem::new(
            "[lib] crate-type 沒有 cdylib",
            "寫成 crate-type = [\"rlib\", \"cdylib\"]",
        ));
    }
    match cargo.get("workspace").and_then(Value::as_table) {
        Some(workspace) if workspace.is_empty() => {}
        Some(_) => problems.push(Problem::new("[workspace] 有內容", "只留下空的 [workspace]")),
        None => problems.push(Problem::new(
            "沒有 [workspace]",
            "加上一行空的 [workspace]，專案才不會被上層資料夾影響",
        )),
    }
    let has_component = cargo
        .get("features")
        .and_then(|f| f.get("wasm-component"))
        .and_then(Value::as_array)
        .is_some_and(|f| {
            f.iter()
                .any(|v| v.as_str() == Some("deskkit-sdk/wasm-component"))
        });
    if !has_component {
        problems.push(Problem::new(
            "[features] 沒有 wasm-component",
            "加上 wasm-component = [\"deskkit-sdk/wasm-component\"]",
        ));
    }
    finding(RULE, problems, "")
}

fn check_dependencies(cargo: &Result<Table, String>, allowed: &AllowedCrates) -> Finding {
    const RULE: &str = "相依套件";
    let cargo = match cargo {
        Ok(cargo) => cargo,
        Err(what) => return unreadable(RULE, what),
    };
    let mut problems = Vec::new();
    let mut has_sdk = false;
    for section in ["dependencies", "dev-dependencies"] {
        let entries = cargo.get(section).and_then(Value::as_table);
        for (name, spec) in entries.into_iter().flatten() {
            if name == "deskkit-sdk" {
                has_sdk |= section == "dependencies";
                if !is_allowed_sdk(spec, allowed) {
                    problems.push(Problem::new(
                        "deskkit-sdk 不是從倉庫指定的標籤取得",
                        format!(
                            "寫成 deskkit-sdk = {{ git = \"{}\", tag = \"{}\" }}",
                            allowed.sdk_git, allowed.sdk_tag
                        ),
                    ));
                }
            } else if !allowed.direct.contains_key(name) {
                problems.push(Problem::new(
                    format!("[{section}] 的 {name} 不在允許名單"),
                    format!(
                        "拿掉它；可以用的是 deskkit-sdk、{}。需要別的套件請先在倉庫開 issue 說明用途",
                        allowed.direct.keys().cloned().collect::<Vec<_>>().join("、")
                    ),
                ));
            } else if !is_plain_registry_spec(spec) {
                problems.push(Problem::new(
                    format!("[{section}] 的 {name} 不是從 crates.io 以版本號取得"),
                    format!("寫成 {name} = \"版本號\"，不要用 path、git、registry 或 package"),
                ));
            }
        }
    }
    if !has_sdk {
        problems.push(Problem::new(
            "[dependencies] 沒有 deskkit-sdk",
            format!(
                "加上 deskkit-sdk = {{ git = \"{}\", tag = \"{}\" }}",
                allowed.sdk_git, allowed.sdk_tag
            ),
        ));
    }
    finding(RULE, problems, "")
}

fn is_allowed_sdk(spec: &Value, allowed: &AllowedCrates) -> bool {
    let Some(table) = spec.as_table() else {
        return false;
    };
    let is = |key: &str, value: &str| table.get(key).and_then(Value::as_str) == Some(value);
    is("git", &allowed.sdk_git)
        && is("tag", &allowed.sdk_tag)
        && table
            .keys()
            .all(|key| ["git", "tag", "features", "default-features"].contains(&key.as_str()))
}

fn is_plain_registry_spec(spec: &Value) -> bool {
    spec.is_str()
        || spec.as_table().is_some_and(|table| {
            table.get("version").is_some_and(Value::is_str)
                && table.keys().all(|key| {
                    ["version", "features", "default-features", "optional"].contains(&key.as_str())
                })
        })
}

/// `Cargo.lock` 裡的每一個套件都要在名單內，而且來源正確。
fn check_lock(
    project: &Path,
    cargo: &Result<Table, String>,
    allowed: &AllowedCrates,
    in_store: bool,
) -> Finding {
    const RULE: &str = "Cargo.lock";
    let lock = match read_toml(&project.join("Cargo.lock")) {
        Ok(lock) => lock,
        Err(what) => {
            return finding(
                RULE,
                vec![Problem::new(
                    what,
                    "在專案執行一次 wgt build，並把產生的 Cargo.lock 一起提交",
                )],
                "",
            );
        }
    };
    let own_name = cargo
        .as_ref()
        .ok()
        .and_then(|c| c.get("package")?.get("name")?.as_str());
    let sdk_source = format!("git+{}?tag={}#", allowed.sdk_git, allowed.sdk_tag);
    let mut problems = Vec::new();
    let mut count = 0;
    for package in lock
        .get("package")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        count += 1;
        let text = |key: &str| package.get(key).and_then(Value::as_str).unwrap_or_default();
        let (name, version, source) = (text("name"), text("version"), text("source"));
        if source.is_empty() {
            if Some(name) != own_name {
                problems.push(Problem::new(
                    format!("{name} 來自本機資料夾"),
                    "拿掉以 path 指定的相依，再執行一次 wgt build",
                ));
            }
        } else if let Some(rev) = source.strip_prefix(&sdk_source) {
            if !allowed.sdk_rev.is_empty() && rev != allowed.sdk_rev {
                problems.push(Problem::new(
                    format!("{name} 的提交 {rev} 不是倉庫指定的那一個"),
                    "刪掉 Cargo.lock 後重新執行 wgt build",
                ));
            }
        } else if source != CRATES_IO {
            problems.push(Problem::new(
                format!("{name} 來自不允許的來源 {source}"),
                "相依套件只能來自 crates.io 與倉庫指定的 SDK 標籤",
            ));
        } else if text("checksum").is_empty() {
            problems.push(Problem::new(
                format!("{name} 沒有檢查碼"),
                "刪掉 Cargo.lock 後重新執行 wgt build",
            ));
        } else if !Version::parse(version).is_ok_and(|v| allowed.accepts(name, &v)) {
            problems.push(Problem::new(
                format!("{name} {version} 不在允許名單"),
                format!(
                    "拿掉帶進它的相依；只是版本不合時執行 cargo update -p {name} --precise <名單內的版本>"
                ),
            ));
        }
    }
    if in_store && allowed.sdk_rev.is_empty() {
        problems.push(Problem::new(
            "倉庫的 allowed-crates.toml 還沒有填 SDK 的提交雜湊",
            "請維護者填上 [sdk] rev（SDK 標籤對應的 40 位提交雜湊）",
        ));
    }
    finding(RULE, problems, format!("{count} 個套件都在名單內"))
}

fn check_license(project: &Path, cargo: &Result<Table, String>) -> Finding {
    let license = declared_license(cargo).unwrap_or_default();
    let mut problems = Vec::new();
    if !LICENSES.contains(&license.as_str()) {
        problems.push(Problem::new(
            if license.is_empty() {
                "Cargo.toml 沒有寫授權".to_string()
            } else {
                format!("不收授權「{license}」")
            },
            format!("把 [package] license 改成其中之一：{}", LICENSES.join("、")),
        ));
    }
    let has_file = fs::read_dir(project).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            is_license_file(&e.file_name().to_string_lossy())
                && e.metadata().is_ok_and(|m| m.len() >= MIN_LICENSE_BYTES)
        })
    });
    if !has_file {
        problems.push(Problem::new(
            "沒有授權全文",
            "加上 LICENSE 檔，內容是所選授權的全文",
        ));
    }
    finding("授權", problems, license)
}

/// `Cargo.toml` 宣告的授權。
fn declared_license(cargo: &Result<Table, String>) -> Option<String> {
    let license = cargo.as_ref().ok()?.get("package")?.get("license")?;
    license.as_str().map(str::to_string)
}

/// 專案宣告的授權（`wgt describe` 使用）。
pub fn project_license(project: &Path) -> Option<String> {
    declared_license(&read_toml(&project.join("Cargo.toml")))
}

fn check_readme(project: &Path) -> Finding {
    let readme = fs::read_to_string(project.join("README.md")).unwrap_or_default();
    let mut problems = Vec::new();
    if readme.trim().chars().count() < 30 {
        problems.push(Problem::new(
            "沒有 README.md，或內容太短",
            "寫給使用者看：這個小工具做什麼、有哪些設定、為什麼需要每一項權限",
        ));
    } else if readme.contains("用一兩句話告訴使用者這個小工具做什麼。") {
        problems.push(Problem::new(
            "README.md 還是範本的內容",
            "改成這個小工具自己的說明",
        ));
    }
    finding("README", problems, "")
}

#[cfg(test)]
#[path = "store_rules_tests.rs"]
mod tests;
