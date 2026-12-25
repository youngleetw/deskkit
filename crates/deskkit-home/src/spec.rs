//! `MIoT` 規格：描述裝置有哪些屬性與動作的公開文件。
//!
//! 沒有下載過規格時使用 [`crate::builtin`]。下載會把**裝置型號**送到 [`SPEC_HOST`]，只有使用者在
//! 管理中心同意之後宿主才會呼叫 [`download`]；下載的內容存在這台電腦，之後不再連線。

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::miot::Prop;

/// 公開規格庫的主機。
pub const SPEC_HOST: &str = "miot-spec.org";
/// 一份規格的大小上限。
const MAX_SPEC_BYTES: usize = 512 * 1024;
/// 型號索引的大小上限。
const MAX_INDEX_BYTES: usize = 32 * 1024 * 1024;
/// 服務、屬性、動作與選項各自的數量上限。
const MAX_ITEMS: usize = 96;

/// 一種裝置的規格。
#[derive(Debug, Clone, Deserialize)]
pub struct Spec {
    /// 裝置類別的識別名稱
    #[serde(rename = "type")]
    pub urn: String,
    /// 服務
    #[serde(default)]
    pub services: Vec<Service>,
}

/// 裝置的一組功能。
#[derive(Debug, Clone, Deserialize)]
pub struct Service {
    /// 編號
    pub iid: u32,
    /// 識別名稱
    #[serde(rename = "type")]
    pub urn: String,
    /// 屬性
    #[serde(default)]
    pub properties: Vec<Property>,
    /// 動作
    #[serde(default)]
    pub actions: Vec<Action>,
}

/// 一個屬性。
#[derive(Debug, Clone, Deserialize)]
pub struct Property {
    /// 編號
    pub iid: u32,
    /// 識別名稱
    #[serde(rename = "type")]
    pub urn: String,
    /// 值的型別（`bool`、`uint8`、`float`、`string`…）
    #[serde(default)]
    pub format: String,
    /// 可以讀（`read`）、寫（`write`）
    #[serde(default)]
    pub access: Vec<String>,
    /// 單位
    #[serde(default)]
    pub unit: Option<String>,
    /// 最小、最大與間隔
    #[serde(default, rename = "value-range")]
    pub range: Option<Vec<f64>>,
    /// 可選的值
    #[serde(default, rename = "value-list")]
    pub list: Option<Vec<ListItem>>,
}

/// 一個可選的值。
#[derive(Debug, Clone, Deserialize)]
pub struct ListItem {
    /// 值
    pub value: i64,
    /// 說明（英文）
    #[serde(default)]
    pub description: String,
}

/// 一個動作。
#[derive(Debug, Clone, Deserialize)]
pub struct Action {
    /// 編號
    pub iid: u32,
    /// 識別名稱
    #[serde(rename = "type")]
    pub urn: String,
    /// 參數（屬性編號）
    #[serde(default, rename = "in")]
    pub input: Vec<Value>,
}

/// 從 `urn:miot-spec-v2:property:brightness:0000000D:…` 取出 `brightness`。
#[must_use]
pub fn short_name(urn: &str) -> &str {
    urn.split(':').nth(3).unwrap_or("")
}

