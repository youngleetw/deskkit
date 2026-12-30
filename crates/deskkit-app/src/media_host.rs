//! 媒體卡片會動的部分：唱片、頻譜、歌詞與專輯封面。
//!
//! - **沒有「正在播放」的卡片時什麼都不做**：不讀封面、不找歌詞、不讀聲音。
//! - **封面每首歌只解碼一次**，大小剛好是桌面上最大的那一格；沒有播放時不留著。
//! - **只在播放中、而且看得見時才動**：暫停、隱藏、鎖定、全螢幕、被蓋住、省電模式或關閉動畫時停在當下，
//!   也不再醒來（[`next_due`] 沒有到期時間）；頻譜的聲音讀取同時結束。
//! - **不重跑小工具**：角度與每一條的高度直接填進上一次的節點，只重畫那一塊；歌詞換行才更新卡片。
//! - **目前只開放給內建的媒體小工具**。

#![forbid(unsafe_code)]

pub mod lyrics;

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use deskkit_common::package::PackageSource;
use deskkit_common::{FlatNodeKind, FlatUiNode, WidgetSize, system_prefs, ui_copy};
use deskkit_desktop::{current_thread_id, pick_folder_dialog_owned, wake_thread};
use deskkit_render::PaintResourceCache;
use deskkit_render::live_art::{bar_count, box_of, with_levels, with_turn};
use deskkit_render::photo::{PhotoImage, sample_photos};
use deskkit_render::photo_decode::PhotoDecoder;
use deskkit_telemetry::media_live::{LiveMedia, live_media, want_cover};
use deskkit_telemetry::spectrum::{FRAME_TIME, SpectrumCapture};

use crate::{ActiveWidget, album_host};
use lyrics::Line;

const PACKAGE: &str = "com.deskkit.media";
/// 存放歌詞資料夾的設定鍵（只留在宿主）。
const FOLDER_KEY: &str = "lyrics_folder";
/// 傳給小工具的歌詞狀態鍵。
const STATE_KEY: &str = "lyrics_state";
/// 唱片多久轉一格、一格轉幾圈（每秒八分之一圈）。
const TURN_TIME: Duration = Duration::from_millis(250);
const TURN: f32 = 1.0 / 32.0;
/// 頻譜每一格最多降低多少：升得快、降得慢，看起來不會閃。
const FALL: u8 = 16;
/// 封面解碼的邊長上限（像素）。
const MAX_COVER_PX: u32 = 400;
/// 同一首歌找不到歌詞時，隔多久才再找一次（使用者可能剛放進檔案）。
const LOOK_AGAIN: Duration = Duration::from_secs(120);

/// 需要宿主幫忙的風格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    /// 經典、大封面與含音量：只要封面，沒有會動的東西
    Still,
    Vinyl,
    Lyrics,
    Spectrum,
}

enum Reply {
    /// 哪一份檔案解碼的結果
    Cover(Arc<[u8]>, Option<Arc<PhotoImage>>),
    Lyrics(Search, Vec<Line>),
    Picked {
        key: String,
        folder: Option<PathBuf>,
    },
}

/// 找哪一首歌的歌詞。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Search {
    folder: PathBuf,
    title: String,
    artist: String,
}

enum Found {
    Looking,
    Ready(Vec<Line>, Instant),
}

struct Host {
    turn: f32,
    turned_at: Option<Instant>,
    capture: Option<SpectrumCapture>,
    drawn_at: Option<Instant>,
    /// 最近畫出來的高度（依條數分開）
    levels: Vec<Vec<u8>>,
    cover_source: Option<Arc<[u8]>>,
    /// 已經要求解碼的邊長（像素）；還沒解碼過時為 0
    cover_px: u32,
    cover: Option<Arc<PhotoImage>>,
    song: Option<(Search, Found)>,
    /// 內容改變、只需要重畫的卡片
    moved: HashSet<String>,
    due: Option<Instant>,
    picking: bool,
    replies: Receiver<Reply>,
    reply_to: Sender<Reply>,
    /// 上一輪有沒有這些風格的卡片
    busy: bool,
}

impl Default for Host {
    fn default() -> Self {
        let (reply_to, replies) = channel();
        Self {
            turn: 0.0,
            turned_at: None,
            capture: None,
            drawn_at: None,
            levels: Vec::new(),
            cover_source: None,
            cover_px: 0,
            cover: None,
            song: None,
            moved: HashSet::new(),
            due: None,
            picking: false,
            replies,
            reply_to,
            busy: false,
        }
    }
}

