//! 啟動器小工具（`launcher.open` 權限）的宿主端：開啟使用者釘選的項目、以輸入框新增項目、
//! 在管理中心開啟設定（「其他 N 個」），以及在背景取得項目的系統圖示。
//!
//! - **只開放給內建套件**：v1 的 `launcher.open` 只給官方啟動器；使用者安裝的套件即使宣告了權限，
//!   宿主也拒絕（記錄日誌）。
//! - **小工具只送出項目序號**：目標一律從該實例的設定檔讀取，開啟前以
//!   `deskkit_desktop::resolve_and_vet` 完整檢查（格式與允許清單、最終路徑、網路位置、捷徑目標、
//!   `AssocIsDangerous`、DeskKit 自己的資料夾）。檢查與開啟都在背景執行緒，慢速磁碟或防毒掃描
//!   不會卡住桌面；無法開啟時在卡片旁顯示桌面提示（白話原因），不跳出對話框。
//! - **系統圖示**：設定改變時在背景以同一份檢查找出每個項目的檔案，取得與檔案總管相同的圖示，
//!   依圖示磚的動作識別碼（`open:N`）交給繪圖端。圖示只取自檢查過的執行檔或文件（捷徑取它的
//!   目標），資料夾用系統的一般資料夾圖示：捷徑的 `IconLocation` 與 `desktop.ini` 的
//!   `IconResource` 都不讀，釘選的項目無法讓宿主連線遠端位置。網址與郵件沒有圖示。
//!   設定是否改變以沙盒的設定世代（`config_generation`）判斷，主迴圈每一輪只比較一個整數。
//!
//! 背景工作的結果放在本模組的共用狀態，並以執行緒訊息喚醒主迴圈；主迴圈每一輪呼叫 [`poll`]
//! 取回圖示（標記重繪）與提示。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use deskkit_common::launcher::{
    self, LAUNCHER_WIDGET_ID, MAX_LAUNCHER_ITEMS, item_key, slot_of_key,
};
use deskkit_common::package::{PackageSource, default_user_packages_dir, serialize_config_kv};
use deskkit_common::ui_copy;
use deskkit_desktop::{
    LaunchPolicy, VettedLaunch, current_thread_id, icon_pixels, launch_vetted,
    pick_launch_target_dialog, resolve_and_vet, wake_thread,
};
use deskkit_render::{FrameDiffCache, LauncherSheet, TileImage, TileImages};

use crate::ActiveWidget;
use crate::launcher_posters::{self, PosterSource};

/// 系統圖示的邊長（像素）：`4×2` 的 56 DIP 圖示在 171% 縮放下仍清晰。32 個約 1.2 MiB。
const ICON_PX: u32 = 96;

/// 卡片旁要顯示的一則提示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherNotice {
    /// 卡片的實例鍵
    pub widget_id: String,
    /// 主文字
    pub message: String,
    /// 第二行說明
    pub detail: Option<String>,
}

/// 一個啟動器實例的圖示狀態。
#[derive(Default)]
struct IconState {
    /// `wanted` 依據的沙盒設定世代（0 表示尚未計算）
    generation: u64,
    /// 目前設定的指紋（項目內容）
    wanted: u64,
    /// 背景工作進行中（指紋）
    loading: Option<u64>,
    /// 已完成的圖示（指紋, 圖示）
    ready: Option<(u64, Arc<TileImages>)>,
    /// 新圖示已到、卡片尚未重繪
    fresh: bool,
}

impl IconState {
    /// 與目前設定相符的圖示。
    fn current(&self) -> Option<&Arc<TileImages>> {
        self.ready
            .as_ref()
            .filter(|(fp, _)| *fp == self.wanted)
            .map(|(_, images)| images)
    }
}

/// 背景工作與主迴圈共用的狀態。
#[derive(Default)]
struct Shared {
    icons: HashMap<String, IconState>,
    notices: Vec<LauncherNotice>,
    /// 要在管理中心開啟設定的實例（「其他 N 個」）
    configure: Option<String>,
    /// 使用者替項目挑好的海報：實例鍵、項目原始文字、圖片
    picked: Option<(String, String, PathBuf)>,
    /// 選擇圖片的視窗開著（一次一個）
    picking: bool,
    /// 要重新讀取海報的實例
    reload: Option<String>,
}

static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(Mutex::default);

