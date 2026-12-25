//! 管理中心預覽圖（`--render-preview`）用的社群區塊：每一種狀態各一份。
//!
//! 小工具與作者都是虛構的，只在離屏輸出的圖片裡出現；畫面用與實際清單相同的程式組成。

use super::{
    Arc, COMMUNITY_ID_PREFIX, CommunityState, ListStatus, ManagerAvailableWidget, ManagerCommunity,
    StoreWidget, WidgetManifest, WidgetSize, compose, delisted_entry, listed_entry,
};
use deskkit_common::ui_copy;
use deskkit_common::widget_look::styles;
use deskkit_render::{ManagerCenterInput, ManagerConsentView, ManagerPreviewThumbnail};

/// 一個虛構的小工具：ID 尾段、名稱、說明、類別、作者、樣式，以及畫面借用的官方小工具與模式。
struct Sample {
    id: &'static str,
    text: [&'static str; 4],
    styles: &'static [&'static str],
    picture: (&'static str, Option<&'static str>),
}

const SAMPLES: [Sample; 5] = [
    Sample {
        id: "water",
        text: [
            "喝水紀錄",
            "點一下記一杯，看今天喝了多少",
            "life",
            "example-mochi",
        ],
        styles: &["圓環", "杯數", "本週"],
        picture: ("com.deskkit.system-monitor", Some("memory")),
    },
    Sample {
        id: "breathe",
        text: [
            "呼吸練習",
            "跟著圓環慢慢吸氣、吐氣",
            "life",
            "demo-author-c",
        ],
        styles: &["圓環", "文字"],
        picture: ("com.deskkit.timer", None),
    },
    Sample {
        id: "pixel-clock",
        text: ["像素時鐘", "點陣風格的時間與日期", "time", "sample-dev-02"],
        styles: &["點陣", "精簡"],
        picture: ("com.deskkit.time", Some("clock")),
    },
    Sample {
        id: "anniversary",
        text: ["紀念日", "重要日子還有幾天", "time", "placeholder-kai"],
        styles: &["大字", "清單"],
        picture: ("com.deskkit.time", Some("countdown")),
    },
    Sample {
        id: "cpu-meter",
        text: [
            "處理器溫度計",
            "把處理器使用率畫成一支溫度計",
            "system",
            "sample-dev-02",
        ],
        styles: &["溫度計", "圓環"],
        picture: ("com.deskkit.system-monitor", Some("cpu")),
    },
];

impl Sample {
    fn full_id(&self) -> String {
        format!("io.github.{}.{}", self.text[3], self.id)
    }

    fn widget(&self) -> Option<StoreWidget> {
        let hash = "0".repeat(64);
        let repo = "https://github.com/example-org/deskkit-widgets";
        let full = self.full_id();
        let styles: Vec<serde_json::Value> = (0..)
            .zip(self.styles)
            .map(|(n, label): (usize, _)| {
                let sizes = ["small_2x2", "medium_4x2", "large_4x4"];
                serde_json::json!({ "value": format!("style{n}"), "label": label, "sizes": sizes })
            })
            .collect();
        let telemetry: &[&str] = if self.id == "cpu-meter" {
            &["cpu.utility"]
        } else {
            &[]
        };
        let file = |name: &str| {
            let url = format!("{repo}/releases/download/{full}-1.2.0/{name}");
            serde_json::json!({ "url": url, "size": 186_000, "sha256": hash })
        };
        serde_json::from_value(serde_json::json!({
            "id": full, "name": self.text[0], "description": self.text[1],
            "category": self.text[2], "owner": self.text[3], "license": "MIT",
            "source": format!("{repo}/tree/main/widgets/{full}"),
            "review": format!("{repo}/pull/128"),
            "latest": {
                "version": "1.2.0", "published": "2026-12-18",
                "min_host_version": "0.11.0", "wit_version": "0.6.0",
                "package": file("widget.dkwidget"), "manifest_sha256": hash, "wasm_sha256": hash,
                "permissions": {
                    "telemetry": telemetry, "filesystem": "isolated_data",
                    "clipboard_write": self.id == "anniversary",
                    "open_uri_domains": [], "host_actions": []
                },
                "styles": styles, "previews": file("previews.zip")
            }
        }))
        .ok()
    }

    /// 已安裝的舊版本：權限比清單上的少一項。
    fn installed(&self) -> Option<WidgetManifest> {
        let mut manifest = super::listing_manifest(&self.widget()?)?;
        manifest.widget.version = deskkit_common::semver::Version::new(1, 1, 0);
        manifest.permissions = self.widget()?.latest.permissions.to_manifest();
        manifest.permissions.clipboard_write = false;
        Some(manifest)
    }
}

/// 五個小工具各自的狀態。
fn list(states: [CommunityState; 5]) -> Vec<ManagerAvailableWidget> {
    SAMPLES
        .iter()
        .zip(states)
        .filter_map(|(sample, state)| {
            let fresh = matches!(
                state,
                CommunityState::Install
                    | CommunityState::Downloading(_)
                    | CommunityState::Processing
                    | CommunityState::NeedsNewerApp { installed: false }
                    | CommunityState::Failed {
                        installed: false,
                        ..
                    }
            );
            let installed = if fresh { None } else { sample.installed() };
            let runs = !matches!(state, CommunityState::NeedsNewerApp { .. });
            let widget = sample.widget()?;
            listed_entry(&widget, installed.as_ref(), state, runs, String::new())
        })
        .collect()
}

