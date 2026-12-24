//! 顯示模式。

#![forbid(unsafe_code)]

mod large;
pub mod multi_device;
pub mod single_device;

/// 設定鍵 `mode` 的值；缺少或無法辨識時為第一個登記的模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    /// `multi-device`
    #[default]
    MultiDevice,
    /// `single-device`
    SingleDevice,
}

impl Mode {
    /// 解析設定值。
    pub fn parse(value: &str) -> Self {
        match value {
            "single-device" => Self::SingleDevice,
            _ => Self::MultiDevice,
        }
    }
}