thread_local! {
    /// 主執行緒專用。
    static HOST: RefCell<Host> = RefCell::new(Host::default());
}

fn is_media(widget: &ActiveWidget) -> bool {
    widget.pkg.source == PackageSource::Bundled && widget.package_id() == PACKAGE
}

fn look_of(widget: &ActiveWidget) -> Option<Look> {
    if !is_media(widget) {
        return None;
    }
    let value = |key: &str| widget.config_values.get(key).map(String::as_str);
    if value("mode").is_some_and(|mode| mode != "now-playing") {
        return None;
    }
    Some(match value("display_style") {
        Some("vinyl") => Look::Vinyl,
        Some("lyrics") => Look::Lyrics,
        Some("spectrum") => Look::Spectrum,
        _ => Look::Still,
    })
}

/// 這些節點裡最大的封面在 `scale` 倍縮放時的邊長（像素）；沒有封面時為 0。
fn cover_side(nodes: &[FlatUiNode], scale: f32) -> u32 {
    let side = nodes
        .iter()
        .filter_map(|node| match &node.kind {
            FlatNodeKind::Image { asset_id, .. } if has_cover(asset_id) => {
                let (w, h) = box_of(asset_id)?;
                // 唱片上只有中間的標籤是封面
                let share = if asset_id.starts_with("vinyl") {
                    LABEL_SHARE
                } else {
                    1.0
                };
                Some(w.max(h) * share)
            }
            _ => None,
        })
        .fold(0.0, f32::max);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let pixels = (side * scale).ceil() as u32;
    pixels.min(MAX_COVER_PX)
}

fn visible(widget: &ActiveWidget) -> bool {
    !widget.covered && !widget.behind.hidden()
}

/// 把轉動角度與各條高度填進節點；有改變時回傳 `true`。
fn fill(nodes: &mut [FlatUiNode], turn: f32, mut levels: impl FnMut(usize) -> Vec<u8>) -> bool {
    let mut changed = false;
    for node in nodes {
        let FlatNodeKind::Image { asset_id, .. } = &mut node.kind else {
            continue;
        };
        let next = match bar_count(asset_id) {
            Some(count) => with_levels(asset_id, &levels(count)),
            None => with_turn(asset_id, turn),
        };
        if let Some(next) = next.filter(|next| next != asset_id) {
            *asset_id = next;
            changed = true;
        }
    }
    changed
}

/// 小工具剛畫好的節點：填進目前的角度與高度。
pub fn dress(widget: &ActiveWidget, nodes: &mut [FlatUiNode]) {
    if look_of(widget).is_some() {
        HOST.with_borrow(|host| {
            fill(nodes, host.turn, |count| host.drawn(count));
        });
    }
}

/// 預覽的示意內容與稽核用的固定畫面：不讀任何聲音與封面。
pub fn dress_sample(nodes: &mut [FlatUiNode]) {
    fill(nodes, 0.07, sample_levels);
    for node in nodes {
        if let FlatNodeKind::Image { asset_id, .. } = &mut node.kind {
            if has_cover(asset_id) {
                *asset_id = asset_id.replacen('@', SAMPLE_COVER, 1);
            }
        }
    }
}

/// 量測用：第 `step` 格的唱片角度與頻譜高度，以及示意的封面。
pub fn dress_frame(nodes: &mut [FlatUiNode], step: u8) {
    dress_sample(nodes);
    fill(nodes, f32::from(step) * TURN, |count| {
        let mut levels = sample_levels(count);
        levels.rotate_left(usize::from(step) % count.max(1));
        levels
    });
}

/// 唱片標籤佔直徑的比例，取略大於實際的值。
const LABEL_SHARE: f32 = 0.5;
/// 標明這張圖要用示意的封面（畫圖時忽略）。
const SAMPLE_COVER: &str = ":sample@";

fn has_cover(asset_id: &str) -> bool {
    asset_id.starts_with("vinyl") || asset_id.starts_with("cover")
}

/// 示意的頻譜：低音較高、往高音漸低。
fn sample_levels(count: usize) -> Vec<u8> {
    (0..count)
        .map(|i| {
            #[allow(clippy::cast_precision_loss)]
            let (at, share) = (i as f32, i as f32 / count.max(1) as f32);
            let wave = 0.5 + 0.3 * (at * 0.9).sin() + 0.2 * (at * 2.3 + 1.0).sin();
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let level = ((0.25 + 0.75 * wave) * (1.0 - 0.55 * share) * 99.0).clamp(4.0, 99.0) as u8;
            level
        })
        .collect()
}

