//! 小工具庫縮圖的磁碟快取（`FP-15`）：`%LOCALAPPDATA%\DeskKit\cache\thumbnails`。
//!
//! - **鍵**：套件 ID、套件內容標記（版本、`manifest.toml` 雜湊、`.cwasm` 大小與修改時間）與「外觀變體」
//!   （尺寸、主題、高對比系統色、色調、字型與已匯入字型、設定值、像素密度、示意時間的日期）。
//!   檔名只含三段雜湊（不含任何設定內容）；檔頭存完整鍵的 SHA-256，讀取時比對，雜湊碰撞不會拿錯圖。
//! - **完整性**：像素以 zlib 格式壓縮，尾端的 Adler-32 是**解壓後像素**的校驗和，解壓時比對；
//!   磁碟上位元翻轉或被改過的檔不會顯示成花掉的縮圖，視同沒有快取並刪除。
//! - **失效**：套件升級或重新安裝後內容標記改變，舊檔在下次開啟小工具庫時由 [`plan_sweep`] 刪除；
//!   已解除安裝的套件同樣刪除。
//! - **容量上限**：[`DEFAULT_CAP_BYTES`]。超過時刪除最久沒用到的檔（讀取時更新修改時間）。
//! - **執行緒**：讀檔、解壓縮、壓縮、寫檔與清理全在背景執行緒（[`ThumbDiskCache`]）；
//!   UI 執行緒只送出工作、收結果，不碰磁碟。寫入採「暫存檔 → 改名」，中途結束不會留下半個檔。

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::SystemTime;

use deskkit_common::trust::sha256_hex;

/// 快取格式版本：格式或縮圖產生方式改變時遞增（舊檔自然失效並被清掉）。
pub const CACHE_FORMAT_VERSION: u32 = 2;
/// 快取資料夾的容量上限。75 張縮圖（壓縮後平均約 60–120 KiB）約 5–9 MiB，留給兩種主題與兩種縮放比。
pub const DEFAULT_CAP_BYTES: u64 = 32 * 1024 * 1024;
/// 單一快取檔的上限（防止竄改或損毀的檔案讓解壓縮吃掉大量記憶體）。
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// 單張縮圖像素的上限（2048×2048 BGRA）。
const MAX_PIXEL_BYTES: usize = 2048 * 2048 * 4;
const MAGIC: &[u8; 4] = b"DKTH";
const EXTENSION: &str = "dkt";
/// 檔頭：魔術字 4 + 版本 4 + 寬 4 + 高 4 + 外擴邊 4 + 鍵雜湊 64 + 原始長度 4。
const HEADER_LEN: usize = 4 + 4 + 4 + 4 + 4 + 64 + 4;

/// FNV-1a 64 位元雜湊（跨執行一致）。
fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// 一張縮圖在磁碟快取中的鍵。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DiskKey {
    /// 套件 ID
    pub package_id: String,
    /// 套件內容標記（升級、重新安裝時改變）
    pub content_tag: String,
    /// 其餘會改變縮圖外觀的因素（尺寸、主題、設定值、像素密度……）攤平成的字串
    pub variant: String,
}

impl DiskKey {
    /// 檔名：`<套件>-<內容>-<變體>.dkt`（三段 16 位十六進位雜湊；清理時據前兩段判斷是否過期）。
    #[must_use]
    pub fn file_name(&self) -> String {
        format!(
            "{:016x}-{:016x}-{:016x}.{EXTENSION}",
            fnv1a(&self.package_id),
            fnv1a(&self.content_tag),
            fnv1a(&self.variant)
        )
    }

    /// 完整鍵的 SHA-256（寫在檔頭，讀取時比對）。
    #[must_use]
    pub fn digest(&self) -> String {
        sha256_hex(
            format!(
                "{CACHE_FORMAT_VERSION}\u{1f}{}\u{1f}{}\u{1f}{}",
                self.package_id, self.content_tag, self.variant
            )
            .as_bytes(),
        )
    }
}

