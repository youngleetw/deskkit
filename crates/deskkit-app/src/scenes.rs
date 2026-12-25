//! 情境與版面匯出／匯入的宿主端（`R-27` / C6）。
//!
//! - **擷取**（[`capture_desktop`]）：目前的桌面（位置以滑移終點計）與每個實例的非機密設定。
//!   桌面上的實例用記憶體中的設定；其他實例以 `cipher = None` 讀設定檔，明文機密從不進入記憶體。
//! - **切換**：擷取一次目前的桌面（寫回作用中的情境，也是規劃的依據），以 [`plan_switch`] 與
//!   [`layout_bundle::remap_content_with`] 決定保留、加入與設定寫入，再分段套用（[`apply`]）：
//!   設定在背景執行緒合併寫入，保留的卡片直接套用合併後的值並以彈簧滑移到新位置，被移除的
//!   淡出，新加入的每格建立兩張並淡入，版面最後只存一次檔。全部在一般的影格迴圈中進行（沒有
//!   巢狀訊息迴圈、沒有 sleep）。連點時只保留最後一個目標（[`SceneSwitchQueue`]）。
//! - **匯出／匯入**：檔案讀寫在背景執行緒（[`BackgroundTask`]）；匯入以視窗內工作表確認，
//!   「取代目前的桌面」前保留版面與被改寫的設定檔原始內容，「復原」逐位元組還原。
//! - 情境檔與設定的寫入由單一背景寫入執行緒處理（[`writer`]），結束時同步等待寫完。
//! - 給管理中心的訊息只送一次、逾時不送；「復原」刪除與匯入在 [`UNDO_REMOVAL_WINDOW`] 後失效，
//!   匯入的復原在桌面又被變更後也失效。

#![forbid(unsafe_code)]

use std::hash::{DefaultHasher, Hash, Hasher};
use std::thread::JoinHandle;

#[path = "scenes_apply.rs"]
mod apply;
#[path = "scenes_writer.rs"]
mod writer;

use deskkit_common::{package_of, ui_copy};
use deskkit_desktop::layout_bundle::{
    self, BUNDLE_EXTENSION, BundleAppearance, BundleError, CapturedInstance, LayoutBundle,
    RemapPlan, SceneContent, TargetMonitor,
};
use deskkit_desktop::scene_store::{self, Scene, SceneError, SceneFile};
use deskkit_render::{
    ManagerImportChoice, ManagerImportPrompt, ManagerSceneCommand, ManagerSceneMessage,
    ManagerSceneRow, ManagerScenesView, UNDO_REMOVAL_WINDOW,
};

use apply::{ApplyKind, ApplyRequest, PendingApply};
use writer::SceneWriter;

use super::*;
use crate::stack_ops::StackOps;

/// 版面變更後多久擷取一次作用中的情境（連續拖移只擷取一次）。
const AUTOSAVE_DELAY: Duration = Duration::from_secs(2);
/// 有進行中的工作時多久檢查一次（垂直同步推進的第一秒之後）。
pub(super) const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(1);
/// 結束時等待情境檔寫完的上限。
const FLUSH_TIMEOUT: Duration = Duration::from_secs(3);
/// 切換時被移除的卡片淡出的上限：到期一律銷毀（即使沒有畫格推進淡出）。
const RETIRE_TIMEOUT: Duration = Duration::from_millis(450);
/// 一般訊息（橫幅）在管理中心沒開時保留多久：之後才開啟不再重播舊訊息。
const BANNER_TTL: Duration = Duration::from_secs(6);

// ───────────────────────────── 純計算 ─────────────────────────────

/// 切換情境的計畫（純計算；位置由 [`layout_bundle::remap_content_with`] 決定）。
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct SwitchPlan {
    /// 兩邊都有、尺寸相同的實例：卡片保留（不重新載入），滑移到新位置
    pub keep_moves: Vec<String>,
    /// 只有目標有的實例（或尺寸不同）：建立後淡入。目前有、目標沒有的由版面差異決定移除
    pub add: Vec<String>,
    /// 要合併寫入的非機密設定（只列出與目前不同的實例）
    pub config_writes: Vec<(String, BTreeMap<String, String>)>,
}

/// 規劃從 `current` 切換到 `target`；`installed` 為套件是否已安裝（未安裝的實例不加入、不寫設定）。
pub(super) fn plan_switch(
    current: &SceneContent,
    target: &SceneContent,
    installed: &dyn Fn(&str) -> bool,
) -> SwitchPlan {
    let mut plan = SwitchPlan::default();
    for inst in &target.instances {
        if !installed(&inst.key) {
            continue;
        }
        let now = current.instance(&inst.key);
        if now.is_some_and(|c| c.size == inst.size) {
            plan.keep_moves.push(inst.key.clone());
        } else {
            plan.add.push(inst.key.clone());
        }
        if !inst.config.is_empty() && now.is_none_or(|c| c.config != inst.config) {
            plan.config_writes
                .push((inst.key.clone(), inst.config.clone()));
        }
    }
    plan
}

/// 合併情境的設定到目前的設定：只覆寫非機密的鍵，目前的密碼與帳號連線一律保留。
pub(super) fn merge_scene_config(
    existing: &BTreeMap<String, String>,
    incoming: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut merged = existing.clone();
    for (key, value) in incoming {
        if layout_bundle::is_exportable_config_entry(key, value) {
            merged.insert(key.clone(), value.clone());
        }
    }
    merged
}

/// 把內容寫入版面（純計算）：啟用清單、尺寸、外觀覆寫、堆疊與這個螢幕組合的位置。
/// 回傳是否還原了被移除的內建小工具（需要重新探索套件）。
pub(super) fn apply_content_to_layout(
    persisted: &mut PersistedLayout,
    monitor_fp: &str,
    target: &SceneContent,
    remap: &RemapPlan,
) -> bool {
    persisted.enabled_widgets = target.instances.iter().map(|i| i.key.clone()).collect();
    for inst in &target.instances {
        persisted.widget_sizes.insert(inst.key.clone(), inst.size);
        match inst.tone {
            Some(tone) => {
                persisted.widget_tones.insert(inst.key.clone(), tone);
            }
            None => {
                persisted.widget_tones.remove(&inst.key);
            }
        }
        match &inst.font {
            Some(font) => {
                persisted
                    .widget_fonts
                    .insert(inst.key.clone(), font.clone());
            }
            None => {
                persisted.widget_fonts.remove(&inst.key);
            }
        }
        if let Some(cat) = inst
            .category
            .as_deref()
            .filter(|c| layout_bundle::category_exists(c, &persisted.custom_categories))
        {
            persisted
                .widget_categories
                .insert(package_of(&inst.key).to_string(), cat.to_string());
        }
    }
    persisted.smart_stacks.clone_from(&target.stacks);
    persisted
        .monitor_layouts
        .insert(monitor_fp.to_string(), remap.placed.clone());
    // 情境裡有、但使用者移除過的內建小工具：還原（檔案隨主程式發行，一直都在）
    let before = persisted.removed_bundled.len();
    persisted.removed_bundled.retain(|id| {
        !target
            .instances
            .iter()
            .any(|i| package_of(&i.key) == id.as_str())
    });
    before != persisted.removed_bundled.len()
}

/// 情境切換佇列：只保留一個待切換的目標，最後一次點選的優先。
#[derive(Debug, Default)]
pub(super) struct SceneSwitchQueue {
    pending: Option<String>,
}

impl SceneSwitchQueue {
    /// 要求切換到 `id`（取代尚未執行的要求）。
    pub(super) fn request(&mut self, id: &str) {
        self.pending = Some(id.to_string());
    }

