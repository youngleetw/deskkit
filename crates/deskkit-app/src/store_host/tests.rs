use std::fs;
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use deskkit_common::archive::write_zip;
use deskkit_common::trust::sha256_hex;
use deskkit_connect::store::StoreReply;
use deskkit_connect::updates::FetchError;
use ed25519_dalek::{Signer as _, SigningKey};
use serde_json::{Value, json};

use super::*;

const REPO: &str = "example-org/deskkit-widgets";
pub const ID: &str = "io.github.example-mochi.water";
pub const NOW: u64 = 1_798_000_000;
const DAY: u64 = 24 * 60 * 60;

/// 記憶體裡的倉庫：記錄每一個請求。
#[derive(Default)]
pub struct FakeStore {
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    asked: Mutex<Vec<String>>,
}

impl StoreSource for FakeStore {
    fn get(
        &self,
        url: &str,
        _etag: Option<&str>,
        max_bytes: u64,
        out: &mut dyn Write,
        _cancel: &AtomicBool,
    ) -> Result<StoreReply, FetchError> {
        self.asked.lock().unwrap().push(url.to_string());
        let files = self.files.lock().unwrap();
        let Some(bytes) = files.get(url) else {
            return Err(FetchError::Offline("fake".to_string()));
        };
        if bytes.len() as u64 > max_bytes {
            return Err(FetchError::Other("too large".to_string()));
        }
        out.write_all(bytes)
            .map_err(|err| FetchError::Other(err.to_string()))?;
        Ok(StoreReply::Body { etag: None })
    }
}

pub struct Bench {
    key: SigningKey,
    pub config: StoreConfig,
    pub store: Arc<FakeStore>,
    pub data: PathBuf,
}

impl Bench {
    pub fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let unique = format!("{tag}-{}-{nanos:x}", std::process::id());
        let mut seed = [0_u8; 32];
        seed.copy_from_slice(&sha256_hex(unique.as_bytes()).as_bytes()[..32]);
        let key = SigningKey::from_bytes(&seed);
        Self {
            config: StoreConfig::new(REPO, &[key.verifying_key().to_bytes()]).unwrap(),
            key,
            store: Arc::default(),
            data: std::env::temp_dir().join(format!("deskkit-store-host-{unique}")),
        }
    }

    fn host(&self) -> StoreHost {
        let source: Arc<dyn StoreSource> = Arc::clone(&self.store) as Arc<dyn StoreSource>;
        StoreHost::new(&self.data, Some(self.config.clone()), source)
    }

    pub fn put(&self, url: String, bytes: Vec<u8>) {
        self.store.files.lock().unwrap().insert(url, bytes);
    }

    fn publish(&self, index: &Value) {
        self.publish_signed_by(&self.key, index);
    }

    fn publish_signed_by(&self, key: &SigningKey, index: &Value) {
        let bytes = serde_json::to_vec(index).unwrap();
        let signature = key.sign(&bytes).to_bytes().to_vec();
        self.put(self.config.index_url(), bytes);
        self.put(self.config.signature_url(), signature);
    }

    /// 放上一個版本的套件與清單。
    pub fn publish_package(&self, sequence: u64, manifest: &str, revoked: &[&str]) {
        self.publish_release(sequence, &Release::new("1.2.0", manifest, WASM), revoked);
    }

    /// 放上 `release` 這個版本的套件與清單。
    pub fn publish_release(&self, sequence: u64, release: &Release<'_>, revoked: &[&str]) {
        self.publish(&index(sequence, release, revoked));
        self.put(package_url(release.version), release.package.clone());
    }

    /// 同樣的內容，但清單以另一把金鑰簽署。
    pub fn publish_forged(&self, sequence: u64, release: &Release<'_>) {
        let other = SigningKey::from_bytes(&[7; 32]);
        self.publish_signed_by(&other, &index(sequence, release, &[]));
    }

    /// 倉庫連不上。
    pub fn go_offline(&self) {
        self.store.files.lock().unwrap().clear();
    }

    pub fn asked(&self) -> usize {
        self.store.asked.lock().unwrap().len()
    }

    pub fn staging_is_empty(&self) -> bool {
        fs::read_dir(self.data.join("staging")).map_or(true, |dir| dir.count() == 0)
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.data);
    }
}

/// 一個版本的套件。
pub struct Release<'a> {
    version: &'a str,
    manifest: &'a str,
    wasm: &'a [u8],
    pub package: Vec<u8>,
}

