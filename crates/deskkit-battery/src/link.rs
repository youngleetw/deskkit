//! 與一部裝置之間的收發介面，以及各協定共用的問答步驟。

/// 收發失敗的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    /// 程式正在結束，停止等待
    Cancelled,
    /// 這部裝置分配到的時間用完了
    OutOfTime,
    /// 系統拒絕或裝置已拔除
    Failed,
}

/// 收發結果。
pub type LinkResult<T> = Result<T, LinkError>;

/// 一部裝置的收發通道。報告一律包含第 0 個位元組的報告 ID；沒有編號的報告為 `00`。
pub trait Link {
    /// 單調遞增的時間（毫秒）。
    fn now_ms(&self) -> u64;

    /// 重新給這條通道一段可用時間（長期開著的被動通道每輪呼叫一次）。
    fn renew(&mut self, budget_ms: u64);

    /// 等待一段時間；時間用完或程式結束時提早失敗。
    ///
    /// # Errors
    /// 時間用完或程式正在結束。
    fn pause(&mut self, ms: u64) -> LinkResult<()>;

    /// 以中斷管道送出報告，不足的長度補零。只能送裝置宣告過的報告 ID。
    ///
    /// # Errors
    /// 裝置沒有宣告這個報告、拒絕或逾時。
    fn send(&mut self, report: &[u8]) -> LinkResult<()>;

    /// 送出一份收尾的報告：先前已經要裝置進入某個狀態，就算程式正在結束也要送完。
    ///
    /// # Errors
    /// 同 [`Link::send`]。
    fn send_last(&mut self, report: &[u8]) -> LinkResult<()> {
        self.send(report)
    }

    /// 以控制管道送出同一種輸出報告。
    ///
    /// # Errors
    /// 同 [`Link::send`]。
    fn send_control(&mut self, report: &[u8]) -> LinkResult<()>;

    /// 等一份輸入報告；時間內沒有收到為 `Ok(None)`。
    ///
    /// # Errors
    /// 時間用完、程式正在結束或裝置已拔除。
    fn receive(&mut self, wait_ms: u64) -> LinkResult<Option<Vec<u8>>>;

    /// 寫入 feature 報告，不足的長度補零。
    ///
    /// # Errors
    /// 同 [`Link::send`]。
    fn set_feature(&mut self, report: &[u8]) -> LinkResult<()>;

    /// 讀取 feature 報告。
    ///
    /// # Errors
    /// 同 [`Link::send`]。
    fn get_feature(&mut self, id: u8) -> LinkResult<Vec<u8>>;

    /// 以控制管道讀取輸入報告。
    ///
    /// # Errors
    /// 同 [`Link::send`]。
    fn get_input(&mut self, id: u8) -> LinkResult<Vec<u8>>;
}

/// 只收輸入報告的通道：寫入、feature 與控制管道的讀取一律失敗，不會傳到裝置。
pub struct ListenOnly<'a>(pub &'a mut dyn Link);

impl Link for ListenOnly<'_> {
    fn now_ms(&self) -> u64 {
        self.0.now_ms()
    }

    fn renew(&mut self, budget_ms: u64) {
        self.0.renew(budget_ms);
    }

    fn pause(&mut self, ms: u64) -> LinkResult<()> {
        self.0.pause(ms)
    }

    fn send(&mut self, _report: &[u8]) -> LinkResult<()> {
        Err(LinkError::Failed)
    }

    fn send_last(&mut self, _report: &[u8]) -> LinkResult<()> {
        Err(LinkError::Failed)
    }

    fn send_control(&mut self, _report: &[u8]) -> LinkResult<()> {
        Err(LinkError::Failed)
    }

    fn receive(&mut self, wait_ms: u64) -> LinkResult<Option<Vec<u8>>> {
        self.0.receive(wait_ms)
    }

    fn set_feature(&mut self, _report: &[u8]) -> LinkResult<()> {
        Err(LinkError::Failed)
    }

    fn get_feature(&mut self, _id: u8) -> LinkResult<Vec<u8>> {
        Err(LinkError::Failed)
    }

    fn get_input(&mut self, _id: u8) -> LinkResult<Vec<u8>> {
        Err(LinkError::Failed)
    }
}

/// 一次最多丟棄的舊報告，避免高頻裝置讓迴圈停不下來。
const MAX_DRAIN: usize = 1_024;

/// 丟掉佇列裡的舊報告。
pub fn drain(link: &mut dyn Link) -> LinkResult<()> {
    for _ in 0..MAX_DRAIN {
        if link.receive(0)?.is_none() {
            break;
        }
    }
    Ok(())
}

/// 佇列中最後一份符合的報告，不等待。
pub fn latest<T>(
    link: &mut dyn Link,
    mut accept: impl FnMut(&[u8]) -> Option<T>,
) -> LinkResult<Option<T>> {
    let mut last = None;
    // 核心佇列最多 512 份，這裡只防止裝置送得比讀取快
    for _ in 0..2_048 {
        match link.receive(0)? {
            Some(report) => last = accept(&report).or(last),
            None => break,
        }
    }
    Ok(last)
}

