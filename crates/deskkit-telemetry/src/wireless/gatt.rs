//! 向已經連上的低功耗藍牙裝置讀取一個服務。
//!
//! 只使用 Windows 目前就顯示為「已連接」的裝置；沒有連上時直接放棄，不建立連接也不配對。

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use deskkit_battery::buds::{Frame, OpenError, Service, Stream, StreamError};
use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristic, GattCharacteristicProperties,
    GattClientCharacteristicConfigurationDescriptorValue as Notify, GattCommunicationStatus,
    GattDeviceService, GattValueChangedEventArgs, GattWriteOption,
};
use windows::Devices::Bluetooth::{
    BluetoothAddressType, BluetoothCacheMode, BluetoothConnectionStatus, BluetoothLEDevice,
};
use windows::Foundation::TypedEventHandler;
use windows::core::GUID;

use super::Cancel;
use super::adverts::{buffer_of, bytes_of};

/// 查看非同步作業是否完成的間隔。
const STEP_MS: u32 = 20;
/// 關閉通知的時限。
const CLOSE_MS: u64 = 1_000;
const MAX_QUEUED: usize = 64;

/// 等非同步作業完成；到 `$end` 或程式結束時取消並回傳 `None`。
macro_rules! settle {
    ($operation:expr, $cancel:expr, $end:expr) => {{
        let operation = $operation;
        loop {
            match &operation {
                Err(_) => break None,
                Ok(running) => match running.Status() {
                    // 0 為進行中
                    Ok(status) if status.0 == 0 => {
                        if Instant::now() >= $end || $cancel.wait(STEP_MS) {
                            let _ = running.Cancel();
                            break None;
                        }
                    }
                    Ok(_) => break running.GetResults().ok(),
                    Err(_) => break None,
                },
            }
        }
    }};
}

/// 裝置與服務，釋放時關閉。
struct Device(BluetoothLEDevice);

impl Device {
    fn is_connected(&self) -> bool {
        self.0.ConnectionStatus() == Ok(BluetoothConnectionStatus::Connected)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

struct OpenService(GattDeviceService);

impl Drop for OpenService {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

/// 開啟中的通知，釋放時關閉。
struct Notifications<'a> {
    characteristic: GattCharacteristic,
    token: i64,
    queue: Arc<Mutex<VecDeque<Vec<u8>>>>,
    cancel: &'a Cancel,
}

impl Drop for Notifications<'_> {
    fn drop(&mut self) {
        let end = Instant::now() + Duration::from_millis(CLOSE_MS);
        let _ = settle!(
            self.characteristic
                .WriteClientCharacteristicConfigurationDescriptorAsync(Notify::None),
            self.cancel,
            end
        );
        let _ = self.characteristic.RemoveValueChanged(self.token);
    }
}

/// 已開啟的服務。欄位依序釋放：先停止通知，再關閉服務與裝置。
pub(super) struct Channel<'a> {
    notifications: Option<Notifications<'a>>,
    write: Option<GattCharacteristic>,
    read: Option<GattCharacteristic>,
    _service: OpenService,
    device: Device,
    cancel: &'a Cancel,
    clock: Instant,
    /// 單一次讀寫的時限
    wait_ms: u64,
}

impl<'a> Channel<'a> {
    pub(super) fn open(
        address: u64,
        service: Service,
        wait_ms: u64,
        cancel: &'a Cancel,
        clock: Instant,
    ) -> Result<Self, OpenError> {
        let opened = Self::try_open(address, service, wait_ms, cancel, clock);
        opened.ok_or(if cancel.is_set() {
            OpenError::Cancelled
        } else {
            OpenError::Refused
        })
    }

    fn try_open(
        address: u64,
        wanted: Service,
        wait_ms: u64,
        cancel: &'a Cancel,
        clock: Instant,
    ) -> Option<Self> {
        let end = Instant::now() + Duration::from_millis(wait_ms);
        // 取得裝置物件不會建立連接；不知道位址是固定還是隨機的，兩種都查
        let device = [BluetoothAddressType::Random, BluetoothAddressType::Public]
            .into_iter()
            .find_map(|kind| {
                let found = settle!(
                    BluetoothLEDevice::FromBluetoothAddressWithBluetoothAddressTypeAsync(
                        address, kind
                    ),
                    cancel,
                    end
                )?;
                Some(Device(found)).filter(Device::is_connected)
            })?;
        let found = settle!(
            device.0.GetGattServicesForUuidWithCacheModeAsync(
                GUID::from_u128(wanted.service),
                BluetoothCacheMode::Uncached
            ),
            cancel,
            end
        )?;
        let service = OpenService(found.Services().ok()?.into_iter().next()?);
        let characteristic = |id: Option<u128>| -> Option<Option<GattCharacteristic>> {
            let Some(id) = id else { return Some(None) };
            let found = settle!(
                service.0.GetCharacteristicsForUuidWithCacheModeAsync(
                    GUID::from_u128(id),
                    BluetoothCacheMode::Uncached
                ),
                cancel,
                end
            )?;
            Some(Some(found.Characteristics().ok()?.into_iter().next()?))
        };
        let notify = characteristic(wanted.notify)?;
        let write = characteristic(wanted.write)?;
        let read = characteristic(wanted.read)?;
        let mut channel = Self {
            notifications: None,
            write,
            read,
            _service: service,
            device,
            cancel,
            clock,
            wait_ms,
        };
        if let Some(notify) = notify {
            channel.subscribe(notify, end)?;
        }
        Some(channel)
    }

