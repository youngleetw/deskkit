//! 主輸出音量改變的通知（`IAudioEndpointVolumeCallback`）：在 DeskKit 以外調整音量時立即讀取，不靠輪詢。
//!
//! 登記綁在一個裝置上：換了預設裝置就解除舊的、登記新的；沒有卡片顯示音量或程式結束時解除。

#![allow(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Media::Audio::AUDIO_VOLUME_NOTIFICATION_DATA;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::core::{GUID, implement};

use crate::worker::SharedEventGuard;

/// DeskKit 自己調整音量時附上的識別碼：卡片已經先顯示新的音量，不必立刻再讀一次。
pub(crate) static OWN_CHANGE: GUID = GUID::from_u128(0x3f0c_7a52_91d4_4c0e_8a67_5b1e_d2c4_90f1);

/// 音量改變的記號；Windows 在自己的執行緒上呼叫 [`Self::notify`]。
pub(crate) struct VolumeSignal {
    changed: AtomicBool,
    /// 暫停中（隱藏、鎖定、全螢幕）：恢復時會全部重新讀取，不必叫醒
    paused: Arc<AtomicBool>,
    wake: Option<Arc<SharedEventGuard>>,
}

impl VolumeSignal {
    pub(crate) fn new(paused: Arc<AtomicBool>, wake: Option<Arc<SharedEventGuard>>) -> Arc<Self> {
        Arc::new(Self {
            changed: AtomicBool::new(false),
            paused,
            wake,
        })
    }

    /// 留下記號；`own` 為 DeskKit 自己的調整，等下一拍再讀，拖曳音量條時不會被較舊的讀數拉回去。
    pub(crate) fn notify(&self, own: bool) {
        self.changed.store(true, Ordering::Release);
        if !own
            && !self.paused.load(Ordering::Acquire)
            && let Some(wake) = &self.wake
        {
            wake.signal();
        }
    }

    /// 自上次詢問以來是否改變過。
    pub(crate) fn take(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }
}

/// 可以登記音量通知的裝置。
pub(crate) trait VolumeEndpoint {
    type Registration;
    fn register(&self, signal: &Arc<VolumeSignal>) -> Option<Self::Registration>;
    fn unregister(&self, registration: &Self::Registration);
}

/// 目前的裝置與它的登記；換掉或丟棄時一定解除。
pub(crate) struct WatchedEndpoint<E: VolumeEndpoint> {
    endpoint: E,
    registration: Option<E::Registration>,
}

impl<E: VolumeEndpoint> WatchedEndpoint<E> {
    /// 有 `signal` 時登記通知；登記失敗仍可讀取（改為每一拍輪詢）。
    pub(crate) fn new(endpoint: E, signal: Option<&Arc<VolumeSignal>>) -> Self {
        let registration = signal.and_then(|signal| endpoint.register(signal));
        Self {
            endpoint,
            registration,
        }
    }

    pub(crate) const fn endpoint(&self) -> &E {
        &self.endpoint
    }

    /// 音量改變時是否會收到通知。
    pub(crate) const fn notifies(&self) -> bool {
        self.registration.is_some()
    }
}

impl<E: VolumeEndpoint> Drop for WatchedEndpoint<E> {
    fn drop(&mut self) {
        if let Some(registration) = self.registration.take() {
            self.endpoint.unregister(&registration);
        }
    }
}

impl VolumeEndpoint for IAudioEndpointVolume {
    type Registration = IAudioEndpointVolumeCallback;

    fn register(&self, signal: &Arc<VolumeSignal>) -> Option<Self::Registration> {
        let callback = callback::new(Arc::clone(signal));
        // SAFETY: `callback` 為有效的 COM 物件，由傳回值保留到 `unregister` 之後。
        unsafe { self.RegisterControlChangeNotify(&callback) }.ok()?;
        Some(callback)
    }

    fn unregister(&self, registration: &Self::Registration) {
        // SAFETY: `registration` 就是對這個裝置登記成功的物件；不在回呼中呼叫，不會互相等待。
        let _ = unsafe { self.UnregisterControlChangeNotify(registration) };
    }
}

