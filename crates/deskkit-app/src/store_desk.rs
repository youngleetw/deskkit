//! 社群小工具接到管理中心與桌面的地方：把 [`StoreHost`] 的狀態換成「更多小工具」的社群區塊、
//! 提供預覽圖，並記住哪些已安裝的小工具被倉庫停用。
//!
//! 倉庫沒有設定時（目前的正式版）這裡全部沒有作用：區塊不顯示、不讀檔、不連線。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::Path;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use deskkit_common::package::{InstalledWidgetPackage, PackageRegistry, PackageSource};
use deskkit_common::preview_png::PreviewImage;
use deskkit_common::store_index::{RevocationSet, StoreConfig, StoreWidget, size_name};
use deskkit_common::{PermissionItem, ThemeMode, WidgetManifest, WidgetSize};
use deskkit_connect::store::StoreSource;
use deskkit_render::{
    COMMUNITY_ID_PREFIX, CommunityCard, CommunityCommand, CommunityFact, CommunityState,
    CommunityWidget, ManagerAvailableWidget, ManagerCommunity, ManagerThumbnail,
    ManagerThumbnailRequest, ManagerWidgetEntry,
};

use crate::crash_recovery;
use crate::store_host::{InstallState, ListStatus, PreviewLookup, ReadyPackage, StoreHost};

/// 被倉庫停用、不能載入的已安裝小工具：ID → 給使用者看的原因。
static BLOCKED: RwLock<BTreeMap<String, String>> = RwLock::new(BTreeMap::new());
/// 目前看過的停用通知；倉庫沒有設定或沒有任何停用時為 `None`。
static REVOKED: RwLock<Option<RevocationSet>> = RwLock::new(None);

/// 套件清單剛換過（安裝、更新、復原解除安裝）：決定載入哪些小工具之前重新比對停用通知。
/// 等到下一輪 [`StoreDesk::sync_blocked`] 才比對的話，停用的版本會先跑起來。
pub fn recheck_blocked(registry: &PackageRegistry, wasm_sha256: &dyn Fn(&Path) -> Option<String>) {
    let revoked = REVOKED.read().unwrap_or_else(PoisonError::into_inner);
    let Some(revoked) = revoked.as_ref() else {
        return;
    };
    let blocked = blocked_among(registry, revoked, wasm_sha256);
    *BLOCKED.write().unwrap_or_else(PoisonError::into_inner) = blocked;
}

/// 使用者安裝的小工具裡，`widget.wasm` 被停用的那些。
fn blocked_among(
    registry: &PackageRegistry,
    revoked: &RevocationSet,
    wasm_sha256: &dyn Fn(&Path) -> Option<String>,
) -> BTreeMap<String, String> {
    let all = registry.all().into_iter();
    all.filter(|pkg| pkg.source == PackageSource::UserInstalled)
        .filter_map(|pkg| {
            let hash = wasm_sha256(&pkg.package_dir.join("widget.wasm"))?;
            let found = revoked.find(&hash)?;
            Some((pkg.id().to_string(), revoked_text(&found.reason)))
        })
        .collect()
}

/// 這個已安裝的小工具被倉庫停用的原因；沒有停用時為 `None`。
#[must_use]
pub fn blocked_reason(package: &str) -> Option<String> {
    let blocked = BLOCKED.read().unwrap_or_else(PoisonError::into_inner);
    blocked.get(package).cloned()
}

/// 不能載入這個使用者安裝的小工具：被倉庫停用，或安全模式暫停中。停用不能由使用者略過。
#[must_use]
pub fn loading_blocked(package: &str) -> bool {
    blocked_reason(package).is_some() || crash_recovery::safe_mode_blocks(package)
}

/// 停用時顯示的原因。
fn revoked_text(reason: &str) -> String {
    let reason = reason.trim();
    if reason.is_empty() {
        let none = deskkit_common::ui_copy::STORE_REVOKED_NO_REASON;
        return format!("倉庫已停用這個版本（{none}）。");
    }
    let end = if reason.ends_with('。') { "" } else { "。" };
    format!("倉庫已停用這個版本：{reason}{end}")
}

