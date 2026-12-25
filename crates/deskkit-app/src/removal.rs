//! 可復原的小工具移除。
//!
//! 使用者在管理中心移除第三方小工具時，套件資料夾先改名暫存（`.<id>.removed`），
//! 管理中心顯示「復原」數秒；逾時、程式結束或下次啟動時才真正刪除，並一併清掉
//! 該小工具的設定檔、隔離資料夾、行事曆權杖與本機信任紀錄。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use deskkit_common::package::{
    finalize_staged_removal, pending_staged_removals, restore_staged_removal,
};
use deskkit_common::trust::remove_local_trust;
use deskkit_desktop::{PersistedLayout, RemovedInstances};
use deskkit_render::UNDO_REMOVAL_WINDOW;
use deskkit_runtime::sanitize_widget_dir_name;

use crate::smart_stack::StackSnapshot;

/// 宿主真正刪除前多等的時間：管理中心的「復原」按鈕消失後才刪，避免邊界時序。
const FINALIZE_MARGIN: Duration = Duration::from_secs(2);

/// 從桌面移除的額外實例，設定與資料保留多久。
const DAY_MS: u64 = 24 * 60 * 60 * 1_000;
const REMOVED_DATA_RETENTION_DAYS: usize = 7;
/// 「看過的最晚時間」每前進這麼多才更新一次，不讓每次存檔的內容都不同。
const LATEST_TIME_STEP_MS: u64 = 60 * 60 * 1_000;

/// 一筆等待真正刪除（或復原）的移除。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRemoval {
    /// 小工具 ID
    pub widget_id: String,
    /// 使用者安裝的套件資料夾是否已改名暫存（內建套件只記入隱藏清單，沒有檔案要刪）
    pub staged_package: bool,
    /// 移除前是否已在「已移除的內建套件」清單（復原時保持原狀）
    pub was_hidden_bundled: bool,
    /// 移除前是否顯示在桌面（復原時恢復）
    pub was_enabled: bool,
    /// 移除前在桌面上的其他實例鍵（`套件 ID#n`，`FP-30`；復原時一併放回）
    pub extra_instances: Vec<String>,
    /// 移除前每個桌面上的實例所在的堆疊、位置與排列順序（復原時一併放回）
    pub stacks: Vec<StackSnapshot>,
    /// 逾時後真正刪除
    pub deadline: Instant,
}

impl PendingRemoval {
    /// 從現在起算的新移除紀錄。
    pub fn new(
        widget_id: &str,
        staged_package: bool,
        was_hidden_bundled: bool,
        was_enabled: bool,
    ) -> Self {
        Self {
            widget_id: widget_id.to_string(),
            staged_package,
            was_hidden_bundled,
            was_enabled,
            extra_instances: Vec::new(),
            stacks: Vec::new(),
            deadline: Instant::now() + UNDO_REMOVAL_WINDOW + FINALIZE_MARGIN,
        }
    }
}

/// 等待刪除的移除清單（同一個 ID 只保留最新一筆）。
#[derive(Debug, Default)]
pub struct RemovalQueue {
    items: Vec<PendingRemoval>,
}

impl RemovalQueue {
    /// 加入一筆移除；同 ID 的舊紀錄被取代。
    pub fn push(&mut self, item: PendingRemoval) {
        self.items.retain(|p| p.widget_id != item.widget_id);
        self.items.push(item);
    }

    /// 取出指定 ID（使用者按「復原」）。
    pub fn take(&mut self, widget_id: &str) -> Option<PendingRemoval> {
        let idx = self.items.iter().position(|p| p.widget_id == widget_id)?;
        Some(self.items.remove(idx))
    }

    /// 官方小工具在復原時限內又重新安裝：不再提供復原。暫存中的第三方套件不動（逾時仍要刪除）。
    /// 回傳是否真的還在時限內。
    pub fn forget_unstaged(&mut self, widget_id: &str) -> bool {
        let before = self.items.len();
        self.items
            .retain(|p| p.widget_id != widget_id || p.staged_package);
        before != self.items.len()
    }