/// [`dress_sample`] 標明要用的示意封面；使用者正在播放的內容預覽時沒有封面，不拿示意的充當。
pub fn sample_cover(nodes: &[FlatUiNode]) -> Option<Arc<PhotoImage>> {
    shows_sample_cover(nodes)
        .then(|| sample_photos().get(1).cloned())
        .flatten()
}

/// 節點裡有示意的封面。
pub fn shows_sample_cover(nodes: &[FlatUiNode]) -> bool {
    nodes.iter().any(|node| {
        matches!(&node.kind, FlatNodeKind::Image { asset_id, .. }
            if has_cover(asset_id) && asset_id.contains(SAMPLE_COVER))
    })
}

/// 這張卡片要用的封面。
pub fn cover(widget: &ActiveWidget) -> Option<Arc<PhotoImage>> {
    look_of(widget)?;
    HOST.with_borrow(|host| host.cover.clone())
}

/// 自上次詢問以來是否轉動或跳動過（只需要重畫，不必呼叫小工具）。
pub fn take_moved(widget: &ActiveWidget) -> bool {
    HOST.with_borrow_mut(|host| !host.moved.is_empty() && host.moved.remove(widget.id()))
}

/// 下一次需要醒來的時間。
pub fn next_due(paused: bool) -> Option<Instant> {
    HOST.with_borrow_mut(|host| {
        if paused {
            // 隱藏、鎖定、睡眠或全螢幕：不再讀聲音
            host.capture = None;
            return None;
        }
        host.due
    })
}

/// 處理 `lyrics/pick-folder`；不是歌詞動作時回傳 `false`。
///
/// 只能在 `execute_host_actions` 完成權限與觸發條件（使用者點擊）檢查後呼叫。
pub fn handle(widget: &ActiveWidget, action_path: &str) -> bool {
    if action_path.trim() != "lyrics/pick-folder" {
        return false;
    }
    if is_media(widget) {
        HOST.with_borrow_mut(|host| host.pick_folder(widget));
    } else {
        tracing::warn!("歌詞資料夾目前只開放給內建的媒體小工具，已拒絕");
    }
    true
}

/// 主迴圈每一輪呼叫（桌面未暫停時）。
pub fn step(widgets: &mut [ActiveWidget], configs_dir: &Path, resources: &mut PaintResourceCache) {
    let had_cover = HOST.with_borrow(|host| host.cover.is_some());
    advance(widgets, configs_dir);
    if had_cover && HOST.with_borrow(|host| host.cover.is_none()) {
        // 沒有封面了：畫面上那份點陣圖也不留著
        resources.trim_photos();
    }
}

fn advance(widgets: &mut [ActiveWidget], configs_dir: &Path) {
    HOST.with_borrow_mut(|host| {
        let wanted = widgets.iter().any(|w| look_of(w).is_some());
        if !wanted && !host.busy && !host.picking {
            return;
        }
        host.busy = wanted;
        host.collect(widgets, configs_dir);
        if !wanted {
            want_cover(false);
            host.forget();
            return;
        }
        host.run(widgets, &live_media(), Instant::now());
    });
}

impl Host {
    /// 桌面上已經沒有這些卡片：放掉封面與聲音。回覆的管道留著，選資料夾的視窗可能還開著。
    fn forget(&mut self) {
        self.turned_at = None;
        self.capture = None;
        self.drawn_at = None;
        self.levels.clear();
        self.cover_source = None;
        self.cover_px = 0;
        self.cover = None;
        self.song = None;
        self.moved.clear();
        self.due = None;
    }

    fn drawn(&self, count: usize) -> Vec<u8> {
        self.levels
            .iter()
            .find(|levels| levels.len() == count)
            .cloned()
            .unwrap_or_else(|| vec![0; count])
    }

