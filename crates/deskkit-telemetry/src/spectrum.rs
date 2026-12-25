//! 頻譜卡片用的聲音分析：只讀取電腦正在播放的聲音，算出每個音高範圍有多大聲。
//!
//! - **只有需要時才讀**：[`SpectrumCapture`] 存在時才有背景執行緒，丟棄就結束。
//! - **不改任何音訊設定**：以共用模式讀取預設輸出裝置的迴路（loopback），不碰音量、格式與裝置選擇。
//! - **聲音不留下來**：只保留最近約 0.05 秒的取樣做計算，不寫檔、不送出。

#![allow(unsafe_code)]

use std::f32::consts::TAU;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};

/// 一次分析的取樣數。
const FRAME: usize = 2_048;
/// 最低與最高的頻率。
const LOW_HZ: f32 = 50.0;
const HIGH_HZ: f32 = 14_000.0;
/// 對應到 0 與最高的響度 (dB)。
const QUIET_DB: f32 = -62.0;
const LOUD_DB: f32 = -14.0;
/// 高音天生比較小聲：每高八度補這麼多 dB。
const TILT_DB: f32 = 2.5;
/// 每條的最大值。
const FULL: f32 = 99.0;
/// 多久取一次聲音：與畫面每秒 12 格相同。
pub const FRAME_TIME: Duration = Duration::from_millis(83);
/// 開不起來或裝置不見時多久再試。
const RETRY: Duration = Duration::from_secs(2);
/// 每幾次確認一次預設輸出裝置是否換了（約 2 秒）。
const CHECK_DEVICE_EVERY: u32 = 24;

/// 最近的取樣與分析。
#[derive(Debug, Clone)]
pub struct Analyzer {
    ring: Vec<f32>,
    at: usize,
    rate: f32,
}

impl Analyzer {
    /// `rate` 為每秒取樣數。
    #[must_use]
    pub fn new(rate: f32) -> Self {
        Self {
            ring: vec![0.0; FRAME],
            at: 0,
            rate: if rate.is_finite() && rate > 0.0 {
                rate
            } else {
                48_000.0
            },
        }
    }

    /// 加入單聲道取樣。
    pub fn push(&mut self, samples: impl IntoIterator<Item = f32>) {
        for sample in samples {
            self.ring[self.at] = if sample.is_finite() { sample } else { 0.0 };
            self.at = (self.at + 1) % FRAME;
        }
    }

    /// 沒有聲音：清掉留著的取樣。
    pub fn silence(&mut self) {
        self.ring.fill(0.0);
    }

    /// 由低音到高音 `count` 個範圍的響度（0–99）。
    #[must_use]
    pub fn levels(&self, count: usize) -> Vec<u8> {
        if count == 0 {
            return Vec::new();
        }
        if self.ring.iter().all(|s| s.abs() < 1e-5) {
            return vec![0; count];
        }
        #[allow(clippy::cast_precision_loss)]
        let window = |i: usize| 0.5_f32.mul_add(-(TAU * i as f32 / FRAME as f32).cos(), 0.5);
        let mut re: Vec<f32> = (0..FRAME)
            .map(|i| self.ring[(self.at + i) % FRAME] * window(i))
            .collect();
        let mut im = vec![0.0; FRAME];
        fft(&mut re, &mut im);
        #[allow(clippy::cast_precision_loss)]
        let bin_hz = self.rate / FRAME as f32;
        let top = HIGH_HZ.min(self.rate * 0.45);
        #[allow(clippy::cast_precision_loss)]
        let edge = |i: usize| LOW_HZ * (top / LOW_HZ).powf(i as f32 / count as f32);
        // 滿刻度的正弦波經過窗函數後的大小是取樣數的四分之一
        #[allow(clippy::cast_precision_loss)]
        let full_scale = FRAME as f32 / 4.0;
        (0..count)
            .map(|i| {
                let (from, to) = (edge(i), edge(i + 1));
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let bin = |hz: f32| ((hz / bin_hz).round().max(1.0) as usize).min(FRAME / 2 - 1);
                let (first, last) = (bin(from), bin(to).max(bin(from) + 1));
                let peak = (first..last)
                    .map(|b| re[b].hypot(im[b]))
                    .fold(0.0_f32, f32::max);
                let db = 20.0 * (peak / full_scale).max(1e-6).log10()
                    + TILT_DB * (from.midpoint(to) / 200.0).log2().max(0.0);
                let share = ((db - QUIET_DB) / (LOUD_DB - QUIET_DB)).clamp(0.0, 1.0);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let level = (share * FULL).round() as u8;
                level
            })
            .collect()
    }
}

