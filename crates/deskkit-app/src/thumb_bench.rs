//! `--bench-thumbnails`：量測小工具庫即時預覽的時間與記憶體，無視窗、可重複。
//!
//! 使用真實的遙測執行緒與真實時鐘，模擬展示架同時看得見 N 張卡片（每個「套件＋模式」一張）：
//! 1. **首圖**：開啟到第一張、到全部完成；含載入沙盒與等待第一筆遙測。
//! 2. **每秒更新**：[`ROUNDS`] 輪，每輪每張各問一次；分開計算有重畫與內容沒變的次數和時間。
//! 3. **外觀切換**：換主題與色調後，全部看得見的卡片重畫一次的總時間（目標 100 ms）。
//! 4. **離開前景 35 秒後換外觀**：以模擬的時間讓頻道退訂、沙盒釋放（不真的等待），再換一次主題；新的讀數還沒到，
//!    每張仍要立刻重畫。
//! 5. **關閉**：釋放後剩餘的沙盒數、頻道數與記憶體。
//!
//! 只量宿主端（沙盒、離屏繪製、回讀）：不含上傳 GPU 位圖與重畫管理中心視窗。
//! 最後一輪的圖存到 `%TEMP%\deskkit-thumb-bench\live`，供人工比對。
//!
//! `--bench-scenario live,live20`：依序跑幾種卡片數（`live` 為 [`DEFAULT_CARDS`] 張）。

#![forbid(unsafe_code)]

use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use deskkit_common::family::registry::MODE_CONFIG_KEY;
use deskkit_common::package::PackageRegistry;
use deskkit_common::{ThemeMode, WidgetToneConfig};
use deskkit_desktop::health_monitor::sample_process_health;
use deskkit_render::{
    ManagerThumbnail, ManagerThumbnailRequest, SharedGpuDevice, WallpaperBlurCache,
    manager_thumbnail_requests,
};
use deskkit_runtime::{SandboxedComponentWidget, WasmComponentHost};
use deskkit_telemetry::{TelemetryWorker, TelemetryWorkerConfig};

use crate::live_thumbs::{
    LiveFeed, MAX_LIVE_SANDBOXES, ThumbHostStats, ThumbnailHost, live_sandbox_count,
    preview_channels,
};
use crate::{CliOptions, load_package_sandbox, new_wasm_host, preview_manager_input};

/// 模擬「桌面上已有」的小工具數。
const DESKTOP_WIDGETS: usize = 3;
/// 縮圖的縮放比（與 `--render-preview` 相同的 150%）。
const BENCH_DPI_SCALE: f32 = 1.5;
/// 預設同時看得見的卡片數。
const DEFAULT_CARDS: usize = 12;
/// 每秒更新的輪數。
const ROUNDS: usize = 10;
/// 首圖的逾時（避免異常時卡住）。
const SCENARIO_TIMEOUT: Duration = Duration::from_secs(60);
/// 模擬離開前景的時間（毫秒）：頻道與沙盒都已釋放。
const AWAY_MS: u64 = 35_000;

#[allow(clippy::cast_precision_loss)]
fn private_mib() -> f64 {
    sample_process_health().private_bytes as f64 / (1024.0 * 1024.0)
}

/// 等配置器安定下來再取記憶體。
fn settle(wait: Duration) -> f64 {
    std::thread::sleep(wait);
    let _ = deskkit_desktop::health_monitor::compact_process_heap();
    private_mib()
}

/// `--bench-scenario` 的值：以逗號串接的 `live`（預設張數）或 `live<張數>`。
fn card_counts(names: Option<&str>) -> Result<Vec<usize>> {
    let Some(names) = names.filter(|n| *n != "all") else {
        return Ok(vec![DEFAULT_CARDS]);
    };
    names
        .split(',')
        .map(|name| {
            match name.trim().strip_prefix("live") {
                Some("") => Some(DEFAULT_CARDS),
                Some(count) => count.parse::<usize>().ok().filter(|n| *n > 0),
                None => None,
            }
            .ok_or_else(|| anyhow::anyhow!("不認得的量測情境「{name}」（可用 live 或 live<張數>）"))
        })
        .collect()
}

