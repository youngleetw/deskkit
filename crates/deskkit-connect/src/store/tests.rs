//! 以真正的 `WinHTTP` 對本機假伺服器測試：主機檢查、轉址、上限、快取、離線與實際送出的標頭。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use deskkit_common::WidgetSize;
use deskkit_common::archive::write_zip;
use deskkit_common::trust::sha256_hex;
use ed25519_dalek::{Signer as _, SigningKey};
use serde_json::{Value, json};

use super::*;
use crate::http::fake_server::{FakeServer, Reply, Request};

const REPO: &str = "example-org/deskkit-widgets";
const ID: &str = "io.github.example-mochi.water";
const DAY: u64 = 24 * 60 * 60;
const NOW: u64 = 1_798_000_000;

type Files = Arc<Mutex<BTreeMap<String, Reply>>>;

/// 測試用的倉庫：金鑰、可以隨時改內容的假伺服器，以及獨立的資料夾。
struct Store {
    key: SigningKey,
    config: StoreConfig,
    files: Files,
    server: Option<FakeServer>,
    data: PathBuf,
    versions: HostVersions,
}

impl Store {
    fn new() -> Self {
        let mut seed = [0_u8; 32];
        let digest = sha256_hex(unique_name().as_bytes());
        seed.copy_from_slice(&digest.as_bytes()[..32]);
        let key = SigningKey::from_bytes(&seed);
        let config = StoreConfig::new(REPO, &[key.verifying_key().to_bytes()]).unwrap();
        let files = Files::default();
        let shared = Arc::clone(&files);
        let server = FakeServer::start(move |request: &Request| answer(&shared, request));
        Self {
            key,
            config,
            files,
            server: Some(server),
            data: std::env::temp_dir().join(format!("deskkit-store-{}", unique_name())),
            versions: HostVersions {
                host: Version::new(0, 12, 0),
                wit: Version::new(0, 6, 0),
            },
        }
    }

    fn put(&self, url: &str, reply: Reply) {
        self.files.lock().unwrap().insert(url.to_string(), reply);
    }

    /// 簽好並放上一份索引。
    fn publish(&self, index: &Value) {
        let bytes = serde_json::to_vec(index).unwrap();
        let etag = format!("\"{}\"", sha256_hex(&bytes));
        self.put(
            &self.config.signature_url(),
            Reply::ok(self.key.sign(&bytes).to_bytes()),
        );
        self.put(
            &self.config.index_url(),
            Reply::ok(bytes).with("ETag", etag),
        );
    }

    fn cache(&self) -> StoreCache {
        StoreCache::new(&self.data)
    }

    fn refresh(&self, now: u64) -> (RefreshOutcome, StoreSnapshot) {
        refresh(
            &GitHubStoreSource,
            &self.config,
            &self.cache(),
            &self.versions,
            now,
            &AtomicBool::new(false),
        )
    }

    fn load(&self) -> StoreSnapshot {
        self.cache().load(&self.config, &self.versions)
    }

    fn requests(&self) -> Vec<Request> {
        self.server.as_ref().unwrap().requests()
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.server = None;
        let _ = fs::remove_dir_all(&self.data);
    }
}

fn answer(files: &Files, request: &Request) -> Reply {
    let files = files.lock().unwrap();
    let Some(reply) = files.get(&request.url()) else {
        return Reply::status(404);
    };
    let etag = reply.headers.iter().find(|(name, _)| *name == "ETag");
    if etag.is_some_and(|(_, etag)| request.header("If-None-Match") == Some(etag)) {
        return Reply::status(304);
    }
    reply.clone()
}

fn package_bytes() -> Vec<u8> {
    write_zip(&[("manifest.toml", b"[widget]"), ("widget.wasm", b"\0asm")]).unwrap()
}

fn release_url(name: &str) -> String {
    format!("https://github.com/{REPO}/releases/download/{ID}-1.2.0/{name}")
}

