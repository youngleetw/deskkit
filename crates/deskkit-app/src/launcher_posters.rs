//! 啟動器「海報」風格的圖片來源：全部是這台電腦上已經有的檔案，不連線、不複製，也不改動任何檔案。
//!
//! 依序：使用者替這個項目挑的圖片、海報資料夾裡同名的圖片、Steam 已經下載在本機的遊戲封面。都找不到
//! 或打不開時沿用系統圖示，由卡片畫成素面格。只有選了海報風格的啟動器才會讀這些位置。
//!
//! 全部在取得圖示的背景執行緒執行；小工具拿不到路徑與像素。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use deskkit_common::launcher::{self, open_tile_action};
use deskkit_desktop::{LaunchPolicy, VettedLaunch, resolve_and_vet};
use deskkit_render::photo_decode::PhotoDecoder;
use deskkit_render::{TileImage, TileImages};

/// 使用者挑的圖片（宿主自己記的設定鍵）：`識別碼*路徑`，以 `|` 分隔（路徑不可能含有這兩個字元）。
pub const PICKED_KEY: &str = "posters";
/// 海報資料夾的設定鍵。
const FOLDER_KEY: &str = "poster_folder";
/// 可以當海報的圖片副檔名。
const EXTENSIONS: [&str; 5] = ["jpg", "jpeg", "png", "webp", "bmp"];
/// 選檔視窗的篩選（接在 `*.` 後面）。
pub const PICK_FILTER: &str = "jpg;*.jpeg;*.png;*.webp;*.bmp";
/// 海報資料夾最多看幾個檔案。
const MAX_FOLDER_FILES: usize = 4_000;
/// 解碼大小（像素）：項目少時夠 6×4 的主打使用；項目多時縮小，32 張合計約 6 MiB。
const LARGE: (u32, u32) = (300, 450);
const SMALL: (u32, u32) = (180, 270);
const MAX_LARGE: usize = 10;

/// 海報風格需要的設定；其他風格為 `None`。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PosterSource {
    folder: Option<PathBuf>,
    picked: BTreeMap<u32, PathBuf>,
}

impl PosterSource {
    pub fn of(values: &BTreeMap<String, String>) -> Option<Self> {
        let value = |key: &str| values.get(key).map(|v| v.trim()).unwrap_or_default();
        (value("display_style") == "posters").then(|| Self {
            folder: Some(value(FOLDER_KEY))
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            picked: parse_picked(value(PICKED_KEY)),
        })
    }

    /// 把找得到海報的項目換成海報；其餘保留系統圖示。
    pub fn load<S: AsRef<str>>(
        &self,
        items: &[(usize, S)],
        policy: &LaunchPolicy,
        images: &mut TileImages,
    ) {
        let steam = SteamArt::new(deskkit_desktop::game_check::steam_folder());
        let files = self.folder.as_deref().map(images_in).unwrap_or_default();
        let target = if items.len() <= MAX_LARGE {
            LARGE
        } else {
            SMALL
        };
        let found: Vec<(usize, Vec<PathBuf>)> = items
            .iter()
            .map(|(slot, raw)| {
                let paths = self.candidates(raw.as_ref(), &files, policy, &steam);
                (*slot, paths)
            })
            .collect();
        // 取系統圖示的執行緒可能已經用另一種模式初始化 COM，解碼器在那裡建立不了
        let decoded = std::thread::spawn(move || decode_first(&found, target));
        for (slot, image) in decoded.join().unwrap_or_default() {
            images.insert(open_tile_action(slot), image);
        }
    }

    /// 這個項目可能的圖片，依優先順序；前面的打不開時再試下一個。
    fn candidates(
        &self,
        raw: &str,
        files: &HashMap<String, PathBuf>,
        policy: &LaunchPolicy,
        steam: &SteamArt,
    ) -> Vec<PathBuf> {
        let mut found = Vec::new();
        found.extend(self.picked.get(&item_id(raw)).cloned());
        if let Some(Ok(entry)) = launcher::parse_entry(raw) {
            found.extend(files.get(&file_stem(&entry.label)).cloned());
        }
        if let Ok(VettedLaunch::Program { path, .. }) = resolve_and_vet(raw, policy) {
            found.extend(steam.cover_of(&path));
        }
        found
    }
}

/// 每個項目第一張打得開的圖片。
fn decode_first(found: &[(usize, Vec<PathBuf>)], target: (u32, u32)) -> Vec<(usize, TileImage)> {
    let Some(decoder) = PhotoDecoder::new() else {
        return Vec::new();
    };
    found
        .iter()
        .filter_map(|(slot, paths)| {
            let image = paths
                .iter()
                .find_map(|path| decoder.decode(path, target).ok()?.image.to_tile_image())?;
            Some((*slot, image))
        })
        .collect()
}

