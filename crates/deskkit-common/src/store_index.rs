//! 社群小工具清單（`v1/index.json`）：驗簽、解析、防重放與撤銷比對。
//!
//! 規格見 `docs/WIDGET_STORE_DESIGN.md` 第 3.2、3.5、3.8 節。這裡全部是純函式，不連網也不碰檔案。
//!
//! - 順序固定：大小 → 簽章 → `schema` → `sequence` → 撤銷 → 小工具清單。沒有通過簽章的位元組不會進到
//!   JSON 解析器。
//! - **撤銷與小工具清單分開處理**：清單被拒絕時，同一份檔案裡的撤銷仍然要套用（[`OpenedIndex`]）。
//! - 小工具清單**任何一項不合就整份拒絕**，不會只略過有問題的那一筆。唯一的例外是「這個版本的 `DeskKit` 還不認識的
//!   權限、尺寸或類別」：只有在該小工具本來就要求更新的 `DeskKit` 時才容許（標成不能安裝），否則舊版會因為一個
//!   新小工具而看不到整份清單。
//! - 清單釘住每個檔案的 SHA-256，所以簽了清單等於簽了全部內容。
//!
//! 社群倉庫與它的金鑰**還不存在**：[`shipped_store`] 目前回傳 `None`，整個社群功能是關閉的。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashSet};

use ed25519_dalek::{Signature, VerifyingKey};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::category::BUILTIN_CATEGORIES;
use crate::consent::{self, ConsentSummary};
use crate::host_actions::{
    PERM_AUDIO_CONTROL, PERM_MEDIA_CONTROL, is_known_host_action_permission,
    is_valid_link_domain_pattern,
};
use crate::notify_policy::is_stripped;
use crate::package::{ExpectedSourceDigests, is_reserved_widget_id};
use crate::widget_id::is_valid_widget_id;
use crate::{
    FilesystemPermission, MAX_WIDGET_DESCRIPTION_CHARS, MAX_WIDGET_NAME_CHARS,
    ManifestPermissionsSection, WidgetManifest, WidgetSize, check_display_text,
    is_known_telemetry_channel, is_wit_version_compatible,
};

/// 看得懂的清單格式版本。
pub const STORE_SCHEMA: u64 = 1;
/// `index.json` 的大小上限。
pub const MAX_INDEX_BYTES: usize = 2 * 1024 * 1024;
/// `index.json.sig`：Ed25519 簽章的 64 個原始位元組。
pub const SIGNATURE_BYTES: usize = 64;
/// 單一 `.dkwidget` 的大小上限。
pub const MAX_STORE_PACKAGE_BYTES: u64 = 2 * 1024 * 1024;
/// 單一 `previews.zip` 的大小上限。
pub const MAX_STORE_PREVIEWS_BYTES: u64 = 2 * 1024 * 1024;
/// 清單最多列出的小工具數。
pub const MAX_STORE_WIDGETS: usize = 2000;
/// 單一小工具最多的樣式數。
pub const MAX_STORE_STYLES: usize = 16;
/// 撤銷原因的字數上限。
const MAX_REASON_CHARS: usize = 120;
/// 授權識別碼（SPDX）的長度上限。
const MAX_LICENSE_CHARS: usize = 64;
/// 單一權限清單的項目上限。
const MAX_PERMISSION_ENTRIES: usize = 32;

/// 社群倉庫（`擁有者/名稱`）。**尚未設定**：倉庫還沒有建立。
const SHIPPED_STORE_REPO: &str = "";
/// 內建的公鑰（64 個十六進位字元）：使用中的與備用的。**尚未設定**：金鑰還沒有產生。
const SHIPPED_STORE_KEYS: [&str; 2] = ["", ""];

/// 社群倉庫的位置與可接受的公鑰。只能經由 [`StoreConfig::new`] 建立，因此一定是完整而合法的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreConfig {
    repo: String,
    keys: Vec<VerifyingKey>,
}

