//! 無線裝置電量的通訊協定：組出查詢、解讀回覆、決定問誰與何時問。
//!
//! 這個 crate 不呼叫任何作業系統 API。它只透過 [`Link`] 與 [`Host`] 收發報告，
//! 由 `deskkit-telemetry` 的傳輸層實作，因此每個協定都能用固定的位元組測試。
//!
//! 規則：
//! - 只問 [`registry`] 裡 VID、PID、介面與集合都相符的裝置，不試探未知裝置。
//! - 只送讀取電量的查詢，不送會改變設定、模式或配對的指令。
//! - 沒有公開資料佐證或標為未實測的查詢，必須由使用者開啟 [`Policy::try_unverified`] 才送出。
//! - 讀不到就是讀不到，不以猜測的數值代替。
//!
//! 所有協定都依淨室規格撰寫；在實機上確認過讀數的產品列在 [`registry::VERIFIED`]，其餘都沒有實測過。

#![forbid(unsafe_code)]
// 對照表是逐列抄錄的資料，拆成多個函式只會更難與規格核對
#![allow(clippy::too_many_lines)]
// 協定中的旗標以遮罩書寫，與規格的寫法一致
#![allow(clippy::verbose_bit_mask)]
// 外層為「是不是這個回覆」，內層為「回覆有沒有數值」
#![allow(clippy::option_option)]
// 測試的輔助函式直接產生與解析函式相同的型別，方便比對
#![cfg_attr(test, allow(clippy::unnecessary_wraps))]

pub mod airpods;
mod astro;
mod asus;
pub mod buds;
mod centurion;
mod controllers;
mod controllers_more;
mod corsair;
mod engine;
#[cfg(test)]
mod frames;
mod headsets;
mod headsets_more;
mod hidpp;
mod hyperx;
mod hyperx_more;
mod interface;
mod link;
pub mod merge;
mod note;
mod odm;
mod razer;
mod razer_more;
mod reading;
pub mod registry;
mod sony;
pub mod standard;
mod steelseries;
#[cfg(test)]
mod testing;

pub use engine::{Access, Engine, Host, Policy, Receiver, ReceiverNote};
pub use interface::{Bus, HidInterface, PlaceId};
pub use link::{Link, LinkError, LinkResult};
pub use note::{Refusal, Unread, Why};
pub use reading::{Reading, Sighting, Source, share};
