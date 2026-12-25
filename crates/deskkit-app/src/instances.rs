//! 桌面上同一小工具的多個實例（`FP-30`）：配置實例鍵、複製、沿用保留中的實例，以及移除後的復原。
//!
//! 每個實例的設定檔（`configs/<鍵>.toml`）、資料（`widget-data/<鍵>/`）、尺寸、色調、字型與位置都以
//! 實例鍵分開存放。配置新鍵時會先清掉該鍵的殘留檔案，所以**不可**配到仍有人使用的鍵：其他情境的
//! 實例、剛移除還能復原的實例，以及保留在磁碟上的實例（見 [`ReservedKeys`]）。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use deskkit_common::package::{PackageRegistry, PackageSource};
use deskkit_common::widget_config::load_instance_config_state;
use deskkit_common::{InstanceKey, ThemeMode, WidgetSize, package_of};
use deskkit_desktop::PersistedLayout;
use deskkit_render::{
    HighContrastPalette, MANAGER_FIRST_WIDGET_TAB, ManagerCenterInput, ManagerInstanceAdd,
    ManagerPreviewFocus, ManagerPreviewOverlay, manager_instance_labels, manager_instance_mode,
    manager_instance_name,
};

use crate::removal::{self, RemovalPaths};
use crate::smart_stack::{self, StackOp, StackSnapshot};
use crate::{
    crash_recovery, load_widget_config_dpapi, persist, save_user_edited_widget_config_dpapi,
};

/// 複製實例時一起帶走的 KV：屬於內容或選擇，不是執行狀態。
///
/// 待辦清單的內容（清空過的清單只有這裡看得出來，不帶走會變回範例項目）、便條紙與磁碟卡片選的磁碟機。
/// 其餘一律不複製：進行中的番茄鐘（`pomodoro_state`）、倒數提醒（`reminder_state`）複製後會響兩次，
/// 第三方小工具的 KV 無從得知內容，也不複製。
const COPIED_KV_KEYS: [&str; 3] = ["notes_v1", "sticky_v1", "disk_space_drive"];

/// 同一小工具已佔用的實例數（第一個的位置永遠保留；與管理中心同一規則，`FP-30`）。
pub fn instance_count_of(persisted: &PersistedLayout, package: &str) -> usize {
    deskkit_common::slots_in_use(
        persisted.enabled_widgets.iter().map(String::as_str),
        package,
    )
}

/// 實例給使用者看的名稱，與管理中心側邊欄相同：卡片顯示的內容；桌面上有同名的才加分辨文字
/// （「記憶體 2」「記憶體 4×2」）。會讀設定檔，不要每個影格呼叫。
pub fn desktop_name(
    registry: &PackageRegistry,
    persisted: &PersistedLayout,
    configs_dir: &Path,
    key: &str,
) -> String {
    let package = package_of(key);
    let Some(pkg) = registry.get(package) else {
        // 例如還沒整併的舊小工具：它的中文名稱，絕不顯示套件識別
        return deskkit_common::family::registry::variant_of_package(key)
            .map_or("小工具", |variant| variant.name)
            .to_string();
    };
    let manifest = &pkg.manifest;
    let defaults = manifest.default_config_map();
    let has_modes = manager_instance_mode(manifest, &defaults).is_some();
    let name_of = |key: &str| {
        if !has_modes {
            return manifest.widget.name.clone();
        }
        // 模式不是機密：不需要解密其他欄位
        persist::flush_path(&configs_dir.join(format!("{key}.toml")));
        let values = load_instance_config_state(configs_dir, manifest, key, None).values;
        manager_instance_name(manifest, &values)
    };
    let mut same: Vec<InstanceKey> = persisted
        .enabled_widgets
        .iter()
        .filter_map(|k| InstanceKey::parse(k))
        .filter(|k| k.package() == package)
        .collect();
    same.sort_by_key(InstanceKey::index);
    let keys: Vec<String> = same.iter().map(ToString::to_string).collect();
    let Some(at) = keys.iter().position(|k| k == key) else {
        return name_of(key);
    };
    let rows: Vec<(String, WidgetSize)> = keys
        .iter()
        .map(|key| {
            let size = persisted.widget_sizes.get(key).copied();
            (name_of(key), size.unwrap_or(manifest.widget.default_size))
        })
        .collect();
    manager_instance_labels(&rows).swap_remove(at)
}

/// 不在桌面上、但不可配給新實例的鍵。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReservedKeys {
    /// 其他情境用到的實例：任何情況都不可覆蓋
    in_scenes: BTreeSet<String>,
    /// 另外要保留的實例：同一種小工具可以沿用，但任何情況都不可覆蓋
    retained: BTreeSet<String>,
    /// 磁碟上仍有設定或資料的額外實例（剛移除、可復原）
    on_disk: BTreeSet<String>,
}

impl ReservedKeys {
    /// `kept` 為啟用中與各情境用到的實例鍵；`retained` 為另外要保留的實例（整併後停用但保留資料的，以及
    /// 尚未收尾的整併寫出的）：加入同模式的小工具時會沿用，但即使序號用完也不會配給新的小工具。
    pub fn collect(kept: &[String], retained: &[String], paths: &RemovalPaths) -> Self {
        let in_scenes: BTreeSet<String> = kept.iter().cloned().collect();
        let retained: BTreeSet<String> = retained
            .iter()
            .filter(|key| !in_scenes.contains(*key))
            .cloned()
            .collect();
        let mut on_disk = removal::extra_instance_keys_on_disk(paths);
        on_disk.retain(|key| !in_scenes.contains(key) && !retained.contains(key));
        Self {
            in_scenes,
            retained,
            on_disk,
        }
    }

