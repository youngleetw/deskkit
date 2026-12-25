//! 情境切換、「取代目前的桌面」與「復原」匯入的分段套用（`R-27`）。
//!
//! 一次套用分成幾個畫格，每個畫格只做一小段，UI 執行緒不做磁碟或 DPAPI 的等待：
//!
//! 1. **開始**（點下去的那一格）：位置只寫進記憶體、擷取一次目前的桌面、規劃與重新對應，
//!    要合併的設定交給背景寫入執行緒（[`super::writer`]）。
//! 2. **設定寫完**（輪詢，不等待）：改版面（記憶體）、移除的卡片開始淡出、保留的卡片直接套用
//!    合併後的設定（不重新讀檔）並滑到新位置。
//! 3. **逐格建立**：每格最多建立 [`SPAWN_PER_FRAME`] 張新卡片並淡入。
//! 4. **完成**：「未顯示」清單、桌面圖示避讓、遙測訂閱，版面只存一次檔，之後才把作用中的情境
//!    寫進情境檔（[`SceneHost::commit_applying`]），回報結果。
//!
//! 套用期間情境檔的作用中情境是空的：中途當機時重新啟動不會把舊的桌面擷取進目標情境。
//! 背景設定寫入的結果一定會被套用，不會被丟掉；等超過 [`CONFIG_WAIT_LIMIT`] 才取消整個套用
//! （此時桌面還沒動：版面還原成開始前的、作用中的情境恢復、不提供復原）。等待超過
//! [`FAST_POLL_WINDOW`] 後不再以垂直同步輪詢，改由主迴圈的每秒維護檢查。寫入執行緒消失時照目前的
//! 設定繼續，匯入也不提供復原。

#![forbid(unsafe_code)]

use super::writer::ConfigOutcome;
#[allow(clippy::wildcard_imports)] // 與 `scenes` 共用主程式的型別與輔助函式
use super::*;

/// 等背景設定寫入的上限：超過就取消套用（桌面維持原狀）。
const CONFIG_WAIT_LIMIT: Duration = Duration::from_secs(30);
/// 等背景設定寫入時，前多久以畫格速率輪詢（之後每秒一次）。
const FAST_POLL_WINDOW: Duration = Duration::from_secs(1);
/// 每個畫格最多建立幾張新卡片（建立一張含 WASM 實例化與視窗表面，約數毫秒）。
const SPAWN_PER_FRAME: usize = 2;

/// 這次套用是哪一種操作（完成時的回報不同）。
pub(super) enum ApplyKind {
    /// 切換到情境
    Switch {
        /// 情境名稱（回報用）
        name: String,
        /// 從系統匣切換（有補充說明時以通知回報）
        from_tray: bool,
    },
    /// 以匯入的版面取代桌面（完成後可復原）
    Import {
        /// 匯入前的版面（記憶體中，位置已更新）
        layout: Box<PersistedLayout>,
        /// 匯入前作用中的情境
        active: Option<String>,
    },
    /// 復原匯入
    UndoImport,
}

enum Stage {
    /// 等背景寫入設定
    Configs(mpsc::Receiver<ConfigOutcome>),
    /// 逐格建立新卡片
    Spawning,
}

/// 進行中的套用。
pub(super) struct PendingApply {
    kind: ApplyKind,
    stage: Stage,
    /// 要套用的內容與它在這台電腦上的位置（復原匯入時為 `None`：版面已直接還原）
    target: Option<(SceneContent, RemapPlan)>,
    report: ApplyReport,
    /// 改寫前的原始設定檔（「取代目前的桌面」時）
    snapshots: ConfigSnapshots,
    /// 已嘗試建立過的實例（放不下或載入失敗的不在每個畫格重試）
    attempted: Vec<String>,
    notes: WidgetNotes,
    started: Instant,
    longest_frame: Duration,
    frames: u32,
    /// 記憶體中的版面已改成目標（之後結束時存的版面是目標的）
    layout_changed: bool,
    /// 寫入執行緒消失，沒有拿到合併結果與原始檔（匯入不提供復原）
    configs_lost: bool,
    /// 開始前的版面（等設定寫入逾時、取消套用時還原）
    rollback: Box<PersistedLayout>,
}