/// 從快取讀回的縮圖。
#[derive(Debug, Clone, PartialEq)]
pub struct CachedThumb {
    /// 像素寬
    pub width_px: u32,
    /// 像素高
    pub height_px: u32,
    /// 預乘 BGRA 像素
    pub bgra_pixels: Vec<u8>,
    /// 陰影外擴邊（卡片 DIP）
    pub outset_dip: f32,
}

/// 把縮圖編碼成快取檔內容（像素以 zlib／Deflate 壓縮，尾端附像素的 Adler-32；透明外擴邊與平坦底色壓縮率很高）。
#[must_use]
pub fn encode(digest: &str, thumb: &CachedThumb) -> Vec<u8> {
    let packed = miniz_oxide::deflate::compress_to_vec_zlib(&thumb.bgra_pixels, 1);
    let mut out = Vec::with_capacity(HEADER_LEN + packed.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&CACHE_FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(&thumb.width_px.to_le_bytes());
    out.extend_from_slice(&thumb.height_px.to_le_bytes());
    out.extend_from_slice(&thumb.outset_dip.to_bits().to_le_bytes());
    let mut digest_bytes = [b'0'; 64];
    for (slot, b) in digest_bytes.iter_mut().zip(digest.bytes()) {
        *slot = b;
    }
    out.extend_from_slice(&digest_bytes);
    out.extend_from_slice(
        &u32::try_from(thumb.bgra_pixels.len())
            .unwrap_or(0)
            .to_le_bytes(),
    );
    out.extend_from_slice(&packed);
    out
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let chunk: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(chunk))
}

/// 解碼快取檔；格式、版本、鍵雜湊、尺寸或像素校驗和任一不符時回傳 `None`（視同沒有快取）。
#[must_use]
pub fn decode(bytes: &[u8], digest: &str) -> Option<CachedThumb> {
    if bytes.get(..4)? != MAGIC || read_u32(bytes, 4)? != CACHE_FORMAT_VERSION {
        return None;
    }
    let width_px = read_u32(bytes, 8)?;
    let height_px = read_u32(bytes, 12)?;
    let outset_dip = f32::from_bits(read_u32(bytes, 16)?);
    if bytes.get(20..84)? != digest.as_bytes() {
        return None;
    }
    let raw_len = usize::try_from(read_u32(bytes, 84)?).ok()?;
    let expected = usize::try_from(u64::from(width_px) * u64::from(height_px) * 4).ok()?;
    if width_px == 0 || height_px == 0 || raw_len != expected || raw_len > MAX_PIXEL_BYTES {
        return None;
    }
    if !outset_dip.is_finite() || outset_dip < 0.0 {
        return None;
    }
    let bgra_pixels =
        miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(bytes.get(HEADER_LEN..)?, raw_len)
            .ok()?;
    (bgra_pixels.len() == raw_len).then_some(CachedThumb {
        width_px,
        height_px,
        bgra_pixels,
        outset_dip,
    })
}

/// 快取資料夾中的一個檔案。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheFile {
    /// 檔名
    pub name: String,
    /// 位元組數
    pub bytes: u64,
    /// 最後使用時間（讀取時更新）
    pub used: SystemTime,
}

/// 檔名的前兩段雜湊（套件、內容）；不是快取檔時回傳 `None`。
fn parse_name(name: &str) -> Option<(u64, u64)> {
    let stem = name.strip_suffix(&format!(".{EXTENSION}"))?;
    let mut parts = stem.split('-');
    let package = u64::from_str_radix(parts.next()?, 16).ok()?;
    let content = u64::from_str_radix(parts.next()?, 16).ok()?;
    let variant = parts.next()?;
    (parts.next().is_none() && variant.len() == 16 && u64::from_str_radix(variant, 16).is_ok())
        .then_some((package, content))
}