    /// 為 `package` 配置新的實例鍵（序號 1 永遠保留給第一個實例，它停用時保留的設定不會被取代）：
    /// 接在桌面上最大的序號之後，避開保留的鍵。真的用完時才重用磁碟上殘留的鍵，情境與保留的鍵不重用。
    fn allocate(&self, enabled: &[String], package: &str) -> Option<String> {
        let mut used: BTreeSet<u16> = enabled
            .iter()
            .chain(&self.in_scenes)
            .chain(&self.retained)
            .filter_map(|key| InstanceKey::parse(key))
            .filter(|key| key.package() == package)
            .map(|key| key.index())
            .collect();
        let last = enabled
            .iter()
            .filter_map(|key| InstanceKey::parse(key))
            .filter(|key| key.package() == package)
            .map(|key| key.index())
            .max()
            .unwrap_or(1);
        let stale: BTreeSet<u16> = self
            .on_disk
            .iter()
            .filter_map(|key| InstanceKey::parse(key))
            .filter(|key| key.package() == package)
            .map(|key| key.index())
            .collect();
        used.insert(1);
        let max = deskkit_common::MAX_INSTANCES_PER_WIDGET;
        let index = (last.saturating_add(1)..=max)
            .chain(2..=max)
            .find(|n| !used.contains(n) && !stale.contains(n))
            .or_else(|| (2..=max).find(|n| !used.contains(n)))?;
        InstanceKey::new(package, index).map(|key| key.to_string())
    }
}

/// 在桌面上再放一個小工具。
pub struct InstanceAdder<'a> {
    pub registry: &'a PackageRegistry,
    pub paths: &'a RemovalPaths,
    pub reserved: ReservedKeys,
}

impl InstanceAdder<'_> {
    /// 管理中心的「加入」與「複製此實例」。回傳放到桌面上的實例鍵（已達上限、套件或尺寸不存在時 `None`）。
    ///
    /// 加入時先沿用保留中的同模式實例（連同它的內容、其他設定、外觀與位置），沒有才新增。樣式一律是
    /// 卡片上看到的那一種。
    pub fn add(&self, persisted: &mut PersistedLayout, add: &ManagerInstanceAdd) -> Option<String> {
        if let Some(source) = &add.copy_of {
            return self.duplicate(persisted, source);
        }
        if let Some(found) = self.retained_match(persisted, add) {
            self.allow_loading(&add.package);
            persisted.enabled_widgets.push(found.key.clone());
            persisted.widget_sizes.insert(found.key.clone(), add.size);
            if found.is_blank {
                write_look(self.registry, &self.paths.configs_dir, &found.key, add);
            } else {
                self.restyle(&found.key, add);
            }
            return Some(found.key);
        }
        let key = self.add_new(persisted, &add.package, add.size)?;
        write_look(self.registry, &self.paths.configs_dir, &key, add);
        Some(key)
    }

    /// 再放一個與 `source_key` 相同的小工具：尺寸、色調、字型與全部設定都相同（類別屬於套件，本來就
    /// 相同），位置自動找空位。回傳新的實例鍵（已達上限時 `None`）。
    ///
    /// 待辦文字也複製：它就是這張卡片的內容，複製便條的人預期看到同樣的字；複製後兩張各自獨立。
    /// 呼叫前須先寫出來源尚未落盤的 KV（設定檔由這裡寫出）。
    pub fn duplicate(&self, persisted: &mut PersistedLayout, source_key: &str) -> Option<String> {
        let package = package_of(source_key);
        let size = persisted
            .widget_sizes
            .get(source_key)
            .copied()
            .or_else(|| {
                self.registry
                    .get(package)
                    .map(|p| p.manifest.widget.default_size)
            })?;
        let key = self.add_new(persisted, package, size)?;
        if let Some(tone) = persisted.widget_tones.get(source_key).copied() {
            persisted.widget_tones.insert(key.clone(), tone);
        }
        if let Some(font) = persisted.widget_fonts.get(source_key).cloned() {
            persisted.widget_fonts.insert(key.clone(), font);
        }
        // 設定檔原樣複製：DPAPI 加密的欄位維持密文（屬於同一位使用者，複製後仍可解密），不解密也不記錄。
        // 中斷帳號連結時會清空每一份（見 `accounts::saved_login`）
        let config_of = |key: &str| self.paths.configs_dir.join(format!("{key}.toml"));
        let from = config_of(source_key);
        persist::flush_path(&from);
        if from.is_file() {
            if let Err(err) = fs::copy(&from, config_of(&key)) {
                tracing::warn!(from = %from.display(), error = %err, "複製小工具設定失敗，新的一個使用預設設定");
            }
        }
        if let Err(err) = copy_content_kv(&self.paths.data_root, source_key, &key) {
            tracing::warn!(source = %source_key, error = %err, "複製小工具內容失敗");
        }
        Some(key)
    }

    /// 以預設設定與指定尺寸放一個新的實例，並清掉同鍵舊實例的殘留。
    fn add_new(
        &self,
        persisted: &mut PersistedLayout,
        package: &str,
        size: WidgetSize,
    ) -> Option<String> {
        let pkg = self.registry.get(package)?;
        if !pkg.manifest.widget.sizes.contains(&size) {
            return None;
        }
        let key = self
            .reserved
            .allocate(&persisted.enabled_widgets, package)?;
        if self.reserved.in_scenes.contains(&key) || self.reserved.retained.contains(&key) {
            tracing::error!(id = %key, "這個實例仍有人使用，拒絕清除它的資料");
            return None;
        }
        // 同鍵舊實例（已移除、尚未清除）留下的外觀設定、各螢幕組合的位置與檔案不沿用
        persisted.widget_tones.remove(&key);
        persisted.widget_fonts.remove(&key);
        for placements in persisted.monitor_layouts.values_mut() {
            placements.retain(|p| p.stem != key);
        }
        persisted.dormant_placements.remove(&key);
        removal::purge_instance_data(&key, self.paths);
        self.allow_loading(package);
        persisted.enabled_widgets.push(key.clone());
        persisted.widget_sizes.insert(key.clone(), size);
        Some(key)
    }

    /// 安全模式中使用者親自加入的第三方小工具：視同逐一允許載入。
    fn allow_loading(&self, package: &str) {
        let user_installed = self
            .registry
            .get(package)
            .is_some_and(|p| p.source == PackageSource::UserInstalled);
        if user_installed && crash_recovery::safe_mode_blocks(package) {
            crash_recovery::allow_in_safe_mode(package);
        }
    }

    /// 沒有顯示、可以直接放回桌面的實例。
    ///
    /// 1. 有設定或資料、模式與要加入的相同的：第一個實例優先，其次依序號。原本的內容（例如待辦）會回來。
    /// 2. 第一個實例從未用過（沒有設定也沒有資料）：直接使用，另外寫入模式。
    ///
    /// 第一個實例是另一種模式時不動它：它的內容要等使用者再加入那一種小工具時才回來。
    fn retained_match(
        &self,
        persisted: &PersistedLayout,
        add: &ManagerInstanceAdd,
    ) -> Option<Retained> {
        let pkg = self.registry.get(&add.package)?;
        if !pkg.manifest.widget.sizes.contains(&add.size) {
            return None;
        }
        // 第一個實例的位置永遠算在上限內：達到上限時只有它可以放回來
        let full = instance_count_of(persisted, &add.package)
            >= usize::from(deskkit_common::MAX_INSTANCES_PER_WIDGET);
        let primary_is_off = !persisted.enabled_widgets.contains(&add.package);
        let has_files = self.has_saved_data(&add.package);
        let mut candidates: Vec<InstanceKey> = self
            .reserved
            .on_disk
            .iter()
            .chain(&self.reserved.retained)
            .filter(|key| !full && !persisted.enabled_widgets.contains(key))
            .filter_map(|key| InstanceKey::parse(key))
            .filter(|key| key.package() == add.package && !key.is_primary())
            .chain(InstanceKey::primary(&add.package).filter(|_| primary_is_off && has_files))
            // 只在別的情境裡的不沿用（含第一個）：否則兩個情境會共用同一份內容
            .filter(|key| !self.reserved.in_scenes.contains(&key.to_string()))
            .collect();
        candidates.sort_by_key(InstanceKey::index);
        let same_mode = candidates
            .into_iter()
            .map(|key| key.to_string())
            .find(|key| {
                persist::flush_path(&self.paths.configs_dir.join(format!("{key}.toml")));
                let values =
                    load_instance_config_state(&self.paths.configs_dir, &pkg.manifest, key, None)
                        .values;
                manager_instance_mode(&pkg.manifest, &values) == add.look.mode
            });
        if let Some(key) = same_mode {
            return Some(Retained {
                key,
                is_blank: false,
            });
        }
        let blank = primary_is_off && !has_files && !self.reserved.in_scenes.contains(&add.package);
        blank.then(|| Retained {
            key: add.package.clone(),
            is_blank: true,
        })
    }

    /// 沿用保留著的小工具時，樣式換成卡片上看到的那一種；其他設定不變，已經相同時不寫檔。
    fn restyle(&self, key: &str, add: &ManagerInstanceAdd) {
        let (Some(pkg), Some(style)) = (self.registry.get(&add.package), &add.look.style) else {
            return;
        };
        let configs_dir = &self.paths.configs_dir;
        let mut values = load_widget_config_dpapi(configs_dir, &pkg.manifest, key);
        if values.get(&style.key) == Some(&style.value) {
            return;
        }
        values.insert(style.key.clone(), style.value.clone());
        let defaults = pkg.manifest.default_config_map();
        if let Err(err) = save_user_edited_widget_config_dpapi(configs_dir, key, &defaults, &values)
        {
            tracing::warn!(id = %key, error = %err, "儲存小工具的樣式失敗，沿用先前的樣式");
        }
    }

    /// 這個實例在磁碟上有設定或資料。
    fn has_saved_data(&self, key: &str) -> bool {
        let config = self.paths.configs_dir.join(format!("{key}.toml"));
        persist::flush_path(&config);
        config.exists() || self.paths.data_root.join(key).exists()
    }
}