    /// 取出所有已逾時的移除。
    pub fn take_due(&mut self, now: Instant) -> Vec<PendingRemoval> {
        let (due, keep): (Vec<_>, Vec<_>) = self.items.drain(..).partition(|p| p.deadline <= now);
        self.items = keep;
        due
    }

    /// 最早的移除到期時間（沒有等待中的移除時 `None`）。
    pub fn next_due(&self) -> Option<Instant> {
        self.items.iter().map(|p| p.deadline).min()
    }

    /// 程式結束前要完成刪除的第三方套件。官方小工具的留在清單裡：登出被取消時還能復原，真的結束時
    /// 由 [`crate::own_data`] 的紀錄在下次啟動接著刪。
    pub fn take_for_exit(&mut self) -> Vec<PendingRemoval> {
        let (staged, keep) = self.items.drain(..).partition(|p| p.staged_package);
        self.items = keep;
        staged
    }
}

/// 移除與清理用到的路徑。
#[derive(Debug, Clone)]
pub struct RemovalPaths {
    /// 使用者安裝的套件根目錄
    pub user_packages_dir: PathBuf,
    /// 各小工具設定檔目錄（`configs`）
    pub configs_dir: PathBuf,
    /// 各小工具隔離資料根目錄（`widget-data`）
    pub data_root: PathBuf,
    /// 本機信任紀錄檔
    pub trust_path: PathBuf,
}

/// 小工具在本機留下、移除時要一起刪除的檔案與資料夾。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetUserData {
    /// 設定檔 `configs\<id>.toml` 與其暫存檔、備份（損毀另存的 `.corrupt-*` 由 [`purge_widget_user_data`] 一併清除）
    pub config_files: Vec<PathBuf>,
    /// 隔離資料夾 `widget-data\<id>`
    pub data_dir: PathBuf,
}

/// 列出小工具的本機資料路徑；ID 含路徑字元等不安全內容時回傳 `None`（不刪任何東西）。
pub fn widget_user_data(widget_id: &str, paths: &RemovalPaths) -> Option<WidgetUserData> {
    let safe = sanitize_widget_dir_name(widget_id).ok()?;
    if safe != widget_id {
        return None;
    }
    Some(WidgetUserData {
        config_files: vec![
            paths.configs_dir.join(format!("{safe}.toml")),
            paths.configs_dir.join(format!("{safe}.toml.tmp")),
            paths.configs_dir.join(format!("{safe}.toml.bak")),
            paths.configs_dir.join(format!("{safe}.toml.bak.tmp")),
        ],
        data_dir: paths.data_root.join(&safe),
    })
}

fn remove_file_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

fn remove_dir_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// 刪除單一實例的設定檔（含暫存、備份與損毀另存檔）與隔離資料夾。呼叫端須先確認沒有人使用它。
pub fn purge_instance_data(instance_key: &str, paths: &RemovalPaths) {
    // 設定檔將被刪除：延後寫入佇列不能再以「上次寫過相同內容」略過之後的寫入（`FP-14`）
    crate::persist::forget_all();
    let Some(data) = widget_user_data(instance_key, paths) else {
        tracing::warn!(id = %instance_key, "實例鍵不安全，略過清除本機資料");
        return;
    };
    for file in &data.config_files {
        if let Err(err) = remove_file_if_present(file) {
            tracing::warn!(path = %file.display(), error = %err, "刪除小工具設定檔失敗");
        }
    }
    // 讀取時另存的損毀設定檔（`<id>.toml.corrupt-<秒>`）
    let corrupt_prefix = format!("{instance_key}.toml.corrupt-");
    if let Ok(entries) = fs::read_dir(&paths.configs_dir) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with(&corrupt_prefix)
            {
                let _ = remove_file_if_present(&entry.path());
            }
        }
    }
    if let Err(err) = remove_dir_if_present(&data.data_dir) {
        tracing::warn!(path = %data.data_dir.display(), error = %err, "刪除小工具資料夾失敗");
    }
}