/// 樣式在合成設定中的鍵。
const STYLE_KEY: &str = "style";
/// 下載中多久更新一次進度。
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

/// 社群小工具在主程式的狀態（UI 執行緒擁有）。
pub struct StoreDesk {
    host: StoreHost,
    /// 社群區塊正在畫面上
    visible: bool,
    /// 目前內容的摘要與給管理中心看的版本
    seen: (u64, u64),
    /// 上次比對停用清單時的內容
    checked: Option<u64>,
    /// 正在走安裝流程的小工具
    installing: Option<String>,
    /// 目前停用的小工具；同一份公開給載入流程（[`blocked_reason`]）
    blocked: BTreeMap<String, String>,
}

impl StoreDesk {
    /// 建立服務；在載入任何小工具之前呼叫，之後立即執行 [`Self::sync_blocked`]。
    pub fn new(data_dir: &Path, config: Option<StoreConfig>, source: Arc<dyn StoreSource>) -> Self {
        Self {
            host: StoreHost::new(data_dir, config, source),
            visible: false,
            seen: (0, 0),
            checked: None,
            installing: None,
            blocked: BTreeMap::new(),
        }
    }

    /// 每輪呼叫：收背景結果，需要時做每天一次的檢查。
    pub fn tick(&mut self, now_unix: u64) {
        self.host.poll(now_unix, self.visible);
        self.host.auto_check(now_unix);
    }

    /// 距離下一次要處理的時間；沒有要處理的事時為 `None`。
    pub fn due_in(&self, now_unix: u64) -> Option<Duration> {
        if self.host.downloading() {
            return Some(PROGRESS_EVERY);
        }
        self.host.auto_check_in(now_unix).map(Duration::from_secs)
    }

    /// 補記上次途中結束的安裝，再依看過的停用通知更新 [`blocked_reason`]。`wasm_sha256` 計算已安裝套件的 `widget.wasm`。
    /// 結果改變時回傳 `true`（桌面要重新載入）。
    pub fn sync_blocked(
        &mut self,
        registry: &PackageRegistry,
        wasm_sha256: &dyn Fn(&Path) -> Option<String>,
    ) -> bool {
        if !self.host.configured() {
            return false;
        }
        let mut hasher = DefaultHasher::new();
        self.host.list_revision().hash(&mut hasher);
        let all = registry.all().into_iter();
        for pkg in all.filter(|pkg| pkg.source == PackageSource::UserInstalled) {
            (pkg.id(), &pkg.manifest_sha256, pkg.version()).hash(&mut hasher);
        }
        let key = hasher.finish();
        if self.checked.replace(key) == Some(key) {
            return false;
        }
        self.host.settle_started(|id, record| {
            let pkg = registry.get(id);
            pkg.filter(|pkg| pkg.source == PackageSource::UserInstalled)
                .is_some_and(|pkg| {
                    pkg.manifest_sha256 == record.manifest_sha256
                        && wasm_sha256(&pkg.package_dir.join("widget.wasm")).as_ref()
                            == Some(&record.wasm_sha256)
                })
        });
        let revoked = self.host.revocations();
        let blocked = revoked
            .map(|revoked| blocked_among(registry, revoked, wasm_sha256))
            .unwrap_or_default();
        *REVOKED.write().unwrap_or_else(PoisonError::into_inner) = revoked.cloned();
        // 公開的那一份一律換掉：可能還是重新探索時或上一個 `StoreDesk` 留下的
        BLOCKED
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(&blocked);
        if self.blocked == blocked {
            return false;
        }
        for id in blocked.keys() {
            tracing::warn!(id = %id, "倉庫已停用這個版本，不載入");
        }
        self.blocked = blocked;
        true
    }