/// 可以直接放回桌面的實例。
struct Retained {
    key: String,
    /// 從未用過：需要寫入要加入的模式與樣式。`false` 時它已是同一種模式，內容與其他設定原樣沿用
    is_blank: bool,
}

/// 把新實例的模式與樣式寫進它的設定檔（都沒有指定時使用套件預設，不寫檔）。
pub fn write_look(
    registry: &PackageRegistry,
    configs_dir: &Path,
    key: &str,
    add: &ManagerInstanceAdd,
) {
    let Some(pkg) = registry.get(&add.package) else {
        return;
    };
    let defaults = pkg.manifest.default_config_map();
    let mut chosen = BTreeMap::new();
    add.look.apply_to(&mut chosen);
    chosen.retain(|key_name, value| {
        let known = pkg.manifest.config.iter().any(|field| {
            field.key == *key_name && field.options.iter().any(|option| option.value == *value)
        });
        if !known {
            tracing::warn!(id = %key, setting = %key_name, %value, "套件沒有這個選項，改用預設值");
        }
        known
    });
    if chosen.is_empty() {
        return;
    }
    let mut values = defaults.clone();
    values.extend(chosen);
    if let Err(err) = save_user_edited_widget_config_dpapi(configs_dir, key, &defaults, &values) {
        tracing::warn!(id = %key, error = %err, "儲存新小工具的模式與樣式失敗");
    }
}

/// 把來源實例的 [`COPIED_KV_KEYS`] 寫進新實例的 KV 檔（沒有任何一項時不建立檔案）。
fn copy_content_kv(data_root: &Path, source_key: &str, key: &str) -> std::io::Result<()> {
    let Ok(raw) = fs::read_to_string(data_root.join(source_key).join("kv.json")) else {
        return Ok(());
    };
    let mut kv: BTreeMap<String, String> = serde_json::from_str(&raw)?;
    kv.retain(|name, _| COPIED_KV_KEYS.contains(&name.as_str()));
    if kv.is_empty() {
        return Ok(());
    }
    let dir = data_root.join(key);
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("kv.json"), serde_json::to_string(&kv)?)
}

/// 剛從桌面移除的一個實例，「復原」時放回原位、原本的堆疊與啟用順序。設定、資料、尺寸、色調與字型
/// 在復原期限內都還在，不需要記；計時與提醒由小工具重新載入時依自己的資料繼續。
#[derive(Debug, Clone)]
pub struct RemovedInstance {
    key: String,
    snapshot: StackSnapshot,
}