/// 每一種狀態：`(名稱, 內容)`。
pub fn views() -> Vec<(&'static str, ManagerCommunity)> {
    let fresh = || list([const { CommunityState::Install }; 5]);
    let mut disabled = list([
        CommunityState::Installed,
        CommunityState::NeedsNewerApp { installed: false },
        CommunityState::NeedsNewerApp { installed: true },
        CommunityState::Failed {
            reason: ui_copy::STORE_FAIL_OFFLINE.to_string(),
            installed: true,
        },
        CommunityState::Disabled {
            reason: super::revoked_text("發現會誤導使用者的連結"),
        },
    ]);
    // 已經不在清單上的停用版本
    if let Some(mut manifest) = SAMPLES[2].installed() {
        manifest.widget.id = "io.github.example.gone".to_string();
        manifest.widget.name = "範例小工具".to_string();
        disabled.push(delisted_entry(
            &manifest,
            String::new(),
            super::revoked_text("作者要求下架"),
        ));
    }
    let busy = list([
        CommunityState::Downloading(42),
        CommunityState::Processing,
        CommunityState::Update {
            from: "1.1.0".to_string(),
            to: "1.2.0".to_string(),
        },
        CommunityState::UpdateAsks { added: 1 },
        CommunityState::Failed {
            reason: ui_copy::STORE_FAIL_MISMATCH.to_string(),
            installed: false,
        },
    ]);
    let ready = (ListStatus::Ready { stale: false }, false);
    let today = "今天 10:12";
    let earlier = "12/24 21:40";
    let card = |status, refreshing| compose((status, refreshing), "", false, Vec::new());
    let mut auto = compose(ready, today, true, fresh());
    auto.auto_check = true;
    vec![
        ("invite", card(ListStatus::NotConnected, false)),
        ("loading", card(ListStatus::Loading, true)),
        ("offline_first", card(ListStatus::Offline, false)),
        ("newer_app", card(ListStatus::NeedsNewerApp, false)),
        ("refused", card(ListStatus::Refused, false)),
        ("failed", card(ListStatus::Failed, false)),
        ("nothing", card(ListStatus::Ready { stale: false }, false)),
        ("list", auto),
        (
            "states",
            compose((ListStatus::Offline, false), earlier, true, busy),
        ),
        ("disabled", compose(ready, today, true, disabled)),
    ]
}

/// 展開說明的那一個。
pub fn detail_id() -> String {
    format!("{COMMUNITY_ID_PREFIX}{}", SAMPLES[4].full_id())
}

/// 同意面板：全新安裝，或多要一項權限的更新。
pub fn consent(update: bool) -> Option<ManagerConsentView> {
    let sample = if update { &SAMPLES[3] } else { &SAMPLES[4] };
    let installed = if update { sample.installed() } else { None };
    let state = if update {
        CommunityState::UpdateAsks { added: 1 }
    } else {
        CommunityState::Install
    };
    let entry = listed_entry(
        &sample.widget()?,
        installed.as_ref(),
        state,
        true,
        String::new(),
    )?;
    let community = entry.community?;
    Some(ManagerConsentView {
        summary: community.consent.clone()?,
        source_dir: String::new(),
        community: Some(Arc::clone(&community)),
    })
}

/// 沒有真正的預覽圖可用：借用官方小工具的縮圖排進同樣的位置。
pub fn borrow_pictures(
    thumbnails: &mut Vec<ManagerPreviewThumbnail>,
    input: &ManagerCenterInput,
    shelf_size: Option<WidgetSize>,
) {
    let size = shelf_size.unwrap_or(WidgetSize::Medium4x2);
    let mut borrowed = Vec::new();
    for more in &input.community.widgets {
        let manifest = &more.entry.manifest;
        let id = &manifest.widget.id;
        let Some(size) = size.nearest_in(&manifest.widget.sizes) else {
            continue;
        };
        let sample = SAMPLES
            .iter()
            .find(|sample| id.ends_with(&sample.full_id()))
            .unwrap_or(&SAMPLES[2]);
        let (package, mode) = sample.picture;
        let pictures: Vec<_> = thumbnails
            .iter()
            .filter(|thumb| {
                thumb.widget_id == package
                    && thumb.size == size
                    && (mode.is_none() || thumb.shown.mode.as_deref() == mode)
                    && thumb.shown.style.is_some()
            })
            .map(|thumb| thumb.result.clone())
            .collect();
        for ((pick, _), result) in styles(manifest, None, Some(size)).into_iter().zip(pictures) {
            borrowed.push(ManagerPreviewThumbnail {
                widget_id: id.clone(),
                size,
                shown: deskkit_common::widget_look::WidgetLook {
                    mode: None,
                    style: Some(pick),
                },
                result,
            });
        }
    }
    thumbnails.extend(borrowed);
}
