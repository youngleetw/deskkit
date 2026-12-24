//! 被動接收低功耗藍牙的廣播：Apple 耳機與 Fast Pair。不送出任何東西。

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use deskkit_battery::airpods::{self, Heard};
use deskkit_battery::buds::{Advertisement, FAST_PAIR_DATA};
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementBytePattern, BluetoothLEAdvertisementFilter,
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEManufacturerData, BluetoothLEScanningMode,
};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::{DataReader, DataWriter, IBuffer};
use windows::core::Result;

use super::Cancel;

const MAX_HEARD: usize = 512;
/// 「16 位元服務的資料」這種廣播區段。
const SERVICE_DATA_16: u8 = 0x16;

/// 一輪收到的廣播。
#[derive(Default)]
pub(super) struct Air {
    pub(super) apple: Vec<Heard>,
    pub(super) fast_pair: Vec<Advertisement>,
}

/// 進行中的掃描，離開作用域時停止。
struct Watch {
    watcher: BluetoothLEAdvertisementWatcher,
    token: i64,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.watcher.Stop();
        let _ = self.watcher.RemoveReceived(self.token);
    }
}

fn watch(
    configure: impl FnOnce(&BluetoothLEAdvertisementFilter) -> Result<()>,
    receive: impl Fn(&BluetoothLEAdvertisementReceivedEventArgs) -> Result<()> + Send + 'static,
) -> Result<Watch> {
    let watcher = BluetoothLEAdvertisementWatcher::new()?;
    watcher.SetScanningMode(BluetoothLEScanningMode::Passive)?;
    configure(&watcher.AdvertisementFilter()?)?;
    let handler = TypedEventHandler::<
        BluetoothLEAdvertisementWatcher,
        BluetoothLEAdvertisementReceivedEventArgs,
    >::new(move |_, args| args.as_ref().map_or(Ok(()), &receive));
    let token = watcher.Received(&handler)?;
    let watch = Watch { watcher, token };
    watch.watcher.Start()?;
    Ok(watch)
}

pub(super) fn bytes_of(buffer: &IBuffer) -> Result<Vec<u8>> {
    let mut bytes = vec![0; usize::try_from(buffer.Length()?).unwrap_or(0)];
    DataReader::FromBuffer(buffer)?.ReadBytes(&mut bytes)?;
    Ok(bytes)
}

pub(super) fn buffer_of(bytes: &[u8]) -> Result<IBuffer> {
    let writer = DataWriter::new()?;
    writer.WriteBytes(bytes)?;
    writer.DetachBuffer()
}

fn push<T>(list: &mut Vec<T>, item: T) {
    if list.len() < MAX_HEARD {
        list.push(item);
    }
}

/// 收聽一小段時間。沒有藍牙、藍牙關閉或收不到時為空。
pub(super) fn listen(
    clock: Instant,
    window_ms: u32,
    apple: bool,
    fast_pair: bool,
    cancel: &Cancel,
) -> Air {
    let air: Arc<Mutex<Air>> = Arc::default();
    let now = move || u64::try_from(clock.elapsed().as_millis()).unwrap_or(0);
    let mut running = Vec::new();
    if apple {
        let sink = Arc::clone(&air);
        running.extend(watch(
            |filter| {
                let data = BluetoothLEManufacturerData::new()?;
                data.SetCompanyId(airpods::APPLE)?;
                filter.Advertisement()?.ManufacturerData()?.Append(&data)
            },
            move |args| {
                for data in args.Advertisement()?.ManufacturerData()? {
                    if data.CompanyId()? != airpods::APPLE {
                        continue;
                    }
                    let heard = Heard {
                        sender: args.BluetoothAddress()?,
                        strength_dbm: args.RawSignalStrengthInDBm()?,
                        at_ms: now(),
                        payload: bytes_of(&data.Data()?)?,
                    };
                    push(
                        &mut sink.lock().unwrap_or_else(PoisonError::into_inner).apple,
                        heard,
                    );
                }
                Ok(())
            },
        ));
    }
    if fast_pair {
        let sink = Arc::clone(&air);
        running.extend(watch(
            |filter| {
                let head = buffer_of(&FAST_PAIR_DATA.to_le_bytes())?;
                let pattern =
                    BluetoothLEAdvertisementBytePattern::Create(SERVICE_DATA_16, 0, &head)?;
                filter.BytePatterns()?.Append(&pattern)
            },
            move |args| {
                for section in args.Advertisement()?.GetSectionsByType(SERVICE_DATA_16)? {
                    let bytes = bytes_of(&section.Data()?)?;
                    let Some(data) = bytes.strip_prefix(&FAST_PAIR_DATA.to_le_bytes()) else {
                        continue;
                    };
                    let heard = Advertisement {
                        sender: args.BluetoothAddress()?,
                        at_ms: now(),
                        data: data.to_vec(),
                    };
                    push(
                        &mut sink
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .fast_pair,
                        heard,
                    );
                }
                Ok(())
            },
        ));
    }
    if !running.is_empty() {
        cancel.wait(window_ms);
    }
    drop(running);
    std::mem::take(&mut *air.lock().unwrap_or_else(PoisonError::into_inner))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffers_round_trip() {
        let bytes = [0x2C, 0xFE, 0, 0x33];
        let buffer = buffer_of(&bytes).expect("緩衝區");
        assert_eq!(bytes_of(&buffer).expect("內容"), bytes);
        assert_eq!(FAST_PAIR_DATA.to_le_bytes(), [0x2C, 0xFE]);
    }

    #[test]
    fn nothing_to_hear_means_no_scan_and_no_wait() {
        let cancel = Cancel::new().expect("事件");
        let start = Instant::now();
        let air = listen(start, 5_000, false, false, &cancel);
        assert_eq!(air.apple.len() + air.fast_pair.len(), 0);
        assert!(start.elapsed().as_millis() < 1_000);
    }
}