/// 啟動時清除已從桌面移除滿 7 天的額外實例（`FP-30`）留下的設定檔與資料夾；`in_use` 為仍有人使用的
/// 實例鍵。還沒滿的（記在 `persisted.removed_instances`）連同外觀與位置一起保留。回傳清除的實例鍵。
///
/// 期限從移除後第一次啟動算起，所以不會少於 7 天：移除當下可能還有情境在使用它，那時記下的時間不能
/// 作準。沒有紀錄的（舊版移除的、紀錄遺失的）也從這次啟動算起，不會立刻清除。
///
/// 除了時鐘經過 7 天，今天之前還要有超過 7 個不同的日子用過 DeskKit：時鐘調快只多算一天，扣掉它仍滿 7 天。
pub fn sweep_removed_instances(
    in_use: &[String],
    persisted: &mut PersistedLayout,
    paths: &RemovalPaths,
    now_ms: u64,
) -> Vec<String> {
    let mut unused = extra_instance_keys_on_disk(paths);
    unused.extend(extra_instance_keys_in_layout(persisted));
    unused.retain(|key| !in_use.contains(key));
    let removed = &mut persisted.removed_instances;
    removed.latest_ms = removed.latest_ms.max(now_ms);
    let start = removed.latest_ms;
    removed.since_ms.retain(|key, _| unused.contains(key));
    let mut expired = Vec::new();
    for key in unused {
        let since = *removed.since_ms.entry(key.clone()).or_insert(start);
        let today = now_ms / DAY_MS;
        let used = removed
            .days
            .get(&key)
            .map_or(0, |days| days.iter().filter(|day| **day != today).count());
        // 系統時間比紀錄還早（被往回調）時算 0
        if used > REMOVED_DATA_RETENTION_DAYS
            && now_ms.saturating_sub(since) >= REMOVED_DATA_RETENTION_DAYS as u64 * DAY_MS
        {
            removed.since_ms.remove(&key);
            purge_instance_data(&key, paths);
            expired.push(key);
        }
    }
    count_today(removed, now_ms);
    expired
}

/// 為每個等待清除的實例記下今天；只算開始計算那一天之後的日子。
fn count_today(removed: &mut RemovedInstances, now_ms: u64) {
    let today = now_ms / DAY_MS;
    let RemovedInstances { since_ms, days, .. } = removed;
    days.retain(|key, _| since_ms.contains_key(key));
    for (key, since) in since_ms {
        if today <= *since / DAY_MS {
            continue;
        }
        let seen = days.entry(key.clone()).or_default();
        // 滿了就不再記：最多多留一天的份，供「今天之前」判斷
        if !seen.contains(&today) && seen.len() <= REMOVED_DATA_RETENTION_DAYS + 1 {
            seen.push(today);
        }
    }
}

/// 系統時間與開機時間相差超過這麼多就是被調整過。
const CLOCK_STEP_MS: u64 = 60_000;

/// 執行中過了午夜（UTC 日期，與 [`count_today`] 相同）時記下新的一天。電腦只睡眠、很少重新啟動
/// DeskKit 時，用過的日子才算得到。只在主迴圈本來就醒來時比對，沒有自己的計時器。
#[derive(Debug, Default)]
pub struct UsedDays {
    /// 上次看到的（系統時間, 開機後經過的時間，含睡眠）
    last: Option<(u64, u64)>,
}