    /// 桌面靜止時取出待切換的目標。
    pub(super) fn take_ready(&mut self, settled: bool) -> Option<String> {
        if settled { self.pending.take() } else { None }
    }

    /// 有待切換的目標。
    pub(super) const fn has_pending(&self) -> bool {
        self.pending.is_some()
    }
}

/// 匯出的預設檔名（`DeskKit 版面 YYYY-MM-DD.deskkitlayout`，本機日期）。
pub(super) fn default_export_file_name(unix_secs: i64, utc_offset_min: i32) -> String {
    let local = unix_secs + i64::from(utc_offset_min) * 60;
    let (y, m, d) = civil_from_days(local.div_euclid(86_400));
    ui_copy::LAYOUT_DEFAULT_FILE_NAME.replace("{date}", &format!("{y:04}-{m:02}-{d:02}"))
}

/// 自 1970-01-01 起的天數 → 西元年月日（Howard Hinnant 的公曆演算法）。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        y,
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

/// 版面中與情境有關的部分的摘要（有變更時才重新擷取）。
fn layout_digest(persisted: &PersistedLayout, monitor_fp: &str) -> u64 {
    let mut h = DefaultHasher::new();
    persisted.enabled_widgets.hash(&mut h);
    let mut sizes: Vec<_> = persisted.widget_sizes.iter().collect();
    sizes.sort_by(|a, b| a.0.cmp(b.0));
    sizes.hash(&mut h);
    let mut tones: Vec<_> = persisted.widget_tones.iter().collect();
    tones.sort_by(|a, b| a.0.cmp(b.0));
    tones.hash(&mut h);
    let mut fonts: Vec<_> = persisted.widget_fonts.iter().collect();
    fonts.sort();
    fonts.hash(&mut h);
    for s in &persisted.smart_stacks {
        (&s.stack_id, &s.widget_ids, s.active_index, s.auto_rotate).hash(&mut h);
    }
    if let Some(list) = persisted.monitor_layouts.get(monitor_fp) {
        let mut list: Vec<_> = list
            .iter()
            .map(|p| (&p.stem, p.size, &p.monitor_device, p.grid_col, p.grid_row))
            .collect();
        list.sort_by(|a, b| a.0.cmp(b.0));
        list.hash(&mut h);
    }
    h.finish()
}

// ───────────────────────────── 宿主端 ─────────────────────────────

/// 目前的螢幕（版面對應用；不含任何 Win32 型別）。
pub(super) fn target_monitors(monitors: &[MonitorDescriptor]) -> Vec<TargetMonitor> {
    monitors
        .iter()
        .map(|m| {
            TargetMonitor::new(
                m.device_name.clone(),
                m.is_primary,
                m.work_area,
                grid_for(m),
            )
        })
        .collect()
}

/// 擷取目前桌面需要的狀態。
pub(super) struct CaptureEnv<'a> {
    pub persisted: &'a PersistedLayout,
    pub monitor_fp: &'a str,
    pub monitors: &'a [MonitorDescriptor],
    pub widgets: &'a [ActiveWidget],
    pub registry: &'a PackageRegistry,
    pub configs_dir: &'a Path,
}

/// 擷取目前的桌面（呼叫端須先把目前位置寫進記憶體中的版面，見 `update_widget_placements`）。
pub(super) fn capture_desktop(
    env: &CaptureEnv<'_>,
    previous: Option<&SceneContent>,
) -> SceneContent {
    let lookup = |key: &str| -> Option<CapturedInstance> {
        let pkg = env.registry.get(package_of(key))?;
        let storage = deskkit_common::InstanceKey::parse(key)?.storage_name();
        let declared: BTreeSet<String> =
            pkg.manifest.config.iter().map(|f| f.key.clone()).collect();
        let config = env.widgets.iter().find(|w| w.id() == key).map_or_else(
            // 以 `cipher = None` 讀取：DPAPI 密文不解密，明文機密不進入記憶體（之後再一併去掉）
            || load_instance_config_state(env.configs_dir, &pkg.manifest, &storage, None).values,
            |w| w.config_values.clone(),
        );
        let (config, _) = layout_bundle::exportable_config(&config, Some(&declared));
        Some(CapturedInstance {
            package_version: pkg.version().to_string(),
            name: pkg.manifest.widget.name.clone(),
            default_size: pkg.manifest.widget.default_size,
            config,
            local_keys: host_only_keys(&pkg.manifest),
        })
    };
    layout_bundle::capture_content(
        env.persisted,
        env.monitor_fp,
        &target_monitors(env.monitors),
        &lookup,
        previous,
    )
    .0
}

/// Manifest 宣告為 `host_only` 的鍵：值只屬於這台電腦。
pub(super) fn host_only_keys(manifest: &WidgetManifest) -> BTreeSet<String> {
    let fields = manifest.config.iter().filter(|f| f.host_only);
    fields.map(|f| f.key.clone()).collect()
}

/// 設定檔的路徑（與 `deskkit_common::widget_config` 相同的規則：儲存名稱 + `.toml`）。
fn config_file_path(configs_dir: &Path, storage: &str) -> PathBuf {
    configs_dir.join(format!("{storage}.toml"))
}

/// 被改寫的設定檔與它們原本的內容（不存在為 `None`），「復原」逐位元組還原。
type ConfigSnapshots = Vec<(PathBuf, Option<Vec<u8>>)>;

/// 匯入前的狀態（「復原」用，只留在記憶體中）。
struct ImportUndo {
    layout: PersistedLayout,
    configs: ConfigSnapshots,
    active: Option<String>,
    /// 到期後不能再復原（與管理中心的「復原」膠囊同一個時間窗）
    until: Instant,
    /// 匯入完成時的版面摘要：桌面之後又變了就不能再復原（否則會連那些變更一起還原）
    digest: u64,
}

/// 剛刪除的情境（「復原」用）。
struct DeletedScene {
    index: usize,
    scene: Scene,
    /// 刪除的是作用中的情境：復原時一併恢復
    was_active: bool,
    until: Instant,
}

/// 進行中的套用對作用中情境的改變：套用期間情境檔的作用中情境是空的，完成（版面存檔）後才寫入。
struct Applying {
    /// 完成後的作用中情境
    commit: Option<String>,
    /// 開始前的作用中情境（版面還沒改就結束時恢復）
    previous: Option<String>,
}

/// 給管理中心的訊息（只送一次；逾時不送，之後才開啟的管理中心不會重播舊訊息）。
struct PostedMessage {
    seq: u64,
    message: ManagerSceneMessage,
    posted: Instant,
}

impl PostedMessage {
    fn expired(&self, now: Instant) -> bool {
        let ttl = match self.message {
            ManagerSceneMessage::Banner(_) => BANNER_TTL,
            ManagerSceneMessage::Deleted { .. } | ManagerSceneMessage::Imported { .. } => {
                UNDO_REMOVAL_WINDOW
            }
        };
        now.saturating_duration_since(self.posted) >= ttl
    }
}

/// 背景的檔案工作。
enum SceneTask {
    Export(BackgroundTask<io::Result<()>>),
    Import(BackgroundTask<Result<(LayoutBundle, layout_bundle::StrippedSettings), BundleError>>),
}

/// 等待確認的匯入。
struct PendingImport {
    id: u64,
    bundle: LayoutBundle,
    /// 工作表上確認前要知道的事（會移除、尚未安裝、放不下）
    details: Vec<String>,
}