fn index(sequence: u64, package: &[u8], previews: &[u8]) -> Value {
    json!({
        "schema": 1, "sequence": sequence, "generated": "2026-12-25T02:12:00Z",
        "widgets": [{
            "id": ID, "name": "喝水紀錄", "description": "點一下記一杯", "category": "life",
            "owner": "example-mochi", "license": "MIT",
            "source": format!("https://github.com/{REPO}/tree/{}/widgets/{ID}", "a".repeat(40)),
            "review": format!("https://github.com/{REPO}/pull/128"),
            "latest": {
                "version": "1.2.0", "published": "2026-12-18",
                "min_host_version": "0.11.0", "wit_version": "0.6.0",
                "package": {"url": release_url("water-1.2.0.dkwidget"), "size": package.len(), "sha256": sha256_hex(package)},
                "manifest_sha256": sha256_hex(b"[widget]"), "wasm_sha256": sha256_hex(b"\0asm"),
                "permissions": {"telemetry": [], "filesystem": "none", "clipboard_write": false,
                    "open_uri_domains": [], "host_actions": []},
                "styles": [{"value": "ring", "label": "圓環", "sizes": ["small_2x2"]}],
                "previews": {"url": release_url("previews.zip"), "size": previews.len().max(1), "sha256": sha256_hex(previews)}
            }
        }],
        "revoked": [{"id": "io.github.x.bad", "wasm_sha256": [sha256_hex(b"bad")], "reason": "不安全", "date": "2026-12-20"}]
    })
}

fn water(snapshot: &StoreSnapshot) -> StoreWidget {
    snapshot.index.as_ref().unwrap().get(ID).unwrap().clone()
}

#[test]
fn only_github_hosts_over_https_are_contacted() {
    for host in [
        "github.com",
        "GitHub.com",
        "raw.githubusercontent.com",
        "release-assets.githubusercontent.com",
    ] {
        assert!(is_allowed_store_host(host), "{host}");
    }
    for host in [
        "api.github.com",
        "gist.github.com",
        "githubusercontent.com",
        "evil-github.com",
        "github.com.evil.example",
        "githubusercontent.com.evil.example",
        "xgithubusercontent.com",
    ] {
        assert!(!is_allowed_store_host(host), "{host}");
    }
}

#[test]
fn the_index_is_fetched_verified_cached_and_asked_for_again_only_if_changed() {
    let store = Store::new();
    store.publish(&index(5, b"p", b"v"));
    assert_eq!(store.load(), StoreSnapshot::default());
    let (outcome, snapshot) = store.refresh(NOW);
    assert_eq!(outcome, RefreshOutcome::Current);
    assert_eq!(water(&snapshot).name, "喝水紀錄");
    assert_eq!(snapshot.checked_unix(), NOW);
    assert_eq!(store.load(), snapshot, "the cache holds the same list");
    // 第二次：只問有沒有改變，不重新下載清單與簽章
    let (outcome, again) = store.refresh(NOW + 7200);
    assert_eq!(outcome, RefreshOutcome::Current);
    assert_eq!(again.checked_unix(), NOW + 7200);
    assert_eq!(again.index, snapshot.index);
    let requests = store.requests();
    let urls: Vec<String> = requests.iter().map(Request::url).collect();
    let (list, signature) = (store.config.index_url(), store.config.signature_url());
    assert_eq!(urls, [list.clone(), signature, list]);
    assert!(requests[0].header("If-None-Match").is_none());
    assert!(requests[2].header("If-None-Match").is_some());
}

#[test]
fn requests_carry_nothing_that_identifies_the_user() {
    let store = Store::new();
    let package = package_bytes();
    store.publish(&index(5, &package, b"v"));
    // 伺服器試著種 Cookie：之後的請求也不得帶上
    store.put(
        &release_url("water-1.2.0.dkwidget"),
        Reply::status(302)
            .with(
                "Location",
                "https://release-assets.githubusercontent.com/asset/1?sig=abc",
            )
            .with("Set-Cookie", "tracker=1; Domain=github.com; Path=/"),
    );
    store.put(
        "https://release-assets.githubusercontent.com/asset/1?sig=abc",
        Reply::ok(package),
    );
    let (_, snapshot) = store.refresh(NOW);
    for _ in 0..2 {
        let path = download_package(
            &GitHubStoreSource,
            &water(&snapshot),
            &store.data.join("staging"),
            &DownloadProgress::default(),
        )
        .unwrap();
        assert_eq!(fs::read(path).unwrap(), package_bytes());
    }
    store.refresh(NOW + DAY);
    let requests = store.requests();
    assert_eq!(requests.len(), 7);
    for request in requests {
        let mut names: Vec<String> = request
            .head
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .map(|(name, _)| name.to_ascii_lowercase())
            .collect();
        names.sort();
        names.retain(|name| name != "if-none-match");
        assert_eq!(
            names,
            ["connection", "host", "user-agent"],
            "{}",
            request.head
        );
        assert_eq!(
            request.header("User-Agent"),
            Some("DeskKit/0.1 (Windows; WinHTTP)")
        );
        assert!(request.head.starts_with("GET "), "{}", request.head);
    }
}

