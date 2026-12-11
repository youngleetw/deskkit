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
use deskkit_render::UNDO_REMOVAL_WINDOW;
use deskkit_runtime::sanitize_widget_dir_name;

/// 宿主真正刪除前多等的時間：管理中心的「復原」按鈕消失後才刪，避免邊界時序。
const FINALIZE_MARGIN: Duration = Duration::from_secs(2);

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

    /// 取出所有已逾時的移除。
    pub fn take_due(&mut self, now: Instant) -> Vec<PendingRemoval> {
        let (due, keep): (Vec<_>, Vec<_>) = self.items.drain(..).partition(|p| p.deadline <= now);
        self.items = keep;
        due
    }

    /// 是否沒有等待中的移除。
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 取出全部（程式結束前完成刪除）。
    pub fn take_all(&mut self) -> Vec<PendingRemoval> {
        std::mem::take(&mut self.items)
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

/// 刪除小工具的設定檔、隔離資料夾、行事曆權杖與信任紀錄（任一步失敗只記錄，繼續其餘步驟）。
pub fn purge_widget_user_data(widget_id: &str, paths: &RemovalPaths) {
    let Some(data) = widget_user_data(widget_id, paths) else {
        tracing::warn!(id = %widget_id, "小工具 ID 不安全，略過清除本機資料");
        return;
    };
    for file in &data.config_files {
        if let Err(err) = remove_file_if_present(file) {
            tracing::warn!(path = %file.display(), error = %err, "刪除小工具設定檔失敗");
        }
    }
    // 讀取時另存的損毀設定檔（`<id>.toml.corrupt-<秒>`）
    let corrupt_prefix = format!("{widget_id}.toml.corrupt-");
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
        // 內建套件只是隱藏（可還原），不刪除使用者資料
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
        assert_eq!(queue.take_all(), Vec::new());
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