impl<'a> Release<'a> {
    pub fn new(version: &'a str, manifest: &'a str, wasm: &'a [u8]) -> Self {
        let files = [
            ("manifest.toml", manifest.as_bytes()),
            ("widget.wasm", wasm),
        ];
        Self {
            version,
            manifest,
            wasm,
            package: write_zip(&files).unwrap(),
        }
    }
}

pub const WASM: &[u8] = b"\0asm-water";

pub fn manifest(extra: &str) -> String {
    format!(
        r#"[widget]
id = "{ID}"
name = "喝水紀錄"
version = "1.2.0"
description = "點一下記一杯"
author = "someone"
min_host_version = "0.11.0"
wit_version = "0.6.0"
sizes = ["small_2x2"]
default_size = "small_2x2"
category = "life"

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 60000

[permissions]
{extra}
"#
    )
}

pub fn package_url(version: &str) -> String {
    format!("https://github.com/{REPO}/releases/download/{ID}-{version}/water-{version}.dkwidget")
}

fn index(sequence: u64, release: &Release<'_>, revoked: &[&str]) -> Value {
    let (version, package) = (release.version, &release.package);
    let clipboard = release.manifest.contains("clipboard_write = true # listed");
    let revoked: Vec<Value> = revoked
        .iter()
        .map(|hash| json!({"id": ID, "wasm_sha256": [hash], "reason": "不安全", "date": "2026-12-20"}))
        .collect();
    json!({
        "schema": 1, "sequence": sequence, "generated": "2026-12-25T02:12:00Z",
        "widgets": [{
            "id": ID, "name": "喝水紀錄", "description": "點一下記一杯", "category": "life",
            "owner": "example-mochi", "license": "MIT",
            "source": format!("https://github.com/{REPO}/tree/{}/widgets/{ID}", "a".repeat(40)),
            "review": format!("https://github.com/{REPO}/pull/128"),
            "latest": {
                "version": version, "published": "2026-12-18",
                "min_host_version": "0.11.0", "wit_version": "0.6.0",
                "package": {"url": package_url(version), "size": package.len(), "sha256": sha256_hex(package)},
                "manifest_sha256": sha256_hex(release.manifest.as_bytes()), "wasm_sha256": sha256_hex(release.wasm),
                "permissions": {"telemetry": [], "filesystem": "none", "clipboard_write": clipboard,
                    "open_uri_domains": [], "host_actions": []},
                "styles": [{"value": "default", "label": "標準", "sizes": ["small_2x2"]}],
                "previews": {"url": format!("https://github.com/{REPO}/releases/download/{ID}-{version}/previews.zip"),
                    "size": 10, "sha256": sha256_hex(b"previews")}
            }
        }],
        "revoked": revoked
    })
}