/// 尚未安裝的小工具：最多列出 3 個名稱，以「、」分隔；更多時改說「…等 N 個」。
pub(super) fn missing_sentence(names: &[String]) -> String {
    let shown: Vec<&str> = names.iter().take(3).map(String::as_str).collect();
    let template = if names.len() <= 3 {
        ui_copy::LAYOUT_MISSING_FEW
    } else {
        ui_copy::LAYOUT_MISSING_MANY
    };
    template
        .replace("{count}", &names.len().to_string())
        .replace("{names}", &shown.join(ui_copy::NAME_LIST_SEPARATOR))
}

/// 一次套用的結果。
#[derive(Debug, Default)]
struct ApplyReport {
    /// 套件尚未安裝的小工具名稱（同一個套件只列一次）
    missing: Vec<String>,
    /// 放不下的實例數
    unplaced: usize,
}

impl ApplyReport {
    /// 給使用者看的補充說明（沒有時為空字串）。
    fn detail(&self) -> String {
        let mut text = String::new();
        if !self.missing.is_empty() {
            text.push_str(&missing_sentence(&self.missing));
        }
        if self.unplaced > 0 {
            text.push_str(&ui_copy::LAYOUT_UNPLACED.replace("{count}", &self.unplaced.to_string()));
        }
        text
    }
}

/// 情境、匯出與匯入的宿主狀態。
pub(super) struct SceneHost {
    file: SceneFile,
    path: PathBuf,
    writer: SceneWriter,
    queue: SceneSwitchQueue,
    /// 待切換的目標來自系統匣（結果以通知回報）
    switch_from_tray: bool,
    /// 上一次擷取時的版面摘要
    digest: Option<u64>,
    /// 上一次看過的版面存檔次數（沒有新的存檔就不重算摘要）
    seen_generation: u64,
    /// 版面變更後的擷取時間
    capture_due: Option<Instant>,
    /// 管理中心清單版本
    revision: u64,
    /// 待送出的訊息
    message: Option<PostedMessage>,
    message_seq: u64,
    /// 剛刪除的情境（「復原」）
    deleted: Option<DeletedScene>,
    /// 匯入前的狀態（「復原」）
    import_undo: Option<ImportUndo>,
    /// 背景檔案工作
    task: Option<SceneTask>,
    /// 等待確認的匯入
    pending_import: Option<PendingImport>,
    import_seq: u64,
    /// 管理中心與系統匣的操作（下一輪維護時處理；`true` 為來自系統匣）
    commands: Vec<(ManagerSceneCommand, bool)>,
    /// 桌面被情境切換、匯入或復原改寫的次數（管理中心據此重新整理小工具清單）
    desktop_revision: u64,
    /// 切換後被移除、正在淡出的卡片（只繪製，不再呼叫小工具；淡出完或到期後銷毀）
    retiring: Vec<ActiveWidget>,
    /// `retiring` 的銷毀期限
    retire_until: Option<Instant>,
    /// 進行中的分段套用
    pending: Option<PendingApply>,
    /// 從系統匣操作的結果（主迴圈以系統匣通知顯示）
    tray_notice: Option<String>,
    /// 進行中的套用完成後的作用中情境
    applying: Option<Applying>,
    /// 套用中曾為結束寫過情境檔：繼續套用時改回「套用中」（作用中情境為空）
    resave_applying: bool,
}

impl SceneHost {
    /// 讀取 `data_dir` 裡的情境檔（損毀時為空）。
    pub(super) fn load_from(data_dir: &Path) -> Self {
        let path = data_dir.join("scenes.json");
        Self::with_file(scene_store::load_scenes(&path), path)
    }

    fn with_file(file: SceneFile, path: PathBuf) -> Self {
        Self {
            file,
            path,
            writer: SceneWriter::default(),
            queue: SceneSwitchQueue::default(),
            switch_from_tray: false,
            digest: None,
            seen_generation: 0,
            capture_due: None,
            revision: 1,
            message: None,
            message_seq: 0,
            deleted: None,
            import_undo: None,
            task: None,
            pending_import: None,
            import_seq: 0,
            commands: Vec::new(),
            desktop_revision: 0,
            retiring: Vec::new(),
            retire_until: None,
            pending: None,
            tray_notice: None,
            applying: None,
            resave_applying: false,
        }
    }

    /// 任何情境用到的實例鍵：啟動時清除「已移除的額外實例」不可刪掉它們的設定與資料。
    pub(super) fn keep_keys(&self, enabled: &[String]) -> Vec<String> {
        let mut keys = enabled.to_vec();
        for scene in &self.file.scenes {
            for inst in &scene.content.instances {
                if !keys.contains(&inst.key) {
                    keys.push(inst.key.clone());
                }
            }
        }
        keys
    }

    /// 情境清單的版本（任何變更後遞增）。
    pub(super) const fn revision(&self) -> u64 {
        self.revision
    }

    /// 系統匣子選單：情境名稱與作用中的索引。
    pub(super) fn tray_items(&self) -> (Vec<String>, Option<usize>) {
        let names = self.file.scenes.iter().map(|s| s.name.clone()).collect();
        let active = self
            .shown_active()
            .and_then(|id| self.file.scenes.iter().position(|s| s.id == id));
        (names, active)
    }

    /// 顯示為作用中的情境（套用進行中時為目標）。
    fn shown_active(&self) -> Option<&str> {
        match &self.applying {
            Some(applying) => applying.commit.as_deref(),
            None => self.file.active.as_deref(),
        }
    }

    /// 套用開始：情境檔的作用中情境先清空並寫檔。中途當機時，重新啟動後的桌面（舊的版面）
    /// 不屬於任何情境，自動擷取不會把它寫進目標情境。
    fn begin_applying(&mut self, commit: Option<String>) {
        let previous = self.file.active.take();
        self.applying = Some(Applying { commit, previous });
        self.save();
    }

    /// 套用完成（版面已存檔）：寫入作用中的情境。期間被刪除的不再指向它。
    fn commit_applying(&mut self) {
        self.resave_applying = false;
        if let Some(applying) = self.applying.take() {
            self.file.active = restorable_active(&self.file, applying.commit);
            self.save();
        }
    }

    /// 套用到一半就結束：結束時存的版面若已是目標的，作用中情境為目標，否則恢復原本的。
    fn abandon_applying(&mut self, layout_changed: bool) {
        self.resave_applying = false;
        if let Some(applying) = self.applying.take() {
            let active = if layout_changed {
                applying.commit
            } else {
                applying.previous
            };
            self.file.active = restorable_active(&self.file, active);
            self.save();
        }
    }

    /// 系統匣「情境」子選單的第 `index` 個。
    pub(super) fn request_switch_index(&mut self, index: usize) {
        if let Some(id) = self.file.scenes.get(index).map(|s| s.id.clone()) {
            self.queue.request(&id);
            self.switch_from_tray = true;
        }
    }

    /// 暫停中（隱藏、鎖定、睡眠、全螢幕）每次喚醒的維護：套用、切換、背景工作的結果與自動擷取都等恢復後
    /// 才處理（系統匣的切換在恢復後套用）；這裡只銷毀淡出中的卡片（暫停時沒有畫格推進淡出，留著會停在
    /// 桌面上）並讓到期的「復原」失效。不呼叫小工具、不寫檔。
    pub(super) fn pause_upkeep(&mut self, now: Instant) {
        if !self.retiring.is_empty() {
            self.retiring.clear();
            self.retire_until = None;
        }
        self.expire_undos(now);
    }