impl UsedDays {
    /// 回傳是否記下了新的一天（要存檔）。
    ///
    /// 日期因為時鐘被調整而改變時不記：這裡只認得真的經過的午夜，調快時鐘不會讓資料更早被清除。
    pub fn tick(&mut self, persisted: &mut PersistedLayout, now_ms: u64, uptime_ms: u64) -> bool {
        let Some((then, uptime)) = self.last.replace((now_ms, uptime_ms)) else {
            return false;
        };
        let expected = then.saturating_add(uptime_ms.saturating_sub(uptime));
        if now_ms / DAY_MS <= then / DAY_MS || now_ms.abs_diff(expected) > CLOCK_STEP_MS {
            return false;
        }
        let removed = &mut persisted.removed_instances;
        let days = |removed: &RemovedInstances| removed.days.values().map(Vec::len).sum::<usize>();
        let before = days(removed);
        count_today(removed, now_ms);
        days(removed) != before
    }
}

/// 版面改變時呼叫：回到桌面的實例不再計算保留期限（之後再移除時重新算起），並記下看過的最晚時間。
pub fn note_enabled_instances(persisted: &mut PersistedLayout, now_ms: u64) {
    let enabled = &persisted.enabled_widgets;
    let removed = &mut persisted.removed_instances;
    removed.since_ms.retain(|key, _| !enabled.contains(key));
    if now_ms >= removed.latest_ms.saturating_add(LATEST_TIME_STEP_MS) {
        removed.latest_ms = now_ms;
    }
    count_today(removed, now_ms);
}

/// 版面中記有尺寸、外觀或位置的額外實例（不一定有設定檔）。
fn extra_instance_keys_in_layout(persisted: &PersistedLayout) -> Vec<String> {
    let placed = persisted
        .monitor_layouts
        .values()
        .flatten()
        .map(|p| &p.stem);
    persisted
        .widget_sizes
        .keys()
        .chain(persisted.widget_tones.keys())
        .chain(persisted.widget_fonts.keys())
        .chain(persisted.dormant_placements.keys())
        .chain(placed)
        .filter(|key| deskkit_common::InstanceKey::parse(key).is_some_and(|k| !k.is_primary()))
        .cloned()
        .collect()
}

/// 掃描磁碟，列出留有設定檔或資料夾的額外實例鍵（`#2` 起；不含各套件的第一個實例）。
pub fn extra_instance_keys_on_disk(paths: &RemovalPaths) -> std::collections::BTreeSet<String> {
    let mut keys = std::collections::BTreeSet::new();
    for dir in [&paths.configs_dir, &paths.data_root] {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.contains(deskkit_common::instance::INSTANCE_SEPARATOR) {
                continue;
            }
            // `<key>.toml`、`<key>.toml.tmp`、`<key>.toml.bak`、`<key>.toml.bak.tmp`、
            // `<key>.toml.corrupt-*` 或資料夾 `<key>`（套件 ID 本身可能含有 `.toml` 字樣，從尾端剝除）
            let key = name
                .rsplit_once(".toml.corrupt-")
                .map(|(k, _)| k)
                .or_else(|| {
                    [".toml.bak.tmp", ".toml.bak", ".toml.tmp", ".toml"]
                        .iter()
                        .find_map(|suffix| name.strip_suffix(suffix))
                })
                .unwrap_or(name.as_str());
            if let Some(key) = deskkit_common::InstanceKey::parse(key).filter(|k| !k.is_primary()) {
                keys.insert(key.to_string());
            }
        }
    }
    keys
}

/// 刪除小工具所有實例的設定檔與隔離資料夾，以及行事曆權杖與信任紀錄（任一步失敗只記錄，繼續其餘步驟）。
pub fn purge_widget_user_data(widget_id: &str, paths: &RemovalPaths) {
    crate::persist::forget_all();
    // 只接受套件 ID（第一個實例的鍵）：權杖與信任紀錄屬於套件
    let is_package = deskkit_common::InstanceKey::parse(widget_id).is_some_and(|k| k.is_primary());
    if !is_package || widget_user_data(widget_id, paths).is_none() {
        tracing::warn!(id = %widget_id, "小工具 ID 不安全，略過清除本機資料");
        return;
    }
    purge_instance_data(widget_id, paths);
    // 只處理磁碟上實際存在的實例，不逐一嘗試到實例數上限
    for key in extra_instance_keys_on_disk(paths) {
        if deskkit_common::package_of(&key) == widget_id {
            purge_instance_data(&key, paths);
        }
    }
    if let Some(app_data) = paths.configs_dir.parent() {
        deskkit_connect::calendar::forget_widget_tokens(widget_id, app_data);
    }
    match remove_local_trust(&paths.trust_path, widget_id) {
        Ok(removed) => tracing::debug!(id = %widget_id, removed, "已清除本機信任紀錄"),
        Err(err) => tracing::warn!(id = %widget_id, error = %err, "清除本機信任紀錄失敗"),
    }
}