impl RemovedInstance {
    /// 比對變更前後的啟用清單，找出這次移除的實例（隨整個套件解除安裝的不算）。
    /// 須在堆疊依新的啟用清單整理之前呼叫。
    pub fn find(
        previously_enabled: &[String],
        persisted: &PersistedLayout,
        uninstalled: &[String],
        monitor_fp: &str,
    ) -> Option<Self> {
        let key = previously_enabled.iter().find(|key| {
            !persisted.enabled_widgets.contains(key)
                && !uninstalled.iter().any(|id| id == package_of(key))
        })?;
        let placements = persisted.monitor_layouts.get(monitor_fp);
        let snapshot = smart_stack::snapshot_before(
            &StackOp::Remove(key.clone()),
            &persisted.smart_stacks,
            previously_enabled,
            &|k: &str| placements?.iter().find(|p| p.stem == k).cloned(),
        );
        Some(Self {
            key: key.clone(),
            snapshot,
        })
    }

    /// 被移除的實例鍵。
    pub fn key(&self) -> &str {
        &self.key
    }

    /// 放回版面資料（之後由宿主重新掛載桌面上的卡片）。
    pub fn restore(self, persisted: &mut PersistedLayout, monitor_fp: &str) {
        // 期間從桌面選單又放了同樣的小工具而達到上限：不超過上限
        if instance_count_of(persisted, package_of(&self.key))
            >= usize::from(deskkit_common::MAX_INSTANCES_PER_WIDGET)
        {
            return;
        }
        let placements = persisted
            .monitor_layouts
            .entry(monitor_fp.to_string())
            .or_default();
        let _ = smart_stack::restore(
            &self.snapshot,
            &mut persisted.smart_stacks,
            &mut persisted.enabled_widgets,
            placements,
        );
    }
}

/// [`preview_desktop`] 依序放的小工具 `(套件, 模式, 尺寸)`。
const PREVIEW_ROWS: [(&str, &str, WidgetSize); 28] = [
    ("system-monitor", "memory", WidgetSize::Medium4x2),
    ("system-monitor", "gpu", WidgetSize::Medium4x2),
    ("weather", "", WidgetSize::Medium4x2),
    ("time", "calendar", WidgetSize::Large4x4),
    ("system-monitor", "memory", WidgetSize::Medium4x2),
    ("system-monitor", "cpu", WidgetSize::Small2x2),
    ("io-network", "disk-space", WidgetSize::Medium4x2),
    ("io-network", "network", WidgetSize::Medium4x2),
    ("power", "multi-device", WidgetSize::Small2x2),
    ("time", "clock", WidgetSize::Small2x2),
    ("time", "clock", WidgetSize::Medium4x2),
    ("focus", "todo", WidgetSize::Large4x4),
    ("timer", "pomodoro", WidgetSize::Small2x2),
    ("alarm", "", WidgetSize::Medium4x2),
    ("album", "", WidgetSize::Small2x2),
    ("home", "", WidgetSize::Medium4x2),
    ("sticky", "", WidgetSize::Small2x2),
    ("controls", "", WidgetSize::Medium4x2),
    ("media", "now-playing", WidgetSize::Medium4x2),
    ("stocks", "", WidgetSize::Large4x4),
    ("system-monitor", "processes", WidgetSize::Medium4x2),
    ("io-network", "disk-io", WidgetSize::Medium4x2),
    ("power", "single-device", WidgetSize::Small2x2),
    ("time", "countdown", WidgetSize::Small2x2),
    ("time", "progress", WidgetSize::Small2x2),
    ("media", "volume-mixer", WidgetSize::Medium4x2),
    ("ai-usage", "", WidgetSize::Medium4x2),
    ("launcher", "", WidgetSize::Medium4x2),
];

/// 預覽用的桌面，放 `count` 個小工具：先是每一類各幾個（同模式不同尺寸、同模式同尺寸都有），再多就
/// 從頭輪流重複。超過 4 個時另有暫停、載入失敗、放不下與堆疊中的各一個，最後一個是長名稱的第三方。
pub fn preview_desktop(base: &ManagerCenterInput, count: usize) -> ManagerCenterInput {
    let mut input = base.clone();
    input.stacks.clear();
    for entry in &mut input.widgets {
        entry.enabled = false;
    }
    let official = if count > 4 { count - 1 } else { count };
    for (package, mode, size) in PREVIEW_ROWS.into_iter().cycle().take(official) {
        let id = format!("com.deskkit.{package}");
        let Some(first) = input.widgets.iter().position(|e| e.instance_key == id) else {
            continue;
        };
        let used = input
            .widgets
            .iter()
            .filter(|e| e.enabled && e.manifest.widget.id == id)
            .count();
        let mut entry = input.widgets[first].clone();
        entry.enabled = true;
        entry.selected_size = size;
        if !mode.is_empty() {
            entry
                .config_values
                .insert("mode".to_string(), mode.to_string());
        }
        if used == 0 {
            input.widgets[first] = entry;
        } else {
            entry.instance_index = u16::try_from(used + 1).unwrap_or(u16::MAX);
            entry.instance_key = format!("{id}#{}", used + 1);
            input.widgets.insert(first + used, entry);
        }
    }
    if count <= 4 {
        return input;
    }
    let states: [(&str, &str); 3] = [
        ("com.deskkit.time#2", crate::NOTE_NO_ROOM),
        ("com.deskkit.stocks", crate::NOTE_LOAD_FAILED),
        ("com.deskkit.weather", crate::NOTE_SAFE_MODE),
    ];
    for (key, note) in states {
        if let Some(entry) = input.widgets.iter_mut().find(|e| e.instance_key == key) {
            entry.status_note = Some(note.to_string());
            entry.load_failed = note == crate::NOTE_LOAD_FAILED;
            entry.safe_mode_paused = note == crate::NOTE_SAFE_MODE;
        }
    }
    let members: Vec<deskkit_render::ManagerStackMember> = input
        .widgets
        .iter_mut()
        .filter(|e| e.enabled && e.manifest.widget.id == "com.deskkit.io-network")
        .enumerate()
        .map(|(i, entry)| {
            if i == 1 {
                entry.status_note = Some(crate::stack_desktop::in_stack_note(2, 2));
            }
            deskkit_render::ManagerStackMember {
                key: entry.instance_key.clone(),
                name: manager_instance_name(&entry.manifest, &entry.config_values),
                available: true,
                reason: None,
            }
        })
        .collect();
    if members.len() > 1 {
        input.stacks.push(deskkit_render::ManagerStackView {
            stack_id: "stack-1".to_string(),
            members,
            active: 0,
            auto_rotate: false,
        });
    }
    // 名稱很長的第三方小工具（沒有模式、第 12 個）
    if let Some(mut long) = input
        .widgets
        .iter()
        .find(|e| e.instance_key == "com.deskkit.system-monitor")
        .cloned()
    {
        long.manifest.widget.id = "com.example.long".to_string();
        long.manifest.widget.name = "家用伺服器與網路儲存裝置監測面板".to_string();
        long.instance_key = "com.example.long#12".to_string();
        long.manifest.config.clear();
        long.instance_index = 12;
        long.selected_size = WidgetSize::XLarge6x4;
        long.category_id = deskkit_common::CATEGORY_OTHER.to_string();
        input.widgets.push(long);
    }
    input
}

