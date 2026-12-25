//! 舊套件整併的純轉換：找出要換鍵的實例，並改寫版面、情境與通知檔的內容。不讀寫任何檔案。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use deskkit_common::family::migration::{
    KeyRule, MigrationPlan, SplitScope, StoredConfig, copy_split_records, legacy_id_of_stem,
    migrate_package_categories, migrate_package_notifications, migrate_removed_packages,
    mode_split, plan_instance_migration, renamed_legacy, split_source,
};
use deskkit_common::family::registry::MODE_CONFIG_KEY;
use deskkit_common::instance::allocate_instance_key;
use deskkit_common::{InstanceKey, package_of};
use deskkit_desktop::PersistedLayout;
use deskkit_desktop::layout_bundle::{BundleInstance, SceneContent};
use deskkit_desktop::scene_store::SceneFile;
use serde::{Deserialize, Serialize};

/// 磁碟上留有檔案的實例鍵。
#[derive(Debug, Default)]
pub struct DiskKeys {
    /// 有設定主檔或資料夾（會被載入的資料）
    pub live: BTreeSet<String>,
    /// 有任何檔案（含備份與另存檔）：新鍵不可與它們相同
    pub present: BTreeSet<String>,
    /// 設定檔目前是要分出去的模式的實例（見 [`deskkit_common::family::migration::MODE_SPLITS`]）
    pub split: BTreeSet<String>,
    /// 其中藏著待辦內容的實例：舊鍵要留著
    pub hidden_todos: BTreeSet<String>,
}

/// 這次不處理的舊小工具：原樣保留，之後的啟動再試。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    /// 整個套件（ID）：新套件缺席，或使用中的是使用者自己安裝的版本
    pub packages: BTreeSet<String>,
    /// 個別實例（鍵）：設定或資料目前讀不到
    pub keys: BTreeSet<String>,
}

impl Held {
    /// 這個舊套件以套件 ID 記錄的資料（類別、通知開關、帳號…）要一起整併。
    pub fn allows_package(&self, id: &str) -> bool {
        renamed_legacy(id).is_some_and(|legacy| !self.packages.contains(legacy.legacy_id))
    }

    /// 這個舊實例要換鍵。
    pub fn allows_instance(&self, key: &str) -> bool {
        self.allows_package(key) && !self.keys.contains(key)
    }

    /// 這個實例可以依模式分出去。
    fn allows_split(&self, key: &str) -> bool {
        split_source(key).is_some_and(|split| !self.packages.contains(split.from_package))
            && !self.keys.contains(key)
    }

    /// 這個舊套件還有實例留在原處：它「已被使用者移除」的記錄要留到最後一個實例搬走為止，
    /// 否則之後搬移時會重新出現在桌面上。
    pub fn keeps_removed_record(&self, id: &str) -> bool {
        self.packages.contains(id)
            || (renamed_legacy(id).is_some() && self.keys.iter().any(|key| package_of(key) == id))
    }
}

/// 啟用清單裡、但套件已被使用者移除（隱藏）的舊實例：桌面上原本就看不到。
fn is_hidden(layout: &PersistedLayout, key: &str) -> bool {
    KeyRule::of_moved(key).is_some()
        && layout
            .removed_bundled
            .iter()
            .any(|id| id == package_of(key))
}

/// 設定內容所屬的模式。
fn mode_in(config: &BTreeMap<String, String>) -> Option<&str> {
    config.get(MODE_CONFIG_KEY).map(String::as_str)
}

/// 情境用到、而且不是要分出去的模式的實例鍵：舊鍵要留著。
pub fn scene_keys_staying(scenes: &SceneFile) -> BTreeSet<&str> {
    scenes
        .scenes
        .iter()
        .flat_map(|scene| &scene.content.instances)
        .filter(|inst| {
            split_source(&inst.key).is_some()
                && mode_split(&inst.key, mode_in(&inst.config)).is_none()
        })
        .map(|inst| inst.key.as_str())
        .collect()
}