/// 數值相同（規格的整數與裝置回報的浮點數之間）。
#[must_use]
pub fn same_number(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

impl Property {
    /// 短名稱。
    #[must_use]
    pub fn name(&self) -> &str {
        short_name(&self.urn)
    }

    /// 可以讀取。
    #[must_use]
    pub fn readable(&self) -> bool {
        self.access.iter().any(|a| a == "read")
    }

    /// 可以寫入。
    #[must_use]
    pub fn writable(&self) -> bool {
        self.access.iter().any(|a| a == "write")
    }

    /// `(最小, 最大, 間隔)`；不合理時視為沒有範圍。
    #[must_use]
    pub fn bounds(&self) -> Option<(f64, f64, f64)> {
        match self.range.as_deref() {
            Some([min, max, step]) if min < max && *step > 0.0 && (max - min).is_finite() => {
                Some((*min, *max, *step))
            }
            _ => None,
        }
    }

    /// 依規格的型別寫成 JSON（整數屬性不可送出 `50.0`）。
    #[must_use]
    pub fn number(&self, v: f64) -> Value {
        if self.format == "float" {
            v.into()
        } else {
            #[allow(clippy::cast_possible_truncation)] // 超出範圍時停在邊界，之後由 `check` 擋下
            let whole = v.round() as i64;
            whole.into()
        }
    }

    /// 把卡片送來的文字轉成可以送出的值，並檢查規格的限制。
    ///
    /// # Errors
    /// 型別不符、超出範圍或不在可選的值之中。
    pub fn parse(&self, text: &str) -> Result<Value, &'static str> {
        const BAD: &str = "數值不正確";
        let text = text.trim();
        let value = match self.format.as_str() {
            "bool" => match text {
                "true" | "1" => Value::Bool(true),
                "false" | "0" => Value::Bool(false),
                _ => return Err(BAD),
            },
            // 卡片沒有輸入文字的控制項
            "string" => return Err(BAD),
            _ => {
                let n: f64 = text.parse().map_err(|_| BAD)?;
                if !n.is_finite() {
                    return Err(BAD);
                }
                self.number(n)
            }
        };
        self.check(&value)?;
        Ok(value)
    }

    /// 檢查值是否符合規格。
    ///
    /// # Errors
    /// 型別不符、超出範圍或不在可選的值之中。
    pub fn check(&self, v: &Value) -> Result<(), &'static str> {
        const RANGE: &str = "超出可以設定的範圍";
        if (self.format == "bool") != v.is_boolean() {
            return Err("數值不正確");
        }
        let Some(n) = v.as_f64() else {
            return Ok(());
        };
        if self
            .bounds()
            .is_some_and(|(min, max, _)| !(min..=max).contains(&n))
        {
            return Err(RANGE);
        }
        // 沒有標明範圍的整數，至少不能超出型別
        let bits = |prefix: &str| self.format.strip_prefix(prefix)?.parse::<i32>().ok();
        let (min, max) = match (bits("uint"), bits("int")) {
            (Some(b), _) => (0.0, 2f64.powi(b) - 1.0),
            (_, Some(b)) => (-2f64.powi(b - 1), 2f64.powi(b - 1) - 1.0),
            _ => (f64::MIN, f64::MAX),
        };
        if !(min..=max).contains(&n) {
            return Err(RANGE);
        }
        #[allow(clippy::cast_precision_loss)] // 選項是很小的整數
        let listed = |list: &Vec<ListItem>| list.iter().any(|i| same_number(i.value as f64, n));
        if self.list.as_ref().is_some_and(|list| !listed(list)) {
            return Err("不是可以選的項目");
        }
        Ok(())
    }
}

impl Spec {
    /// 解析規格；太大或項目太多時拒絕。
    ///
    /// # Errors
    /// 格式錯誤或超過上限。
    pub fn parse(json: &[u8]) -> Result<Self, &'static str> {
        const BAD: &str = "規格的內容不正確";
        if json.len() > MAX_SPEC_BYTES {
            return Err(BAD);
        }
        let spec: Self = serde_json::from_slice(json).map_err(|_| BAD)?;
        let fits = spec.services.len() <= MAX_ITEMS
            && spec.services.iter().all(|s| {
                s.properties.len() <= MAX_ITEMS
                    && s.actions.len() <= MAX_ITEMS
                    && s.properties
                        .iter()
                        .all(|p| p.list.as_ref().is_none_or(|l| l.len() <= MAX_ITEMS))
            });
        fits.then_some(spec).ok_or(BAD)
    }

    /// 裝置類別，例如 `light`、`outlet`。
    #[must_use]
    pub fn kind(&self) -> &str {
        short_name(&self.urn)
    }

    /// 可以操作的服務（略過裝置資訊）。
    pub fn user_services(&self) -> impl Iterator<Item = &Service> {
        self.services
            .iter()
            .filter(|s| short_name(&s.urn) != "device-information")
    }

    /// 指定位址的屬性。
    #[must_use]
    pub fn property(&self, p: Prop) -> Option<&Property> {
        let service = self.services.iter().find(|s| s.iid == p.siid)?;
        service.properties.iter().find(|x| x.iid == p.piid)
    }

    /// 屬性所屬服務的短名稱。
    #[must_use]
    pub fn service_name(&self, siid: u32) -> &str {
        self.services
            .iter()
            .find(|s| s.iid == siid)
            .map_or("", |s| short_name(&s.urn))
    }

    /// 主電源：優先取與裝置同類的服務，避免抓到指示燈或童鎖的開關。
    #[must_use]
    pub fn power(&self) -> Option<Prop> {
        const SIDE: [&str; 4] = [
            "indicator-light",
            "physical-controls-locked",
            "alarm",
            "ambient-light",
        ];
        let on = |s: &Service| {
            s.properties
                .iter()
                .find(|p| p.name() == "on" && p.writable() && p.readable() && p.format == "bool")
                .map(|p| Prop::new(s.iid, p.iid))
        };
        self.user_services()
            .find(|s| short_name(&s.urn) == self.kind())
            .and_then(on)
            .or_else(|| {
                self.user_services()
                    .filter(|s| !SIDE.contains(&short_name(&s.urn)))
                    .find_map(on)
            })
    }
}