    /// 下一次需要維護的時間（主迴圈的喚醒計畫，`FP-11`；暫停中不列入，見 [`Self::pause_upkeep`]）：操作、套用與背景檔案工作每秒檢查一次
    /// （前一秒的套用以垂直同步推進，見 [`Self::needs_frames`]）；版面剛存檔時立即檢查（排定自動擷取）；
    /// 其餘為擷取、淡出銷毀與「復原」的確切期限。已過期卻還沒處理（等桌面靜止）的每秒再看一次。
    pub(super) fn next_due(&self, now: Instant) -> Option<Instant> {
        if self.has_queued_work() || self.pending.is_some() || self.task.is_some() {
            return Some(now + MAINTENANCE_INTERVAL);
        }
        if deskkit_desktop::layout_store::layout_save_generation() != self.seen_generation {
            return Some(now);
        }
        [
            self.capture_due,
            self.retire_until,
            self.deleted.as_ref().map(|d| d.until),
            self.import_undo.as_ref().map(|u| u.until),
        ]
        .into_iter()
        .flatten()
        .map(|due| {
            if due > now {
                due
            } else {
                now + MAINTENANCE_INTERVAL
            }
        })
        .min()
    }

    /// 有正在淡出的卡片或要以畫格速率推進的套用（主迴圈據此以垂直同步推進畫格）。等設定寫入
    /// 超過一秒後不算（改由每秒的維護輪詢，不空轉垂直同步）。
    pub(super) fn needs_frames(&self) -> bool {
        !self.retiring.is_empty()
            || self
                .pending
                .as_ref()
                .is_some_and(PendingApply::wants_frames)
    }

    /// 推進並繪製淡出中的卡片（只用上一幀的內容，不呼叫小工具）；淡出完或到期的銷毀。
    /// 回傳是否還有卡片在淡出。
    pub(super) fn step_retiring(
        &mut self,
        gpu: &SharedGpuDevice,
        resources: &mut PaintResourceCache,
        wallpaper: Option<&WallpaperBlurCache>,
        theme: ThemeMode,
    ) -> bool {
        if self.retiring.is_empty() {
            return false;
        }
        let expired = self.retire_until.is_none_or(|due| Instant::now() >= due);
        // 只重繪上一幀的內容：沒有內容或熔斷狀態變了（繪製時會呼叫小工具）的直接銷毀
        self.retiring.retain(|w| {
            !expired
                && !w.animator.exit_finished()
                && !w.last_nodes.is_empty()
                && w.sandbox.circuit_breaker().is_open() == w.isolated_shown
        });
        if self.retiring.is_empty() {
            self.retire_until = None;
            return false;
        }
        for w in &mut self.retiring {
            w.dirty = false;
        }
        let (mut wasm_us, mut draw_us) = (Vec::new(), Vec::new());
        let _ = render_dirty_widgets(
            gpu,
            resources,
            &mut self.retiring,
            wallpaper,
            theme,
            current_unix_ms(),
            &mut wasm_us,
            &mut draw_us,
        );
        true
    }

    /// 有排隊中的操作、待切換的情境或要以畫格速率推進的套用（管理中心開啟時下一個畫格就處理）。
    pub(super) fn has_queued_work(&self) -> bool {
        !self.commands.is_empty()
            || self.queue.has_pending()
            || self
                .pending
                .as_ref()
                .is_some_and(PendingApply::wants_frames)
    }

    /// 排入一個管理中心的操作（下一輪維護時於 UI 執行緒處理）。
    pub(super) fn enqueue(&mut self, cmd: ManagerSceneCommand) {
        self.commands.push((cmd, false));
    }

    /// 排入一個系統匣的操作（結果也以系統匣通知回報）。
    pub(super) fn enqueue_from_tray(&mut self, cmd: ManagerSceneCommand) {
        self.commands.push((cmd, true));
    }

    /// 取出要以系統匣通知顯示的結果。
    pub(super) fn take_tray_notice(&mut self) -> Option<String> {
        self.tray_notice.take()
    }

    fn bump(&mut self) {
        self.revision += 1;
    }

    fn post(&mut self, message: ManagerSceneMessage) {
        self.message_seq += 1;
        self.message = Some(PostedMessage {
            seq: self.message_seq,
            message,
            posted: Instant::now(),
        });
        self.bump();
    }

    fn banner(&mut self, text: impl Into<String>) {
        self.post(ManagerSceneMessage::Banner(text.into()));
    }

    fn save(&mut self) {
        match scene_store::serialize_scenes(&self.file) {
            Ok(bytes) => self.writer.write_scenes(&self.path, bytes),
            Err(err) => save_status::record_layout_failure(&err),
        }
        self.bump();
    }

    /// 管理中心查詢：版本與 `seen` 不同時回傳最新清單。訊息只送一次，逾時的不送。
    pub(super) fn view(&mut self, seen: u64) -> Option<ManagerScenesView> {
        if seen == self.revision {
            return None;
        }
        let now = Instant::now();
        let message = self
            .message
            .take()
            .filter(|m| !m.expired(now))
            .map(|m| (m.seq, m.message));
        Some(ManagerScenesView {
            revision: self.revision,
            scenes: self
                .file
                .scenes
                .iter()
                .map(|s| ManagerSceneRow {
                    id: s.id.clone(),
                    name: s.name.clone(),
                    widget_count: s.content.instance_count(),
                    active: self.shown_active() == Some(s.id.as_str()),
                })
                .collect(),
            can_add: self.file.scenes.len() < scene_store::MAX_SCENES,
            busy: self.task.is_some() || self.pending.is_some(),
            import_prompt: self.pending_import.as_ref().map(|p| ManagerImportPrompt {
                id: p.id,
                name: if p.bundle.name.is_empty() {
                    ui_copy::SCENE_IMPORTED_DEFAULT_NAME.to_string()
                } else {
                    p.bundle.name.clone()
                },
                widget_count: p.bundle.content.instance_count(),
                details: p.details.clone(),
            }),
            message,
            desktop_revision: self.desktop_revision,
            can_undo_delete: self.deleted.is_some(),
            can_undo_import: self.import_undo.is_some(),
        })
    }

    /// 結束或登出前：擷取作用中的情境並同步寫完情境檔。套用進行到一半時不擷取（情境已有
    /// 完整的內容，桌面只是還沒建立完），只決定作用中的情境要對應結束時存下的版面。
    ///
    /// 登出（`WM_QUERYENDSESSION`）可能被取消：套用不中止，之後照常完成。
    pub(super) fn capture_for_exit(&mut self, env: &CaptureEnv<'_>) {
        if let Some(layout_changed) = self.pending.as_ref().map(PendingApply::layout_changed) {
            self.write_exit_snapshot(layout_changed);
        } else {
            let _ = self.capture_active(env);
        }
        self.writer.flush();
    }

    /// 套用中結束：情境檔寫入對應結束時存下的版面的作用中情境（版面已改成目標就指向目標，否則
    /// 原本的）。記憶體中的套用照舊；登出被取消、繼續套用時，下一次推進把情境檔改回「套用中」。
    fn write_exit_snapshot(&mut self, layout_changed: bool) {
        let Some(applying) = self.applying.as_ref() else {
            return;
        };
        let active = if layout_changed {
            applying.commit.clone()
        } else {
            applying.previous.clone()
        };
        let exit_active = restorable_active(&self.file, active);
        let during = std::mem::replace(&mut self.file.active, exit_active);
        self.save();
        self.file.active = during;
        self.resave_applying = true;
    }