#[test]
fn a_redirect_to_any_other_host_is_refused_before_it_is_followed() {
    let store = Store::new();
    store.publish(&index(5, &package_bytes(), b"v"));
    let (_, snapshot) = store.refresh(NOW);
    let staging = store.data.join("staging");
    for target in [
        "https://evil.example/water.dkwidget",
        "http://github.com/x",
        "https://127.0.0.1/x",
        "https://github.com:8443/x",
        "https://user@github.com/x",
    ] {
        store.put(
            &release_url("water-1.2.0.dkwidget"),
            Reply::status(302).with("Location", target),
        );
        store.put(
            "https://evil.example/water.dkwidget",
            Reply::ok(package_bytes()),
        );
        let before = store.requests().len();
        let result = download_package(
            &GitHubStoreSource,
            &water(&snapshot),
            &staging,
            &DownloadProgress::default(),
        );
        assert_eq!(result, Err(DownloadProblem::Mismatch), "{target}");
        assert_eq!(store.requests().len(), before + 1, "{target}");
    }
    // 一直轉址也會停下來
    let own = release_url("water-1.2.0.dkwidget");
    store.put(&own, Reply::status(302).with("Location", own.clone()));
    let before = store.requests().len();
    assert!(
        download_package(
            &GitHubStoreSource,
            &water(&snapshot),
            &staging,
            &DownloadProgress::default()
        )
        .is_err()
    );
    assert!(store.requests().len() - before <= http::MAX_REDIRECTS + 1);
    assert_eq!(fs::read_dir(staging).unwrap().count(), 0, "nothing is left");
}

#[test]
fn a_package_that_differs_from_the_index_is_deleted() {
    let store = Store::new();
    let package = package_bytes();
    store.publish(&index(5, &package, b"v"));
    let (_, snapshot) = store.refresh(NOW);
    let staging = store.data.join("staging");
    let mut longer = package.clone();
    longer.resize(package.len() + 100_000, 0);
    let mut changed = package.clone();
    changed[40] ^= 1;
    for (body, what) in [
        (package[..package.len() - 1].to_vec(), "shorter"),
        (longer, "longer"),
        (changed, "changed"),
    ] {
        store.put(&release_url("water-1.2.0.dkwidget"), Reply::ok(body));
        let result = download_package(
            &GitHubStoreSource,
            &water(&snapshot),
            &staging,
            &DownloadProgress::default(),
        );
        assert_eq!(result, Err(DownloadProblem::Mismatch), "{what}");
        assert_eq!(fs::read_dir(&staging).unwrap().count(), 0, "{what}");
    }
    store.put(&release_url("water-1.2.0.dkwidget"), Reply::status(500));
    let problem = download_package(
        &GitHubStoreSource,
        &water(&snapshot),
        &staging,
        &DownloadProgress::default(),
    );
    assert_eq!(problem, Err(DownloadProblem::Server(500)));
    let canceled = DownloadProgress::default();
    canceled.cancel();
    store.put(&release_url("water-1.2.0.dkwidget"), Reply::ok(package));
    let problem = download_package(&GitHubStoreSource, &water(&snapshot), &staging, &canceled);
    assert_eq!(problem, Err(DownloadProblem::Canceled));
}

#[test]
fn an_index_that_is_too_large_or_wrongly_signed_leaves_the_old_list_in_place() {
    let store = Store::new();
    store.publish(&index(5, b"p", b"v"));
    let (_, good) = store.refresh(NOW);
    store.put(
        &store.config.index_url(),
        Reply::ok(vec![b' '; MAX_INDEX_BYTES + 1]),
    );
    let (outcome, snapshot) = store.refresh(NOW + DAY);
    assert_eq!(outcome, RefreshOutcome::Failed);
    assert_eq!(snapshot, good);
    store.put(&store.config.index_url(), Reply::ok("{}"));
    let (outcome, snapshot) = store.refresh(NOW + DAY);
    assert_eq!(outcome, RefreshOutcome::Refused(IndexError::BadSignature));
    assert_eq!(snapshot, good);
    // 簽章檔比 64 位元組長也不收
    store.publish(&index(6, b"p", b"v"));
    store.put(&store.config.signature_url(), Reply::ok(vec![0; 65]));
    assert_eq!(store.refresh(NOW + DAY).0, RefreshOutcome::Failed);
    assert_eq!(store.load(), good);
}