/// 就地快速傅立葉轉換；長度必須是 2 的次方。
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        #[allow(clippy::cast_precision_loss)]
        let (step_im, step_re) = (-TAU / len as f32).sin_cos();
        for start in (0..n).step_by(len) {
            let (mut wr, mut wi) = (1.0_f32, 0.0_f32);
            for k in start..start + len / 2 {
                let other = k + len / 2;
                let tr = re[other].mul_add(wr, -(im[other] * wi));
                let ti = re[other].mul_add(wi, im[other] * wr);
                re[other] = re[k] - tr;
                im[other] = im[k] - ti;
                re[k] += tr;
                im[k] += ti;
                (wr, wi) = (
                    wr.mul_add(step_re, -(wi * step_im)),
                    wr.mul_add(step_im, wi * step_re),
                );
            }
        }
        len <<= 1;
    }
}

type Stop = (Mutex<bool>, Condvar);

/// 讀取中的聲音；丟棄時停止。
#[derive(Debug)]
pub struct SpectrumCapture {
    stop: Arc<Stop>,
    analyzer: Arc<Mutex<Analyzer>>,
}

impl SpectrumCapture {
    /// 開始讀取電腦正在播放的聲音；執行緒開不起來時為 `None`。
    #[must_use]
    pub fn start() -> Option<Self> {
        let stop: Arc<Stop> = Arc::default();
        let analyzer = Arc::new(Mutex::new(Analyzer::new(48_000.0)));
        let (stop_bg, analyzer_bg) = (Arc::clone(&stop), Arc::clone(&analyzer));
        std::thread::Builder::new()
            .name("deskkit-spectrum".to_string())
            .spawn(move || run(&stop_bg, &analyzer_bg))
            .ok()?;
        Some(Self { stop, analyzer })
    }

    /// 目前每個範圍的響度（0–99）。
    #[must_use]
    pub fn levels(&self, count: usize) -> Vec<u8> {
        self.analyzer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .levels(count)
    }
}

impl Drop for SpectrumCapture {
    fn drop(&mut self) {
        *self.stop.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.stop.1.notify_all();
    }
}

/// 等 `time` 或等到停止；要停止時回傳 `true`。
fn stopped(stop: &Stop, time: Duration) -> bool {
    let guard = stop.0.lock().unwrap_or_else(PoisonError::into_inner);
    let (guard, _) = stop
        .1
        .wait_timeout_while(guard, time, |stop| !*stop)
        .unwrap_or_else(PoisonError::into_inner);
    *guard
}

fn run(stop: &Stop, analyzer: &Mutex<Analyzer>) {
    // SAFETY: 這個執行緒自己的 COM；成功時在結束前成對解除，期間的 COM 物件都已先釋放。
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if com.is_ok() {
        while !stopped(stop, Duration::ZERO) {
            if let Err(err) = listen(stop, analyzer) {
                tracing::debug!(code = err.code().0, "頻譜暫時讀不到聲音，稍後再試");
            }
            analyzer
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .silence();
            if stopped(stop, RETRY) {
                break;
            }
        }
        // SAFETY: 與上面的初始化成對。
        unsafe { CoUninitialize() };
    }
}

fn default_output(devices: &IMMDeviceEnumerator) -> windows_core::Result<(IMMDevice, String)> {
    // SAFETY: 唯讀查詢；識別碼字串由系統配置，複製後立即釋放。
    unsafe {
        let device = devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        let raw = device.GetId()?;
        let id = raw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(raw.0.cast()));
        Ok((device, id))
    }
}

/// 讀取預設輸出裝置，直到停止、換了裝置或發生錯誤。
fn listen(stop: &Stop, analyzer: &Mutex<Analyzer>) -> windows_core::Result<()> {
    /// 200 毫秒的緩衝（100 奈秒為單位）
    const BUFFER: i64 = 2_000_000;
    // SAFETY: COM 已在這個執行緒初始化；所有介面都只在這裡使用。格式由系統配置，用完釋放；
    // `GetBuffer` 成功後才讀取，長度依回傳的影格數與格式的每影格位元組數，並成對 `ReleaseBuffer`。
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let (device, id) = default_output(&devices)?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let format = client.GetMixFormat()?;
        let started = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
            BUFFER,
            0,
            format,
            None,
        );
        let (channels, bits, rate, block) = {
            let f = std::ptr::read_unaligned(format);
            (
                usize::from(f.nChannels.max(1)),
                f.wBitsPerSample,
                f.nSamplesPerSec,
                usize::from(f.nBlockAlign),
            )
        };
        CoTaskMemFree(Some(format.cast()));
        started?;
        let capture: IAudioCaptureClient = client.GetService()?;
        #[allow(clippy::cast_precision_loss)]
        {
            *analyzer.lock().unwrap_or_else(PoisonError::into_inner) = Analyzer::new(rate as f32);
        }
        client.Start()?;
        let mut turns = 0_u32;
        let result = loop {
            if stopped(stop, FRAME_TIME) {
                break Ok(());
            }
            turns = turns.wrapping_add(1);
            if turns % CHECK_DEVICE_EVERY == 0 && default_output(&devices)?.1 != id {
                break Ok(());
            }
            let mut heard = false;
            let drained = loop {
                match capture.GetNextPacketSize() {
                    Ok(0) => break Ok(()),
                    Ok(_) => {}
                    Err(err) => break Err(err),
                }
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0_u32, 0_u32);
                if let Err(err) =
                    capture.GetBuffer(&raw mut data, &raw mut frames, &raw mut flags, None, None)
                {
                    break Err(err);
                }
                #[allow(clippy::cast_sign_loss)]
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                if !silent && !data.is_null() {
                    heard = true;
                    let bytes = std::slice::from_raw_parts(data, frames as usize * block);
                    analyzer
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(mono(bytes, block, channels, bits));
                }
                if let Err(err) = capture.ReleaseBuffer(frames) {
                    break Err(err);
                }
            };
            if let Err(err) = drained {
                break Err(err);
            }
            if !heard {
                // 沒有任何程式在播放時不會有資料
                analyzer
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .silence();
            }
        };
        let _ = client.Stop();
        result
    }
}