    /// 管理中心的查詢：內容與 `known` 不同時回傳新的一份。
    pub fn query(
        &mut self,
        known: u64,
        visible: bool,
        registry: &PackageRegistry,
        now_unix: u64,
    ) -> Option<ManagerCommunity> {
        if !self.host.configured() {
            return None;
        }
        if visible != self.visible {
            self.visible = visible;
            if visible {
                self.host.page_opened(now_unix);
            } else {
                self.host.page_closed();
            }
        }
        self.host.poll(now_unix, self.visible);
        let revision = self.view_revision(registry);
        (revision != known).then(|| self.view(registry, now_unix))
    }

    /// 管理中心關閉了：停止只為畫面做的下載。
    pub fn manager_closed(&mut self) {
        if std::mem::take(&mut self.visible) {
            self.host.page_closed();
        }
    }

    /// 畫面內容的版本：狀態、進度或已安裝的版本改變時前進。
    fn view_revision(&mut self, registry: &PackageRegistry) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.host.revision().hash(&mut hasher);
        self.checked.hash(&mut hasher);
        for widget in self.host.widgets() {
            if let Some(InstallState::Downloading(percent)) = self.host.install_state(&widget.id) {
                (&widget.id, percent).hash(&mut hasher);
            }
            if let Some(pkg) = registry.get(&widget.id) {
                (pkg.id(), pkg.version(), &pkg.manifest_sha256).hash(&mut hasher);
            }
        }
        let key = hasher.finish();
        if self.seen.0 != key {
            self.seen = (key, self.seen.1 + 1);
        }
        self.seen.1
    }

    /// 執行管理中心的操作。
    pub fn command(&mut self, command: CommunityCommand, now_unix: u64) {
        match command {
            CommunityCommand::Connect => {
                if self.host.status(now_unix) == ListStatus::NotConnected {
                    self.host.connect(now_unix);
                } else {
                    self.host.retry(now_unix);
                }
            }
            CommunityCommand::Install(id) => self.host.install(&id),
            CommunityCommand::Cancel(id) => self.host.cancel_install(&id),
            CommunityCommand::SetAutoCheck(on) => self.host.set_auto_check(on),
        }
    }

    // ── 安裝 ──

    /// 取出一個可以開始安裝的套件（沒有其他安裝進行中時才呼叫）。
    pub fn take_ready(&mut self) -> Option<ReadyPackage> {
        let ready = self.host.take_ready()?;
        self.installing = Some(ready.id.clone());
        Some(ready)
    }

    /// 正在安裝的如果是社群小工具，記下結果並回傳 `true`。
    pub fn finish_install(&mut self, result: Result<(), String>) -> bool {
        let Some(id) = self.installing.take() else {
            return false;
        };
        self.host.install_finished(&id, result);
        true
    }

    /// 這個小工具已真正刪除：忘記它是從社群安裝的。
    pub fn forget(&mut self, id: &str, registry: &PackageRegistry) {
        if self.host.configured() && registry.get(id).is_none() {
            self.host.forget_installed(id);
        }
    }

    // ── 畫面 ──

    /// 目前的社群區塊。
    pub fn view(&mut self, registry: &PackageRegistry, now_unix: u64) -> ManagerCommunity {
        if !self.host.configured() {
            return ManagerCommunity::default();
        }
        let revision = self.view_revision(registry);
        let mut widgets: Vec<ManagerAvailableWidget> = self
            .host
            .widgets()
            .iter()
            .filter_map(|widget| self.listed(widget, registry))
            .collect();
        // 停用的版本通常已經不在清單上：仍要看得到原因，也能在這裡解除安裝
        let missing = registry.all().into_iter().filter(|pkg| {
            pkg.source == PackageSource::UserInstalled && self.host.widget(pkg.id()).is_none()
        });
        let blocked = &self.blocked;
        widgets.extend(missing.filter_map(|pkg| {
            let reason = blocked.get(pkg.id())?.clone();
            let tag = pkg.manifest_sha256.clone();
            Some(delisted_entry(&pkg.manifest, tag, reason))
        }));
        let when = crash_recovery::format_when(
            self.host.checked_unix(),
            now_unix,
            deskkit_connect::local_utc_offset_minutes(),
        );
        let status = (self.host.status(now_unix), self.host.refreshing());
        let has_list = !self.host.widgets().is_empty();
        ManagerCommunity {
            revision,
            installed: registry
                .all()
                .into_iter()
                .filter(|pkg| {
                    let record = self.host.installed(pkg.id(), &pkg.manifest_sha256);
                    record.is_some() && pkg.source == PackageSource::UserInstalled
                })
                .map(|pkg| pkg.id().to_string())
                .collect(),
            auto_check: self.host.auto_check_enabled(),
            ..compose(status, &when, has_list, widgets)
        }
    }

    /// 清單上的一個小工具。
    fn listed(
        &self,
        widget: &StoreWidget,
        registry: &PackageRegistry,
    ) -> Option<ManagerAvailableWidget> {
        let installed = registry
            .get(&widget.id)
            .filter(|pkg| pkg.source == PackageSource::UserInstalled);
        let summary = widget.consent_summary(installed.map(|pkg| &pkg.manifest));
        let state = self.state(widget, installed, summary.added_count());
        let runs = self.host.runs_here(widget);
        // 沒有取得的預覽圖重試時，畫面上的「無法預覽」也要跟著換掉
        let round = self.host.preview_round();
        let tag = format!("{}|{round}", widget.latest.previews.sha256);
        listed_entry(widget, installed.map(|pkg| &pkg.manifest), state, runs, tag)
    }

    fn state(
        &self,
        widget: &StoreWidget,
        installed: Option<&InstalledWidgetPackage>,
        added: usize,
    ) -> CommunityState {
        match self.host.install_state(&widget.id) {
            Some(InstallState::Downloading(percent)) => {
                return CommunityState::Downloading(percent);
            }
            Some(InstallState::Processing) => return CommunityState::Processing,
            Some(InstallState::Failed(reason)) => {
                return CommunityState::Failed {
                    reason,
                    installed: installed.is_some(),
                };
            }
            None => {}
        }
        let latest = &widget.latest.version;
        let newer = installed.is_none_or(|pkg| latest > pkg.version());
        if !newer {
            return match self.blocked.get(&widget.id).cloned() {
                Some(reason) => CommunityState::Disabled { reason },
                None => CommunityState::Installed,
            };
        }
        if !self.host.runs_here(widget) {
            return match self.blocked.get(&widget.id).cloned() {
                Some(reason) => CommunityState::Disabled { reason },
                None => CommunityState::NeedsNewerApp {
                    installed: installed.is_some(),
                },
            };
        }
        match installed {
            None => CommunityState::Install,
            Some(_) if added > 0 => CommunityState::UpdateAsks { added },
            Some(pkg) => CommunityState::Update {
                from: pkg.version().to_string(),
                to: latest.to_string(),
            },
        }
    }

    /// 社群小工具的預覽圖；不是社群的要求時回傳 `false`。
    pub fn render(&mut self, request: &mut ManagerThumbnailRequest) -> bool {
        let Some(id) = request.widget_id.strip_prefix(COMMUNITY_ID_PREFIX) else {
            return false;
        };
        let missing = || Err("沒有預覽圖".to_string());
        let pack = match self.host.previews(id) {
            PreviewLookup::Pending => {
                request.pending = true;
                return true;
            }
            PreviewLookup::Missing => {
                request.result = Some(missing());
                return true;
            }
            PreviewLookup::Ready(pack) => pack,
        };
        let wanted = request.shown.style.as_ref().map(|pick| pick.value.as_str());
        let picture = self.host.widget(id).and_then(|widget| {
            let style = widget.latest.styles.iter().find(|style| match wanted {
                Some(value) => style.value == value,
                None => style.sizes().contains(&request.size),
            })?;
            let dark = !matches!(request.theme, ThemeMode::Light);
            pack.picture(style, request.size, dark)
        });
        request.result = Some(match picture {
            Some(image) => Ok(framed(&image, request.size, request.outset_dip)),
            None => missing(),
        });
        true
    }
}

