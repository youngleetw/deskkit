//! 小工具庫預覽（含示意內容）與桌面的隔離：以一個在每個回呼裡把所有宿主要求都送一遍的小工具，走過正式的
//! 載入與更新流程，確認要求全部丟棄，桌面上同一個套件的實例、它的檔案與通知都不受影響。

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use deskkit_common::HOST_ACTION_SCHEME;
use deskkit_common::host_actions as ha;
use deskkit_common::notify_policy::{Notification, NotifyError};
use deskkit_common::package::PackageSource;
use deskkit_common::trust::sha256_hex;
use deskkit_runtime::{HostActionRequest, NotifyOrigin, NotifySink, SandboxLimits};

use super::*;

const PACKAGE: &str = "com.example.everything";
const LINK: &str = "https://example.com/";
const CLIPBOARD: &str = "clipboard";

const PERMISSIONS: [&str; 22] = [
    ha::PERM_MEDIA_CONTROL,
    ha::PERM_AUDIO_CONTROL,
    ha::PERM_POWER_LOCK,
    ha::PERM_SYSTEM_TASK_MANAGER,
    ha::PERM_DEVICES_COPY_REPORT,
    ha::PERM_NOTES_STORAGE,
    ha::PERM_WEATHER_SYNC,
    ha::PERM_STOCKS_SYNC,
    ha::PERM_CALENDAR_SYNC,
    ha::PERM_CALENDAR_ACCOUNTS,
    ha::PERM_TODO_SYNC,
    ha::PERM_TODO_ACCOUNTS,
    ha::PERM_TODO_WRITE,
    ha::PERM_AI_USAGE,
    ha::PERM_LAUNCHER_OPEN,
    ha::PERM_CARD_PROMPT,
    ha::PERM_DISK_OPEN,
    ha::PERM_CALENDAR_OPEN,
    ha::PERM_ALBUM_CONTROL,
    ha::PERM_HOME_CONTROL,
    ha::PERM_MEDIA_LYRICS,
    ha::PERM_SYSTEM_CONTROLS,
];

/// 每一種宿主動作，加上外部連結。
fn every_uri() -> Vec<String> {
    let verbs = PERMISSIONS
        .iter()
        .filter_map(|name| ha::host_action_permission_by_name(name))
        .flat_map(|perm| perm.verbs);
    verbs
        .map(|verb| format!("{HOST_ACTION_SCHEME}{verb}"))
        .chain([LINK.to_string()])
        .collect()
}

fn component_wat(uris: &[String]) -> String {
    let limits = include_str!("../../deskkit-runtime/tests/fixtures/limits_widget.wat");
    let tail = limits
        .find(";; ---- interface types ----")
        .map_or("", |at| &limits[at..]);
    let mut data = String::new();
    let mut at = 1_024_usize;
    for (i, uri) in uris.iter().enumerate() {
        let _ = writeln!(data, "    (data (i32.const {at}) \"{uri}\")");
        let entry: String = [at, uri.len()]
            .iter()
            .flat_map(|n| u32::try_from(*n).unwrap_or(0).to_le_bytes())
            .fold(String::new(), |mut out, byte| {
                let _ = write!(out, "\\{byte:02x}");
                out
            });
        let _ = writeln!(data, "    (data (i32.const {}) \"{entry}\")", 512 + i * 8);
        at += uri.len();
    }
    assert!(512 + (uris.len() + 1) * 8 <= 1_024);
    // 最後一項留空：寫入剪貼簿
    include_str!("../tests/fixtures/every_action_widget_head.wat")
        .replace("@DATA@", &data)
        .replace("@COUNT@", &(uris.len() + 1).to_string())
        + tail
}

fn manifest_toml() -> String {
    format!(
        "[widget]\nid = \"{PACKAGE}\"\nname = \"Everything\"\nversion = \"1.0.0\"\nmin_host_version = \"0.10.0\"\nwit_version = \"0.6.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[permissions]\nopen_uri = true\nopen_uri_domains = [\"example.com\"]\nclipboard_write = true\nnotifications = true\nnetwork_http = [\"example.com\"]\nhost_actions = {PERMISSIONS:?}\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n"
    )
}

/// 計算送到使用者的通知要求。
#[derive(Default)]
struct CountingSink(AtomicUsize);

impl CountingSink {
    fn hit(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

impl NotifySink for CountingSink {
    fn notify(&self, _: NotifyOrigin<'_>, _: Notification) -> Result<(), NotifyError> {
        self.hit();
        Ok(())
    }
    fn schedule(
        &self,
        _: NotifyOrigin<'_>,
        _: &str,
        _: u64,
        _: Notification,
    ) -> Result<(), NotifyError> {
        self.hit();
        Ok(())
    }
    fn cancel(&self, _: NotifyOrigin<'_>, _: &str) -> bool {
        self.hit();
        true
    }
    fn cancel_all(&self, _: NotifyOrigin<'_>) {
        self.hit();
    }
}

/// 資料夾裡每個檔案的路徑與內容。
fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                out.insert(
                    path.display().to_string(),
                    fs::read(&path).unwrap_or_default(),
                );
            }
        }
    }
    out
}

