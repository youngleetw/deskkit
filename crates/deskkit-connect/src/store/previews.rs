//! 社群小工具的預覽圖：下載 `previews.zip`、依雜湊快取，並在需要時解出單張圖片。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::SystemTime;

use deskkit_common::WidgetSize;
use deskkit_common::archive::{ArchiveLimits, read_entries};
use deskkit_common::preview_png::{self, PreviewImage};
use deskkit_common::store_index::{MAX_STORE_PREVIEWS_BYTES, StoreStyle, StoreWidget};
use deskkit_common::trust::sha256_hex;

use super::cache::read_limited;
use super::{DownloadProblem, StoreCache, StoreSource, download_pinned};
use crate::updates::DownloadProgress;

/// 預覽圖快取的總量上限；超過時從最久沒用的開始刪除。
const MAX_CACHE_BYTES: u64 = 64 * 1024 * 1024;

/// 一個小工具的全部預覽圖（尚未解碼）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreviewPack {
    pictures: BTreeMap<String, Vec<u8>>,
}

impl PreviewPack {
    /// 解出一張圖片；沒有這一張、格式不對或大小不是卡片的 100%／150% 時為 `None`。
    #[must_use]
    pub fn picture(
        &self,
        style: &StoreStyle,
        size: WidgetSize,
        dark: bool,
    ) -> Option<PreviewImage> {
        let name = style.preview_name(size, dark);
        let bytes = self.pictures.get(&name)?;
        preview_png::decode(bytes, &accepted_pixels(size))
            .map_err(|err| tracing::warn!(error = %err, %name, "社群預覽圖不能使用"))
            .ok()
    }
}

/// 可以接受的像素大小：卡片 DIP 的 150% 與 100%。
fn accepted_pixels(size: WidgetSize) -> [(u32, u32); 2] {
    let (width, height) = size.dip_dimensions();
    [1.5, 1.0].map(|scale| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 卡片尺寸是小的正數
        let pixels = |dip: f32| (dip * scale).round() as u32;
        (pixels(width), pixels(height))
    })
}

/// 取得預覽圖：快取裡有內容相符的就不連網。`source` 為 `None` 時只看快取。
///
/// # Errors
/// 沒有快取而無法下載，或內容不是允許的檔案時回傳 [`DownloadProblem`]。
pub fn load_previews(
    source: Option<&dyn StoreSource>,
    cache: &StoreCache,
    widget: &StoreWidget,
    progress: &DownloadProgress,
) -> Result<PreviewPack, DownloadProblem> {
    let file = &widget.latest.previews;
    let dir = cache.dir().join("previews");
    let path = dir.join(format!("{}.zip", file.sha256));
    let read = || {
        read_limited(&path, usize::try_from(MAX_STORE_PREVIEWS_BYTES).ok()?)
            .filter(|bytes| sha256_hex(bytes) == file.sha256)
    };
    let bytes = if let Some(bytes) = read() {
        touch(&path);
        bytes
    } else {
        let source = source.ok_or(DownloadProblem::Offline)?;
        let _ = fs::remove_file(&path);
        // 先寫到別的名稱：兩個工作同時下載同一份時不會互相干擾
        let temporary = dir.join(format!("{}.part", super::unique_name()));
        download_pinned(source, file, &temporary, progress)?;
        let moved = fs::rename(&temporary, &path);
        if moved.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        trim(&dir, MAX_CACHE_BYTES);
        read().ok_or(DownloadProblem::Disk)?
    };
    unpack(&bytes, widget)
}

fn unpack(bytes: &[u8], widget: &StoreWidget) -> Result<PreviewPack, DownloadProblem> {
    let entries = read_entries(bytes, &ArchiveLimits::STORE_PREVIEWS).map_err(|err| {
        tracing::warn!(error = %err, id = %widget.id, "社群預覽圖的壓縮檔不能使用");
        DownloadProblem::Unusable
    })?;
    let allowed: BTreeSet<String> = widget
        .latest
        .styles
        .iter()
        .flat_map(StoreStyle::preview_names)
        .collect();
    if let Some((name, _)) = entries.iter().find(|(name, _)| !allowed.contains(name)) {
        tracing::warn!(%name, id = %widget.id, "社群預覽圖的壓縮檔有不該有的檔案");
        return Err(DownloadProblem::Unusable);
    }
    Ok(PreviewPack {
        pictures: entries.into_iter().collect(),
    })
}

/// 記下最近使用的時間（只影響清理順序，失敗無妨）。
fn touch(path: &Path) {
    if let Ok(file) = fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

/// 刪除最久沒用的檔案，直到總量不超過 `max_bytes`。
fn trim(dir: &Path, max_bytes: u64) {
    let Ok(listing) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<_> = listing
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(fs::Metadata::is_file)?;
            Some((meta.modified().ok()?, meta.len(), entry.path()))
        })
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
    for (_, len, path) in files {
        if total <= max_bytes {
            break;
        }
        if fs::remove_file(path).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn previews_may_only_be_the_card_at_one_and_a_half_or_one_times_its_size() {
        assert_eq!(
            accepted_pixels(WidgetSize::Medium4x2),
            [(504, 240), (336, 160)]
        );
        for size in WidgetSize::ALL {
            let (width, _) = size.dip_dimensions();
            assert!((width * 1.5).fract().abs() < f32::EPSILON, "{size:?}");
        }
    }

    #[test]
    fn trimming_removes_the_least_recently_used_files_first() {
        let dir =
            std::env::temp_dir().join(format!("deskkit-trim-{}", super::super::unique_name()));
        fs::create_dir_all(&dir).unwrap();
        let old = SystemTime::now() - Duration::from_secs(1000);
        for (index, name) in ["a", "b", "c"].iter().enumerate() {
            let path = dir.join(name);
            fs::write(&path, [0_u8; 100]).unwrap();
            let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_modified(old + Duration::from_secs(index as u64 * 10))
                .unwrap();
        }
        touch(&dir.join("a"));
        trim(&dir, 200);
        assert!(dir.join("a").exists() && dir.join("c").exists());
        assert!(!dir.join("b").exists());
        let _ = fs::remove_dir_all(dir);
    }
}
