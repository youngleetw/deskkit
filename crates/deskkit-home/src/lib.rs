//! 家庭裝置的區域網路控制（miIO／MIoT）：封包、規格、裝置清單與背景引擎。
//!
//! - **只走區域網路**：只連使用者加入的裝置，而且位址必須是私人 IPv4、連接埠固定（見 [`addr`]）。
//! - **每個封包都當作不可信**：長度、巢狀深度、裝置編號、請求編號與校驗碼都要通過（見 [`packet`]、[`client`]）。
//! - **金鑰不外流**：[`Token`] 沒有可印出的內容，存檔時由宿主提供的加密器處理（見 [`store`]），
//!   傳給卡片的狀態（見 [`state`]）沒有金鑰、位址與裝置原本的編號。
//! - **沒有顯示就沒有成本**：引擎只在有卡片或使用者正在管理裝置時存在；停下時沒有執行緒、連線與計時。
//!
//! 對外下載裝置規格不在這裡進行：宿主取得使用者同意後才呼叫 [`spec::download`] 並提供連線函式。
//!
//! ## 來源
//!
//! 部分程式改寫自本專案作者自己的專案 mihone，並加上長度、深度與位址的限制：[`packet`]、[`client`]、[`miot`]、
//! [`spec`]、[`legacy`]、[`discovery`]、`zh` 與模擬裝置的內容較接近原本；[`store`] 與 `runner` 沿用它的設計。
//!
//! 協定事實（欄位、方法名稱、數值、行為）主要經由 mihone 與它的研究紀錄取得，紀錄中列出的來源是：
//!
//! - `OpenMiHome` 的協定文件（`mihome-binary-protocol`）與其 issue #4、#11 的更正；`miot-spec.org` 的公開規格。
//! - python-miio（GPL-3.0）：核對封包格式，以及不合法 JSON 的修補、舊款插座的方法等裝置行為。
//! - mijia-desktop（MIT）：讀寫的行為，例如一個屬性會讓整批讀取失敗、動作參數的格式與錯誤碼的意義。
//! - MiHome-Windows 與 mijia-api（皆為 GPL-3.0）也核對過，但沒有區域網路協定的內容可用。
//!
//! 以上是紀錄，不是法律意見。[`builtin`] 的編號另外和 `miot-spec.org` 核對過，但還沒有以實機確認。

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
mod zh;

pub use addr::Reach;
pub use client::Error;
pub use engine::Engine;
pub use packet::Token;
