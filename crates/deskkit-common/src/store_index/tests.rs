use std::time::{SystemTime, UNIX_EPOCH};

use ed25519_dalek::{Signer as _, SigningKey};
use serde_json::{Value, json};

use super::*;
use crate::trust::sha256_hex;

const REPO: &str = "example-org/deskkit-widgets";

/// 測試當下才產生的金鑰（不寫進版本庫）。
fn fresh_key(salt: &str) -> SigningKey {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let seed = decode_key(&sha256_hex(
        format!("{salt}-{}-{now}", std::process::id()).as_bytes(),
    ))
    .unwrap();
    SigningKey::from_bytes(&seed)
}

fn config_for(keys: &[&SigningKey]) -> StoreConfig {
    let keys: Vec<[u8; 32]> = keys.iter().map(|k| k.verifying_key().to_bytes()).collect();
    StoreConfig::new(REPO, &keys).unwrap()
}

fn hash(fill: &str) -> String {
    sha256_hex(fill.as_bytes())
}

fn widget(id: &str) -> Value {
    let short = id.rsplit('.').next().unwrap();
    let release = format!("https://github.com/{REPO}/releases/download/{id}-1.2.0");
    json!({
        "id": id, "name": "喝水紀錄", "description": "點一下記一杯，看今天喝了多少",
        "category": "life", "owner": "Example-Mochi", "license": "MIT",
        "source": format!("https://github.com/{REPO}/tree/3f2a9c1d3f2a9c1d3f2a9c1d3f2a9c1d3f2a9c1d/widgets/{id}"),
        "review": format!("https://github.com/{REPO}/pull/128"),
        "latest": {
            "version": "1.2.0", "published": "2026-12-18",
            "min_host_version": "0.11.0", "wit_version": "0.6.0",
            "package": {"url": format!("{release}/{short}-1.2.0.dkwidget"), "size": 217_088, "sha256": hash("package")},
            "manifest_sha256": hash("manifest"), "wasm_sha256": hash("wasm"),
            "permissions": {"telemetry": ["cpu.utility"], "filesystem": "isolated_data", "clipboard_write": true,
                "open_uri_domains": [], "host_actions": []},
            "styles": [
                {"value": "ring", "label": "圓環", "sizes": ["small_2x2", "medium_4x2"]},
                {"value": "cups", "label": "杯數", "sizes": ["medium_4x2"]}
            ],
            "previews": {"url": format!("{release}/previews.zip"), "size": 184_320, "sha256": hash("previews")}
        }
    })
}

fn sample() -> Value {
    json!({
        "schema": 1, "sequence": 128, "generated": "2026-12-25T02:12:00Z",
        "widgets": [widget("io.github.example-mochi.water")],
        "revoked": [{"id": "io.github.sample-dev-02.example", "wasm_sha256": [hash("bad")],
            "reason": "會把使用者帶到誤導的網站", "date": "2026-12-20"}]
    })
}

fn host() -> (Version, Version) {
    (Version::new(0, 12, 0), Version::new(0, 6, 0))
}

/// 簽好再打開，只看小工具清單。
fn open(value: &Value, seen: u64) -> Result<StoreIndex, IndexError> {
    open_whole(value, seen)?.listing
}

/// 簽好再打開（簽章正確，只測內容規則）。
fn open_whole(value: &Value, seen: u64) -> Result<OpenedIndex, IndexError> {
    let key = fresh_key("open");
    let bytes = serde_json::to_vec(value).unwrap();
    let signature = key.sign(&bytes).to_bytes();
    let (host, wit) = host();
    open_index(&config_for(&[&key]), &bytes, &signature, seen, &host, &wit)
}

fn at<'a>(value: &'a mut Value, pointer: &str) -> &'a mut Value {
    value.pointer_mut(pointer).expect(pointer)
}

#[test]
fn the_shipped_store_is_not_configured() {
    // 倉庫與金鑰建立之前，社群功能必須完全關閉
    assert_eq!(shipped_store(), None);
}

