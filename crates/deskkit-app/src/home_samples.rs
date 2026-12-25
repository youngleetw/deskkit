//! 家庭小工具的示意狀態：管理中心的預覽、離屏圖片與版面稽核共用。
//!
//! 內容是編出來的一間房子，只送進預覽沙盒；桌面卡片只收得到宿主讀到的真實裝置。

#![forbid(unsafe_code)]

use serde_json::{Value, json};

/// 宿主附加狀態的鍵。
pub const STATE_KEY: &str = "home_state";

/// 一行狀態。
fn wire(status: &str, devices: &[Value], scenes: &[Value]) -> String {
    let state =
        json!({"v": 1, "status": status, "updated": 1, "devices": devices, "scenes": scenes});
    format!("{STATE_KEY} = {state}")
}

/// 一台在線的裝置。
fn device(
    id: &str,
    name: &str,
    room: &str,
    kind: &str,
    on: Option<bool>,
    controls: &Value,
) -> Value {
    json!({
        "id": id, "name": name, "room": room, "kind": kind, "link": "online", "on": on,
        "busy": false, "error": null, "seen": null, "controls": controls,
    })
}

/// 改掉幾個欄位。
fn with(mut device: Value, changes: &[(&str, Value)]) -> Value {
    for (key, value) in changes {
        device[*key] = value.clone();
    }
    device
}

fn range(
    key: &str,
    label: &str,
    value: f64,
    (min, max, step): (f64, f64, f64),
    unit: &str,
) -> Value {
    json!({"key": key, "label": label, "type": "range", "value": value, "min": min, "max": max, "step": step, "unit": unit})
}

fn choice(key: &str, label: &str, value: &str, options: &[&str]) -> Value {
    let options: Vec<Value> = options
        .iter()
        .map(|o| json!({"v": o, "label": o}))
        .collect();
    json!({"key": key, "label": label, "type": "choice", "value": value, "options": options})
}

fn reading(key: &str, label: &str, value: f64, unit: &str) -> Value {
    json!({"key": key, "label": label, "type": "value", "value": value, "unit": unit})
}

fn action(key: &str, label: &str) -> Value {
    json!({"key": key, "label": label, "type": "action"})
}

const PERCENT: (f64, f64, f64) = (1.0, 100.0, 1.0);

/// 客廳落地燈：單一裝置風格預設顯示的那一台。
fn lamp(on: bool) -> Value {
    let controls = json!([
        range("brightness", "亮度", 60.0, PERCENT, "%"),
        range("color_temp", "色溫", 4000.0, (2700.0, 6500.0, 100.0), "K"),
        choice("mode", "情境", "閱讀", &["一般", "閱讀", "電影", "夜燈"]),
    ]);
    device("d1", "落地燈", "客廳", "light", Some(on), &controls)
}

fn purifier() -> Value {
    let controls = json!([
        choice("mode", "模式", "自動", &["自動", "睡眠", "最愛"]),
        range("fan_level", "風量", 3.0, (1.0, 14.0, 1.0), "段"),
        json!({"key": "ion", "label": "負離子", "type": "toggle", "value": true}),
        reading("pm25", "PM2.5", 8.0, "µg/m³"),
        reading("humidity", "濕度", 58.0, "%"),
        reading("filter", "濾網剩餘", 76.0, "%"),
    ]);
    device("d3", "清淨機", "客廳", "purifier", Some(true), &controls)
}

/// 八台裝置、三個房間。
fn house() -> Vec<Value> {
    vec![
        lamp(true),
        device(
            "d2",
            "電視插座",
            "客廳",
            "plug",
            Some(true),
            &json!([reading("power_w", "功率", 86.0, "W")]),
        ),
        purifier(),
        device(
            "d4",
            "床頭燈",
            "臥室",
            "light",
            Some(false),
            &json!([range("brightness", "亮度", 20.0, PERCENT, "%")]),
        ),
        device(
            "d5",
            "循環扇",
            "臥室",
            "fan",
            Some(true),
            &json!([range("fan_level", "風量", 2.0, (1.0, 4.0, 1.0), "段")]),
        ),
        device(
            "d6",
            "溫濕度計",
            "臥室",
            "sensor",
            None,
            &json!([
                reading("temperature", "溫度", 26.4, "°C"),
                reading("humidity", "濕度", 58.0, "%")
            ]),
        ),
        device(
            "d7",
            "電暖器",
            "書房",
            "heater",
            Some(false),
            &json!([range(
                "target_temp",
                "目標溫度",
                22.0,
                (16.0, 28.0, 1.0),
                "°C"
            )]),
        ),
        device(
            "d8",
            "掃地機",
            "書房",
            "vacuum",
            None,
            &json!([
                choice("mode", "吸力", "標準", &["安靜", "標準", "強力"]),
                action("start", "開始打掃"),
                action("dock", "回去充電"),
                reading("battery", "電量", 92.0, "%"),
            ]),
        ),
    ]
}

fn scenes(count: usize) -> Vec<Value> {
    [
        ("睡前", "moon"),
        ("起床", "sun"),
        ("回家", "home"),
        ("出門", "leave"),
        ("看電影", "film"),
        ("閱讀", "book"),
        ("下午茶", "cup"),
        ("省電", "leaf"),
        ("聚會", "star"),
        ("打掃時間", "x"),
        ("打開臥室所有的燈", "sun"),
        ("度假模式", "leaf"),
    ]
    .iter()
    .take(count)
    .enumerate()
    .map(|(at, (name, icon))| json!({"id": format!("s{at}"), "name": name, "icon": icon}))
    .collect()
}