    fn run(&mut self, widgets: &mut [ActiveWidget], live: &LiveMedia, now: Instant) {
        let shows = |look: Look| {
            widgets
                .iter()
                .any(|w| look_of(w) == Some(look) && visible(w))
        };
        let (vinyl, spectrum) = (shows(Look::Vinyl), shows(Look::Spectrum));
        // 被全螢幕蓋住時留著已經解碼的封面，回來時不必重來一次
        want_cover(true);
        self.watch_cover(widgets, live);

        let still = system_prefs::reduce_motion() || system_prefs::plain_motion();
        let (spin, listen) = moving([vinyl, spectrum], live.playing && !still);
        let turned = spin && due(self.turned_at, TURN_TIME, now);
        if turned {
            self.turn = (self.turn + TURN).fract();
            self.turned_at = Some(now);
        }
        if !spin {
            self.turned_at = None;
        }

        if listen && self.capture.is_none() {
            self.capture = SpectrumCapture::start();
            self.drawn_at = Some(now);
        } else if !listen {
            self.capture = None;
        }
        let jumped = listen && due(self.drawn_at, FRAME_TIME, now);
        if jumped {
            self.drawn_at = Some(now);
        }
        // 停下來時所有直條縮成點
        let rest = !listen && self.levels.iter().flatten().any(|level| *level > 0);
        if jumped || rest {
            self.refresh_levels(widgets);
        }
        if turned || jumped || rest {
            let animated =
                |w: &ActiveWidget| matches!(look_of(w), Some(Look::Vinyl | Look::Spectrum));
            for widget in widgets.iter_mut().filter(|w| animated(w)) {
                let (turn, levels) = (self.turn, &self.levels);
                let moved = fill(&mut widget.last_nodes, turn, |count| {
                    levels
                        .iter()
                        .find(|l| l.len() == count)
                        .cloned()
                        .unwrap_or_else(|| vec![0; count])
                });
                if moved {
                    self.moved.insert(widget.id().to_string());
                }
            }
        }
        let next_line = self.step_lyrics(widgets, live, now);
        self.due = [
            spin.then(|| self.turned_at.unwrap_or(now) + TURN_TIME),
            listen.then(|| self.drawn_at.unwrap_or(now) + FRAME_TIME),
            next_line,
        ]
        .into_iter()
        .flatten()
        .min();
    }

    /// 依畫面上用到的條數重新計算高度。
    fn refresh_levels(&mut self, widgets: &[ActiveWidget]) {
        let mut counts: Vec<usize> = widgets
            .iter()
            .filter(|w| look_of(w) == Some(Look::Spectrum))
            .flat_map(|w| &w.last_nodes)
            .filter_map(|node| match &node.kind {
                FlatNodeKind::Image { asset_id, .. } => bar_count(asset_id),
                _ => None,
            })
            .collect();
        counts.sort_unstable();
        counts.dedup();
        self.levels = counts
            .into_iter()
            .map(|count| {
                let old = self.drawn(count);
                match &self.capture {
                    Some(capture) => settle(&old, &capture.levels(count)),
                    None => vec![0; count],
                }
            })
            .collect();
    }

    /// 換了封面，或出現更大的卡片：在背景解碼成最大那一格的大小。
    fn watch_cover(&mut self, widgets: &[ActiveWidget], live: &LiveMedia) {
        let same = match (&self.cover_source, &live.cover) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        if !same {
            self.cover_source.clone_from(&live.cover);
            self.cover_px = 0;
        }
        let Some(bytes) = self.cover_source.clone() else {
            if self.cover.take().is_some() {
                self.repaint_covers(widgets);
            }
            return;
        };
        let side = widgets
            .iter()
            .filter(|w| look_of(w).is_some() && visible(w))
            .map(|w| cover_side(&w.last_nodes, w.window.dpi_scale()))
            .max()
            .unwrap_or(0);
        if side <= self.cover_px {
            return;
        }
        self.cover_px = side;
        // 解碼完成前照舊顯示上一張，不閃一下音符
        self.spawn("deskkit-cover", move || {
            let image = PhotoDecoder::new()
                .and_then(|d| d.decode_bytes(&bytes, (side, side)).ok())
                .map(|photo| Arc::new(photo.image));
            Reply::Cover(bytes, image)
        });
    }

    /// 封面換了：只重畫有封面的卡片。
    fn repaint_covers(&mut self, widgets: &[ActiveWidget]) {
        for widget in widgets.iter().filter(|w| look_of(w).is_some()) {
            if cover_side(&widget.last_nodes, 1.0) > 0 {
                self.moved.insert(widget.id().to_string());
            }
        }
    }

