//! `--bench-thumbnails`：量測小工具庫縮圖的記憶體與時間（`FP-15`），無視窗、可重複。
//!
//! 先以共用的 WASM 宿主載入幾個「桌面上的」小工具（與實機開著小工具庫時相同），再依序跑三種情境，
//! 每個情境前後以 `GetProcessMemoryInfo` 取 Private Bytes：
//! 1. **冷快取**：共用宿主、暫時性沙盒（最多 [`thumbnails::MAX_LIVE_SANDBOXES`] 個）、空的磁碟快取。
//! 2. **熱快取**：同上，磁碟快取已有全部縮圖（第二次開啟小工具庫）。
//! 3. **舊做法**（對照）：另建一個 WASM 宿主、每個套件一個沙盒且全部保留、沒有磁碟快取。
//!
//! 每個情境都模擬管理中心的排程：每一輪把還沒拿到的縮圖問一次（讀取中的下一輪再問），
//! 輪與輪之間等 1 ms，直到全部完成；記錄開始到第一張、到全部完成、單次呼叫最長與結束後的殘留記憶體。
//!
//! 只量縮圖宿主（查表、背景讀檔、沙盒、離屏繪製）：沒有視窗、沒有上傳 GPU 位圖、沒有畫管理中心，
//! 所以實機的「開啟到縮圖出現」會比這裡的數字長，這裡是下限。
//!
//! `--bench-scenario days` 另外檢查哪些套件的縮圖會隨示意日期改變（決定快取鍵要不要含日序）。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use deskkit_common::package::PackageRegistry;
use deskkit_desktop::health_monitor::sample_process_health;
use deskkit_render::{ManagerThumbnailRequest, SharedGpuDevice, manager_thumbnail_requests};
use deskkit_runtime::{SandboxedComponentWidget, WasmComponentHost};

use crate::thumbnails::{self, ThumbnailHost, ThumbnailHostOptions, preview_clock_ms};
use crate::{CliOptions, load_package_sandbox, new_wasm_host, preview_manager_input};

/// 模擬「桌面上已有」的小工具數。
const DESKTOP_WIDGETS: usize = 3;
/// 縮圖的縮放比（與 `--render-preview` 相同的 150%）。
const BENCH_DPI_SCALE: f32 = 1.5;
/// 全部情境的逾時（避免異常時卡住）。
const SCENARIO_TIMEOUT: Duration = Duration::from_secs(120);

/// 一個情境的量測結果。
#[derive(Debug, Clone, Default)]
struct ScenarioResult {
    name: &'static str,
    thumbnails: usize,
    failed: usize,
    first: Duration,
    all: Duration,
    longest_call: Duration,
    peak_delta_mib: f64,
    residual_mib: f64,
    counts: thumbnails::ThumbHostStats,
}

#[allow(clippy::cast_precision_loss)]
fn private_mib() -> f64 {
    sample_process_health().private_bytes as f64 / (1024.0 * 1024.0)
}

/// 等配置器與背景執行緒（磁碟快取寫入）安定下來再取記憶體。
fn settle(wait: Duration) -> f64 {
    std::thread::sleep(wait);
    let _ = deskkit_desktop::health_monitor::compact_process_heap();
    private_mib()
}

/// 要跑的情境（`--bench-scenario`；沒指定時依序跑全部）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Cold,
    Warm,
    Legacy,
    /// 縮圖是否隨日期改變（不量記憶體與時間）
    Days,
}

/// `--bench-scenario` 的值：`cold`、`warm`、`legacy` 或以逗號串接（例如 `cold,cold` 看第二次開啟是否還會累積）。
fn scenarios_for(names: Option<&str>) -> Result<Vec<Scenario>> {
    let Some(names) = names.filter(|n| *n != "all") else {
        return Ok(vec![Scenario::Cold, Scenario::Warm, Scenario::Legacy]);
    };
    names
        .split(',')
        .map(|name| match name.trim() {
            "cold" => Ok(Scenario::Cold),
            "warm" => Ok(Scenario::Warm),
            "legacy" => Ok(Scenario::Legacy),
            "days" => Ok(Scenario::Days),
            other => Err(anyhow::anyhow!(
                "不認得的量測情境「{other}」（可用 cold、warm、legacy、days，以逗號串接）"
            )),
        })
        .collect()
}

