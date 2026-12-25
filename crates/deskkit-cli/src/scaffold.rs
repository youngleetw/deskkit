//! `wgt new`：以範本建立小工具專案。
//!
//! 專案預設以 git 標籤相依 SDK（[`SDK_GIT_URL`]、[`SDK_TAG`]），不需要 `DeskKit` 原始碼就能建置；
//! `--sdk <目錄>` 改用本機原始碼（開發 SDK 本身時）。

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use deskkit_common::package::{PACKAGE_MANIFEST_FILE, is_reserved_widget_id};
use deskkit_common::{WidgetManifest, host_version, host_wit_version};

/// SDK 所在的公開儲存庫。
pub const SDK_GIT_URL: &str = "https://github.com/youngleetw/deskkit";
/// 新專案使用的 SDK 標籤：`sdk-<WIT 版本>`，打標籤的步驟見 `docs/RELEASING.md`。
pub const SDK_TAG: &str = "sdk-0.6.0";

const LICENSE_TEXT: &str = include_str!("../../../LICENSE");
const CARGO_TOML: &str = include_str!("../templates/Cargo.toml.txt");
const README: &str = include_str!("../templates/README.md");

/// 獨立專案的工作區與發行設定。
const STANDALONE_SECTION: &str = r#"
# 獨立專案：不屬於任何上層工作區
[workspace]

[profile.release]
opt-level = "z"
lto = true
codegen-units = 1
strip = true
"#;

/// 範本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Template {
    /// 數值型：圓環與走勢
    Value,
    /// 清單型
    List,
    /// 時間型
    Clock,
}

impl Template {
    /// 全部範本。
    pub const ALL: [Self; 3] = [Self::Value, Self::List, Self::Clock];

    /// 命令列上的名稱。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::List => "list",
            Self::Clock => "clock",
        }
    }

    /// 解析 `--template` 的值。
    pub fn parse(text: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|t| t.name() == text)
            .with_context(|| {
                format!(
                    "沒有「{text}」這個範本；可以用 value（數值）、list（清單）或 clock（時間）"
                )
            })
    }

    const fn files(self) -> (&'static str, &'static str) {
        match self {
            Self::Value => (
                include_str!("../templates/value/manifest.toml"),
                include_str!("../templates/value/lib.rs"),
            ),
            Self::List => (
                include_str!("../templates/list/manifest.toml"),
                include_str!("../templates/list/lib.rs"),
            ),
            Self::Clock => (
                include_str!("../templates/clock/manifest.toml"),
                include_str!("../templates/clock/lib.rs"),
            ),
        }
    }
}

/// 專案從哪裡取得 SDK。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SdkSource {
    /// git 儲存庫的標籤
    Git {
        /// 儲存庫網址
        url: String,
        /// 標籤
        tag: String,
    },
    /// 本機的 `DeskKit` 原始碼目錄
    Path(PathBuf),
}

impl SdkSource {
    /// 依命令列與 `DESKKIT_SDK_DIR` 決定：指定了本機目錄就用它，否則用 git 標籤。
    pub fn from_args(
        path: Option<&str>,
        git: Option<&str>,
        tag: Option<&str>,
        env_dir: Option<PathBuf>,
    ) -> Result<Self> {
        if path.is_some() && (git.is_some() || tag.is_some()) {
            bail!("--sdk 與 --sdk-git／--sdk-tag 只能擇一");
        }
        let env_dir = env_dir.filter(|_| git.is_none() && tag.is_none());
        if let Some(root) = path.map(PathBuf::from).or(env_dir) {
            if !has_sdk(&root) {
                bail!(
                    "{} 不是 DeskKit 原始碼目錄（找不到 crates/deskkit-sdk/Cargo.toml）；不指定 --sdk 就會直接使用公開的 SDK",
                    root.display()
                );
            }
            return Ok(Self::Path(root));
        }
        let url = git.unwrap_or(SDK_GIT_URL);
        let tag = tag.unwrap_or(SDK_TAG);
        if [url, tag]
            .iter()
            .any(|t| t.is_empty() || t.contains(['"', '\\', '\n', '\r']))
        {
            bail!("--sdk-git 與 --sdk-tag 不可為空，也不可包含引號、反斜線或換行");
        }
        Ok(Self::Git {
            url: url.to_string(),
            tag: tag.to_string(),
        })
    }

    fn dependency(&self) -> String {
        match self {
            Self::Git { url, tag } => format!("{{ git = \"{url}\", tag = \"{tag}\" }}"),
            Self::Path(root) => format!(
                "{{ path = \"{}\" }}",
                toml_path(&root.join("crates").join("deskkit-sdk"))
            ),
        }
    }
}

/// 目錄是否為 `DeskKit` 原始碼根目錄（內含小工具 SDK）。
fn has_sdk(root: &Path) -> bool {
    root.join("crates")
        .join("deskkit-sdk")
        .join("Cargo.toml")
        .is_file()
}