/// 取得共用狀態（背景執行緒恐慌過也照常使用：內容只是快取與提示）。
fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn push_notice(notice: LauncherNotice) {
    let mut state = shared();
    // 連點同一個壞掉的項目時只留最後一則
    state.notices.retain(|n| n.widget_id != notice.widget_id);
    state.notices.push(notice);
}

/// 是官方啟動器（內建套件）。
fn is_official_launcher(widget: &ActiveWidget) -> bool {
    widget.package_id() == LAUNCHER_WIDGET_ID && widget.pkg.source == PackageSource::Bundled
}

/// 處理 `launcher/*` 宿主動作；不是啟動器動作時回傳 `false`。
///
/// 只能在 `execute_host_actions` 完成權限與觸發條件（使用者點擊）檢查後呼叫。
pub fn handle(widget: &mut ActiveWidget, action_path: &str, configs_dir: &Path) -> bool {
    let action = action_path.trim();
    let slot = launcher::slot_of_open_action(action);
    let poster = launcher::slot_of_poster_action(action);
    let others = [
        launcher::ADD_ACTION,
        launcher::MORE_ACTION,
        launcher::RELOAD_POSTERS_ACTION,
    ];
    if slot.is_none() && poster.is_none() && !others.contains(&action) {
        return false;
    }
    if !is_official_launcher(widget) {
        tracing::warn!(
            widget_id = widget.id(),
            "launcher.open 目前只開放給內建啟動器，已拒絕"
        );
        return true;
    }
    if let Some(slot) = slot {
        open_slot(widget, slot, configs_dir);
    } else if let Some(slot) = poster {
        pick_poster(widget, slot);
    } else if action == launcher::RELOAD_POSTERS_ACTION {
        shared().reload = Some(widget.id().to_string());
        wake_thread(current_thread_id());
    } else if action == launcher::ADD_ACTION {
        add_item(widget, configs_dir);
    } else {
        shared().configure = Some(widget.id().to_string());
    }
    true
}

/// 在自己的執行緒上開啟選擇圖片的視窗；選好後由 [`poll`] 寫進設定。
fn pick_poster(widget: &ActiveWidget, slot: usize) {
    let Some(raw) = widget.config_values.get(&item_key(slot)).cloned() else {
        return;
    };
    let mut state = shared();
    if state.picking {
        return;
    }
    let id = widget.id().to_string();
    let owner = widget.window.hwnd().0 as isize;
    let ui_thread = current_thread_id();
    let spawned = std::thread::Builder::new()
        .name("deskkit-launcher-poster".to_string())
        .spawn(move || {
            let filter = deskkit_desktop::actions::FileTypeFilter {
                label: ui_copy::LAUNCHER_PICK_POSTER_FILTER,
                extension: launcher_posters::PICK_FILTER,
            };
            let path = deskkit_desktop::actions::pick_file_dialog(
                owner,
                ui_copy::LAUNCHER_PICK_POSTER_TITLE,
                filter,
            );
            let mut state = shared();
            state.picking = false;
            state.picked = path.map(|path| (id, raw, path));
            drop(state);
            wake_thread(ui_thread);
        });
    match spawned {
        Ok(_) => state.picking = true,
        Err(err) => tracing::warn!(%err, "無法開啟選擇圖片的視窗"),
    }
}

/// 把挑好的海報記進這張卡片的設定；卡片已經移除時不動。
fn save_picked(
    widgets: &mut [ActiveWidget],
    configs_dir: &Path,
    (id, raw, path): (String, String, PathBuf),
) {
    let Some(widget) = widgets
        .iter_mut()
        .find(|w| w.id() == id && is_official_launcher(w))
    else {
        return;
    };
    let picked = launcher_posters::with_picked(&widget.config_values, &raw, &path);
    widget
        .config_values
        .insert(launcher_posters::PICKED_KEY.to_string(), picked);
    save_and_push(widget, configs_dir);
}

/// 不能開啟其中項目的資料夾：DeskKit 的資料夾（設定、權杖、使用者安裝的套件）與內建套件資料夾。
fn launch_policy(widget: &ActiveWidget, configs_dir: &Path) -> LaunchPolicy {
    let mut roots: Vec<PathBuf> = vec![configs_dir.to_path_buf(), default_user_packages_dir()];
    roots.extend(configs_dir.parent().map(Path::to_path_buf));
    roots.extend(widget.pkg.package_dir.parent().map(Path::to_path_buf));
    LaunchPolicy::new(roots)
}