    fn spawn(&self, name: &str, work: impl FnOnce() -> Reply + Send + 'static) {
        let (reply_to, ui_thread) = (self.reply_to.clone(), current_thread_id());
        let spawned = std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                let _ = reply_to.send(work());
                wake_thread(ui_thread);
            });
        if let Err(err) = spawned {
            tracing::warn!(%err, "媒體卡片的背景工作無法開始");
        }
    }

    fn collect(&mut self, widgets: &mut [ActiveWidget], configs_dir: &Path) {
        while let Ok(reply) = self.replies.try_recv() {
            match reply {
                Reply::Cover(source, image) => {
                    // 解碼期間又換了一首：這張已經過時
                    let current = self.cover_source.as_ref();
                    if current.is_some_and(|current| Arc::ptr_eq(current, &source)) {
                        self.cover = image;
                        self.repaint_covers(widgets);
                    }
                }
                Reply::Lyrics(search, lines) => {
                    if let Some((wanted, found)) = &mut self.song {
                        if *wanted == search {
                            *found = Found::Ready(lines, Instant::now());
                        }
                    }
                }
                Reply::Picked { key, folder } => {
                    self.picking = false;
                    let widget = widgets.iter_mut().find(|w| w.id() == key);
                    if let (Some(widget), Some(folder)) = (widget, folder) {
                        let _ = album_host::store_folder(widget, FOLDER_KEY, &folder, configs_dir);
                    }
                }
            }
        }
    }

    /// 更新每張歌詞卡片的內容，並回傳下一行的時間。
    fn step_lyrics(
        &mut self,
        widgets: &mut [ActiveWidget],
        live: &LiveMedia,
        now: Instant,
    ) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        for widget in widgets
            .iter_mut()
            .filter(|w| look_of(w) == Some(Look::Lyrics))
        {
            // 太窄放不下歌詞的尺寸不找
            if !visible(widget) || widget.size == WidgetSize::Narrow1x2 {
                continue;
            }
            let folder = widget
                .config_values
                .get(FOLDER_KEY)
                .map(|f| f.trim())
                .filter(|f| !f.is_empty())
                .map(PathBuf::from);
            let state = match folder {
                None => "pick;-1;".to_string(),
                Some(_) if live.title.is_empty() => "idle;-1;".to_string(),
                Some(folder) => {
                    self.look_for(
                        Search {
                            folder,
                            title: live.title.clone(),
                            artist: live.artist.clone(),
                        },
                        now,
                    );
                    let lines = match &self.song {
                        Some((_, Found::Ready(lines, _))) => Some(lines.as_slice()),
                        _ => None,
                    };
                    let (state, due) = describe(lines, live, now);
                    next = [next, due].into_iter().flatten().min();
                    state
                }
            };
            if widget
                .sandbox
                .push_host_state(&format!("{STATE_KEY}={state}"))
                .unwrap_or(false)
            {
                widget.dirty = true;
            }
        }
        next
    }

    /// 換歌或換資料夾時在背景重新找；同一首歌找不到時隔一陣子才再找。
    fn look_for(&mut self, search: Search, now: Instant) {
        if let Some((old, found)) = &self.song {
            let settled = match found {
                Found::Looking => true,
                Found::Ready(lines, at) => {
                    !lines.is_empty() || now.saturating_duration_since(*at) < LOOK_AGAIN
                }
            };
            if *old == search && settled {
                return;
            }
        }
        self.song = Some((search.clone(), Found::Looking));
        self.spawn("deskkit-lyrics", move || {
            let lines = lyrics::find(&search.folder, &search.title, &search.artist);
            Reply::Lyrics(search, lines)
        });
    }

    /// 在自己的執行緒上開啟資料夾選擇視窗；桌面照常更新。
    fn pick_folder(&mut self, widget: &ActiveWidget) {
        if self.picking {
            return;
        }
        self.picking = true;
        let key = widget.id().to_string();
        let owner = widget.window.hwnd().0 as isize;
        self.spawn("deskkit-lyrics-pick", move || Reply::Picked {
            key,
            folder: pick_folder_dialog_owned(ui_copy::LAUNCHER_PICK_FOLDER_TITLE, owner),
        });
    }
}

/// 唱片要不要轉、要不要讀聲音畫頻譜：看不見、沒在播放、省電模式或使用者關閉動畫時都停下來。
const fn moving([vinyl, spectrum]: [bool; 2], run: bool) -> (bool, bool) {
    (vinyl && run, spectrum && run)
}

/// 距離上一次夠久了。
fn due(last: Option<Instant>, every: Duration, now: Instant) -> bool {
    last.is_none_or(|last| now >= last + every)
}

/// 立即升高、慢慢降低。
fn settle(old: &[u8], new: &[u8]) -> Vec<u8> {
    new.iter()
        .enumerate()
        .map(|(at, level)| {
            let floor = old.get(at).copied().unwrap_or(0).saturating_sub(FALL);
            (*level).max(floor)
        })
        .collect()
}