/// 中文字與數字之間空一格：「更新於 12/24 21:40」「更新於今天 10:12」。
fn spaced(when: &str) -> String {
    let start = if when.starts_with(|c: char| c.is_ascii_digit()) {
        " "
    } else {
        ""
    };
    format!("{start}{when} ").replace("  ", " ")
}

/// 依狀態決定說明卡片、提示與標題旁的文字。
fn compose(
    (status, refreshing): (ListStatus, bool),
    when: &str,
    has_list: bool,
    widgets: Vec<ManagerAvailableWidget>,
) -> ManagerCommunity {
    let made_by = "由其他使用者製作";
    let note = if !has_list {
        made_by.to_string()
    } else if refreshing {
        format!("{made_by} · 正在更新清單…")
    } else {
        format!("{made_by} · 清單更新於{}", spaced(when).trim_end())
    };
    ManagerCommunity {
        enabled: true,
        card: (!has_list).then(|| status_card(status, refreshing)),
        notice: if has_list {
            status_notice(status, when)
        } else {
            None
        },
        note,
        footer: "社群小工具不是 DeskKit 官方製作。作者名稱是提交者的 GitHub 帳號；\
                 內容經過公開審查，但審查不是保證。"
            .to_string(),
        widgets,
        ..ManagerCommunity::default()
    }
}

