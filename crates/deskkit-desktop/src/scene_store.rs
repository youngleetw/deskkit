//! 情境（`R-27` / C6）：多組完整桌面快照，存於 `%LOCALAPPDATA%\DeskKit\scenes.json`。
//!
//! - 情境是**完整快照**（不是差異）：啟用的小工具、尺寸、位置、堆疊、各實例的非機密設定與外觀覆寫。
//! - 目前作用中的情境沒有「儲存」按鈕：在它作用中所做的變更都屬於它（與 macOS「專注模式」相同），
//!   切換離開、結束與每次版面儲存後由宿主重新擷取。
//! - 全域外觀（主題、全域色調、全域字型）不屬於任何情境，維持全域。
//! - 版面檔（`layout.json`）的 schema 維持 v3，情境完全獨立於它：沒有情境時行為與以前相同。
//!
//! 寫入一律經 [`deskkit_common::atomic_file`]（`.tmp` → 驗證 → 取代，保留 `.bak`）；
//! 損毀的檔案（主檔與備份都讀不到）一律當成「沒有情境」，絕不 panic。

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use deskkit_common::atomic_file::{backup_path, write_atomic};
use serde::{Deserialize, Serialize};

use crate::layout_bundle::SceneContent;

/// `scenes.json` 格式版本。
pub const SCENE_FILE_VERSION: u32 = 1;
/// 最多幾個情境。
pub const MAX_SCENES: usize = 12;
/// 情境名稱最多幾個字元（去頭尾空白後）。
pub const MAX_SCENE_NAME_CHARS: usize = 24;
/// 情境識別碼最長的位元組數。
const MAX_SCENE_ID_BYTES: usize = 32;

/// 單一情境。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scene {
    /// 穩定識別碼（`scene-<n>`；改名不變）
    pub id: String,
    /// 顯示名稱（已清理、唯一）
    pub name: String,
    /// 完整的桌面快照
    pub content: SceneContent,
}

/// `scenes.json` 的內容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneFile {
    /// 格式版本（[`SCENE_FILE_VERSION`]）
    pub version: u32,
    /// 目前作用中的情境 ID（`None` = 桌面不屬於任何情境）
    #[serde(default)]
    pub active: Option<String>,
    /// 情境清單（依使用者建立的順序）
    #[serde(default)]
    pub scenes: Vec<Scene>,
}

impl Default for SceneFile {
    fn default() -> Self {
        Self {
            version: SCENE_FILE_VERSION,
            active: None,
            scenes: Vec::new(),
        }
    }
}

/// 情境操作失敗的原因（介面依此顯示對應文字）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneError {
    /// 名稱清理後是空的
    EmptyName,
    /// 已經有同名的情境
    DuplicateName,
    /// 已達 [`MAX_SCENES`]
    TooMany,
    /// 找不到這個情境
    NotFound,
}

impl SceneFile {
    /// 依 ID 找情境。
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Scene> {
        self.scenes.iter().find(|s| s.id == id)
    }

    /// 依 ID 找情境（可修改）。
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Scene> {
        self.scenes.iter_mut().find(|s| s.id == id)
    }

    /// 目前作用中的情境。
    #[must_use]
    pub fn active_scene(&self) -> Option<&Scene> {
        self.active.as_deref().and_then(|id| self.get(id))
    }

    /// 是否已有同名情境（不分大小寫；`except` 為改名中的情境本身）。
    #[must_use]
    pub fn name_taken(&self, name: &str, except: Option<&str>) -> bool {
        let lower = name.to_lowercase();
        self.scenes
            .iter()
            .any(|s| Some(s.id.as_str()) != except && s.name.to_lowercase() == lower)
    }