/// 真正刪除一筆移除：刪掉暫存的套件資料夾，並清除本機資料。
///
/// 等待期間若同一個 ID 又被重新安裝（`<id>` 資料夾存在），只刪暫存資料夾，保留新安裝的設定與信任紀錄。
/// 回傳使用者安裝的套件是否已真正刪除（呼叫端據此清掉隱藏清單中的殘留 ID）。
pub fn finalize_removal(item: &PendingRemoval, paths: &RemovalPaths) -> bool {
    if !item.staged_package {
        // 官方小工具沒有套件檔案要刪；它自己的資料由 [`crate::own_data`] 刪除，外觀與選項留著
        return false;
    }
    finalize_staged_id(&item.widget_id, paths)
}

fn finalize_staged_id(widget_id: &str, paths: &RemovalPaths) -> bool {
    if let Err(err) = finalize_staged_removal(widget_id, &paths.user_packages_dir) {
        tracing::warn!(id = %widget_id, error = %err, "刪除已移除的小工具套件失敗");
        return false;
    }
    if paths.user_packages_dir.join(widget_id).is_dir() {
        tracing::info!(id = %widget_id, "小工具已重新安裝，保留其設定與信任紀錄");
        return false;
    }
    purge_widget_user_data(widget_id, paths);
    tracing::info!(id = %widget_id, "已刪除小工具套件與其本機資料");
    true
}

/// 復原暫存的套件資料夾；成功（或沒有要復原的檔案）時回傳 `true`。
pub fn restore_removal(item: &PendingRemoval, paths: &RemovalPaths) -> bool {
    if !item.staged_package {
        return true;
    }
    match restore_staged_removal(&item.widget_id, &paths.user_packages_dir) {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(id = %item.widget_id, error = %err, "復原小工具套件失敗");
            false
        }
    }
}