/// 要依模式分出去的實例，以及它們的處理方式。
fn split_scopes(scenes: &SceneFile, disk: &DiskKeys, held: &Held) -> BTreeMap<String, SplitScope> {
    let mut scopes: BTreeMap<String, SplitScope> = scenes
        .scenes
        .iter()
        .flat_map(|scene| &scene.content.instances)
        .filter(|inst| mode_split(&inst.key, mode_in(&inst.config)).is_some())
        .map(|inst| (inst.key.clone(), SplitScope::ScenesOnly))
        .collect();
    scopes.extend(disk.split.iter().map(|k| (k.clone(), SplitScope::Moved)));
    scopes.retain(|key, _| held.allows_split(key));
    scopes
}

/// 把早期版面的 stem（`widget_system_usage`）換成套件 ID。同一個實例已有明確記錄時以明確的為準。
pub fn normalize_stems(layout: &mut PersistedLayout) {
    fn fix<V>(map: &mut HashMap<String, V>) {
        let stems: Vec<String> = map
            .keys()
            .filter(|k| legacy_id_of_stem(k).is_some())
            .cloned()
            .collect();
        for stem in stems {
            if let (Some(id), Some(value)) = (legacy_id_of_stem(&stem), map.remove(&stem)) {
                map.entry(id.to_string()).or_insert(value);
            }
        }
    }
    fn fix_list(keys: &mut Vec<String>) {
        if !keys.iter().any(|k| legacy_id_of_stem(k).is_some()) {
            return;
        }
        let mut seen = HashSet::new();
        *keys = std::mem::take(keys)
            .into_iter()
            .map(|k| legacy_id_of_stem(&k).map_or(k, str::to_string))
            .filter(|k| seen.insert(k.clone()))
            .collect();
    }
    fix_list(&mut layout.enabled_widgets);
    for stack in &mut layout.smart_stacks {
        fix_list(&mut stack.widget_ids);
    }
    fix(&mut layout.widget_sizes);
    fix(&mut layout.widget_tones);
    fix(&mut layout.widget_fonts);
    fix(&mut layout.dormant_placements);
    for placement in layout.dormant_placements.values_mut() {
        if let Some(id) = legacy_id_of_stem(&placement.stem) {
            placement.stem = id.to_string();
        }
    }
    for placements in layout.monitor_layouts.values_mut() {
        let explicit: HashSet<String> = placements.iter().map(|p| p.stem.clone()).collect();
        placements.retain_mut(|p| match legacy_id_of_stem(&p.stem) {
            Some(id) if explicit.contains(id) => false,
            Some(id) => {
                p.stem = id.to_string();
                true
            }
            None => true,
        });
    }
}

/// 情境用到的實例鍵。
pub fn scene_keys(scenes: &SceneFile) -> BTreeSet<&str> {
    scenes
        .scenes
        .iter()
        .flat_map(|scene| &scene.content.instances)
        .map(|inst| inst.key.as_str())
        .collect()
}