/// 「桌面中」側邊欄與設定頁開頭的預覽：許多小工具、滑過與鍵盤焦點、每一種狀態，深色、淺色與高對比。
pub fn preview_shots(
    base: &ManagerCenterInput,
) -> Vec<(ManagerCenterInput, ManagerPreviewOverlay, usize, String)> {
    let desktop = preview_desktop(base, 16);
    let index = |key: &str| desktop.widgets.iter().position(|e| e.instance_key == key);
    let window = |height: f32| ManagerPreviewOverlay {
        window_size_dip: Some((820.0, height)),
        ..ManagerPreviewOverlay::default()
    };
    let mut cases: Vec<(&str, usize, ManagerPreviewOverlay)> = Vec::new();
    if let (Some(second), Some(third)) = (
        index("com.deskkit.system-monitor#2"),
        index("com.deskkit.system-monitor#3"),
    ) {
        cases.push((
            "hover",
            second,
            ManagerPreviewOverlay {
                hover_sidebar_widget: Some(third),
                ..window(580.0)
            },
        ));
        cases.push((
            "focus_duplicate",
            third,
            ManagerPreviewOverlay {
                focus: Some(ManagerPreviewFocus::SidebarDuplicate(third)),
                ..window(580.0)
            },
        ));
    }
    // 需要處理的列：滑過時說明原因
    if let Some(failed) = index("com.deskkit.stocks") {
        cases.push((
            "hover_reason",
            failed,
            ManagerPreviewOverlay {
                hover_sidebar_widget: Some(failed),
                ..window(760.0)
            },
        ));
    }
    for (name, key) in [
        ("header_shown", "com.deskkit.system-monitor"),
        ("header_no_room", "com.deskkit.time#2"),
        ("header_failed", "com.deskkit.stocks"),
        ("header_paused", "com.deskkit.weather"),
        ("header_stacked", "com.deskkit.io-network#2"),
        ("header_hidden", "com.deskkit.launcher"),
        ("header_long_name", "com.example.long#12"),
    ] {
        if let Some(w) = index(key) {
            cases.push((name, w, window(860.0)));
        }
    }
    let mut shots = Vec::new();
    for tag in ["dark", "light", "high_contrast"] {
        let mut input = desktop.clone();
        match tag {
            "dark" => input.theme = ThemeMode::Dark,
            "light" => input.theme = ThemeMode::Light,
            _ => {
                input.system_high_contrast = true;
                input.high_contrast_palette = Some(HighContrastPalette::high_contrast_black());
            }
        }
        for count in [4, 16, 40] {
            let mut desktop = preview_desktop(base, count);
            desktop.theme = input.theme;
            desktop.system_high_contrast = input.system_high_contrast;
            desktop.high_contrast_palette = input.high_contrast_palette;
            let first = desktop.widgets.iter().position(|e| e.enabled).unwrap_or(0);
            shots.push((
                desktop,
                window(760.0),
                MANAGER_FIRST_WIDGET_TAB + first,
                format!("manager_instances_{count}_{tag}"),
            ));
        }
        for (name, w, overlay) in &cases {
            shots.push((
                input.clone(),
                overlay.clone(),
                MANAGER_FIRST_WIDGET_TAB + w,
                format!("manager_instances_{name}_{tag}"),
            ));
        }
    }
    shots
}

#[cfg(test)]
mod official_tests;

#[cfg(test)]
pub mod tests {
    use std::path::PathBuf;

    use deskkit_common::WidgetToneConfig;
    use deskkit_desktop::{SmartStackGroup, WidgetPlacement};

    use super::*;

    pub const PACKAGE: &str = "com.example.multi";

    /// 臨時資料夾中一個有兩種模式的小工具。
    pub fn fixture(tag: &str) -> (PathBuf, PackageRegistry, RemovalPaths) {
        let root =
            std::env::temp_dir().join(format!("deskkit-instances-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("bundled").join(PACKAGE);
        fs::create_dir_all(&dir).expect("mkdir pkg");
        let wit = deskkit_common::host_wit_version();
        fs::write(
            dir.join("manifest.toml"),
            format!(
                r##"
[widget]
id = "{PACKAGE}"
name = "多實例"
version = "0.1.0"
min_host_version = "0.1.0"
wit_version = "{wit}"
sizes = ["small_2x2", "medium_4x2"]
default_size = "small_2x2"
description = "測試"
author = "DeskKit Test"
accent_color = "#0A84FF"

[permissions]
telemetry = []

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 60000

[[config]]
key = "mode"
label = "顯示內容"
type = "choice"
default = "cpu"
options = [{{ value = "cpu", label = "處理器" }}, {{ value = "memory", label = "記憶體" }}]

[[config]]
key = "city"
label = "城市"
type = "text"
default = ""

[[config]]
key = "api_token"
label = "權杖"
type = "text"
default = ""
"##
            ),
        )
        .expect("manifest");
        fs::write(dir.join("widget.cwasm"), "cwasm").expect("cwasm");
        let registry = PackageRegistry::discover(&[(root.join("bundled"), PackageSource::Bundled)]);
        let paths = RemovalPaths {
            user_packages_dir: root.join("packages"),
            configs_dir: root.join("configs"),
            data_root: root.join("widget-data"),
            trust_path: root.join("trust.json"),
        };
        fs::create_dir_all(&paths.configs_dir).expect("configs");
        (root, registry, paths)
    }

    pub fn adder<'a>(
        registry: &'a PackageRegistry,
        paths: &'a RemovalPaths,
        kept: &[&str],
    ) -> InstanceAdder<'a> {
        let kept: Vec<String> = kept.iter().map(ToString::to_string).collect();
        InstanceAdder {
            registry,
            paths,
            reserved: ReservedKeys::collect(&kept, &[], paths),
        }
    }

