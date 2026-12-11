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
fn breaker_opens_after_three_consecutive_faults() {
    let (_host, mut widget) = spawn(SandboxLimits::default());
    for _ in 0..3 {
        assert!(matches!(
            widget.on_wakeup(WAKE_TRAP),
            Err(RuntimeError::WasmEngine(_))
        ));
    }
    assert_eq!(widget.circuit_breaker().state(), CircuitState::Open);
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
    for _ in 0..3 {
        assert!(matches!(
            widget.on_wakeup(WAKE_SPIN),
            Err(RuntimeError::ResourceLimitExceeded(_))
        ));
    }
    assert!(matches!(
        widget.on_wakeup(WAKE_OK),
        Err(RuntimeError::CircuitOpen(_))
    ));
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(widget.circuit_breaker().state(), CircuitState::HalfOpen);
    // 半開探針成功 → 回到 Closed
    assert!(widget.on_wakeup(WAKE_OK).expect("probe").0);
    assert_eq!(widget.circuit_breaker().state(), CircuitState::Closed);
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
