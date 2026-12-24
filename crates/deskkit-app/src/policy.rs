//! 主迴圈與套件管理的純決策函式（不碰 Win32、GPU 或檔案系統，可直接單元測試）。
//!
//! - [`idle_wait_ms`]：主迴圈閒置時要等多久；
//! - [`package_search_dirs`]：要掃描哪些套件目錄；
//! - [`instance_is_current`]：執行中的小工具實例是否仍對應磁碟上的套件內容；
//! - [`host_request_gate`]：宿主動作請求的觸發條件分類。

use std::path::{Path, PathBuf};

use deskkit_common::host_actions::{
    CLIPBOARD_WRITE_GATE, EXTERNAL_URI_GATE, HostActionGate, host_action_gate, host_action_verb,
};
use deskkit_common::package::PackageSource;
use deskkit_common::semver::Version;
use deskkit_common::{HOST_ACTION_SCHEME, WidgetSize};
use deskkit_runtime::HostActionRequest;

/// 預約喚醒到期後多等的毫秒數，確保醒來時已跨過預約時間（例如時鐘的下一個整秒）。
const WAKE_SLACK_MS: u32 = 2;

/// 小工具最多可把下一次喚醒延後多久：設定、時區或系統時間改變後，最慢這麼久就會重新對時。
pub const MAX_WAKEUP_DEFER_MS: u64 = 60_000;

/// 預約的喚醒是否到期。預約最多延後 [`MAX_WAKEUP_DEFER_MS`]，更遠的只可能是系統時間被往回調：
/// 那個預約時間不再可信，視為到期，不等到原本的時間。
#[must_use]
pub const fn wakeup_is_due(now_ms: u64, due_ms: u64) -> bool {
    now_ms >= due_ms || due_ms - now_ms > MAX_WAKEUP_DEFER_MS
}

/// 單一小工具與主迴圈等待時間有關的狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeSlot {
    /// 是否使用 `on-wakeup` 定時喚醒
    pub uses_wakeup: bool,
    /// 所在螢幕是否被全螢幕程式覆蓋（覆蓋期間不呼叫小工具，因此不必為它醒來）
    pub covered: bool,
    /// 下一次應呼叫 `on-wakeup` 的時間（UNIX ms）
    pub next_due_ms: u64,
    /// 被延後的背景同步請求最早的送出時間（UNIX ms）
    pub deferred_action_due_ms: Option<u64>,
}

/// 小工具要求主迴圈多久後醒來 (ms)；`None` 表示小工具沒有任何預約（`FP-11`：不再有 1 秒上限）。
///
/// - `paused`（全部隱藏、工作階段鎖定、系統睡眠、全螢幕暫停）：不呼叫任何小工具，回傳 `None`，
///   不因為到期的預約而空轉；
/// - 否則取「未被覆蓋」的喚醒型小工具預約與延後中的同步請求中最早者，加上 2 ms 餘裕。
#[must_use]
pub fn idle_wait_ms(
    now_ms: u64,
    paused: bool,
    slots: impl IntoIterator<Item = WakeSlot>,
) -> Option<u32> {
    if paused {
        return None;
    }
    slots
        .into_iter()
        .filter(|slot| !slot.covered)
        .flat_map(|slot| {
            let wake = slot.uses_wakeup.then_some(slot.next_due_ms).map(|due| {
                if wakeup_is_due(now_ms, due) {
                    now_ms
                } else {
                    due
                }
            });
            wake.into_iter().chain(slot.deferred_action_due_ms)
        })
        .map(|due| due.saturating_sub(now_ms))
        .min()
        .map(|wait| {
            u32::try_from(wait)
                .unwrap_or(u32::MAX - WAKE_SLACK_MS)
                .saturating_add(WAKE_SLACK_MS)
        })
}

/// 未指定 `--packages-dir` 時要掃描的套件目錄。
///
/// 一律掃描使用者安裝目錄與主程式旁的 `packages`。只有除錯建置（`dev_build`）另外掃描
/// 開發用的 `target\packages`（主程式上一層與目前目錄下）與目前目錄的 `packages`：正式版不應因為
/// 使用者從哪個資料夾啟動，就把該處的套件當成「內建」載入。
#[must_use]
pub fn package_search_dirs(
    explicit: Option<&Path>,
    user_packages_dir: PathBuf,
    exe_dir: Option<&Path>,
    cwd: Option<&Path>,
    dev_build: bool,
) -> Vec<(PathBuf, PackageSource)> {
    if let Some(custom) = explicit {
        return vec![(custom.to_path_buf(), PackageSource::Bundled)];
    }
    let mut dirs = vec![(user_packages_dir, PackageSource::UserInstalled)];
    if let Some(exe_dir) = exe_dir {
        dirs.push((exe_dir.join("packages"), PackageSource::Bundled));
        if dev_build {
            if let Some(target_dir) = exe_dir.parent() {
                dirs.push((target_dir.join("packages"), PackageSource::Bundled));
            }
        }
    }
    if dev_build {
        if let Some(cwd) = cwd {
            dirs.push((cwd.join("target").join("packages"), PackageSource::Bundled));
            dirs.push((cwd.join("packages"), PackageSource::Bundled));
        }
    }
    dirs
}