impl StoreConfig {
    /// 建立設定；倉庫名稱不合法、沒有公鑰、任何一把公鑰不合法或是弱公鑰時回傳 `None`。
    #[must_use]
    pub fn new(repo: &str, keys: &[[u8; 32]]) -> Option<Self> {
        let (owner, name) = repo.split_once('/')?;
        if !is_account_name(owner) || !is_path_token(name) || keys.is_empty() {
            return None;
        }
        let keys = keys
            .iter()
            .map(|bytes| {
                VerifyingKey::from_bytes(bytes)
                    .ok()
                    .filter(|key| !key.is_weak())
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            repo: repo.to_string(),
            keys,
        })
    }

    /// 以十六進位公鑰建立（內建設定與測試資料使用）；任何一把看不懂就回傳 `None`。
    #[must_use]
    pub fn from_hex(repo: &str, keys: &[&str]) -> Option<Self> {
        let keys = keys
            .iter()
            .map(|text| decode_key(text))
            .collect::<Option<Vec<_>>>()?;
        Self::new(repo, &keys)
    }

    /// 倉庫（`擁有者/名稱`）。
    #[must_use]
    pub fn repo(&self) -> &str {
        &self.repo
    }

    /// 清單網址（專用分支 `index`）。
    #[must_use]
    pub fn index_url(&self) -> String {
        format!(
            "https://raw.githubusercontent.com/{}/index/v{STORE_SCHEMA}/index.json",
            self.repo
        )
    }

    /// 清單簽章的網址。
    #[must_use]
    pub fn signature_url(&self) -> String {
        format!("{}.sig", self.index_url())
    }

    /// 倉庫發行檔的網址前綴；套件與預覽圖只能來自這裡。
    fn release_prefix(&self) -> String {
        format!("https://github.com/{}/releases/download/", self.repo)
    }

    /// 倉庫網頁的網址前綴（原始碼與審查紀錄）。
    fn page_prefix(&self) -> String {
        format!("https://github.com/{}/", self.repo)
    }
}

/// 內建的社群倉庫設定；倉庫與金鑰還沒有建立，因此目前一律是 `None`（社群功能完全關閉）。
#[must_use]
pub fn shipped_store() -> Option<StoreConfig> {
    if SHIPPED_STORE_REPO.is_empty() {
        return None;
    }
    StoreConfig::from_hex(SHIPPED_STORE_REPO, &SHIPPED_STORE_KEYS)
}

fn decode_key(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(text.get(index * 2..index * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// 索引或小工具清單被拒絕的原因（英文細節寫入日誌）。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IndexError {
    /// 清單超過大小上限
    #[error("the index is larger than {MAX_INDEX_BYTES} bytes")]
    TooLarge,
    /// 簽章格式不對，或不是任何一把內建公鑰簽的
    #[error("the index signature is not valid")]
    BadSignature,
    /// 清單格式比這個版本的 `DeskKit` 新（或看不懂）
    #[error("the index uses schema {0}, which this DeskKit does not understand")]
    UnknownSchema(u64),
    /// 清單比看過的舊（重放）
    #[error("the index has sequence {found}, older than the {seen} already seen")]
    Replayed {
        /// 看過的最大值
        seen: u64,
        /// 這份清單的值
        found: u64,
    },
    /// 內容不合規則
    #[error("the index content is not valid: {0}")]
    Invalid(String),
}

fn invalid(detail: impl Into<String>) -> IndexError {
    IndexError::Invalid(detail.into())
}

/// 一個釘住雜湊的下載檔。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StoreFile {
    /// 下載網址（一定在倉庫的 `releases/download/` 之下）
    pub url: String,
    /// 大小（位元組）
    pub size: u64,
    /// SHA-256（64 個小寫十六進位字元）
    pub sha256: String,
}

/// 清單宣告的權限（只供安裝前顯示；真正生效的是套件裡的 `manifest.toml`）。
///
/// 看不懂的欄位一律拒絕：可能是這個版本沒有顯示出來的權限。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorePermissions {
    /// 遙測頻道
    pub telemetry: Vec<String>,
    /// 檔案系統權限
    pub filesystem: FilesystemPermission,
    /// 寫入剪貼簿
    pub clipboard_write: bool,
    /// 可以開啟的網域（空的代表不能開啟連結）
    pub open_uri_domains: Vec<String>,
    /// 宿主動作
    pub host_actions: Vec<String>,
}

