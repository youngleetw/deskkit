//! 社群小工具的整條路：簽章清單 → 下載 → 核對 → 同意 → 在本機編譯 → 信任紀錄 → 載入並畫出一格 → 更新 →
//! 停用 → 解除安裝、復原與真正刪除，以及該拒絕的情況。
//!
//! 走的是正式的函式，只換掉三樣東西：資料夾（暫存）、倉庫來源（記憶體）與金鑰（測試當下產生）。這三樣在正式版
//! 都是寫死的（`shipped_store()`、`GitHubStoreSource`、`%LOCALAPPDATA%`），沒有參數或環境變數可以改。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskkit_common::package::{PackageSource, stage_package_removal};
use deskkit_common::widget_config::{load_widget_config, save_widget_config};
use deskkit_common::{FlatNodeKind, MaskedTelemetryBatch, PerformanceBatch};
use deskkit_connect::store::StoreSource;
use deskkit_render::{
    CommunityCommand, CommunityState, CommunityWidget, ManagerCommunity, ManagerTaskStatus,
};
use deskkit_runtime::ComponentFrameContext;

use super::*;
use crate::live_thumbs::{LiveFeed, ThumbnailHost};
use crate::store_desk::tests::{blocking, request};
use crate::store_desk::{StoreDesk, blocked_reason};
use crate::store_host::tests::{Bench, ID, NOW, Release, manifest, package_url};
use crate::wgt_install::WgtTool;
use crate::wgt_install::for_tests::use_tool;

const HOUR: u64 = 60 * 60;
const INSTALLED: &str = "已安裝「喝水紀錄」，可以從小工具庫加到桌面";
const MONITOR: &str = "test-monitor";
const FRAME: ComponentFrameContext = ComponentFrameContext {
    size: WidgetSize::Small2x2,
    width_dip: 158.0,
    height_dip: 158.0,
    dpi_scale: 1.0,
    theme: ThemeMode::Dark,
    accent_rgba: 0x0A84_FFFF,
    timestamp_ms: NOW * 1000,
};

/// 只顯示一行大字的 WIT 0.6 元件；字不同，`widget.wasm` 就不同。
fn component(text: &str) -> Vec<u8> {
    let limits = include_str!("../../deskkit-runtime/tests/fixtures/limits_widget.wat");
    let (head, rest) = limits.split_once("(func (export \"on-render\")").unwrap();
    let (_, tail) = rest.split_once("(func (export \"on-suspend\"))").unwrap();
    // 兩個 `ui-node`（各 112 位元組）：置中的 vstack，裡面一個 text
    let mut nodes = [0_u8; 224];
    let mut put = |at: usize, bytes: &[u8]| nodes[at..at + bytes.len()].copy_from_slice(bytes);
    put(68, &[1, 1]);
    let child = 112;
    put(child, &1_u32.to_le_bytes());
    put(child + 4, &[1]);
    put(child + 12, &[4]);
    put(child + 16, &512_u32.to_le_bytes());
    put(
        child + 20,
        &u32::try_from(text.len()).unwrap().to_le_bytes(),
    );
    put(child + 24, &40_f32.to_le_bytes());
    put(child + 28, &700_u16.to_le_bytes());
    let bytes: Vec<String> = nodes.iter().map(|byte| format!("\\{byte:02x}")).collect();
    let wat = format!(
        r#"{head}(data (i32.const 128) "{}")
    (data (i32.const 512) "{text}")
    (func (export "on-render") (param i32 f32 f32 f32 i32 i32 i64) (result i32)
      (i32.store (i32.const 32) (i32.const 128))
      (i32.store (i32.const 36) (i32.const 2))
      (i32.const 32))
    (func (export "on-suspend")){tail}"#,
        bytes.concat()
    );
    wat::parse_str(&wat).unwrap()
}