/// 決定要刪除哪些檔：不是快取檔的（含中斷寫入留下的暫存檔）、已解除安裝的套件、內容已改變
/// （升級或重新安裝）的套件；剩下的總量超過 `cap` 時，從最久沒用到的開始刪到不超過為止。
///
/// `installed` 為目前已安裝的 `(套件 ID, 內容標記)`。
#[must_use]
pub fn plan_sweep(files: &[CacheFile], installed: &[(String, String)], cap: u64) -> Vec<String> {
    let current: HashMap<u64, HashSet<u64>> =
        installed
            .iter()
            .fold(HashMap::new(), |mut map, (id, content)| {
                map.entry(fnv1a(id)).or_default().insert(fnv1a(content));
                map
            });
    let mut doomed = Vec::new();
    let mut kept: Vec<&CacheFile> = Vec::new();
    for file in files {
        let fresh = parse_name(&file.name).is_some_and(|(package, content)| {
            current.get(&package).is_some_and(|c| c.contains(&content))
        });
        if fresh {
            kept.push(file);
        } else {
            doomed.push(file.name.clone());
        }
    }
    let mut total: u64 = kept.iter().map(|f| f.bytes).sum();
    // 最久沒用到的在前；同時間依檔名排序（結果穩定）
    kept.sort_by(|a, b| a.used.cmp(&b.used).then_with(|| a.name.cmp(&b.name)));
    for file in kept {
        if total <= cap {
            break;
        }
        total = total.saturating_sub(file.bytes);
        doomed.push(file.name.clone());
    }
    doomed
}

/// 背景執行緒的工作。
enum Job {
    Load {
        name: String,
        digest: String,
    },
    Store {
        name: String,
        digest: String,
        thumb: CachedThumb,
    },
    Sweep {
        installed: Vec<(String, String)>,
    },
}

/// 讀取結果：`Some` 為命中，`None` 為沒有（或已損毀）的快取。
pub type LoadResult = (String, Option<CachedThumb>);

/// 磁碟快取的背景工作者。由 UI 執行緒擁有；釋放時關閉工作佇列，背景執行緒寫完手上的檔案後自行結束。
pub struct ThumbDiskCache {
    jobs: Sender<Job>,
    results: Receiver<LoadResult>,
}

impl ThumbDiskCache {
    /// 在 `dir` 啟動快取（資料夾不存在時建立）。無法建立背景執行緒時回傳 `None`（不使用磁碟快取）。
    #[must_use]
    pub fn start(dir: PathBuf, cap_bytes: u64) -> Option<Self> {
        let (jobs, job_rx) = mpsc::channel::<Job>();
        let (result_tx, results) = mpsc::channel::<LoadResult>();
        std::thread::Builder::new()
            .name("deskkit-thumb-cache".to_string())
            .spawn(move || worker(&dir, cap_bytes, &job_rx, &result_tx))
            .map_err(|err| tracing::warn!(error = %err, "無法啟動縮圖磁碟快取"))
            .ok()?;
        Some(Self { jobs, results })
    }

    /// 要求讀取一張縮圖；結果稍後由 [`Self::poll`] 取得。背景工作者已結束（送不出去）時回傳 `false`。
    #[must_use]
    pub fn request_load(&self, key: &DiskKey) -> bool {
        self.jobs
            .send(Job::Load {
                name: key.file_name(),
                digest: key.digest(),
            })
            .is_ok()
    }

    /// 寫入一張縮圖（壓縮與寫檔在背景執行緒）。
    pub fn store(&self, key: &DiskKey, thumb: CachedThumb) {
        let _ = self.jobs.send(Job::Store {
            name: key.file_name(),
            digest: key.digest(),
            thumb,
        });
    }

    /// 清掉已解除安裝與內容已改變的套件的縮圖，並把總量壓到上限以下。
    pub fn sweep(&self, installed: Vec<(String, String)>) {
        let _ = self.jobs.send(Job::Sweep { installed });
    }