impl StorePermissions {
    /// 轉成 Manifest 的權限區段（權限說明與同意面板共用同一份文字）。
    #[must_use]
    pub fn to_manifest(&self) -> ManifestPermissionsSection {
        ManifestPermissionsSection {
            telemetry: self.telemetry.clone(),
            filesystem: self.filesystem,
            clipboard_write: self.clipboard_write,
            open_uri: !self.open_uri_domains.is_empty(),
            open_uri_domains: self.open_uri_domains.clone(),
            host_actions: self.host_actions.clone(),
            ..ManifestPermissionsSection::default()
        }
    }

    /// 套件的 `manifest.toml` 是否與清單宣告的權限完全相同（順序不拘）；清單沒有欄位可寫的權限
    /// （連網、通知）只要出現就不相同。
    #[must_use]
    pub fn matches(&self, manifest: &ManifestPermissionsSection) -> bool {
        fn set(items: &[String]) -> HashSet<&str> {
            items.iter().map(String::as_str).collect()
        }
        set(&self.telemetry) == set(&manifest.telemetry)
            && self.filesystem == manifest.filesystem
            && self.clipboard_write == manifest.clipboard_write
            && set(&self.open_uri_domains) == set(&manifest.open_uri_domains)
            && manifest.open_uri != self.open_uri_domains.is_empty()
            && set(&self.host_actions) == set(&manifest.host_actions)
            && manifest.network_http.is_empty()
            && !manifest.notifications
    }
}

/// 一種樣式。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StoreStyle {
    /// 設定值（也是預覽圖檔名的開頭）
    pub value: String,
    /// 顯示名稱
    pub label: String,
    /// 支援的尺寸
    #[serde(rename = "sizes")]
    size_names: Vec<String>,
}

impl StoreStyle {
    /// 支援的尺寸（略過這個版本不認識的；見模組說明）。
    #[must_use]
    pub fn sizes(&self) -> Vec<WidgetSize> {
        self.size_names
            .iter()
            .filter_map(|name| parse_size(name))
            .collect()
    }

    /// `previews.zip` 裡這種樣式可以有的全部檔名。
    pub fn preview_names(&self) -> impl Iterator<Item = String> + '_ {
        self.size_names.iter().flat_map(|size| {
            ["dark", "light"].map(|theme| format!("{}_{size}_{theme}.png", self.value))
        })
    }

    /// 預覽圖在 `previews.zip` 裡的檔名。
    #[must_use]
    pub fn preview_name(&self, size: WidgetSize, dark: bool) -> String {
        let theme = if dark { "dark" } else { "light" };
        format!("{}_{}_{theme}.png", self.value, size_name(size))
    }
}

/// 尺寸在清單與預覽圖檔名中的寫法。
#[must_use]
pub const fn size_name(size: WidgetSize) -> &'static str {
    match size {
        WidgetSize::Small2x2 => "small_2x2",
        WidgetSize::Medium4x2 => "medium_4x2",
        WidgetSize::Large4x4 => "large_4x4",
        WidgetSize::XLarge6x4 => "xlarge_6x4",
        WidgetSize::Narrow1x2 => "narrow_1x2",
        WidgetSize::Short2x1 => "short_2x1",
        WidgetSize::Tall2x4 => "tall_2x4",
    }
}