/// 開啟第 `slot` 個項目（背景執行緒）；無法開啟時排入一則提示。
fn open_slot(widget: &ActiveWidget, slot: usize, configs_dir: &Path) {
    let raw = widget
        .config_values
        .get(&item_key(slot))
        .cloned()
        .unwrap_or_default();
    let policy = launch_policy(widget, configs_dir);
    let widget_id = widget.id().to_string();
    let ui_thread = current_thread_id();
    let spawned = std::thread::Builder::new()
        .name("deskkit-launcher-open".to_string())
        .spawn(move || {
            let outcome = match resolve_and_vet(&raw, &policy) {
                Ok(item) if launch_vetted(&item) => return,
                Ok(_) => {
                    tracing::info!(widget_id, slot, "Windows 拒絕開啟啟動器項目");
                    ui_copy::LAUNCHER_ERR_SHELL
                }
                Err(err) => {
                    tracing::info!(widget_id, slot, error = %err, "啟動器項目無法開啟");
                    err.message_zh()
                }
            };
            push_notice(open_failure_notice(&widget_id, &raw, outcome));
            wake_thread(ui_thread);
        });
    if let Err(err) = spawned {
        tracing::warn!(widget_id = widget.id(), %err, "無法建立啟動器背景執行緒");
    }
}

/// 「無法開啟「名稱」」與原因。
fn open_failure_notice(widget_id: &str, raw: &str, reason: &str) -> LauncherNotice {
    let name = launcher::parse_entry(raw)
        .and_then(Result::ok)
        .map(|entry| entry.label)
        .or_else(|| launcher::split_entry(raw).0.map(launcher::truncate_label))
        .unwrap_or_else(|| ui_copy::LAUNCHER_UNNAMED_ITEM.to_string());
    LauncherNotice {
        widget_id: widget_id.to_string(),
        message: ui_copy::LAUNCHER_OPEN_FAILED_NAMED.replace("{name}", &name),
        detail: Some(reason.to_string()),
    }
}

/// 第一個沒有填內容的項目序號；全部填滿時回傳 `None`。
fn first_free_slot(values: &BTreeMap<String, String>) -> Option<usize> {
    (1..=MAX_LAUNCHER_ITEMS).find(|slot| {
        values
            .get(&item_key(*slot))
            .is_none_or(|v| v.trim().is_empty())
    })
}

/// 第一個空的項目；已滿時在卡片旁提示並回傳 `None`。
fn free_slot_or_notice(widget: &ActiveWidget) -> Option<usize> {
    let slot = first_free_slot(&widget.config_values);
    if slot.is_none() {
        push_notice(LauncherNotice {
            widget_id: widget.id().to_string(),
            message: ui_copy::LAUNCHER_FULL.to_string(),
            detail: Some(ui_copy::LAUNCHER_FULL_DETAIL.to_string()),
        });
    }
    slot
}

/// 開啟輸入框新增一個項目（輸入框在自己的執行緒上，見 [`crate::card_dialogs`]）：在背景完整檢查並取得圖示，
/// 不通過時在輸入框內說明原因，通過後由 [`add_vetted_item`] 寫入。已滿時照樣開啟，由輸入框說明。
fn add_item(widget: &ActiveWidget, configs_dir: &Path) {
    let policy = launch_policy(widget, configs_dir);
    let sheet = LauncherSheet {
        full: first_free_slot(&widget.config_values).is_none(),
        inspect: Arc::new(move |text| {
            resolve_and_vet(text, &policy)
                .map(|item| icon_of(&item))
                .map_err(|err| err.message_zh().to_string())
        }),
        pick: Arc::new(pick_launch_target_dialog),
    };
    crate::card_dialogs::request_launch_target(widget, sheet);
}

/// 把通過驗證的文字寫入第一個空的項目並標記為使用者輸入。輸入框開著時可能已經填滿，所以重新找空位。
pub fn add_vetted_item(widget: &mut ActiveWidget, text: String, configs_dir: &Path) {
    let Some(slot) = free_slot_or_notice(widget) else {
        return;
    };
    widget.config_values.insert(item_key(slot), text);
    save_and_push(widget, configs_dir);
}

