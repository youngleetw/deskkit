//! 家庭裝置的區域網路控制（miIO／MIoT）：封包、規格、裝置清單與背景引擎。
//!
//! - **只走區域網路**：只連使用者加入的裝置，而且位址必須是私人 IPv4、連接埠固定（見 [`addr`]）。
//! - **每個封包都當作不可信**：長度、巢狀深度、裝置編號、請求編號與校驗碼都要通過（見 [`packet`]、[`client`]）。
//! - **金鑰不外流**：[`Token`] 沒有可印出的內容，存檔時由宿主提供的加密器處理（見 [`store`]），
//!   傳給卡片的狀態（見 [`state`]）沒有金鑰、位址與裝置原本的編號。
//! - **沒有顯示就沒有成本**：引擎只在有卡片或使用者正在管理裝置時存在；停下時沒有執行緒、連線與計時。
//!
//! 對外下載裝置規格不在這裡進行：宿主取得使用者同意後才呼叫 [`spec::download`] 並提供連線函式。

#![forbid(unsafe_code)]

pub mod addr;
pub mod builtin;
pub mod client;
pub mod controls;
pub mod discovery;
pub mod engine;
pub mod legacy;
pub mod miot;
pub mod packet;
mod runner;
#[cfg(any(test, feature = "sim"))]
pub mod sim;
pub mod spec;
pub mod state;
pub mod store;
pub mod yeelink;
mod zh;

pub use addr::Reach;
pub use client::Error;
pub use engine::Engine;
pub use packet::Token;