fn parse_size(name: &str) -> Option<WidgetSize> {
    WidgetSize::ALL
        .into_iter()
        .find(|size| size_name(*size) == name)
}

/// 最新版本的內容。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StoreRelease {
    /// 版本
    pub version: Version,
    /// 發布日期（`YYYY-MM-DD`）
    pub published: String,
    /// 最低 `DeskKit` 版本
    pub min_host_version: Version,
    /// 建置時的 WIT 介面版本
    pub wit_version: Version,
    /// `.dkwidget`
    pub package: StoreFile,
    /// 套件內 `manifest.toml` 的 SHA-256
    pub manifest_sha256: String,
    /// 套件內 `widget.wasm` 的 SHA-256
    pub wasm_sha256: String,
    /// 權限
    pub permissions: StorePermissions,
    /// 樣式
    pub styles: Vec<StoreStyle>,
    /// `previews.zip`
    pub previews: StoreFile,
}

impl StoreRelease {
    /// 這個版本能否安裝在指定的宿主上（只比較 major.minor.patch，與 Manifest 的規則相同）。
    #[must_use]
    pub fn runs_on(&self, host: &Version, host_wit: &Version) -> bool {
        self.min_host_version <= Version::new(host.major, host.minor, host.patch)
            && is_wit_version_compatible(&self.wit_version, host_wit)
    }

    /// 安裝時要求的雜湊（沿用 `wgt install` 的比對）。
    #[must_use]
    pub fn expected_digests(&self) -> ExpectedSourceDigests {
        ExpectedSourceDigests {
            manifest_sha256: Some(self.manifest_sha256.clone()),
            wasm_sha256: Some(self.wasm_sha256.clone()),
        }
    }
}

/// 清單上的一個小工具。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StoreWidget {
    /// 小工具 ID
    pub id: String,
    /// 顯示名稱
    pub name: String,
    /// 一句說明
    pub description: String,
    /// 類別（內建識別鍵；較新版本才有的歸到「未分類」）
    pub category: String,
    /// 擁有者的 GitHub 帳號
    pub owner: String,
    /// 授權（SPDX 識別碼）
    pub license: String,
    /// 原始碼網頁
    pub source: String,
    /// 審查紀錄網頁
    pub review: String,
    /// 最新版本
    pub latest: StoreRelease,
}

impl StoreWidget {
    /// 同意面板的內容；`installed` 為目前已安裝版本的 Manifest（用來標出新增的權限）。
    #[must_use]
    pub fn consent_summary(&self, installed: Option<&WidgetManifest>) -> ConsentSummary {
        let (items, removed_titles) = consent::compare_permissions(
            &self.latest.permissions.to_manifest(),
            installed.map(|manifest| &manifest.permissions),
        );
        ConsentSummary {
            widget_id: self.id.clone(),
            name: self.name.clone(),
            version: self.latest.version.clone(),
            author: Some(self.owner.clone()),
            replaces_version: installed.map(|manifest| manifest.widget.version.clone()),
            claims_official_id: false,
            items,
            removed_titles,
        }
    }

    /// 下載並解開的套件是否就是清單描述的這一個（雜湊另外比對）：ID、版本與權限必須相同，
    /// 使用者同意的內容才等於真正生效的內容。
    #[must_use]
    pub fn describes(&self, manifest: &WidgetManifest) -> bool {
        manifest.widget.id == self.id
            && manifest.widget.version == self.latest.version
            && manifest.widget.min_host_version == self.latest.min_host_version
            && self.latest.permissions.matches(&manifest.permissions)
    }
}

/// 通過驗證的小工具清單。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreIndex {
    /// 發布序號，只增不減
    pub sequence: u64,
    /// 小工具
    pub widgets: Vec<StoreWidget>,
}

impl StoreIndex {
    /// 依 ID 取得。
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&StoreWidget> {
        self.widgets.iter().find(|widget| widget.id == id)
    }
}