/// 執行 `--bench-thumbnails`。`--seconds` 為關閉後量殘留記憶體前的等待秒數。
///
/// # Errors
/// GPU、WASM 宿主或示意輸入無法建立、情境名稱不正確時回傳錯誤。
pub fn run(opts: &CliOptions, registry: &PackageRegistry) -> Result<()> {
    let counts = card_counts(opts.bench_scenario.as_deref())?;
    let gpu = SharedGpuDevice::new().or_else(|_| SharedGpuDevice::new_warp())?;
    let scratch = std::env::temp_dir().join("deskkit-thumb-bench");
    let configs_dir = scratch.join("configs");
    let wasm_host = new_wasm_host(opts, Some(scratch.join("data")))?;
    // 桌面上的小工具：共用宿主的元件快取裡有它們（預覽命中時不再反序列化）
    let desktop: Vec<SandboxedComponentWidget> = registry
        .all()
        .into_iter()
        .take(DESKTOP_WIDGETS)
        .filter_map(|pkg| load_package_sandbox(&wasm_host, pkg, pkg.id(), &configs_dir).ok())
        .map(|(sandbox, _)| sandbox)
        .collect();
    let wallpaper = WallpaperBlurCache::build_from_desktop(&gpu, 1920, 1080, 28.0, None).cache;
    let input = preview_manager_input(registry, &configs_dir);
    let requests = one_card_per_mode(manager_thumbnail_requests(&input, BENCH_DPI_SCALE));
    println!(
        "[BENCH-THUMBS] 套件 {} 個、可用的「套件＋模式」{} 種、桌面小工具 {} 個、桌布 {}",
        registry.len(),
        requests.len(),
        desktop.len(),
        if wallpaper.is_some() { "有" } else { "無" },
    );
    let bench = Bench {
        gpu: &gpu,
        wasm_host: &wasm_host,
        registry,
        wallpaper: wallpaper.as_ref(),
        data_dir: scratch.clone(),
        residual_wait: Duration::from_secs(opts.duration_secs.unwrap_or(1)),
        clock_ahead_ms: Cell::new(0),
    };
    for count in counts {
        let cards: Vec<ManagerThumbnailRequest> = requests.iter().take(count).cloned().collect();
        bench.run(cards, &scratch.join("live"));
    }
    drop(desktop);
    Ok(())
}

/// 每個「套件＋模式」取一張，尺寸輪流。
fn one_card_per_mode(requests: Vec<ManagerThumbnailRequest>) -> Vec<ManagerThumbnailRequest> {
    let mut seen = HashSet::new();
    let has_modes: HashSet<String> = requests
        .iter()
        .filter(|r| r.shown.mode.is_some())
        .map(|r| r.widget_id.clone())
        .collect();
    let mut groups: Vec<Vec<ManagerThumbnailRequest>> = Vec::new();
    for req in requests {
        if req.shown.mode.is_none() && has_modes.contains(&req.widget_id) {
            continue;
        }
        if seen.insert((req.widget_id.clone(), req.shown.mode.clone())) {
            groups.push(Vec::new());
        }
        if let Some(group) = groups.last_mut() {
            group.push(req);
        }
    }
    groups
        .into_iter()
        .enumerate()
        .filter_map(|(i, mut group)| {
            let index = i % group.len().max(1);
            (index < group.len()).then(|| group.swap_remove(index))
        })
        .collect()
}

/// 一張看得見的卡片。
struct Card {
    request: ManagerThumbnailRequest,
    image: Option<ManagerThumbnail>,
    failed: Option<String>,
}

/// 多次呼叫的時間統計。
#[derive(Default)]
struct Timing {
    count: usize,
    total: Duration,
    longest: Duration,
}

