//! 裝置與場景清單的存檔（`<資料夾>/home.json`）。
//!
//! 金鑰以宿主的加密器（DPAPI，綁定目前的 Windows 使用者）加密後才寫入；檔案被複製到別台電腦也解不開。
//! 解不開的裝置仍然留在清單裡，請使用者重新貼上金鑰。這個檔案不屬於版面，不會隨匯出離開這台電腦。

use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::net::SocketAddrV4;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use deskkit_common::atomic_file::write_atomic;
use deskkit_common::widget_config::ConfigSecretCipher;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::addr::Reach;
use crate::controls::parse_key;
use crate::miot::plain_value;
use crate::packet::Token;
use crate::spec::valid_model;
use crate::state::{MAX_NAME_CHARS, clean_text, is_local_id};

/// 最多幾台裝置。
pub const MAX_DEVICES: usize = 64;
/// 最多幾個場景。
pub const MAX_SCENES: usize = 24;
/// 一個場景最多幾個步驟。
pub const MAX_STEPS: usize = 128;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const FILE: &str = "home.json";

/// 可以在執行緒之間共用的加密器。
pub type Cipher = Arc<dyn ConfigSecretCipher + Send + Sync>;

/// 使用者加入的一台裝置。
#[derive(Clone)]
pub struct Device {
    /// 本機編號（隨機；唯一會傳到畫面與卡片的編號）
    pub id: String,
    /// 裝置自己的編號
    pub did: u64,
    /// 名稱
    pub name: String,
    /// 房間
    pub room: String,
    /// 型號；裝置沒有回報時為空字串
    pub model: String,
    /// 位址
    pub addr: SocketAddrV4,
    /// 金鑰；解不開時為 `None`
    pub token: Option<Token>,
    /// 加密後的金鑰
    sealed: String,
}

impl std::fmt::Debug for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Device")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// 場景的一個步驟。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    /// 裝置的本機編號
    pub device: String,
    /// 屬性（`2.1`）
    pub key: String,
    /// 值
    pub value: Value,
}

/// 一個場景。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    /// 本機編號
    pub id: String,
    /// 名稱
    pub name: String,
    /// 步驟，依序執行
    pub steps: Vec<Step>,
}

/// 裝置與場景清單。
#[derive(Debug, Clone, Default)]
pub struct Home {
    /// 裝置
    pub devices: Vec<Device>,
    /// 場景
    pub scenes: Vec<Scene>,
}

#[derive(Serialize, Deserialize)]
struct FileDevice {
    id: String,
    did: u64,
    name: String,
    #[serde(default)]
    room: String,
    #[serde(default)]
    model: String,
    addr: SocketAddrV4,
    token: String,
}

#[derive(Default, Serialize, Deserialize)]
struct FileHome {
    version: u32,
    #[serde(default)]
    devices: Vec<FileDevice>,
    #[serde(default)]
    scenes: Vec<Scene>,
}

/// 產生新的本機編號。
#[must_use]
pub fn new_id() -> String {
    // 每個 `RandomState` 都有系統亂數產生的鍵：不能由裝置編號或位址推得
    format!("{:016x}", RandomState::new().build_hasher().finish())
}

/// 存檔的位置與加密器。
#[derive(Clone)]
pub struct Store {
    dir: PathBuf,
    reach: Reach,
    cipher: Cipher,
}

impl Store {
    /// 使用 `dir` 資料夾；還不會讀寫。
    #[must_use]
    pub fn new(dir: PathBuf, reach: Reach, cipher: Cipher) -> Self {
        Self { dir, reach, cipher }
    }

    /// 已下載規格的資料夾。
    #[must_use]
    pub fn specs_dir(&self) -> PathBuf {
        self.dir.join("specs")
    }

    fn file(&self) -> PathBuf {
        self.dir.join(FILE)
    }

    /// 加密金鑰並建立裝置。
    ///
    /// # Errors
    /// 無法加密時不建立，絕不以明文保存。
    pub fn device(
        &self,
        did: u64,
        addr: SocketAddrV4,
        token: &Token,
        model: &str,
    ) -> Result<Device, String> {
        Ok(Device {
            id: new_id(),
            did,
            name: String::new(),
            room: String::new(),
            model: if valid_model(model) {
                model.to_string()
            } else {
                String::new()
            },
            addr,
            sealed: self.seal(token)?,
            token: Some(token.clone()),
        })
    }