/// 一次執行中的主程式（沒有視窗）；丟掉再 [`Machine::start`] 就是重新啟動。
struct Machine<'a> {
    bench: &'a Bench,
    opts: CliOptions,
    paths: RemovalPaths,
    layout_path: PathBuf,
    dirs: Vec<(PathBuf, PackageSource)>,
    wasm_host: WasmComponentHost,
    persisted: PersistedLayout,
    registry: PackageRegistry,
    store: StoreDesk,
    specs: Vec<ActiveSpec>,
    removals: RemovalQueue,
    now: u64,
}

impl<'a> Machine<'a> {
    /// 與 `run_app` 相同的順序：先知道哪些被停用，才決定要載入哪些。
    fn start(bench: &'a Bench, now: u64) -> Self {
        let data = &bench.data;
        let paths = RemovalPaths {
            user_packages_dir: data.join("packages"),
            configs_dir: data.join("configs"),
            data_root: data.join("widget-data"),
            trust_path: data.join("trusted-packages.sha256"),
        };
        let trust = paths.trust_path.display().to_string();
        let args = ["deskkit-app.exe", "--trust-store", &trust].map(str::to_string);
        let opts = CliOptions::parse(&args);
        let wasm_host = new_wasm_host(&opts, Some(paths.data_root.clone())).unwrap();
        let layout_path = data.join("layout.json");
        let mut persisted = deskkit_desktop::load_layout(&layout_path);
        let dirs = vec![(
            paths.user_packages_dir.clone(),
            PackageSource::UserInstalled,
        )];
        let registry = persisted.discover_packages(&dirs);
        let source: Arc<dyn StoreSource> = Arc::clone(&bench.store) as Arc<dyn StoreSource>;
        let mut store = StoreDesk::new(data, Some(bench.config.clone()), source);
        let _ = store.sync_blocked(&registry, &cached_file_sha256);
        let specs = resolve_active_packages(&registry, &mut persisted);
        Self {
            bench,
            opts,
            paths,
            layout_path,
            dirs,
            wasm_host,
            persisted,
            registry,
            store,
            specs,
            removals: RemovalQueue::default(),
            now,
        }
    }

    fn reload(&mut self) {
        self.specs = rediscover(&self.dirs, &mut self.registry, &mut self.persisted);
        persist::save_layout_now(&self.layout_path, &self.persisted).unwrap();
    }

    fn view(&mut self) -> ManagerCommunity {
        self.store.view(&self.registry, self.now)
    }

    fn row(&mut self) -> Arc<CommunityWidget> {
        let view = self.view();
        assert_eq!(view.widgets.len(), 1);
        view.widgets[0].community.clone().unwrap()
    }

    /// 主迴圈的一輪。
    fn turn(&mut self) {
        std::thread::sleep(Duration::from_millis(5));
        self.store.tick(self.now);
        if self.store.sync_blocked(&self.registry, &cached_file_sha256) {
            self.reload();
        }
    }

    /// 過了一小時，使用者打開頁面：重新取得清單。
    fn refresh_list(&mut self) {
        self.now += HOUR;
        let (deadline, asked) = (
            Instant::now() + Duration::from_secs(60),
            self.bench.asked() + 2,
        );
        self.store.command(CommunityCommand::Connect, self.now);
        let busy = |view: &ManagerCommunity| {
            view.note.contains("正在更新") || view.card.as_ref().is_some_and(|card| card.busy)
        };
        while self.bench.asked() < asked || busy(&self.view()) {
            assert!(Instant::now() < deadline, "timed out");
            self.turn();
        }
        // 收下結果之後的那一輪：比對停用通知
        self.turn();
    }

    /// 使用者在同意面板按下確認（或不需要再同意的「更新」）：一直到裝好或失敗。
    fn install(&mut self) -> Result<String, String> {
        let task = self.begin_install()?;
        self.finish_install(task)
    }