impl PendingApply {
    /// 記憶體中的版面已改成目標。
    pub(super) const fn layout_changed(&self) -> bool {
        self.layout_changed
    }

    /// 需要以畫格速率推進：建立卡片中，或剛開始等設定寫入（之後改為每秒檢查）。
    pub(super) fn wants_frames(&self) -> bool {
        match self.stage {
            Stage::Spawning => true,
            Stage::Configs(_) => self.started.elapsed() < FAST_POLL_WINDOW,
        }
    }

    /// 測試用：剛開始、正在等設定寫入的套用。
    #[cfg(test)]
    pub(super) fn waiting_for_test(
        kind: ApplyKind,
        rollback: PersistedLayout,
        rx: mpsc::Receiver<ConfigOutcome>,
        started: Instant,
    ) -> Self {
        Self {
            kind,
            stage: Stage::Configs(rx),
            target: None,
            report: ApplyReport::default(),
            snapshots: Vec::new(),
            attempted: Vec::new(),
            notes: WidgetNotes::new(),
            started,
            longest_frame: Duration::ZERO,
            frames: 0,
            layout_changed: false,
            configs_lost: false,
            rollback: Box::new(rollback),
        }
    }
}

/// 背景設定寫入的輪詢結果。
#[derive(Debug)]
pub(super) enum ConfigPoll {
    /// 還在寫（下次維護再看一次）
    Waiting,
    /// 寫完了
    Ready(ConfigOutcome),
    /// 寫入執行緒已消失（不會再有結果）
    Lost,
    /// 等超過 [`CONFIG_WAIT_LIMIT`]：取消套用
    TimedOut,
}

/// 輪詢背景設定寫入（不阻塞）。`waited` 為已等待的時間；寫完的結果一定交回，不會被丟掉。
pub(super) fn poll_configs(rx: &mpsc::Receiver<ConfigOutcome>, waited: Duration) -> ConfigPoll {
    match rx.try_recv() {
        Ok(outcome) => ConfigPoll::Ready(outcome),
        Err(mpsc::TryRecvError::Empty) if waited >= CONFIG_WAIT_LIMIT => ConfigPoll::TimedOut,
        Err(mpsc::TryRecvError::Empty) => ConfigPoll::Waiting,
        Err(mpsc::TryRecvError::Disconnected) => ConfigPoll::Lost,
    }
}

/// 開始一次套用需要的資料。
pub(super) struct ApplyRequest {
    pub kind: ApplyKind,
    /// 要套用的內容（`None`：復原匯入，版面已還原）
    pub target: Option<SceneContent>,
    /// 目前桌面的擷取（規劃保留、加入與設定寫入用）
    pub current: SceneContent,
    /// 改寫前保留原始設定檔（「取代目前的桌面」）
    pub snapshot: bool,
    /// 要還原的設定檔（復原匯入）
    pub restore: Option<ConfigSnapshots>,
    /// 開始前（呼叫端改動任何東西之前）的版面：取消套用時還原
    pub rollback: Box<PersistedLayout>,
}

/// 情境中被移除的內建小工具：還原，才知道哪些套件已安裝（檔案隨主程式發行，一直都在）。
fn restore_removed_bundled(sc: &mut SceneCtx<'_, '_>, target: &SceneContent) {
    let before = sc.state.persisted.removed_bundled.len();
    sc.state.persisted.removed_bundled.retain(|id| {
        !target
            .instances
            .iter()
            .any(|i| package_of(&i.key) == id.as_str())
    });
    if sc.state.persisted.removed_bundled.len() != before {
        rediscover_packages(sc);
    }
}