/// 清單上的一列。
fn listed_entry(
    widget: &StoreWidget,
    installed: Option<&WidgetManifest>,
    state: CommunityState,
    runs: bool,
    tag: String,
) -> Option<ManagerAvailableWidget> {
    let summary = widget.consent_summary(installed);
    let release = &widget.latest;
    let manifest = listing_manifest(widget)?;
    let asks = installed.is_none() || summary.added_count() > 0;
    let permissions = if runs {
        summary.items.clone()
    } else {
        Vec::new()
    };
    let limits = if runs {
        limits_text(&permissions, &widget.latest.permissions.to_manifest())
    } else {
        "更新 DeskKit 之後才能安裝，也才看得到它需要的權限。".to_string()
    };
    let facts = vec![
        fact("作者", &widget.owner),
        link("原始碼", "在 GitHub 上檢視", &widget.source),
        fact(
            "版本",
            &format!(
                "{} · {}",
                release.version,
                release.published.replace('-', "/")
            ),
        ),
        fact("下載大小", &size_text(release.package.size)),
        fact("授權", &widget.license),
        link("審查紀錄", "公開的審查討論", &widget.review),
    ];
    let community = CommunityWidget {
        id: widget.id.clone(),
        author: widget.owner.clone(),
        state,
        consent: asks.then_some(summary),
        permissions,
        limits,
        facts,
    };
    Some(entry(manifest, tag, community))
}

/// 倉庫的預覽圖只有卡片本身；四周補上透明邊，與在這台電腦上畫的縮圖同樣大小。
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn framed(image: &PreviewImage, size: WidgetSize, outset_dip: f32) -> ManagerThumbnail {
    let scale = image.width as f32 / size.dip_dimensions().0;
    let margin = (outset_dip.clamp(0.0, 64.0) * scale).round() as u32;
    let (width, height) = (image.width + margin * 2, image.height + margin * 2);
    let mut bgra_pixels = Vec::with_capacity(width as usize * height as usize * 4);
    let edge = vec![0_u8; margin as usize * 4];
    let band = vec![0_u8; margin as usize * width as usize * 4];
    bgra_pixels.extend_from_slice(&band);
    for row in image.bgra.chunks_exact(image.width as usize * 4) {
        bgra_pixels.extend_from_slice(&edge);
        bgra_pixels.extend_from_slice(row);
        bgra_pixels.extend_from_slice(&edge);
    }
    bgra_pixels.extend_from_slice(&band);
    ManagerThumbnail {
        width_px: width,
        height_px: height,
        bgra_pixels,
        image: None,
        outset_dip: margin as f32 / scale,
        revision: 0,
        sample: true,
    }
}