    /// 下載並核對，到開始在這台電腦上編譯為止。
    fn begin_install(&mut self) -> Result<HostTask, String> {
        self.store
            .command(CommunityCommand::Install(ID.to_string()), self.now);
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut task = None;
        loop {
            assert!(Instant::now() < deadline, "timed out");
            self.turn();
            pump_store_install(
                &mut self.store,
                &mut task,
                (&self.opts, &self.wasm_host),
                &self.paths.user_packages_dir,
                &self.registry,
            );
            if let Some(task) = task.take() {
                return Ok(task);
            }
            if let CommunityState::Failed { reason, .. } = &self.row().state {
                return Err(reason.clone());
            }
        }
    }

    /// 等編譯與安裝結束，套用結果。
    fn finish_install(&mut self, task: HostTask) -> Result<String, String> {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut task = Some(task);
        loop {
            assert!(Instant::now() < deadline, "timed out");
            self.turn();
            let Some(done) = poll_host_task(&mut task) else {
                continue;
            };
            note_store_install(&mut self.store, &done);
            let mut installed = None;
            let status = finish_host_task(&done, |id| installed = Some(id.to_string()));
            let Some(id) = installed else {
                let HostTaskDone::StoreInstall { result, .. } = done else {
                    unreachable!("a store install ends as one");
                };
                return Err(result.unwrap_err());
            };
            assert_eq!(id, ID);
            adopt_store_package(
                &self.wasm_host,
                &self.opts,
                &self.registry,
                &mut self.persisted,
                &id,
            );
            self.reload();
            return Ok(match status {
                ManagerTaskStatus::Finished { message, .. }
                | ManagerTaskStatus::Running(message) => message,
                other => format!("{other:?}"),
            });
        }
    }

    /// 桌面上的卡片：真的載入並執行 `on-render`，回傳畫面上的字與載入的程式碼。
    fn desktop_text(&self) -> (String, String) {
        assert_eq!(self.specs.len(), 1);
        let (pkg, _, key) = &self.specs[0];
        let (mut sandbox, _) =
            load_package_sandbox(&self.wasm_host, pkg, key, &self.paths.configs_dir).unwrap();
        let (nodes, _) = sandbox.on_render(FRAME).unwrap();
        let text = nodes.iter().find_map(|node| match &node.kind {
            FlatNodeKind::Text { content, .. } => Some(content.clone()),
            _ => None,
        });
        (text.unwrap(), sandbox.code_sha256().to_string())
    }

    /// 畫出一格並回傳像素（軟體繪圖裝置，不開視窗）。
    fn frame(&self) -> Vec<u8> {
        let gpu = SharedGpuDevice::new_warp().unwrap();
        let mut host = ThumbnailHost::new(&gpu, &self.bench.data, 2);
        host.observe(LiveFeed {
            now_ms: self.now * 1000,
            telemetry: MaskedTelemetryBatch::default(),
            performance: PerformanceBatch::default(),
            desktop_channels: Vec::new(),
            desktop: Vec::new(),
        });
        let mut request = request(ID);
        host.render(&gpu, &self.wasm_host, &self.registry, None, &mut request);
        request
            .result
            .expect("drawn")
            .expect("a picture")
            .bgra_pixels
    }

    /// 管理中心的「解除安裝」。
    fn uninstall(&mut self) {
        self.wasm_host.evict_widget(ID);
        let staged = stage_package_removal(ID, &self.paths.user_packages_dir).unwrap();
        assert!(staged);
        let item = record_removal(&mut self.persisted, ID, staged, MONITOR);
        self.removals.push(item);
        self.reload();
        self.turn();
    }

    /// 時限內的「復原」。
    fn undo(&mut self) {
        let item = self.removals.take(ID).unwrap();
        assert!(removal::restore_removal(&item, &self.paths));
        undo_removal_in_layout(&mut self.persisted, &item, MONITOR);
        self.reload();
    }

    /// 復原的時限過了。
    fn undo_window_passes(&mut self) {
        let later = self.removals.next_due().unwrap();
        for item in self.removals.take_due(later) {
            finalize_removal_and_forget(
                &item,
                &self.paths,
                &self.dirs,
                &mut self.persisted,
                &self.layout_path,
            );
            self.store.forget(&item.widget_id, &self.registry);
        }
    }