fn rediscover_packages(sc: &mut SceneCtx<'_, '_>) {
    let dirs = resolve_package_search_dirs(sc.ctx.opts.packages_dir.as_deref());
    *sc.state.registry =
        PackageRegistry::discover_excluding_bundled(&dirs, &sc.state.persisted.removed_bundled);
}

impl SceneHost {
    /// 開始套用（第 1 段，見模組說明）。
    pub(super) fn begin_apply(&mut self, sc: &mut SceneCtx<'_, '_>, request: ApplyRequest) {
        let started = Instant::now();
        let ApplyRequest {
            kind,
            target,
            current,
            snapshot,
            restore,
            rollback,
        } = request;
        let layout_changed = target.is_none();
        let (target, report, receiver) = if let Some(mut target) = target {
            restore_removed_bundled(sc, &target);
            let registry: &PackageRegistry = sc.state.registry;
            // 情境與版面檔都走這裡：只屬於這台電腦的值，不是在這裡擷取的就不用
            layout_bundle::strip_foreign_local_config(&mut target, &|id| {
                registry
                    .get(id)
                    .map(|pkg| host_only_keys(&pkg.manifest))
                    .unwrap_or_default()
            });
            let installed = |k: &str| registry.get(package_of(k)).is_some();
            let plan = plan_switch(&current, &target, &installed);
            let remap = layout_bundle::remap_content_with(
                &target,
                &target_monitors(sc.env.monitors),
                sc.env.desktop_icons,
                &installed,
            );
            let report = ApplyReport {
                missing: missing_names(&target, &installed),
                unplaced: remap.unplaced.iter().filter(|k| installed(k)).count(),
            };
            let jobs = config_jobs(registry, plan.config_writes);
            tracing::debug!(
                keep = plan.keep_moves.len(),
                add = plan.add.len(),
                configs = jobs.len(),
                "情境套用：開始"
            );
            let rx = self
                .writer
                .write_configs(sc.ctx.configs_dir, jobs, snapshot);
            (Some((target, remap)), report, rx)
        } else {
            let rx = self.writer.restore_configs(restore.unwrap_or_default());
            (None, ApplyReport::default(), rx)
        };
        self.pending = Some(PendingApply {
            kind,
            stage: Stage::Configs(receiver),
            target,
            report,
            snapshots: Vec::new(),
            attempted: Vec::new(),
            notes: WidgetNotes::new(),
            started,
            longest_frame: started.elapsed(),
            frames: 1,
            layout_changed,
            configs_lost: false,
            rollback,
        });
        sc.ops.clear_undo();
        self.bump();
    }

    /// 推進進行中的套用（每個畫格一次，等設定寫入超過一秒後每秒一次）。回傳全域外觀是否改變
    /// （取消匯入或復原匯入時還原了外觀）。
    pub(super) fn step_apply(&mut self, sc: &mut SceneCtx<'_, '_>) -> bool {
        let Some(mut pending) = self.pending.take() else {
            return false;
        };
        let frame = Instant::now();
        let done = match &pending.stage {
            Stage::Configs(rx) => {
                let outcome = match poll_configs(rx, pending.started.elapsed()) {
                    ConfigPoll::Waiting => None,
                    ConfigPoll::TimedOut => {
                        tracing::warn!("情境設定寫入超過時限，取消套用，桌面維持原狀");
                        let appearance = !matches!(pending.kind, ApplyKind::Switch { .. });
                        if self.abort_apply(pending, sc.state.persisted) {
                            rediscover_packages(sc);
                        }
                        return appearance;
                    }
                    ConfigPoll::Ready(outcome) => Some(outcome),
                    ConfigPoll::Lost => {
                        tracing::warn!(
                            "情境設定的寫入執行緒已結束，照目前的設定繼續（不提供復原）"
                        );
                        pending.configs_lost = true;
                        Some(ConfigOutcome::default())
                    }
                };
                if let Some(outcome) = outcome {
                    self.apply_layout(sc, &mut pending, outcome);
                    pending.stage = Stage::Spawning;
                }
                false
            }
            Stage::Spawning => spawn_next_batch(sc, &mut pending),
        };
        pending.frames += 1;
        pending.longest_frame = pending.longest_frame.max(frame.elapsed());
        if done {
            self.finish_apply(sc, pending);
        } else {
            self.pending = Some(pending);
        }
        false
    }