/// 找出所有仍有資料的實例並計算換鍵計畫。`first_run_order` 為尚未完成首次設定時優先取得
/// 無後綴鍵的舊套件（之後的起始組合才會沿用它們的設定）。
pub fn plan(
    layout: &PersistedLayout,
    scenes: &SceneFile,
    disk: &DiskKeys,
    held: &Held,
    first_run_order: &[&str],
) -> MigrationPlan {
    let in_scenes = scene_keys(scenes);
    let retained: BTreeSet<&str> = layout
        .retained_instances
        .iter()
        .map(String::as_str)
        .collect();
    // 不看尺寸：管理中心會替每個已安裝的套件記下尺寸，只有尺寸不代表使用者放過它
    let mut meaningful: BTreeSet<&str> = in_scenes.union(&retained).copied().collect();
    meaningful.extend(layout.widget_tones.keys().map(String::as_str));
    meaningful.extend(layout.widget_fonts.keys().map(String::as_str));
    meaningful.extend(layout.dormant_placements.keys().map(String::as_str));
    meaningful.extend(
        layout
            .monitor_layouts
            .values()
            .flatten()
            .map(|p| p.stem.as_str()),
    );
    meaningful.extend(
        layout
            .smart_stacks
            .iter()
            .flat_map(|s| &s.widget_ids)
            .map(String::as_str),
    );
    let mut all = meaningful.clone();
    all.extend(layout.enabled_widgets.iter().map(String::as_str));
    all.extend(disk.present.iter().map(String::as_str));

    let mut splits = split_scopes(scenes, disk, held);
    // 已移除、等待清除的 `#n` 不搬（規則與下面的舊套件相同）
    splits.retain(|key, scope| {
        *scope == SplitScope::ScenesOnly
            || package_of(key) == key
            || layout.enabled_widgets.contains(key)
            || in_scenes.contains(key.as_str())
            || retained.contains(key.as_str())
    });

    let mut enabled: Vec<String> = layout.enabled_widgets.clone();
    if enabled.is_empty() && !layout.onboarding_completed {
        enabled = first_run_order
            .iter()
            .filter(|id| all.contains(**id))
            .map(ToString::to_string)
            .collect();
    }
    enabled.retain(|key| {
        if splits.get(key) == Some(&SplitScope::Moved) {
            return !is_hidden(layout, key);
        }
        renamed_legacy(key).is_none() || (held.allows_instance(key) && !is_hidden(layout, key))
    });

    let others: Vec<String> = all
        .into_iter()
        .filter(|key| !enabled.iter().any(|k| k == key))
        .filter(|key| {
            let Some(parsed) = InstanceKey::parse(key) else {
                return false;
            };
            if renamed_legacy(key).is_some() {
                // 停用的舊 `#n` 是已移除、等待清除的實例：不搬，照原規則由啟動清除刪掉
                let hidden = layout.enabled_widgets.iter().any(|k| k == key);
                return held.allows_instance(key)
                    && (hidden || meaningful.contains(key) || disk.live.contains(*key))
                    && (parsed.is_primary()
                        || hidden
                        || in_scenes.contains(key)
                        || retained.contains(key));
            }
            // 從未用過的新套件（只記了尺寸）不佔位，搬來的第一個實例才能沿用無後綴的鍵
            meaningful.contains(key) || disk.present.contains(*key)
        })
        .map(str::to_string)
        .collect();
    plan_instance_migration(&enabled, &others, &splits)
}

/// 版面中以套件 ID 記錄的資料是否還有要改寫的舊套件。
pub fn has_package_records(layout: &PersistedLayout, held: &Held) -> bool {
    let removed = layout
        .removed_bundled
        .iter()
        .filter(|id| !held.keeps_removed_record(id));
    removed
        .chain(layout.widget_categories.keys())
        .any(|id| held.allows_package(id))
}

/// 把 `map` 中的舊鍵換成新鍵；新鍵原有的（只有尺寸的）記錄由搬來的取代。
fn rename_map<V: Clone>(map: &HashMap<String, V>, plan: &MigrationPlan) -> HashMap<String, V> {
    let targets: HashSet<&str> = plan.entries.iter().map(|e| e.new_key.as_str()).collect();
    map.iter()
        .filter(|(key, _)| plan.entry(key).is_some() || !targets.contains(key.as_str()))
        .map(|(key, value)| (plan.new_key(key).to_string(), value.clone()))
        .collect()
}

fn rename_list(keys: &mut [String], plan: &MigrationPlan) {
    for key in keys {
        if let Some(entry) = plan.entry(key) {
            key.clone_from(&entry.new_key);
        }
    }
}

/// 把 `held` 以外的項目交給 `f` 改寫，`held` 的原樣放回。
fn except_held<V: Clone>(
    map: &BTreeMap<String, V>,
    held: &Held,
    f: impl FnOnce(&BTreeMap<String, V>) -> BTreeMap<String, V>,
) -> BTreeMap<String, V> {
    let (kept, rest): (BTreeMap<_, _>, BTreeMap<_, _>) = map
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .partition(|(k, _)| held.packages.contains(k));
    let mut out = f(&rest);
    out.extend(kept);
    out
}