    /// 擷取目前的桌面（呼叫端先把位置寫進記憶體），內容有變時寫回作用中的情境。回傳擷取的
    /// 內容（切換、儲存與匯入時直接沿用，不再擷取第二次）。
    fn capture_active(&mut self, env: &CaptureEnv<'_>) -> SceneContent {
        self.capture_due = None;
        self.digest = Some(layout_digest(env.persisted, env.monitor_fp));
        let active = self.file.active.clone();
        let previous = active
            .as_deref()
            .and_then(|id| self.file.get(id))
            .map(|s| s.content.clone());
        let content = capture_desktop(env, previous.as_ref());
        if let Some(active) = active {
            if previous.as_ref() != Some(&content) {
                if let Some(scene) = self.file.get_mut(&active) {
                    scene.content = content.clone();
                }
                self.save();
            }
        }
        content
    }

    /// 自己剛存了版面：記下摘要與存檔次數，不當成使用者的變更再擷取一次。
    fn note_layout_saved(&mut self, sc: &SceneCtx<'_, '_>) {
        self.seen_generation = deskkit_desktop::layout_store::layout_save_generation();
        self.digest = Some(layout_digest(sc.state.persisted, sc.env.monitor_fp));
        self.capture_due = None;
    }

    /// 「復原」到期就失效（管理中心的膠囊隨下一次同步收起）。
    fn expire_undos(&mut self, now: Instant) {
        if self.deleted.as_ref().is_some_and(|d| now >= d.until) {
            self.deleted = None;
            self.bump();
        }
        if self.import_undo.as_ref().is_some_and(|u| now >= u.until) {
            self.import_undo = None;
            self.bump();
        }
    }
}

/// 套用情境所需的桌面狀態（與堆疊操作共用 `InstalledApplyState`／`InstalledApplyEnv`）。
pub(super) struct SceneCtx<'a, 'b> {
    pub ctx: SpawnContext<'a>,
    pub state: &'b mut InstalledApplyState<'a>,
    pub env: &'b InstalledApplyEnv<'a>,
    pub ops: &'b mut StackOps,
}

impl SceneCtx<'_, '_> {
    fn capture_env(&self) -> CaptureEnv<'_> {
        CaptureEnv {
            persisted: self.state.persisted,
            monitor_fp: self.env.monitor_fp,
            monitors: self.env.monitors,
            widgets: self.state.widgets,
            registry: self.state.registry,
            configs_dir: self.ctx.configs_dir,
        }
    }

    /// 目前位置（滑移中的以終點計）寫進記憶體中的版面，不存檔。
    fn update_positions(&mut self) {
        update_widget_placements(
            self.state.persisted,
            self.env.monitor_fp,
            self.state.widgets,
            self.env.monitors,
        );
    }

    /// 存版面（一次套用完成時只存一次）。立即落盤並撤銷延後中的舊內容（`FP-14`）：之後寫入情境檔的
    /// 作用中情境要對應磁碟上的版面，延後中的舊版面也不能在之後蓋掉它。
    fn save_layout(&self) {
        save_status::check_layout(persist::save_layout_now(
            self.env.layout_path,
            self.state.persisted,
        ));
    }
}

/// 桌面沒有進行中的滑移、拖移、換成員轉場或要求。
fn desktop_settled(widgets: &[ActiveWidget]) -> bool {
    widgets.iter().all(|w| {
        w.glide.is_none()
            && !w.window.is_dragging()
            && !w.animator.content_transition_active()
            && w.stack.request.is_none()
    })
}

/// 套用進行中要延後的操作（需要完整的桌面；改名、刪除與讀檔不受影響）。
const fn waits_for_apply(cmd: &ManagerSceneCommand) -> bool {
    matches!(
        cmd,
        ManagerSceneCommand::Add { .. }
            | ManagerSceneCommand::Export { .. }
            | ManagerSceneCommand::ConfirmImport { .. }
            | ManagerSceneCommand::UndoImport
    )
}

impl SceneHost {
    /// 每輪維護（主迴圈與管理中心開啟時的 `DesktopTick` 共用）：背景工作結果、進行中的套用、
    /// 待切換的情境、版面變更後的擷取。回傳外觀是否改變（主迴圈據此重新套用主題）。
    pub(super) fn tick(&mut self, sc: &mut SceneCtx<'_, '_>) -> bool {
        let now = Instant::now();
        self.poll_task(sc);
        self.expire_undos(now);
        let mut appearance_changed = false;
        for (cmd, from_tray) in std::mem::take(&mut self.commands) {
            if self.pending.is_some() && waits_for_apply(&cmd) {
                self.commands.push((cmd, from_tray));
                continue;
            }
            appearance_changed |= self.handle(cmd, from_tray, sc);
        }
        if self.retire_until.is_some_and(|due| now >= due) {
            // 沒有畫格推進淡出（例如管理中心開啟時桌面暫停）：到期仍一律銷毀
            self.retiring.clear();
            self.retire_until = None;
        }
        if self.pending.is_some() {
            if std::mem::take(&mut self.resave_applying) && self.applying.is_some() {
                // 登出被取消：情境檔回到「套用中」，中途當機也不會指向不一致的情境
                self.save();
            }
            appearance_changed |= self.step_apply(sc);
            return appearance_changed;
        }
        let settled =
            desktop_settled(sc.state.widgets) && !sc.ops.has_pending() && self.retiring.is_empty();
        if let Some(id) = self.queue.take_ready(settled) {
            let from_tray = std::mem::take(&mut self.switch_from_tray);
            self.switch_to(&id, from_tray, sc);
            return appearance_changed;
        }
        self.watch_layout(sc, now);
        if settled && self.capture_due.is_some_and(|due| now >= due) {
            sc.update_positions();
            let _ = self.capture_active(&sc.capture_env());
        }
        appearance_changed
    }

    /// 版面有新的存檔時才重算摘要（不在每個畫格雜湊整份版面）：作用中的情境排定擷取，
    /// 匯入後桌面又變了則「復原」失效。
    fn watch_layout(&mut self, sc: &SceneCtx<'_, '_>, now: Instant) {
        let generation = deskkit_desktop::layout_store::layout_save_generation();
        if generation != self.seen_generation {
            self.seen_generation = generation;
            let digest = layout_digest(sc.state.persisted, sc.env.monitor_fp);
            if self
                .import_undo
                .as_ref()
                .is_some_and(|u| u.digest != digest)
            {
                self.import_undo = None;
                self.bump();
            }
            if self.file.active.is_some() && self.digest != Some(digest) {
                self.digest = Some(digest);
                self.capture_due = Some(now + AUTOSAVE_DELAY);
            }
        }
        if self.file.active.is_none() {
            self.capture_due = None;
        }
    }

    fn poll_task(&mut self, sc: &SceneCtx<'_, '_>) {
        let Some(task) = self.task.as_ref() else {
            return;
        };
        match task {
            SceneTask::Export(t) => match t.poll() {
                TaskPoll::Pending => {}
                TaskPoll::Done(Ok(())) => {
                    self.task = None;
                    self.banner(ui_copy::LAYOUT_EXPORTED);
                }
                TaskPoll::Done(Err(err)) => {
                    tracing::warn!(error = %err, "匯出版面失敗");
                    self.task = None;
                    self.banner(ui_copy::LAYOUT_ERROR_WRITE);
                }
                TaskPoll::Lost => {
                    self.task = None;
                    self.banner(ui_copy::LAYOUT_ERROR_WRITE);
                }
            },
            SceneTask::Import(t) => match t.poll() {
                TaskPoll::Pending => {}
                TaskPoll::Done(Ok((bundle, stripped))) => {
                    self.task = None;
                    tracing::info!(
                        instances = bundle.content.instance_count(),
                        secrets = stripped.secrets,
                        launcher_items = stripped.launcher_items,
                        "已讀取版面檔，等待使用者確認"
                    );
                    self.import_seq += 1;
                    let mut details = import_details(&bundle.content, sc);
                    if let Some(line) = launcher_items_skipped_line(stripped.launcher_items) {
                        details.push(line);
                    }
                    self.pending_import = Some(PendingImport {
                        id: self.import_seq,
                        bundle,
                        details,
                    });
                    self.bump();
                }
                TaskPoll::Done(Err(err)) => {
                    tracing::info!(error = %err, "無法匯入版面檔");
                    self.task = None;
                    self.banner(match err {
                        BundleError::TooLarge => ui_copy::LAYOUT_ERROR_TOO_LARGE,
                        BundleError::NewerVersion => ui_copy::LAYOUT_ERROR_NEWER,
                        _ => ui_copy::LAYOUT_ERROR_UNREADABLE,
                    });
                }
                TaskPoll::Lost => {
                    self.task = None;
                    self.banner(ui_copy::LAYOUT_ERROR_UNREADABLE);
                }
            },
        }
    }

