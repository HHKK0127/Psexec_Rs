//! 制御パイプのメッセージフレーミング（REM 形式）。
//!
//! 1 メッセージ = `msg_id(2)` + 本文。本文は `process_id(4)` + `payload_len(4)` + `payload`。
//! `MSGID_SETTINGS` のみ 4 バイトの鍵と本文全体の XOR を持つ。XOR は平文文字列の
//! 一致を避けるための難読化で、暗号化ではない（秘匿性はパイプの DACL と接続元 SID
//! 検証で担保する）。client と agent は同一バイナリで外部との互換を約束しないため、
//! magic やプロトコル版数は持たない。本文長は宣言長との厳密一致を要求し、余剰バイトは
//! `DecodeError::Malformed` として拒否する。

pub const MSGID_SETTINGS: u16 = 1;
pub const MSGID_RESP_SEND_FILES: u16 = 2;
pub const MSGID_SENT_FILES: u16 = 3;
pub const MSGID_OK: u16 = 4;
pub const MSGID_START_APP: u16 = 5;
pub const MSGID_FAILED: u16 = 6;
pub const MSGID_EXIT_CODE: u16 = 7;
pub const MSGID_STOP: u16 = 8;
pub const MSGID_STARTED: u16 = 9;
pub const MSGID_WARNING: u16 = 10;
/// 助言（`[info]` で stderr に出す）。終了コードは変えない。
pub const MSGID_INFO: u16 = 11;
/// 認証ハンドシェイクのクライアント nonce + client proof。
pub const MSGID_HELLO: u16 = 12;
/// 認証ハンドシェイクの server proof。
pub const MSGID_CHALLENGE: u16 = 13;

const HEADER_FIXED: usize = 2 + 4 + 4; // msg_id + process_id + payload_len
pub const MAX_PAYLOAD: usize = 1 << 20;
/// 1 メッセージの最大ワイヤ長（msg_id 2 + key 4 + process_id/len 8 + payload）。
pub const MAX_MESSAGE_LEN: usize = 2 + 4 + 8 + MAX_PAYLOAD;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    Malformed,
    TooLarge,
}

/// 本文全体に 4 バイト単位の XOR をかけ、末尾の端数も処理する。
fn xor_in_place(buf: &mut [u8], mut key: u32) {
    let mut i = 0;
    while i + 4 <= buf.len() {
        let dw = u32::from_le_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]) ^ key;
        buf[i..i + 4].copy_from_slice(&dw.to_le_bytes());
        key = key.wrapping_add(3);
        i += 4;
    }
    let rem = buf.len() - i;
    if rem > 0 {
        let mut tail = [0u8; 4];
        tail[..rem].copy_from_slice(&buf[i..]);
        let enc = (u32::from_le_bytes(tail) ^ key).to_le_bytes();
        buf[i..].copy_from_slice(&enc[..rem]);
    }
}

#[derive(Debug, Clone)]
pub struct RemMsg {
    pub msg_id: u16,
    pub process_id: u32,
    payload: Vec<u8>,
}

impl RemMsg {
    pub fn new(msg_id: u16, process_id: u32) -> Self {
        Self {
            msg_id,
            process_id,
            payload: Vec::new(),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut body = Vec::with_capacity(HEADER_FIXED + self.payload.len());
        body.extend_from_slice(&self.process_id.to_le_bytes());
        body.extend_from_slice(&(self.payload.len() as u32).to_le_bytes());
        body.extend_from_slice(&self.payload);

        let mut out = Vec::with_capacity(2 + 4 + body.len());
        out.extend_from_slice(&self.msg_id.to_le_bytes());

        if self.msg_id == MSGID_SETTINGS {
            let key: u32 = rand::random();
            out.extend_from_slice(&key.to_le_bytes());
            xor_in_place(&mut body, key);
        }
        out.extend_from_slice(&body);
        out
    }

    pub fn decode(buf: &[u8]) -> std::result::Result<Self, DecodeError> {
        if buf.len() < 2 {
            return Err(DecodeError::Malformed);
        }
        let msg_id = u16::from_le_bytes([buf[0], buf[1]]);
        let mut off = 2;

        let key = if msg_id == MSGID_SETTINGS {
            if buf.len() < off + 4 {
                return Err(DecodeError::Malformed);
            }
            let k = u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
            off += 4;
            Some(k)
        } else {
            None
        };

        let mut body = buf[off..].to_vec();
        if let Some(k) = key {
            xor_in_place(&mut body, k);
        }

        if body.len() < 8 {
            return Err(DecodeError::Malformed);
        }
        let process_id = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
        let len = u32::from_le_bytes([body[4], body[5], body[6], body[7]]) as usize;
        if len > MAX_PAYLOAD {
            return Err(DecodeError::TooLarge);
        }
        // encode は常に宣言長ちょうどの本文を出力する。末尾の余剰バイトは受け付けない。
        if body.len() != 8 + len {
            return Err(DecodeError::Malformed);
        }

        Ok(Self {
            msg_id,
            process_id,
            payload: body[8..8 + len].to_vec(),
        })
    }

    pub fn writer(&mut self) -> Writer<'_> {
        Writer {
            buf: &mut self.payload,
        }
    }