#[test]
fn incomplete_configurations_are_refused() {
    let key = fresh_key("config").verifying_key().to_bytes();
    assert!(StoreConfig::new(REPO, &[key]).is_some());
    assert!(StoreConfig::new(REPO, &[]).is_none(), "no key");
    for repo in ["", "deskkit-widgets", "a/b/c", "a/..", "a b/c", "/x", "x/"] {
        assert!(StoreConfig::new(repo, &[key]).is_none(), "{repo}");
    }
    // 弱公鑰（單位元素）可以讓任何內容都有合法簽章
    let mut identity = [0u8; 32];
    identity[0] = 1;
    assert!(StoreConfig::new(REPO, &[identity]).is_none());
    assert!(StoreConfig::new(REPO, &[key, identity]).is_none());
    assert!(StoreConfig::from_hex(REPO, &["zz"]).is_none());
    assert!(StoreConfig::from_hex(REPO, &SHIPPED_STORE_KEYS).is_none());
}

#[test]
fn a_signed_index_is_read_in_full() {
    let index = open(&sample(), 0).unwrap();
    assert_eq!((index.sequence, index.widgets.len()), (128, 1));
    let widget = index.get("io.github.example-mochi.water").unwrap();
    assert_eq!(widget.latest.version, Version::new(1, 2, 0));
    let style = &widget.latest.styles[0];
    assert_eq!(style.sizes(), [WidgetSize::Small2x2, WidgetSize::Medium4x2]);
    assert_eq!(
        style.preview_name(WidgetSize::Medium4x2, true),
        "ring_medium_4x2_dark.png"
    );
    assert!(widget.latest.expected_digests().validate().is_ok());
    let summary = widget.consent_summary(None);
    assert_eq!(summary.items.len(), 3);
    assert_eq!(summary.author.as_deref(), Some("Example-Mochi"));
}

#[test]
fn either_shipped_key_is_accepted_and_no_other() {
    let (active, backup, stranger) = (fresh_key("a"), fresh_key("b"), fresh_key("c"));
    let config = config_for(&[&active, &backup]);
    let bytes = serde_json::to_vec(&sample()).unwrap();
    let (host, wit) = host();
    let result = |signature: &[u8]| open_index(&config, &bytes, signature, 0, &host, &wit);
    assert!(result(&active.sign(&bytes).to_bytes()).is_ok());
    assert!(result(&backup.sign(&bytes).to_bytes()).is_ok());
    assert_eq!(
        result(&stranger.sign(&bytes).to_bytes()),
        Err(IndexError::BadSignature)
    );
}

#[test]
fn any_changed_byte_or_malformed_signature_is_refused() {
    let key = fresh_key("tamper");
    let config = config_for(&[&key]);
    let bytes = serde_json::to_vec(&sample()).unwrap();
    let signature = key.sign(&bytes).to_bytes();
    let (host, wit) = host();
    let result = |b: &[u8], s: &[u8]| open_index(&config, b, s, 0, &host, &wit);
    for position in [0, bytes.len() / 2, bytes.len() - 1] {
        let mut changed = bytes.clone();
        changed[position] ^= 1;
        assert_eq!(result(&changed, &signature), Err(IndexError::BadSignature));
    }
    let mut longer = bytes.clone();
    longer.push(b' ');
    assert_eq!(result(&longer, &signature), Err(IndexError::BadSignature));
    for position in [0, 40, 63] {
        let mut changed = signature;
        changed[position] ^= 1;
        assert_eq!(result(&bytes, &changed), Err(IndexError::BadSignature));
    }
    for length in [0, 63, 65, 128] {
        assert_eq!(
            result(&bytes, &vec![0u8; length]),
            Err(IndexError::BadSignature)
        );
    }
}