fn drain(sandbox: &mut SandboxedComponentWidget) -> Vec<String> {
    sandbox
        .take_host_actions()
        .into_iter()
        .map(|queued| match queued.request {
            HostActionRequest::OpenUri(uri) => uri,
            HostActionRequest::ClipboardWrite(_) => CLIPBOARD.to_string(),
        })
        .collect()
}

#[test]
fn nothing_a_preview_asks_for_is_carried_out_or_reaches_the_desktop() {
    let root =
        std::env::temp_dir().join(format!("deskkit-preview-isolation-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (data, configs, defaults) = (
        root.join("data"),
        root.join("configs"),
        root.join("defaults"),
    );
    let package_dir = root.join("package");
    for dir in [&data, &configs, &defaults, &package_dir] {
        fs::create_dir_all(dir).expect("dir");
    }
    let uris = every_uri();
    let host =
        WasmComponentHost::with_data_root(SandboxLimits::default(), data.clone()).expect("host");
    let sink = Arc::new(CountingSink::default());
    host.set_notify_sink(sink.clone());
    let cwasm = host
        .precompile_component(component_wat(&uris).as_bytes())
        .expect("fixture compiles");
    let manifest_sha256 = sha256_hex(b"manifest");
    host.trust_artifact(PACKAGE, &sha256_hex(&cwasm), &manifest_sha256);
    let cwasm_path = package_dir.join("widget.cwasm");
    fs::write(&cwasm_path, &cwasm).expect("cwasm");
    let pkg = InstalledWidgetPackage {
        manifest: WidgetManifest::from_toml_str(&manifest_toml()).expect("manifest"),
        package_dir,
        cwasm_path,
        manifest_sha256,
        source: PackageSource::UserInstalled,
    };

    // 對照：同一個套件在桌面上時，每一種要求都真的送得出來
    let (mut desktop, _) =
        crate::load_package_sandbox(&host, &pkg, PACKAGE, &configs).expect("desktop instance");
    let mut asked = BTreeSet::new();
    for step in 0..8 {
        asked.extend(drain(&mut desktop));
        let _ = desktop.on_wakeup(step);
    }
    let _ = drain(&mut desktop);
    let expected: BTreeSet<String> = uris
        .iter()
        .cloned()
        .chain([CLIPBOARD.to_string()])
        .collect();
    assert_eq!(asked, expected);
    assert!(expected.len() > 30);
    assert!(sink.count() > 0);
    desktop.on_suspend();
    desktop.on_resume();
    assert!(desktop.kv_disk_writes() > 0);
    let _ = drain(&mut desktop);

    let (notified, on_disk, writes) = (sink.count(), files(&root), desktop.kv_disk_writes());
    assert!(on_disk.keys().any(|path| path.ends_with("kv.json")));

    // 示意內容：每次送入最多收下兩批要求，重複到清單走過好幾輪
    let mut sample =
        LiveInstance::load(&host, &pkg, (String::new(), None), true, &defaults).expect("load");
    for round in 0..12 {
        sample.content = Content::Sample(None);
        sample.show_sample(&pkg.manifest, &BTreeMap::new(), 1_800_000_000_000 + round);
        assert_eq!(drain(&mut sample.sandbox), Vec::<String>::new(), "{round}");
    }
    // 使用真實資料的預覽
    let mut real =
        LiveInstance::load(&host, &pkg, (String::new(), None), false, &defaults).expect("load");
    for round in 0..12 {
        let config = PreviewConfig {
            values: BTreeMap::from([("round".to_string(), round.to_string())]),
            has_host_state: true,
        };
        real.advance(
            &pkg,
            &config,
            (&History::default(), &ChannelLeases::default(), &[]),
            1_800_000_000_000 + round * 60_000,
        );
        assert_eq!(drain(&mut real.sandbox), Vec::<String>::new(), "{round}");
    }
    for preview in [&mut sample, &mut real] {
        assert!(
            !preview.sandbox.needs_reinstantiate(),
            "測試元件必須真的執行到底"
        );
        preview.sandbox.on_suspend();
        assert_eq!(preview.sandbox.kv_disk_writes(), 0);
    }
    drop((sample, real));

    // 沒有通知、沒有任何檔案改變，桌面實例也沒有收到東西
    assert_eq!(sink.count(), notified);
    assert_eq!(files(&root), on_disk);
    assert_eq!(desktop.kv_disk_writes(), writes);
    assert_eq!(drain(&mut desktop), Vec::<String>::new());
    drop(desktop);
    let _ = fs::remove_dir_all(&root);
}