/// 停用而且已經不在清單上的小工具。
fn delisted_entry(
    installed: &WidgetManifest,
    tag: String,
    reason: String,
) -> ManagerAvailableWidget {
    let mut manifest = installed.clone();
    let widget = &installed.widget;
    let community = CommunityWidget {
        id: widget.id.clone(),
        author: widget.author.clone(),
        state: CommunityState::Disabled { reason },
        consent: None,
        permissions: Vec::new(),
        limits: "已停止載入。解除安裝時會一併刪除它的資料。".to_string(),
        facts: vec![
            fact("作者", &widget.author),
            fact("版本", &widget.version.to_string()),
        ],
    };
    manifest.widget.id = format!("{COMMUNITY_ID_PREFIX}{}", widget.id);
    entry(manifest, tag, community)
}

fn entry(
    manifest: WidgetManifest,
    content_tag: String,
    community: CommunityWidget,
) -> ManagerAvailableWidget {
    let category =
        deskkit_common::default_category_for(&manifest.widget.id, &manifest.widget.category, &[])
            .to_string();
    ManagerAvailableWidget {
        entry: ManagerWidgetEntry {
            instance_key: manifest.widget.id.clone(),
            instance_index: 1,
            source: PackageSource::UserInstalled,
            enabled: false,
            selected_size: manifest.widget.default_size,
            config_values: BTreeMap::new(),
            status_note: None,
            load_failed: false,
            safe_mode_paused: false,
            card_changed_settings: Vec::new(),
            content_tag,
            tone_override: None,
            category_id: category,
            font_override: None,
            manifest,
        },
        removed: false,
        community: Some(Arc::new(community)),
    }
}

/// 只供清單使用的 Manifest：樣式變成款式選項，展示架才能用與已安裝的小工具相同的方式列出。
fn listing_manifest(widget: &StoreWidget) -> Option<WidgetManifest> {
    let styles = &widget.latest.styles;
    let sizes: Vec<WidgetSize> = WidgetSize::ALL
        .into_iter()
        .filter(|size| styles.iter().any(|style| style.sizes().contains(size)))
        .collect();
    let first = sizes.first().copied()?;
    let options: Vec<serde_json::Value> = styles
        .iter()
        .map(|style| {
            let own = style.sizes();
            let absent = sizes.iter().filter(|size| !own.contains(size));
            let absent: Vec<&str> = absent.map(|size| size_name(*size)).collect();
            serde_json::json!({ "value": style.value, "label": style.label, "same_at": absent })
        })
        .collect();
    let release = &widget.latest;
    let manifest = serde_json::json!({
        "widget": {
            "id": format!("{COMMUNITY_ID_PREFIX}{}", widget.id),
            "name": widget.name,
            "version": release.version,
            "min_host_version": release.min_host_version,
            "sizes": sizes.iter().map(|size| size_name(*size)).collect::<Vec<_>>(),
            "default_size": size_name(first),
            "description": widget.description,
            "author": widget.owner,
            "category": widget.category,
        },
        "refresh": { "mode": "on_wakeup", "preferred_interval_ms": 60_000 },
        "config": [{
            "key": STYLE_KEY,
            "label": "樣式",
            "type": "choice",
            "presentation": "tiles",
            "options": options,
        }],
    });
    serde_json::from_value(manifest)
        .map_err(|err| tracing::warn!(id = %widget.id, error = %err, "社群清單的項目無法列出"))
        .ok()
}

fn fact(label: &str, value: &str) -> CommunityFact {
    CommunityFact {
        label: label.to_string(),
        value: value.to_string(),
        url: None,
    }
}

fn link(label: &str, value: &str, url: &str) -> CommunityFact {
    CommunityFact {
        url: Some(url.to_string()),
        ..fact(label, value)
    }
}

/// 下載大小：小於 1 MB 時以 KB 表示。
fn size_text(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * KB;
    if bytes < MB {
        format!("{} KB", bytes.div_ceil(KB))
    } else {
        let tenths = bytes.saturating_mul(10) / MB;
        format!("{}.{} MB", tenths / 10, tenths % 10)
    }
}