    fn trusted(&self) -> usize {
        let text = fs::read_to_string(&self.paths.trust_path).unwrap_or_default();
        text.lines().filter(|line| line.ends_with(ID)).count()
    }

    /// 沒有留下任何安裝到一半的東西。
    fn nothing_installed(&self) -> bool {
        self.registry.get(ID).is_none()
            && self.trusted() == 0
            && self.bench.staging_is_empty()
            && !self.paths.user_packages_dir.join(ID).exists()
    }
}

fn first_version() -> (String, Vec<u8>) {
    (manifest(""), component("ONE"))
}

/// 第二版多要一項權限。
fn second_version() -> (String, Vec<u8>) {
    let text = manifest("clipboard_write = true # listed").replace("\"1.2.0\"", "\"1.3.0\"");
    (text, component("TWO"))
}

fn exists(path: &Path) -> bool {
    path.exists()
}

/// 剛建置的 `wgt.exe`。沒有建置時說明並略過；CI 上一定要有。
fn built_wgt() -> Option<WgtTool> {
    let exe = env::current_exe().unwrap();
    let dirs = exe.ancestors().skip(1).take(6);
    let found = dirs
        .map(|dir| dir.join("wgt.exe"))
        .find(|path| path.is_file());
    if found.is_none() {
        let note = "找不到 wgt.exe：先執行 cargo build -p deskkit-cli，才會測試正式版的安裝方式";
        assert!(env::var_os("CI").is_none(), "{note}");
        eprintln!("略過：{note}");
    }
    let limit = Duration::from_secs(60);
    found.map(|exe| WgtTool { exe, limit })
}

/// 以正式版的方式安裝；沒有 `wgt.exe` 時回傳 `false`。
fn through_wgt() -> bool {
    let tool = built_wgt();
    let found = tool.is_some();
    use_tool(tool);
    found
}

#[cfg(feature = "jit")]
#[test]
fn a_community_widget_lives_from_the_signed_list_to_its_final_deletion() {
    whole_life("e2e");
}

#[test]
fn a_community_widget_lives_the_same_life_when_wgt_compiles_it() {
    if through_wgt() {
        whole_life("e2e-wgt");
    }
}

#[cfg(feature = "jit")]
#[test]
fn closing_the_app_during_an_install_does_not_lose_where_it_came_from() {
    closed_halfway("e2e-closed");
}

#[test]
fn a_wgt_that_outlives_the_app_does_not_lose_where_it_came_from() {
    if through_wgt() {
        closed_halfway("e2e-wgt-closed");
    }
}