#[test]
fn a_rejected_list_updates_the_revocations_but_not_the_list() {
    let store = Store::new();
    store.publish(&index(5, b"p", b"v"));
    let (_, good) = store.refresh(NOW);
    let mut broken = index(7, b"p", b"v");
    broken["widgets"][0]["owner"] = json!("not an account");
    broken["revoked"] = json!([{"id": "io.github.x.new", "wasm_sha256": [sha256_hex(b"new")], "reason": "壞了", "date": "2026-12-24"}]);
    broken["revocations_withdrawn"] = json!([sha256_hex(b"bad")]);
    store.publish(&broken);
    let (outcome, snapshot) = store.refresh(NOW + DAY);
    assert!(matches!(
        outcome,
        RefreshOutcome::Refused(IndexError::Invalid(_))
    ));
    for snapshot in [snapshot, store.load()] {
        assert_eq!(snapshot.index, good.index, "the old list is still shown");
        assert_eq!(snapshot.checked_unix(), NOW, "and still dated");
        assert!(snapshot.revocations().find(&sha256_hex(b"new")).is_some());
        assert!(
            snapshot.revocations().find(&sha256_hex(b"bad")).is_none(),
            "a withdrawn entry must not come back with the old list"
        );
    }
    // 之後重放介於兩者之間的索引也不行
    store.publish(&index(6, b"p", b"v"));
    assert_eq!(
        store.refresh(NOW + DAY).0,
        RefreshOutcome::Refused(IndexError::Replayed { seen: 7, found: 6 })
    );
}

#[test]
fn a_changed_cache_is_not_used_and_revocations_survive_losing_it() {
    let store = Store::new();
    store.publish(&index(5, b"p", b"v"));
    store.refresh(NOW);
    let list = store.cache().dir().join("index.json");
    let mut bytes = fs::read(&list).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    fs::write(&list, bytes).unwrap();
    let snapshot = store.load();
    assert!(snapshot.index.is_none());
    assert!(snapshot.revocations().find(&sha256_hex(b"bad")).is_some());
    // 沒有可用的清單時不帶 If-None-Match，重新下載整份
    assert_eq!(store.refresh(NOW + DAY).0, RefreshOutcome::Current);
    assert!(store.load().index.is_some());
    // 狀態檔與備份都不見：由簽過的清單補回
    let state = store.cache().dir().join("state.json");
    fs::write(&state, "{").unwrap();
    let _ = fs::remove_file(deskkit_common::atomic_file::backup_path(&state));
    let restored = store.load();
    assert!(restored.index.is_some());
    assert!(restored.revocations().find(&sha256_hex(b"bad")).is_some());
}

/// 沒有網路的來源。
struct NoNetwork;

impl StoreSource for NoNetwork {
    fn get(
        &self,
        _: &str,
        _: Option<&str>,
        _: u64,
        _: &mut dyn Write,
        _: &AtomicBool,
    ) -> Result<StoreReply, FetchError> {
        Err(FetchError::Offline("test".to_string()))
    }
}

#[test]
fn offline_the_last_list_is_kept_with_its_date() {
    let store = Store::new();
    store.publish(&index(5, b"p", b"v"));
    let (_, good) = store.refresh(NOW);
    let offline = |cache: &StoreCache| {
        refresh(
            &NoNetwork,
            &store.config,
            cache,
            &store.versions,
            NOW + 40 * DAY,
            &AtomicBool::new(false),
        )
    };
    assert_eq!(offline(&store.cache()), (RefreshOutcome::Offline, good));
    let empty = StoreCache::new(&store.data.join("other"));
    assert_eq!(
        offline(&empty),
        (RefreshOutcome::Offline, StoreSnapshot::default())
    );
    assert!(!empty.dir().exists(), "nothing is written");
}

/// 1 色的 PNG（`deskkit-common` 的編碼器只供它自己的測試使用）。
fn plain_png(width: u32, height: u32) -> Vec<u8> {
    use tiny_png::encode;
    encode(width, height)
}