/// 一般的示意內容。
pub fn demo() -> String {
    wire("ok", &house(), &scenes(6))
}

/// 上限：24 台裝置、12 個場景、最長的名稱與數值。
fn crowded() -> String {
    let kinds = [
        "light",
        "plug",
        "switch",
        "fan",
        "heater",
        "purifier",
        "humidifier",
        "vacuum",
        "sensor",
        "other",
    ];
    let devices: Vec<Value> = (0..24)
        .map(|at| {
            let controls = json!([
                range("brightness", "亮度與色溫", 100.0, PERCENT, "%"),
                range("t", "目標溫度", 26.5, (16.0, 30.0, 0.5), "°C"),
                choice(
                    "m",
                    "模式",
                    "自動模式",
                    &[
                        "自動模式",
                        "睡眠模式",
                        "強力模式",
                        "靜音模式",
                        "自訂風量",
                        "除濕"
                    ]
                ),
                action("a", "開始全屋打掃"),
                action("b", "回去充電"),
                reading("pm", "懸浮微粒", 128.5, "µg/m³"),
                reading("w", "功率", 1820.0, "W"),
                reading("h", "濕度", 100.0, "%"),
            ]);
            device(
                &format!("long-device-id-{at:02}"),
                &format!("二樓主臥室靠窗的讀書燈 {at}"),
                [
                    "二樓主臥室與更衣間",
                    "客廳",
                    "廚房",
                    "Living room downstairs",
                    "",
                ][at / 5],
                kinds[at % kinds.len()],
                Some(at % 3 != 0),
                &controls,
            )
        })
        .collect();
    wire("ok", &devices, &scenes(12))
}

/// 稽核用的狀態：名稱與這個狀態的那一行。
pub fn states() -> Vec<(&'static str, String)> {
    let edited = |changes: &[(usize, &[(&str, Value)])]| {
        let mut all = house();
        for (at, fields) in changes {
            all[*at] = with(all[*at].clone(), fields);
        }
        all
    };
    let seen = json!(1_796_866_500_000_u64);
    let offline: &[(&str, Value)] = &[("link", json!("offline")), ("seen", seen)];
    let invalid: &[(&str, Value)] = &[("link", json!("token_invalid"))];
    let busy: &[(&str, Value)] = &[("busy", json!(true))];
    let failed: &[(&str, Value)] = &[("error", json!("沒有回應"))];
    let checking: &[(&str, Value)] = &[("link", json!("checking"))];
    let all: Vec<Value> = house();
    let off: Vec<Value> = all
        .iter()
        .map(|d| {
            if d["on"].is_null() {
                d.clone()
            } else {
                with(d.clone(), &[("on", json!(false))])
            }
        })
        .collect();
    // 打開電暖器要再點一次；場景裡有電暖器時也一樣
    let ask: &[(&str, Value)] = &[("ask", json!(true))];
    let heater_first = [with(all[6].clone(), ask), all[0].clone(), all[3].clone()];
    let mut asking_scenes = scenes(4);
    asking_scenes[0]["ask"] = json!(true);
    let vacuum_first = [all[7].clone(), all[0].clone()];
    vec![
        ("no-devices", wire("no_devices", &[], &[])),
        ("scanning", wire("scanning", &[], &[])),
        ("scanning-more", wire("scanning", &house(), &scenes(3))),
        ("network-off", wire("network_off", &house(), &scenes(6))),
        (
            "offline",
            wire("ok", &edited(&[(0, offline), (4, offline)]), &scenes(6)),
        ),
        (
            "token-invalid",
            wire("ok", &edited(&[(0, invalid)]), &scenes(6)),
        ),
        (
            "busy",
            wire("ok", &edited(&[(0, busy), (3, busy)]), &scenes(6)),
        ),
        (
            "failed",
            wire("ok", &edited(&[(0, failed), (3, failed)]), &scenes(6)),
        ),
        (
            "checking",
            wire("ok", &edited(&[(0, checking), (1, checking)]), &scenes(6)),
        ),
        ("all-off", wire("ok", &off, &scenes(9))),
        ("one-device", wire("ok", &all[..1], &scenes(1))),
        ("sensor-only", wire("ok", &all[5..6], &[])),
        ("purifier", wire("ok", &all[2..5], &scenes(4))),
        ("vacuum", wire("ok", &vacuum_first, &scenes(2))),
        ("hidden-devices", wire("ok", &[], &scenes(12))),
        ("asking", wire("ok", &heater_first, &asking_scenes)),
        ("crowded", crowded()),
    ]
}

/// 使用者按下之後、宿主確認之前：各風格的動作。
pub const PENDING: [(&str, &str); 3] = [
    ("switching", "power:d1"),
    ("choosing", "choice_2_2"),
    ("running-scene", "scene:s0"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_is_one_line_within_the_limit() {
        for (name, wire) in states() {
            assert!(!wire.contains('\n'), "{name}");
            assert!(wire.len() < 32 * 1_024, "{name}: {}", wire.len());
        }
        assert!(crowded().len() > 20 * 1_024);
    }
}