/// 轉成 Cargo.toml 可用的絕對路徑字串（正斜線、去除 Windows 的 `\\?\` 前綴）。
fn toml_path(path: &Path) -> String {
    let absolute = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = absolute.to_string_lossy().replace('\\', "/");
    text.strip_prefix("//?/").unwrap_or(&text).to_string()
}

/// 新專案的內容；全部通過檢查才會寫入檔案。
struct Project {
    cargo_toml: String,
    manifest: String,
    lib_rs: String,
    readme: String,
}

fn fill(text: &str, values: &[(&str, &str)]) -> String {
    // Windows 上的原始碼可能是 CRLF（autocrlf）：產生的檔案一律 LF
    let mut out = text.replace("\r\n", "\n");
    for (name, value) in values {
        out = out.replace(&format!("{{{{{name}}}}}"), value);
    }
    out
}

fn project_files(
    template: Template,
    widget_id: &str,
    display_name: &str,
    sdk: &SdkSource,
    standalone: bool,
) -> Result<Project> {
    let last = widget_id.rsplit('.').next().unwrap_or("custom-widget");
    let crate_name = format!("widget-{}", last.replace('_', "-"));
    // `io.github.<帳號>.<名稱>`：作者先填 GitHub 帳號
    let author = widget_id
        .strip_prefix("io.github.")
        .and_then(|rest| rest.split_once('.'))
        .map_or("", |(account, _)| account);
    let (host, wit) = (host_version().to_string(), host_wit_version().to_string());
    let dependency = sdk.dependency();
    let values = [
        ("ID", widget_id),
        ("NAME", display_name),
        ("CRATE", &crate_name),
        ("AUTHOR", author),
        ("HOST", &host),
        ("WIT", &wit),
        ("SDK", &dependency),
        (
            "WORKSPACE",
            if standalone { STANDALONE_SECTION } else { "" },
        ),
    ];
    let (manifest, lib_rs) = template.files();
    let project = Project {
        cargo_toml: format!("{}\n", fill(CARGO_TOML, &values).trim_end()),
        manifest: fill(manifest, &values),
        lib_rs: fill(lib_rs, &values),
        readme: fill(README, &values),
    };
    WidgetManifest::from_toml_str(&project.manifest)
        .with_context(|| format!("小工具 ID「{widget_id}」或名稱不符合規範"))?;
    Ok(project)
}

/// 建立專案。ID、名稱或 SDK 不合規時不留下任何檔案。
///
/// # Errors
/// 參數不合規、目的資料夾已有專案或無法寫入時回傳錯誤。
pub fn create(
    dir: &Path,
    widget_id: &str,
    display_name: &str,
    template: Template,
    sdk: &SdkSource,
) -> Result<()> {
    if display_name.trim().is_empty() || display_name.contains(['"', '\\', '\n', '\r', '{', '}']) {
        bail!("顯示名稱不可為空，也不可包含引號、反斜線、大括號或換行");
    }
    if is_reserved_widget_id(widget_id) {
        bail!(
            "小工具 ID「{widget_id}」使用了官方保留的 com.deskkit. 前綴，安裝時會被拒絕；請改用你自己的 ID（例如 io.github.你的帳號.my-widget）"
        );
    }
    if dir.join("Cargo.toml").exists() || dir.join(PACKAGE_MANIFEST_FILE).exists() {
        bail!("{} 已經有專案檔，為避免覆寫已中止", dir.display());
    }
    // 專案放在同一份 DeskKit 原始碼裡時沿用它的工作區；否則自成一個可獨立建置的工作區
    let standalone = match sdk {
        SdkSource::Git { .. } => true,
        SdkSource::Path(root) => {
            let root = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
            !absolute(dir).starts_with(root)
        }
    };
    let project = project_files(template, widget_id, display_name, sdk, standalone)?;

    let src = dir.join("src");
    fs::create_dir_all(&src).with_context(|| format!("無法建立 {}", src.display()))?;
    for (path, content) in [
        (dir.join("Cargo.toml"), project.cargo_toml.as_str()),
        (dir.join(PACKAGE_MANIFEST_FILE), &project.manifest),
        (dir.join("README.md"), &project.readme),
        (dir.join("LICENSE"), &fill(LICENSE_TEXT, &[])),
        (dir.join(".gitignore"), "/target/\n/dist/\n"),
        (src.join("lib.rs"), &project.lib_rs),
    ] {
        fs::write(&path, content).with_context(|| format!("無法寫入 {}", path.display()))?;
    }

    println!(
        "[OK] 已用「{}」範本建立小工具專案: {}",
        template.name(),
        dir.display()
    );
    println!("  SDK: {}", sdk.dependency());
    if !standalone {
        println!(
            "  注意：此目錄位於 DeskKit 原始碼內，請把它加入根目錄 Cargo.toml 的 [workspace] members"
        );
    }
    let shown = dir.display();
    println!("  下一步:");
    println!("  1. 編輯 src/lib.rs 與 manifest.toml");
    println!(
        "  2. wgt check {shown}              （建置、測試並檢查；要上架到社群倉庫再加 --store）"
    );
    println!("  3. wgt preview {shown}            （看每個樣式與尺寸的圖片）");
    println!("  4. wgt build {shown} --install    （安裝到自己的 DeskKit 試用）");
    Ok(())
}