/// 傳給卡片的歌詞狀態與下一行的時間。
fn describe(lines: Option<&[Line]>, live: &LiveMedia, now: Instant) -> (String, Option<Instant>) {
    let Some(lines) = lines else {
        return ("wait;-1;".to_string(), None);
    };
    if lines.is_empty() {
        return ("none;-1;".to_string(), None);
    }
    let Some(position) = live.position_at(now) else {
        return (format!("still;{}", lyrics::window(lines, None)), None);
    };
    let at = lyrics::current(lines, position);
    let next = lines
        .get(at.map_or(0, |at| at + 1))
        .and_then(|line| live.time_until(line.at.saturating_sub(position)))
        .map(|wait| now + wait + Duration::from_millis(5));
    (format!("ok;{}", lyrics::window(lines, at)), next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(asset: &str) -> FlatUiNode {
        deskkit_common::UiNode::Image {
            asset_id: asset.to_string(),
            corner_radius: 0.0,
        }
        .to_flat_nodes()
        .remove(0)
    }

    fn asset(node: &FlatUiNode) -> &str {
        match &node.kind {
            FlatNodeKind::Image { asset_id, .. } => asset_id,
            _ => "",
        }
    }

    #[test]
    fn only_the_moving_pictures_are_filled_in() {
        let mut nodes = vec![image("vinyl@88"), image("bars:3@30x20"), image("cover@64")];
        assert!(fill(&mut nodes, 0.5, |n| vec![7; n]));
        assert_eq!(asset(&nodes[0]), "vinyl:0.500@88");
        assert_eq!(asset(&nodes[1]), "bars:3:7.7.7@30x20");
        assert_eq!(asset(&nodes[2]), "cover@64");
        // 同樣的內容不算改變，不會重畫
        assert!(!fill(&mut nodes, 0.5, |n| vec![7; n]));
    }

    #[test]
    fn covers_are_decoded_at_the_largest_size_on_screen() {
        let nodes = [
            image("cover@72"),
            image("icon:music@200"),
            image("cover@44"),
        ];
        assert_eq!(cover_side(&nodes, 1.0), 72);
        assert_eq!(cover_side(&nodes, 1.5), 108);
        assert_eq!(cover_side(&[image("vinyl:0.250@176")], 1.0), 88);
        assert_eq!(cover_side(&[image("cover@160")], 4.0), MAX_COVER_PX);
        // 沒有曲目的卡片不解碼
        assert_eq!(cover_side(&[image("icon:music:secondary@72")], 2.0), 0);
    }

    #[test]
    fn nothing_moves_when_hidden_paused_or_saving_power() {
        assert_eq!(moving([true, true], true), (true, true));
        assert_eq!(moving([false, false], true), (false, false));
        assert_eq!(moving([true, true], false), (false, false));
    }

    #[test]
    fn bars_rise_at_once_and_fall_slowly() {
        assert_eq!(settle(&[80, 10], &[20, 60]), vec![64, 60]);
        assert_eq!(settle(&[], &[5]), vec![5]);
        assert_eq!(settle(&[10], &[0]), vec![0]);
    }

    #[test]
    fn the_next_wake_is_exactly_the_next_line() {
        let lines = lyrics::parse("[00:01.00]a\n[00:05.00]b");
        let now = Instant::now();
        let mut live = LiveMedia {
            title: "t".to_string(),
            playing: true,
            position: Some((Duration::from_secs(2), now)),
            rate_permille: 1_000,
            ..LiveMedia::default()
        };
        let (state, next) = describe(Some(&lines), &live, now);
        assert_eq!(state, "ok;0;a\u{1f}b");
        assert_eq!(next, Some(now + Duration::from_millis(3_005)));
        // 兩倍速：等一半的時間
        live.rate_permille = 2_000;
        let (_, next) = describe(Some(&lines), &live, now);
        assert_eq!(next, Some(now + Duration::from_millis(1_505)));
        // 暫停與最後一行之後都不再醒來
        live.playing = false;
        assert_eq!(describe(Some(&lines), &live, now).1, None);
        live.playing = true;
        live.position = Some((Duration::from_secs(9), now));
        assert_eq!(describe(Some(&lines), &live, now).1, None);
        live.position = None;
        assert_eq!(
            describe(Some(&lines), &live, now),
            ("still;-1;a\u{1f}b".to_string(), None)
        );
        assert_eq!(describe(None, &live, now).0, "wait;-1;");
        assert_eq!(describe(Some(&[]), &live, now).0, "none;-1;");
    }
}