    /// 新增情境並回傳它的 ID。名稱先清理（[`sanitize_scene_name`]），必須非空且不重複。
    ///
    /// # Errors
    /// 名稱是空的、重複，或已達 [`MAX_SCENES`] 時回傳 [`SceneError`]。
    pub fn add(&mut self, raw_name: &str, content: SceneContent) -> Result<String, SceneError> {
        if self.scenes.len() >= MAX_SCENES {
            return Err(SceneError::TooMany);
        }
        let name = sanitize_scene_name(raw_name);
        if name.is_empty() {
            return Err(SceneError::EmptyName);
        }
        if self.name_taken(&name, None) {
            return Err(SceneError::DuplicateName);
        }
        let id = self.next_id();
        self.scenes.push(Scene {
            id: id.clone(),
            name,
            content,
        });
        Ok(id)
    }

    /// 改名。
    ///
    /// # Errors
    /// 找不到情境、名稱清理後是空的或與其他情境重複時回傳 [`SceneError`]。
    pub fn rename(&mut self, id: &str, raw_name: &str) -> Result<(), SceneError> {
        let name = sanitize_scene_name(raw_name);
        if name.is_empty() {
            return Err(SceneError::EmptyName);
        }
        if self.name_taken(&name, Some(id)) {
            return Err(SceneError::DuplicateName);
        }
        let scene = self.get_mut(id).ok_or(SceneError::NotFound)?;
        scene.name = name;
        Ok(())
    }

    /// 刪除情境並回傳它（與原本的位置，供「復原」放回原處）。刪除作用中的情境時桌面保持原樣，
    /// 只把 `active` 設為 `None`。
    pub fn remove(&mut self, id: &str) -> Option<(usize, Scene)> {
        let index = self.scenes.iter().position(|s| s.id == id)?;
        let scene = self.scenes.remove(index);
        if self.active.as_deref() == Some(id) {
            self.active = None;
        }
        Some((index, scene))
    }

    /// 把刪除的情境放回原本的位置（「復原」）。名稱已被佔用時加上序號；已達上限時不放回。
    pub fn restore(&mut self, index: usize, mut scene: Scene) -> bool {
        if self.scenes.len() >= MAX_SCENES || self.get(&scene.id).is_some() {
            return false;
        }
        scene.name = self.unique_name(&scene.name, None);
        let at = index.min(self.scenes.len());
        self.scenes.insert(at, scene);
        true
    }

    /// 以 `base` 為基礎產生不重複的名稱（`工作`、`工作 2`、`工作 3`…，長度不超過上限）。
    #[must_use]
    pub fn unique_name(&self, base: &str, except: Option<&str>) -> String {
        let base = sanitize_scene_name(base);
        let base = if base.is_empty() {
            deskkit_common::ui_copy::SCENES_TITLE.to_string()
        } else {
            base
        };
        if !self.name_taken(&base, except) {
            return base;
        }
        for n in 2..=99u32 {
            let suffix = format!(" {n}");
            let keep = MAX_SCENE_NAME_CHARS.saturating_sub(suffix.chars().count());
            let candidate: String = base.chars().take(keep).collect::<String>() + &suffix;
            if !self.name_taken(&candidate, except) {
                return candidate;
            }
        }
        base
    }

    /// 下一個未使用的情境 ID。
    fn next_id(&self) -> String {
        let max = self
            .scenes
            .iter()
            .filter_map(|s| s.id.strip_prefix("scene-")?.parse::<u32>().ok())
            .max()
            .unwrap_or(0);
        format!("scene-{}", max.saturating_add(1))
    }

    /// 讀入後的清理：版本不符、重複 ID、無效名稱或超過上限的項目一律丟棄，`active` 指向不存在的
    /// 情境時清為 `None`。回傳是否有改變。
    pub fn sanitize(&mut self) -> bool {
        let before = self.clone();
        let mut kept: Vec<Scene> = Vec::new();
        for mut scene in std::mem::take(&mut self.scenes) {
            if kept.len() >= MAX_SCENES {
                break;
            }
            let id_ok = !scene.id.is_empty()
                && scene.id.len() <= MAX_SCENE_ID_BYTES
                && scene
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
            if !id_ok || kept.iter().any(|s| s.id == scene.id) {
                continue;
            }
            scene.name = sanitize_scene_name(&scene.name);
            if scene.name.is_empty() {
                continue;
            }
            let lower = scene.name.to_lowercase();
            if kept.iter().any(|s| s.name.to_lowercase() == lower) {
                continue;
            }
            kept.push(scene);
        }
        self.scenes = kept;
        if self
            .active
            .as_deref()
            .is_some_and(|id| self.get(id).is_none())
        {
            self.active = None;
        }
        self.version = SCENE_FILE_VERSION;
        *self != before
    }
}