    /// 切換到情境：擷取一次目前的桌面（寫回作用中的情境，也是規劃的依據），再開始分段套用。
    fn switch_to(&mut self, id: &str, from_tray: bool, sc: &mut SceneCtx<'_, '_>) {
        if self.file.active.as_deref() == Some(id) {
            return;
        }
        let Some((target, name)) = self
            .file
            .get(id)
            .map(|s| (s.content.clone(), s.name.clone()))
        else {
            return;
        };
        sc.update_positions();
        let rollback = Box::new(sc.state.persisted.clone());
        let current = self.capture_active(&sc.capture_env());
        // 切換後先前的匯入不能再復原
        self.import_undo = None;
        self.begin_applying(Some(id.to_string()));
        self.begin_apply(
            sc,
            ApplyRequest {
                kind: ApplyKind::Switch { name, from_tray },
                target: Some(target),
                current,
                snapshot: false,
                restore: None,
                rollback,
            },
        );
    }

    /// 處理管理中心或系統匣的情境操作。回傳全域外觀是否改變（主迴圈重新套用主題與淡化設定）。
    fn handle(
        &mut self,
        cmd: ManagerSceneCommand,
        from_tray: bool,
        sc: &mut SceneCtx<'_, '_>,
    ) -> bool {
        match cmd {
            ManagerSceneCommand::Switch(id) => {
                self.queue.request(&id);
                self.switch_from_tray = from_tray;
            }
            ManagerSceneCommand::Add { name } => self.add_from_desktop(&name, from_tray, sc),
            ManagerSceneCommand::Rename { id, name } => self.rename(&id, &name),
            ManagerSceneCommand::Delete(id) => self.delete(&id),
            ManagerSceneCommand::UndoDelete => self.undo_delete(),
            ManagerSceneCommand::Export { path } => self.start_export(path, sc),
            ManagerSceneCommand::Import { path } => {
                let in_use = self.keep_keys(&sc.state.persisted.enabled_widgets);
                self.start_import(path, in_use);
            }
            ManagerSceneCommand::ConfirmImport { id, choice } => {
                return self.confirm_import(id, choice, sc);
            }
            ManagerSceneCommand::UndoImport => return self.undo_import(sc),
        }
        false
    }

    /// 已有的情境名稱。
    pub(super) fn names(&self) -> Vec<&str> {
        self.file.scenes.iter().map(|s| s.name.as_str()).collect()
    }

    /// 預設的新情境名稱（「情境 N」，不重複）。
    pub(super) fn default_new_name(&self) -> String {
        let n = self.file.scenes.len() + 1;
        self.file.unique_name(
            &ui_copy::SCENE_DEFAULT_NAME.replace("{n}", &n.to_string()),
            None,
        )
    }

