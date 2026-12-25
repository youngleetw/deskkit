//! 全部使用假的裝置與假的等待；不碰 Windows 的音訊裝置，也不啟動執行緒。

use std::cell::{Cell, RefCell};

use super::super::OutputKind;
use super::*;

const SPEAKER: &str = "{0.0.0.00000000}.{11111111-2222-3333-4444-555555555555}";
const HEADSET: &str = "{0.0.0.00000000}.{66666666-7777-8888-9999-000000000000}";

/// 假的裝置：記下每一次切換。
struct Fake {
    console: Option<&'static str>,
    multimedia: Option<&'static str>,
    /// 接受切換到耳機的角色；切回喇叭一律接受
    accepts: Vec<ERole>,
    /// 接受之後，再讀幾次預設裝置才看得到改變
    late_reads: usize,
    unavailable: bool,
    calls: Vec<(String, ERole)>,
}

fn known(id: &str) -> Option<&'static str> {
    [SPEAKER, HEADSET].into_iter().find(|known| *known == id)
}

impl OutputEndpoints for Fake {
    fn devices(&mut self) -> Result<Vec<AudioOutputDevice>, OutputsUnavailable> {
        if self.unavailable {
            return Err(OutputsUnavailable);
        }
        let device = |id: &str| AudioOutputDevice {
            id: id.to_string(),
            name: id.to_string(),
            volume_pct: 50,
            muted: false,
            is_default: self.multimedia == Some(id),
            kind: OutputKind::Other,
        };
        Ok(vec![device(SPEAKER), device(HEADSET)])
    }

    fn default_id(&mut self, role: ERole) -> Option<String> {
        if !self.calls.is_empty() && self.late_reads > 0 {
            self.late_reads -= 1;
            return Some(SPEAKER.to_string());
        }
        let id = if role == eConsole {
            self.console
        } else {
            self.multimedia
        };
        id.map(str::to_string)
    }

    fn set_default(&mut self, id: &str, role: ERole) -> bool {
        self.calls.push((id.to_string(), role));
        let accepted = id == SPEAKER || self.accepts.contains(&role);
        if accepted {
            if role == eConsole {
                self.console = known(id);
            } else {
                self.multimedia = known(id);
            }
        }
        accepted
    }
}

fn fake() -> Fake {
    Fake {
        console: Some(SPEAKER),
        multimedia: Some(SPEAKER),
        accepts: vec![eConsole, eMultimedia],
        late_reads: 0,
        unavailable: false,
        calls: Vec::new(),
    }
}

fn call(id: &str, role: ERole) -> (String, ERole) {
    (id.to_string(), role)
}

#[test]
fn switching_sets_console_and_multimedia_but_not_communications() {
    let mut outputs = fake();
    assert_eq!(
        switch_output(&mut outputs, HEADSET),
        SwitchOutcome::Switched
    );
    let both = [call(HEADSET, eConsole), call(HEADSET, eMultimedia)];
    assert_eq!(outputs.calls, both);
    // 兩個角色都已經在使用：不必再請 Windows 切換
    assert_eq!(
        switch_output(&mut outputs, HEADSET),
        SwitchOutcome::Switched
    );
    assert_eq!(outputs.calls, both);
}

/// 只有目前清單裡完全相同的代碼會交給 Windows；讀不到清單時一個都不交。
#[test]
fn only_ids_from_the_current_list_reach_windows() {
    for id in [
        "",
        " ",
        "{0.0.0.00000000}",
        "{0.0.0.00000000}.{66666666-7777-8888-9999-000000000000} ",
        "{0.0.1.00000000}.{66666666-7777-8888-9999-000000000000}",
        "../../etc",
    ] {
        let mut outputs = fake();
        assert_eq!(switch_output(&mut outputs, id), SwitchOutcome::Failed);
        assert_eq!(outputs.calls, [], "{id:?}");
    }
    let mut outputs = Fake {
        unavailable: true,
        ..fake()
    };
    assert_eq!(switch_output(&mut outputs, HEADSET), SwitchOutcome::Failed);
    assert_eq!(outputs.calls, []);
}