/// 還不存在的資料夾也能取得的絕對路徑：以最近的既有上層目錄為準。
fn absolute(dir: &Path) -> PathBuf {
    let full = env::current_dir().map_or_else(|_| dir.to_path_buf(), |cwd| cwd.join(dir));
    for base in full.ancestors() {
        if let (Ok(real), Ok(rest)) = (fs::canonicalize(base), full.strip_prefix(base)) {
            return real.join(rest);
        }
    }
    full
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git() -> SdkSource {
        SdkSource::from_args(None, None, None, None).expect("default")
    }

    fn temp(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("wgt-new-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_sdk_tag_follows_the_wit_version() {
        let wit = host_wit_version();
        assert!(
            SDK_TAG.starts_with(&format!("sdk-{}.{}.", wit.major, wit.minor)),
            "WIT 改版時要一起更新 SDK_TAG"
        );
    }

    #[test]
    fn every_template_is_complete_and_depends_on_the_tagged_sdk() {
        for template in Template::ALL {
            let dir = temp(template.name());
            create(
                &dir,
                "io.github.someone.my_widget",
                "我的小工具",
                template,
                &git(),
            )
            .expect("create");
            let read = |name: &str| fs::read_to_string(dir.join(name)).expect(name);
            for name in ["Cargo.toml", "manifest.toml", "README.md", "src/lib.rs"] {
                assert!(!read(name).contains("{{"), "{name} 還有沒填的欄位");
            }
            let cargo: toml::Value = toml::from_str(&read("Cargo.toml")).expect("Cargo.toml");
            assert_eq!(cargo["package"]["name"].as_str(), Some("widget-my-widget"));
            assert_eq!(
                cargo["dependencies"]["deskkit-sdk"]["tag"].as_str(),
                Some(SDK_TAG)
            );
            assert!(cargo.get("workspace").is_some());
            let manifest = WidgetManifest::from_toml_str(&read("manifest.toml")).expect("manifest");
            assert_eq!(manifest.widget.author, "someone");
            assert!(manifest.widget.sizes.len() >= 3);
            // 不覆寫既有專案
            assert!(create(&dir, "io.github.someone.other", "X", template, &git()).is_err());
            let _ = fs::remove_dir_all(&dir);
        }
        assert!(Template::parse("nope").is_err());
        assert_eq!(Template::parse("clock").expect("clock"), Template::Clock);
    }

    #[test]
    fn bad_names_reserved_ids_and_bad_sdk_folders_leave_nothing_behind() {
        let dir = temp("reject");
        for (id, name) in [
            ("com.example.hello", "a\"b"),
            ("com.example.hello", " "),
            ("com.deskkit.mine", "Mine"),
            ("Not An Id", "Mine"),
        ] {
            assert!(
                create(&dir, id, name, Template::Value, &git()).is_err(),
                "{id} {name}"
            );
        }
        assert!(!dir.exists());
        assert!(SdkSource::from_args(Some("nope"), None, None, None).is_err());
        assert!(SdkSource::from_args(Some("x"), Some("y"), None, None).is_err());
        assert!(SdkSource::from_args(None, Some("a\"b"), None, None).is_err());
    }

    #[test]
    fn a_local_sdk_folder_and_its_workspace_are_supported() {
        let root = temp("root");
        let sdk = root.join("crates").join("deskkit-sdk");
        fs::create_dir_all(&sdk).expect("mkdir");
        fs::write(sdk.join("Cargo.toml"), "").expect("write");
        let source = SdkSource::from_args(None, None, None, Some(root.clone())).expect("env");
        assert_eq!(source, SdkSource::Path(root.clone()));
        let inside = root.join("widgets").join("mine");
        create(&inside, "com.example.mine", "Mine", Template::List, &source).expect("inside");
        let cargo = fs::read_to_string(inside.join("Cargo.toml")).expect("read");
        assert!(
            cargo.contains("path = \"") && !cargo.contains("[workspace]"),
            "{cargo}"
        );
        // 明確指定標籤時不受環境變數影響
        assert!(matches!(
            SdkSource::from_args(None, None, Some("sdk-0.6.1"), Some(root.clone())),
            Ok(SdkSource::Git { .. })
        ));
        let _ = fs::remove_dir_all(&root);
    }
}
