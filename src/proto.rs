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
        if body.len() < 8 + len {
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
}