/// 執行中實例的識別資訊（與磁碟上的套件比對用）。
#[derive(Debug, Clone, Copy)]
pub struct InstanceIdentity<'a> {
    /// 小工具 ID
    pub id: &'a str,
    /// 載入時的版本
    pub version: &'a Version,
    /// 載入時的 `manifest.toml` 雜湊
    pub manifest_sha256: &'a str,
    /// 實際載入的 `.cwasm` 雜湊
    pub code_sha256: &'a str,
    /// 目前尺寸
    pub size: WidgetSize,
}

/// 執行中的實例是否仍與目前的套件規格一致；不一致（含同 ID 同版本但 Manifest 或 `.cwasm` 內容不同）
/// 就必須重建。`disk_code_sha256` 為磁碟上 `.cwasm` 目前的雜湊（讀取失敗為 `None`，視為已變更）。
#[must_use]
pub fn instance_is_current(
    instance: &InstanceIdentity<'_>,
    spec_id: &str,
    spec_version: &Version,
    spec_manifest_sha256: &str,
    spec_size: WidgetSize,
    disk_code_sha256: Option<&str>,
) -> bool {
    instance.id == spec_id
        && instance.version == spec_version
        && instance.size == spec_size
        && instance.manifest_sha256 == spec_manifest_sha256
        && disk_code_sha256 == Some(instance.code_sha256)
}

/// 宿主動作請求的觸發條件與節流鍵（同一鍵共用最小間隔）。
#[must_use]
pub fn host_request_gate(req: &HostActionRequest) -> (HostActionGate, &str) {
    match req {
        HostActionRequest::ClipboardWrite(_) => (CLIPBOARD_WRITE_GATE, "clipboard"),
        HostActionRequest::OpenUri(uri) => match uri.strip_prefix(HOST_ACTION_SCHEME) {
            Some(path) => (host_action_gate(path), host_action_verb(path)),
            None => (EXTERNAL_URI_GATE, "open-uri"),
        },
    }
}