/// 執行 `--bench-thumbnails`。單獨跑 `warm` 時沿用上一次 `cold` 留下的磁碟快取
/// （`%TEMP%\deskkit-thumb-bench\thumbnails`）。`--seconds` 為每個情境結束後量殘留記憶體前的等待秒數。
///
/// # Errors
/// GPU、WASM 宿主或示意輸入無法建立、情境名稱不正確時回傳錯誤。
pub fn run(opts: &CliOptions, registry: &PackageRegistry) -> Result<()> {
    let scenarios = scenarios_for(opts.bench_scenario.as_deref())?;
    let gpu = SharedGpuDevice::new().or_else(|_| SharedGpuDevice::new_warp())?;
    let scratch = std::env::temp_dir().join("deskkit-thumb-bench");
    let configs_dir = scratch.join("configs");
    let cache_dir = scratch.join("thumbnails");
    let residual_wait = Duration::from_secs(opts.duration_secs.unwrap_or(1));
    let shared = new_wasm_host(opts, Some(scratch.join("data")))?;
    // 桌面上的小工具：共用宿主的元件快取裡有它們（縮圖命中時不再反序列化）
    let desktop: Vec<SandboxedComponentWidget> = registry
        .all()
        .into_iter()
        .take(DESKTOP_WIDGETS)
        .filter_map(|pkg| load_package_sandbox(&shared, pkg, pkg.id(), &configs_dir).ok())
        .map(|(sandbox, _)| sandbox)
        .collect();
    let input = preview_manager_input(registry, &configs_dir);
    let requests = manager_thumbnail_requests(&input, BENCH_DPI_SCALE);
    let baseline = settle(Duration::from_millis(600));
    println!(
        "[BENCH-THUMBS] 套件 {} 個、縮圖 {} 張、桌面小工具 {} 個；基線 Private Bytes {baseline:.1} MiB；殘留在關閉 {} 秒後量",
        registry.len(),
        requests.len(),
        desktop.len(),
        residual_wait.as_secs()
    );
    let ctx = BenchCtx {
        gpu: &gpu,
        registry,
        requests: &requests,
        residual_wait,
    };
    let mut results = Vec::new();
    for scenario in scenarios {
        results.push(match scenario {
            Scenario::Cold => {
                let _ = std::fs::remove_dir_all(&cache_dir);
                run_shared(&ctx, &shared, &cache_dir, "冷快取（新）")
            }
            Scenario::Warm => run_shared(&ctx, &shared, &cache_dir, "熱快取（新）"),
            Scenario::Legacy => run_legacy(&ctx, new_wasm_host(opts, None)?),
            Scenario::Days => {
                run_day_sensitivity(&ctx, &shared);
                continue;
            }
        });
    }
    print_results(&results);
    drop(desktop);
    Ok(())
}

/// 各情境共用的輸入。
struct BenchCtx<'a> {
    gpu: &'a SharedGpuDevice,
    registry: &'a PackageRegistry,
    requests: &'a [ManagerThumbnailRequest],
    residual_wait: Duration,
}

fn run_shared(
    ctx: &BenchCtx<'_>,
    wasm_host: &WasmComponentHost,
    cache_dir: &Path,
    name: &'static str,
) -> ScenarioResult {
    let before = settle(Duration::from_millis(600));
    let mut host = ThumbnailHost::new(
        ctx.gpu,
        ThumbnailHostOptions::live(Some(PathBuf::from(cache_dir))),
    );
    let mut result = drive(ctx, wasm_host, &mut host, name);
    result.peak_delta_mib = private_mib() - before;
    result.counts = host.stats();
    drop(host);
    // 讓背景執行緒寫完磁碟快取（下一個情境要讀）
    wait_for_cache_files(cache_dir, result.thumbnails - result.failed);
    result.residual_mib = settle(ctx.residual_wait) - before;
    result
}

fn run_legacy(ctx: &BenchCtx<'_>, legacy_host: WasmComponentHost) -> ScenarioResult {
    let before = settle(Duration::from_millis(600));
    let mut host = ThumbnailHost::new(
        ctx.gpu,
        ThumbnailHostOptions {
            disk_dir: None,
            max_live: usize::MAX,
            ..ThumbnailHostOptions::live(None)
        },
    );
    let mut result = drive(ctx, &legacy_host, &mut host, "舊做法（對照）");
    result.peak_delta_mib = private_mib() - before;
    result.counts = host.stats();
    drop(host);
    drop(legacy_host);
    result.residual_mib = settle(ctx.residual_wait) - before;
    result
}