/// 啟動時完成上次未完成的刪除（上次在「復原」期間結束或異常終止）；回傳真正刪除的 ID。
pub fn finalize_leftover_removals(paths: &RemovalPaths) -> Vec<String> {
    pending_staged_removals(&paths.user_packages_dir)
        .into_iter()
        .filter(|widget_id| finalize_staged_id(widget_id, paths))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths_in(root: &Path) -> RemovalPaths {
        RemovalPaths {
            user_packages_dir: root.join("packages"),
            configs_dir: root.join("configs"),
            data_root: root.join("widget-data"),
            trust_path: root.join("trusted-packages.sha256"),
        }
    }

    #[test]
    fn user_data_paths_cover_config_and_isolated_folder_only_for_safe_ids() {
        let paths = paths_in(Path::new(r"C:\x\DeskKit"));
        let data = widget_user_data("com.example.notes", &paths).expect("safe id");
        assert_eq!(
            data.config_files[0],
            Path::new(r"C:\x\DeskKit\configs\com.example.notes.toml")
        );
        assert_eq!(
            data.data_dir,
            Path::new(r"C:\x\DeskKit\widget-data\com.example.notes")
        );
        for unsafe_id in ["", "..", r"a\b", "a/b", " com.example.a", "a b"] {
            assert_eq!(widget_user_data(unsafe_id, &paths), None, "{unsafe_id:?}");
        }
    }

    const DAY: u64 = 24 * 60 * 60 * 1_000;

    fn sweep_fixture(name: &str) -> (PathBuf, RemovalPaths) {
        let root =
            std::env::temp_dir().join(format!("deskkit-sweep-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = paths_in(&root);
        fs::create_dir_all(&paths.configs_dir).expect("configs");
        for name in [
            "com.example.a.toml",
            "com.example.a#2.toml",
            "com.example.a#3.toml",
            "com.example.a#3.toml.bak",
            // 套件 ID 本身含有 `.toml` 字樣
            "com.toml.kit#2.toml.corrupt-17",
        ] {
            fs::write(paths.configs_dir.join(name), "x").expect("write");
        }
        fs::create_dir_all(paths.data_root.join("com.example.a#3")).expect("data");
        (root, paths)
    }

    #[test]
    fn removed_copies_keep_their_data_for_seven_days() {
        let (root, paths) = sweep_fixture("days");
        let in_use = vec!["com.example.a#2".to_string()];
        let mut layout = PersistedLayout::default();
        let start = 1_000 * DAY;
        // 移除後第一次啟動沒有紀錄：從現在算起，什麼都不刪
        for day in 0..=8 {
            let swept = sweep_removed_instances(&in_use, &mut layout, &paths, start + day * DAY);
            assert_eq!(swept, Vec::<String>::new(), "第 {day} 天");
            assert!(paths.configs_dir.join("com.example.a#3.toml").exists());
            assert!(paths.data_root.join("com.example.a#3").exists());
        }
        assert_eq!(layout.removed_instances.since_ms.len(), 2);
        assert_eq!(
            sweep_removed_instances(&in_use, &mut layout, &paths, start + 9 * DAY),
            vec!["com.example.a#3".to_string(), "com.toml.kit#2".to_string()]
        );
        assert!(layout.removed_instances.since_ms.is_empty());
        assert!(layout.removed_instances.days.is_empty());
        for (name, kept) in [
            ("com.toml.kit#2.toml.corrupt-17", false),
            ("com.example.a.toml", true),
            ("com.example.a#2.toml", true),
            ("com.example.a#3.toml", false),
            ("com.example.a#3.toml.bak", false),
        ] {
            assert_eq!(paths.configs_dir.join(name).exists(), kept, "{name}");
        }
        assert!(!paths.data_root.join("com.example.a#3").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_clock_set_back_never_shortens_the_seven_days() {
        let (root, paths) = sweep_fixture("clock");
        let start = 1_000 * DAY;
        let sweep_at = |layout: &mut PersistedLayout, at: u64| {
            sweep_removed_instances(&[], layout, &paths, at).len()
        };
        // 記錄之後時間往回調 30 天，再調回來：仍從原本的時間算起
        let mut layout = PersistedLayout::default();
        assert_eq!(sweep_at(&mut layout, start), 0);
        assert_eq!(sweep_at(&mut layout, start - 30 * DAY), 0);
        assert_eq!(sweep_at(&mut layout, start + DAY), 0);
        // 時間往回調之後才第一次看到：以看過的最晚時間記錄，調回來時不會被當成已過 30 天
        let mut layout = PersistedLayout::default();
        note_enabled_instances(&mut layout, start);
        assert_eq!(sweep_at(&mut layout, start - 30 * DAY), 0);
        assert_eq!(sweep_at(&mut layout, start + DAY), 0);
        assert!(paths.configs_dir.join("com.example.a#3.toml").exists());
        for day in 2..=8 {
            assert_eq!(sweep_at(&mut layout, start + day * DAY), 0, "第 {day} 天");
        }
        assert_eq!(sweep_at(&mut layout, start + 9 * DAY), 3);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_clock_that_jumps_ahead_counts_as_one_day() {
        // 任何一天時鐘調快後開機一次、再調回來：都不會提早清除
        for jump_on in 0..=7 {
            let (root, paths) = sweep_fixture(&format!("ahead{jump_on}"));
            let start = 1_000 * DAY;
            let mut layout = PersistedLayout::default();
            let sweep_at = |layout: &mut PersistedLayout, at: u64| {
                sweep_removed_instances(&[], layout, &paths, at).len()
            };
            for day in 0..=7 {
                let now = start + day * DAY;
                assert_eq!(sweep_at(&mut layout, now), 0, "第 {day} 天");
                if day == jump_on {
                    for ahead in [8, 8, 8] {
                        let wrong = now + ahead * DAY;
                        assert_eq!(sweep_at(&mut layout, wrong), 0, "第 {day} 天調快");
                        note_enabled_instances(&mut layout, wrong);
                    }
                }
            }
            assert!(paths.data_root.join("com.example.a#3").exists());
            let _ = fs::remove_dir_all(&root);
        }
        // 太久沒開機：時鐘過了一個月，也要再用滿 7 天
        let (root, paths) = sweep_fixture("away");
        let mut layout = PersistedLayout::default();
        sweep_removed_instances(&[], &mut layout, &paths, DAY);
        let swept = sweep_removed_instances(&[], &mut layout, &paths, 40 * DAY);
        assert_eq!(swept, Vec::<String>::new());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn days_that_pass_while_running_count_without_a_restart() {
        const HOUR: u64 = DAY / 24;
        let (root, paths) = sweep_fixture("running");
        let start = 1_000 * DAY + 20 * HOUR;
        let mut layout = PersistedLayout::default();
        assert_eq!(
            sweep_removed_instances(&[], &mut layout, &paths, start),
            Vec::<String>::new()
        );
        let mut days = UsedDays::default();
        let mut counted = 0;
        // 每小時醒來一次，連續八天多
        for hour in 0..=8 * 24 + 6 {
            let passed = hour * HOUR;
            counted += u32::from(days.tick(&mut layout, start + passed, 5_000 + passed));
        }
        assert_eq!(counted, 9, "每個午夜一次");
        let later = start + 9 * DAY;
        assert_eq!(
            sweep_removed_instances(&[], &mut layout, &paths, later).len(),
            3
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_wrong_clock_never_counts_a_day_while_running() {
        const HOUR: u64 = DAY / 24;
        let (root, paths) = sweep_fixture("running-wrong");
        let start = 1_000 * DAY + 20 * HOUR;
        let mut layout = PersistedLayout::default();
        sweep_removed_instances(&[], &mut layout, &paths, start);
        let mut days = UsedDays::default();
        let mut uptime = 0;
        assert!(!days.tick(&mut layout, start, uptime));
        // 往前調各種天數再調回來，停在那裡一個小時
        for ahead in 1..=30 {
            for now in [start + ahead * DAY, start + ahead * DAY + HOUR, start] {
                uptime += if now % DAY == 21 * HOUR { HOUR } else { 1_000 };
                assert!(!days.tick(&mut layout, now, uptime), "調快 {ahead} 天");
            }
        }
        assert!(layout.removed_instances.days.values().all(Vec::is_empty));
        // 睡了三天：真的經過，但只用到今天
        uptime += 3 * DAY;
        assert!(days.tick(&mut layout, start + 3 * DAY, uptime));
        assert!(
            layout
                .removed_instances
                .days
                .values()
                .all(|used| used.len() == 1)
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_copy_that_was_used_again_starts_over() {
        let (root, paths) = sweep_fixture("again");
        let key = "com.example.a#3".to_string();
        let mut layout = PersistedLayout::default();
        let start = 1_000 * DAY;
        let in_use = vec!["com.example.a#2".to_string(), "com.toml.kit#2".to_string()];
        sweep_removed_instances(&in_use, &mut layout, &paths, start);
        assert!(layout.removed_instances.since_ms.contains_key(&key));
        // 第 6 天放回桌面又移除，中間沒有重新啟動
        layout.enabled_widgets.push(key.clone());
        note_enabled_instances(&mut layout, start + 6 * DAY);
        layout.enabled_widgets.clear();
        note_enabled_instances(&mut layout, start + 6 * DAY);
        assert!(
            sweep_removed_instances(&in_use, &mut layout, &paths, start + 8 * DAY).is_empty(),
            "距離移除只有兩天"
        );
        // 情境還在使用的不計算
        let mut with_scene = in_use.clone();
        with_scene.push(key.clone());
        sweep_removed_instances(&with_scene, &mut layout, &paths, start + 9 * DAY);
        assert!(layout.removed_instances.since_ms.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn queue_keeps_latest_and_releases_due_items() {
        let mut queue = RemovalQueue::default();
        let now = Instant::now();
        let mut a = PendingRemoval::new("com.example.a", true, false, true);
        a.deadline = now;
        let b = PendingRemoval::new("com.example.b", false, false, false);
        queue.push(a.clone());
        queue.push(b.clone());
        queue.push(a.clone());
        assert_eq!(queue.take_due(now), vec![a]);
        assert_eq!(queue.take("com.example.b"), Some(b));
        assert_eq!(queue.take_for_exit(), Vec::new());
    }

    #[test]
    fn finalizing_removes_package_and_user_data_but_spares_reinstalls() {
        let root =
            std::env::temp_dir().join(format!("deskkit-removal-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = paths_in(&root);
        let id = "com.example.gone";
        let staged = paths.user_packages_dir.join(format!(".{id}.removed"));
        fs::create_dir_all(&staged).expect("staged dir");
        fs::create_dir_all(paths.data_root.join(id)).expect("data dir");
        fs::create_dir_all(&paths.configs_dir).expect("configs dir");
        fs::write(paths.configs_dir.join(format!("{id}.toml")), "x").expect("config");
        fs::write(paths.configs_dir.join(format!("{id}.toml.bak")), "x").expect("backup");
        fs::write(paths.configs_dir.join(format!("{id}.toml.corrupt-1")), "x").expect("aside");
        fs::write(paths.configs_dir.join("com.example.other.toml"), "y").expect("other");
        // 同一小工具的第二個實例（`FP-30`）也要一起清除
        fs::write(paths.configs_dir.join(format!("{id}#2.toml")), "x").expect("instance config");
        fs::create_dir_all(paths.data_root.join(format!("{id}#2"))).expect("instance data");
        // 編號很大的實例也要清除；其他套件的額外實例不受影響
        fs::write(paths.configs_dir.join(format!("{id}#500.toml")), "x").expect("high instance");
        fs::write(paths.configs_dir.join("com.example.other#2.toml"), "y").expect("other #2");

        assert!(finalize_removal(
            &PendingRemoval::new(id, true, false, true),
            &paths
        ));
        assert!(!staged.exists());
        assert!(!paths.data_root.join(id).exists());
        assert!(!paths.configs_dir.join(format!("{id}.toml")).exists());
        assert!(!paths.configs_dir.join(format!("{id}.toml.bak")).exists());
        assert!(
            !paths
                .configs_dir
                .join(format!("{id}.toml.corrupt-1"))
                .exists()
        );
        assert!(paths.configs_dir.join("com.example.other.toml").exists());
        assert!(!paths.configs_dir.join(format!("{id}#2.toml")).exists());
        assert!(!paths.data_root.join(format!("{id}#2")).exists());
        assert!(!paths.configs_dir.join(format!("{id}#500.toml")).exists());
        assert!(paths.configs_dir.join("com.example.other#2.toml").exists());

        // 等待期間重新安裝：只刪暫存資料夾，保留新安裝的設定
        fs::create_dir_all(&staged).expect("staged again");
        fs::create_dir_all(paths.user_packages_dir.join(id)).expect("reinstalled");
        fs::write(paths.configs_dir.join(format!("{id}.toml")), "x").expect("config");
        assert_eq!(finalize_leftover_removals(&paths), Vec::<String>::new());
        assert!(!staged.exists());
        assert!(paths.configs_dir.join(format!("{id}.toml")).exists());
        let _ = fs::remove_dir_all(&root);
    }
}