    pub fn reader(&self) -> Reader<'_> {
        Reader {
            buf: &self.payload,
            pos: 0,
        }
    }

    /// 本文の生バイト列。`MSGID_HELLO` / `MSGID_CHALLENGE` のバイナリ検証に使う。
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }
}

pub struct Writer<'a> {
    buf: &'a mut Vec<u8>,
}

impl Writer<'_> {
    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn bool(&mut self, v: bool) {
        self.buf.push(v as u8);
    }
    pub fn str(&mut self, s: &str) {
        let b = s.as_bytes();
        self.u32(b.len() as u32);
        self.buf.extend_from_slice(b);
    }
    /// 長さ前置なしの生バイト列。
    pub fn raw(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }
}

pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let end = self.pos.checked_add(n)?;
        if end > self.buf.len() {
            return None;
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Some(s)
    }
    pub fn u32(&mut self) -> Option<u32> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    pub fn u64(&mut self) -> Option<u64> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Some(u64::from_le_bytes(a))
    }
    pub fn bool(&mut self) -> Option<bool> {
        Some(self.take(1)?[0] != 0)
    }
    pub fn str(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        let b = self.take(n)?;
        Some(String::from_utf8_lossy(b).into_owned())
    }
    /// 生バイト列を `n` バイト読む。
    pub fn raw(&mut self, n: usize) -> Option<&[u8]> {
        self.take(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_malformed(buf: &[u8]) {
        assert!(matches!(RemMsg::decode(buf), Err(DecodeError::Malformed)));
    }

    #[test]
    fn round_trip_plain_message_preserves_fields_and_payload() {
        let mut m = RemMsg::new(MSGID_STARTED, 0x1234_5678);
        {
            let mut w = m.writer();
            w.u32(42);
            w.u64(0x0102_0304_0506_0708);
            w.bool(true);
            w.str("hello");
        }
        let wire = m.encode();
        assert_eq!(wire.len(), 2 + 4 + 4 + 4 + 8 + 1 + 4 + 5);
        assert_eq!(&wire[..2], &MSGID_STARTED.to_le_bytes());

        let d = RemMsg::decode(&wire).unwrap();
        assert_eq!(d.msg_id, MSGID_STARTED);
        assert_eq!(d.process_id, 0x1234_5678);
        let mut r = d.reader();
        assert_eq!(r.u32(), Some(42));
        assert_eq!(r.u64(), Some(0x0102_0304_0506_0708));
        assert_eq!(r.bool(), Some(true));
        assert_eq!(r.str().as_deref(), Some("hello"));
    }

    #[test]
    fn round_trip_hello_and_challenge_preserve_binary_payload() {
        for msg_id in [MSGID_HELLO, MSGID_CHALLENGE] {
            let payload: Vec<u8> = (0..64).map(|i| i as u8).collect();
            let mut m = RemMsg::new(msg_id, 0);
            m.writer().raw(&payload);
            let wire = m.encode();
            assert_eq!(&wire[..2], &msg_id.to_le_bytes());
            let d = RemMsg::decode(&wire).unwrap();
            assert_eq!(d.msg_id, msg_id);
            assert_eq!(d.payload(), payload.as_slice());
            let mut r = d.reader();
            assert_eq!(r.raw(payload.len()), Some(payload.as_slice()));
            assert_eq!(r.raw(1), None);
        }
    }

    #[test]
    fn round_trip_settings_message_uses_xor() {
        let mut m = RemMsg::new(MSGID_SETTINGS, 7);
        m.writer().str("payload");
        let wire = m.encode();
        assert_eq!(wire.len(), 2 + 4 + 4 + 4 + 4 + 7);
        assert_eq!(&wire[..2], &MSGID_SETTINGS.to_le_bytes());

        let d = RemMsg::decode(&wire).unwrap();
        assert_eq!(d.msg_id, MSGID_SETTINGS);
        assert_eq!(d.process_id, 7);
        assert_eq!(d.reader().str().as_deref(), Some("payload"));

        // 鍵 4 バイトの後ろの本文は平文と一致しない（XOR がかかっている）。
        let mut plain = Vec::new();
        plain.extend_from_slice(&7u32.to_le_bytes());
        plain.extend_from_slice(&11u32.to_le_bytes());
        plain.extend_from_slice(&4u32.to_le_bytes());
        plain.extend_from_slice(b"payload");
        assert_ne!(&wire[6..], plain.as_slice());
    }

    #[test]
    fn max_payload_boundary_is_accepted() {
        for msg_id in [MSGID_STARTED, MSGID_SETTINGS] {
            let mut m = RemMsg::new(msg_id, 1);
            m.writer().str(&"x".repeat(MAX_PAYLOAD - 4));
            let wire = m.encode();
            if msg_id == MSGID_SETTINGS {
                assert_eq!(wire.len(), MAX_MESSAGE_LEN);
            }
            let d = RemMsg::decode(&wire).unwrap();
            assert_eq!(d.msg_id, msg_id);
            assert_eq!(d.reader().str().unwrap().len(), MAX_PAYLOAD - 4);
        }
    }

    #[test]
    fn payload_over_max_payload_is_too_large() {
        for msg_id in [MSGID_STARTED, MSGID_SETTINGS] {
            let mut m = RemMsg::new(msg_id, 1);
            m.writer().str(&"x".repeat(MAX_PAYLOAD - 3));
            let wire = m.encode();
            assert!(matches!(RemMsg::decode(&wire), Err(DecodeError::TooLarge)));
        }
    }

    #[test]
    fn truncated_headers_are_malformed() {
        assert_malformed(&[]);
        assert_malformed(&[MSGID_STARTED as u8]);

        // SETTINGS は msg_id(2) + key(4) が必要。
        for n in 2..6 {
            let mut buf = MSGID_SETTINGS.to_le_bytes().to_vec();
            buf.resize(n, 0);
            assert_malformed(&buf);
        }

        // 本文は process_id(4) + payload_len(4) が必要。
        let empty_plain = RemMsg::new(MSGID_STARTED, 0).encode();
        let empty_settings = RemMsg::new(MSGID_SETTINGS, 0).encode();
        for n in 2..empty_plain.len() {
            assert_malformed(&empty_plain[..n]);
        }
        for n in 6..empty_settings.len() {
            assert_malformed(&empty_settings[..n]);
        }
    }

    #[test]
    fn declared_length_beyond_body_is_malformed() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&MSGID_STARTED.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&5u32.to_le_bytes());
        buf.extend_from_slice(&[0u8; 4]);
        assert_malformed(&buf);
    }

    #[test]
    fn trailing_bytes_after_payload_are_malformed() {
        for msg_id in [MSGID_STARTED, MSGID_SETTINGS] {
            let mut m = RemMsg::new(msg_id, 9);
            m.writer().str("abc");
            let mut wire = m.encode();
            wire.push(0);
            assert!(
                matches!(RemMsg::decode(&wire), Err(DecodeError::Malformed)),
                "msg_id={msg_id}"
            );
        }
    }

    #[test]
    fn invalid_utf8_in_str_payload_is_decoded_lossily() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&2u32.to_le_bytes());
        payload.extend_from_slice(&[0xff, 0xfe]);
        let mut wire = Vec::new();
        wire.extend_from_slice(&MSGID_STARTED.to_le_bytes());
        wire.extend_from_slice(&5u32.to_le_bytes());
        wire.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        wire.extend_from_slice(&payload);

        let d = RemMsg::decode(&wire).unwrap();
        assert_eq!(d.reader().str().as_deref(), Some("\u{fffd}\u{fffd}"));
    }

    #[test]
    fn decode_handles_arbitrary_bytes_without_panicking() {
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..2000 {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let len = (seed as usize) % 64;
            let mut buf = Vec::with_capacity(len);
            let mut x = seed;
            for _ in 0..len {
                x = x
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                buf.push((x >> 32) as u8);
            }
            if let Ok(m) = RemMsg::decode(&buf) {
                // デコードできた入力は、再エンコードして同じ内容に戻る。
                let wire = m.encode();
                let d = RemMsg::decode(&wire).unwrap();
                assert_eq!(d.msg_id, m.msg_id);
                assert_eq!(d.process_id, m.process_id);
                assert_eq!(d.payload, m.payload);
            }
        }
    }

    #[test]
    fn reader_returns_none_past_end() {
        let m = RemMsg::new(MSGID_STARTED, 0);
        let mut r = m.reader();
        assert_eq!(r.u32(), None);
        assert_eq!(r.u64(), None);
        assert_eq!(r.bool(), None);
        assert_eq!(r.str(), None);
    }
}