/// 一份 `widget.wasm` 被撤銷的紀錄。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoreRevocation {
    /// 小工具 ID（只供顯示；比對的是雜湊）
    pub id: String,
    /// 給使用者看的原因；沒有可顯示的原因時為空
    pub reason: String,
    /// 日期（`YYYY-MM-DD`）；格式不對時為空
    pub date: String,
    /// 最後一次列出它的索引序號
    pub sequence: u64,
}

/// 看過的所有撤銷（鍵為 `widget.wasm` 的雜湊）。只增加；較新的索引明確取消時才移除。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RevocationSet {
    entries: BTreeMap<String, StoreRevocation>,
}

impl RevocationSet {
    /// 這份 `widget.wasm` 是否已被撤銷。比對的是雜湊，不是 ID 或來源：自己拿檔案安裝的同一份也算。
    #[must_use]
    pub fn find(&self, wasm_sha256: &str) -> Option<&StoreRevocation> {
        self.entries.get(&wasm_sha256.to_ascii_lowercase())
    }

    /// 是否沒有任何撤銷。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 併入一份索引的撤銷。索引沒有列出的舊紀錄保留。
    pub fn apply(&mut self, update: RevocationUpdate) {
        for hash in &update.withdrawn {
            if self
                .entries
                .get(hash)
                .is_some_and(|entry| entry.sequence < update.sequence)
            {
                self.entries.remove(hash);
            }
        }
        // 同一份索引同時列在兩邊的，以撤銷為準
        self.entries.extend(update.revoked);
    }
}

/// 一份索引對撤銷的變更。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RevocationUpdate {
    sequence: u64,
    revoked: BTreeMap<String, StoreRevocation>,
    withdrawn: Vec<String>,
}

/// 簽章、`schema` 與序號都正確的索引。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedIndex {
    /// 發布序號
    pub sequence: u64,
    /// 撤銷的變更：不論清單是否被拒絕都要套用
    pub revocations: RevocationUpdate,
    /// 小工具清單，或整份被拒絕的原因
    pub listing: Result<StoreIndex, IndexError>,
}

/// 索引最外層；每一部分各自解析，其中一部分壞掉不影響其他部分。
#[derive(Deserialize)]
struct Envelope {
    sequence: u64,
    #[serde(default)]
    generated: Value,
    #[serde(default)]
    widgets: Value,
    #[serde(default)]
    revoked: Value,
    #[serde(default)]
    revocations_withdrawn: Value,
}

/// 驗證並解析索引。`seen_sequence` 為這台電腦看過的最大序號（沒看過時為 0）。
///
/// # Errors
/// 大小、簽章、`schema` 或序號不合時回傳 [`IndexError`]：整份檔案都不採用，包含撤銷。小工具清單的錯誤放在
/// [`OpenedIndex::listing`]。
pub fn open_index(
    config: &StoreConfig,
    bytes: &[u8],
    signature: &[u8],
    seen_sequence: u64,
    host: &Version,
    host_wit: &Version,
) -> Result<OpenedIndex, IndexError> {
    #[derive(Deserialize)]
    struct Header {
        schema: u64,
    }
    if bytes.len() > MAX_INDEX_BYTES {
        return Err(IndexError::TooLarge);
    }
    verify_signature(config, bytes, signature)?;
    // 先只看格式版本：看不懂的格式不必符合這裡的欄位
    let header: Header = serde_json::from_slice(bytes).map_err(|e| invalid(e.to_string()))?;
    if header.schema != STORE_SCHEMA {
        return Err(IndexError::UnknownSchema(header.schema));
    }
    let envelope: Envelope = serde_json::from_slice(bytes).map_err(|e| invalid(e.to_string()))?;
    if envelope.sequence == 0 {
        return Err(invalid("sequence must start at 1"));
    }
    if envelope.sequence < seen_sequence {
        return Err(IndexError::Replayed {
            seen: seen_sequence,
            found: envelope.sequence,
        });
    }
    Ok(OpenedIndex {
        sequence: envelope.sequence,
        revocations: read_revocations(&envelope),
        listing: read_listing(config, envelope, host, host_wit),
    })
}