    /// 取消還在等設定寫入的套用：版面還原成開始前的，作用中的情境恢復，不提供復原。回傳是否
    /// 需要重新探索套件（還原了被移除的內建小工具清單）。
    pub(super) fn abort_apply(
        &mut self,
        pending: PendingApply,
        persisted: &mut PersistedLayout,
    ) -> bool {
        let rediscover = persisted.removed_bundled != pending.rollback.removed_bundled;
        *persisted = *pending.rollback;
        self.abandon_applying(false);
        self.import_undo = None;
        let text = ui_copy::SCENE_APPLY_TIMED_OUT.to_string();
        if let ApplyKind::Switch {
            from_tray: true, ..
        } = pending.kind
        {
            self.tray_notice = Some(text.clone());
        }
        self.banner(text);
        rediscover
    }

    /// 第 2 段：改版面、移除的卡片淡出、保留的卡片套用新設定並滑到新位置。
    fn apply_layout(
        &mut self,
        sc: &mut SceneCtx<'_, '_>,
        pending: &mut PendingApply,
        mut outcome: ConfigOutcome,
    ) {
        if let Some((target, remap)) = &pending.target {
            let _ = apply_content_to_layout(sc.state.persisted, sc.env.monitor_fp, target, remap);
        }
        pending.snapshots = std::mem::take(&mut outcome.snapshots);
        pending.layout_changed = true;
        let reduce_motion = !deskkit_desktop::client_area_animations_enabled();
        let state = &mut *sc.state;
        *state.active_specs = resolve_active_packages(state.registry, state.persisted);
        let retiring = self.retire();
        let (removed, kept) = split_removed(std::mem::take(state.widgets), state.active_specs);
        *state.widgets = kept;
        for w in removed {
            let resized = state.active_specs.iter().any(|(_, _, key)| key == w.id());
            // 尺寸改變（新的版面仍有同一個實例）或全部隱藏時直接銷毀：同一個實例鍵不能同時有兩個沙盒
            if resized || sc.env.hidden_all {
                drop(w);
            } else {
                retire_widget(w, retiring);
            }
        }
        for w in state.widgets.iter_mut() {
            refresh_config_in_memory(w, &outcome, sc.ctx.configs_dir);
            w.tone = state.persisted.effective_tone_for(w.id());
            w.font_family = state
                .persisted
                .effective_font_for(w.id())
                .map(str::to_string);
            w.stack.stale = true;
            w.dirty = true;
        }
        release_orphan_parked(state.registry, state.persisted, state.widgets, false);
        move_kept_widgets(sc, reduce_motion);
    }

