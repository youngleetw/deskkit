//! miIO 封包編解碼（UDP 54321）。
//!
//! 版面（big-endian）：
//! `magic:u16 | length:u16 | did:u64 | stamp:u32 | checksum:[u8;16] | payload`

use std::fmt;

use aes::Aes128;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use md5::{Digest, Md5};

/// 標頭長度。
pub const HEADER_LEN: usize = 32;
/// 接受的封包長度上限：一次最多讀六個屬性，正常回覆不到 1.5 KB。
pub const MAX_PACKET: usize = 8 * 1024;
const MAGIC: [u8; 2] = [0x21, 0x31];

/// 裝置的 128 位元對稱金鑰。`Debug` 不印出內容，也沒有 `Display` 與序列化，避免流進日誌或檔案。
#[derive(Clone, PartialEq, Eq)]
pub struct Token([u8; 16]);

impl Token {
    /// 由位元組建立。
    #[must_use]
    pub const fn new(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// 解析 32 個十六進位字元；格式不對時為 `None`。
    #[must_use]
    pub fn from_hex(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut out = [0u8; 16];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
        }
        Some(Self(out))
    }

    /// 只給 [`crate::store`] 加密存檔使用。
    pub(crate) fn to_hex(&self) -> String {
        self.0.iter().fold(String::with_capacity(32), |mut s, b| {
            use fmt::Write as _;
            let _ = write!(s, "{b:02x}");
            s
        })
    }

    fn key_iv(&self) -> ([u8; 16], [u8; 16]) {
        let key = md5(&[&self.0]);
        let iv = md5(&[&key, &self.0]);
        (key, iv)
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(***)")
    }
}

/// 封包不能用的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketError {
    /// 太短或太長
    BadSize,
    /// 不是 miIO 封包
    BadMagic,
    /// 長度欄位與實際長度不同
    BadLength,
    /// 校驗碼不符：幾乎都是金鑰錯誤或已被重設
    BadChecksum,
    /// 無法解密
    BadPadding,
}

fn md5(parts: &[&[u8]]) -> [u8; 16] {
    let mut hasher = Md5::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// 探索與握手封包：標頭之外全為 0xFF。
#[must_use]
pub fn hello() -> [u8; HEADER_LEN] {
    let mut packet = [0xFF; HEADER_LEN];
    packet[..4].copy_from_slice(&[0x21, 0x31, 0x00, 0x20]);
    packet
}

/// 握手的回覆。裝置在回覆中附的金鑰一律不讀（這裡不做配網）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelloReply {
    /// 裝置編號
    pub did: u64,
    /// 裝置的時間戳（開機秒數）
    pub stamp: u32,
}

struct Header {
    did: u64,
    stamp: u32,
    tail: [u8; 16],
}

fn header(data: &[u8]) -> Result<Header, PacketError> {
    if data.len() > MAX_PACKET {
        return Err(PacketError::BadSize);
    }
    let (head, _) = data
        .split_first_chunk::<HEADER_LEN>()
        .ok_or(PacketError::BadSize)?;
    if head[..2] != MAGIC {
        return Err(PacketError::BadMagic);
    }
    if usize::from(u16::from_be_bytes([head[2], head[3]])) != data.len() {
        return Err(PacketError::BadLength);
    }
    let mut did = [0u8; 8];
    did.copy_from_slice(&head[4..12]);
    let mut stamp = [0u8; 4];
    stamp.copy_from_slice(&head[12..16]);
    let mut tail = [0u8; 16];
    tail.copy_from_slice(&head[16..]);
    Ok(Header {
        did: u64::from_be_bytes(did),
        stamp: u32::from_be_bytes(stamp),
        tail,
    })
}

/// 解析握手的回覆。
///
/// # Errors
/// 不是長度剛好的 miIO 回覆，或是自己送出的廣播。
pub fn parse_hello_reply(data: &[u8]) -> Result<HelloReply, PacketError> {
    let head = header(data)?;
    // 自己的廣播可能被送回來；它的編號全為 F，不是裝置
    if data.len() != HEADER_LEN || head.did == u64::MAX {
        return Err(PacketError::BadLength);
    }
    Ok(HelloReply {
        did: head.did,
        stamp: head.stamp,
    })
}

/// 加密並組成封包。
///
/// # Errors
/// 內容太長時回傳 [`PacketError::BadSize`]。
pub fn encode(did: u64, stamp: u32, token: &Token, plain: &[u8]) -> Result<Vec<u8>, PacketError> {
    if plain.len() > MAX_PACKET - HEADER_LEN - 16 {
        return Err(PacketError::BadSize);
    }
    let (key, iv) = token.key_iv();
    let body =
        cbc::Encryptor::<Aes128>::new(&key.into(), &iv.into()).encrypt_padded_vec::<Pkcs7>(plain);
    let total = u16::try_from(HEADER_LEN + body.len()).map_err(|_| PacketError::BadSize)?;
    let mut out = Vec::with_capacity(usize::from(total));
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&did.to_be_bytes());
    out.extend_from_slice(&stamp.to_be_bytes());
    let sum = md5(&[&out, &token.0, &body]);
    out.extend_from_slice(&sum);
    out.extend_from_slice(&body);
    Ok(out)
}