/// 多媒體被拒絕時，一般音效改回原來的裝置；一般音效被拒絕時什麼都沒改。
#[test]
fn a_half_refused_switch_is_rolled_back() {
    let mut outputs = Fake {
        accepts: vec![eConsole],
        ..fake()
    };
    assert_eq!(switch_output(&mut outputs, HEADSET), SwitchOutcome::Failed);
    assert_eq!(
        outputs.calls,
        [
            call(HEADSET, eConsole),
            call(HEADSET, eMultimedia),
            call(SPEAKER, eConsole)
        ]
    );
    assert_eq!(outputs.console, Some(SPEAKER));
    assert_eq!(outputs.multimedia, Some(SPEAKER));

    let mut outputs = Fake {
        accepts: vec![eMultimedia],
        ..fake()
    };
    assert_eq!(switch_output(&mut outputs, HEADSET), SwitchOutcome::Failed);
    assert_eq!(outputs.calls, [call(HEADSET, eConsole)]);
}

/// 只換了一半的狀態：再選一次就補上另一半。
#[test]
fn choosing_again_repairs_a_half_switched_state() {
    for (console, multimedia, missing) in [
        (SPEAKER, HEADSET, eConsole),
        (HEADSET, SPEAKER, eMultimedia),
    ] {
        let mut outputs = Fake {
            console: Some(console),
            multimedia: Some(multimedia),
            ..fake()
        };
        assert_eq!(
            switch_output(&mut outputs, HEADSET),
            SwitchOutcome::Switched
        );
        assert_eq!(outputs.calls, [call(HEADSET, missing)]);
        assert_eq!(outputs.console, Some(HEADSET));
        assert_eq!(outputs.multimedia, Some(HEADSET));
    }
}

/// Windows 晚一點才回報新的預設裝置：先是「未確認」，再讀幾次後成功，不算失敗。
#[test]
fn a_late_default_is_confirmed_instead_of_failing() {
    // 切換之後的讀取：第二個角色的原裝置、立即確認、之後的確認都還是舊的
    let mut outputs = Fake {
        late_reads: 4,
        ..fake()
    };
    assert_eq!(
        switch_output(&mut outputs, HEADSET),
        SwitchOutcome::Unconfirmed
    );
    let mut waited = Vec::new();
    assert!(confirm_switch(&mut outputs, HEADSET, &mut |delay| {
        waited.push(delay);
        true
    }));
    assert_eq!(waited, CONFIRM_DELAYS[..3]);
}

/// 一直沒有改變：時間固定，之後才算失敗；有更新的切換時立即停止。
#[test]
fn confirming_is_bounded_and_stops_for_a_newer_switch() {
    let mut outputs = Fake {
        late_reads: usize::MAX,
        ..fake()
    };
    assert_eq!(
        switch_output(&mut outputs, HEADSET),
        SwitchOutcome::Unconfirmed
    );
    let mut waited = Duration::ZERO;
    assert!(!confirm_switch(&mut outputs, HEADSET, &mut |delay| {
        waited += delay;
        true
    }));
    assert_eq!(waited, Duration::from_millis(1_500));

    let mut waits = 0;
    assert!(!confirm_switch(&mut outputs, HEADSET, &mut |_| {
        waits += 1;
        false
    }));
    assert_eq!(waits, 1);
}

/// 較舊的切換不會蓋掉較新的結果，也不會提早結束確認。
#[test]
fn only_the_latest_switch_reports() {
    let mut state = SyncState::default();
    let old = state.begin_switch();
    let new = state.begin_switch();
    assert!(!state.finish_switch(old, "a", false));
    assert!(state.confirming && state.report.is_none());
    assert!(state.finish_switch(new, "b", true));
    assert!(!state.confirming);
    assert_eq!(
        state.report,
        Some(SwitchReport {
            requester: "b".to_string(),
            switched: true
        })
    );
}