    /// 第 4 段：收尾、存檔一次、回報結果。
    fn finish_apply(&mut self, sc: &mut SceneCtx<'_, '_>, pending: PendingApply) {
        let frame = Instant::now();
        let state = &mut *sc.state;
        state.widget_notes.clear();
        merge_widget_notes(
            state.widget_notes,
            pending.notes,
            state.widgets,
            state.active_specs,
        );
        sync_all_widget_exclusions(state.widgets, sc.env.desktop_icons);
        sync_telemetry_worker(state.worker, state.widgets);
        *state.last_telemetry_ts = 0;
        state.worker.set_suspended(sc.env.hidden_all);
        sc.update_positions();
        sc.save_layout();
        // 版面存好之後才把作用中的情境寫進情境檔
        self.commit_applying();
        self.desktop_revision += 1;
        self.note_layout_saved(sc);
        let detail = pending.report.detail();
        match pending.kind {
            ApplyKind::Switch { name, from_tray } => {
                let mut text = ui_copy::with_name(ui_copy::SCENE_SWITCHED_NAMED, &name);
                if !detail.is_empty() {
                    text = format!("{text}。{detail}");
                    if from_tray {
                        self.tray_notice = Some(text.clone());
                    }
                }
                self.banner(text);
            }
            ApplyKind::Import { .. } if pending.configs_lost => {
                // 沒有拿到改寫前的設定檔：不提供會還原不完整的「復原」
                let text = if detail.is_empty() {
                    ui_copy::SCENE_IMPORTED.to_string()
                } else {
                    format!("{}。{detail}", ui_copy::SCENE_IMPORTED)
                };
                self.banner(text);
            }
            ApplyKind::Import { layout, active } => {
                self.import_undo = Some(ImportUndo {
                    layout: *layout,
                    configs: pending.snapshots,
                    active,
                    until: Instant::now() + UNDO_REMOVAL_WINDOW,
                    digest: layout_digest(sc.state.persisted, sc.env.monitor_fp),
                });
                self.post(ManagerSceneMessage::Imported { detail });
            }
            ApplyKind::UndoImport => self.banner(ui_copy::LAYOUT_IMPORT_UNDONE),
        }
        let longest = pending.longest_frame.max(frame.elapsed());
        tracing::info!(
            total_ms = pending.started.elapsed().as_millis(),
            longest_frame_ms = longest.as_millis(),
            frames = pending.frames + 1,
            widgets = sc.state.widgets.len(),
            "情境套用完成"
        );
    }
}

/// 情境的設定寫入工作（只有已安裝的套件；設定檔名一律用驗證過的儲存名稱）。
fn config_jobs(
    registry: &PackageRegistry,
    writes: Vec<(String, BTreeMap<String, String>)>,
) -> Vec<writer::ConfigJob> {
    writes
        .into_iter()
        .filter_map(|(key, incoming)| {
            let storage = deskkit_common::InstanceKey::parse(&key)?.storage_name();
            let pkg = registry.get(package_of(&key))?;
            Some(writer::ConfigJob {
                storage,
                manifest: pkg.manifest.clone(),
                incoming,
            })
        })
        .collect()
}

/// 拆出新的版面不再有的卡片（尺寸改變的也算：同一個實例鍵不能同時有兩個沙盒）。
fn split_removed(
    widgets: Vec<ActiveWidget>,
    specs: &[ActiveSpec],
) -> (Vec<ActiveWidget>, Vec<ActiveWidget>) {
    widgets.into_iter().partition(|w| {
        !specs
            .iter()
            .any(|(_, size, key)| key == w.id() && *size == w.size)
    })
}

/// 開始淡出：先把尚未寫入的 KV 寫入磁碟，淡出期間不再呼叫小工具。
fn retire_widget(mut w: ActiveWidget, retiring: &mut Vec<ActiveWidget>) {
    w.sandbox.flush_storage();
    for parked in parked_sandboxes_mut(std::slice::from_mut(&mut w)) {
        parked.flush_storage();
    }
    w.glide = None;
    w.dirty = false;
    w.animator.start_exit();
    retiring.push(w);
}

/// 保留的卡片：背景合併好的設定直接套用（不在 UI 執行緒重新讀檔解密）；「復原」還原的設定檔
/// 只重新讀被還原的那幾個。
fn refresh_config_in_memory(w: &mut ActiveWidget, outcome: &ConfigOutcome, configs_dir: &Path) {
    let Some(storage) = deskkit_common::InstanceKey::parse(w.id()).map(|k| k.storage_name()) else {
        return;
    };
    let fresh = if let Some((_, merged)) = outcome.merged.iter().find(|(s, _)| *s == storage) {
        merge_runtime_config(merged.clone(), &w.config_values)
    } else if outcome
        .restored
        .contains(&config_file_path(configs_dir, &storage))
    {
        refreshed_widget_config(w, configs_dir)
    } else {
        return;
    };
    let _ = w.sandbox.on_config_changed(&serialize_config_kv(&fresh));
    w.next_wakeup_due_ms = 0;
    w.config_values = fresh;
}