/// 型號來自網路上的裝置，先檢查才能拿來組檔名與網址。
#[must_use]
pub fn valid_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 64
        && !model.starts_with('.')
        && !model.contains("..")
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn cache_file(dir: &Path, model: &str) -> Option<PathBuf> {
    valid_model(model).then(|| dir.join(format!("{model}.json")))
}

/// 這台電腦上已經下載的規格。
#[must_use]
pub fn cached(dir: &Path, model: &str) -> Option<Spec> {
    let file = cache_file(dir, model)?;
    let size = fs::metadata(&file).ok()?.len();
    if size > MAX_SPEC_BYTES as u64 {
        return None;
    }
    Spec::parse(&fs::read(file).ok()?).ok()
}

/// 連線函式：取得 [`SPEC_HOST`] 上某個路徑的內容（路徑, 大小上限）。
pub type Fetch<'a> = &'a (dyn Fn(&str, usize) -> Result<Vec<u8>, String> + 'a);

/// 下載一種型號的規格並存在 `dir`。**只能在使用者同意送出型號之後呼叫。**
///
/// # Errors
/// 型號不正確、連線失敗、規格庫沒有這個型號，或無法寫入。
pub fn download(dir: &Path, model: &str, fetch: Fetch<'_>) -> Result<Spec, String> {
    let file = cache_file(dir, model).ok_or("裝置沒有回報型號，無法查詢")?;
    let index = fetch("/miot-spec-v2/instances?status=all", MAX_INDEX_BYTES)?;
    let urn = latest_urn(&index, model)?;
    drop(index);
    let body = fetch(
        &format!("/miot-spec-v2/instance?type={urn}"),
        MAX_SPEC_BYTES,
    )?;
    let spec = Spec::parse(&body)?;
    // 下載途中小工具已解除安裝、資料夾刪掉了：不重建（檔名就是使用者有哪些裝置）
    if dir.parent().is_some_and(|home| !home.exists()) {
        return Err("裝置已經移除".to_string());
    }
    deskkit_common::atomic_file::write_atomic(&file, &body, false)
        .map_err(|_| "無法儲存裝置規格".to_string())?;
    Ok(spec)
}

fn latest_urn(index: &[u8], model: &str) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Index<'a> {
        #[serde(borrow)]
        instances: Vec<Item<'a>>,
    }
    #[derive(Deserialize)]
    struct Item<'a> {
        #[serde(borrow)]
        model: std::borrow::Cow<'a, str>,
        #[serde(default)]
        version: u32,
        #[serde(borrow, rename = "type")]
        urn: std::borrow::Cow<'a, str>,
        #[serde(borrow, default)]
        status: std::borrow::Cow<'a, str>,
    }
    let index: Index<'_> =
        serde_json::from_slice(index).map_err(|_| "規格庫的內容不正確".to_string())?;
    index
        .instances
        .into_iter()
        .filter(|i| i.model == model)
        // 正式版優先於草稿，再比版本
        .max_by_key(|i| (i.status.is_empty() || i.status == "released", i.version))
        .map(|i| i.urn.into_owned())
        .filter(|urn| {
            urn.len() <= 160
                && urn
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'.' | b'-' | b'_'))
        })
        .ok_or_else(|| "公開規格庫沒有這款裝置".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn property(format: &str) -> Property {
        Property {
            iid: 1,
            urn: String::new(),
            format: format.into(),
            access: vec![],
            unit: None,
            range: None,
            list: None,
        }
    }

    #[test]
    fn values_must_fit_the_type_the_range_and_the_list() {
        for (format, text, ok) in [
            ("uint8", "255", true),
            ("uint8", "256", false),
            ("uint8", "-1", false),
            ("int8", "-128", true),
            ("int8", "128", false),
            ("uint32", "4294967295", true),
            ("float", "-1.5", true),
            ("uint8", "NaN", false),
            ("uint8", "1e400", false),
            ("bool", "true", true),
            ("bool", "2", false),
            ("string", "x", false),
        ] {
            assert_eq!(property(format).parse(text).is_ok(), ok, "{format} {text}");
        }
        let mut p = property("uint8");
        p.range = Some(vec![1.0, 100.0, 1.0]);
        assert_eq!(p.parse("7"), Ok(7.into()));
        assert!(p.parse("0").is_err() && p.parse("101").is_err());
        let mut p = property("uint8");
        p.list = Some(vec![ListItem {
            value: 2,
            description: String::new(),
        }]);
        assert!(p.parse("2").is_ok() && p.parse("3").is_err());
    }

    #[test]
    fn hostile_model_names_never_reach_a_path_or_a_url() {
        for m in [
            "", "../x", "a/b", "a\\b", "a?b", "..", "a b", "a..b", "型號",
        ] {
            assert!(!valid_model(m), "{m}");
            assert!(cache_file(Path::new("x"), m).is_none());
        }
        assert!(valid_model("yeelink.light.lamp4"));
    }

    #[test]
    fn picks_the_latest_released_and_refuses_odd_addresses() {
        let index = br#"{"instances":[
            {"model":"a.b.c","version":1,"type":"u1","status":"released"},
            {"model":"a.b.c","version":3,"type":"u3","status":"debug"},
            {"model":"a.b.c","version":2,"type":"u2","status":"released"},
            {"model":"a.b.d","version":2,"type":"u2&x=/../","status":"released"}]}"#;
        assert_eq!(latest_urn(index, "a.b.c").unwrap(), "u2");
        assert!(latest_urn(index, "a.b.d").is_err());
        assert!(latest_urn(index, "x").is_err());
        assert!(latest_urn(b"nope", "x").is_err());
    }

    /// 下載途中解除安裝：晚到的規格不會把刪掉的資料夾建回來。
    #[test]
    fn a_late_download_never_brings_the_folder_back() {
        let home = std::env::temp_dir().join(format!("deskkit-spec-{}", std::process::id()));
        fs::create_dir_all(&home).unwrap();
        let answer = |path: &str| {
            if path.contains("instances") {
                br#"{"instances":[{"model":"a.b.c","type":"u1"}]}"#.to_vec()
            } else {
                br#"{"type":"u1","services":[{"iid":1,"type":"s"}]}"#.to_vec()
            }
        };
        let removed = |path: &str, _: usize| {
            let _ = fs::remove_dir_all(&home);
            Ok(answer(path))
        };
        assert!(download(&home.join("specs"), "a.b.c", &removed).is_err());
        assert!(!home.exists());
        fs::create_dir_all(&home).unwrap();
        let normal = |path: &str, _: usize| Ok(answer(path));
        assert!(download(&home.join("specs"), "a.b.c", &normal).is_ok());
        assert!(cached(&home.join("specs"), "a.b.c").is_some());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn oversized_specs_are_refused() {
        assert!(Spec::parse(&vec![b' '; MAX_SPEC_BYTES + 1]).is_err());
        let many = format!(
            r#"{{"type":"u","services":[{}]}}"#,
            vec![r#"{"iid":1,"type":"s"}"#; MAX_ITEMS + 1].join(",")
        );
        assert!(Spec::parse(many.as_bytes()).is_err());
    }
}