// `#[implement]` 展開的程式碼會觸發下列檢查，只在這個小模組放寬。
#[allow(clippy::inline_always, clippy::ref_as_ptr)]
mod callback {
    use super::{
        AUDIO_VOLUME_NOTIFICATION_DATA, Arc, IAudioEndpointVolumeCallback,
        IAudioEndpointVolumeCallback_Impl, OWN_CHANGE, VolumeSignal, implement,
    };

    #[implement(IAudioEndpointVolumeCallback)]
    struct VolumeCallback {
        signal: Arc<VolumeSignal>,
    }

    pub(super) fn new(signal: Arc<VolumeSignal>) -> IAudioEndpointVolumeCallback {
        VolumeCallback { signal }.into()
    }

    impl IAudioEndpointVolumeCallback_Impl for VolumeCallback_Impl {
        fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
            // SAFETY: Windows 保證指標在這次呼叫期間有效；空指標時視為別人的變更。
            // 結構以 4 位元組對齊宣告，用 `read_unaligned` 不假設對齊。
            let own = !data.is_null()
                && unsafe { std::ptr::addr_of!((*data).guidEventContext).read_unaligned() }
                    == OWN_CHANGE;
            self.signal.notify(own);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    fn signal() -> Arc<VolumeSignal> {
        VolumeSignal::new(Arc::new(AtomicBool::new(false)), None)
    }

    /// 只記下登記與解除的裝置；`fire` 模擬 Windows 送出通知。
    struct FakeDevice {
        name: &'static str,
        log: Rc<RefCell<Vec<String>>>,
        works: bool,
    }

    impl VolumeEndpoint for FakeDevice {
        type Registration = IAudioEndpointVolumeCallback;

        fn register(&self, signal: &Arc<VolumeSignal>) -> Option<Self::Registration> {
            self.log.borrow_mut().push(format!("+{}", self.name));
            self.works.then(|| callback::new(Arc::clone(signal)))
        }

        fn unregister(&self, _: &Self::Registration) {
            self.log.borrow_mut().push(format!("-{}", self.name));
        }
    }

    fn fire(callback: &IAudioEndpointVolumeCallback, context: GUID) {
        let mut data = AUDIO_VOLUME_NOTIFICATION_DATA {
            guidEventContext: context,
            ..Default::default()
        };
        // SAFETY: `data` 在呼叫期間有效。
        unsafe { callback.OnNotify(&raw mut data) }.expect("notify");
    }

    #[test]
    fn every_registration_is_released_and_follows_the_default_device() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let device = |name, works| FakeDevice {
            name,
            log: Rc::clone(&log),
            works,
        };
        let signal = signal();
        let mut slot = Some(WatchedEndpoint::new(device("喇叭", true), Some(&signal)));
        assert!(slot.as_ref().is_some_and(WatchedEndpoint::notifies));
        // 換了預設裝置：舊的先解除
        slot.take();
        slot = Some(WatchedEndpoint::new(device("耳機", true), Some(&signal)));
        drop(slot);
        assert_eq!(*log.borrow(), ["+喇叭", "-喇叭", "+耳機", "-耳機"]);

        // 登記失敗或沒有要求通知：不解除，也不當成會通知
        log.borrow_mut().clear();
        assert!(!WatchedEndpoint::new(device("壞的", false), Some(&signal)).notifies());
        assert!(!WatchedEndpoint::new(device("不用", true), None).notifies());
        assert_eq!(*log.borrow(), ["+壞的"]);
    }

    #[test]
    fn a_change_from_outside_wakes_at_once_and_our_own_waits_for_the_tick() {
        let paused = Arc::new(AtomicBool::new(false));
        let event = SharedEventGuard::create(false)
            .map(Arc::new)
            .expect("event");
        let signal = VolumeSignal::new(Arc::clone(&paused), Some(Arc::clone(&event)));
        let callback = callback::new(Arc::clone(&signal));

        fire(&callback, GUID::zeroed());
        assert!(event.wait(0));
        assert!(signal.take() && !signal.take());

        fire(&callback, OWN_CHANGE);
        assert!(!event.wait(0));
        assert!(signal.take(), "下一拍仍會讀取");

        paused.store(true, Ordering::Release);
        fire(&callback, GUID::zeroed());
        assert!(!event.wait(0), "暫停中不叫醒");
    }
}