/// `DeskKit` 在編譯途中結束，編譯自己做完；`app` 沒有收到任何結果。
fn close_during_install(mut app: Machine<'_>) {
    let task = app.begin_install().unwrap();
    drop(app);
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut task = Some(task);
    while poll_host_task(&mut task).is_none() {
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn closed_halfway(tag: &str) {
    const DAY: u64 = 24 * HOUR;
    let _blocking = blocking();
    let bench = Bench::new(tag);
    let (text, wasm) = first_version();
    bench.publish_release(1, &Release::new("1.2.0", &text, &wasm), &[]);
    let mut app = Machine::start(&bench, NOW);
    app.refresh_list();
    let mut now = app.now;
    close_during_install(app);

    // 第一次安裝：重新啟動就認得，也照常載入
    let mut app = Machine::start(&bench, now + 60);
    assert!(app.view().installed.contains(ID));
    app.persisted.enabled_widgets.push(ID.to_string());
    app.reload();
    assert_eq!(app.desktop_text().0, "ONE");

    // 更新途中結束：換成新版的紀錄
    let (new_text, new_wasm) = second_version();
    let second = Release::new("1.3.0", &new_text, &new_wasm);
    bench.publish_release(2, &second, &[]);
    app.refresh_list();
    now = app.now;
    close_during_install(app);
    let mut app = Machine::start(&bench, now + 60);
    assert_eq!(app.desktop_text().0, "TWO");
    assert!(app.view().installed.contains(ID));

    // 之後被停用：沒有打開頁面，每天的檢查也會知道並停止載入
    let hash = sha256_hex(&new_wasm);
    bench.publish_release(3, &second, &[&hash]);
    app.now += 2 * DAY;
    let deadline = Instant::now() + Duration::from_secs(60);
    while blocked_reason(ID).is_none() {
        assert!(Instant::now() < deadline, "timed out");
        app.turn();
    }
    assert_eq!(app.specs.len(), 0);

    // 修正版在更新途中結束，而且結束之前就知道它也被停用：離線重新啟動，一次都不載入
    let fixed_text = new_text.replace("\"1.3.0\"", "\"1.4.0\"");
    let fixed_wasm = component("FIX");
    let fixed = Release::new("1.4.0", &fixed_text, &fixed_wasm);
    bench.publish_release(4, &fixed, &[&hash]);
    app.refresh_list();
    let task = app.begin_install().unwrap();
    let fixed_hash = sha256_hex(&fixed_wasm);
    bench.publish_release(5, &fixed, &[&hash, &fixed_hash]);
    app.refresh_list();
    now = app.now;
    drop(app);
    let mut task = Some(task);
    while poll_host_task(&mut task).is_none() {
        std::thread::sleep(Duration::from_millis(5));
    }
    bench.go_offline();
    let mut app = Machine::start(&bench, now + 60);
    assert_eq!(app.registry.get(ID).unwrap().version().to_string(), "1.4.0");
    assert_eq!(app.specs.len(), 0, "never loaded");
    assert!(blocked_reason(ID).is_some());
    assert!(app.view().installed.contains(ID));
}

#[cfg(feature = "jit")]
#[test]
fn changed_packages_forged_lists_and_older_lists_install_nothing() {
    refusals("e2e-refused");
}

#[test]
fn wgt_checks_the_hashes_itself_and_refuses_the_same_things() {
    if through_wgt() {
        refusals("e2e-wgt-refused");
    }
}

/// 假的 `wgt`：一個批次檔。
fn stand_in(dir: &Path, name: &str, script: &str, limit: Duration) -> WgtTool {
    fs::create_dir_all(dir).unwrap();
    let exe = dir.join(name);
    fs::write(&exe, script.replace('\n', "\r\n")).unwrap();
    WgtTool { exe, limit }
}

#[test]
fn a_missing_failing_or_stuck_wgt_leaves_the_old_version_working() {
    use deskkit_common::ui_copy::{WGT_FAILED, WGT_MISSING, WGT_TOO_SLOW};
    let built = built_wgt();
    if built.is_none() && cfg!(not(feature = "jit")) {
        return;
    }
    let _blocking = blocking();
    let bench = Bench::new("e2e-broken-wgt");
    let (text, wasm) = first_version();
    bench.publish_release(1, &Release::new("1.2.0", &text, &wasm), &[]);
    let mut app = Machine::start(&bench, NOW);
    app.refresh_list();
    use_tool(built.clone());
    assert!(app.install().is_ok());
    app.persisted.enabled_widgets.push(ID.to_string());
    app.reload();
    let old = (app.desktop_text(), app.frame());
    let (new_text, new_wasm) = second_version();
    bench.publish_release(2, &Release::new("1.3.0", &new_text, &new_wasm), &[]);
    app.refresh_list();

    let minute = Duration::from_secs(60);
    let tools = bench.data.join("tools");
    let missing = WgtTool {
        exe: tools.join("wgt.exe"),
        limit: minute,
    };
    let silent = "@echo off\nexit /b 3\n";
    // 說明在很多行輸出之後，而且管線放不下全部
    let talking = "@echo off\n(for /l %%i in (1,1,3000) do @echo a long line that means nothing to people) 1>&2\necho deskkit-user-message: because 1>&2\nexit /b 1\n";
    let not_a_program = stand_in(&tools, "broken.exe", "not a program", minute);
    let cases = [
        (missing, WGT_MISSING),
        (not_a_program, WGT_MISSING),
        (stand_in(&tools, "silent.bat", silent, minute), WGT_FAILED),
        (stand_in(&tools, "talking.bat", talking, minute), "because"),
    ];
    let unchanged = |app: &mut Machine<'_>| {
        app.reload();
        assert_eq!((app.desktop_text(), app.frame()), old);
        assert_eq!(app.registry.get(ID).unwrap().version().to_string(), "1.2.0");
        assert_eq!(app.trusted(), 1);
        assert!(bench.staging_is_empty());
    };
    for (tool, reason) in cases {
        use_tool(Some(tool));
        assert_eq!(app.install().as_deref(), Err(&reason.to_string()));
        unchanged(&mut app);
    }

    // 一直不結束：期間卡片照常，時限到了就停止它
    let forever = "@echo off\n:again\ngoto again\n";
    let limit = Duration::from_secs(3);
    use_tool(Some(stand_in(&tools, "stuck.bat", forever, limit)));
    let started = Instant::now();
    let task = app.begin_install().unwrap();
    assert_eq!(app.row().state, CommunityState::Processing);
    app.reload();
    assert_eq!(app.desktop_text(), old.0);
    let result = app.finish_install(task);
    assert_eq!(result.as_deref(), Err(&WGT_TOO_SLOW.to_string()));
    assert!(started.elapsed() >= limit);
    unchanged(&mut app);

    // 真的 `wgt` 編譯不了的內容：說得出原因
    if built.is_some() {
        use_tool(built.clone());
        let junk = Release::new("1.3.0", &new_text, b"\0asm-not-a-component");
        bench.publish_release(3, &junk, &[]);
        app.refresh_list();
        let reason = app.install().unwrap_err();
        assert!(reason.contains("widget.wasm 可能已損毀"), "{reason}");
        unchanged(&mut app);
        bench.publish_release(4, &Release::new("1.3.0", &new_text, &new_wasm), &[]);
        app.refresh_list();
    }

    // 修好之後，同一個更新裝得起來
    use_tool(built);
    assert_eq!(app.install().as_deref(), Ok("已更新「喝水紀錄」"));
    assert_eq!(app.desktop_text().0, "TWO");
}

#[allow(clippy::too_many_lines)] // 一個小工具從頭到尾的順序，拆開就要重做前面的步驟
fn whole_life(tag: &str) {
    let _blocking = blocking();
    let bench = Bench::new(tag);
    let (text, wasm) = first_version();
    bench.publish_release(1, &Release::new("1.2.0", &text, &wasm), &[]);
    let mut app = Machine::start(&bench, NOW);

    // 清單與同意：確認之前什麼都沒有下載
    app.refresh_list();
    let row = app.row();
    assert_eq!(row.state, CommunityState::Install);
    let asked = row.consent.as_ref().expect("asks first");
    assert_eq!(asked.question(), "要安裝「喝水紀錄」嗎？");
    assert_eq!(asked.items, []);
    assert_eq!(bench.asked(), 2, "only the list and its signature");
    assert!(app.nothing_installed());

    // 下載、核對、編譯、信任紀錄；只放進小工具庫，不自己跑到桌面上
    assert_eq!(app.install().as_deref(), Ok(INSTALLED));
    assert_eq!(bench.asked(), 3);
    assert!(bench.staging_is_empty());
    assert_eq!((app.trusted(), app.specs.len()), (1, 0));
    let installed = app.registry.get(ID).unwrap();
    assert_eq!(
        fs::read(installed.package_dir.join("widget.wasm")).unwrap(),
        wasm
    );
    assert_eq!(app.row().state, CommunityState::Installed);
    assert!(app.view().installed.contains(ID));

    // 使用者放到桌面上：載入並畫得出來
    app.persisted.enabled_widgets.push(ID.to_string());
    let values = BTreeMap::from([("note".to_string(), "mine".to_string())]);
    save_widget_config(&app.paths.configs_dir, ID, &values).unwrap();
    app.reload();
    let (shown, first_code) = app.desktop_text();
    assert_eq!(shown, "ONE");
    let first_frame = app.frame();

    // 重新啟動後照舊
    let now = app.now;
    drop(app);
    let mut app = Machine::start(&bench, now);
    assert_eq!(app.desktop_text().0, "ONE");
    assert_eq!(app.frame(), first_frame);

    // 第二版多要一項權限：再問一次，並標出多的那一項
    let (new_text, new_wasm) = second_version();
    let second = Release::new("1.3.0", &new_text, &new_wasm);
    bench.publish_release(2, &second, &[]);
    app.refresh_list();
    let row = app.row();
    assert_eq!(row.state, CommunityState::UpdateAsks { added: 1 });
    let asked = row.consent.as_ref().expect("asks again");
    assert_eq!(asked.question(), "要更新「喝水紀錄」嗎？");
    assert!(asked.items[0].newly_added);
    assert_eq!(
        app.desktop_text().0,
        "ONE",
        "nothing changes before consent"
    );
    assert_eq!(app.install().as_deref(), Ok("已更新「喝水紀錄」"));
    let (shown, second_code) = app.desktop_text();
    assert_eq!(shown, "TWO", "the card stays where it was");
    assert_ne!(first_code, second_code);
    assert_ne!(app.frame(), first_frame);
    assert_eq!(app.row().state, CommunityState::Installed);
    let config = load_widget_config(
        &app.paths.configs_dir,
        &app.registry.get(ID).unwrap().manifest,
    );
    assert_eq!(config.get("note").map(String::as_str), Some("mine"));

    // 倉庫停用這一版：立刻停止載入，設定留著
    let hash = sha256_hex(&new_wasm);
    bench.publish_release(3, &second, &[&hash]);
    app.refresh_list();
    assert_eq!(app.specs.len(), 0);
    assert!(app.persisted.enabled_widgets.contains(&ID.to_string()));
    let reason = "倉庫已停用這個版本：不安全。";
    assert_eq!(app.row().state.trouble(), Some((reason, false)));

    // 沒有網路時重新啟動也一樣
    let now = app.now;
    drop(app);
    bench.go_offline();
    let before = bench.asked();
    let mut app = Machine::start(&bench, now);
    assert_eq!(blocked_reason(ID).as_deref(), Some(reason));
    assert_eq!((app.specs.len(), bench.asked()), (0, before));

    // 解除安裝、復原：停用的版本不會因為復原又跑起來
    app.uninstall();
    assert!(app.registry.get(ID).is_none());
    app.undo();
    assert_eq!(app.registry.get(ID).unwrap().version().to_string(), "1.3.0");
    assert_eq!(app.specs.len(), 0, "still disabled");
    app.turn();
    assert_eq!(app.specs.len(), 0);
    assert_eq!(app.trusted(), 2);

    // 再解除安裝，時限過後連同設定、資料與信任紀錄一起刪除
    let data = app.paths.data_root.join(ID);
    fs::create_dir_all(&data).unwrap();
    app.uninstall();
    assert!(
        exists(&data) && app.trusted() == 2,
        "kept while undo is offered"
    );
    app.undo_window_passes();
    assert!(app.nothing_installed());
    assert!(!exists(&data));
    assert_eq!(fs::read_dir(&app.paths.configs_dir).unwrap().count(), 0);
    assert_eq!(app.view().installed.len(), 0);
    assert_eq!(app.persisted.removed_bundled, Vec::<String>::new());

    // 刪掉之後可以重新安裝修正過的版本
    let fixed_text = new_text.replace("\"1.3.0\"", "\"1.4.0\"");
    let fixed_wasm = component("FIX");
    bench.publish_release(
        4,
        &Release::new("1.4.0", &fixed_text, &fixed_wasm),
        &[&hash],
    );
    app.refresh_list();
    assert_eq!(app.row().state, CommunityState::Install);
    assert_eq!(app.install().as_deref(), Ok(INSTALLED));
    app.persisted.enabled_widgets.push(ID.to_string());
    app.reload();
    assert_eq!(app.desktop_text().0, "FIX");
}

fn refusals(tag: &str) {
    let _blocking = blocking();
    let bench = Bench::new(tag);
    let (text, wasm) = first_version();
    let first = Release::new("1.2.0", &text, &wasm);
    bench.publish_release(5, &first, &[]);
    let mut app = Machine::start(&bench, NOW);
    app.refresh_list();
    let mismatch = Err(deskkit_common::ui_copy::STORE_FAIL_MISMATCH.to_string());

    // 套件被改過：大小相同、變短、整個換成別的有效套件
    let mut flipped = first.package.clone();
    let middle = flipped.len() / 2;
    flipped[middle] ^= 1;
    let cut = first.package[..middle].to_vec();
    let other = component("BAD");
    let swapped = Release::new("1.2.0", &text, &other).package;
    for bytes in [flipped, cut, swapped] {
        bench.put(package_url("1.2.0"), bytes);
        assert_eq!(app.install(), mismatch);
        assert!(app.nothing_installed());
    }

    // 下載核對過之後、編譯之前，暫存資料夾裡的檔案被換掉
    bench.put(package_url("1.2.0"), first.package.clone());
    app.store
        .command(CommunityCommand::Install(ID.to_string()), app.now);
    let deadline = Instant::now() + Duration::from_secs(60);
    let ready = loop {
        assert!(Instant::now() < deadline, "timed out");
        app.turn();
        if let Some(ready) = app.store.take_ready() {
            break ready;
        }
    };
    fs::write(ready.staged.dir().join("widget.wasm"), &other).unwrap();
    let host = (&app.opts, &app.wasm_host);
    let task = start_store_install(ready, host, &app.paths.user_packages_dir, &app.registry);
    let mut task = Some(task.unwrap());
    let done = loop {
        assert!(Instant::now() < deadline, "timed out");
        if let Some(done) = poll_host_task(&mut task) {
            break done;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let HostTaskDone::StoreInstall { result, .. } = &done else {
        unreachable!("a store install ends as one");
    };
    let reason = result.as_ref().unwrap_err();
    assert!(
        reason.contains("widget.wasm 在你同意安裝後被更動"),
        "{reason}"
    );
    note_store_install(&mut app.store, &done);
    assert!(app.nothing_installed());

    // 正確的內容仍然裝得起來
    assert!(app.install().is_ok());
    assert_eq!(app.row().state, CommunityState::Installed);

    // 別的金鑰簽的新清單、比較舊的清單：都不採用，已安裝的不變
    let (new_text, new_wasm) = second_version();
    let second = Release::new("1.3.0", &new_text, &new_wasm);
    bench.publish_forged(6, &second);
    app.refresh_list();
    assert_eq!(app.row().state, CommunityState::Installed);
    assert!(app.view().notice.is_some(), "and the page says so");
    bench.publish_release(4, &second, &[]);
    app.refresh_list();
    assert_eq!(app.row().state, CommunityState::Installed);
    assert!(app.view().notice.is_some());
    // 重新啟動也不會撿到
    let now = app.now;
    drop(app);
    let mut app = Machine::start(&bench, now);
    app.refresh_list();
    assert_eq!(app.row().state, CommunityState::Installed);
    // 輪到正確的清單
    bench.publish_release(6, &second, &[]);
    app.refresh_list();
    assert_eq!(app.row().state, CommunityState::UpdateAsks { added: 1 });
}
