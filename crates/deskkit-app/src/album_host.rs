//! 相簿小工具（`album.control` 權限）的宿主端：選資料夾、背景掃描與解碼、換片時間與播放位置。
//!
//! - **照片只讀取**：不複製、不寫入、不記錄檔名或路徑；日誌只有錯誤種類。
//! - **小工具拿不到資料夾**：它只收到狀態（第幾張、共幾張、日期、是否暫停），照片由宿主直接交給繪圖端。
//! - **目前只開放給內建套件**：使用者安裝的套件宣告了權限也不會讀取任何資料夾。
//! - **資料夾只屬於這台電腦**：不隨版面檔匯出或匯入，每次掃描前都確認不是網路位置（見 `root`）；
//!   只在雲端的照片不讀，不會觸發下載。
//! - **沒有工作就不醒**：主迴圈只在下一次換片的時間（[`next_due`]）或背景工作完成時醒來；被全螢幕
//!   程式蓋住、隱藏、鎖定或在堆疊中沒有顯示的相簿不解碼、不換片。

#![forbid(unsafe_code)]

mod order;
mod player;
pub mod preview;
mod root;
mod scan;
mod worker;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use deskkit_common::FlatNodeKind;
use deskkit_common::FlatUiNode;
use deskkit_common::host_actions::PERM_ALBUM_CONTROL;
use deskkit_common::package::PackageSource;
use deskkit_common::photo_folder::{SCAN_NOTE_KEY, folder_problem};
use deskkit_common::{system_prefs, ui_copy};
use deskkit_desktop::{current_thread_id, pick_folder_dialog_owned, wake_thread};
use deskkit_render::photo::{PhotoArea, PhotoAsset, PhotoSet, sample_set};
use deskkit_render::{DrawPrimitive, FrameDiffCache, PaintResourceCache, PrimitiveKind};

use crate::launcher_host::{LauncherNotice, push_notice};
use crate::{ActiveWidget, persist, save_status, stack_desktop};
pub use root::local_folder;

use player::{Cursor, MotionPrefs, Now, Player, Settings};
use worker::{Crew, Reply};

/// 播放位置的設定鍵（只有宿主使用）。
const CURSOR_KEY: &str = "album_cursor";
/// 傳給小工具的狀態鍵。
const STATE_KEY: &str = "album_state";
const FOLDER_KEY: &str = "folder";
/// 沒有顯示的相簿（堆疊中換走的成員）保留照片多久。
const KEEP_HIDDEN: Duration = Duration::from_secs(90);

/// 一張相簿卡片。
struct Card {
    player: Player,
    /// 版面上每一格的像素大小（重畫後可能改變）
    cells: Vec<(u32, u32)>,
    moving: bool,
    /// 最近一次在桌面上顯示的時間；目前顯示中為 `None`
    hidden_since: Option<Instant>,
    /// 照片需要重畫
    fresh: bool,
}

struct Host {
    cards: HashMap<String, Card>,
    crew: Crew,
    /// 有卡片在等空位才能開始讀取
    waiting: bool,
    replies: Receiver<Reply>,
    reply_to: Sender<Reply>,
    /// 選擇資料夾的視窗開著（一次只開一個）
    picking: bool,
    /// 有照片不再使用：釋放 GPU 上的複本
    trim: bool,
}

impl Default for Host {
    fn default() -> Self {
        let (reply_to, replies) = channel();
        Self {
            cards: HashMap::new(),
            crew: Crew::default(),
            waiting: false,
            replies,
            reply_to,
            picking: false,
            trim: false,
        }
    }
}

thread_local! {
    /// 主執行緒專用。
    static HOST: RefCell<Host> = RefCell::new(Host::default());
}

/// 是可以讀取照片的相簿（內建套件）。
pub fn is_album(widget: &ActiveWidget) -> bool {
    widget.pkg.source == PackageSource::Bundled
        && widget
            .pkg
            .manifest
            .permissions
            .host_actions
            .iter()
            .any(|p| p == PERM_ALBUM_CONTROL)
}

fn now() -> Now {
    Now {
        at: Instant::now(),
        unix_ms: crate::current_unix_ms(),
        offset_minutes: deskkit_connect::local_utc_offset_minutes(),
    }
}