/// 解開的封包。
#[derive(Clone, PartialEq, Eq)]
pub struct Message {
    /// 裝置編號
    pub did: u64,
    /// 裝置的時間戳
    pub stamp: u32,
    /// 去除結尾 NUL 的內容
    pub plain: Vec<u8>,
}

/// 檢查並解密封包。
///
/// # Errors
/// 長度、標記、校驗碼或填充不正確。
pub fn decode(data: &[u8], token: &Token) -> Result<Message, PacketError> {
    let head = header(data)?;
    let body = data.get(HEADER_LEN..).unwrap_or_default();
    let signed = data.get(..16).unwrap_or_default();
    if md5(&[signed, &token.0, body]) != head.tail {
        return Err(PacketError::BadChecksum);
    }
    let (key, iv) = token.key_iv();
    let mut plain = cbc::Decryptor::<Aes128>::new(&key.into(), &iv.into())
        .decrypt_padded_vec::<Pkcs7>(body)
        .map_err(|_| PacketError::BadPadding)?;
    while plain.last() == Some(&0) {
        plain.pop();
    }
    Ok(Message {
        did: head.did,
        stamp: head.stamp,
        plain,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token() -> Token {
        Token::from_hex("00112233445566778899aabbccddeeff").unwrap()
    }

    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write;
        bytes.iter().fold(String::new(), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
    }

    #[test]
    fn round_trips_and_strips_the_trailing_nul() {
        let packet = encode(0x1234_5678, 42, &token(), b"{\"id\":1}\0").unwrap();
        let message = decode(&packet, &token()).unwrap();
        assert_eq!((message.did, message.stamp), (0x1234_5678, 42));
        assert_eq!(message.plain, b"{\"id\":1}");
    }

    #[test]
    fn wrong_tokens_and_changed_bytes_are_rejected() {
        let packet = encode(1, 2, &token(), b"{}").unwrap();
        assert!(matches!(
            decode(&packet, &Token::new([7; 16])),
            Err(PacketError::BadChecksum)
        ));
        // 改動任何一個位元組都不能通過
        for i in 0..packet.len() {
            let mut bad = packet.clone();
            bad[i] ^= 1;
            assert!(decode(&bad, &token()).is_err(), "位元組 {i}");
        }
    }

    #[test]
    fn malformed_packets_never_pass_or_panic() {
        for n in 0..200 {
            assert!(decode(&vec![0x21; n], &token()).is_err());
            assert!(parse_hello_reply(&vec![0xFF; n]).is_err());
        }
        assert!(parse_hello_reply(&hello()).is_err(), "自己的廣播不是裝置");
        let packet = encode(1, 2, &token(), &[b'a'; 100]).unwrap();
        for n in 0..packet.len() {
            assert!(decode(&packet[..n], &token()).is_err(), "截斷到 {n}");
        }
        // 只有標頭、校驗碼正確但沒有內容
        let mut empty = Vec::from(&hello()[..]);
        empty[4..16].fill(0);
        let sum = md5(&[&empty[..16], &token().0, &[]]);
        empty[16..].copy_from_slice(&sum);
        assert!(matches!(
            decode(&empty, &token()),
            Err(PacketError::BadPadding)
        ));
        // 長度欄位說謊
        let mut lie = packet.clone();
        lie[2..4].copy_from_slice(&u16::MAX.to_be_bytes());
        assert!(matches!(
            decode(&lie, &token()),
            Err(PacketError::BadLength)
        ));
    }

    #[test]
    fn oversized_content_is_refused_both_ways() {
        assert!(matches!(
            encode(1, 1, &token(), &vec![b'a'; MAX_PACKET]),
            Err(PacketError::BadSize)
        ));
        assert!(matches!(
            decode(&vec![0x21; MAX_PACKET + 1], &token()),
            Err(PacketError::BadSize)
        ));
    }

    #[test]
    fn token_text_is_checked_and_never_printed() {
        assert!(Token::from_hex("zz").is_none());
        assert!(Token::from_hex("＋0112233445566778899aabbccddee").is_none());
        assert_eq!(format!("{:?}", token()), "Token(***)");
    }

    /// 以 `OpenSSL` 與 .NET 各自獨立算出的封包。
    #[test]
    fn matches_independent_implementations() {
        let plain = b"{\"id\":1,\"method\":\"miIO.info\",\"params\":[]}\0";
        let openssl = Token::from_hex("b1946ac92492d2347c6235b4d2611184").unwrap();
        assert_eq!(
            hex(&encode(0x0123_4567, 0x100, &openssl, plain).unwrap()),
            "21310050000000000123456700000100ec8b6decbb8690af317df94a67c929c5\
             38614225325216e5ee136af02559c47bf4a77e13025bfba6ad2cb47d01a744b9\
             fc6ce93f5749f0f7fccba386df60e738"
        );
        assert_eq!(
            hex(&encode(0x0123_4567, 0x1000, &token(), plain).unwrap()),
            "21310050000000000123456700001000709422321988775558646cd5367fb8e8a5516ec6151955dc2bb2d43e7c84c18352a39a7f22fd2903d282a5783c6d56acd8b5de0116c0ebf35983dd023f849c97"
        );
    }
}