    /// 換成新的金鑰與位址。
    ///
    /// # Errors
    /// 無法加密。
    pub fn set_token(
        &self,
        device: &mut Device,
        addr: SocketAddrV4,
        token: &Token,
    ) -> Result<(), String> {
        device.sealed = self.seal(token)?;
        device.token = Some(token.clone());
        device.addr = addr;
        Ok(())
    }

    fn seal(&self, token: &Token) -> Result<String, String> {
        self.cipher
            .protect(&token.to_hex())
            .map_err(|_| "無法加密 Token，沒有儲存".to_string())
    }

    /// 讀取清單；沒有檔案時為空的清單。
    ///
    /// # Errors
    /// 檔案存在但讀不了：呼叫端不可把空的清單寫回去。
    pub fn load(&self) -> Result<Home, String> {
        const BAD: &str = "裝置清單讀不出來";
        let file = self.file();
        let size = match fs::metadata(&file) {
            Ok(meta) => meta.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Home::default()),
            Err(_) => return Err(BAD.to_string()),
        };
        if size > MAX_FILE_BYTES {
            return Err(BAD.to_string());
        }
        let bytes = fs::read(&file).map_err(|_| BAD.to_string())?;
        let stored: FileHome = serde_json::from_slice(&bytes).map_err(|_| BAD.to_string())?;
        if stored.version != 1 {
            return Err("裝置清單是較新的版本建立的".to_string());
        }
        let mut home = Home::default();
        for d in stored.devices.into_iter().take(MAX_DEVICES) {
            // 檔案內容也不可信：位址與編號不合規則的不載入
            if !is_local_id(&d.id)
                || !self.reach.allows(d.addr)
                || home.devices.iter().any(|x| x.id == d.id)
            {
                continue;
            }
            home.devices.push(Device {
                token: self
                    .cipher
                    .unprotect(&d.token)
                    .and_then(|hex| Token::from_hex(&hex)),
                id: d.id,
                did: d.did,
                name: clean_text(&d.name, MAX_NAME_CHARS),
                room: clean_text(&d.room, MAX_NAME_CHARS),
                model: if valid_model(&d.model) {
                    d.model
                } else {
                    String::new()
                },
                addr: d.addr,
                sealed: d.token,
            });
        }
        home.scenes = stored
            .scenes
            .into_iter()
            .filter(|s| is_local_id(&s.id))
            .take(MAX_SCENES)
            .map(|mut s| {
                s.name = clean_text(&s.name, MAX_NAME_CHARS);
                s.steps.retain(|step| {
                    parse_key(&step.key).is_some() && plain_value(&step.value).is_some()
                });
                s.steps.truncate(MAX_STEPS);
                s
            })
            .collect();
        Ok(home)
    }

    /// 寫入清單（原子取代；不留備份，移除的裝置不會留下金鑰）。
    ///
    /// # Errors
    /// 無法寫入。
    pub fn save(&self, home: &Home) -> Result<(), String> {
        const FAILED: &str = "無法儲存裝置清單";
        let stored = FileHome {
            version: 1,
            devices: home
                .devices
                .iter()
                .map(|d| FileDevice {
                    id: d.id.clone(),
                    did: d.did,
                    name: d.name.clone(),
                    room: d.room.clone(),
                    model: d.model.clone(),
                    addr: d.addr,
                    token: d.sealed.clone(),
                })
                .collect(),
            scenes: home.scenes.clone(),
        };
        let text = serde_json::to_vec_pretty(&stored).map_err(|_| FAILED.to_string())?;
        write_atomic(&self.file(), &text, false).map_err(|_| FAILED.to_string())?;
        Ok(())
    }
}

/// 這個資料夾裡有沒有裝置清單（不讀內容）。
#[must_use]
pub fn exists(dir: &Path) -> bool {
    dir.join(FILE).is_file()
}

impl Home {
    /// 找裝置。
    #[must_use]
    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.id == id)
    }

    /// 移除裝置，並從場景拿掉它的步驟；沒有步驟的場景一併移除。
    pub fn remove_device(&mut self, id: &str) {
        self.devices.retain(|d| d.id != id);
        for scene in &mut self.scenes {
            scene.steps.retain(|s| s.device != id);
        }
        self.scenes.retain(|s| !s.steps.is_empty());
    }
}