    /// 取出所有已完成的讀取結果（不等待），以及背景工作者是否還在（結果通道已關時為 `false`：
    /// 還在等的讀取永遠不會回來，呼叫端應視為沒有快取）。
    pub fn poll(&self) -> (Vec<LoadResult>, bool) {
        let mut out = Vec::new();
        loop {
            match self.results.try_recv() {
                Ok(result) => out.push(result),
                Err(TryRecvError::Empty) => return (out, true),
                Err(TryRecvError::Disconnected) => return (out, false),
            }
        }
    }
}

fn worker(dir: &Path, cap: u64, jobs: &Receiver<Job>, results: &Sender<LoadResult>) {
    if let Err(err) = fs::create_dir_all(dir) {
        tracing::debug!(error = %err, "無法建立縮圖快取資料夾");
    }
    let mut written: u64 = 0;
    while let Ok(job) = jobs.recv() {
        match job {
            Job::Load { name, digest } => {
                let thumb = load_file(&dir.join(&name), &digest);
                // 收結果的一方已經不在：這筆讀取作廢，但佇列中還沒寫完的縮圖照樣寫入
                let _ = results.send((name, thumb));
            }
            Job::Store {
                name,
                digest,
                thumb,
            } => {
                let bytes = encode(&digest, &thumb);
                drop(thumb);
                written += u64::try_from(bytes.len()).unwrap_or(0);
                if let Err(err) = store_file(dir, &name, &bytes) {
                    tracing::debug!(error = %err, "無法寫入縮圖快取");
                }
                // 這次開啟寫了超過上限的一半：先整理一次（不必等下次開啟）
                if written > cap / 2 {
                    written = 0;
                    sweep_dir(dir, None, cap);
                }
            }
            Job::Sweep { installed } => sweep_dir(dir, Some(&installed), cap),
        }
    }
}

fn load_file(path: &Path, digest: &str) -> Option<CachedThumb> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let thumb = decode(&bytes, digest);
    if thumb.is_some() {
        // 更新「最後使用時間」：容量超過上限時最近用過的留下
        if let Ok(file) = fs::File::options().write(true).open(path) {
            let _ = file.set_modified(SystemTime::now());
        }
    } else {
        let _ = fs::remove_file(path);
    }
    thumb
}

fn store_file(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let target = dir.join(name);
    let tmp = dir.join(format!("{name}.tmp"));
    {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
    }
    fs::rename(&tmp, &target).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// 列出資料夾中的檔案並依 [`plan_sweep`] 刪除。`installed` 為 `None` 時只檢查容量（保留所有套件的縮圖）。
fn sweep_dir(dir: &Path, installed: Option<&[(String, String)]>, cap: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let files: Vec<CacheFile> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file().then(|| CacheFile {
                name: entry.file_name().to_string_lossy().into_owned(),
                bytes: meta.len(),
                used: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            })
        })
        .collect();
    let doomed = if let Some(list) = installed {
        plan_sweep(&files, list, cap)
    } else {
        // 只檢查容量：不認得的檔（含中斷寫入的暫存檔）一律刪除，其餘依最後使用時間
        let (valid, unknown): (Vec<CacheFile>, Vec<CacheFile>) = files
            .into_iter()
            .partition(|f| parse_name(&f.name).is_some());
        let mut doomed: Vec<String> = unknown.into_iter().map(|f| f.name).collect();
        doomed.extend(plan_capacity(&valid, cap));
        doomed
    };
    for name in doomed {
        let _ = fs::remove_file(dir.join(name));
    }
}