/// 寫入設定檔並推送給小工具。
fn save_and_push(widget: &mut ActiveWidget, configs_dir: &Path) {
    let defaults = widget.pkg.manifest.default_config_map();
    crate::save_status::check_config(
        widget.id(),
        crate::save_user_edited_widget_config_dpapi(
            configs_dir,
            widget.id(),
            &defaults,
            &widget.config_values,
        )
        .map(|_| ()),
    );
    let kv = serialize_config_kv(&widget.config_values);
    if widget.sandbox.on_config_changed(&kv).is_ok() {
        widget.dirty = true;
    }
}

/// 設定中的項目（序號, 原始文字），依序號排列、略過空白。
pub fn configured_items(values: &BTreeMap<String, String>) -> Vec<(usize, &str)> {
    let mut items: Vec<(usize, &str)> = values
        .iter()
        .filter_map(|(key, value)| {
            let slot = slot_of_key(key)?;
            (!value.trim().is_empty()).then_some((slot, value.as_str()))
        })
        .collect();
    items.sort_by_key(|(slot, _)| *slot);
    items
}

fn fingerprint(items: &[(usize, &str)], posters: Option<&PosterSource>) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    items.hash(&mut hasher);
    posters.hash(&mut hasher);
    hasher.finish()
}

/// 啟動器卡片的全部圖片：系統圖示，海報風格再換上找得到的海報。
pub fn load_images<S: AsRef<str>>(
    items: &[(usize, S)],
    posters: Option<&PosterSource>,
    policy: &LaunchPolicy,
) -> TileImages {
    let mut images = load_icons(items, policy);
    if let Some(source) = posters {
        source.load(items, policy, &mut images);
    }
    images
}

/// 通過檢查的項目的系統圖示；網址與郵件沒有。
fn icon_of(item: &VettedLaunch) -> Option<TileImage> {
    let pixels = icon_pixels(&item.icon_source()?, ICON_PX)?;
    TileImage::new(pixels.width, pixels.height, pixels.bgra)
}

/// 取得每個項目的系統圖示（會讀取檔案系統與捷徑，請在背景執行緒呼叫）。通不過檢查、網址、郵件
/// 與取不到圖示的項目沒有圖示。鍵為圖示磚的動作識別碼（`open:N`）。
pub fn load_icons<S: AsRef<str>>(items: &[(usize, S)], policy: &LaunchPolicy) -> TileImages {
    items
        .iter()
        .filter_map(|(slot, raw)| {
            let image = icon_of(&resolve_and_vet(raw.as_ref(), policy).ok()?)?;
            Some((launcher::open_tile_action(*slot), image))
        })
        .collect()
}

/// 主迴圈每一輪呼叫：設定改變的啟動器在背景重新取得圖示、新圖示到了就標記重繪；回傳待顯示的
/// 提示，以及要在管理中心開啟設定的實例。
pub fn poll(
    widgets: &mut [ActiveWidget],
    configs_dir: &Path,
) -> (Vec<LauncherNotice>, Option<String>) {
    let picked = shared().picked.take();
    if let Some(picked) = picked {
        save_picked(widgets, configs_dir, picked);
    }
    let mut state = shared();
    state
        .icons
        .retain(|id, _| widgets.iter().any(|w| w.id() == id));
    if let Some(id) = state.reload.take() {
        if let Some(icons) = state.icons.get_mut(&id) {
            icons.ready = None;
        }
    }
    for widget in widgets.iter_mut().filter(|w| is_official_launcher(w)) {
        if !state.icons.contains_key(widget.id()) {
            state
                .icons
                .insert(widget.id().to_string(), IconState::default());
        }
        let Some(icons) = state.icons.get_mut(widget.id()) else {
            continue;
        };
        // 設定沒變（同一個設定世代）時不重新計算指紋
        let generation = widget.sandbox.config_generation();
        if icons.generation != generation {
            icons.generation = generation;
            icons.wanted = fingerprint(
                &configured_items(&widget.config_values),
                PosterSource::of(&widget.config_values).as_ref(),
            );
        }
        if std::mem::take(&mut icons.fresh) {
            widget.diff_cache = FrameDiffCache::default();
            widget.dirty = true;
        }
        if icons.current().is_none() && icons.loading.is_none() {
            let wanted = icons.wanted;
            icons.loading = Some(wanted);
            let owned = configured_items(&widget.config_values)
                .into_iter()
                .map(|(slot, raw)| (slot, raw.to_string()))
                .collect();
            if !spawn_icon_load(widget, configs_dir, owned, wanted) {
                // 建不了執行緒：這份設定先不顯示圖示（不在每一輪重試）
                icons.loading = None;
                icons.ready = Some((wanted, Arc::default()));
            }
        }
    }
    (std::mem::take(&mut state.notices), state.configure.take())
}