/// 由名稱判斷場景的圖示。
#[must_use]
pub fn scene_icon(name: &str) -> &'static str {
    const WORDS: &[(&str, &[&str])] = &[
        ("moon", &["睡", "晚", "夜"]),
        ("sun", &["起床", "早", "晨"]),
        ("leave", &["離", "出門", "外出"]),
        ("film", &["電影", "影片", "劇", "追"]),
        ("book", &["讀", "書", "工作", "專心"]),
        ("cup", &["咖啡", "茶", "休息", "用餐", "吃"]),
        ("home", &["回家", "到家", "家"]),
    ];
    WORDS
        .iter()
        .find(|(_, words)| words.iter().any(|w| name.contains(w)))
        .map_or("star", |(icon, _)| icon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::TestCipher;

    fn store(name: &str) -> Store {
        let dir =
            std::env::temp_dir().join(format!("deskkit-home-store-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Store::new(dir, Reach::Lan, Arc::new(TestCipher))
    }

    #[test]
    fn tokens_are_only_stored_encrypted() {
        let store = store("sealed");
        assert!(store.load().unwrap().devices.is_empty());
        let token = Token::from_hex("0123456789abcdef0123456789abcdef").unwrap();
        let addr = "192.168.1.20:54321".parse().unwrap();
        let mut device = store.device(7, addr, &token, "a.light.b").unwrap();
        device.name = "檯燈".to_string();
        assert!(!format!("{device:?}").contains("192.168"));
        let home = Home {
            devices: vec![device],
            scenes: Vec::new(),
        };
        store.save(&home).unwrap();
        let text = fs::read_to_string(store.file()).unwrap();
        assert!(!text.contains("0123456789abcdef"), "檔案裡沒有明文金鑰");
        let back = store.load().unwrap();
        assert_eq!(back.devices[0].token.as_ref(), Some(&token));
        assert_eq!(back.devices[0].name, "檯燈");
        // 解不開（例如換了電腦）：裝置還在，但沒有金鑰
        fs::write(store.file(), text.replace("test:", "other:")).unwrap();
        assert!(store.load().unwrap().devices[0].token.is_none());
        let _ = fs::remove_dir_all(&store.dir);
    }

    #[test]
    fn edited_files_cannot_point_outside_the_home_network() {
        let store = store("hostile");
        fs::create_dir_all(&store.dir).unwrap();
        let device = |id: &str, addr: &str| {
            format!(r#"{{"id":"{id}","did":1,"name":"x","addr":"{addr}","token":"t"}}"#)
        };
        let text = format!(
            r#"{{"version":1,"devices":[{},{},{},{}],"scenes":[]}}"#,
            device("00000000000000aa", "8.8.8.8:54321"),
            device("00000000000000ab", "192.168.1.2:80"),
            device("../../etc", "192.168.1.2:54321"),
            device("00000000000000ac", "192.168.1.2:54321"),
        );
        fs::write(store.file(), text).unwrap();
        let home = store.load().unwrap();
        assert_eq!(home.devices.len(), 1);
        assert_eq!(home.devices[0].id, "00000000000000ac");
        // 損壞的檔案回報錯誤，不當成空的清單
        fs::write(store.file(), "{").unwrap();
        assert!(store.load().is_err());
        let _ = fs::remove_dir_all(&store.dir);
    }

    #[test]
    fn removing_a_device_cleans_its_scenes() {
        let step = |device: &str| Step {
            device: device.to_string(),
            key: "2.1".to_string(),
            value: true.into(),
        };
        let scene = |steps| Scene {
            id: new_id(),
            name: "睡前".to_string(),
            steps,
        };
        let mut home = Home {
            devices: Vec::new(),
            scenes: vec![scene(vec![step("a"), step("b")]), scene(vec![step("a")])],
        };
        home.remove_device("a");
        assert_eq!(home.scenes.len(), 1);
        assert_eq!(home.scenes[0].steps, [step("b")]);
        assert_eq!(scene_icon("睡前"), "moon");
        assert!(is_local_id(&new_id()) && new_id() != new_id());
    }
}
