//! 集中式、按需採集（Reference-Counted）系統遙測核心。
//!
//! 所有基礎指標皆採免管理員權限的原生 Windows API（PDH / DXGI / IPHelper / Wlan / Power）。

pub mod collectors;
pub mod hub;

pub use collectors::WindowsTelemetryProvider;
pub use hub::{TelemetryChannel, TelemetryHub, TelemetryProvider};

/// 固定容量零配置環形緩衝區，用於 Sparkline 歷史曲線。
#[derive(Debug, Clone)]
pub struct RingBuffer<T, const N: usize> {
    data: [T; N],
    head: usize,
    len: usize,
}

impl<T: Copy + Default, const N: usize> Default for RingBuffer<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Copy + Default, const N: usize> RingBuffer<T, N> {
    /// 建立空環形緩衝區。
    #[must_use]
    pub fn new() -> Self {
        Self {
            data: [T::default(); N],
            head: 0,
            len: 0,
        }
    }

    /// 寫入新樣本，滿載時覆蓋最舊樣本。
    pub fn push(&mut self, value: T) {
        if N == 0 {
            return;
        }
        self.data[self.head] = value;
        self.head = (self.head + 1) % N;
        if self.len < N {
            self.len += 1;
        }
    }

    /// 依時間順序輸出目前所有樣本。
    #[must_use]
    pub fn to_ordered_vec(&self) -> Vec<T> {
        let mut out = Vec::with_capacity(self.len);
        let start = if self.len == N { self.head } else { 0 };
        for i in 0..self.len {
            out.push(self.data[(start + i) % N]);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_overwrites_oldest() {
        let mut rb = RingBuffer::<u32, 3>::new();
        rb.push(1);
        rb.push(2);
        rb.push(3);
        rb.push(4);
        assert_eq!(rb.to_ordered_vec(), vec![2, 3, 4]);
    }
}