#[test]
fn an_oversized_index_is_refused_even_when_signed() {
    let key = fresh_key("size");
    let bytes = vec![b' '; MAX_INDEX_BYTES + 1];
    let signature = key.sign(&bytes).to_bytes();
    let (host, wit) = host();
    assert_eq!(
        open_index(&config_for(&[&key]), &bytes, &signature, 0, &host, &wit),
        Err(IndexError::TooLarge)
    );
}

#[test]
fn an_older_sequence_is_a_replay_and_the_same_one_is_not() {
    assert!(open(&sample(), 128).is_ok());
    assert_eq!(
        open(&sample(), 129),
        Err(IndexError::Replayed {
            seen: 129,
            found: 128
        })
    );
}

#[test]
fn an_unknown_schema_is_reported_even_when_nothing_else_is_understood() {
    let future = json!({"schema": 2, "something": "else"});
    assert_eq!(open(&future, 0), Err(IndexError::UnknownSchema(2)));
}

/// 一個欄位的位置與要換上的壞值。
type Fault = (&'static str, Value);

fn content_faults() -> Vec<Fault> {
    let other = "https://github.com/someone-else/deskkit-widgets";
    let own = format!("https://github.com/{REPO}");
    vec![
        ("/sequence", json!(0)),
        ("/sequence", json!(-1)),
        ("/generated", json!("yesterday")),
        ("/generated", json!("2026-12-25T25:00:00Z")),
        ("/widgets/0/id", json!("com.deskkit.clock")),
        ("/widgets/0/id", json!("../evil")),
        ("/widgets/0/name", json!("")),
        ("/widgets/0/name", json!("喝水\u{202e}紀錄")),
        ("/widgets/0/name", json!("喝水\u{200b}紀錄")),
        ("/widgets/0/name", json!("名".repeat(65))),
        ("/widgets/0/description", json!("第一行\n第二行")),
        ("/widgets/0/owner", json!("not an account")),
        ("/widgets/0/license", json!("")),
        ("/widgets/0/category", json!("gardening")),
        (
            "/widgets/0/source",
            json!(format!(
                "{own}/tree/3f2a9c1/widgets/io.github.example-mochi.water"
            )),
        ),
        ("/widgets/0/review", json!(format!("{own}/pull/"))),
        ("/widgets/0/source", json!(format!("{other}/tree/x"))),
        ("/widgets/0/source", json!(format!("{own}/tree/../../x"))),
        ("/widgets/0/review", json!(format!("{own}/pull/1?x=1"))),
        ("/widgets/0/review", json!("javascript:alert(1)")),
        ("/widgets/0/latest/version", json!("1.2")),
        ("/widgets/0/latest/version", json!("1.2.0-beta.1")),
        ("/widgets/0/latest/published", json!("2026-02-30")),
        (
            "/widgets/0/latest/package/url",
            json!(format!("{other}/releases/download/a/a.dkwidget")),
        ),
        (
            "/widgets/0/latest/package/url",
            json!(format!("{own}/releases/download/a/a.cwasm")),
        ),
        (
            "/widgets/0/latest/package/url",
            json!(format!("{own}/releases/download/a/%2e%2e/a.dkwidget")),
        ),
        ("/widgets/0/latest/package/size", json!(0)),
        (
            "/widgets/0/latest/package/size",
            json!(MAX_STORE_PACKAGE_BYTES + 1),
        ),
        ("/widgets/0/latest/package/sha256", json!("9b0c")),
        ("/widgets/0/latest/manifest_sha256", json!("A".repeat(64))),
        ("/widgets/0/latest/wasm_sha256", json!("")),
        (
            "/widgets/0/latest/previews/size",
            json!(MAX_STORE_PREVIEWS_BYTES + 1),
        ),
        (
            "/widgets/0/latest/permissions/telemetry",
            json!(["cpu.temperament"]),
        ),
        (
            "/widgets/0/latest/permissions/telemetry",
            json!(["cpu.utility", "cpu.utility"]),
        ),
        (
            "/widgets/0/latest/permissions/filesystem",
            json!("everything"),
        ),
        (
            "/widgets/0/latest/permissions/open_uri_domains",
            json!(["*"]),
        ),
        (
            "/widgets/0/latest/permissions/host_actions",
            json!(["power.lock"]),
        ),
        ("/widgets/0/latest/styles", json!([])),
        ("/widgets/0/latest/styles/0/value", json!("../ring")),
        ("/widgets/0/latest/styles/0/value", json!("cups")),
        ("/widgets/0/latest/styles/0/value", json!("CUPS")),
        ("/widgets/0/latest/styles/0/sizes", json!(["huge_9x9"])),
        ("/widgets/0/latest/styles/0/sizes", json!([])),
    ]
}

#[test]
fn one_bad_field_rejects_the_whole_index() {
    for (pointer, bad) in content_faults() {
        let mut value = sample();
        // 旁邊放一個完全正確的小工具：不能只略過壞的那一筆
        at(&mut value, "/widgets")
            .as_array_mut()
            .unwrap()
            .push(widget("io.github.demo-author-c.breath"));
        assert!(open(&value, 0).is_ok(), "the untouched index is fine");
        *at(&mut value, pointer) = bad.clone();
        assert!(
            matches!(open(&value, 0), Err(IndexError::Invalid(_))),
            "{pointer} = {bad}"
        );
    }
}

#[test]
fn missing_fields_duplicates_and_unknown_permissions_are_refused() {
    for (parent, field) in [
        ("", "sequence"),
        ("", "widgets"),
        ("", "generated"),
        ("/widgets/0", "owner"),
        ("/widgets/0/latest", "permissions"),
        ("/widgets/0/latest/permissions", "clipboard_write"),
        ("/widgets/0/latest", "wasm_sha256"),
    ] {
        let mut value = sample();
        at(&mut value, parent)
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(open(&value, 0).is_err(), "{parent}/{field}");
    }
    let mut twice = sample();
    let copy = twice["widgets"][0].clone();
    twice["widgets"].as_array_mut().unwrap().push(copy);
    assert!(open(&twice, 0).is_err(), "the same id twice");
    // 看不懂的權限欄位：使用者不會看到，不能當作沒有
    let mut hidden = sample();
    hidden["widgets"][0]["latest"]["permissions"]["network_http"] = json!(["example.com"]);
    assert!(open(&hidden, 0).is_err());
    // 其他地方多出來的欄位是相容的新增
    let mut extra = sample();
    extra["widgets"][0]["homepage"] = json!("later");
    assert!(open(&extra, 0).is_ok());
}

#[test]
fn a_widget_for_a_newer_deskkit_does_not_hide_the_list_from_older_ones() {
    let mut value = sample();
    value["widgets"][0]["latest"]["min_host_version"] = json!("0.20.0");
    value["widgets"][0]["latest"]["permissions"]["telemetry"] = json!(["weather.pollen"]);
    value["widgets"][0]["category"] = json!("gardening");
    value["widgets"][0]["latest"]["styles"][0]["sizes"] = json!(["medium_4x2", "huge_9x9"]);
    let index = open(&value, 0).unwrap();
    let latest = &index.widgets[0].latest;
    let (host, wit) = host();
    assert!(!latest.runs_on(&host, &wit), "shown as not installable");
    assert_eq!(latest.styles[0].sizes(), [WidgetSize::Medium4x2]);
    // 即使要求更新的 DeskKit，已知但不收的動作仍然拒絕
    value["widgets"][0]["latest"]["permissions"]["host_actions"] = json!(["power.lock"]);
    assert!(open(&value, 0).is_err());
}

/// 依序套用幾份索引後的撤銷紀錄。
fn revocations_after(documents: &[&Value]) -> RevocationSet {
    let mut set = RevocationSet::default();
    for document in documents {
        set.apply(open_whole(document, 0).unwrap().revocations);
    }
    set
}

#[test]
fn revocations_match_the_wasm_hash_and_nothing_else() {
    let set = revocations_after(&[&sample()]);
    let entry = set.find(&hash("bad").to_uppercase()).unwrap();
    assert_eq!(entry.reason, "會把使用者帶到誤導的網站");
    assert_eq!((entry.date.as_str(), entry.sequence), ("2026-12-20", 128));
    assert!(set.find(&hash("wasm")).is_none());
    assert!(set.find("").is_none());
}

#[test]
fn a_rejected_list_still_delivers_its_revocations() {
    for (pointer, bad) in content_faults() {
        if pointer == "/sequence" {
            continue;
        }
        let mut value = sample();
        *at(&mut value, pointer) = bad.clone();
        let opened = open_whole(&value, 0).unwrap();
        assert!(opened.listing.is_err(), "{pointer} = {bad}");
        let mut set = RevocationSet::default();
        set.apply(opened.revocations);
        assert!(set.find(&hash("bad")).is_some(), "{pointer} = {bad}");
    }
    let mut no_list = sample();
    no_list["widgets"] = json!("garbage");
    assert!(revocations_after(&[&no_list]).find(&hash("bad")).is_some());
}

#[test]
fn a_malformed_revocation_drops_neither_the_others_nor_its_own_valid_hashes() {
    let mut value = sample();
    value["revoked"] = json!([
        "not an object",
        {"id": "io.github.a.b"},
        {"id": "io.github.a.b", "wasm_sha256": "not a list"},
        {"id": "../x", "wasm_sha256": [hash("one"), "aa11", 7], "reason": "第一行\n第二行", "date": "soon"},
        {"id": "io.github.a.c", "wasm_sha256": [hash("two")], "reason": "好的", "date": "2026-12-20",
            "severity": "from a later version"},
    ]);
    let opened = open_whole(&value, 0).unwrap();
    assert!(opened.listing.is_ok(), "the list does not depend on them");
    let mut set = RevocationSet::default();
    set.apply(opened.revocations);
    let one = set.find(&hash("one")).unwrap();
    assert_eq!((one.id.as_str(), one.reason.as_str()), ("", ""));
    assert_eq!(set.find(&hash("two")).unwrap().reason, "好的");
}

#[test]
fn revocations_are_kept_until_a_newer_index_withdraws_them() {
    let first = sample();
    let mut silent = sample();
    silent["sequence"] = json!(129);
    silent["revoked"] = json!([]);
    let mut withdrawing = silent.clone();
    withdrawing["revocations_withdrawn"] = json!([hash("bad")]);
    let mut again = withdrawing.clone();
    again["sequence"] = json!(130);
    again["revoked"] = sample()["revoked"].clone();
    let revoked = |documents: &[&Value]| revocations_after(documents).find(&hash("bad")).is_some();
    assert!(revoked(&[&first, &silent]), "leaving it out is not enough");
    assert!(!revoked(&[&first, &withdrawing]));
    assert!(revoked(&[&first, &withdrawing, &again]), "listed wins");
    let mut same_sequence = withdrawing.clone();
    same_sequence["sequence"] = json!(128);
    assert!(revoked(&[&first, &same_sequence]), "only a newer index");
}

#[test]
fn a_replayed_or_unsigned_index_changes_no_revocation() {
    assert!(matches!(
        open_whole(&sample(), 200),
        Err(IndexError::Replayed { .. })
    ));
}

#[test]
fn stored_revocations_round_trip() {
    let set = revocations_after(&[&sample()]);
    let text = serde_json::to_string(&set).unwrap();
    assert_eq!(serde_json::from_str::<RevocationSet>(&text).unwrap(), set);
}

fn manifest(permissions: &str, version: &str) -> WidgetManifest {
    WidgetManifest::from_toml_str(&format!(
        "[widget]\nid = \"io.github.example-mochi.water\"\nname = \"喝水紀錄\"\nversion = \"{version}\"\n\
         min_host_version = \"0.11.0\"\nsizes = [\"medium_4x2\"]\ndefault_size = \"medium_4x2\"\n\
         [permissions]\n{permissions}\n[refresh]\nmode = \"telemetry_push\"\npreferred_interval_ms = 1000\n"
    ))
    .unwrap()
}

#[test]
fn the_downloaded_manifest_must_ask_for_exactly_what_was_shown() {
    let same =
        "telemetry = [\"cpu.utility\"]\nfilesystem = \"isolated_data\"\nclipboard_write = true";
    let index = open(&sample(), 0).unwrap();
    let widget = &index.widgets[0];
    assert!(widget.describes(&manifest(same, "1.2.0")));
    assert!(!widget.describes(&manifest(same, "1.2.1")), "version");
    for more in [
        "open_uri = true",
        "notifications = true",
        "network_http = [\"example.com\"]",
        "host_actions = [\"media.control\"]",
    ] {
        let asked = manifest(&format!("{same}\n{more}"), "1.2.0");
        assert!(!widget.describes(&asked), "{more}");
    }
    assert!(!widget.describes(&manifest("clipboard_write = true", "1.2.0")));
}

#[test]
fn an_update_marks_only_the_permissions_it_adds() {
    let index = open(&sample(), 0).unwrap();
    let old = manifest(
        "telemetry = [\"cpu.utility\"]\nfilesystem = \"isolated_data\"",
        "1.1.0",
    );
    let summary = index.widgets[0].consent_summary(Some(&old));
    assert_eq!(summary.added_count(), 1);
    let added: Vec<&str> = summary
        .items
        .iter()
        .filter(|item| item.newly_added)
        .map(|item| item.key.as_str())
        .collect();
    assert_eq!(added, ["clipboard_write"]);
}

/// 與社群倉庫的產生器共用的樣本（`community-repo/tests/golden`）。
#[test]
fn the_golden_samples_shared_with_the_generator_are_judged_the_same() {
    #[derive(serde::Deserialize)]
    struct Case {
        name: String,
        expect: String,
        revoked: Vec<String>,
        installable: Vec<String>,
    }
    #[derive(serde::Deserialize)]
    struct Golden {
        repo: String,
        public_key: String,
        host_version: Version,
        wit_version: Version,
        seen_sequence: u64,
        cases: Vec<Case>,
    }
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../community-repo/tests/golden");
    let read = |name: &str| std::fs::read(dir.join(name)).expect(name);
    let golden: Golden = serde_json::from_slice(&read("golden.json")).unwrap();
    let config = StoreConfig::from_hex(&golden.repo, &[golden.public_key.as_str()]).unwrap();
    let (host, wit) = (&golden.host_version, &golden.wit_version);
    let mut wrong = Vec::new();
    for case in &golden.cases {
        let bytes = read(&format!("{}/index.json", case.name));
        let signature = read(&format!("{}/index.json.sig", case.name));
        let opened = open_index(&config, &bytes, &signature, golden.seen_sequence, host, wit);
        let (verdict, revoked, installable) = match opened {
            Err(_) => ("reject", Vec::new(), Vec::new()),
            Ok(opened) => {
                let mut set = RevocationSet::default();
                set.apply(opened.revocations);
                let revoked: Vec<String> = set.entries.into_keys().collect();
                match opened.listing {
                    Err(_) => ("reject_list", revoked, Vec::new()),
                    Ok(index) => {
                        let ids = index.widgets.iter().filter(|w| w.latest.runs_on(host, wit));
                        ("accept", revoked, ids.map(|w| w.id.clone()).collect())
                    }
                }
            }
        };
        if verdict != case.expect || revoked != case.revoked || installable != case.installable {
            wrong.push(format!(
                "{}: {verdict} {revoked:?} {installable:?}",
                case.name
            ));
        }
    }
    assert!(golden.cases.len() >= 20 && wrong.is_empty(), "{wrong:#?}");
}