/// 改寫整份版面（座標、尺寸、色調…的值一律不變，只換鍵）並寫入整併編號。`hidden` 為舊鍵要留著的實例
/// （藏著待辦）：停用但保留資料，可以從小工具庫放回來。
pub fn migrate_layout(
    layout: &PersistedLayout,
    plan: &MigrationPlan,
    held: &Held,
    hidden: &BTreeSet<String>,
    migration_id: &str,
) -> PersistedLayout {
    let plan = &plan.for_layout();
    let split: Vec<&str> = plan
        .entries
        .iter()
        .filter(|entry| matches!(entry.rule, KeyRule::Split(_)))
        .map(|entry| entry.old_key.as_str())
        .collect();
    let mut out = layout.clone();
    // 已被使用者移除的舊小工具不因整併而重新出現在桌面上（設定與資料保留）
    out.enabled_widgets
        .retain(|key| !(is_hidden(layout, key) && plan.entry(key).is_some()));
    rename_list(&mut out.enabled_widgets, plan);
    for stack in &mut out.smart_stacks {
        rename_list(&mut stack.widget_ids, plan);
    }
    out.widget_sizes = rename_map(&layout.widget_sizes, plan);
    // 從未放上桌面的舊套件只留有尺寸：沒有對應的實例，不帶過去
    out.widget_sizes.retain(|key, _| !held.allows_instance(key));
    for entry in &plan.entries {
        // 沒有記錄尺寸的實例一直以舊套件的預設尺寸顯示：明確記下，不改用新套件的預設尺寸
        if !layout.widget_sizes.contains_key(&entry.old_key) {
            out.widget_sizes
                .insert(entry.new_key.clone(), entry.rule.legacy_size());
        }
    }
    out.widget_tones = rename_map(&layout.widget_tones, plan);
    out.widget_fonts = rename_map(&layout.widget_fonts, plan);
    out.dormant_placements = rename_map(&layout.dormant_placements, plan);
    for placement in out
        .dormant_placements
        .values_mut()
        .chain(out.monitor_layouts.values_mut().flatten())
    {
        if let Some(entry) = plan.entry(&placement.stem) {
            placement.stem.clone_from(&entry.new_key);
        }
    }

    let removed: Vec<String> = layout
        .removed_bundled
        .iter()
        .filter(|id| !held.packages.contains(*id))
        .cloned()
        .collect();
    out.removed_bundled = migrate_removed_packages(&removed);
    let mut also_removed: BTreeMap<String, bool> =
        removed.iter().map(|id| (id.clone(), true)).collect();
    copy_split_records(&mut also_removed, split.iter().copied());
    for id in also_removed.into_keys() {
        if renamed_legacy(&id).is_none() && !out.removed_bundled.contains(&id) {
            out.removed_bundled.push(id);
        }
    }
    // 舊套件全部移除過、桌面上卻已有整合套件的小工具：不可因此把它隱藏
    out.removed_bundled.retain(|id| {
        layout.removed_bundled.contains(id)
            || !layout
                .enabled_widgets
                .iter()
                .any(|key| package_of(key) == id)
    });
    let kept = |id: &&String| held.keeps_removed_record(id);
    out.removed_bundled
        .extend(layout.removed_bundled.iter().filter(kept).cloned());
    for id in &mut out.added_bundled {
        if let Some(legacy) = renamed_legacy(id).filter(|_| !held.packages.contains(id.as_str())) {
            *id = legacy.package_id.to_string();
        }
    }
    let categories: BTreeMap<String, String> = layout
        .widget_categories
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut categories = except_held(&categories, held, |rest| {
        migrate_package_categories(rest, &layout.enabled_widgets)
    });
    copy_split_records(&mut categories, split.iter().copied());
    out.widget_categories = categories.into_iter().collect();

    // 舊的主實例停用後設定與資料一直保留；換成 `#n` 後也必須如此，不論目前是否啟用
    // （否則把待辦從桌面拿掉、重新啟動後內容就會被清除）
    for entry in &plan.entries {
        let was_primary = package_of(&entry.old_key) == entry.old_key;
        let is_primary = package_of(&entry.new_key) == entry.new_key;
        let hidden = layout.enabled_widgets.contains(&entry.old_key)
            && !out.enabled_widgets.contains(&entry.new_key);
        let was_retained = layout.retained_instances.contains(&entry.old_key);
        if (was_primary || hidden || was_retained)
            && !is_primary
            && !out.retained_instances.contains(&entry.new_key)
        {
            out.retained_instances.push(entry.new_key.clone());
        }
    }
    out.retained_instances
        .retain(|key| plan.entry(key).is_none());
    for key in hidden {
        if plan.entry(key).is_some() && !out.retained_instances.contains(key) {
            out.retained_instances.push(key.clone());
        }
    }
    out.package_migration = Some(migration_id.to_string());
    out
}

/// 已決定的換鍵（舊鍵 → 新鍵）。當機後續作時由日誌重建。
pub type KeyMap = BTreeMap<String, String>;

