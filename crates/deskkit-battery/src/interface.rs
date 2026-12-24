//! 一個 HID 集合的描述：只有比對所需的欄位，由傳輸層填寫。

/// 實體裝置的識別（Windows 的容器 ID）。只在記憶體內比對，不顯示也不儲存。
pub type PlaceId = [u8; 16];

/// 連線方式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Bus {
    /// USB（包含無線接收器）
    #[default]
    Usb,
    /// 藍牙
    Bluetooth,
    /// USB 虛擬序列埠：不是 HID，`input_len` 與 `output_len` 為固定的封包長度，
    /// `output_ids` 為封包可以使用的第一個位元組
    Serial,
}

/// 一個 HID 最上層集合。長度包含報告 ID，`0` 代表沒有這個方向的報告。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HidInterface {
    /// 廠商 ID
    pub vendor: u16,
    /// 產品 ID
    pub product: u16,
    /// USB 介面編號
    pub number: Option<u8>,
    /// 集合編號（從 1 起）
    pub collection: Option<u8>,
    /// usage page
    pub usage_page: u16,
    /// usage
    pub usage: u16,
    /// 輸入報告長度
    pub input_len: u16,
    /// 輸出報告長度
    pub output_len: u16,
    /// feature 報告長度
    pub feature_len: u16,
    /// 宣告過的輸入報告 ID
    pub input_ids: Vec<u8>,
    /// 宣告過的輸出報告 ID
    pub output_ids: Vec<u8>,
    /// 宣告過的 feature 報告 ID
    pub feature_ids: Vec<u8>,
    /// 標準電量欄位
    pub battery: Vec<crate::standard::Field>,
    /// USB 產品字串；沒有讀取或讀不到為 `None`
    pub product_text: Option<String>,
    /// USB 製造商字串；沒有讀取或讀不到為 `None`
    pub maker_text: Option<String>,
    /// 所屬的實體裝置
    pub place: Option<PlaceId>,
    /// 連線方式
    pub bus: Bus,
}

impl HidInterface {
    /// 由裝置路徑取出廠商、產品、介面與集合編號，以及連線方式。
    ///
    /// 路徑中沒有 VID/PID 的裝置（例如部分內建感測器）回傳 `None`。
    #[must_use]
    pub fn from_path(path: &str) -> Option<Self> {
        let path = path.to_ascii_lowercase();
        // 藍牙的廠商欄位在四碼之前多了來源別（`vid&0002054c`），取最後四碼
        let bluetooth = path.contains("vid&");
        let number = |key: &str, digits: usize| {
            let rest = path.split_once(key)?.1;
            u16::from_str_radix(rest.get(..digits)?, 16).ok()
        };
        let (vendor, product) = if bluetooth {
            let rest = path.split_once("vid&")?.1;
            let id = rest.split(['_', '&', '#']).next()?;
            let tail = id.get(id.len().checked_sub(4)?..)?;
            (u16::from_str_radix(tail, 16).ok()?, number("pid&", 4)?)
        } else {
            (number("vid_", 4)?, number("pid_", 4)?)
        };
        let small = |key| number(key, 2).and_then(|v| u8::try_from(v).ok());
        Some(Self {
            vendor,
            product,
            number: small("&mi_"),
            collection: small("&col"),
            bus: if bluetooth { Bus::Bluetooth } else { Bus::Usb },
            ..Self::default()
        })
    }

    /// 由序列埠的裝置路徑建立；封包固定為 `size` 位元組，只能以 `first` 開頭。
    #[must_use]
    pub fn serial_port(path: &str, size: u16, first: u8) -> Option<Self> {
        Some(Self {
            input_len: size,
            output_len: size,
            output_ids: vec![first],
            bus: Bus::Serial,
            ..Self::from_path(path)?
        })
    }

    /// 系統鍵盤或滑鼠集合。
    #[must_use]
    pub const fn is_system_input(&self) -> bool {
        self.usage_page == 0x0001 && matches!(self.usage, 0x02 | 0x06)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ids_from_usb_and_bluetooth_paths() {
        let usb = HidInterface::from_path(
            r"\\?\hid#vid_046d&pid_c52b&mi_02&col01#8&1&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}",
        )
        .expect("usb");
        assert_eq!((usb.vendor, usb.product), (0x046D, 0xC52B));
        assert_eq!((usb.number, usb.collection), (Some(2), Some(1)));
        assert_eq!(usb.bus, Bus::Usb);

        let classic = HidInterface::from_path(
            r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0ce6#9&1&0&0000#{4d1e55b2}",
        )
        .expect("classic");
        assert_eq!((classic.vendor, classic.product), (0x054C, 0x0CE6));
        assert_eq!(classic.bus, Bus::Bluetooth);
        assert_eq!(classic.number, None);

        let low_energy = HidInterface::from_path(
            r"\\?\HID#{00001812-0000-1000-8000-00805F9B34FB}_Dev_VID&02046D_PID&B034_REV&0011_c1&Col02#9&1#{4d1e55b2}",
        )
        .expect("ble");
        assert_eq!((low_energy.vendor, low_energy.product), (0x046D, 0xB034));
        assert_eq!(low_energy.collection, Some(2));
        assert_eq!(low_energy.bus, Bus::Bluetooth);
    }

    #[test]
    fn malformed_paths_are_skipped() {
        for path in [
            "",
            "hid#",
            r"\\?\hid#vid_04",
            "hid#vid_zzzz&pid_0001",
            "vid&1_pid&2",
        ] {
            assert_eq!(HidInterface::from_path(path), None, "{path}");
        }
    }
}