    fn scene_error_text(err: SceneError) -> &'static str {
        match err {
            SceneError::EmptyName => ui_copy::SCENE_NAME_EMPTY,
            SceneError::DuplicateName => ui_copy::SCENE_NAME_DUPLICATE,
            SceneError::TooMany => ui_copy::SCENE_LIMIT_REACHED,
            SceneError::NotFound => ui_copy::LAYOUT_ERROR_UNREADABLE,
        }
    }

    /// 回報結果：管理中心的橫幅；從系統匣操作時也以通知顯示（管理中心多半沒開）。
    fn report(&mut self, text: String, from_tray: bool) {
        if from_tray {
            self.tray_notice = Some(text.clone());
        }
        self.banner(text);
    }

    fn add_from_desktop(&mut self, name: &str, from_tray: bool, sc: &mut SceneCtx<'_, '_>) {
        sc.update_positions();
        // 先把目前的桌面寫回原本作用中的情境，新情境才是之後變更的歸屬（同一份擷取）
        let content = self.capture_active(&sc.capture_env());
        match self.file.add(name, content) {
            Ok(id) => {
                self.file.active = Some(id.clone());
                self.save();
                let name = self
                    .file
                    .get(&id)
                    .map_or("", |s| s.name.as_str())
                    .to_string();
                self.report(
                    ui_copy::with_name(ui_copy::SCENE_SAVED_NAMED, &name),
                    from_tray,
                );
            }
            Err(err) => self.report(Self::scene_error_text(err).to_string(), from_tray),
        }
    }

    fn rename(&mut self, id: &str, name: &str) {
        match self.file.rename(id, name) {
            Ok(()) => {
                self.save();
                let name = self
                    .file
                    .get(id)
                    .map_or("", |s| s.name.as_str())
                    .to_string();
                self.banner(ui_copy::with_name(ui_copy::SCENE_RENAMED_NAMED, &name));
            }
            // 改名期間情境已被刪除：沒有可回報的錯誤
            Err(SceneError::NotFound) => {}
            Err(err) => self.banner(Self::scene_error_text(err)),
        }
    }

    fn delete(&mut self, id: &str) {
        let was_active = self.file.active.as_deref() == Some(id);
        let Some((index, scene)) = self.file.remove(id) else {
            return;
        };
        let name = scene.name.clone();
        self.deleted = Some(DeletedScene {
            index,
            scene,
            was_active,
            until: Instant::now() + UNDO_REMOVAL_WINDOW,
        });
        self.save();
        self.post(ManagerSceneMessage::Deleted { name });
    }

    fn undo_delete(&mut self) {
        let Some(deleted) = self.deleted.take() else {
            return;
        };
        let id = deleted.scene.id.clone();
        if self.file.restore(deleted.index, deleted.scene) {
            // 刪除的是作用中的情境、之後也沒有切換到別的：恢復為作用中（期間的變更稍後擷取）
            if deleted.was_active && self.file.active.is_none() && self.applying.is_none() {
                self.file.active = Some(id);
                self.capture_due = Some(Instant::now() + AUTOSAVE_DELAY);
            }
            self.save();
            self.banner(ui_copy::SCENE_RESTORED);
        }
    }

    fn start_export(&mut self, dest: PathBuf, sc: &mut SceneCtx<'_, '_>) {
        if self.task.is_some() {
            self.banner(ui_copy::LAYOUT_BUSY);
            return;
        }
        sc.update_positions();
        let env = sc.capture_env();
        let content = capture_desktop(&env, None);
        let name = self
            .file
            .active_scene()
            .map_or_else(|| "DeskKit".to_string(), |s| s.name.clone());
        let bundle = layout_bundle::build_bundle(
            &name,
            env!("CARGO_PKG_VERSION"),
            content,
            BundleAppearance::from_layout(env.persisted),
        );
        let bytes = match layout_bundle::serialize_bundle(&bundle) {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::warn!(error = %err, "版面無法序列化");
                self.banner(ui_copy::LAYOUT_ERROR_WRITE);
                return;
            }
        };
        match BackgroundTask::spawn("deskkit-layout-export", "", move || {
            deskkit_common::atomic_file::write_atomic(&dest, &bytes, false).map(|_| ())
        }) {
            Ok(task) => {
                self.task = Some(SceneTask::Export(task));
                self.bump();
            }
            Err(_) => self.banner(ui_copy::LAYOUT_ERROR_WRITE),
        }
    }

    /// 在背景讀取版面檔。`in_use` 為桌面與情境用到的實例鍵。
    fn start_import(&mut self, src: PathBuf, in_use: Vec<String>) {
        if self.task.is_some() {
            self.banner(ui_copy::LAYOUT_BUSY);
            return;
        }
        let data_dir = self
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        match BackgroundTask::spawn("deskkit-layout-import", "", move || {
            let file = File::open(&src)?;
            let (mut bundle, stripped) = layout_bundle::read_bundle(file)?;
            // 整併前的版本匯出的版面檔仍是舊套件：先換成新套件，否則每個都會顯示「尚未安裝」
            crate::package_migration::migrate_imported(&mut bundle.content, &data_dir, &in_use);
            Ok((bundle, stripped))
        }) {
            Ok(task) => {
                self.task = Some(SceneTask::Import(task));
                self.bump();
            }
            Err(_) => self.banner(ui_copy::LAYOUT_ERROR_UNREADABLE),
        }
    }

    fn confirm_import(
        &mut self,
        id: u64,
        choice: ManagerImportChoice,
        sc: &mut SceneCtx<'_, '_>,
    ) -> bool {
        let Some(pending) = self.pending_import.take() else {
            return false;
        };
        if pending.id != id {
            self.pending_import = Some(pending);
            return false;
        }
        self.bump();
        let bundle = pending.bundle;
        match choice {
            ManagerImportChoice::Cancel => false,
            ManagerImportChoice::AddAsScene => {
                let base = if bundle.name.is_empty() {
                    ui_copy::SCENE_IMPORTED_DEFAULT_NAME.to_string()
                } else {
                    bundle.name.clone()
                };
                let name = self.file.unique_name(&base, None);
                // 類別覆寫指向的自訂類別一併加入（外觀不變）
                layout_bundle::merge_custom_categories(
                    sc.state.persisted,
                    &bundle.appearance.custom_categories,
                );
                match self.file.add(&name, bundle.content) {
                    Ok(_) => {
                        self.save();
                        self.banner(ui_copy::with_name(
                            ui_copy::LAYOUT_IMPORTED_AS_SCENE_NAMED,
                            &name,
                        ));
                    }
                    Err(err) => self.banner(Self::scene_error_text(err)),
                }
                false
            }
            ManagerImportChoice::ReplaceDesktop => {
                self.replace_desktop(bundle, sc);
                true
            }
        }
    }

    /// 「取代目前的桌面」：保留匯入前的狀態，套用全域外觀並開始分段套用內容。匯入的桌面不屬於
    /// 任何情境。
    fn replace_desktop(&mut self, bundle: LayoutBundle, sc: &mut SceneCtx<'_, '_>) {
        sc.update_positions();
        let current = self.capture_active(&sc.capture_env());
        let layout = Box::new(sc.state.persisted.clone());
        let active = self.file.active.clone();
        bundle.appearance.apply_to(sc.state.persisted);
        self.import_undo = None;
        // 匯入的桌面不屬於任何情境
        self.begin_applying(None);
        let rollback = layout.clone();
        self.begin_apply(
            sc,
            ApplyRequest {
                kind: ApplyKind::Import { layout, active },
                target: Some(bundle.content),
                current,
                snapshot: true,
                restore: None,
                rollback,
            },
        );
    }

    /// 這次套用要淡出的卡片：上一批還沒淡出完的立即銷毀（同一個實例鍵同時只能有一個視窗）。
    fn retire(&mut self) -> &mut Vec<ActiveWidget> {
        self.retiring.clear();
        self.retire_until = Some(Instant::now() + RETIRE_TIMEOUT);
        &mut self.retiring
    }

    /// 「復原」匯入：版面立即還原（記憶體），設定檔在背景逐位元組還原，再分段重建桌面。
    /// 匯入前作用中的情境之後被刪除時，不再指向它。
    fn undo_import(&mut self, sc: &mut SceneCtx<'_, '_>) -> bool {
        let Some(undo) = self.import_undo.take() else {
            return false;
        };
        let rediscover = sc.state.persisted.removed_bundled != undo.layout.removed_bundled;
        let rollback = Box::new(std::mem::replace(sc.state.persisted, undo.layout));
        if rediscover {
            let dirs = resolve_package_search_dirs(sc.ctx.opts.packages_dir.as_deref());
            *sc.state.registry = PackageRegistry::discover_excluding_bundled(
                &dirs,
                &sc.state.persisted.removed_bundled,
            );
        }
        let commit = restorable_active(&self.file, undo.active);
        self.begin_applying(commit);
        self.begin_apply(
            sc,
            ApplyRequest {
                kind: ApplyKind::UndoImport,
                target: None,
                current: SceneContent::default(),
                snapshot: false,
                restore: Some(undo.configs),
                rollback,
            },
        );
        true
    }
}

/// 復原匯入時要恢復的作用中情境：匯入後被刪除的不再指向它。
fn restorable_active(file: &SceneFile, active: Option<String>) -> Option<String> {
    active.filter(|id| file.get(id).is_some())
}

/// 匯入工作表上確認前要知道的事：取代後會移除幾個、哪些尚未安裝、幾個放不下（每項一句）。
fn import_details(content: &SceneContent, sc: &SceneCtx<'_, '_>) -> Vec<String> {
    let registry: &PackageRegistry = sc.state.registry;
    let removed_bundled = &sc.state.persisted.removed_bundled;
    // 使用者移除過的內建小工具會一併還原，算已安裝
    let installed = |k: &str| {
        let pkg = package_of(k);
        registry.get(pkg).is_some() || removed_bundled.iter().any(|id| id == pkg)
    };
    let current: Vec<&str> = sc.state.widgets.iter().map(ActiveWidget::id).collect();
    let remap = layout_bundle::remap_content_with(
        content,
        &target_monitors(sc.env.monitors),
        sc.env.desktop_icons,
        &installed,
    );
    import_detail_lines(content, &current, &installed, &remap)
}

/// 匯入工作表的補充：啟動器的項目不會匯入（版面檔裡有幾個；沒有時不顯示）。
pub(super) fn launcher_items_skipped_line(count: usize) -> Option<String> {
    (count > 0)
        .then(|| ui_copy::LAYOUT_LAUNCHER_ITEMS_SKIPPED.replace("{count}", &count.to_string()))
}

/// [`import_details`] 的純計算部分。
pub(super) fn import_detail_lines(
    content: &SceneContent,
    current: &[&str],
    installed: &dyn Fn(&str) -> bool,
    remap: &RemapPlan,
) -> Vec<String> {
    let mut details = Vec::new();
    let removed = current
        .iter()
        .filter(|k| content.instance(k).is_none())
        .count();
    if removed > 0 {
        details.push(ui_copy::LAYOUT_IMPORT_SHEET_REMOVES.replace("{count}", &removed.to_string()));
    }
    let missing = apply::missing_names(content, installed);
    if !missing.is_empty() {
        details.push(missing_sentence(&missing));
    }
    let unplaced = remap.unplaced.iter().filter(|k| installed(k)).count();
    if unplaced > 0 {
        details.push(ui_copy::LAYOUT_UNPLACED.replace("{count}", &unplaced.to_string()));
    }
    details
}