/// 模擬管理中心的排程：每一輪把還沒拿到的縮圖問一次，直到全部完成。
fn drive(
    ctx: &BenchCtx<'_>,
    wasm_host: &WasmComponentHost,
    host: &mut ThumbnailHost,
    name: &'static str,
) -> ScenarioResult {
    let requests = ctx.requests;
    let start = Instant::now();
    let mut done = vec![false; requests.len()];
    let mut result = ScenarioResult {
        name,
        thumbnails: requests.len(),
        ..ScenarioResult::default()
    };
    let mut first: Option<Duration> = None;
    while done.iter().any(|d| !d) && start.elapsed() < SCENARIO_TIMEOUT {
        for (slot, template) in done.iter_mut().zip(requests) {
            if *slot {
                continue;
            }
            let mut req = template.clone();
            let began = Instant::now();
            host.render(ctx.gpu, wasm_host, ctx.registry, &mut req);
            result.longest_call = result.longest_call.max(began.elapsed());
            if req.pending && req.result.is_none() {
                continue;
            }
            *slot = true;
            match req.result {
                Some(Ok(_)) => {
                    first.get_or_insert_with(|| start.elapsed());
                }
                _ => result.failed += 1,
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    result.first = first.unwrap_or_default();
    result.all = start.elapsed();
    result
}

/// 示意時間往後移的天數（隔天、隔幾天換星期、跨月、跨季與跨年）。
const DAY_SHIFTS: [u64; 4] = [1, 3, 40, 200];
const DAY_MS: u64 = 86_400_000;

/// 以 `days` 天後的示意時間產生全部縮圖（不用磁碟快取），回傳每張縮圖像素的雜湊（失敗為 `None`）。
fn thumbnail_hashes_at(
    ctx: &BenchCtx<'_>,
    wasm_host: &WasmComponentHost,
    days: u64,
) -> Vec<Option<u64>> {
    let now = crate::current_unix_ms() + days * DAY_MS;
    let mut host = ThumbnailHost::new(
        ctx.gpu,
        ThumbnailHostOptions {
            disk_dir: None,
            clock: preview_clock_ms(now, deskkit_connect::local_utc_offset_minutes()),
            ..ThumbnailHostOptions::live(None)
        },
    );
    ctx.requests
        .iter()
        .map(|template| {
            let mut req = template.clone();
            host.render(ctx.gpu, wasm_host, ctx.registry, &mut req);
            req.result.and_then(Result::ok).map(|thumb| {
                let mut hasher = DefaultHasher::new();
                thumb.bgra_pixels.hash(&mut hasher);
                hasher.finish()
            })
        })
        .collect()
}

/// `--bench-scenario days`：今天產生兩次（檢查結果是否穩定），再分別往後移 [`DAY_SHIFTS`] 天，
/// 逐套件列出縮圖像素有沒有改變。
fn run_day_sensitivity(ctx: &BenchCtx<'_>, wasm_host: &WasmComponentHost) {
    let today = thumbnail_hashes_at(ctx, wasm_host, 0);
    let again = thumbnail_hashes_at(ctx, wasm_host, 0);
    let shifted: Vec<(u64, Vec<Option<u64>>)> = DAY_SHIFTS
        .iter()
        .map(|&days| (days, thumbnail_hashes_at(ctx, wasm_host, days)))
        .collect();
    // 套件 → (今天兩次不同, 改變的天數)
    let mut verdicts: BTreeMap<&str, (bool, Vec<u64>)> = BTreeMap::new();
    for (i, req) in ctx.requests.iter().enumerate() {
        let entry = verdicts.entry(req.widget_id.as_str()).or_default();
        entry.0 |= today.get(i) != again.get(i);
        for (days, hashes) in &shifted {
            if hashes.get(i) != today.get(i) && !entry.1.contains(days) {
                entry.1.push(*days);
            }
        }
    }
    for (id, (unstable, changed)) in &verdicts {
        let verdict = if *unstable {
            "不穩定（同一天兩次不同）".to_string()
        } else if changed.is_empty() {
            "與日期無關".to_string()
        } else {
            format!("隨日期改變（+{changed:?} 天）")
        };
        let listed = thumbnails::thumbnail_depends_on_day(id);
        println!("[BENCH-DAYS] {id:<32} {verdict}；快取鍵含日序：{listed}");
    }
}

fn wait_for_cache_files(dir: &Path, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        let count = std::fs::read_dir(dir).map_or(0, |entries| {
            entries
                .filter_map(Result::ok)
                .filter(|e| e.path().extension().is_some_and(|x| x == "dkt"))
                .count()
        });
        if count >= expected {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn print_results(results: &[ScenarioResult]) {
    println!(
        "[BENCH-THUMBS] {:<14} {:>5} {:>5} {:>10} {:>10} {:>10} {:>9} {:>9} {:>6} {:>6} {:>6} {:>5}",
        "情境",
        "張數",
        "失敗",
        "第一張ms",
        "全部ms",
        "單次最長ms",
        "增量MiB",
        "殘留MiB",
        "磁碟",
        "沙盒",
        "載入",
        "同時"
    );
    for r in results {
        println!(
            "[BENCH-THUMBS] {:<14} {:>5} {:>5} {:>10} {:>10} {:>10} {:>9.1} {:>9.1} {:>6} {:>6} {:>6} {:>5}",
            r.name,
            r.thumbnails,
            r.failed,
            r.first.as_millis(),
            r.all.as_millis(),
            r.longest_call.as_millis(),
            r.peak_delta_mib,
            r.residual_mib,
            r.counts.disk_hits,
            r.counts.sandbox_renders,
            r.counts.sandbox_loads,
            r.counts.peak_live
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{Scenario, scenarios_for};

    #[test]
    fn scenario_names_parse_in_order_and_reject_unknown() {
        let all = vec![Scenario::Cold, Scenario::Warm, Scenario::Legacy];
        assert_eq!(scenarios_for(None).ok(), Some(all.clone()));
        assert_eq!(scenarios_for(Some("all")).ok(), Some(all));
        assert_eq!(
            scenarios_for(Some("cold, cold,warm")).ok(),
            Some(vec![Scenario::Cold, Scenario::Cold, Scenario::Warm])
        );
        assert_eq!(scenarios_for(Some("days")).ok(), Some(vec![Scenario::Days]));
        assert!(scenarios_for(Some("cold,hot")).is_err());
    }
}