/// 盡量讀出撤銷：格式不對的項目只略過自己，雜湊正確就算數。
fn read_revocations(envelope: &Envelope) -> RevocationUpdate {
    let hashes = |value: Option<&Value>| -> Vec<String> {
        value
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_ascii_lowercase)
            .filter(|hash| is_sha256(hash))
            .collect()
    };
    let mut revoked = BTreeMap::new();
    for item in envelope.revoked.as_array().into_iter().flatten() {
        let text = |field: &str, ok: &dyn Fn(&str) -> bool| {
            item.get(field)
                .and_then(Value::as_str)
                .filter(|text| ok(text))
                .unwrap_or_default()
                .to_string()
        };
        let entry = StoreRevocation {
            id: text("id", &is_valid_widget_id),
            reason: text("reason", &|reason| {
                check_text("reason", reason, MAX_REASON_CHARS, true).is_ok()
            }),
            date: text("date", &is_date),
            sequence: envelope.sequence,
        };
        for hash in hashes(item.get("wasm_sha256")) {
            revoked.insert(hash, entry.clone());
        }
    }
    RevocationUpdate {
        sequence: envelope.sequence,
        revoked,
        withdrawn: hashes(Some(&envelope.revocations_withdrawn)),
    }
}

fn verify_signature(
    config: &StoreConfig,
    bytes: &[u8],
    signature: &[u8],
) -> Result<(), IndexError> {
    let raw: &[u8; SIGNATURE_BYTES] = signature.try_into().map_err(|_| IndexError::BadSignature)?;
    let signature = Signature::from_bytes(raw);
    // `verify_strict`：拒絕同一內容的其他變形簽章
    if config
        .keys
        .iter()
        .any(|key| key.verify_strict(bytes, &signature).is_ok())
    {
        Ok(())
    } else {
        Err(IndexError::BadSignature)
    }
}

fn read_listing(
    config: &StoreConfig,
    envelope: Envelope,
    host: &Version,
    host_wit: &Version,
) -> Result<StoreIndex, IndexError> {
    if !envelope.generated.as_str().is_some_and(is_utc_timestamp) {
        return Err(invalid("generated is not a UTC timestamp"));
    }
    let widgets: Vec<StoreWidget> =
        serde_json::from_value(envelope.widgets).map_err(|e| invalid(e.to_string()))?;
    if widgets.len() > MAX_STORE_WIDGETS {
        return Err(invalid("too many widgets"));
    }
    let mut ids = HashSet::new();
    for widget in &widgets {
        let known_host = widget.latest.runs_on(host, host_wit);
        check_widget(config, widget, known_host)
            .map_err(|detail| invalid(format!("widget '{}': {detail}", widget.id)))?;
        if !ids.insert(widget.id.as_str()) {
            return Err(invalid(format!("widget '{}' is listed twice", widget.id)));
        }
    }
    Ok(StoreIndex {
        sequence: envelope.sequence,
        widgets,
    })
}