/// 混成單聲道：共用模式的格式是 32 位元浮點；少數裝置是 16 位元整數。其他格式當作無聲。
fn mono(bytes: &[u8], block: usize, channels: usize, bits: u16) -> Vec<f32> {
    let width = usize::from(bits / 8).max(1);
    #[allow(clippy::cast_precision_loss)]
    let share = 1.0 / channels as f32;
    bytes
        .chunks_exact(block.max(1))
        .map(|frame| {
            frame
                .chunks_exact(width)
                .take(channels)
                .map(|sample| match *sample {
                    [a, b, c, d] => f32::from_le_bytes([a, b, c, d]),
                    [a, b] => f32::from(i16::from_le_bytes([a, b])) / 32_768.0,
                    _ => 0.0,
                })
                .sum::<f32>()
                * share
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, volume: f32) -> Analyzer {
        let mut analyzer = Analyzer::new(48_000.0);
        #[allow(clippy::cast_precision_loss)]
        analyzer.push((0..FRAME).map(|i| (TAU * hz * i as f32 / 48_000.0).sin() * volume));
        analyzer
    }

    fn loudest(levels: &[u8]) -> usize {
        levels
            .iter()
            .enumerate()
            .max_by_key(|(_, v)| **v)
            .map_or(0, |(at, _)| at)
    }

    #[test]
    fn silence_is_flat_and_bad_samples_are_ignored() {
        let mut analyzer = Analyzer::new(48_000.0);
        assert_eq!(analyzer.levels(12), vec![0; 12]);
        analyzer.push([f32::NAN, f32::INFINITY, 0.0]);
        assert_eq!(analyzer.levels(12), vec![0; 12]);
        assert_eq!(analyzer.levels(0).len(), 0);
    }

    #[test]
    fn higher_notes_light_bars_further_right() {
        let at: Vec<usize> = [80.0, 440.0, 2_000.0, 8_000.0]
            .into_iter()
            .map(|hz| loudest(&tone(hz, 0.5).levels(24)))
            .collect();
        assert!(at.windows(2).all(|w| w[0] < w[1]), "{at:?}");
        // 單一音高只推高附近幾條
        let levels = tone(1_000.0, 0.2).levels(24);
        let peak = loudest(&levels);
        for (i, level) in levels.iter().enumerate() {
            if i.abs_diff(peak) > 4 {
                assert!(*level < levels[peak] / 2, "{levels:?}");
            }
        }
    }

    #[test]
    fn louder_sound_is_taller_and_never_overflows() {
        let heights = [0.003, 0.03, 0.3, 1.0, 4.0].map(|volume| {
            let levels = tone(440.0, volume).levels(18);
            levels[loudest(&levels)]
        });
        assert!(heights.windows(2).all(|w| w[0] <= w[1]), "{heights:?}");
        assert!(heights[0] < heights[2] && heights[4] <= 99);
    }

    #[test]
    fn every_output_format_becomes_one_channel() {
        let float: Vec<u8> = [0.5_f32, -0.1]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let mixed = mono(&float, 8, 2, 32);
        assert!((mixed[0] - 0.2).abs() < 1e-6);
        let int: Vec<u8> = [16_384_i16, 16_384]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        assert!((mono(&int, 4, 2, 16)[0] - 0.5).abs() < 1e-3);
        assert_eq!(mono(&[1, 2, 3], 3, 1, 24), vec![0.0]);
    }

    /// 一次分析的時間（每秒 12 次）；`cargo test -- --ignored --nocapture` 印出。
    #[test]
    #[ignore = "量測用"]
    fn analysis_cost() {
        let analyzer = tone(440.0, 0.3);
        let from = std::time::Instant::now();
        for _ in 0..1_000 {
            std::hint::black_box(analyzer.levels(42));
        }
        println!("每次 {:?}", from.elapsed() / 1_000);
    }
}