    pub fn request(mode: &str) -> ManagerInstanceAdd {
        ManagerInstanceAdd {
            package: PACKAGE.to_string(),
            size: WidgetSize::Small2x2,
            look: deskkit_common::widget_look::WidgetLook::of_mode(Some(mode)),
            copy_of: None,
        }
    }

    fn key(n: u16) -> String {
        InstanceKey::new(PACKAGE, n).expect("key").to_string()
    }

    pub fn write_config(paths: &RemovalPaths, key: &str, body: &str) {
        fs::write(paths.configs_dir.join(format!("{key}.toml")), body).expect("config");
    }

    fn write_kv(paths: &RemovalPaths, key: &str, body: &str) {
        let dir = paths.data_root.join(key);
        fs::create_dir_all(&dir).expect("data dir");
        fs::write(dir.join("kv.json"), body).expect("kv");
    }

    fn place(stem: &str, col: i32) -> WidgetPlacement {
        WidgetPlacement {
            stem: stem.to_string(),
            size: WidgetSize::Small2x2,
            monitor_device: String::new(),
            grid_col: col,
            grid_row: 0,
        }
    }

    #[test]
    fn new_keys_follow_the_desktop_and_stop_at_the_limit() {
        let (root, registry, paths) = fixture("allocate");
        let adder = adder(&registry, &paths, &[]);
        let mut persisted = PersistedLayout::default();
        // 第一個實例停用中、是另一種模式：新的一個不取代它，從 2 開始
        write_config(&paths, PACKAGE, "[values]\nmode = \"memory\"\n");
        assert_eq!(adder.add(&mut persisted, &request("cpu")), Some(key(2)));
        persisted.enabled_widgets.push(key(4));
        // 舊實例留下的外觀覆寫不沿用
        persisted.widget_fonts.insert(key(5), "Old".into());
        assert_eq!(adder.add(&mut persisted, &request("cpu")), Some(key(5)));
        assert!(!persisted.widget_fonts.contains_key(&key(5)));
        // 不支援的尺寸、不存在的套件都不加
        let mut bad = request("cpu");
        bad.size = WidgetSize::Large4x4;
        assert_eq!(adder.add(&mut persisted, &bad), None);
        bad = request("cpu");
        bad.package = "com.example.gone".into();
        assert_eq!(adder.add(&mut persisted, &bad), None);
        // 到上限為止都能加（補滿空號），之後不再加
        persisted.enabled_widgets = (1..deskkit_common::MAX_INSTANCES_PER_WIDGET)
            .filter(|n| *n != 7)
            .map(key)
            .collect();
        assert_eq!(
            adder.add(&mut persisted, &request("cpu")),
            Some(key(deskkit_common::MAX_INSTANCES_PER_WIDGET))
        );
        assert_eq!(adder.add(&mut persisted, &request("cpu")), Some(key(7)));
        assert_eq!(
            instance_count_of(&persisted, PACKAGE),
            usize::from(deskkit_common::MAX_INSTANCES_PER_WIDGET)
        );
        assert_eq!(adder.add(&mut persisted, &request("cpu")), None);
        assert_eq!(adder.duplicate(&mut persisted, PACKAGE), None);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn names_match_the_card_and_only_repeated_ones_get_a_number_or_size() {
        let (root, registry, paths) = fixture("names");
        for n in [2, 4, 5] {
            write_config(&paths, &key(n), "[values]\nmode = \"memory\"\n");
        }
        let mut persisted = PersistedLayout {
            enabled_widgets: vec![key(4), PACKAGE.into(), key(2)],
            ..PersistedLayout::default()
        };
        let name = |persisted: &PersistedLayout, key: &str| {
            desktop_name(&registry, persisted, &paths.configs_dir, key)
        };
        assert_eq!(name(&persisted, PACKAGE), "處理器");
        assert_eq!(name(&persisted, &key(2)), "記憶體 1");
        assert_eq!(name(&persisted, &key(4)), "記憶體 2");
        persisted.widget_sizes.insert(key(4), WidgetSize::Medium4x2);
        assert_eq!(name(&persisted, &key(4)), "記憶體 4×2");
        // 不在桌面上的、找不到套件的
        assert_eq!(name(&persisted, &key(5)), "記憶體");
        assert_eq!(name(&persisted, "com.example.gone#2"), "小工具");
        assert_eq!(name(&persisted, "com.deskkit.pomodoro#2"), "番茄鐘");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn retained_keys_from_elsewhere_are_reused_or_avoided() {
        let (root, registry, paths) = fixture("with-retained");
        let mut adder = adder(&registry, &paths, &[PACKAGE, &key(4)]);
        adder.reserved =
            ReservedKeys::collect(&[PACKAGE.into(), key(4)], &[key(2), key(4)], &paths);
        let mut persisted = PersistedLayout {
            enabled_widgets: vec![PACKAGE.into()],
            ..PersistedLayout::default()
        };
        // 模式不同：避開保留的 #2 與情境的 #4；模式相同（預設）：沿用 #2，不沿用情境的
        assert_eq!(adder.add(&mut persisted, &request("memory")), Some(key(3)));
        assert_eq!(adder.add(&mut persisted, &request("cpu")), Some(key(2)));
        assert_eq!(adder.add(&mut persisted, &request("cpu")), Some(key(5)));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn instances_of_other_scenes_and_removed_ones_keep_their_data() {
        let (root, registry, paths) = fixture("reserved");
        // #2 屬於另一個情境，#3 剛移除（可復原）：都不在桌面上
        for n in [2, 3] {
            write_config(&paths, &key(n), "[values]\nmode = \"memory\"\n");
            write_kv(&paths, &key(n), "{\"notes_v1\":\"mine\"}");
        }
        let adder = adder(&registry, &paths, &[PACKAGE, &key(2)]);
        let mut persisted = PersistedLayout {
            enabled_widgets: vec![PACKAGE.into()],
            ..PersistedLayout::default()
        };
        // 模式不同的保留實例不動，配到新的鍵
        assert_eq!(adder.add(&mut persisted, &request("cpu")), Some(key(4)));
        assert_eq!(adder.duplicate(&mut persisted, PACKAGE), Some(key(5)));
        for n in [2, 3] {
            assert!(paths.configs_dir.join(format!("{}.toml", key(n))).is_file());
            assert!(paths.data_root.join(key(n)).join("kv.json").is_file());
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn adding_a_mode_reuses_the_retained_instance_with_its_settings() {
        let (root, registry, paths) = fixture("retained");
        let kept = "[values]\nmode = \"memory\"\ncity = \"Taipei\"\n";
        write_config(&paths, &key(3), kept);
        let mut persisted = PersistedLayout {
            enabled_widgets: vec![PACKAGE.into()],
            widget_fonts: [(key(3), "Inter".to_string())].into(),
            dormant_placements: [(key(3), place(&key(3), 6))].into(),
            ..PersistedLayout::default()
        };
        let adder = adder(&registry, &paths, &[PACKAGE]);
        let mut add = request("memory");
        add.size = WidgetSize::Medium4x2;
        assert_eq!(adder.add(&mut persisted, &add), Some(key(3)));
        assert_eq!(persisted.widget_sizes[&key(3)], WidgetSize::Medium4x2);
        assert_eq!(persisted.widget_fonts[&key(3)], "Inter");
        assert_eq!(persisted.dormant_placements[&key(3)].grid_col, 6);
        assert_eq!(
            fs::read_to_string(paths.configs_dir.join(format!("{}.toml", key(3)))).ok(),
            Some(kept.to_string())
        );
        // 已放回桌面：再加入同模式就是新的一個
        assert_eq!(adder.add(&mut persisted, &add), Some(key(4)));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn duplicating_copies_settings_and_content_but_not_running_timers() {
        let (root, registry, paths) = fixture("duplicate");
        let config = "[values]\ncity = \"Taipei\"\napi_token = \"dpapi:AAEC\"\n";
        write_config(&paths, PACKAGE, config);
        write_kv(
            &paths,
            PACKAGE,
            "{\"notes_v1\":\"\",\"pomodoro_state\":\"running\",\"reminder_state\":\"at\",\"cache\":\"x\"}",
        );
        let tone = WidgetToneConfig::default();
        let mut persisted = PersistedLayout {
            enabled_widgets: vec![PACKAGE.into()],
            widget_sizes: [(PACKAGE.to_string(), WidgetSize::Medium4x2)].into(),
            widget_tones: [(PACKAGE.to_string(), tone)].into(),
            widget_fonts: [(PACKAGE.to_string(), "Inter".to_string())].into(),
            ..PersistedLayout::default()
        };
        let adder = adder(&registry, &paths, &[PACKAGE]);
        let copy = adder.duplicate(&mut persisted, PACKAGE).expect("copy");
        assert_eq!(copy, key(2));
        assert_eq!(persisted.widget_sizes[&copy], WidgetSize::Medium4x2);
        assert_eq!(persisted.widget_tones[&copy], tone);
        assert_eq!(persisted.widget_fonts[&copy], "Inter");
        // 設定檔逐位元組相同：密文沒有被解開
        assert_eq!(
            fs::read_to_string(paths.configs_dir.join(format!("{copy}.toml"))).ok(),
            Some(config.to_string())
        );
        // 只帶走內容（清空過的待辦仍是空的），進行中的番茄鐘與提醒不帶走
        assert_eq!(
            fs::read_to_string(paths.data_root.join(&copy).join("kv.json")).ok(),
            Some("{\"notes_v1\":\"\"}".to_string())
        );
        // 沒有內容可帶時不建立資料夾
        write_kv(&paths, PACKAGE, "{\"pomodoro_state\":\"running\"}");
        let second = adder.duplicate(&mut persisted, PACKAGE).expect("copy");
        assert!(!paths.data_root.join(&second).exists());
        // 改其中一個不影響另一個
        write_config(&paths, &copy, "[values]\ncity = \"Tainan\"\n");
        assert_eq!(
            fs::read_to_string(paths.configs_dir.join(format!("{PACKAGE}.toml"))).ok(),
            Some(config.to_string())
        );
        let _ = fs::remove_dir_all(root);
    }

    /// 同一個小工具、同樣尺寸、設定不同的兩個實例，重新啟動後完全還原（驗收條件）。
    #[test]
    fn two_same_size_instances_are_fully_restored_after_a_restart() {
        let (root, registry, paths) = fixture("restart");
        let manifest = registry.get(PACKAGE).expect("package").manifest.clone();
        let defaults = manifest.default_config_map();
        let tone = WidgetToneConfig {
            hue_deg: 200,
            ..WidgetToneConfig::default()
        };
        let mut persisted = PersistedLayout {
            enabled_widgets: vec![PACKAGE.into()],
            widget_sizes: [(PACKAGE.to_string(), WidgetSize::Medium4x2)].into(),
            ..PersistedLayout::default()
        };
        let second = adder(&registry, &paths, &[PACKAGE])
            .duplicate(&mut persisted, PACKAGE)
            .expect("copy");
        let mut expected: Vec<(String, BTreeMap<String, String>)> = Vec::new();
        for (key, mode, city, token) in [
            (PACKAGE.to_string(), "cpu", "Taipei", "token-a"),
            (second.clone(), "memory", "Tainan", "token-b"),
        ] {
            let mut values = defaults.clone();
            values.insert("mode".into(), mode.into());
            values.insert("city".into(), city.into());
            values.insert("api_token".into(), token.into());
            save_user_edited_widget_config_dpapi(&paths.configs_dir, &key, &defaults, &values)
                .expect("save config");
            expected.push((key, values));
        }
        persisted.widget_tones.insert(second.clone(), tone);
        persisted
            .widget_fonts
            .insert(second.clone(), "Inter".into());
        persisted
            .monitor_layouts
            .insert("fp".into(), vec![place(PACKAGE, 0), place(&second, 5)]);
        let layout_path = root.join("layout.json");
        persist::save_layout_now(&layout_path, &persisted).expect("save layout");
        for (_, path) in expected.iter().map(|(key, _)| {
            let path = paths.configs_dir.join(format!("{key}.toml"));
            (key, path)
        }) {
            persist::flush_path(&path);
            // 權杖只以密文存在磁碟上
            let raw = fs::read_to_string(&path).expect("config file");
            assert!(!raw.contains("token-"), "{raw}");
        }

        // 重新啟動：讀回版面、清除已移除的實例、載入設定
        let (mut restarted, loaded) = deskkit_desktop::load_layout_checked(&layout_path);
        assert!(loaded);
        let in_use = restarted.enabled_widgets.clone();
        let swept = removal::sweep_removed_instances(&in_use, &mut restarted, &paths, 1);
        assert_eq!(swept, Vec::<String>::new());
        assert!(!crate::forget_removed_instance_looks(
            &mut restarted,
            &persisted.enabled_widgets
        ));
        assert_eq!(restarted.enabled_widgets, persisted.enabled_widgets);
        assert_eq!(restarted.widget_sizes, persisted.widget_sizes);
        assert_eq!(restarted.widget_tones, persisted.widget_tones);
        assert_eq!(restarted.widget_fonts, persisted.widget_fonts);
        assert_eq!(restarted.monitor_layouts, persisted.monitor_layouts);
        let specs = crate::resolve_active_packages(&registry, &mut restarted);
        let shown: Vec<(&str, WidgetSize)> = specs
            .iter()
            .map(|(_, size, key)| (key.as_str(), *size))
            .collect();
        assert_eq!(
            shown,
            [
                (PACKAGE, WidgetSize::Medium4x2),
                (second.as_str(), WidgetSize::Medium4x2)
            ]
        );
        for (key, values) in &expected {
            assert_eq!(
                &crate::load_widget_config_dpapi(&paths.configs_dir, &manifest, key),
                values
            );
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn removed_copies_are_forgotten_at_startup_and_the_first_one_keeps_its_settings() {
        use deskkit_desktop::WidgetMenuCommand::RemoveFromDesktop;
        let (root, registry, paths) = fixture("forget");
        write_config(&paths, PACKAGE, "[values]\ncity = \"Taipei\"\n");
        let mut persisted = PersistedLayout {
            enabled_widgets: vec![PACKAGE.into()],
            widget_sizes: [(PACKAGE.to_string(), WidgetSize::Medium4x2)].into(),
            widget_fonts: [(PACKAGE.to_string(), "Inter".to_string())].into(),
            ..PersistedLayout::default()
        };
        let copy = adder(&registry, &paths, &[PACKAGE])
            .duplicate(&mut persisted, PACKAGE)
            .expect("copy");
        crate::apply_widget_menu_layout_change(&mut persisted, &copy, RemoveFromDesktop);
        assert_eq!(persisted.enabled_widgets, [PACKAGE]);
        // 移除的額外實例連同外觀保留 7 天；到期後啟動時忘掉它的外觀覆寫與檔案
        let in_use = [PACKAGE.to_string()];
        let day = 24 * 60 * 60 * 1_000;
        let config = paths.configs_dir.join(format!("{copy}.toml"));
        for at in 1..=10 {
            let expected = if at < 10 {
                &[][..]
            } else {
                std::slice::from_ref(&copy)
            };
            assert_eq!(persisted.widget_sizes.contains_key(&copy), config.exists());
            assert!(config.exists());
            let swept = removal::sweep_removed_instances(&in_use, &mut persisted, &paths, at * day);
            assert_eq!(swept, expected);
        }
        assert!(persisted.widget_fonts.contains_key(&copy));
        assert!(crate::forget_removed_instance_looks(
            &mut persisted,
            &[PACKAGE.to_string()]
        ));
        assert!(!persisted.widget_sizes.contains_key(&copy));
        assert!(!persisted.widget_fonts.contains_key(&copy));
        assert!(!config.exists());
        // 第一個實例只是停用：設定與外觀都保留
        crate::apply_widget_menu_layout_change(&mut persisted, PACKAGE, RemoveFromDesktop);
        assert!(!crate::forget_removed_instance_looks(
            &mut persisted,
            &[PACKAGE.to_string()]
        ));
        assert!(persisted.widget_sizes.contains_key(PACKAGE));
        assert!(persisted.widget_fonts.contains_key(PACKAGE));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn undo_puts_a_removed_instance_back_in_its_place_stack_and_order() {
        let keys = [PACKAGE.to_string(), key(2), key(3), key(4)];
        let stack = SmartStackGroup {
            stack_id: "stack-1".into(),
            widget_ids: vec![key(2), key(3)],
            active_index: 1,
            auto_rotate: true,
        };
        let before = PersistedLayout {
            enabled_widgets: keys.to_vec(),
            smart_stacks: vec![stack],
            monitor_layouts: [(
                "fp".to_string(),
                keys.iter().zip(0..).map(|(k, n)| place(k, n)).collect(),
            )]
            .into(),
            ..PersistedLayout::default()
        };
        // 第一個實例、堆疊成員與一般的額外實例
        for removed in [PACKAGE.to_string(), key(3), key(4)] {
            let mut after = before.clone();
            after.enabled_widgets.retain(|k| *k != removed);
            let undo = RemovedInstance::find(&before.enabled_widgets, &after, &[], "fp")
                .expect("removed instance");
            assert_eq!(undo.key(), removed);
            // 移除後桌面整理：堆疊剩一個就解散，位置不再記錄
            if removed == key(3) {
                after.smart_stacks.clear();
            }
            after
                .monitor_layouts
                .get_mut("fp")
                .expect("layout")
                .retain(|p| p.stem != removed);
            undo.restore(&mut after, "fp");
            assert_eq!(after.enabled_widgets, before.enabled_widgets);
            assert_eq!(after.smart_stacks, before.smart_stacks);
            let placed = |layout: &PersistedLayout| {
                layout.monitor_layouts["fp"]
                    .iter()
                    .find(|p| p.stem == removed)
                    .map(|p| p.grid_col)
            };
            assert_eq!(placed(&after), placed(&before));
        }
        // 沒有移除、或隨套件解除安裝的不算
        assert!(RemovedInstance::find(&before.enabled_widgets, &before, &[], "fp").is_none());
        let gone = PersistedLayout::default();
        assert!(
            RemovedInstance::find(&before.enabled_widgets, &gone, &[PACKAGE.to_string()], "fp")
                .is_none()
        );
    }
}
