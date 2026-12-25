//! 沙盒限額的端到端測試：以手寫 WAT 元件（`tests/fixtures/limits_widget.wat`）實際跑過
//! Fuel、Epoch、記憶體上限與熔斷器，不依賴另外編譯的小工具 `.wasm`。

use std::time::{Duration, Instant};

use deskkit_common::WidgetManifest;
use deskkit_common::trust::sha256_hex;

use crate::{
    CircuitState, ComponentFrameContext, RuntimeError, SandboxLimits, SandboxedComponentWidget,
    WasmComponentHost,
};

const LIMITS_WAT: &str = include_str!("../tests/fixtures/limits_widget.wat");

const WAKE_SPIN: u64 = 1;
const WAKE_GROW_PAST_LIMIT: u64 = 2;
const WAKE_GROW_TO_LIMIT: u64 = 3;
const WAKE_TRAP: u64 = 4;
const WAKE_HAS_TELEMETRY: u64 = 5;
const WAKE_OK: u64 = 0;

fn manifest() -> WidgetManifest {
    WidgetManifest::from_toml_str(
        "[widget]\nid = \"com.example.limits\"\nname = \"Limits\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n",
    )
    .expect("manifest")
}

fn spawn(limits: SandboxLimits) -> (WasmComponentHost, SandboxedComponentWidget) {
    let host = WasmComponentHost::new(limits).expect("host");
    let mut widget = host
        .instantiate_component(manifest(), LIMITS_WAT.as_bytes())
        .expect("fixture component must satisfy the widget world");
    widget.on_init("").expect("init");
    (host, widget)
}

#[test]
fn fixture_component_satisfies_the_widget_world() {
    let (_host, mut widget) = spawn(SandboxLimits::default());
    assert!(widget.on_wakeup(WAKE_OK).expect("wakeup").0);
    assert!(!widget.on_action("x", None).expect("action").0);
    let (nodes, _) = widget
        .on_render(ComponentFrameContext {
            size: deskkit_common::WidgetSize::Small2x2,
            width_dip: 160.0,
            height_dip: 160.0,
            dpi_scale: 1.0,
            theme: deskkit_common::ThemeMode::Dark,
            accent_rgba: 0,
            timestamp_ms: 1,
        })
        .expect("render");
    assert_eq!(nodes.len(), 0);
    widget.on_suspend();
    widget.on_resume();
}

/// 陷阱後重建的實例馬上有重建前的讀數，不會空一拍；隔太久的舊讀數不送。
#[test]
fn a_rebuilt_widget_gets_the_recent_telemetry_back() {
    for (wait_secs, kept) in [(1, true), (10, false)] {
        let (_host, mut widget) = spawn(SandboxLimits::default());
        assert!(!widget.on_wakeup(WAKE_HAS_TELEMETRY).expect("wakeup").0);
        widget
            .on_telemetry(&deskkit_common::MaskedTelemetryBatch::default())
            .expect("telemetry");
        widget.on_wakeup(WAKE_TRAP).expect_err("trap");
        widget.advance_clock(Duration::from_secs(wait_secs));
        let fed = widget.on_wakeup(WAKE_HAS_TELEMETRY).expect("rebuilt").0;
        assert_eq!(fed, kept, "{wait_secs} 秒後");
        assert_eq!(widget.rebuild_count(), 1);
    }
}

/// 沒有用到處理器時間（執行緒一直在等）。
#[allow(clippy::unnecessary_wraps)] // 型別須與 `ThreadCpuClock` 相同
fn waiting() -> Option<Duration> {
    Some(Duration::ZERO)
}

/// 每次讀取都比前一次多用 200 ms 處理器時間。
#[allow(clippy::unnecessary_wraps)] // 型別須與 `ThreadCpuClock` 相同
fn working() -> Option<Duration> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static USED_MS: AtomicU64 = AtomicU64::new(0);
    Some(Duration::from_millis(
        USED_MS.fetch_add(200, Ordering::Relaxed),
    ))
}

fn spawn_with_clock(
    limits: SandboxLimits,
    clock: crate::ThreadCpuClock,
) -> (WasmComponentHost, SandboxedComponentWidget) {
    let host = WasmComponentHost::new(limits).expect("host");
    host.set_thread_cpu_clock(clock);
    let mut widget = host
        .instantiate_component(manifest(), LIMITS_WAT.as_bytes())
        .expect("fixture");
    widget.on_init("").expect("init");
    (host, widget)
}