/// 清理情境名稱：去掉控制字元與 Unicode 雙向控制字元、合併連續空白、去頭尾空白，
/// 最多 [`MAX_SCENE_NAME_CHARS`] 個字元。
#[must_use]
pub fn sanitize_scene_name(raw: &str) -> String {
    sanitize_label(raw, MAX_SCENE_NAME_CHARS)
}

/// 清理要顯示的短文字（情境名稱、版面檔中的小工具名稱）：去掉控制字元與 Unicode 雙向控制字元、
/// 合併連續空白、去頭尾空白，最多 `max_chars` 個字元。
#[must_use]
pub fn sanitize_label(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for c in raw.chars() {
        if c.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if c.is_control() || is_bidi_control(c) {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(c);
    }
    out.chars()
        .take(max_chars)
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// 會改變文字顯示方向、可用來偽裝名稱內容的 Unicode 雙向控制字元（與 `deskkit-common` 的判斷一致）。
const fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// 預設的情境檔路徑（與版面檔同一個資料夾）。
#[must_use]
pub fn default_scenes_path() -> PathBuf {
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        if !local_app_data.trim().is_empty() {
            return PathBuf::from(local_app_data)
                .join("DeskKit")
                .join("scenes.json");
        }
    }
    env::temp_dir().join("DeskKit").join("scenes.json")
}

/// 解析情境檔內容；格式不符或版本較新時回傳 `None`。
#[must_use]
pub fn parse_scene_file(raw: &[u8]) -> Option<SceneFile> {
    let mut file: SceneFile = serde_json::from_slice(raw).ok()?;
    if file.version != SCENE_FILE_VERSION {
        return None;
    }
    // 內容與匯入的版面檔一樣驗證：實例鍵會組成設定檔路徑、欄列數會進入對應計算，
    // 被改壞或竄改的情境整個丟掉（其他情境照常載入）
    file.scenes.retain_mut(|scene| {
        crate::layout_bundle::validate_scene_content(&mut scene.content).is_ok()
    });
    file.sanitize();
    Some(file)
}

/// 讀取情境檔：主檔讀不到時改讀 `.bak`；兩者都讀不到時回傳空的情境檔（絕不 panic）。
#[must_use]
pub fn load_scenes(path: &Path) -> SceneFile {
    [path.to_path_buf(), backup_path(path)]
        .iter()
        .find_map(|candidate| {
            fs::read(candidate)
                .ok()
                .and_then(|raw| parse_scene_file(&raw))
        })
        .unwrap_or_default()
}

/// 序列化情境檔（寫入前先反序列化自檢）。
///
/// # Errors
/// 序列化或自檢失敗時回傳 [`io::Error`]。
pub fn serialize_scenes(file: &SceneFile) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec_pretty(file)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    // 自檢：讀回來的情境數必須相同（不能寫出一個下次載入會被丟掉的情境）
    if parse_scene_file(&bytes).is_none_or(|parsed| parsed.scenes.len() != file.scenes.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "scene file failed self-check",
        ));
    }
    Ok(bytes)
}

/// 原子寫入已序列化的情境檔（內容與目前的主檔相同時不寫）。
///
/// # Errors
/// 建立目錄、寫入或取代失敗時回傳 [`io::Error`]。
pub fn write_scenes_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if fs::read(path).is_ok_and(|current| current == bytes) {
        return Ok(());
    }
    write_atomic(path, bytes, true).map(|_| ())
}