/// 處理 `album/*` 宿主動作；不是相簿動作時回傳 `false`。
///
/// 只能在 `execute_host_actions` 完成權限與觸發條件（使用者點擊）檢查後呼叫。
pub fn handle(widget: &mut ActiveWidget, action_path: &str) -> bool {
    let Some(verb) = action_path.trim().strip_prefix("album/") else {
        return false;
    };
    if !is_album(widget) {
        tracing::warn!(
            widget_id = widget.id(),
            "album.control 目前只開放給內建相簿，已拒絕"
        );
        return true;
    }
    HOST.with_borrow_mut(|host| {
        if verb == "pick-folder" {
            host.pick_folder(widget);
            return;
        }
        if verb == "rescan" {
            host.rescan(widget.id(), now());
            return;
        }
        let Some(card) = host.cards.get_mut(widget.id()) else {
            return;
        };
        match verb {
            "next" => card.player.skip(true),
            "prev" => card.player.skip(false),
            "toggle" => card.player.toggle(now()),
            _ => tracing::warn!(widget_id = widget.id(), "不認得的相簿動作"),
        }
    });
    // 由右鍵選單觸發時主迴圈可能正要睡著：下一輪立即處理
    wake_thread(current_thread_id());
    true
}

/// 主迴圈每一輪呼叫（桌面未暫停時）：套用背景結果、換片，並更新小工具收到的狀態。
pub fn step(widgets: &mut [ActiveWidget], configs_dir: &Path, resources: &mut PaintResourceCache) {
    HOST.with_borrow_mut(|host| {
        if host.cards.is_empty() && !widgets.iter().any(is_album) {
            return;
        }
        let now = now();
        host.collect(widgets, configs_dir, now);
        host.waiting = false;
        host.forget_hidden(widgets, now.at);
        for widget in widgets.iter_mut().filter(|w| is_album(w)) {
            host.step_card(widget, configs_dir, now);
        }
        if std::mem::take(&mut host.trim) {
            resources.trim_photos();
        }
    });
}

/// GPU 裝置重建之後呼叫：照片在記憶體裡沒有複本，重新解碼目前顯示的。
pub fn gpu_lost() {
    let any = HOST.with_borrow_mut(|host| {
        for card in host.cards.values_mut() {
            card.player.gpu_lost();
        }
        !host.cards.is_empty()
    });
    if any {
        // 這一輪的 `step` 已經過了：主迴圈不要先睡著
        wake_thread(current_thread_id());
    }
}

/// 下一次需要醒來的時間。
pub fn next_due(widgets: &[ActiveWidget], at: Instant) -> Option<Instant> {
    HOST.with_borrow(|host| {
        if host.cards.is_empty() {
            return None;
        }
        let now = Now { at, ..now() };
        let shown = widgets.iter().filter(|w| !w.covered && is_album(w));
        let playing = shown.filter_map(|w| {
            let card = host.cards.get(w.id())?;
            // 重畫後格子大小變了：馬上以新的大小解碼
            if card.cells != cells_of(w) {
                return Some(at);
            }
            // 上一項還沒結束：時間到了也不能開始，由它的結果叫醒
            if !host.crew.has_room(w.id(), card.player.folder(), at) {
                return None;
            }
            card.player.next_due(now)
        });
        let expiring = host
            .cards
            .values()
            .filter(|card| card.player.has_photos())
            .filter_map(|card| card.hidden_since.map(|since| since + KEEP_HIDDEN));
        let late = host.crew.next_due(host.waiting, at);
        playing.chain(expiring).chain(late).min()
    })
}

/// 這張卡片要畫的照片；`outgoing` 為堆疊換成員時正在滑出的上一個成員。
pub fn photos(widget: &ActiveWidget, outgoing: bool) -> Option<Arc<PhotoSet>> {
    let key = if outgoing {
        stack_desktop::parked_keys(widget).next()?
    } else {
        widget.id()
    };
    HOST.with_borrow(|host| host.cards.get(key)?.player.photos(Instant::now()))
}

/// 小工具庫、設定頁與離屏預覽：節點裡有照片時用示意圖片，不使用者的照片。
pub fn sample_photos(nodes: &[FlatUiNode]) -> Option<Arc<PhotoSet>> {
    shows_photos(nodes).then(|| sample_set(0))
}

/// 節點裡有要顯示的照片。
pub fn shows_photos(nodes: &[FlatUiNode]) -> bool {
    nodes.iter().any(|node| match &node.kind {
        FlatNodeKind::Image { asset_id, .. } => {
            PhotoAsset::parse(asset_id).is_some_and(|asset| !asset.probe)
        }
        _ => false,
    })
}

/// 卡片上有只在滑鼠移入時出現的按鈕。
pub fn has_hover_keys(primitives: &[DrawPrimitive]) -> bool {
    primitives.iter().any(|p| match &p.kind {
        PrimitiveKind::Button { icon, .. } => deskkit_render::is_hover_only(icon.as_deref()),
        _ => false,
    })
}

/// 版面上每一格的像素大小（依格子順序）。
fn cells_of(widget: &ActiveWidget) -> Vec<(u32, u32)> {
    let (width, height) = widget.size.dip_dimensions();
    let scale = widget.window.dpi_scale();
    cells_in(&widget.last_primitives, (width, height), scale)
}