/// 期限到了但小工具幾乎沒用到處理器時間：讓它做完，不重建也不算故障。
#[test]
fn a_call_held_up_by_a_busy_pc_finishes_and_is_not_a_fault() {
    let (_host, mut widget) = spawn_with_clock(SandboxLimits::default(), waiting);
    for _ in 0..20 {
        widget.hold_next_call(true);
        widget.on_render(render_ctx()).expect("finishes");
    }
    assert_eq!(widget.rebuild_count(), 0);
    assert_eq!(widget.circuit_breaker().last_error(), None);

    // 只看牆鐘時，同樣的延遲會中止呼叫；三次就暫停執行
    let (_host, mut widget) = spawn(SandboxLimits::default());
    for _ in 0..3 {
        widget.hold_next_call(true);
        widget.on_render(render_ctx()).expect_err("aborted");
        widget.advance_clock(Duration::from_secs(10));
    }
    assert_eq!(widget.circuit_state(), CircuitState::Open);
}

/// 實際日誌裡一張「系統監測」卡片所屬套件一小時內的延遲（距第一次的秒數）：最後一次之後，
/// 卡片十五分鐘沒有再執行。只看牆鐘時會重現這個結果；算處理器時間就不會。
#[test]
fn an_hour_of_scattered_delays_no_longer_pauses_a_widget() {
    const AT: [u64; 11] = [0, 62, 64, 207, 212, 598, 606, 1364, 3115, 3370, 3401];
    let play = |mut widget: SandboxedComponentWidget| {
        let mut last = 0;
        for at in AT {
            widget.advance_clock(Duration::from_secs(at - last));
            last = at;
            widget.hold_next_call(true);
            let _ = widget.on_render(render_ctx());
            // 下一拍照常更新
            widget.advance_clock(Duration::from_millis(1));
            let _ = widget.on_wakeup(WAKE_OK);
        }
        widget.advance_clock(Duration::from_secs(15 * 60));
        widget
    };
    let (_host, widget) = spawn(SandboxLimits::default());
    let mut widget = play(widget);
    assert!(matches!(
        widget.on_render(render_ctx()),
        Err(RuntimeError::CircuitOpen(_))
    ));
    let (_host, widget) = spawn_with_clock(SandboxLimits::default(), waiting);
    let mut widget = play(widget);
    widget.on_render(render_ctx()).expect("still running");
    assert_eq!(widget.rebuild_count(), 0);
}

/// 用掉的處理器時間超過預算：照舊中止並算故障。
#[test]
fn a_call_that_burns_cpu_time_is_still_a_fault() {
    let (_host, mut widget) = spawn_with_clock(SandboxLimits::default(), working);
    widget.hold_next_call(true);
    let err = widget.on_render(render_ctx()).expect_err("aborted");
    assert!(
        matches!(&err, RuntimeError::ResourceLimitExceeded(msg) if msg.contains("epoch")),
        "{err}"
    );
    assert_eq!(
        widget.circuit_breaker().faults_in_window_at(Instant::now()),
        1
    );
}

/// 一直跑、處理器時間又怎麼看都沒增加：約 1 秒後仍會中止，不會停住 UI；不算故障，資料也留著。
#[test]
fn a_call_that_never_ends_is_given_up_within_about_a_second() {
    let limits = SandboxLimits {
        max_fuel_per_call: u64::MAX,
        ..SandboxLimits::default()
    };
    let (_host, mut widget) = spawn_with_clock(limits, waiting);
    widget
        .on_telemetry(&deskkit_common::MaskedTelemetryBatch::default())
        .expect("telemetry");
    let started = Instant::now();
    let err = widget.on_wakeup(WAKE_SPIN).expect_err("given up");
    assert!(matches!(err, RuntimeError::Stalled(_)), "{err}");
    let took = started.elapsed();
    assert!(
        took > Duration::from_millis(700) && took < Duration::from_secs(5),
        "{took:?}"
    );
    assert_eq!(
        widget.circuit_breaker().faults_in_window_at(Instant::now()),
        0
    );
    assert!(widget.on_wakeup(WAKE_HAS_TELEMETRY).expect("rebuilt").0);
    assert_eq!(widget.rebuild_count(), 1);
}