    fn subscribe(&mut self, characteristic: GattCharacteristic, end: Instant) -> Option<()> {
        let queue: Arc<Mutex<VecDeque<Vec<u8>>>> = Arc::default();
        let sink = Arc::clone(&queue);
        let handler = TypedEventHandler::<GattCharacteristic, GattValueChangedEventArgs>::new(
            move |_, args| {
                if let Some(args) = args.as_ref() {
                    let bytes = bytes_of(&args.CharacteristicValue()?)?;
                    let mut queue = sink.lock().unwrap_or_else(PoisonError::into_inner);
                    if queue.len() < MAX_QUEUED {
                        queue.push_back(bytes);
                    }
                }
                Ok(())
            },
        );
        let token = characteristic.ValueChanged(&handler).ok()?;
        // 之後不論成功與否，釋放時都會停止通知
        let notifications = self.notifications.insert(Notifications {
            characteristic,
            token,
            queue,
            cancel: self.cancel,
        });
        let status = settle!(
            notifications
                .characteristic
                .WriteClientCharacteristicConfigurationDescriptorAsync(Notify::Notify),
            self.cancel,
            end
        )?;
        (status == GattCommunicationStatus::Success).then_some(())
    }

    /// 裝置中途斷線時不再動作，否則 Windows 會自行重新連接。
    fn ready(&self) -> Result<Instant, StreamError> {
        if self.cancel.is_set() {
            Err(StreamError::Cancelled)
        } else if self.device.is_connected() {
            Ok(Instant::now() + Duration::from_millis(self.wait_ms))
        } else {
            Err(StreamError::Closed)
        }
    }
}

impl Stream for Channel<'_> {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn send(&mut self, frame: &Frame) -> Result<(), StreamError> {
        let end = self.ready()?;
        let target = self.write.as_ref().ok_or(StreamError::Closed)?;
        let properties = target
            .CharacteristicProperties()
            .map_err(|_| StreamError::Closed)?;
        let quick = GattCharacteristicProperties::WriteWithoutResponse;
        let option = if properties & quick == quick {
            GattWriteOption::WriteWithoutResponse
        } else {
            GattWriteOption::WriteWithResponse
        };
        let bytes = buffer_of(frame.bytes()).map_err(|_| StreamError::Closed)?;
        let status = settle!(
            target.WriteValueWithOptionAsync(&bytes, option),
            self.cancel,
            end
        );
        if status == Some(GattCommunicationStatus::Success) {
            Ok(())
        } else {
            Err(StreamError::Closed)
        }
    }

    fn receive(&mut self, wait_ms: u64) -> Result<Option<Vec<u8>>, StreamError> {
        let notifications = self.notifications.as_ref().ok_or(StreamError::Closed)?;
        let end = Instant::now() + Duration::from_millis(wait_ms.min(60_000));
        loop {
            let next = notifications
                .queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front();
            if next.is_some() {
                return Ok(next);
            }
            if Instant::now() >= end {
                return Ok(None);
            }
            if self.cancel.wait(STEP_MS) {
                return Err(StreamError::Cancelled);
            }
        }
    }

    fn pause(&mut self, ms: u64) -> Result<(), StreamError> {
        if self.cancel.wait(u32::try_from(ms).unwrap_or(0)) {
            Err(StreamError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn read(&mut self) -> Result<Vec<u8>, StreamError> {
        let end = self.ready()?;
        let source = self.read.as_ref().ok_or(StreamError::Closed)?;
        let result = settle!(
            source.ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached),
            self.cancel,
            end
        )
        .ok_or(StreamError::Closed)?;
        if result.Status() != Ok(GattCommunicationStatus::Success) {
            return Err(StreamError::Closed);
        }
        result
            .Value()
            .and_then(|value| bytes_of(&value))
            .map_err(|_| StreamError::Closed)
    }
}