/// 序列化並原子寫入情境檔。
///
/// # Errors
/// 序列化或寫入失敗時回傳 [`io::Error`]。
pub fn save_scenes(path: &Path, file: &SceneFile) -> io::Result<()> {
    write_scenes_bytes(path, &serialize_scenes(file)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        env::temp_dir()
            .join(format!("deskkit_scenes_{tag}_{nanos}"))
            .join("scenes.json")
    }

    #[test]
    fn names_are_trimmed_stripped_capped_and_unique() {
        assert_eq!(sanitize_scene_name("  工作  "), "工作");
        assert_eq!(sanitize_scene_name("居\u{202E}家\n"), "居家");
        assert_eq!(sanitize_scene_name("a   b\tc"), "a b c");
        assert_eq!(sanitize_scene_name(&"長".repeat(40)).chars().count(), 24);
        assert_eq!(sanitize_scene_name(" \u{200F} "), "");

        let mut file = SceneFile::default();
        let work = file.add(" 工作 ", SceneContent::default()).expect("add");
        assert_eq!(
            file.add("工作", SceneContent::default()),
            Err(SceneError::DuplicateName)
        );
        assert_eq!(
            file.add("WORK", SceneContent::default()).map(|_| ()),
            Ok(())
        );
        assert_eq!(
            file.add("work", SceneContent::default()),
            Err(SceneError::DuplicateName),
            "不分大小寫"
        );
        assert_eq!(
            file.add("\u{202E}", SceneContent::default()),
            Err(SceneError::EmptyName)
        );
        assert_eq!(file.rename(&work, "WORK"), Err(SceneError::DuplicateName));
        assert_eq!(file.rename(&work, "工作"), Ok(()), "改成自己的名字");
        assert_eq!(file.unique_name("工作", None), "工作 2");
        for i in 0..10 {
            let _ = file.add(&format!("s{i}"), SceneContent::default());
        }
        assert_eq!(file.scenes.len(), MAX_SCENES);
        assert_eq!(
            file.add("more", SceneContent::default()),
            Err(SceneError::TooMany)
        );
    }

    #[test]
    fn deleting_the_active_scene_clears_active_and_undo_restores_it_in_place() {
        let mut file = SceneFile::default();
        let a = file.add("工作", SceneContent::default()).expect("a");
        let b = file.add("居家", SceneContent::default()).expect("b");
        file.active = Some(a.clone());
        let (index, removed) = file.remove(&a).expect("remove");
        assert_eq!(index, 0);
        assert_eq!(file.active, None);
        assert!(file.restore(index, removed));
        assert_eq!(file.scenes[0].id, a);
        assert_eq!(file.scenes[1].id, b);
        assert!(
            file.add("x", SceneContent::default())
                .is_ok_and(|id| id == "scene-3")
        );
    }

    #[test]
    fn corrupt_or_newer_files_load_as_empty_and_saves_round_trip() {
        let path = temp_path("roundtrip");
        assert_eq!(load_scenes(&path), SceneFile::default(), "不存在");
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        for garbage in [
            &b"{ not json"[..],
            b"",
            b"\xff\xfe\x00",
            br#"{"version": 2, "scenes": []}"#,
            br#"{"version": 1, "scenes": [{"id": 5}]}"#,
            br"[1,2,3]",
        ] {
            fs::write(&path, garbage).expect("write");
            assert_eq!(load_scenes(&path), SceneFile::default());
        }

        let mut file = SceneFile::default();
        let id = file.add("工作", SceneContent::default()).expect("add");
        file.active = Some(id);
        save_scenes(&path, &file).expect("save");
        assert_eq!(load_scenes(&path), file);
        // 主檔損毀時由備份還原（第二次儲存才有備份）
        file.scenes[0].name = "居家".into();
        save_scenes(&path, &file).expect("save 2");
        fs::write(&path, b"{broken").expect("corrupt");
        assert_eq!(load_scenes(&path).scenes[0].name, "工作");
        if let Some(dir) = path.parent() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn sanitize_drops_bad_ids_duplicates_and_dangling_active() {
        let raw = r#"{"version": 1, "active": "scene-9", "scenes": [
            {"id": "scene-1", "name": " 工作 ", "content": {}},
            {"id": "scene-1", "name": "重複 ID", "content": {}},
            {"id": "../x", "name": "壞 ID", "content": {}},
            {"id": "scene-2", "name": "工作", "content": {}},
            {"id": "scene-3", "name": "", "content": {}}
        ]}"#;
        let file = parse_scene_file(raw.as_bytes()).expect("parse");
        assert_eq!(file.scenes.len(), 1);
        assert_eq!(file.scenes[0].name, "工作");
        assert_eq!(file.active, None);
    }

    /// 一個情境檔，第二個情境的內容由 `bad_monitor`／`bad_key` 決定。
    fn scene_file_with(bad_monitor: &str, bad_key: &str) -> String {
        let ok_monitor = r#"{"ref_id": 0, "primary": true, "cols": 10, "rows": 6}"#;
        let inst = |key: &str| {
            let key = serde_json::to_string(key).expect("json string");
            format!(
                r#"{{"key": {key}, "size": "small_2x2", "monitor_ref": 0, "col": 1, "row": 1}}"#
            )
        };
        format!(
            r#"{{"version": 1, "active": "scene-2", "scenes": [
                {{"id": "scene-1", "name": "工作", "content": {{"monitors": [{ok_monitor}], "instances": [{}]}}}},
                {{"id": "scene-2", "name": "居家", "content": {{"monitors": [{bad_monitor}], "instances": [{}]}}}}
            ]}}"#,
            inst("com.deskkit.clock"),
            inst(bad_key),
        )
    }

    #[test]
    fn scenes_with_unsafe_content_are_dropped_on_load() {
        let ok_monitor = r#"{"ref_id": 0, "primary": true, "cols": 10, "rows": 6}"#;
        // 先確認格式本身是對的：兩個情境都合法時都載入
        let both_valid =
            parse_scene_file(scene_file_with(ok_monitor, "com.deskkit.notes#2").as_bytes())
                .expect("parse");
        assert_eq!(both_valid.scenes.len(), 2);
        // 實例鍵含路徑穿越（設定檔路徑由它組成）：整個情境丟掉，其他情境照常
        for bad_key in [
            r"com.deskkit.clock#..\..\x",
            "com.deskkit.clock#../../x",
            "..\\..\\evil",
            "com.deskkit.clock#1000",
        ] {
            let file =
                parse_scene_file(scene_file_with(ok_monitor, bad_key).as_bytes()).expect("parse");
            assert_eq!(file.scenes.len(), 1, "{bad_key}");
            assert_eq!(file.scenes[0].name, "工作");
            assert_eq!(file.active, None, "作用中的情境被丟掉");
        }
        // 極大的欄列數與座標（會進入錨點計算）
        for bad_monitor in [
            r#"{"ref_id": 0, "primary": true, "cols": 2147483647, "rows": 6}"#,
            r#"{"ref_id": 0, "primary": true, "cols": 10, "rows": -2147483648}"#,
            r#"{"ref_id": 0, "primary": true, "cols": 10, "rows": 6, "origin_dip": [2147483647, 0]}"#,
        ] {
            let file =
                parse_scene_file(scene_file_with(bad_monitor, "com.deskkit.notes").as_bytes())
                    .expect("parse");
            assert_eq!(file.scenes.len(), 1, "{bad_monitor}");
        }
        // 自檢：不會寫出下次載入會被丟掉的情境
        let mut file = SceneFile::default();
        let id = file.add("工作", SceneContent::default()).expect("add");
        if let Some(scene) = file.get_mut(&id) {
            scene
                .content
                .monitors
                .push(crate::layout_bundle::BundleMonitor {
                    ref_id: 0,
                    primary: true,
                    cols: i32::MAX,
                    rows: 6,
                    origin_dip: [0, 0],
                });
        }
        assert!(serialize_scenes(&file).is_err());
    }
}