/// 在背景取得圖示（完成後放進共用狀態並喚醒主迴圈）；建不了執行緒時回傳 `false`。
/// 呼叫端持有共用狀態的鎖，這裡不能再取鎖。
fn spawn_icon_load(
    widget: &ActiveWidget,
    configs_dir: &Path,
    items: Vec<(usize, String)>,
    fp: u64,
) -> bool {
    let policy = launch_policy(widget, configs_dir);
    let posters = PosterSource::of(&widget.config_values);
    let worker_id = widget.id().to_string();
    let ui_thread = current_thread_id();
    let spawned = std::thread::Builder::new()
        .name("deskkit-launcher-icons".to_string())
        .spawn(move || {
            let images = Arc::new(load_images(&items, posters.as_ref(), &policy));
            let mut state = shared();
            if let Some(icons) = state.icons.get_mut(&worker_id) {
                icons.loading = None;
                // 載入期間設定又變了：丟掉這份，下一輪以新設定重新載入
                if icons.wanted == fp {
                    icons.ready = Some((fp, images));
                    icons.fresh = true;
                }
            }
            drop(state);
            wake_thread(ui_thread);
        });
    if let Err(err) = &spawned {
        tracing::warn!(widget_id = widget.id(), %err, "無法建立啟動器圖示背景執行緒");
    }
    spawned.is_ok()
}

/// 這張卡片的系統圖示（繪製時交給 `RenderPacket::tile_images`）；不是啟動器、尚未載入，或圖示屬於
/// 舊設定（項目換了位置，舊圖示會畫在別的項目上）時為 `None`。
pub fn tile_images(widget: &ActiveWidget) -> Option<Arc<TileImages>> {
    if widget.package_id() != LAUNCHER_WIDGET_ID {
        return None;
    }
    shared()
        .icons
        .get(widget.id())
        .and_then(IconState::current)
        .map(Arc::clone)
}

#[cfg(test)]
mod tests {
    use deskkit_common::launcher::TargetError;

    use super::*;

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn new_items_go_to_the_first_empty_slot() {
        assert_eq!(first_free_slot(&values(&[])), Some(1));
        assert_eq!(
            first_free_slot(&values(&[("item_1", "https://a.com"), ("item_2", "  ")])),
            Some(2)
        );
        assert_eq!(
            first_free_slot(&values(&[("item_1", "https://a.com"), ("item_3", "x")])),
            Some(2)
        );
        let full: BTreeMap<String, String> = (1..=MAX_LAUNCHER_ITEMS)
            .map(|i| (item_key(i), "https://a.com".to_string()))
            .collect();
        assert_eq!(first_free_slot(&full), None);
    }

    #[test]
    fn the_full_message_matches_the_item_limit() {
        assert!(ui_copy::LAUNCHER_FULL.contains(&MAX_LAUNCHER_ITEMS.to_string()));
    }

    #[test]
    fn configured_items_are_ordered_and_fingerprinted() {
        let config = values(&[
            ("item_10", "https://b.com"),
            ("item_2", "https://a.com"),
            ("item_3", "  "),
            ("item_03", "https://ignored.com"),
            ("theme", "dark"),
        ]);
        let items = configured_items(&config);
        assert_eq!(items, vec![(2, "https://a.com"), (10, "https://b.com")]);
        let same = values(&[("item_2", "https://a.com"), ("item_10", "https://b.com")]);
        let fingerprint = |items: &[(usize, &str)]| fingerprint(items, None);
        assert_eq!(fingerprint(&items), fingerprint(&configured_items(&same)));
        let moved = values(&[("item_3", "https://a.com"), ("item_10", "https://b.com")]);
        assert_ne!(fingerprint(&items), fingerprint(&configured_items(&moved)));
    }

