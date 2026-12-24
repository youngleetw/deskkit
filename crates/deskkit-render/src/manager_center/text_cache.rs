//! 管理中心文字排版的快取：同樣的文字每格都一樣，不重新建立字型格式與排版。
//!
//! 視窗關閉時與字體系統一起釋放（[`clear`]）。

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Graphics::DirectWrite::IDWriteTextLayout;

/// 各保留這麼多筆，超過就全部重來（一頁的文字約兩百筆）。
const LIMIT: usize = 1_024;

/// 影響排版的所有條件；長度以位元表示（完全相同才沿用）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct LayoutKey {
    pub text: String,
    pub size: u32,
    pub weight: u16,
    pub align: u8,
    pub wrap: bool,
    pub top: bool,
    pub width: u32,
    pub height: u32,
}

/// 量測的條件：文字、大小、粗細，以及換行寬度（單行寬度為 `None`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct MeasureKey {
    pub text: String,
    pub size: u32,
    pub weight: u16,
    pub width: Option<u32>,
}

thread_local! {
    static LAYOUTS: RefCell<HashMap<LayoutKey, IDWriteTextLayout>> = RefCell::new(HashMap::new());
    static MEASURES: RefCell<HashMap<MeasureKey, f32>> = RefCell::new(HashMap::new());
}

pub(super) fn layout(key: &LayoutKey) -> Option<IDWriteTextLayout> {
    LAYOUTS.with_borrow(|map| map.get(key).cloned())
}

pub(super) fn keep_layout(key: LayoutKey, layout: IDWriteTextLayout) {
    LAYOUTS.with_borrow_mut(|map| {
        if map.len() >= LIMIT {
            map.clear();
        }
        map.insert(key, layout);
    });
}

pub(super) fn measured(key: &MeasureKey) -> Option<f32> {
    MEASURES.with_borrow(|map| map.get(key).copied())
}

pub(super) fn keep_measure(key: MeasureKey, value: f32) {
    MEASURES.with_borrow_mut(|map| {
        if map.len() >= LIMIT {
            map.clear();
        }
        map.insert(key, value);
    });
}

/// 釋放所有排版。
pub(super) fn clear() {
    LAYOUTS.with_borrow_mut(|map| *map = HashMap::new());
    MEASURES.with_borrow_mut(|map| *map = HashMap::new());
}