/// 它不能做的事。
fn limits_text(
    items: &[PermissionItem],
    permissions: &deskkit_common::ManifestPermissionsSection,
) -> String {
    let mut cannot = vec!["不能連網", "不能讀取你的檔案"];
    if !permissions.open_uri {
        cannot.push("不能開啟網站");
    }
    if permissions.host_actions.is_empty() {
        cannot.push("不能開啟其他程式");
    }
    let lead = if items.is_empty() {
        "不需要任何權限，只顯示畫面。"
    } else {
        ""
    };
    format!(
        "{lead}{}。在沙盒中執行，只拿得到這裡列出的項目。",
        cannot.join("、")
    )
}

/// 沒有清單可列時的說明卡片。
fn status_card(status: ListStatus, refreshing: bool) -> CommunityCard {
    let card = |title: &str, paragraphs: &[&str], button: &str| CommunityCard {
        title: title.to_string(),
        paragraphs: paragraphs.iter().map(ToString::to_string).collect(),
        button: button.to_string(),
        busy: false,
    };
    if refreshing && status != ListStatus::NotConnected {
        return CommunityCard {
            busy: true,
            ..card(
                "正在取得社群清單…",
                &["從 GitHub 下載清單並核對簽章，通常只要幾秒鐘。"],
                "連線中…",
            )
        };
    }
    let safe = "已安裝的小工具不受影響。";
    match status {
        ListStatus::NotConfigured | ListStatus::NotConnected => card(
            "瀏覽社群小工具",
            &[
                "社群小工具由其他使用者製作，原始碼公開，上架前經過自動檢查與人工審查。安裝時在這台電腦上編譯，並在沙盒中執行。",
                "瀏覽時 DeskKit 會向 GitHub 下載清單與預覽圖。不會送出你的帳號、裝置或使用資料；GitHub 會看到你的 IP 位址。在你按下按鈕之前，不會連線。",
            ],
            "連線並瀏覽",
        ),
        ListStatus::Loading | ListStatus::Ready { .. } => card(
            "目前沒有社群小工具",
            &["清單上還沒有可以安裝的小工具。"],
            "重新整理",
        ),
        ListStatus::Offline => card(
            "目前無法連線",
            &["請確認網路連線後再試一次。", safe],
            "重試",
        ),
        ListStatus::NeedsNewerApp => card(
            "需要較新的 DeskKit",
            &["社群清單使用較新的格式。請到「系統」更新 DeskKit。", safe],
            "重試",
        ),
        ListStatus::Refused => card(
            "清單沒有通過驗證",
            &["為了安全，DeskKit 沒有使用這份清單。請稍後再試一次。", safe],
            "重試",
        ),
        ListStatus::Failed => card(
            "暫時無法取得社群清單",
            &["GitHub 或這台電腦暫時無法處理。請稍後再試一次。", safe],
            "重試",
        ),
    }
}

/// 還有上次的清單可以顯示時的提示。
fn status_notice(status: ListStatus, when: &str) -> Option<String> {
    let lead = match status {
        ListStatus::Offline => "目前無法連線",
        ListStatus::NeedsNewerApp => "新的清單需要較新的 DeskKit",
        ListStatus::Refused => "新的清單沒有通過驗證",
        ListStatus::Failed => "暫時無法更新清單",
        ListStatus::Ready { stale: true } => "清單超過 30 天沒有更新",
        _ => return None,
    };
    Some(format!(
        "{lead}，顯示的是{}的清單。已安裝的小工具不受影響。",
        spaced(when)
    ))
}

/// 安裝完成的訊息。
pub fn installed_message(name: &str, update: bool) -> String {
    if update {
        format!("已更新「{name}」")
    } else {
        format!("已安裝「{name}」，可以從小工具庫加到桌面")
    }
}

pub mod preview;
#[cfg(test)]
pub mod tests;