/// 第 3 段：建立下一批新卡片；沒有要建立的回傳 `true`。
fn spawn_next_batch(sc: &mut SceneCtx<'_, '_>, pending: &mut PendingApply) -> bool {
    let state = &mut *sc.state;
    let batch: Vec<ActiveSpec> = state
        .active_specs
        .iter()
        .filter(|(_, _, key)| {
            !pending.attempted.contains(key) && !state.widgets.iter().any(|w| w.id() == key)
        })
        .take(SPAWN_PER_FRAME)
        .cloned()
        .collect();
    if batch.is_empty() {
        return true;
    }
    pending
        .attempted
        .extend(batch.iter().map(|(_, _, key)| key.clone()));
    let first_new = state.widgets.len();
    let saved = state
        .persisted
        .monitor_layouts
        .get(sc.env.monitor_fp)
        .map(Vec::as_slice);
    let notes = spawn_missing_widgets(
        sc.ctx,
        state.widgets,
        &batch,
        sc.env.monitors,
        sc.env.desktop_icons,
        saved,
        &state.persisted.dormant_placements,
        false,
    );
    pending.notes.extend(notes);
    for w in state.widgets.iter_mut().skip(first_new) {
        // 新加入的卡片淡入（減少動態效果時只淡入，不縮放）
        w.animator = WidgetAnimator::new_with_entrance(true);
        w.tone = state.persisted.effective_tone_for(w.id());
        w.font_family = state
            .persisted
            .effective_font_for(w.id())
            .map(str::to_string);
    }
    activate_new_widgets(
        state.widgets,
        first_new,
        sc.env.showing(),
        &state.worker.latest_snapshot(),
        sc.ctx.configs_dir,
        sc.env.weather_tx,
    );
    sync_telemetry_worker(state.worker, state.widgets);
    false
}

/// 版面上有位置、尺寸不變的卡片移到新位置（同一個視窗，不重新載入）。
fn move_kept_widgets(sc: &mut SceneCtx<'_, '_>, reduce_motion: bool) {
    let Some(placements) = sc.state.persisted.monitor_layouts.get(sc.env.monitor_fp) else {
        return;
    };
    for w in sc.state.widgets.iter_mut() {
        let Some(p) = placements
            .iter()
            .find(|p| p.stem == w.id() && p.size == w.size)
        else {
            continue;
        };
        let Some(mon) = sc
            .env
            .monitors
            .iter()
            .find(|m| m.device_name == p.monitor_device)
            .or_else(|| sc.env.monitors.first())
        else {
            continue;
        };
        let rect = grid_for(mon).grid_coords_to_rect(p.grid_col, p.grid_row, w.size, mon.work_area);
        if reduce_motion {
            w.glide = None;
            w.window.set_dpi(grid_for(mon).dpi);
            w.window.move_to(rect);
            w.monitor_device.clone_from(&mon.device_name);
            w.home = rect;
            w.diff_cache = FrameDiffCache::default();
            w.dirty = true;
        } else {
            move_widget_to(sc.ctx.gpu, w, mon, rect, (0.0, 0.0));
        }
    }
}

/// 情境中套件尚未安裝的小工具名稱（同一個套件只列一次；版面檔沒有名稱時用套件 ID）。
pub(super) fn missing_names(
    content: &SceneContent,
    installed: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut seen: Vec<&str> = Vec::new();
    let mut names = Vec::new();
    for inst in &content.instances {
        let pkg = package_of(&inst.key);
        if installed(&inst.key) || seen.contains(&pkg) {
            continue;
        }
        seen.push(pkg);
        names.push(if inst.name.is_empty() {
            pkg.to_string()
        } else {
            inst.name.clone()
        });
    }
    names
}