/// 只依容量決定要刪的檔（最久沒用到的先刪）。
fn plan_capacity(files: &[CacheFile], cap: u64) -> Vec<String> {
    let mut sorted: Vec<&CacheFile> = files.iter().collect();
    sorted.sort_by(|a, b| a.used.cmp(&b.used).then_with(|| a.name.cmp(&b.name)));
    let mut total: u64 = files.iter().map(|f| f.bytes).sum();
    let mut doomed = Vec::new();
    for file in sorted {
        if total <= cap {
            break;
        }
        total = total.saturating_sub(file.bytes);
        doomed.push(file.name.clone());
    }
    doomed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn key(id: &str, content: &str, variant: &str) -> DiskKey {
        DiskKey {
            package_id: id.to_string(),
            content_tag: content.to_string(),
            variant: variant.to_string(),
        }
    }

    fn thumb(w: u32, h: u32) -> CachedThumb {
        let pixels = (0..w * h * 4)
            .map(|i| u8::try_from(i % 7).unwrap_or(0))
            .collect();
        CachedThumb {
            width_px: w,
            height_px: h,
            bgra_pixels: pixels,
            outset_dip: 16.0,
        }
    }

    #[test]
    fn key_parts_each_change_the_file_name_and_digest() {
        let base = key("com.deskkit.clock", "1.0.0|abc|10|5", "Small2x2|Dark|...");
        let others = [
            key("com.deskkit.cpu", "1.0.0|abc|10|5", "Small2x2|Dark|..."),
            key("com.deskkit.clock", "1.0.1|abc|10|5", "Small2x2|Dark|..."),
            key("com.deskkit.clock", "1.0.0|abc|10|5", "Small2x2|Light|..."),
        ];
        for other in &others {
            assert_ne!(base.file_name(), other.file_name());
            assert_ne!(base.digest(), other.digest());
        }
        assert_eq!(base.file_name(), base.clone().file_name());
        assert!(parse_name(&base.file_name()).is_some());
        // 檔名只有雜湊：設定內容不會出現在檔名中
        assert!(!base.file_name().contains("clock"));
    }

    #[test]
    fn encode_round_trips_and_rejects_wrong_key_or_corruption() {
        let k = key("a", "1", "v");
        let t = thumb(13, 7);
        let bytes = encode(&k.digest(), &t);
        assert_eq!(decode(&bytes, &k.digest()), Some(t.clone()));
        // 鍵不同（雜湊碰撞的檔名）：不拿錯圖
        assert_eq!(decode(&bytes, &key("a", "1", "w").digest()), None);
        // 截斷、改壞檔頭
        assert_eq!(decode(&bytes[..bytes.len() / 2], &k.digest()), None);
        let mut bad = bytes.clone();
        bad[0] = b'X';
        assert_eq!(decode(&bad, &k.digest()), None);
        let mut wrong_size = bytes.clone();
        wrong_size[8] = 14;
        assert_eq!(decode(&wrong_size, &k.digest()), None);
        // 像素校驗和（zlib 尾端的 Adler-32）不符：壓縮資料本身仍可解開，但像素不是寫入時的那份
        let mut bad_sum = bytes;
        let last = bad_sum.len() - 1;
        bad_sum[last] ^= 0x5a;
        assert_eq!(decode(&bad_sum, &k.digest()), None);
    }

    fn file(name: &str, bytes: u64, age_secs: u64) -> CacheFile {
        CacheFile {
            name: name.to_string(),
            bytes,
            used: SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 - age_secs),
        }
    }

    #[test]
    fn sweep_drops_stale_packages_then_least_recently_used_over_the_cap() {
        let installed = vec![
            ("clock".to_string(), "v2".to_string()),
            ("cpu".to_string(), "v1".to_string()),
        ];
        let clock_old = key("clock", "v1", "s").file_name();
        let clock_a = key("clock", "v2", "a").file_name();
        let clock_b = key("clock", "v2", "b").file_name();
        let cpu = key("cpu", "v1", "a").file_name();
        let removed_pkg = key("gone", "v1", "a").file_name();
        let files = vec![
            file(&clock_old, 10, 1),
            file(&clock_a, 40, 50),
            file(&clock_b, 40, 10),
            file(&cpu, 40, 30),
            file(&removed_pkg, 10, 1),
            file("x.dkt.tmp", 5, 1),
        ];
        // 容量足夠：只刪過期與不認得的
        let mut doomed = plan_sweep(&files, &installed, 1_000);
        doomed.sort();
        let mut expected = vec![clock_old.clone(), removed_pkg.clone(), "x.dkt.tmp".into()];
        expected.sort();
        assert_eq!(doomed, expected);
        // 上限 80：120 → 刪最久沒用的 clock_a（50 秒前）即可
        let doomed = plan_sweep(&files, &installed, 80);
        assert!(doomed.contains(&clock_a));
        assert!(!doomed.contains(&clock_b) && !doomed.contains(&cpu));
        // 上限 40：再刪 cpu（30 秒前），留下最近用過的 clock_b
        let doomed = plan_sweep(&files, &installed, 40);
        assert!(doomed.contains(&clock_a) && doomed.contains(&cpu));
        assert!(!doomed.contains(&clock_b));
        // 容量檢查（不知道安裝清單時）只看大小
        let only_cap = plan_capacity(&files[1..4], 80);
        assert_eq!(only_cap, vec![clock_a]);
    }

    #[test]
    fn worker_stores_loads_and_invalidates_on_package_update() {
        let dir = std::env::temp_dir().join(format!(
            "deskkit-thumb-cache-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let cache = ThumbDiskCache::start(dir.clone(), DEFAULT_CAP_BYTES).expect("worker");
        let k1 = key("clock", "v1", "a");
        let wait = |cache: &ThumbDiskCache| {
            for _ in 0..500 {
                let (got, alive) = cache.poll();
                assert!(alive);
                if !got.is_empty() {
                    return got;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Vec::new()
        };
        assert!(cache.request_load(&k1));
        assert_eq!(wait(&cache), vec![(k1.file_name(), None)]);
        cache.store(&k1, thumb(4, 4));
        assert!(cache.request_load(&k1));
        assert_eq!(wait(&cache), vec![(k1.file_name(), Some(thumb(4, 4)))]);
        // 套件升級：舊內容的縮圖被清掉
        cache.sweep(vec![("clock".to_string(), "v2".to_string())]);
        assert!(cache.request_load(&k1));
        assert_eq!(wait(&cache), vec![(k1.file_name(), None)]);
        drop(cache);
        let _ = fs::remove_dir_all(&dir);
    }

    fn scratch_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "deskkit-thumb-cache-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ))
    }

    #[test]
    fn worker_keeps_storing_after_the_result_receiver_is_gone() {
        let dir = scratch_dir("orphan");
        let (jobs, job_rx) = mpsc::channel::<Job>();
        let (result_tx, results) = mpsc::channel::<LoadResult>();
        drop(results);
        let k = key("clock", "v1", "a");
        for job in [
            Job::Load {
                name: k.file_name(),
                digest: k.digest(),
            },
            Job::Store {
                name: k.file_name(),
                digest: k.digest(),
                thumb: thumb(4, 4),
            },
        ] {
            assert!(jobs.send(job).is_ok());
        }
        drop(jobs);
        // 佇列關閉後工作者寫完手上的檔才結束
        worker(&dir, DEFAULT_CAP_BYTES, &job_rx, &result_tx);
        assert_eq!(
            load_file(&dir.join(k.file_name()), &k.digest()),
            Some(thumb(4, 4))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dead_worker_is_reported_instead_of_leaving_loads_pending() {
        let (jobs, job_rx) = mpsc::channel::<Job>();
        let (result_tx, results) = mpsc::channel::<LoadResult>();
        let cache = ThumbDiskCache { jobs, results };
        assert_eq!(cache.poll(), (Vec::new(), true));
        drop(result_tx);
        assert_eq!(cache.poll(), (Vec::new(), false));
        drop(job_rx);
        assert!(!cache.request_load(&key("clock", "v1", "a")));
    }
}