/// 跑一輪重試：`registers`、`reads` 是每次嘗試的結果；回傳（是否成功, 交出的清單, 等待）。
fn round(registers: &[bool], reads: &[bool]) -> (bool, Vec<usize>, Vec<Duration>) {
    let attempt = Cell::new(0_usize);
    let delivered = RefCell::new(Vec::new());
    let waited = RefCell::new(Vec::new());
    let succeeded = recover(
        &mut || registers.get(attempt.get() - 1).copied().unwrap_or(false),
        &mut || {
            let n = attempt.get();
            reads.get(n - 1).copied().unwrap_or(false).then_some((n, 0))
        },
        &mut |n| delivered.borrow_mut().push(n),
        &mut |delay| {
            attempt.set(attempt.get() + 1);
            waited.borrow_mut().push(delay);
        },
    );
    (succeeded, delivered.into_inner(), waited.into_inner())
}

#[test]
fn recovery_backs_off_and_then_stops() {
    let (succeeded, delivered, waited) = round(&[true; 9], &[false, false, true]);
    assert!(succeeded);
    assert_eq!(delivered, [3]);
    assert_eq!(waited, RECOVER_DELAYS[..3]);

    // 一直失敗：等待越來越久，次數用完就停
    let (succeeded, delivered, waited) = round(&[true; 9], &[]);
    assert!(!succeeded);
    assert_eq!(delivered, [0_usize; 0]);
    assert_eq!(waited, RECOVER_DELAYS);
    assert!(waited.windows(2).all(|pair| pair[0] < pair[1]));
}

/// 登入時登記失敗：清單先交出一次，登記成功後再交一次補上中間的改變。
#[test]
fn a_failed_registration_is_retried_too() {
    let (succeeded, delivered, waited) = round(&[false, false, true], &[true; 9]);
    assert!(succeeded);
    assert_eq!(delivered, [1, 3]);
    assert_eq!(waited.len(), 3);

    let (succeeded, delivered, waited) = round(&[], &[true; 9]);
    assert!(!succeeded);
    assert_eq!(delivered, [1]);
    assert_eq!(waited, RECOVER_DELAYS);
}

/// 只讀得到一部分裝置：先交出來，繼續重試，讀到完整的清單時再交一次就停。
#[test]
fn an_incomplete_list_is_delivered_and_read_again() {
    let attempt = Cell::new(0_usize);
    let delivered = RefCell::new(Vec::new());
    let succeeded = recover(
        &mut || true,
        &mut || Some((attempt.get(), if attempt.get() < 3 { 2 } else { 0 })),
        &mut |n| delivered.borrow_mut().push(n),
        &mut |_| attempt.set(attempt.get() + 1),
    );
    assert!(succeeded);
    assert_eq!(delivered.into_inner(), [1, 3], "沒有進展時不叫醒宿主");
}

fn device(id: &str, is_default: bool) -> AudioOutputDevice {
    AudioOutputDevice {
        id: id.to_string(),
        name: id.to_string(),
        volume_pct: 40,
        muted: false,
        is_default,
        kind: OutputKind::Other,
    }
}