/// 反覆收結果，直到條件成立。
pub fn wait(host: &mut StoreHost, now: u64, done: impl Fn(&StoreHost) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        host.poll(now, false);
        if done(host) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn connected(bench: &Bench) -> StoreHost {
    let mut host = bench.host();
    host.connect(NOW);
    wait(&mut host, NOW, |host| !host.refreshing());
    host
}

#[test]
fn without_a_configured_store_nothing_is_read_written_or_asked() {
    let bench = Bench::new("none");
    let source: Arc<dyn StoreSource> = Arc::clone(&bench.store) as Arc<dyn StoreSource>;
    let mut host = StoreHost::new(&bench.data, None, source);
    host.connect(NOW);
    host.page_opened(NOW);
    host.retry(NOW);
    host.auto_check(NOW);
    host.install(ID);
    host.poll(NOW, true);
    assert_eq!(host.status(NOW), ListStatus::NotConfigured);
    assert!(!host.refreshing() && host.auto_check_in(NOW).is_none());
    assert_eq!(bench.asked(), 0);
    assert!(!bench.data.exists());
}

#[test]
fn nothing_is_asked_before_the_user_agrees_to_connect() {
    let bench = Bench::new("consent");
    bench.publish_package(5, &manifest(""), &[]);
    let mut host = bench.host();
    for _ in 0..3 {
        host.page_opened(NOW);
        host.retry(NOW);
        host.auto_check(NOW);
        host.install(ID);
        assert!(matches!(host.previews(ID), PreviewLookup::Missing));
        host.poll(NOW, true);
    }
    assert_eq!(host.status(NOW), ListStatus::NotConnected);
    assert_eq!(bench.asked(), 0);
    assert!(!bench.data.exists(), "and nothing is written");
    // 同意之後才連線，而且記得住
    let host = connected(&bench);
    assert_eq!(host.status(NOW), ListStatus::Ready { stale: false });
    assert_eq!(bench.asked(), 2);
    drop(host);
    assert_ne!(bench.host().status(NOW), ListStatus::NotConnected);
}

#[test]
fn the_list_is_asked_for_at_most_once_an_hour_and_shown_from_the_cache_meanwhile() {
    let bench = Bench::new("hour");
    bench.publish_package(5, &manifest(""), &[]);
    drop(connected(&bench));
    let mut host = bench.host();
    host.page_opened(NOW + 60);
    wait(&mut host, NOW + 60, |host| !host.refreshing());
    host.page_opened(NOW + 60);
    assert!(!host.refreshing());
    assert_eq!(host.widgets().len(), 1);
    assert_eq!(bench.asked(), 2, "only the cache was read");
    host.page_opened(NOW + FRESH_SECS);
    wait(&mut host, NOW + FRESH_SECS, |host| !host.refreshing());
    assert_eq!(bench.asked(), 4);
}

#[test]
fn asking_to_connect_while_the_cache_is_read_is_not_lost() {
    let bench = Bench::new("early");
    bench.publish_package(5, &manifest(""), &[]);
    drop(connected(&bench));
    let mut host = bench.host();
    host.page_opened(NOW + 60);
    assert!(host.refreshing(), "reading the cache");
    host.retry(NOW + 60);
    wait(&mut host, NOW + 60, |host| !host.refreshing());
    assert_eq!(bench.asked(), 4);
    // 已經在連線時再按一次不會多連一次
    host.retry(NOW + 60);
    host.retry(NOW + 60);
    wait(&mut host, NOW + 60, |host| !host.refreshing());
    assert_eq!(bench.asked(), 6);
}

#[test]
fn offline_keeps_the_list_and_old_lists_are_called_old() {
    let bench = Bench::new("offline");
    bench.publish_package(5, &manifest(""), &[]);
    let mut host = connected(&bench);
    let later = NOW + 31 * DAY;
    assert_eq!(host.status(later), ListStatus::Ready { stale: true });
    bench.store.files.lock().unwrap().clear();
    host.retry(later);
    wait(&mut host, later, |host| !host.refreshing());
    assert_eq!(host.status(later), ListStatus::Offline);
    assert_eq!((host.widgets().len(), host.checked_unix()), (1, NOW));
    // 失敗之後不會每次打開頁面都再試
    host.page_opened(later + 60);
    assert!(!host.refreshing());
}

#[test]
fn an_install_is_downloaded_checked_and_handed_over_with_the_signed_hashes() {
    let bench = Bench::new("install");
    let text = manifest("");
    bench.publish_package(5, &text, &[]);
    let mut host = connected(&bench);
    host.install(ID);
    host.install(ID);
    assert!(host.downloading());
    wait(&mut host, NOW, |host| !host.downloading());
    assert_eq!(host.install_state(ID), Some(InstallState::Processing));
    let ready = host.take_ready().unwrap();
    assert!(host.take_ready().is_none(), "a double click installs once");
    assert_eq!(ready.expected.wasm_sha256, Some(sha256_hex(WASM)));
    assert_eq!(
        fs::read(ready.staged.dir().join("widget.wasm")).unwrap(),
        WASM
    );
    drop(ready);
    assert!(bench.staging_is_empty());
    assert!(!host.auto_check_wanted(), "nothing installed yet");
    host.install_finished(ID, Ok(()));
    assert_eq!(host.install_state(ID), None);
    // 記得住來源；內容被自行安裝的檔案取代之後就不算
    let mut again = bench.host();
    let digest = sha256_hex(text.as_bytes());
    assert_eq!(again.installed(ID, &digest).unwrap().version, "1.2.0");
    assert!(again.installed(ID, &sha256_hex(b"other")).is_none());
    // 裝了以後才有每天一次的檢查，而且關得掉
    assert_eq!(again.auto_check_in(NOW), Some(0));
    again.auto_check(NOW + 60);
    wait(&mut again, NOW + 60, |host| !host.refreshing());
    assert_eq!(again.auto_check_in(NOW + 60), Some(DAY - 60));
    again.set_auto_check(false);
    assert!(!bench.host().auto_check_wanted());
    again.forget_installed(ID);
    assert!(bench.host().installed(ID, &digest).is_none());
}

#[test]
fn a_package_that_asks_for_more_than_the_list_says_is_not_installed() {
    let bench = Bench::new("permissions");
    // 雜湊全部相符，但清單上寫的權限比實際少
    bench.publish_package(5, &manifest("clipboard_write = true"), &[]);
    let mut host = connected(&bench);
    host.install(ID);
    wait(&mut host, NOW, |host| !host.downloading());
    let failed = InstallState::Failed(ui_copy::STORE_FAIL_MISMATCH.to_string());
    assert_eq!(host.install_state(ID), Some(failed));
    assert!(host.take_ready().is_none());
    assert!(bench.staging_is_empty());
}

#[test]
fn failures_say_why_and_can_be_retried() {
    let bench = Bench::new("retry");
    bench.publish_package(5, &manifest(""), &[]);
    let package = bench
        .store
        .files
        .lock()
        .unwrap()
        .remove(&package_url("1.2.0"));
    let mut host = connected(&bench);
    host.install(ID);
    wait(&mut host, NOW, |host| !host.downloading());
    let offline = InstallState::Failed(ui_copy::STORE_FAIL_OFFLINE.to_string());
    assert_eq!(host.install_state(ID), Some(offline));
    let package = package.unwrap();
    let mut changed = package.clone();
    changed[40] ^= 1;
    bench.put(package_url("1.2.0"), changed);
    host.install(ID);
    wait(&mut host, NOW, |host| !host.downloading());
    let mismatch = InstallState::Failed(ui_copy::STORE_FAIL_MISMATCH.to_string());
    assert_eq!(host.install_state(ID), Some(mismatch));
    bench.put(package_url("1.2.0"), package);
    host.install(ID);
    wait(&mut host, NOW, |host| !host.downloading());
    host.install_finished(ID, Err("壞了".to_string()));
    let failed = InstallState::Failed("壞了".to_string());
    assert_eq!(host.install_state(ID), Some(failed));
    assert!(
        host.installed(ID, &sha256_hex(manifest("").as_bytes()))
            .is_none()
    );
}

#[test]
fn a_revoked_version_is_not_installed_and_is_still_known_after_a_restart() {
    let bench = Bench::new("revoked");
    let hash = sha256_hex(WASM);
    bench.publish_package(5, &manifest(""), &[&hash]);
    let mut host = connected(&bench);
    assert_eq!(host.revocation(&hash).unwrap().reason, "不安全");
    let before = bench.asked();
    host.install(ID);
    assert!(matches!(
        host.install_state(ID),
        Some(InstallState::Failed(_))
    ));
    assert_eq!(bench.asked(), before, "it is not even downloaded");
    let set = StoreCache::new(&bench.data).load_revocations();
    assert!(set.find(&hash).is_some());
}

/// 倉庫產生器做出來的真實檔案（`community-repo/tests/golden`）：從清單一路走到可以安裝。
#[test]
fn the_golden_store_files_are_browsed_and_installed() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../community-repo/tests/golden");
    let read = |name: &str| fs::read(dir.join(name)).expect(name);
    let golden: Value = serde_json::from_slice(&read("golden.json")).unwrap();
    let text = |key: &str| golden[key].as_str().unwrap();
    let mut bench = Bench::new("golden");
    bench.config = StoreConfig::from_hex(text("repo"), &[text("public_key")]).unwrap();
    bench.put(bench.config.index_url(), read("valid/index.json"));
    bench.put(bench.config.signature_url(), read("valid/index.json.sig"));
    let mut host = bench.host();
    host.versions = HostVersions {
        host: text("host_version").parse().unwrap(),
        wit: text("wit_version").parse().unwrap(),
    };
    host.connect(NOW);
    wait(&mut host, NOW, |host| !host.refreshing());
    let widget = host.widgets().first().expect("one widget").clone();
    let latest = &widget.latest;
    bench.put(
        latest.package.url.clone(),
        read("files/water-1.0.0.dkwidget"),
    );
    bench.put(latest.previews.url.clone(), read("files/previews.zip"));
    let pack = loop {
        let found = host.previews(&widget.id);
        assert!(!matches!(found, PreviewLookup::Missing), "no previews");
        if let PreviewLookup::Ready(pack) = found {
            break pack;
        }
        std::thread::sleep(Duration::from_millis(5));
        host.poll(NOW, false);
    };
    for style in &latest.styles {
        for size in style.sizes() {
            for dark in [true, false] {
                let picture = pack.picture(style, size, dark);
                assert!(picture.is_some(), "{} {size:?} {dark}", style.value);
            }
        }
    }
    host.install(&widget.id);
    wait(&mut host, NOW, |host| !host.downloading());
    assert_eq!(
        host.install_state(&widget.id),
        Some(InstallState::Processing)
    );
    assert_eq!(
        host.take_ready().unwrap().expected,
        latest.expected_digests()
    );
}
