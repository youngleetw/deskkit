use super::*;

const SDK: &str = r#"{ git = "https://github.com/example/deskkit", tag = "sdk-0.6.0" }"#;
const REV: &str = "0123456789abcdef0123456789abcdef01234567";

fn allowed() -> AllowedCrates {
    AllowedCrates::parse(&format!(
        "[sdk]\ngit = \"https://github.com/example/deskkit\"\ntag = \"sdk-0.6.0\"\nrev = \"{REV}\"\n[direct]\nlibm = \"0.2\"\n[transitive]\nserde = \"1.0.100 || ^2\"\n"
    ))
    .expect("allowed")
}

/// 用完即刪的假倉庫與專案。
struct Repo(PathBuf);

impl Repo {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("wgt-rules-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("widgets").join(ID).join("src")).expect("mkdir");
        let root = fs::canonicalize(root).expect("canonical");
        let repo = Self(root);
        for (name, text) in [
            ("Cargo.toml", cargo_toml()),
            ("Cargo.lock", lock_toml()),
            ("manifest.toml", manifest_toml("")),
            (
                "README.md",
                "顯示今天喝了幾杯水，點一下記一杯。不需要任何權限，資料只留在這台電腦上。".into(),
            ),
            ("LICENSE", "x".repeat(300)),
            (
                "src/lib.rs",
                "#![forbid(unsafe_code)]\npub fn f() {}\n".into(),
            ),
        ] {
            repo.write(name, &text);
        }
        repo
    }

    fn project(&self) -> PathBuf {
        self.0.join("widgets").join(ID)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.project().join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }

    fn rules(&self) -> StoreRules {
        StoreRules {
            root: Some(self.0.clone()),
            allowed: allowed(),
        }
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const ID: &str = "io.github.someone.water";

fn manifest_toml(extra: &str) -> String {
    format!(
        "[widget]\nid = \"{ID}\"\nname = \"喝水紀錄\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\", \"medium_4x2\"]\ndefault_size = \"small_2x2\"\ndescription = \"點一下記一杯\"\ncategory = \"life\"\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 60000\n{extra}"
    )
}

fn manifest(extra: &str) -> WidgetManifest {
    WidgetManifest::from_toml_str(&manifest_toml(extra)).expect("manifest")
}

fn cargo_toml() -> String {
    format!(
        "[package]\nname = \"widget-water\"\nversion = \"1.0.0\"\nlicense = \"MIT\"\n[lib]\ncrate-type = [\"rlib\", \"cdylib\"]\n[features]\nwasm-component = [\"deskkit-sdk/wasm-component\"]\n[dependencies]\ndeskkit-sdk = {SDK}\n[workspace]\n"
    )
}

fn lock_toml() -> String {
    format!(
        "version = 4\n[[package]]\nname = \"widget-water\"\nversion = \"1.0.0\"\n[[package]]\nname = \"deskkit-sdk\"\nversion = \"0.11.0\"\nsource = \"git+https://github.com/example/deskkit?tag=sdk-0.6.0#{REV}\"\n[[package]]\nname = \"serde\"\nversion = \"1.0.200\"\nsource = \"{CRATES_IO}\"\nchecksum = \"ab\"\n"
    )
}

fn parsed(text: &str) -> Table {
    toml::from_str(text).expect("toml")
}

/// 不通過，而且問題提到 `word`、每個問題都有修法。
#[track_caller]
fn fails(finding: &Finding, word: &str) {
    let problems = match &finding.outcome {
        Outcome::Fail(problems) => problems.as_slice(),
        _ => &[],
    };
    assert!(!problems.is_empty(), "應該不通過: {finding:?}");
    assert!(
        problems.iter().any(|p| p.what.contains(word)),
        "沒有提到「{word}」: {problems:?}"
    );
    assert!(problems.iter().all(|p| !p.fix.is_empty()));
}

#[track_caller]
fn passes(finding: &Finding) {
    assert!(!finding.failed(), "{}", finding.text());
}

#[test]
fn a_complete_project_passes_every_rule() {
    let repo = Repo::new("ok");
    let findings = check(&repo.project(), &manifest(""), &repo.rules(), false);
    for finding in &findings {
        assert!(
            matches!(finding.outcome, Outcome::Pass(_)),
            "{}",
            finding.text()
        );
    }
    assert_eq!(findings.len(), 14);
}

#[test]
fn id_must_name_a_github_account() {
    passes(&check_id("io.github.some-one.water", false));
    passes(&check_id("com.deskkit.time", true));
    fails(&check_id("com.deskkit.time", false), "官方保留");
    for bad in [
        "com.example.water",
        "io.github.water",
        "io.github.someone.a.b",
        "io.github.some--one.water",
        "io.github.some_one.water",
    ] {
        fails(&check_id(bad, false), "io.github");
        // --official 只免除保留前綴
        fails(&check_id(bad, true), "io.github");
    }
}

#[test]
fn folder_must_match_the_id() {
    let repo = Repo::new("folder");
    passes(&check_folder(&repo.project(), ID, Some(&repo.0)));
    fails(
        &check_folder(&repo.project(), "io.github.someone.other", Some(&repo.0)),
        "與 ID 不同",
    );
    assert!(matches!(
        check_folder(&repo.project(), ID, None).outcome,
        Outcome::Skip(_)
    ));
}

#[test]
fn version_has_three_plain_numbers() {
    let v = |text: &str| Version::parse(text).expect("version");
    passes(&check_version(&v("1.2.3")));
    fails(&check_version(&v("1.2.3-rc.1")), "後綴");
    fails(&check_version(&v("1.2.3+build")), "後綴");
}

#[test]
fn name_must_not_look_like_another_widget() {
    let others = vec![("Water Log".to_string(), "io.github.a.b".to_string())];
    passes(&check_name("喝水紀錄", &others));
    for (bad, word) in [
        ("DeskKit 時鐘", "DeskKit"),
        ("ＤｅｓｋＫｉｔ", "DeskKit"),
        ("官方天氣", "官方"),
        ("Official Clock", "Official"),
        ("鬧 鐘", "官方小工具「鬧鐘」"),
        ("water  LOG", "已上架"),
        ("喝水\u{200b}", "看不見"),
    ] {
        fails(&check_name(bad, &others), word);
    }
}

#[test]
fn official_names_match_the_official_widgets() {
    let widgets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../widgets");
    let mut found: Vec<String> = fs::read_dir(widgets)
        .expect("widgets")
        .flatten()
        .filter_map(|e| read_toml(&e.path().join(PACKAGE_MANIFEST_FILE)).ok())
        .filter_map(|m| Some(m.get("widget")?.get("name")?.as_str()?.to_string()))
        .collect();
    let mut known = OFFICIAL_NAMES.map(str::to_string).to_vec();
    found.sort_unstable();
    known.sort_unstable();
    assert_eq!(found, known, "官方小工具改名或新增時要更新 OFFICIAL_NAMES");
}

#[test]
fn names_of_published_widgets_are_found() {
    let repo = Repo::new("names");
    let other = repo.0.join("widgets").join("io.github.a.b");
    fs::create_dir_all(&other).expect("mkdir");
    fs::write(
        other.join("manifest.toml"),
        "[widget]\nname = \"喝 水紀錄\"\nid = \"io.github.a.b\"\n",
    )
    .expect("write");
    let names = other_names(&repo.project(), &repo.rules());
    assert_eq!(
        names,
        [("喝 水紀錄".to_string(), "io.github.a.b".to_string())]
    );
    fails(&check_name("喝水紀錄", &names), "io.github.a.b");
}

#[test]
fn description_and_category_are_required() {
    passes(&check_description(&manifest("")));
    let mut m = manifest("");
    m.widget.description = " ".into();
    fails(&check_description(&m), "說明是空的");
    let mut m = manifest("");
    m.widget.category = "其他東西".into();
    fails(&check_description(&m), "類別");
}

fn with_styles(options: &[(&str, &str)]) -> WidgetManifest {
    let mut text = format!(
        "\n[[config]]\nkey = \"display_style\"\nlabel = \"風格\"\ntype = \"choice\"\ndefault = \"{}\"\npresentation = \"tiles\"\n",
        options[0].0
    );
    for (value, label) in options {
        let _ = write!(
            text,
            "\n[[config.options]]\nvalue = \"{value}\"\nlabel = \"{label}\"\n"
        );
    }
    manifest(&text)
}

#[test]
fn styles_have_usable_unique_names() {
    passes(&check_styles(&manifest("")));
    passes(&check_styles(&with_styles(&[
        ("ring", "圓環"),
        ("cups", "杯數"),
    ])));
    fails(
        &check_styles(&with_styles(&[("ring", "圓環"), ("Ring", "大圓環")])),
        "「圓環」與「大圓環」",
    );
    fails(
        &check_styles(&with_styles(&[("ring", "圓環"), ("a b", "空白")])),
        "不能當檔名",
    );
    let long = "長".repeat(MAX_STYLE_LABEL_CHARS + 1);
    fails(
        &check_styles(&with_styles(&[("ring", "圓環"), ("long", &long)])),
        "太長",
    );
    let many: Vec<(String, String)> = (0..=MAX_STORE_STYLES)
        .map(|i| (format!("s{i}"), format!("樣式{i}")))
        .collect();
    let many: Vec<(&str, &str)> = many.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    fails(&check_styles(&with_styles(&many)), "17 種");
}

#[test]
fn permissions_stay_inside_the_first_version_scope() {
    let check = |text: &str| check_permissions(&manifest(text).permissions);
    passes(&check(""));
    passes(&check(
        "[permissions]\ntelemetry = [\"cpu.utility\"]\nfilesystem = \"isolated_data\"\nclipboard_write = true\nopen_uri = true\nopen_uri_domains = [\"example.com\"]\nhost_actions = [\"media.control\", \"audio.control\"]\n",
    ));
    fails(
        &check("[permissions]\nnetwork_http = [\"example.com\"]\n"),
        "連網",
    );
    fails(&check("[permissions]\nopen_uri = true\n"), "任何網站");
    fails(
        &check("[permissions]\nhost_actions = [\"power.lock\", \"media.control\"]\n"),
        "power.lock",
    );
    for domain in ["Example.com", "example.com.", "127.0.0.1"] {
        fails(
            &check(&format!(
                "[permissions]\nopen_uri = true\nopen_uri_domains = [\"{domain}\"]\n"
            )),
            domain,
        );
    }
    let p = ManifestPermissionsSection {
        notifications: true,
        ..ManifestPermissionsSection::default()
    };
    fails(&check_permissions(&p), "通知");
}

#[test]
fn only_expected_files_are_accepted() {
    let repo = Repo::new("files");
    repo.write("target/debug/x.exe", "x");
    repo.write("assets/icon.png", "x");
    passes(&check_files(&repo.project()));
    for (name, word) in [
        ("build.rs", "build.rs"),
        ("Build.RS", "Build.RS"),
        (".cargo/config.toml", ".cargo/config.toml"),
        ("rust-toolchain.toml", "rust-toolchain.toml"),
        ("src/data.bin", "src/data.bin"),
        ("tool.exe", "tool.exe"),
    ] {
        repo.write(name, "x");
        fails(&check_files(&repo.project()), word);
        fs::remove_file(repo.project().join(name)).expect("remove");
    }
    passes(&check_files(&repo.project()));
    let big = "x".repeat(usize::try_from(MAX_SOURCE_FILE_BYTES).expect("size") + 1);
    repo.write("src/a.txt", &big);
    fails(&check_files(&repo.project()), "KiB");
    repo.write("src/b.txt", &big);
    fails(&check_files(&repo.project()), "合計");
    for i in 0..=MAX_SOURCE_FILES {
        repo.write(&format!("src/f{i}.txt"), "x");
    }
    fails(&check_files(&repo.project()), "超過");
}

#[test]
fn sources_must_forbid_unsafe_and_stay_in_the_project() {
    let repo = Repo::new("sources");
    passes(&check_sources(&repo.project()));
    repo.write("src/lib.rs", "pub fn f() {}\n");
    fails(&check_sources(&repo.project()), "沒有宣告禁止 unsafe");
    repo.write("src/lib.rs", "#![forbid(unsafe_code)]\n");
    repo.write("src/other.rs", "\nfn f() { unsafe {} }\n");
    fails(&check_sources(&repo.project()), "src/other.rs 第 2 行");
}

#[test]
fn cargo_toml_has_no_build_steps() {
    passes(&check_cargo_toml(&Ok(parsed(&cargo_toml()))));
    for (from, to, word) in [
        (
            "license = \"MIT\"",
            "license = \"MIT\"\nbuild = \"x.rs\"",
            "build",
        ),
        (
            "license = \"MIT\"",
            "license = \"MIT\"\nlinks = \"z\"",
            "links",
        ),
        ("[lib]", "[lib]\nproc-macro = true", "proc-macro"),
        ("[lib]", "[lib]\npath = \"../x.rs\"", "path"),
        (", \"cdylib\"", "", "cdylib"),
        (
            "[workspace]",
            "[workspace]\nmembers = [\"x\"]",
            "[workspace] 有內容",
        ),
        ("[workspace]\n", "", "沒有 [workspace]"),
        (
            "[workspace]",
            "[workspace]\n[build-dependencies]\ncc = \"1\"",
            "[build-dependencies]",
        ),
        (
            "[workspace]",
            "[workspace]\n[patch.crates-io]\nserde = { path = \"x\" }",
            "[patch]",
        ),
        (
            "[workspace]",
            "[workspace]\n[target.x.dependencies]\ncc = \"1\"",
            "[target]",
        ),
        ("[\"deskkit-sdk/wasm-component\"]", "[]", "wasm-component"),
        ("name = \"widget-water\"", "", "name"),
    ] {
        let text = cargo_toml().replacen(from, to, 1);
        fails(&check_cargo_toml(&Ok(parsed(&text))), word);
    }
    fails(
        &check_cargo_toml(&Err("讀不到 Cargo.toml".into())),
        "Cargo.toml",
    );
}

#[test]
fn dependencies_come_from_the_allowlist() {
    let check = |deps: &str| {
        let text = cargo_toml().replace("[workspace]", &format!("{deps}\n[workspace]"));
        check_dependencies(&Ok(parsed(&text)), &allowed())
    };
    passes(&check("libm = \"0.2\""));
    passes(&check(
        "libm = { version = \"0.2\", default-features = false }",
    ));
    fails(&check("reqwest = \"0.12\""), "reqwest");
    // 只在間接名單裡的套件不能直接使用
    fails(&check("serde = \"1\""), "serde");
    fails(
        &check("libm = { git = \"https://example.com/x\" }"),
        "crates.io",
    );
    fails(
        &check("libm = { version = \"0.2\", package = \"evil\" }"),
        "crates.io",
    );
    fails(&check("[dev-dependencies]\nproptest = \"1\""), "proptest");
    for sdk in [
        "{ path = \"../deskkit\" }",
        "{ git = \"https://github.com/evil/deskkit\", tag = \"sdk-0.6.0\" }",
        "{ git = \"https://github.com/example/deskkit\", branch = \"main\" }",
        "\"0.6\"",
    ] {
        let text = cargo_toml().replace(SDK, sdk);
        fails(
            &check_dependencies(&Ok(parsed(&text)), &allowed()),
            "指定的標籤",
        );
    }
    let without = cargo_toml().replace(&format!("deskkit-sdk = {SDK}"), "");
    fails(
        &check_dependencies(&Ok(parsed(&without)), &allowed()),
        "沒有 deskkit-sdk",
    );
}

#[test]
fn the_lock_file_lists_only_allowed_packages() {
    let repo = Repo::new("lock");
    let cargo = Ok(parsed(&cargo_toml()));
    let run =
        |allowed: &AllowedCrates, in_store| check_lock(&repo.project(), &cargo, allowed, in_store);
    passes(&run(&allowed(), true));
    for (from, to, word) in [
        ("1.0.200", "0.9.0", "serde 0.9.0"),
        ("\"serde\"", "\"evil\"", "evil"),
        ("checksum = \"ab\"", "", "檢查碼"),
        (
            CRATES_IO,
            "registry+https://example.com/index",
            "example.com",
        ),
        (REV, "ffffffffffffffffffffffffffffffffffffffff", "ffff"),
        ("?tag=sdk-0.6.0", "?branch=main", "branch=main"),
        (
            "version = 4",
            "version = 4\n[[package]]\nname = \"local\"\nversion = \"1.0.0\"",
            "本機資料夾",
        ),
    ] {
        repo.write("Cargo.lock", &lock_toml().replacen(from, to, 1));
        fails(&run(&allowed(), true), word);
    }
    repo.write("Cargo.lock", &lock_toml());
    let mut unpinned = allowed();
    unpinned.sdk_rev.clear();
    passes(&run(&unpinned, false));
    fails(&run(&unpinned, true), "提交雜湊");
    fs::remove_file(repo.project().join("Cargo.lock")).expect("remove");
    fails(&run(&allowed(), true), "Cargo.lock");
}

#[test]
fn license_is_permissive_and_included() {
    let repo = Repo::new("license");
    passes(&check_license(&repo.project(), &Ok(parsed(&cargo_toml()))));
    let with = |license: &str| {
        check_license(
            &repo.project(),
            &Ok(parsed(&cargo_toml().replace("license = \"MIT\"", license))),
        )
    };
    fails(&with("license = \"GPL-3.0-only\""), "GPL-3.0-only");
    fails(&with(""), "沒有寫授權");
    repo.write("LICENSE", "MIT");
    fails(&with("license = \"MIT\""), "授權全文");
}

#[test]
fn readme_is_written_by_the_author() {
    let repo = Repo::new("readme");
    passes(&check_readme(&repo.project()));
    repo.write("README.md", "太短");
    fails(&check_readme(&repo.project()), "太短");
    repo.write("README.md", include_str!("../templates/README.md"));
    fails(&check_readme(&repo.project()), "範本");
}

#[test]
fn the_built_in_allowlist_is_readable_and_the_repository_is_found() {
    let built_in = AllowedCrates::parse(BUILTIN_ALLOWED_CRATES).expect("built-in");
    assert_eq!(built_in.sdk_tag, crate::scaffold::SDK_TAG);
    assert_eq!(built_in.sdk_git, crate::scaffold::SDK_GIT_URL);
    let repo = Repo::new("find");
    assert!(
        StoreRules::find(&repo.project())
            .expect("outside")
            .root
            .is_none()
    );
    fs::write(repo.0.join(OWNERS_FILE), "{}").expect("write");
    fs::write(repo.0.join(ALLOWED_CRATES_FILE), BUILTIN_ALLOWED_CRATES).expect("write");
    let rules = StoreRules::find(&repo.project()).expect("inside");
    assert_eq!(rules.root.as_deref(), Some(repo.0.as_path()));
    fs::write(repo.0.join(ALLOWED_CRATES_FILE), "nope").expect("write");
    assert!(StoreRules::find(&repo.project()).is_err());
}