impl Timing {
    fn add(&mut self, took: Duration) {
        self.count += 1;
        self.total += took;
        self.longest = self.longest.max(took);
    }

    fn line(&self) -> String {
        #[allow(clippy::cast_precision_loss)]
        let mean = self.total.as_secs_f64() * 1_000.0 / self.count.max(1) as f64;
        format!(
            "{} 次、平均 {mean:.2} ms、最長 {:.2} ms",
            self.count,
            self.longest.as_secs_f64() * 1_000.0
        )
    }
}

struct Bench<'a> {
    gpu: &'a SharedGpuDevice,
    wasm_host: &'a WasmComponentHost,
    registry: &'a PackageRegistry,
    wallpaper: Option<&'a WallpaperBlurCache>,
    data_dir: PathBuf,
    residual_wait: Duration,
    /// 模擬的時間比實際快多少（毫秒）
    clock_ahead_ms: Cell<u64>,
}

impl Bench<'_> {
    fn run(&self, requests: Vec<ManagerThumbnailRequest>, out_dir: &Path) {
        let worker = TelemetryWorker::spawn(TelemetryWorkerConfig {
            rate: deskkit_common::update_rate::UpdateRate::default(),
            channels: Vec::new(),
            notify_ui_thread: false,
            ..TelemetryWorkerConfig::default()
        });
        let before = settle(Duration::from_millis(600));
        let mut host = ThumbnailHost::new(self.gpu, &self.data_dir, MAX_LIVE_SANDBOXES);
        let mut cards: Vec<Card> = requests
            .into_iter()
            .map(|request| Card {
                request,
                image: None,
                failed: None,
            })
            .collect();

        let first_pass = self.first_images(&mut host, &worker, &mut cards);
        let (changed, unchanged, max_age_ms) = self.refresh_rounds(&mut host, &worker, &mut cards);
        let peak = private_mib();
        // 停一秒後不改外觀重畫一次：與換主題比較，分出「閒置後第一次繪製」的時間
        std::thread::sleep(Duration::from_secs(1));
        let same_ms = self.restyle(&mut host, &worker, &mut cards, |_| {});
        std::thread::sleep(Duration::from_secs(1));
        // 第一次換主題含首次使用的資源；來回幾次看穩定後的時間
        let themes: Vec<String> = (0..4)
            .map(|_| {
                let raster_before = host.stats().raster_time;
                let total = self.restyle(&mut host, &worker, &mut cards, |req| {
                    req.theme = match req.theme {
                        ThemeMode::Light => ThemeMode::Dark,
                        _ => ThemeMode::Light,
                    };
                });
                let raster = host.stats().raster_time.saturating_sub(raster_before);
                format!(
                    "{:.1}（繪製 {:.1}）",
                    total.as_secs_f64() * 1_000.0,
                    raster.as_secs_f64() * 1_000.0
                )
            })
            .collect();
        let tone_ms = self.restyle(&mut host, &worker, &mut cards, |req| {
            req.tone = WidgetToneConfig {
                glass_pct: deskkit_common::glass_from_opacity(40),
                ..req.tone
            };
        });
        save_images(&cards, out_dir);

        let channels = preview_channels().len();
        let sandboxes = live_sandbox_count();
        let stats: ThumbHostStats = host.stats();
        let away = self.restyle_after_away(&mut host, &worker, &mut cards);
        drop(host);
        worker.set_channels(preview_channels());
        let after = settle(self.residual_wait);

        let failed: Vec<&Card> = cards.iter().filter(|c| c.failed.is_some()).collect();
        println!(
            "[BENCH-THUMBS] {} 張卡片（失敗 {}）：第一張 {} ms、全部 {} ms、首圖單次最長 {} ms",
            cards.len(),
            failed.len(),
            first_pass.0.as_millis(),
            first_pass.1.as_millis(),
            first_pass.2.as_millis(),
        );
        println!("[BENCH-THUMBS]   每秒更新・有重畫：{}", changed.line());
        println!("[BENCH-THUMBS]   每秒更新・沒改變：{}", unchanged.line());
        println!("[BENCH-THUMBS]   遙測資料最舊 {max_age_ms} ms");
        println!(
            "[BENCH-THUMBS]   全部卡片：閒置後原樣重畫 {:.1} ms；換主題 {} ms、換色調 {:.1} ms",
            same_ms.as_secs_f64() * 1_000.0,
            themes.join("、"),
            tone_ms.as_secs_f64() * 1_000.0
        );
        println!("[BENCH-THUMBS]   {away}");
        println!(
            "[BENCH-THUMBS]   沙盒 {sandboxes} 個（載入 {} 次、同時最多 {}）、頻道 {channels} 個；繪製 {}、未改變 {}",
            stats.sandbox_loads, stats.peak_live, stats.rendered, stats.unchanged
        );
        println!(
            "[BENCH-THUMBS]   Private Bytes 開啟前 {before:.1}、使用中 {peak:.1}（{:+.1}）、關閉後 {after:.1} MiB（{:+.1}）；剩餘沙盒 {}、頻道 {}",
            peak - before,
            after - before,
            live_sandbox_count(),
            preview_channels().len()
        );
        for card in failed {
            println!(
                "[BENCH-THUMBS]   失敗 {}：{}",
                card.request.widget_id,
                card.failed.as_deref().unwrap_or_default()
            );
        }
    }

    /// 問一次一張卡片；回傳 `(花費時間, 是否重畫)`。
    fn ask(
        &self,
        host: &mut ThumbnailHost,
        worker: &TelemetryWorker,
        card: &mut Card,
    ) -> (Duration, bool) {
        let began = Instant::now();
        let now_ms = crate::current_unix_ms() + self.clock_ahead_ms.get();
        if host.wants_feed(now_ms) {
            host.observe(LiveFeed::from_desktop(worker, &[], now_ms));
        }
        let mut req = card.request.clone();
        req.known_revision = card.image.as_ref().map(|image| image.revision);
        host.render(
            self.gpu,
            self.wasm_host,
            self.registry,
            self.wallpaper,
            &mut req,
        );
        if host.take_channels_changed() {
            worker.set_channels(preview_channels());
        }
        let drawn = match req.result {
            Some(Ok(image)) => {
                card.image = Some(image);
                true
            }
            Some(Err(reason)) => {
                card.failed = Some(reason);
                false
            }
            None => false,
        };
        (began.elapsed(), drawn)
    }

    /// 首圖：回傳（第一張, 全部, 單次最長）。
    fn first_images(
        &self,
        host: &mut ThumbnailHost,
        worker: &TelemetryWorker,
        cards: &mut [Card],
    ) -> (Duration, Duration, Duration) {
        let start = Instant::now();
        let (mut first, mut longest) = (None, Duration::ZERO);
        while start.elapsed() < SCENARIO_TIMEOUT {
            let mut waiting = false;
            for card in cards.iter_mut() {
                if card.image.is_some() || card.failed.is_some() {
                    continue;
                }
                let (took, drawn) = self.ask(host, worker, card);
                longest = longest.max(took);
                if drawn {
                    first.get_or_insert_with(|| start.elapsed());
                }
                waiting |= card.image.is_none() && card.failed.is_none();
            }
            if !waiting {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        (first.unwrap_or_default(), start.elapsed(), longest)
    }

    /// 每秒更新：回傳（有重畫, 沒改變, 使用中的遙測最舊幾毫秒）。
    fn refresh_rounds(
        &self,
        host: &mut ThumbnailHost,
        worker: &TelemetryWorker,
        cards: &mut [Card],
    ) -> (Timing, Timing, u64) {
        let (mut changed, mut unchanged) = (Timing::default(), Timing::default());
        let mut max_age = 0;
        for _ in 0..ROUNDS {
            let into_second = crate::current_unix_ms() % 1_000;
            std::thread::sleep(Duration::from_millis(1_080 - into_second));
            for card in cards.iter_mut().filter(|c| c.failed.is_none()) {
                let (took, drawn) = self.ask(host, worker, card);
                if drawn {
                    changed.add(took);
                } else {
                    unchanged.add(took);
                }
            }
            let stamp = worker.latest_snapshot().timestamp_ms;
            if stamp != 0 {
                max_age = max_age.max(crate::current_unix_ms().saturating_sub(stamp));
            }
        }
        (changed, unchanged, max_age)
    }

    /// 離開前景 [`AWAY_MS`] 後換主題：回傳立刻畫出來的張數與時間。
    fn restyle_after_away(
        &self,
        host: &mut ThumbnailHost,
        worker: &TelemetryWorker,
        cards: &mut [Card],
    ) -> String {
        self.clock_ahead_ms.set(AWAY_MS);
        host.release_idle(crate::current_unix_ms() + AWAY_MS);
        let (left, channels) = (live_sandbox_count(), preview_channels().len());
        worker.set_channels(preview_channels());
        let took = self.restyle(host, worker, cards, |req| {
            req.theme = match req.theme {
                ThemeMode::Light => ThemeMode::Dark,
                _ => ThemeMode::Light,
            };
        });
        self.clock_ahead_ms.set(0);
        let asked = cards.iter().filter(|c| c.failed.is_none()).count();
        let drawn = cards.iter().filter(|c| c.image.is_some()).count();
        format!(
            "離開前景 {} 秒後換主題（剩餘沙盒 {left}、頻道 {channels}）：立刻重畫 {drawn}／{asked} 張、{:.1} ms",
            AWAY_MS / 1_000,
            took.as_secs_f64() * 1_000.0
        )
    }

    /// 外觀改變：全部看得見的卡片各重畫一次的總時間。
    fn restyle(
        &self,
        host: &mut ThumbnailHost,
        worker: &TelemetryWorker,
        cards: &mut [Card],
        change: impl Fn(&mut ManagerThumbnailRequest),
    ) -> Duration {
        for card in cards.iter_mut() {
            change(&mut card.request);
            // 外觀改變後是另一個快取鍵：沒有已知版次
            card.image = None;
        }
        let start = Instant::now();
        for card in cards.iter_mut().filter(|c| c.failed.is_none()) {
            let _ = self.ask(host, worker, card);
        }
        start.elapsed()
    }
}

/// 存下目前的圖（檔名：套件、模式與尺寸）。
fn save_images(cards: &[Card], out_dir: &Path) {
    if std::fs::create_dir_all(out_dir).is_err() {
        return;
    }
    for card in cards {
        let Some(image) = &card.image else { continue };
        let mode = card
            .request
            .config_values
            .get(MODE_CONFIG_KEY)
            .map_or("", String::as_str);
        let (cols, rows) = card.request.size.grid_span();
        let name = format!("{}_{mode}_{cols}x{rows}.png", card.request.widget_id);
        let frame = deskkit_render::painter::OffscreenFrame {
            width_px: image.width_px,
            height_px: image.height_px,
            bgra_pixels: image.bgra_pixels.clone(),
        };
        let _ = frame.save_png(&out_dir.join(name));
    }
    println!("[BENCH-THUMBS] 圖片存到 {}", out_dir.display());
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_CARDS, card_counts};

    #[test]
    fn scenario_names_parse_in_order_and_reject_unknown() {
        assert_eq!(card_counts(None).ok(), Some(vec![DEFAULT_CARDS]));
        assert_eq!(
            card_counts(Some("live, live20")).ok(),
            Some(vec![DEFAULT_CARDS, 20])
        );
        assert!(card_counts(Some("live0")).is_err());
        assert!(card_counts(Some("live,hot")).is_err());
    }
}