/// 使用中但永遠讀不到的裝置：同一個原因只重試一輪，之後不再顯示舊的音量；有新的通知才再試一輪。
#[test]
fn a_device_that_never_answers_is_retried_once_per_cause() {
    let reading = || {
        Some(OutputReading {
            devices: vec![device("ok", true)],
            unreadable: vec![("dead".to_string(), false)],
        })
    };
    let ids = |list: Option<(Vec<AudioOutputDevice>, Vec<String>)>| {
        let (devices, missing) = list.unwrap_or_default();
        let ids: Vec<String> = devices.into_iter().map(|d| d.id).collect();
        (ids.join(","), missing.len())
    };
    let mut state = SyncState {
        last: Some(vec![device("dead", false), device("ok", true)]),
        ..SyncState::default()
    };
    for cause in 1..=3 {
        // 第一次還有舊資料可補；放棄之後的下一個原因沒有
        let shown = if cause == 1 { "dead,ok" } else { "ok" };
        assert_eq!(ids(state.accept(cause, reading())), (shown.to_string(), 1));
        assert!(state.should_retry(Some(1)));
        assert!(state.recovery.begin());
        // 重試期間宿主又讀了很多次（拖曳音量、加卡片）：不延長這一輪
        for _ in 0..5 {
            state.recovery.before_read();
            let _ = state.accept(cause, reading());
            assert!(!state.should_retry(Some(1)));
        }
        assert!(!state.recovery.end_round(false));
        let hidden = state.give_up(Some(vec!["dead".to_string()]));
        assert_eq!(hidden, cause == 1, "只有顯示過舊資料時才叫醒宿主");
        // 放棄之後：不再重試，也不再顯示它
        for _ in 0..5 {
            assert_eq!(ids(state.accept(cause, reading())), ("ok".to_string(), 0));
            assert!(!state.should_retry(Some(0)));
        }
    }
    // 另一個裝置這時讀不到：照樣補上並重試
    let other = OutputReading {
        devices: Vec::new(),
        unreadable: vec![("ok".to_string(), true), ("dead".to_string(), false)],
    };
    assert_eq!(ids(state.accept(3, Some(other))), ("ok".to_string(), 1));
    assert!(state.should_retry(Some(1)));
}

/// 整份清單都讀不到：重試一輪後停止，保留最後的清單；有新的通知，或中間讀到過才再試。
#[test]
fn an_unavailable_list_is_retried_once_per_cause() {
    let mut state = SyncState::default();
    assert!(state.accept(1, None).is_none() && state.should_retry(None));
    assert!(!state.give_up(None));
    assert!(state.accept(1, None).is_none() && !state.should_retry(None));
    assert!(state.accept(2, None).is_none() && state.should_retry(None));
    assert!(!state.give_up(None));
    assert_eq!(
        state.accept(2, Some(OutputReading::default())),
        Some((Vec::new(), Vec::new()))
    );
    assert!(state.accept(2, None).is_none() && state.should_retry(None));
    // 重試途中來了新的通知：之後再試一輪
    assert!(state.recovery.begin());
    assert!(state.accept(2, None).is_none() && !state.should_retry(None));
    assert!(state.accept(3, None).is_none() && state.should_retry(None));
}

/// 裝置還在、只是暫時讀不到音量：保留它最後的樣子，不從清單消失；真的拔除的不補回來。
#[test]
fn a_device_that_cannot_be_read_for_a_moment_stays_listed() {
    let last = [device("a", true), device("b", false), device("gone", false)];
    let reading = OutputReading {
        devices: vec![device("b", false)],
        unreadable: vec![("a".to_string(), true), ("new".to_string(), false)],
    };
    let devices = fill_unreadable(reading.clone(), Some(&last));
    assert_eq!(devices, [device("a", true), device("b", false)]);
    assert_eq!(fill_unreadable(reading, None), [device("b", false)]);
    // Windows 明確回報沒有裝置：就是空清單
    let none = fill_unreadable(OutputReading::default(), Some(&last));
    assert_eq!(none, Vec::new());
}

/// 同時只有一輪重試；期間沒有得到回答的要求才會再試一輪。
#[test]
fn recovery_rounds_only_continue_when_asked() {
    let mut recovery = Recovery::default();
    assert!(recovery.begin());
    recovery.before_read();
    assert!(!recovery.end_round(false), "沒有新的要求：停止");

    assert!(recovery.begin());
    assert!(!recovery.begin(), "已經在重試：不另開執行緒");
    recovery.before_read();
    assert!(
        recovery.end_round(false),
        "期間有新的通知、仍讀不到：再試一輪"
    );
    recovery.before_read();
    assert!(!recovery.end_round(false));

    assert!(recovery.begin());
    assert!(!recovery.begin());
    recovery.before_read();
    assert!(!recovery.end_round(true), "要求之後的讀取成功：不必再試");

    assert!(recovery.begin());
    recovery.before_read();
    assert!(!recovery.begin());
    assert!(
        recovery.end_round(true),
        "最後一次讀取之後才讀不到：再試一輪"
    );
}