/// 項目的識別碼：由目標算出（FNV-1a），改名或換順序後仍認得同一項。
pub fn item_id(raw: &str) -> u32 {
    let (_, target) = launcher::split_entry(raw);
    let target = target.trim().to_lowercase();
    target.bytes().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

fn parse_picked(wire: &str) -> BTreeMap<u32, PathBuf> {
    wire.split('|')
        .filter_map(|entry| {
            let (id, path) = entry.split_once('*')?;
            Some((id.parse().ok()?, PathBuf::from(path)))
        })
        .collect()
}

/// 記下替項目挑的圖片，回傳新的設定值；項目已經移除的一併清掉。
pub fn with_picked(values: &BTreeMap<String, String>, raw: &str, path: &Path) -> String {
    let mut picked = parse_picked(values.get(PICKED_KEY).map_or("", String::as_str));
    picked.insert(item_id(raw), path.to_path_buf());
    let known: Vec<u32> = crate::launcher_host::configured_items(values)
        .into_iter()
        .map(|(_, raw)| item_id(raw))
        .collect();
    picked
        .iter()
        .filter(|(id, _)| known.contains(id))
        .map(|(id, path)| format!("{id}*{}", path.display()))
        .collect::<Vec<_>>()
        .join("|")
}

/// 檔名比對用：小寫，去掉檔名不能有的字元與頭尾空白。
fn file_stem(name: &str) -> String {
    let kept: String = name
        .chars()
        .filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    kept.trim().to_lowercase()
}

/// 資料夾（不含子資料夾）裡的圖片，以檔名為鍵。
fn images_in(folder: &Path) -> HashMap<String, PathBuf> {
    let mut found = HashMap::new();
    let Ok(entries) = std::fs::read_dir(folder) else {
        return found;
    };
    for entry in entries.take(MAX_FOLDER_FILES).flatten() {
        let path = entry.path();
        let known = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| EXTENSIONS.iter().any(|known| e.eq_ignore_ascii_case(known)));
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()).filter(|_| known) {
            found.entry(file_stem(stem)).or_insert(path);
        }
    }
    found
}

/// Steam 用戶端存在本機的直式封面。
struct SteamArt {
    /// Steam 的安裝資料夾
    root: Option<PathBuf>,
}

impl SteamArt {
    const fn new(root: Option<PathBuf>) -> Self {
        Self { root }
    }

    /// 執行檔屬於哪個遊戲，以及它的封面；不是 Steam 安裝的遊戲或沒有封面時為 `None`。
    fn cover_of(&self, exe: &Path) -> Option<PathBuf> {
        let (library, folder) = game_folder(exe)?;
        let app = app_id(&library, &folder)?;
        // 遊戲可能裝在另一顆磁碟；封面只在 Steam 自己的資料夾裡
        let own = library.parent().map(Path::to_path_buf);
        self.root
            .iter()
            .cloned()
            .chain(own)
            .find_map(|root| cover_in(&root.join("appcache").join("librarycache"), &app))
    }
}

/// `…\steamapps\common\<遊戲>\…` 拆成 steamapps 資料夾與遊戲資料夾名稱。
fn game_folder(exe: &Path) -> Option<(PathBuf, String)> {
    let is = |path: &Path, name: &str| {
        path.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
    };
    exe.ancestors().find_map(|dir| {
        let common = dir.parent().filter(|p| is(p, "common"))?;
        let library = common.parent().filter(|p| is(p, "steamapps"))?;
        Some((
            library.to_path_buf(),
            dir.file_name()?.to_str()?.to_string(),
        ))
    })
}

/// 由 `appmanifest_<編號>.acf` 找出遊戲編號。
fn app_id(library: &Path, folder: &str) -> Option<String> {
    /// 一份清單檔只有幾 KiB；更大的不是它。
    const MAX_BYTES: u64 = 256 * 1024;
    std::fs::read_dir(library)
        .ok()?
        .flatten()
        .find_map(|entry| {
            let name = entry.file_name();
            let id = name
                .to_str()?
                .strip_prefix("appmanifest_")?
                .strip_suffix(".acf")?;
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            if entry.metadata().ok()?.len() > MAX_BYTES {
                return None;
            }
            let text = std::fs::read_to_string(entry.path()).ok()?;
            install_dir(&text)
                .is_some_and(|dir| dir.eq_ignore_ascii_case(folder))
                .then(|| id.to_string())
        })
}

/// 清單檔裡 `"installdir" "<資料夾>"` 的值。
fn install_dir(text: &str) -> Option<&str> {
    text.lines().find_map(|line| {
        let mut parts = line.split('"').skip(1).step_by(2);
        (parts.next()? == "installdir").then(|| parts.next())?
    })
}