/// 給日誌看的請求摘要（不含剪貼簿內容、便條內容或完整網址）。
#[must_use]
pub fn describe_host_request(req: &HostActionRequest) -> String {
    match req {
        HostActionRequest::ClipboardWrite(_) => "clipboard-write".to_string(),
        HostActionRequest::OpenUri(uri) => match uri.strip_prefix(HOST_ACTION_SCHEME) {
            Some(path) => format!("{HOST_ACTION_SCHEME}{}", host_action_verb(path)),
            None => "open-uri (external link)".to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use deskkit_common::host_actions::{GateDecision, HostActionThrottle};

    use super::*;

    fn slot(uses_wakeup: bool, covered: bool, next_due_ms: u64) -> WakeSlot {
        WakeSlot {
            uses_wakeup,
            covered,
            next_due_ms,
            deferred_action_due_ms: None,
        }
    }

    #[test]
    fn idle_wait_follows_the_nearest_widget_deadline_without_a_cap() {
        let now = 10_000;
        // 沒有喚醒型小工具：沒有預約（主迴圈可無限期等待）
        assert_eq!(idle_wait_ms(now, false, []), None);
        assert_eq!(idle_wait_ms(now, false, [slot(false, false, 0)]), None);
        // 下一個整秒在 300 ms 後：300 + 2
        assert_eq!(
            idle_wait_ms(now, false, [slot(true, false, 10_300)]),
            Some(302)
        );
        // 取最早者
        assert_eq!(
            idle_wait_ms(
                now,
                false,
                [slot(true, false, 10_900), slot(true, false, 10_050)]
            ),
            Some(52)
        );
        // 已到期：2 ms（立刻處理）
        assert_eq!(idle_wait_ms(now, false, [slot(true, false, 0)]), Some(2));
        // 預約在一分鐘後：一分鐘後才醒（不再每秒醒來檢查）
        assert_eq!(
            idle_wait_ms(now, false, [slot(true, false, 70_000)]),
            Some(60_002)
        );
        // 延後中的背景同步也會讓迴圈準時醒來
        let deferred = WakeSlot {
            deferred_action_due_ms: Some(10_400),
            ..slot(false, false, 0)
        };
        assert_eq!(idle_wait_ms(now, false, [deferred]), Some(402));
    }

    #[test]
    fn a_clock_set_back_makes_booked_wakeups_due_at_once() {
        // 下午三點預約了下一個整秒，接著系統時間往回調一小時
        let (hour, booked) = (3_600_000, 54_001_000);
        let now = booked - hour;
        assert!(wakeup_is_due(now, booked));
        assert_eq!(
            idle_wait_ms(now, false, [slot(true, false, booked)]),
            Some(2)
        );
        // 正常的預約（最多一分鐘後）不受影響，不會多醒來
        assert!(!wakeup_is_due(now, now + 1));
        assert!(!wakeup_is_due(now, now + MAX_WAKEUP_DEFER_MS));
        assert!(wakeup_is_due(now, now));
        // 暫停或被覆蓋時一樣不醒來
        assert_eq!(idle_wait_ms(now, true, [slot(true, false, booked)]), None);
        assert_eq!(idle_wait_ms(now, false, [slot(true, true, booked)]), None);
    }

    #[test]
    fn paused_or_covered_widgets_do_not_cause_wakeups() {
        let now = 10_000;
        // 暫停時即使預約早已到期（due 不會前進），也不為小工具醒來
        assert_eq!(idle_wait_ms(now, true, [slot(true, false, 0)]), None);
        assert_eq!(
            idle_wait_ms(now, true, [slot(true, false, 9_000), slot(true, true, 0)]),
            None
        );
        // 被全螢幕覆蓋的小工具不參與計算
        assert_eq!(idle_wait_ms(now, false, [slot(true, true, 0)]), None);
        let covered_with_deferred = WakeSlot {
            deferred_action_due_ms: Some(0),
            ..slot(true, true, 0)
        };
        assert_eq!(idle_wait_ms(now, false, [covered_with_deferred]), None);
        // 覆蓋的與未覆蓋的混在一起：只看未覆蓋的
        assert_eq!(
            idle_wait_ms(now, false, [slot(true, true, 0), slot(true, false, 10_500)]),
            Some(502)
        );
    }

    #[test]
    fn release_builds_only_scan_user_and_exe_dirs() {
        let exe = Path::new(r"C:\Program Files\DeskKit");
        let cwd = Path::new(r"C:\Users\someone\Downloads");
        let user = PathBuf::from(r"C:\Users\someone\AppData\Local\DeskKit\packages");
        let release = package_search_dirs(None, user.clone(), Some(exe), Some(cwd), false);
        assert_eq!(
            release,
            vec![
                (user.clone(), PackageSource::UserInstalled),
                (exe.join("packages"), PackageSource::Bundled),
            ]
        );
        let dev = package_search_dirs(None, user.clone(), Some(exe), Some(cwd), true);
        assert_eq!(dev.len(), 5);
        assert!(dev.contains(&(cwd.join("target").join("packages"), PackageSource::Bundled)));
        // --packages-dir 一律只掃描該目錄
        let explicit = Path::new(r"D:\pkgs");
        for dev_build in [false, true] {
            assert_eq!(
                package_search_dirs(
                    Some(explicit),
                    user.clone(),
                    Some(exe),
                    Some(cwd),
                    dev_build
                ),
                vec![(explicit.to_path_buf(), PackageSource::Bundled)]
            );
        }
    }

    #[test]
    fn same_version_with_new_content_is_not_current() {
        let v = Version::new(1, 0, 0);
        let instance = InstanceIdentity {
            id: "com.example.x",
            version: &v,
            manifest_sha256: "m1",
            code_sha256: "c1",
            size: WidgetSize::Small2x2,
        };
        let check = |manifest: &str, disk: Option<&str>| {
            instance_is_current(
                &instance,
                "com.example.x",
                &v,
                manifest,
                WidgetSize::Small2x2,
                disk,
            )
        };
        assert!(check("m1", Some("c1")));
        // 同 ID 同版本重新安裝了不同的 widget.wasm
        assert!(!check("m1", Some("c2")));
        // Manifest 內容改變（例如權限）
        assert!(!check("m2", Some("c1")));
        // 讀不到磁碟上的 .cwasm：視為已變更
        assert!(!check("m1", None));
        assert!(!instance_is_current(
            &instance,
            "com.example.x",
            &v,
            "m1",
            WidgetSize::Medium4x2,
            Some("c1")
        ));
    }

    #[test]
    fn background_requests_for_side_effects_are_dropped() {
        let mut throttle = HostActionThrottle::new();
        let cases = [
            (HostActionRequest::ClipboardWrite("x".into()), false),
            (
                HostActionRequest::OpenUri("https://example.com".into()),
                false,
            ),
            (
                HostActionRequest::OpenUri("deskkit-action://power/lock".into()),
                false,
            ),
            (
                HostActionRequest::OpenUri("deskkit-action://system/taskmgr".into()),
                false,
            ),
            (
                HostActionRequest::OpenUri("deskkit-action://calendar/connect?google".into()),
                false,
            ),
            (
                HostActionRequest::OpenUri("deskkit-action://ai/login?claude".into()),
                false,
            ),
            (
                HostActionRequest::OpenUri("deskkit-action://weather/sync?Taipei".into()),
                true,
            ),
        ];
        for (req, background_allowed) in cases {
            let (gate, key) = host_request_gate(&req);
            let decision = throttle.submit(gate, key, false, 1_000, ());
            assert_eq!(
                matches!(decision, GateDecision::Dispatch(())),
                background_allowed,
                "{}",
                describe_host_request(&req)
            );
        }
        assert_eq!(
            describe_host_request(&HostActionRequest::OpenUri(
                "deskkit-action://notes/save\nsecret note".into()
            )),
            "deskkit-action://notes/save"
        );
    }
}