/// `known_host`：這個版本的 `DeskKit` 裝得了它，因此清單裡的每個名稱都必須認得。
fn check_widget(
    config: &StoreConfig,
    widget: &StoreWidget,
    known_host: bool,
) -> Result<(), String> {
    if !is_valid_widget_id(&widget.id) {
        return Err("the id is not valid".to_string());
    }
    if is_reserved_widget_id(&widget.id) {
        return Err("the id uses the prefix reserved for official widgets".to_string());
    }
    check_text("name", &widget.name, MAX_WIDGET_NAME_CHARS, true)?;
    check_text(
        "description",
        &widget.description,
        MAX_WIDGET_DESCRIPTION_CHARS,
        false,
    )?;
    if !is_account_name(&widget.owner) {
        return Err("owner is not a GitHub account name".to_string());
    }
    if widget.license.is_empty()
        || widget.license.len() > MAX_LICENSE_CHARS
        || !widget.license.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b' ' | b'(' | b')')
        })
    {
        return Err("license is not an SPDX expression".to_string());
    }
    let builtin = BUILTIN_CATEGORIES.iter().any(|c| c.id == widget.category);
    if !builtin && (known_host || !is_vocabulary_word(&widget.category)) {
        return Err("category is not a built-in category".to_string());
    }
    let commit = widget
        .source
        .strip_prefix(&format!("{}tree/", config.page_prefix()))
        .and_then(|rest| rest.strip_suffix(&format!("/widgets/{}", widget.id)));
    if !commit.is_some_and(|c| c.len() == 40 && c.bytes().all(is_lower_hex)) {
        return Err("source is not this widget's folder at a full commit hash".to_string());
    }
    let pull = widget
        .review
        .strip_prefix(&format!("{}pull/", config.page_prefix()));
    if !pull.is_some_and(|n| (1..=9).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit())) {
        return Err("review is not a pull request of the store repository".to_string());
    }
    check_release(config, &widget.id, &widget.latest, known_host)
}

fn check_release(
    config: &StoreConfig,
    id: &str,
    release: &StoreRelease,
    known_host: bool,
) -> Result<(), String> {
    if !release.version.build.is_empty() || !release.version.pre.is_empty() {
        return Err("version must be a plain major.minor.patch".to_string());
    }
    if !is_date(&release.published) {
        return Err("published is not a date".to_string());
    }
    // 標籤與檔名都由 ID 與版本決定，所以網址只有一種正確的寫法
    let version = &release.version;
    let folder = format!("{}{id}-{version}/", config.release_prefix());
    let short = id.rsplit('.').next().unwrap_or(id);
    check_file(
        "package",
        &release.package,
        &format!("{folder}{short}-{version}.dkwidget"),
        MAX_STORE_PACKAGE_BYTES,
    )?;
    check_file(
        "previews",
        &release.previews,
        &format!("{folder}previews.zip"),
        MAX_STORE_PREVIEWS_BYTES,
    )?;
    if !is_sha256(&release.manifest_sha256) || !is_sha256(&release.wasm_sha256) {
        return Err("manifest_sha256 or wasm_sha256 is not a SHA-256".to_string());
    }
    check_permissions(&release.permissions, known_host)?;
    if release.styles.is_empty() || release.styles.len() > MAX_STORE_STYLES {
        return Err("styles must list 1 to 16 styles".to_string());
    }
    // 會成為檔名，所以不分大小寫；`mode` 與樣式組出相同的名稱時也在這裡擋下
    let mut values = HashSet::new();
    for style in &release.styles {
        check_style(style, known_host)?;
        if !values.insert(style.value.to_ascii_lowercase()) {
            return Err(format!("style '{}' is listed twice", style.value));
        }
    }
    Ok(())
}

fn check_style(style: &StoreStyle, known_host: bool) -> Result<(), String> {
    // 會組成預覽圖檔名：只收不會碰到路徑的字元
    if style.value.is_empty()
        || style.value.len() > 64
        || !style
            .value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("a style value is not a plain identifier".to_string());
    }
    check_text("style label", &style.label, 32, true)?;
    let unique: HashSet<&str> = style.size_names.iter().map(String::as_str).collect();
    if unique.is_empty() || unique.len() != style.size_names.len() || unique.len() > 16 {
        return Err(format!("style '{}' has no valid size list", style.value));
    }
    if let Some(name) = style.size_names.iter().find(|n| parse_size(n).is_none()) {
        if known_host || !is_vocabulary_word(name) {
            return Err(format!("style '{}' has an unknown size", style.value));
        }
    }
    Ok(())
}