/// 管理中心「匯出版面…」（`save = true`，預設檔名含今天的日期）與「匯入版面…」的系統檔案對話框。
pub(super) fn pick_layout_file(owner: isize, save: bool) -> Option<PathBuf> {
    if save {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
        let default_name =
            default_export_file_name(now, deskkit_connect::local_utc_offset_minutes());
        deskkit_desktop::actions::save_file_dialog(
            owner,
            ui_copy::LAYOUT_EXPORT_DIALOG_TITLE,
            &default_name,
            layout_filter(),
        )
    } else {
        deskkit_desktop::actions::pick_file_dialog(
            owner,
            ui_copy::LAYOUT_IMPORT_DIALOG_TITLE,
            layout_filter(),
        )
    }
}

fn layout_filter() -> deskkit_desktop::actions::FileTypeFilter<'static> {
    deskkit_desktop::actions::FileTypeFilter {
        label: ui_copy::LAYOUT_FILE_TYPE,
        extension: BUNDLE_EXTENSION,
    }
}

// ───────────────────────────── 預覽 ─────────────────────────────

fn preview_row(i: usize, name: &str, widget_count: usize) -> ManagerSceneRow {
    ManagerSceneRow {
        id: format!("scene-{i}"),
        name: name.to_string(),
        widget_count,
        active: i == 1,
    }
}

pub(super) fn preview_rows() -> Vec<ManagerSceneRow> {
    vec![
        preview_row(1, "工作", 6),
        preview_row(2, "居家", 4),
        preview_row(3, "簡報模式", 2),
    ]
}

pub(super) fn preview_view(scenes: Vec<ManagerSceneRow>) -> ManagerScenesView {
    ManagerScenesView {
        revision: 1,
        can_add: scenes.len() < scene_store::MAX_SCENES,
        scenes,
        can_undo_delete: true,
        can_undo_import: true,
        ..ManagerScenesView::default()
    }
}

fn preview_overlay(view: ManagerScenesView) -> deskkit_render::ManagerPreviewOverlay {
    deskkit_render::ManagerPreviewOverlay {
        // 捲到「堆疊」群組之後
        content_scroll: 1160.0,
        scenes: Some(view),
        ..deskkit_render::ManagerPreviewOverlay::default()
    }
}

/// 名稱上限 24 字（`MAX_SCENE_NAME_CHARS`）的情境名稱。
const PREVIEW_LONG_NAME: &str = "週一早上的設計評審與產品規劃會議專用桌面版面配置";

fn preview_missing() -> Vec<String> {
    ["天氣", "股票", "行事曆", "系統監視器", "筆記"]
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

/// 清單本身的狀態：空、清單、滑過、列內改名、長名稱、達上限、忙碌。
fn list_preview_overlays() -> Vec<(&'static str, deskkit_render::ManagerPreviewOverlay)> {
    let rows = preview_rows();
    let long_rows = vec![
        preview_row(1, PREVIEW_LONG_NAME, 9),
        preview_row(2, "Weekend gaming setup 2560", 3),
        preview_row(3, "居家", 4),
    ];
    let limit_rows: Vec<ManagerSceneRow> = (1..=scene_store::MAX_SCENES)
        .map(|i| preview_row(i, &format!("情境 {i}"), i % 7 + 1))
        .collect();
    vec![
        ("empty", preview_overlay(preview_view(Vec::new()))),
        ("list", preview_overlay(preview_view(rows.clone()))),
        (
            "hover",
            deskkit_render::ManagerPreviewOverlay {
                scene_hover_row: Some(1),
                ..preview_overlay(preview_view(rows.clone()))
            },
        ),
        (
            "rename",
            deskkit_render::ManagerPreviewOverlay {
                scene_rename_row: Some(1),
                ..preview_overlay(preview_view(rows.clone()))
            },
        ),
        ("long_names", preview_overlay(preview_view(long_rows))),
        (
            "limit",
            deskkit_render::ManagerPreviewOverlay {
                // 捲到清單底部：看得到停用的「新增情境…」
                content_scroll: 1560.0,
                ..preview_overlay(preview_view(limit_rows))
            },
        ),
        (
            "busy",
            preview_overlay(ManagerScenesView {
                busy: true,
                ..preview_view(rows)
            }),
        ),
    ]
}

/// 匯入工作表與訊息：確認（含會移除、尚未安裝、放不下）、長名稱、錯誤、復原、尚未安裝、放不下。
fn sheet_preview_overlays() -> Vec<(&'static str, deskkit_render::ManagerPreviewOverlay)> {
    let with_message = |message: ManagerSceneMessage| {
        preview_overlay(ManagerScenesView {
            message: Some((1, message)),
            ..preview_view(preview_rows())
        })
    };
    let with_prompt = |name: &str, details: Vec<String>| {
        preview_overlay(ManagerScenesView {
            import_prompt: Some(ManagerImportPrompt {
                id: 1,
                name: name.to_string(),
                widget_count: 7,
                details,
            }),
            ..preview_view(preview_rows())
        })
    };
    let missing = preview_missing();
    let full_details = vec![
        ui_copy::LAYOUT_IMPORT_SHEET_REMOVES.replace("{count}", "3"),
        missing_sentence(&missing[..2]),
        ui_copy::LAYOUT_UNPLACED.replace("{count}", "1"),
    ];
    let switched = format!(
        "{}。{}",
        ui_copy::with_name(ui_copy::SCENE_SWITCHED_NAMED, "居家"),
        missing_sentence(&missing)
    );
    vec![
        ("import_confirm", with_prompt("辦公室", full_details)),
        (
            "import_confirm_long_name",
            with_prompt(PREVIEW_LONG_NAME, vec![missing_sentence(&missing)]),
        ),
        (
            "import_error",
            with_message(ManagerSceneMessage::Banner(
                ui_copy::LAYOUT_ERROR_NEWER.to_string(),
            )),
        ),
        (
            "import_undo",
            with_message(ManagerSceneMessage::Imported {
                detail: String::new(),
            }),
        ),
        (
            "missing",
            with_message(ManagerSceneMessage::Banner(switched)),
        ),
        (
            "unplaced",
            with_message(ManagerSceneMessage::Imported {
                detail: ui_copy::LAYOUT_UNPLACED.replace("{count}", "2"),
            }),
        ),
    ]
}

/// `--render-preview` 的「情境」預覽：每個狀態的淺色與深色，以及主要狀態的高對比（黑、白）。
pub(super) fn preview_shots(base: &ManagerCenterInput) -> Vec<PreviewShot> {
    let mut shots = Vec::new();
    let states = list_preview_overlays()
        .into_iter()
        .chain(sheet_preview_overlays());
    for (state, overlay) in states {
        for (theme, tag) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
            let mut input = base.clone();
            input.theme = theme;
            shots.push((
                input,
                overlay.clone(),
                MANAGER_TAB_APPEARANCE,
                format!("manager_tab_appearance_scenes_{state}_{tag}"),
            ));
        }
        if matches!(state, "list" | "hover" | "import_confirm" | "missing") {
            for (palette, tag) in [
                (HighContrastPalette::high_contrast_black(), "black"),
                (HighContrastPalette::high_contrast_white(), "white"),
            ] {
                let mut input = base.clone();
                input.system_high_contrast = true;
                input.high_contrast_palette = Some(palette);
                shots.push((
                    input,
                    overlay.clone(),
                    MANAGER_TAB_APPEARANCE,
                    format!("manager_high_contrast_{tag}_scenes_{state}"),
                ));
            }
        }
    }
    shots
}

#[cfg(test)]
#[path = "scenes_tests.rs"]
mod tests;