fn cells_in(primitives: &[DrawPrimitive], card: (f32, f32), scale: f32) -> Vec<(u32, u32)> {
    let mut cells = Vec::new();
    for primitive in primitives {
        let PrimitiveKind::Image { asset_id, .. } = &primitive.kind else {
            continue;
        };
        let Some(asset) = PhotoAsset::parse(asset_id) else {
            continue;
        };
        let (width, height) = match asset.area {
            PhotoArea::Fill => card,
            PhotoArea::Rect(_, _, width, height) => (width, height),
        };
        if cells.len() <= asset.slot {
            cells.resize(asset.slot + 1, (1, 1));
        }
        if let Some(cell) = cells.get_mut(asset.slot) {
            *cell = pixels((width, height), scale);
        }
    }
    cells
}

fn pixels((width, height): (f32, f32), scale: f32) -> (u32, u32) {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let px = |dip: f32| (dip * scale).ceil().clamp(1.0, 8_192.0) as u32;
    (px(width), px(height))
}

impl Host {
    /// 重新整理：還卡著的讀取無法取消，先記下來，一結束就重新讀取。
    fn rescan(&mut self, key: &str, now: Now) {
        let Some(card) = self.cards.get_mut(key) else {
            return;
        };
        if self.crew.is_stuck(key, card.player.folder()) {
            card.player.retry_soon(now);
        } else {
            card.player.rescan();
        }
    }

    fn step_card(&mut self, widget: &mut ActiveWidget, configs_dir: &Path, now: Now) {
        let settings = Settings::read(&widget.config_values);
        if !self.cards.contains_key(widget.id()) {
            let cursor = widget
                .config_values
                .get(CURSOR_KEY)
                .and_then(|v| Cursor::parse(v));
            let card = Card {
                player: Player::new(settings.clone(), cursor, now),
                cells: Vec::new(),
                moving: false,
                hidden_since: None,
                fresh: false,
            };
            self.cards.insert(widget.id().to_string(), card);
        }
        let Some(card) = self.cards.get_mut(widget.id()) else {
            return;
        };
        if card.hidden_since.take().is_some() {
            card.fresh = true;
        }
        card.player.set_settings(settings, now);
        let cells = cells_of(widget);
        let whole = pixels(widget.size.dip_dimensions(), widget.window.dpi_scale());
        card.player.set_cells(&cells, whole);
        card.cells = cells;
        let moving = card.player.settle(now.at);
        if card.moving && !moving {
            // 換完了：最後一幀畫成靜止，並釋放舊照片
            card.fresh = true;
            self.trim = true;
        }
        card.moving = moving;
        widget.animator.set_photo_moving(moving);
        let state = card.player.state_line(now.at);
        if widget
            .sandbox
            .push_host_state(&format!("{STATE_KEY}={state}"))
            .unwrap_or(false)
        {
            widget.dirty = true;
        }
        if std::mem::take(&mut card.fresh) {
            widget.diff_cache = FrameDiffCache::default();
            widget.dirty = true;
        }
        save_progress(widget, card, configs_dir, now);
        if widget.covered {
            return;
        }
        let folder = card.player.folder().to_path_buf();
        if !self.crew.has_room(widget.id(), &folder, now.at) {
            self.waiting = true;
            return;
        }
        if let Some(job) = card.player.next_job(widget.id(), now) {
            let (replies, ui_thread) = (self.reply_to.clone(), current_thread_id());
            let wake = move || {
                wake_thread(ui_thread);
            };
            if !self.crew.start(job, &folder, now.at, replies, wake) {
                card.player.time_out(now);
            }
        }
    }

    /// 收下背景工作的結果。
    fn collect(&mut self, widgets: &mut [ActiveWidget], configs_dir: &Path, now: Now) {
        let prefs = MotionPrefs {
            reduced: system_prefs::reduce_motion(),
            plain: system_prefs::plain_motion(),
        };
        let ended = self.crew.ended();
        while let Ok(reply) = self.replies.try_recv() {
            match reply {
                Reply::Work {
                    id,
                    key,
                    ticket,
                    done,
                } => {
                    let Some(awaited) = self.crew.finished(id) else {
                        continue;
                    };
                    if let Some(card) = self.cards.get_mut(&key) {
                        // 被其他視窗擋住：直接換上，不播看不到的轉場
                        let unseen = widgets
                            .iter()
                            .any(|w| w.id() == key && w.behind.by_windows());
                        let prefs = MotionPrefs {
                            reduced: prefs.reduced || unseen,
                            ..prefs
                        };
                        if awaited {
                            card.player.finish(ticket, done, prefs, now);
                        } else {
                            card.player.finish_late(ticket, done, prefs, now);
                        }
                        card.fresh = true;
                        self.trim = true;
                    }
                }
                Reply::Picked { key, folder } => {
                    self.picking = false;
                    let widget = widgets.iter_mut().find(|w| w.id() == key);
                    if let (Some(widget), Some(folder)) = (widget, folder) {
                        use_folder(widget, &folder, configs_dir);
                    }
                }
            }
        }
        self.crew.sweep(&ended);
        for (key, folder) in self.crew.overdue(now.at) {
            // 換了資料夾之後，舊資料夾的逾時不算
            let card = self.cards.get_mut(&key);
            if let Some(card) = card.filter(|c| c.player.folder() == folder) {
                tracing::warn!("相簿的資料夾太久沒有回應，稍後再試");
                card.player.time_out(now);
                card.fresh = true;
            }
        }
    }