/// 改寫情境檔：實例鍵、設定、堆疊與類別。沒有舊鍵的情境不變；重複呼叫也不會再有變動。
pub fn migrate_scenes(file: &SceneFile, keys: &KeyMap) -> SceneFile {
    let mut out = file.clone();
    for scene in &mut out.scenes {
        migrate_scene(&mut scene.content, keys);
    }
    out
}

/// 改寫匯入的版面檔（可能由整併前的版本匯出）：舊鍵換成新鍵。`local` 為這台電腦上已有的實例與它們的
/// 模式：同一種小工具沿用本機的那一個（與整併前相同的鍵會對到同一個），模式不同的鍵不可佔用，
/// 否則會把別的小工具（例如待辦）改成另一種模式。
pub fn migrate_imported(content: &mut SceneContent, local: &BTreeMap<String, Option<String>>) {
    let mut taken: BTreeSet<String> = content
        .instances
        .iter()
        .filter(|inst| rule_of(inst).is_none())
        .map(|inst| inst.key.clone())
        .collect();
    let mut locals: Vec<(InstanceKey, &Option<String>)> = local
        .iter()
        .filter_map(|(key, mode)| Some((InstanceKey::parse(key)?, mode)))
        .collect();
    locals.sort_by_key(|(key, _)| key.index());
    let mut map = KeyMap::new();
    for inst in &content.instances {
        let Some(rule) = rule_of(inst) else {
            continue;
        };
        let same_kind = locals
            .iter()
            .filter(|(key, mode)| {
                key.package() == rule.package_id() && mode.as_deref() == Some(rule.mode())
            })
            .map(|(key, _)| key.to_string())
            .find(|key| !taken.contains(key));
        let fresh = || {
            let used = local.keys().chain(&taken).map(String::as_str);
            allocate_instance_key(rule.package_id(), used).map(|key| key.to_string())
        };
        if let Some(new_key) = same_kind.or_else(fresh) {
            taken.insert(new_key.clone());
            map.insert(inst.key.clone(), new_key);
        }
    }
    if !map.is_empty() {
        migrate_scene(content, &map);
    }
}

/// 情境（或匯入檔）裡的一個項目是否要換鍵：依它**自己存的**模式判斷。
fn rule_of(inst: &BundleInstance) -> Option<KeyRule> {
    KeyRule::for_mode(&inst.key, mode_in(&inst.config))
}

/// 匯入檔裡有要換鍵的項目。
pub fn needs_migration(content: &SceneContent) -> bool {
    content.instances.iter().any(|inst| rule_of(inst).is_some())
}

fn migrate_scene(content: &mut SceneContent, keys: &KeyMap) {
    // 模式留在原處的項目不換鍵，堆疊裡的同一個鍵也不換
    let staying: BTreeSet<String> = content
        .instances
        .iter()
        .filter(|inst| rule_of(inst).is_none())
        .map(|inst| inst.key.clone())
        .collect();
    let keys: &KeyMap = &keys
        .iter()
        .filter(|(old, _)| !staying.contains(*old))
        .map(|(old, new)| (old.clone(), new.clone()))
        .collect();
    // 類別以套件為單位套用：同一情境中合併到同一套件的實例必須得到同一個類別，規則與版面相同
    let mut overrides = BTreeMap::new();
    let mut order = Vec::new();
    for inst in &content.instances {
        if keys.contains_key(&inst.key) {
            order.push(inst.key.clone());
            if let Some(category) = &inst.category {
                overrides.insert(package_of(&inst.key).to_string(), category.clone());
            }
        }
    }
    if order.is_empty() {
        for stack in &mut content.stacks {
            rename_by_map(&mut stack.widget_ids, keys);
        }
        return;
    }
    let mut categories = migrate_package_categories(&overrides, &order);
    copy_split_records(&mut categories, order.iter().map(String::as_str));
    for inst in &mut content.instances {
        let (Some(new_key), Some(rule)) = (keys.get(&inst.key), rule_of(inst)) else {
            continue;
        };
        let mut config = StoredConfig {
            values: std::mem::take(&mut inst.config),
            user_set: BTreeSet::new(),
        };
        rule.migrate_config(&mut config);
        inst.config = config.values;
        inst.key.clone_from(new_key);
        inst.category = categories.get(rule.package_id()).cloned();
    }
    for stack in &mut content.stacks {
        rename_by_map(&mut stack.widget_ids, keys);
    }
}