/// 睡眠不用處理器時間，也沒有檢查點能中止它：直接拒絕。
#[test]
fn a_widget_cannot_sleep_on_the_ui_thread() {
    let host = WasmComponentHost::new(SandboxLimits::default()).expect("host");
    let sleeper = LIMITS_WAT
        .replace('\r', "")
        .replacen(
            "(component\n  (core module $m\n",
            "(component
  (import \"wasi:io/poll@0.2.0\" (instance $poll
    (export \"pollable\" (type $p (sub resource)))
    (export \"[method]pollable.block\" (func (param \"self\" (borrow $p))))))
  (alias export $poll \"pollable\" (type $pollable))
  (import \"wasi:clocks/monotonic-clock@0.2.0\" (instance $clock
    (alias outer 1 $pollable (type $q0))
    (export \"pollable\" (type $q (eq $q0)))
    (export \"subscribe-duration\" (func (param \"when\" u64) (result (own $q))))))
  (core func $sleep (canon lower (func $clock \"subscribe-duration\")))
  (core func $block (canon lower (func $poll \"[method]pollable.block\")))
  (core instance $wasi (export \"sleep\" (func $sleep)) (export \"block\" (func $block)))
  (core module $m
    (import \"wasi\" \"sleep\" (func $sleep (param i64) (result i32)))
    (import \"wasi\" \"block\" (func $block (param i32)))
",
            1,
        )
        .replacen(
            "(core instance $i (instantiate $m))",
            "(core instance $i (instantiate $m (with \"wasi\" (instance $wasi))))",
            1,
        )
        .replacen(
            "(if (i64.eq (local.get $t) (i64.const 4))\n        (then unreachable))",
            "(if (i64.eq (local.get $t) (i64.const 4))
        (then (call $block (call $sleep (i64.const 3000000000)))))",
            1,
        );
    let mut widget = host
        .instantiate_component(manifest(), sleeper.as_bytes())
        .expect("sleeper");
    widget.on_init("").expect("init");
    let started = Instant::now();
    let err = widget.on_wakeup(WAKE_TRAP).expect_err("refused");
    assert!(err.to_string().contains("may not sleep"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn infinite_loop_is_aborted_by_fuel() {
    let (_host, mut widget) = spawn(SandboxLimits::default());
    let started = Instant::now();
    let err = widget
        .on_wakeup(WAKE_SPIN)
        .expect_err("infinite loop must not return");
    assert!(
        matches!(&err, RuntimeError::ResourceLimitExceeded(msg) if msg.contains("fuel")),
        "{err}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    // 陷阱後 wasmtime 不允許再進入同一實例：下一次呼叫前自動在新的 Store 重建並重跑 on-init
    assert!(widget.needs_reinstantiate());
    // 單次故障不熔斷，下一次呼叫照常執行
    assert!(widget.on_wakeup(WAKE_OK).expect("still callable").0);
    assert!(!widget.needs_reinstantiate());
    assert_eq!(widget.circuit_breaker().state(), CircuitState::Closed);
}

#[test]
fn infinite_loop_is_aborted_by_epoch_when_fuel_is_ample() {
    let limits = SandboxLimits {
        max_fuel_per_call: u64::MAX,
        max_epoch_ticks: 2,
        ..SandboxLimits::default()
    };
    let (_host, mut widget) = spawn(limits);
    let started = Instant::now();
    let err = widget
        .on_wakeup(WAKE_SPIN)
        .expect_err("infinite loop must not return");
    assert!(
        matches!(&err, RuntimeError::ResourceLimitExceeded(msg) if msg.contains("epoch")),
        "{err}"
    );
    // epoch 每 100 ms 遞增；2 ticks 約 0.1–0.2 秒，給足寬限避免慢機器誤判
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn memory_growth_beyond_8_mib_fails() {
    let (_host, mut widget) = spawn(SandboxLimits::default());
    // 1 + 128 頁 = 8 MiB + 64 KiB：被 StoreLimits 拒絕，memory.grow 回傳 -1（不是故障）
    assert!(!widget.on_wakeup(WAKE_GROW_PAST_LIMIT).expect("grow call").0);
    // 1 + 127 頁 = 剛好 8 MiB：允許
    assert!(widget.on_wakeup(WAKE_GROW_TO_LIMIT).expect("grow call").0);
    // 已在上限，再成長任何頁數都失敗
    assert!(!widget.on_wakeup(WAKE_GROW_PAST_LIMIT).expect("grow call").0);
    assert_eq!(widget.circuit_breaker().state(), CircuitState::Closed);
}

#[test]
fn breaker_opens_after_three_faults_within_the_window() {
    let (_host, mut widget) = spawn(SandboxLimits::default());
    for _ in 0..3 {
        assert!(matches!(
            widget.on_wakeup(WAKE_TRAP),
            Err(RuntimeError::WasmEngine(_))
        ));
        // 第二次故障起重建有退避：等退避到期再呼叫
        widget.advance_clock(Duration::from_secs(5));
    }
    assert_eq!(widget.circuit_state(), CircuitState::Open);
    // 熔斷後連正常呼叫也不進入 WASM
    assert!(matches!(
        widget.on_wakeup(WAKE_OK),
        Err(RuntimeError::CircuitOpen(_))
    ));
    assert!(matches!(
        widget.on_action("x", None),
        Err(RuntimeError::CircuitOpen(_))
    ));
    // 使用者在管理中心按「重新啟用」：重設熔斷器後實例重建，呼叫恢復正常
    widget.reset_circuit_breaker();
    assert!(widget.on_wakeup(WAKE_OK).expect("after manual reset").0);
}

#[test]
fn breaker_recovers_after_cooldown() {
    let limits = SandboxLimits {
        circuit_cooldown_ms: 50,
        ..SandboxLimits::default()
    };
    let (_host, mut widget) = spawn(limits);
    for i in 0..3 {
        if i > 0 {
            widget.advance_clock(Duration::from_secs(5));
        }
        assert!(matches!(
            widget.on_wakeup(WAKE_SPIN),
            Err(RuntimeError::ResourceLimitExceeded(_))
        ));
    }
    assert!(matches!(
        widget.on_wakeup(WAKE_OK),
        Err(RuntimeError::CircuitOpen(_))
    ));
    widget.advance_clock(Duration::from_millis(80));
    assert_eq!(widget.circuit_state(), CircuitState::HalfOpen);
    // 半開探針成功 → 回到 Closed
    assert!(widget.on_wakeup(WAKE_OK).expect("probe").0);
    assert_eq!(widget.circuit_state(), CircuitState::Closed);
}

fn render_ctx() -> ComponentFrameContext {
    ComponentFrameContext {
        size: deskkit_common::WidgetSize::Small2x2,
        width_dip: 160.0,
        height_dip: 160.0,
        dpi_scale: 1.0,
        theme: deskkit_common::ThemeMode::Dark,
        accent_rgba: 0,
        timestamp_ms: 1,
    }
}

fn render_at(ts: u64) -> ComponentFrameContext {
    ComponentFrameContext {
        timestamp_ms: ts,
        ..render_ctx()
    }
}

#[test]
fn oversized_render_output_is_a_resource_fault_not_a_truncation() {
    let (_host, mut widget) = spawn(SandboxLimits::default());
    // 600 個節點：轉換後超過節點數上限
    let err = widget.on_render(render_at(2)).expect_err("600 nodes");
    assert!(
        matches!(&err, RuntimeError::ResourceLimitExceeded(msg) if msg.contains("600 nodes")),
        "{err}"
    );
    // 不是陷阱：實例仍可用，不需要重建
    assert!(!widget.needs_reinstantiate());
    assert_eq!(
        widget.circuit_breaker().faults_in_window_at(Instant::now()),
        1
    );
    // 正常的回傳不受影響
    assert_eq!(widget.on_render(render_at(1)).expect("normal").0.len(), 0);

    // 宣稱 100000 個節點：hostcall fuel 在宿主配置前就中止（陷阱，下次呼叫前重建）
    let err = widget.on_render(render_at(3)).expect_err("100000 nodes");
    assert!(
        matches!(&err, RuntimeError::ResourceLimitExceeded(msg) if msg.contains("hostcall fuel")),
        "{err}"
    );
    assert!(widget.needs_reinstantiate());
    // 第三次超量：熔斷開啟
    widget.advance_clock(Duration::from_secs(5));
    assert!(widget.on_render(render_at(2)).is_err());
    assert_eq!(widget.circuit_state(), CircuitState::Open);
}

#[test]
fn a_render_busy_for_about_300_ms_opens_the_breaker_after_three_calls() {
    // fuel 放到無上限，只留牆鐘期限與慢呼叫預算（實測預設的 200 萬步 fuel 也會攔下這個呼叫）
    let limits = SandboxLimits {
        max_fuel_per_call: u64::MAX,
        ..SandboxLimits::default()
    };
    let (_host, mut widget) = spawn(limits);
    // 每次 render 對 8 MiB 記憶體 memory.fill 1000 次（約 0.2–0.5 秒）：
    // 高頻回呼的期限是 2 個 epoch tick（約 0.1–0.2 秒），所以被 epoch 中止；就算機器快到
    // 在期限前做完，也超過 50 ms 的慢呼叫預算。兩種情況都記為故障。
    let started = Instant::now();
    for i in 0..3 {
        if i > 0 {
            widget.advance_clock(Duration::from_secs(5));
        }
        let _ = widget.on_render(render_at(100 + 1000));
    }
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "三次呼叫各自在約 0.2 秒內被中止，總共花了 {:?}",
        started.elapsed()
    );
    assert_eq!(widget.circuit_state(), CircuitState::Open);
    assert!(matches!(
        widget.on_render(render_at(1)),
        Err(RuntimeError::CircuitOpen(_))
    ));
}

#[test]
fn slow_but_successful_calls_count_as_faults() {
    // 期限放寬到 5 秒、慢呼叫預算收緊到 1 ms：呼叫會成功回傳，但每次都算一次慢呼叫故障
    let limits = SandboxLimits {
        max_fuel_per_call: u64::MAX,
        frequent_epoch_ticks: 50,
        frequent_slow_fault_us: 1_000,
        ..SandboxLimits::default()
    };
    let (_host, mut widget) = spawn(limits);
    for n in 1..=3 {
        let (nodes, metrics) = widget
            .on_render(render_at(100 + 50))
            .expect("slow render still returns its output");
        assert_eq!(nodes.len(), 0);
        assert!(metrics.elapsed_us > 1_000, "{}", metrics.elapsed_us);
        assert!(!widget.needs_reinstantiate(), "slow is not a trap");
        if n < 3 {
            assert_eq!(widget.circuit_state(), CircuitState::Closed);
        }
    }
    assert_eq!(widget.circuit_state(), CircuitState::Open);
    assert!(
        widget
            .circuit_breaker()
            .last_error()
            .is_some_and(|e| e.starts_with("slow call"))
    );
}

#[test]
fn frequent_callbacks_get_a_shorter_wall_clock_deadline_than_init_and_actions() {
    let limits = SandboxLimits {
        max_fuel_per_call: u64::MAX,
        ..SandboxLimits::default()
    };
    let (_host, mut widget) = spawn(limits);
    let started = Instant::now();
    let err = widget.on_wakeup(WAKE_SPIN).expect_err("spin");
    assert!(
        matches!(&err, RuntimeError::ResourceLimitExceeded(msg) if msg.contains("epoch")),
        "{err}"
    );
    // 2 ticks：最遲約 0.2 秒（給排程延遲寬限）
    assert!(
        started.elapsed() < Duration::from_millis(600),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn trap_only_in_on_wakeup_cannot_cause_a_rebuild_storm() {
    // 只有 on-wakeup 陷阱、其他回呼都成功：舊版每次成功都把計數歸零，
    // 會每秒「重建 → 成功 → 再陷阱」無限循環
    let (_host, mut widget) = spawn(SandboxLimits::default());
    for _ in 0..60 {
        widget.advance_clock(Duration::from_secs(1));
        let _ = widget.on_wakeup(WAKE_TRAP);
        let _ = widget.on_render(render_ctx());
    }
    assert!(
        widget.rebuild_count() <= 3,
        "60 圈內重建 {} 次",
        widget.rebuild_count()
    );
    assert_eq!(widget.circuit_state(), CircuitState::Open);
    // 熔斷開啟時任何回呼都不進入 WASM，也不重建
    let rebuilds = widget.rebuild_count();
    assert!(matches!(
        widget.on_render(render_ctx()),
        Err(RuntimeError::CircuitOpen(_))
    ));
    assert_eq!(widget.rebuild_count(), rebuilds);
}

const HOST_API_HEAD: &str = include_str!("../tests/fixtures/host_api_widget_head.wat");

/// 呼叫 host-api 的測試元件：前半段（匯入與核心模組）＋ `limits_widget.wat` 的型別與匯出。
fn host_api_wat() -> String {
    let tail = LIMITS_WAT
        .find(";; ---- interface types ----")
        .map_or("", |at| &LIMITS_WAT[at..]);
    format!("{HOST_API_HEAD}\n  {tail}")
}

fn host_api_manifest() -> WidgetManifest {
    WidgetManifest::from_toml_str(
        "[widget]\nid = \"com.example.hostapi\"\nname = \"Host API\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[permissions]\nopen_uri = true\nclipboard_write = true\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n",
    )
    .expect("manifest")
}

fn spawn_host_api(data_root: &std::path::Path) -> (WasmComponentHost, SandboxedComponentWidget) {
    let host = WasmComponentHost::with_data_root(SandboxLimits::default(), data_root.to_path_buf())
        .expect("host");
    let mut widget = host
        .instantiate_component(host_api_manifest(), host_api_wat().as_bytes())
        .expect("host-api fixture must satisfy the widget world");
    widget.on_init("").expect("init");
    (host, widget)
}

fn temp_data_root(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let root = std::env::temp_dir().join(format!(
        "deskkit-sandbox-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    root
}

#[test]
fn thousand_kv_sets_in_one_callback_write_the_file_at_most_once() {
    let root = temp_data_root("kv");
    let kv_file = root.join("com.example.hostapi").join("kv.json");
    let (_host, mut widget) = spawn_host_api(&root);
    assert!(widget.on_wakeup(1000).expect("1000 kv-set").0);
    assert_eq!(widget.kv_disk_writes(), 1, "一次回呼最多寫一次");
    assert!(kv_file.is_file());
    // 最小寫入間隔內的下一次回呼：只標記 dirty
    assert!(widget.on_wakeup(1000).expect("again").0);
    assert_eq!(widget.kv_disk_writes(), 1);
    // 宿主主迴圈的定期檢查：間隔到期才寫
    widget.flush_storage_if_due();
    assert_eq!(widget.kv_disk_writes(), 1);
    widget.advance_clock(crate::isolation::KV_MIN_FLUSH_INTERVAL);
    widget.flush_storage_if_due();
    assert_eq!(widget.kv_disk_writes(), 2);
    // 暫停前立即寫入
    assert!(widget.on_wakeup(3).expect("set").0);
    widget.on_suspend();
    assert_eq!(widget.kv_disk_writes(), 3);
    drop(widget);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn one_click_lets_through_one_external_link_and_one_clipboard_write() {
    let root = temp_data_root("gesture");
    let (_host, mut widget) = spawn_host_api(&root);
    for _ in 0..2 {
        // 每次點擊各自計算預算
        assert!(!widget.on_action("go", None).expect("action").0);
        let queued = widget.take_host_actions();
        let links = queued
            .iter()
            .filter(|q| matches!(q.request, crate::HostActionRequest::OpenUri(_)))
            .count();
        let clips = queued
            .iter()
            .filter(|q| matches!(q.request, crate::HostActionRequest::ClipboardWrite(_)))
            .count();
        assert_eq!(links, 1, "8 個 open-uri 只放行 1 個");
        assert_eq!(clips, 1, "8 個剪貼簿寫入只放行 1 個");
        assert!(queued.iter().all(|q| q.user_gesture));
    }
    drop(widget);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn same_id_and_version_with_new_code_gets_a_fresh_component() {
    let host = WasmComponentHost::new(SandboxLimits::default()).expect("host");
    let msha = sha256_hex(b"manifest");
    let v1 = host
        .precompile_component(LIMITS_WAT.as_bytes())
        .expect("precompile v1");
    // 同 ID、同版本，但 on-action 改為回傳 true 的「修正建置」
    let patched = LIMITS_WAT.replace(
        "(func (export \"on-action\") (param i32 i32 i32 i32 i32) (result i32) (i32.const 0))",
        "(func (export \"on-action\") (param i32 i32 i32 i32 i32) (result i32) (i32.const 1))",
    );
    assert_ne!(
        patched, LIMITS_WAT,
        "fixture text changed; update the patch"
    );
    let v2 = host
        .precompile_component(patched.as_bytes())
        .expect("precompile v2");
    assert_ne!(sha256_hex(&v1), sha256_hex(&v2));
    host.trust_artifact("com.example.limits", &sha256_hex(&v1), &msha);
    host.trust_artifact("com.example.limits", &sha256_hex(&v2), &msha);

    let mut first = host
        .instantiate_precompiled_cached(manifest(), &msha, || Ok(v1.clone()))
        .expect("v1");
    assert!(!first.on_action("x", None).expect("v1 action").0);
    assert_eq!(first.code_sha256(), sha256_hex(&v1));
    assert_eq!(host.cached_component_count("com.example.limits"), 1);

    // 磁碟上的 .cwasm 換成新內容：不會命中舊快取，而是載入新程式碼
    let mut second = host
        .instantiate_precompiled_cached(manifest(), &msha, || Ok(v2.clone()))
        .expect("v2");
    assert!(second.on_action("x", None).expect("v2 action").0);
    assert_eq!(second.code_sha256(), sha256_hex(&v2));
    assert_eq!(host.cached_component_count("com.example.limits"), 2);

    // 安裝／移除後清掉此 ID 的快取
    host.evict_widget("com.example.limits");
    assert_eq!(host.cached_component_count("com.example.limits"), 0);

    // 快取命中也會重新比對信任：Manifest 雜湊不同即拒絕
    assert!(matches!(
        host.instantiate_precompiled_cached(manifest(), &sha256_hex(b"edited"), || Ok(v2.clone())),
        Err(RuntimeError::UntrustedArtifact(_))
    ));
}

#[test]
fn ephemeral_instances_share_the_cache_but_never_add_to_it_or_touch_disk() {
    let root = temp_data_root("ephemeral");
    let host =
        WasmComponentHost::with_data_root(SandboxLimits::default(), root.clone()).expect("host");
    let msha = sha256_hex(b"manifest");
    let wat = host_api_wat();
    let cwasm = host
        .precompile_component(wat.as_bytes())
        .expect("precompile");
    host.trust_artifact("com.example.hostapi", &sha256_hex(&cwasm), &msha);

    // 快取未命中：可以用，但不放進共用快取（關閉小工具庫後程式碼頁隨實例歸還）
    let mut preview = host
        .instantiate_precompiled_ephemeral(host_api_manifest(), &msha, || Ok(cwasm.clone()))
        .expect("ephemeral");
    preview.on_init("").expect("init");
    assert!(preview.on_wakeup(1000).expect("kv-set").0);
    preview.on_suspend();
    assert_eq!(preview.kv_disk_writes(), 0, "預覽的 KV 只在記憶體");
    assert!(!root.join("com.example.hostapi").exists());
    assert_eq!(host.cached_component_count("com.example.hostapi"), 0);
    drop(preview);

    // 桌面實例載入後放進快取；之後的預覽直接命中，不會多一份
    let resident = host
        .instantiate_precompiled_cached(host_api_manifest(), &msha, || Ok(cwasm.clone()))
        .expect("resident");
    assert_eq!(host.cached_component_count("com.example.hostapi"), 1);
    let hit = host
        .instantiate_precompiled_ephemeral(host_api_manifest(), &msha, || Ok(cwasm.clone()))
        .expect("ephemeral hit");
    assert_eq!(hit.code_sha256(), resident.code_sha256());
    assert_eq!(host.cached_component_count("com.example.hostapi"), 1);

    // 信任檢查一樣嚴格
    assert!(matches!(
        host.instantiate_precompiled_ephemeral(host_api_manifest(), &sha256_hex(b"x"), || Ok(
            cwasm.clone()
        )),
        Err(RuntimeError::UntrustedArtifact(_))
    ));
    drop((hit, resident));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn previews_prepared_in_the_background_need_no_file_and_keep_every_trust_check() {
    let root = temp_data_root("prepared");
    std::fs::create_dir_all(&root).expect("dir");
    let host = WasmComponentHost::new(SandboxLimits::default()).expect("host");
    let id = "com.example.hostapi";
    let msha = sha256_hex(b"manifest");
    let cwasm = host
        .precompile_component(host_api_wat().as_bytes())
        .expect("precompile");
    let path = root.join("widget.cwasm");
    std::fs::write(&path, &cwasm).expect("write");
    let prepare = |loader: crate::PreviewLoader| {
        let (msha, path) = (msha.clone(), path.clone());
        std::thread::spawn(move || loader.prepare(id, &msha, &path))
            .join()
            .expect("thread")
    };

    // 不受信任的檔案在背景一樣拒絕
    assert!(matches!(
        prepare(host.preview_loader()),
        Err(RuntimeError::UntrustedArtifact(_))
    ));
    assert!(!host.preview_is_prepared(id, &msha));

    host.trust_artifact(id, &sha256_hex(&cwasm), &msha);
    prepare(host.preview_loader()).expect("prepare");
    assert!(host.preview_is_prepared(id, &msha));
    let no_file = || Err(RuntimeError::WasmEngine("no file".into()));
    host.instantiate_precompiled_ephemeral(host_api_manifest(), &msha, no_file)
        .expect("備好之後不必讀檔")
        .on_init("")
        .expect("init");
    assert_eq!(host.cached_component_count(id), 0, "不佔桌面共用的快取");

    // 信任被撤銷後，記憶體裡備好的也不能用
    host.set_trusted_artifacts(deskkit_common::trust::TrustedArtifacts::new());
    assert!(matches!(
        host.instantiate_precompiled_ephemeral(host_api_manifest(), &msha, || Ok(cwasm.clone())),
        Err(RuntimeError::UntrustedArtifact(_))
    ));
    host.trust_artifact(id, &sha256_hex(&cwasm), &msha);

    // 釋放、移除之前就開始的背景載入，結果直接丟棄
    let late = host.preview_loader();
    host.release_preview_components();
    prepare(late).expect("prepare");
    assert!(!host.preview_is_prepared(id, &msha));
    let late = host.preview_loader();
    host.evict_widget(id);
    prepare(late).expect("prepare");
    assert!(!host.preview_is_prepared(id, &msha));
    let _ = std::fs::remove_dir_all(&root);
}

/// 只用來確認有沒有接上的通知處理。
struct NoopSink;

impl crate::NotifySink for NoopSink {
    fn notify(
        &self,
        _origin: crate::NotifyOrigin<'_>,
        _note: deskkit_common::notify_policy::Notification,
    ) -> Result<(), deskkit_common::notify_policy::NotifyError> {
        Ok(())
    }

    fn schedule(
        &self,
        _origin: crate::NotifyOrigin<'_>,
        _id: &str,
        _at_ms: u64,
        _note: deskkit_common::notify_policy::Notification,
    ) -> Result<(), deskkit_common::notify_policy::NotifyError> {
        Ok(())
    }

    fn cancel(&self, _origin: crate::NotifyOrigin<'_>, _id: &str) -> bool {
        true
    }

    fn cancel_all(&self, _origin: crate::NotifyOrigin<'_>) {}
}

/// 預覽與桌面實例同一個 ID：預覽接上通知處理的話，會改寫或取消使用者真正的提醒。
#[test]
fn only_resident_instances_can_reach_the_notification_sink() {
    let host = WasmComponentHost::new(SandboxLimits::default()).expect("host");
    host.set_notify_sink(std::sync::Arc::new(NoopSink));
    let msha = sha256_hex(b"manifest");
    let cwasm = host
        .precompile_component(host_api_wat().as_bytes())
        .expect("precompile");
    host.trust_artifact("com.example.hostapi", &sha256_hex(&cwasm), &msha);
    let mut declared = host_api_manifest();
    declared.permissions.notifications = true;
    let preview = host
        .instantiate_precompiled_ephemeral(declared.clone(), &msha, || Ok(cwasm.clone()))
        .expect("ephemeral");
    assert!(!preview.has_notify_sink());
    let resident = host
        .instantiate_precompiled_cached(declared, &msha, || Ok(cwasm.clone()))
        .expect("resident");
    assert!(resident.has_notify_sink());
}

/// WIT 0.6.0（寬度鎖定 style-props）元件 AOT 預編譯成 `.cwasm` 後可正常載入。
#[test]
fn widget_built_against_wit_0_6_0_loads_from_cwasm_on_the_0_6_0_host() {
    assert!(HOST_API_HEAD.contains("deskkit:widget/host-api@0.6.0"));
    assert_eq!(
        deskkit_common::host_wit_version(),
        deskkit_common::semver::Version::new(0, 6, 0)
    );
    let host = WasmComponentHost::new(SandboxLimits::default()).expect("host");
    let cwasm = host
        .precompile_component(host_api_wat().as_bytes())
        .expect("AOT precompile of a 0.6.0 component");
    let manifest = host_api_manifest();
    let msha = sha256_hex(b"manifest");
    host.trust_artifact(&manifest.widget.id, &sha256_hex(&cwasm), &msha);
    let mut widget = host
        .instantiate_precompiled(manifest, &msha, &cwasm)
        .expect("0.6.0 .cwasm must instantiate on the 0.6.0 host");
    widget.on_init("").expect("init");
    assert!(widget.on_wakeup(1).expect("wakeup").0);
}