/// 在時間內等第一份符合的報告，其餘略過。
pub fn wait_for<T>(
    link: &mut dyn Link,
    window_ms: u64,
    mut accept: impl FnMut(&[u8]) -> Option<T>,
) -> LinkResult<Option<T>> {
    let end = link.now_ms().saturating_add(window_ms);
    loop {
        let left = end.saturating_sub(link.now_ms());
        match link.receive(left)? {
            Some(report) => {
                if let Some(value) = accept(&report) {
                    return Ok(Some(value));
                }
            }
            None => return Ok(None),
        }
        if left == 0 {
            return Ok(None);
        }
    }
}

/// 丟掉舊報告、送出查詢，再等符合的回覆。
pub fn ask<T>(
    link: &mut dyn Link,
    request: &[u8],
    window_ms: u64,
    accept: impl FnMut(&[u8]) -> Option<T>,
) -> LinkResult<Option<T>> {
    drain(link)?;
    link.send(request)?;
    wait_for(link, window_ms, accept)
}

/// 同 [`ask`]，中斷管道不能用時改走控制管道（規格說明兩種都可行的裝置）。
pub fn ask_any_pipe<T>(
    link: &mut dyn Link,
    request: &[u8],
    window_ms: u64,
    accept: impl FnMut(&[u8]) -> Option<T>,
) -> LinkResult<Option<T>> {
    drain(link)?;
    match link.send(request) {
        Err(LinkError::Failed) => link.send_control(request)?,
        other => other?,
    }
    wait_for(link, window_ms, accept)
}

/// 送出查詢的管道。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pipe {
    /// 中斷管道
    Interrupt,
    /// 控制管道
    Control,
}

/// 沒有註明問題的回覆。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unlabelled<T> {
    /// 只有一個可能的答案
    Answer(T),
    /// 沒有回覆
    Nothing,
    /// 原廠軟體也在問答，分不出哪一份是自己的答案
    Muddled,
}

/// 發問前後各聽多久，用來察覺原廠軟體的問答。
const QUIET_CHECK_MS: u64 = 30;

/// 回覆不帶問題編號時的問答：發問前已有人在問，或收到兩份不同的回覆時，放棄這次讀數。
pub fn ask_unlabelled<T: PartialEq>(
    link: &mut dyn Link,
    pipe: Pipe,
    request: &[u8],
    window_ms: u64,
    mut accept: impl FnMut(&[u8]) -> Option<T>,
) -> LinkResult<Unlabelled<T>> {
    drain(link)?;
    if wait_for(link, QUIET_CHECK_MS, &mut accept)?.is_some() {
        return Ok(Unlabelled::Muddled);
    }
    match pipe {
        Pipe::Interrupt => link.send(request)?,
        Pipe::Control => link.send_control(request)?,
    }
    let Some(first) = wait_for(link, window_ms, &mut accept)? else {
        return Ok(Unlabelled::Nothing);
    };
    match wait_for(link, QUIET_CHECK_MS, &mut accept)? {
        Some(second) if second != first => Ok(Unlabelled::Muddled),
        _ => Ok(Unlabelled::Answer(first)),
    }
}

/// 去掉沒有編號的報告開頭的 `00`。
pub fn body(report: &[u8]) -> &[u8] {
    match report {
        [0, rest @ ..] => rest,
        other => other,
    }
}

/// 第 `at` 個位元組；報告太短時為 `None`。
pub fn byte(report: &[u8], at: usize) -> Option<u8> {
    report.get(at).copied()
}

/// 第 `at` 個位元組起的 16 位元小端數值。
pub fn word_le(report: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([
        byte(report, at)?,
        byte(report, at + 1)?,
    ]))
}

/// 第 `at` 個位元組起的 16 位元大端數值。
pub fn word_be(report: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([
        byte(report, at)?,
        byte(report, at + 1)?,
    ]))
}

/// 位元組總和（模 256）。
pub fn sum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |acc, b| acc.wrapping_add(*b))
}

/// 位元組互斥或。
pub fn xor(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |acc, b| acc ^ b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Script;

    fn level(report: &[u8]) -> Option<u8> {
        (byte(report, 0)? == 2).then(|| byte(report, 1))?
    }

    #[test]
    fn old_and_unrelated_reports_are_not_the_answer() {
        let mut link = Script::new()
            .queued(&[2, 99])
            .expect(&[1, 5], &[&[7, 7], &[2, 50]]);
        assert_eq!(ask(&mut link, &[1, 5], 100, level), Ok(Some(50)));
        link.finished();
    }

    #[test]
    fn someone_elses_conversation_makes_the_answer_unusable() {
        // 發問前就有人的回覆進來
        let mut busy = Script::new().arriving(&[2, 40]);
        let got = ask_unlabelled(&mut busy, Pipe::Interrupt, &[1, 5], 100, level);
        assert_eq!(got, Ok(Unlabelled::Muddled));
        assert_eq!(busy.sent().len(), 0);
        // 兩份不同的回覆
        let mut two = Script::new().expect(&[1, 5], &[&[2, 40], &[2, 1]]);
        let got = ask_unlabelled(&mut two, Pipe::Interrupt, &[1, 5], 100, level);
        assert_eq!(got, Ok(Unlabelled::Muddled));
        // 重複的同一份回覆沒有歧義
        let mut same = Script::new().expect(&[1, 5], &[&[2, 40], &[2, 40]]);
        let got = ask_unlabelled(&mut same, Pipe::Interrupt, &[1, 5], 100, level);
        assert_eq!(got, Ok(Unlabelled::Answer(40)));
    }
}