fn rename_by_map(list: &mut [String], keys: &KeyMap) {
    for key in list {
        if let Some(new_key) = keys.get(key) {
            key.clone_from(new_key);
        }
    }
}

/// 一則預約中的提醒（不含內容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reminder {
    instance_key: String,
    id: String,
    at_ms: serde_json::Value,
}

impl Reminder {
    fn of(entry: &serde_json::Value) -> Option<Self> {
        Some(Self {
            instance_key: text(entry, "instance_key")?,
            id: text(entry, "id")?,
            at_ms: entry.get("at_ms")?.clone(),
        })
    }
}

fn text(entry: &serde_json::Value, field: &str) -> Option<String> {
    entry
        .get(field)
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// 整併前就在新鍵底下的提醒：新鍵是剛配置的，桌面上沒有這個小工具，所以是以前留下的，不可蓋過
/// 搬過去的那一則。只在第一次計畫時收集；整併後新的小工具自己預約的不在內，之後仍以它為準。
pub fn stale_reminders(raw: &str, keys: &KeyMap) -> Vec<Reminder> {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let all: Vec<Reminder> = root
        .get("scheduled")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(Reminder::of)
        .collect();
    let new_keys: HashSet<&String> = keys.values().collect();
    // 與搬過去的那一則完全相同時不必捨棄（捨棄會連搬好的一起刪掉）
    let moved = |stale: &Reminder| {
        all.iter().any(|r| {
            keys.get(&r.instance_key) == Some(&stale.instance_key)
                && r.id == stale.id
                && r.at_ms == stale.at_ms
        })
    };
    all.iter()
        .filter(|r| new_keys.contains(&r.instance_key) && !moved(r))
        .cloned()
        .collect()
}

/// 改寫 `notifications.json`：尚未送出的提醒跟著實例走（時間、內容與 id 不變，因此新的小工具重新預約
/// 時會覆寫同一則，不會響兩次），套件的通知開關合併。直接改 JSON：讀不懂的欄位原樣保留。
/// `stale` 是整併前就在新鍵底下的提醒（見 [`stale_reminders`]），一律捨棄。
/// 不需要改寫（或不是 JSON）時回傳 `None`。
pub fn migrate_notifications(
    raw: &str,
    keys: &KeyMap,
    stale: &[Reminder],
    held: &Held,
) -> Option<String> {
    let mut root: serde_json::Value = serde_json::from_str(raw).ok()?;
    let mut changed = false;
    if let Some(entries) = root.get_mut("scheduled").and_then(|v| v.as_array_mut()) {
        let before = entries.len();
        entries.retain(|entry| Reminder::of(entry).is_none_or(|r| !stale.contains(&r)));
        changed |= entries.len() != before;
        // 新的小工具已經自己重新預約過的那一則以新的為準
        let renewed: HashSet<(Option<String>, Option<String>)> = entries
            .iter()
            .map(|entry| (text(entry, "instance_key"), text(entry, "id")))
            .collect();
        entries.retain_mut(|entry| {
            let Some(new_key) = text(entry, "instance_key").and_then(|k| keys.get(&k)) else {
                return true;
            };
            changed = true;
            if renewed.contains(&(Some(new_key.clone()), text(entry, "id"))) {
                return false;
            }
            entry["instance_key"] = serde_json::Value::String(new_key.clone());
            true
        });
    }
    if let Some(switches) = root.get_mut("per_widget").and_then(|v| v.as_object_mut()) {
        let mut copied: BTreeMap<String, serde_json::Value> = switches
            .iter()
            .map(|(id, on)| (id.clone(), on.clone()))
            .collect();
        copy_split_records(&mut copied, keys.keys().map(String::as_str));
        for (id, on) in copied {
            if !switches.contains_key(&id) {
                switches.insert(id, on);
                changed = true;
            }
        }
        let eligible: BTreeMap<String, bool> = switches
            .iter()
            .filter(|(id, _)| held.allows_package(id))
            .filter_map(|(id, on)| Some((id.clone(), on.as_bool()?)))
            .collect();
        if !eligible.is_empty() {
            for (id, on) in migrate_package_notifications(&eligible) {
                switches.entry(id).or_insert(serde_json::Value::Bool(on));
            }
            switches.retain(|id, _| !eligible.contains_key(id));
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    serde_json::to_string_pretty(&root).ok()
}