fn check_permissions(permissions: &StorePermissions, known_host: bool) -> Result<(), String> {
    for list in [
        &permissions.telemetry,
        &permissions.open_uri_domains,
        &permissions.host_actions,
    ] {
        let unique: HashSet<&str> = list.iter().map(String::as_str).collect();
        if unique.len() != list.len() || list.len() > MAX_PERMISSION_ENTRIES {
            return Err("a permission list is too long or repeats an entry".to_string());
        }
    }
    for channel in &permissions.telemetry {
        if !is_known_telemetry_channel(channel) && (known_host || !is_vocabulary_word(channel)) {
            return Err("unknown telemetry channel".to_string());
        }
    }
    for domain in &permissions.open_uri_domains {
        if !is_valid_link_domain_pattern(domain) {
            return Err("open_uri_domains has an entry that is not a domain".to_string());
        }
    }
    for action in &permissions.host_actions {
        // 社群小工具只能控制媒體與音量（設計 3.4）；這個版本認得的其他動作一律不收
        let allowed = [PERM_MEDIA_CONTROL, PERM_AUDIO_CONTROL].contains(&action.as_str());
        let from_newer =
            !known_host && !is_known_host_action_permission(action) && is_vocabulary_word(action);
        if !allowed && !from_newer {
            return Err("host_actions has an action community widgets may not use".to_string());
        }
    }
    Ok(())
}

fn check_file(
    field: &str,
    file: &StoreFile,
    expected_url: &str,
    max_bytes: u64,
) -> Result<(), String> {
    if file.url != expected_url {
        return Err(format!("{field}.url must be {expected_url}"));
    }
    if file.size == 0 || file.size > max_bytes {
        return Err(format!("{field}.size is out of range"));
    }
    if !is_sha256(&file.sha256) {
        return Err(format!("{field}.sha256 is not a SHA-256"));
    }
    Ok(())
}

/// 顯示文字：長度、控制字元與看不見的字元（可用來偽裝名稱）。
fn check_text(field: &str, value: &str, max_chars: usize, required: bool) -> Result<(), String> {
    if required && value.trim().is_empty() {
        return Err(format!("{field} is empty"));
    }
    if value.chars().any(is_stripped) {
        return Err(format!("{field} has invisible characters"));
    }
    check_display_text(field, value, max_chars).map_err(|e| e.to_string())
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(is_lower_hex)
}

fn is_lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

/// GitHub 帳號名稱：英數字與單一連字號，最長 39 字。
fn is_account_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 39
        && !text.starts_with('-')
        && !text.ends_with('-')
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// 網址路徑的一段：不含任何需要編碼的字元，也不是 `.` 或 `..`。
fn is_path_token(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 200
        && !text.bytes().all(|b| b == b'.')
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// 較新版本才有的頻道、動作或尺寸名稱：至少要像個名稱。
fn is_vocabulary_word(text: &str) -> bool {
    is_path_token(text) && text.len() <= 48
}

/// `YYYY-MM-DD`，而且那一天存在。
fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let (Some(year), Some(month), Some(day)) = (
        digits(&bytes[..4]),
        digits(&bytes[5..7]),
        digits(&bytes[8..]),
    ) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    year >= 2020 && (1..=last).contains(&day)
}

fn digits(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0u32, |sum, b| {
        b.is_ascii_digit().then(|| sum * 10 + u32::from(b - b'0'))
    })
}

/// `YYYY-MM-DDTHH:MM:SSZ`。
fn is_utc_timestamp(text: &str) -> bool {
    let Some((date, time)) = text.split_once('T') else {
        return false;
    };
    let time = time.as_bytes();
    is_date(date)
        && time.len() == 9
        && time[2] == b':'
        && time[5] == b':'
        && time[8] == b'Z'
        && digits(&time[..2]).is_some_and(|h| h < 24)
        && digits(&time[3..5]).is_some_and(|m| m < 60)
        && digits(&time[6..8]).is_some_and(|s| s < 60)
}

#[cfg(test)]
mod tests;