    /// 堆疊中換走的成員過一陣子放掉照片；已經不在桌面上的整個忘掉。
    fn forget_hidden(&mut self, widgets: &[ActiveWidget], at: Instant) {
        let mut trim = false;
        self.cards.retain(|key, card| {
            if widgets.iter().any(|w| w.id() == key) {
                return true;
            }
            let since = *card.hidden_since.get_or_insert(at);
            let keep = at < since + KEEP_HIDDEN
                && widgets
                    .iter()
                    .any(|w| stack_desktop::parked_keys(w).any(|k| k == key));
            trim |= !keep;
            if !keep {
                self.crew.forget(key);
            }
            keep
        });
        self.trim |= trim;
    }

    /// 在自己的執行緒上開啟資料夾選擇視窗；桌面照常更新。
    fn pick_folder(&mut self, widget: &ActiveWidget) {
        if self.picking {
            return;
        }
        let key = widget.id().to_string();
        let owner = widget.window.hwnd().0 as isize;
        let reply_to = self.reply_to.clone();
        let ui_thread = current_thread_id();
        let spawned = std::thread::Builder::new()
            .name("deskkit-album-pick".to_string())
            .spawn(move || {
                let folder = pick_folder_dialog_owned(ui_copy::LAUNCHER_PICK_FOLDER_TITLE, owner);
                let _ = reply_to.send(Reply::Picked { key, folder });
                wake_thread(ui_thread);
            });
        match spawned {
            Ok(_) => self.picking = true,
            Err(err) => tracing::warn!(%err, "無法開啟選擇資料夾的視窗"),
        }
    }
}

/// 播放位置與掃描結果寫進設定檔（延後寫入）；小工具收不到這些鍵。
fn save_progress(widget: &mut ActiveWidget, card: &mut Card, configs_dir: &Path, now: Now) {
    let mut changed = card.player.take_save(now);
    if changed {
        let cursor = card.player.cursor().to_wire();
        widget.config_values.insert(CURSOR_KEY.to_string(), cursor);
    }
    if let Some(note) = card.player.scan_note() {
        if widget.config_values.get(SCAN_NOTE_KEY) != Some(&note) {
            widget.config_values.insert(SCAN_NOTE_KEY.to_string(), note);
            changed = true;
        }
    }
    if changed {
        save_status::check_config(
            widget.id(),
            persist::save_widget_config_debounced(configs_dir, widget.id(), &widget.config_values),
        );
    }
}

/// 使用者在卡片上選了相簿的資料夾。
fn use_folder(widget: &mut ActiveWidget, folder: &Path, configs_dir: &Path) {
    let _ = store_folder(widget, FOLDER_KEY, folder, configs_dir);
}

/// 確認並存下使用者在卡片上選的資料夾；不能用時顯示原因並回傳 `false`。歌詞資料夾也用同一套規則。
pub fn store_folder(
    widget: &mut ActiveWidget,
    key: &str,
    folder: &Path,
    configs_dir: &Path,
) -> bool {
    if let Some(reason) = folder_problem(folder) {
        push_notice(LauncherNotice {
            widget_id: widget.id().to_string(),
            message: reason.to_string(),
            detail: None,
        });
        // 提示由主迴圈的下一輪取出
        wake_thread(current_thread_id());
        return false;
    }
    // 不是有效 Unicode 的路徑無法存進設定檔
    let Some(folder) = folder.to_str() else {
        return false;
    };
    widget
        .config_values
        .insert(key.to_string(), folder.to_string());
    if key == FOLDER_KEY {
        widget.config_values.remove(SCAN_NOTE_KEY);
    }
    let defaults = widget.pkg.manifest.default_config_map();
    save_status::check_config(
        widget.id(),
        crate::save_user_edited_widget_config_dpapi(
            configs_dir,
            widget.id(),
            &defaults,
            &widget.config_values,
        )
        .map(|_| ()),
    );
    true
}

#[cfg(test)]
mod tests;