/// 封面檔：新舊版 Steam 的三種位置。
fn cover_in(cache: &Path, app: &str) -> Option<PathBuf> {
    const NAME: &str = "library_600x900.jpg";
    let folder = cache.join(app);
    let direct = [cache.join(format!("{app}_{NAME}")), folder.join(NAME)];
    if let Some(path) = direct.into_iter().find(|p| p.is_file()) {
        return Some(path);
    }
    std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .take(64)
        .map(|entry| entry.path().join(NAME))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 測試結束時刪除的資料夾。
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("deskkit-posters-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 測試自己建立的資料夾；不讀這台電腦上真正的遊戲庫。
    struct Library(TempDir);

    impl Library {
        fn new() -> Self {
            let dir = TempDir::new();
            let root = dir.path();
            for sub in [
                r"steamapps\common\Star Garden\bin",
                r"steamapps\common\Paper Boats",
                r"appcache\librarycache\200\ab12",
            ] {
                std::fs::create_dir_all(root.join(sub)).expect("dirs");
            }
            let write = |path: &str, text: &str| {
                std::fs::write(root.join(path), text).expect("write");
            };
            write(
                r"steamapps\appmanifest_100.acf",
                "\"AppState\"\n{\n\t\"appid\"\t\t\"100\"\n\t\"installdir\"\t\t\"Star Garden\"\n}",
            );
            write(
                r"steamapps\appmanifest_200.acf",
                "\"AppState\"\n{\n\t\"installdir\"\t\t\"Paper Boats\"\n}",
            );
            write(r"appcache\librarycache\100_library_600x900.jpg", "x");
            write(r"appcache\librarycache\200\ab12\library_600x900.jpg", "x");
            Self(dir)
        }

        fn path(&self, sub: &str) -> PathBuf {
            self.0.path().join(sub)
        }
    }

    #[test]
    fn steam_covers_are_found_from_the_program_path() {
        let library = Library::new();
        let steam = SteamArt::new(None);
        assert_eq!(
            steam.cover_of(&library.path(r"steamapps\common\Star Garden\bin\game.exe")),
            Some(library.path(r"appcache\librarycache\100_library_600x900.jpg"))
        );
        assert_eq!(
            steam.cover_of(&library.path(r"steamapps\common\Paper Boats\boats.exe")),
            Some(library.path(r"appcache\librarycache\200\ab12\library_600x900.jpg"))
        );
        for other in [
            r"steamapps\common\Unknown\x.exe",
            r"steamapps\common\x.exe",
            r"tools\x.exe",
        ] {
            assert_eq!(steam.cover_of(&library.path(other)), None, "{other}");
        }
        // 遊戲在另一顆磁碟、封面在 Steam 自己的資料夾
        let away = Library::new();
        std::fs::remove_dir_all(away.path("appcache")).expect("remove");
        let steam = SteamArt::new(Some(library.0.path().to_path_buf()));
        assert_eq!(
            steam.cover_of(&away.path(r"steamapps\common\Star Garden\bin\game.exe")),
            Some(library.path(r"appcache\librarycache\100_library_600x900.jpg"))
        );
    }

    #[test]
    fn same_named_pictures_match_without_case_or_reserved_characters() {
        let dir = TempDir::new();
        for name in ["Star Garden.JPG", "notes.txt", "紙船 第二集.webp"] {
            std::fs::write(dir.path().join(name), "x").expect("write");
        }
        let files = images_in(dir.path());
        assert_eq!(files.len(), 2);
        assert!(files.contains_key(&file_stem("star garden")));
        assert!(files.contains_key(&file_stem("紙船: 第二集")));
        assert!(images_in(&dir.path().join("missing")).is_empty());
    }

    #[test]
    fn picked_pictures_follow_the_item_and_forget_removed_ones() {
        let mut values = BTreeMap::from([
            ("item_1".to_string(), r"花園 | C:\Games\a.exe".to_string()),
            ("item_2".to_string(), r"C:\Games\b.exe".to_string()),
        ]);
        let one = with_picked(&values, &values["item_1"], Path::new(r"D:\Art\a b.png"));
        values.insert(PICKED_KEY.to_string(), one);
        let two = with_picked(&values, &values["item_2"], Path::new(r"D:\Art\b.png"));
        values.insert(PICKED_KEY.to_string(), two);
        assert_eq!(parse_picked(&values[PICKED_KEY]).len(), 2);
        // 改名與換位置後仍是同一張
        assert_eq!(
            item_id(r"新名字 | c:\games\A.EXE"),
            item_id(r"C:\Games\a.exe")
        );
        values.remove("item_2");
        let again = with_picked(&values, &values["item_1"], Path::new(r"D:\Art\c.png"));
        let left = parse_picked(&again);
        assert_eq!(left.len(), 1);
        assert!(left.values().any(|p| p == Path::new(r"D:\Art\c.png")));
    }

    #[test]
    fn other_styles_never_look_for_pictures() {
        let mut values = BTreeMap::from([(FOLDER_KEY.to_string(), r"D:\Art".to_string())]);
        assert_eq!(PosterSource::of(&values), None);
        values.insert("display_style".to_string(), "icons".to_string());
        assert_eq!(PosterSource::of(&values), None);
        values.insert("display_style".to_string(), "posters".to_string());
        let source = PosterSource::of(&values).expect("posters");
        assert_eq!(source.folder.as_deref(), Some(Path::new(r"D:\Art")));
    }
}
