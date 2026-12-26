//! 使用者剛輸入的秘密（API 金鑰）：印出來時只有代稱，用完就把記憶體清成零。
#![forbid(unsafe_code)]

/// 只在輸入欄、宿主與連結層之間傳遞；不能序列化，也不會出現在記錄或當機報告。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretText(String);

impl SecretText {
    /// 接手一段文字；原本的字串不會留下副本。
    #[must_use]
    pub const fn new(text: String) -> Self {
        Self(text)
    }

    /// 內容。只在送出請求與加密保存時使用。
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// 沒有內容（只有空白也算）。
    #[must_use]
    pub fn is_blank(&self) -> bool {
        self.0.trim().is_empty()
    }
}

impl std::fmt::Debug for SecretText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretText")
    }
}

impl Drop for SecretText {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.fill(0);
        // 避免最佳化把清零當成沒有用的寫入
        std::hint::black_box(&bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_never_printed() {
        let secret = SecretText::new("sk-very-secret".to_string());
        assert_eq!(
            format!("{secret:?} {:?}", Some(&secret)),
            "SecretText Some(SecretText)"
        );
        assert_eq!(secret.expose(), "sk-very-secret");
        assert!(!secret.is_blank() && SecretText::new("  ".to_string()).is_blank());
    }
}