/// 最小的 PNG 編碼：不壓縮的 deflate 區塊。
mod tiny_png {
    fn crc(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(!0_u32, |mut sum, byte| {
            sum ^= u32::from(*byte);
            for _ in 0..8 {
                sum = (sum >> 1) ^ (0xedb8_8320 & (sum & 1).wrapping_neg());
            }
            sum
        })
    }

    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend(u32::try_from(data.len()).unwrap().to_be_bytes());
        let body = [kind, data].concat();
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    }

    pub fn encode(width: u32, height: u32) -> Vec<u8> {
        let mut row = vec![0_u8];
        row.extend([10, 20, 30, 255].repeat(width as usize));
        let raw = row.repeat(height as usize);
        let mut zlib = vec![0x78, 0x01];
        let blocks: Vec<&[u8]> = raw.chunks(60_000).collect();
        for (i, block) in blocks.iter().enumerate() {
            let len = u16::try_from(block.len()).unwrap();
            zlib.push(u8::from(i + 1 == blocks.len()));
            zlib.extend(len.to_le_bytes());
            zlib.extend((!len).to_le_bytes());
            zlib.extend(*block);
        }
        let (a, b) = raw.iter().fold((1_u32, 0_u32), |(a, b), byte| {
            let a = (a + u32::from(*byte)) % 65_521;
            (a, (b + a) % 65_521)
        });
        zlib.extend(((b << 16) | a).to_be_bytes());
        let mut out = vec![0x89, b'P', b'N', b'G', 13, 10, 26, 10];
        let header = [
            &width.to_be_bytes()[..],
            &height.to_be_bytes()[..],
            &[8, 6, 0, 0, 0],
        ];
        chunk(&mut out, b"IHDR", &header.concat());
        chunk(&mut out, b"IDAT", &zlib);
        chunk(&mut out, b"IEND", &[]);
        out
    }
}

#[test]
fn previews_are_downloaded_once_and_then_read_from_the_cache() {
    let store = Store::new();
    let previews = write_zip(&[
        ("ring_small_2x2_dark.png", &plain_png(240, 240)),
        ("ring_small_2x2_light.png", &plain_png(100, 100)),
    ])
    .unwrap();
    store.publish(&index(5, b"p", &previews));
    store.put(&release_url("previews.zip"), Reply::ok(previews.clone()));
    let widget = water(&store.refresh(NOW).1);
    let load = |source: Option<&dyn StoreSource>| {
        load_previews(
            source,
            &store.cache(),
            &widget,
            &DownloadProgress::default(),
        )
    };
    assert_eq!(load(None), Err(DownloadProblem::Offline), "not cached yet");
    let pack = load(Some(&GitHubStoreSource)).unwrap();
    assert_eq!(load(None).unwrap(), pack, "no network the second time");
    let style = &widget.latest.styles[0];
    let picture = pack.picture(style, WidgetSize::Small2x2, true).unwrap();
    assert_eq!((picture.width, picture.height), (240, 240));
    assert_eq!(&picture.bgra[..4], [30, 20, 10, 255]);
    assert!(
        pack.picture(style, WidgetSize::Small2x2, false).is_none(),
        "not the size of the card"
    );
    // 快取被改過：不使用，重新下載
    let cached = fs::read_dir(store.cache().dir().join("previews"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(&cached, b"changed").unwrap();
    assert_eq!(load(Some(&GitHubStoreSource)).unwrap(), pack);
}

#[test]
fn a_previews_archive_with_any_other_file_is_not_used() {
    let store = Store::new();
    for name in [
        "ring_small_2x2.png",
        "ring_large_4x4_dark.png",
        "sub/ring_small_2x2_dark.png",
        "readme.txt",
    ] {
        let previews = write_zip(&[
            ("ring_small_2x2_dark.png", &plain_png(240, 240)[..]),
            (name, b"x"),
        ])
        .unwrap();
        store.publish(&index(5, b"p", &previews));
        store.put(&release_url("previews.zip"), Reply::ok(previews));
        let widget = water(&store.refresh(NOW).1);
        let result = load_previews(
            Some(&GitHubStoreSource),
            &store.cache(),
            &widget,
            &DownloadProgress::default(),
        );
        assert_eq!(result, Err(DownloadProblem::Unusable), "{name}");
    }
}
