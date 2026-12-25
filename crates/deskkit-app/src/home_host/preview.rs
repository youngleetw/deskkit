//! 家庭頁的離屏預覽圖（`--render-preview`）：固定的示意裝置，不讀使用者的清單，也不連線。

use deskkit_common::ThemeMode;
use deskkit_render::{
    MANAGER_FIRST_WIDGET_TAB, ManagerCenterInput, ManagerHomeDevice, ManagerHomeFound,
    ManagerHomeScan, ManagerHomeScene, ManagerHomeState, ManagerHomeTask, ManagerHomeView,
    ManagerPreviewHome, ManagerPreviewOverlay,
};

use super::PACKAGE;
use crate::PreviewShot;

const LAMP: &str = "00000000000000a1";

fn sample() -> ManagerHomeView {
    use ManagerHomeState as S;
    let device =
        |(id, name, room, kind, state): (&str, &str, &str, &'static str, S)| ManagerHomeDevice {
            id: id.to_string(),
            name: name.to_string(),
            room: room.to_string(),
            kind,
            state,
            addr: "192.168.1.20".to_string(),
            model: "cuco.plug.v3".to_string(),
            can_fetch: id == LAMP,
        };
    let scene = |(id, name, icon): (&str, &str, &'static str)| ManagerHomeScene {
        id: id.to_string(),
        name: name.to_string(),
        icon,
    };
    ManagerHomeView {
        loaded: true,
        devices: [
            (LAMP, "檯燈", "書房", "light", S::On),
            ("00000000000000a2", "空氣清淨機", "客廳", "purifier", S::On),
            ("00000000000000a3", "電視插座", "客廳", "plug", S::Off),
            ("00000000000000a4", "溫濕度計", "臥室", "sensor", S::Online),
            ("00000000000000a5", "風扇", "臥室", "fan", S::Offline),
            ("00000000000000a6", "走廊燈", "", "light", S::TokenInvalid),
        ]
        .map(device)
        .into(),
        scenes: [
            ("00000000000000b1", "睡前", "moon"),
            ("00000000000000b2", "出門", "leave"),
        ]
        .map(scene)
        .into(),
        ..ManagerHomeView::default()
    }
}

/// 有裝置、還沒有裝置、掃描結果、加入步驟與失敗、選單，以及取得完整功能前的說明；各有深色與淺色。
pub fn shots(base: &ManagerCenterInput) -> Vec<PreviewShot> {
    let mut widgets = base.widgets.iter();
    let Some(idx) = widgets.position(|w| w.manifest.widget.id == PACKAGE) else {
        return Vec::new();
    };
    let found = |addr: &str, known: Option<&str>| ManagerHomeFound {
        addr: addr.to_string(),
        known: known.map(str::to_string),
    };
    let empty = ManagerHomeView {
        loaded: true,
        ..ManagerHomeView::default()
    };
    let scanned = ManagerHomeView {
        scan: ManagerHomeScan::Done(vec![
            found("192.168.1.20", Some("檯燈")),
            found("192.168.1.31", None),
            found("192.168.1.42", None),
        ]),
        ..sample()
    };
    let failed = ManagerHomeView {
        task: ManagerHomeTask::Failed("裝置沒有回應，請確認它和這台電腦在同一個網路".to_string()),
        ..empty.clone()
    };
    let with = |view: ManagerHomeView| ManagerPreviewHome {
        view,
        ..ManagerPreviewHome::default()
    };
    let states = [
        ("devices", with(sample())),
        ("none", with(empty.clone())),
        ("scan", with(scanned)),
        ("failed", with(failed)),
        (
            "add",
            ManagerPreviewHome {
                add: Some("192.168.1.31".to_string()),
                ..with(empty)
            },
        ),
        (
            "menu",
            ManagerPreviewHome {
                menu: Some(LAMP.to_string()),
                ..with(sample())
            },
        ),
        (
            "fetch",
            ManagerPreviewHome {
                fetch: Some(LAMP.to_string()),
                ..with(sample())
            },
        ),
    ];
    let mut shots = Vec::new();
    for (name, home) in states {
        for (theme, theme_name) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
            let mut input = base.clone();
            input.theme = theme;
            let values = &mut input.widgets[idx].config_values;
            // 其中一台不顯示在這張卡片上
            values.insert(
                super::HIDDEN_KEY.to_string(),
                "00000000000000a4".to_string(),
            );
            let overlay = ManagerPreviewOverlay {
                home: Some(home.clone()),
                ..ManagerPreviewOverlay::default()
            };
            shots.push((
                input,
                overlay,
                MANAGER_FIRST_WIDGET_TAB + idx,
                format!("manager_home_{name}_{theme_name}"),
            ));
        }
    }
    shots
}