    #[test]
    fn failure_notices_name_the_item_and_explain_why() {
        let notice = open_failure_notice("com.deskkit.launcher", "工作 | D:\\Missing", "找不到");
        assert_eq!(notice.message, "無法開啟「工作」");
        assert_eq!(notice.detail.as_deref(), Some("找不到"));
        // 目標不合規則時仍用使用者寫的名稱；沒有名稱時用通稱
        let bad = open_failure_notice(
            "x",
            "壞 | notepad.exe",
            TargetError::RelativePath.message_zh(),
        );
        assert_eq!(bad.message, "無法開啟「壞」");
        let unnamed = open_failure_notice("x", "notepad.exe", "r");
        assert!(unnamed.message.contains(ui_copy::LAUNCHER_UNNAMED_ITEM));
        // 預設名稱（網站）
        let web = open_failure_notice("x", "https://github.com", "r");
        assert_eq!(web.message, "無法開啟「Github」");
    }

    #[test]
    fn web_and_mail_items_have_no_system_icon() {
        let items = [
            (1, "https://github.com"),
            (2, "mailto:a@b.co"),
            (3, "壞 | notepad.exe"),
        ];
        assert!(load_icons(&items, &LaunchPolicy::default()).is_empty());
    }

    #[test]
    fn local_items_get_the_system_icon_keyed_by_tile_action() {
        let windir = std::env::var("WINDIR").unwrap_or_default();
        let exe = format!(r"{windir}\notepad.exe");
        if !Path::new(&exe).is_file() {
            return;
        }
        let images = load_icons(&[(4, exe)], &LaunchPolicy::default());
        let Some(image) = images.get("open:4") else {
            // 沒有桌面工作階段（例如服務帳戶）時殼層可能取不到圖示
            return;
        };
        assert_eq!((image.width, image.height), (ICON_PX, ICON_PX));
        assert!(image.bgra.chunks_exact(4).any(|px| px[3] > 0));
    }

    /// 量測取得圖示前後的行程記憶體（殼層圖示處理程式會載入第三方 DLL）。手動執行：
    /// `cargo test -p deskkit-app icon_loading_memory -- --ignored --nocapture`
    #[test]
    #[ignore = "量測用，結果記錄在 wave notes"]
    fn icon_loading_memory() {
        let windir = std::env::var("WINDIR").unwrap_or_default();
        let profile = std::env::var("USERPROFILE").unwrap_or_default();
        let items = [
            (1, format!(r"{windir}\notepad.exe")),
            (2, format!(r"{windir}\System32\calc.exe")),
            (3, format!(r"{windir}\System32\mspaint.exe")),
            (4, format!(r"{profile}\Downloads")),
            (5, format!(r"{profile}\Documents")),
            (
                6,
                r"C:\Program Files\Google\Chrome\Application\chrome.exe".to_string(),
            ),
            (
                7,
                r"C:\Program Files\Microsoft VS Code\Code.exe".to_string(),
            ),
            (8, format!(r"{windir}\System32\taskmgr.exe")),
        ];
        let before = deskkit_desktop::health_monitor::sample_process_health();
        let first = load_icons(&items, &LaunchPolicy::default());
        let after_first = deskkit_desktop::health_monitor::sample_process_health();
        for _ in 0..5 {
            let _ = load_icons(&items, &LaunchPolicy::default());
        }
        let after_repeat = deskkit_desktop::health_monitor::sample_process_health();
        println!(
            "icons={} private: {:.1} -> {:.1} -> {:.1} MiB, working set: {:.1} -> {:.1} -> {:.1} MiB",
            first.len(),
            before.private_mib(),
            after_first.private_mib(),
            after_repeat.private_mib(),
            before.working_set_mib(),
            after_first.working_set_mib(),
            after_repeat.working_set_mib(),
        );
    }

    #[test]
    fn icons_from_an_older_config_are_not_shown() {
        let images = Arc::new(TileImages::new());
        let mut state = IconState {
            wanted: 1,
            ready: Some((1, Arc::clone(&images))),
            ..IconState::default()
        };
        assert!(state.current().is_some());
        state.wanted = 2;
        assert!(state.current().is_none());
    }

    #[test]
    fn notices_keep_only_the_latest_per_card() {
        let id = "test.launcher.notices";
        for message in ["a", "b"] {
            push_notice(LauncherNotice {
                widget_id: id.to_string(),
                message: message.to_string(),
                detail: None,
            });
        }
        let mut state = shared();
        let mine: Vec<String> = state
            .notices
            .iter()
            .filter(|n| n.widget_id == id)
            .map(|n| n.message.clone())
            .collect();
        state.notices.retain(|n| n.widget_id != id);
        drop(state);
        assert_eq!(mine, vec!["b".to_string()]);
    }
}
