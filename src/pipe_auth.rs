// SPDX-License-Identifier: MIT OR Apache-2.0
//! 制御パイプと出力ストリームの相互認証（nonce ハンドシェイク）。
//!
//! サービスは起動時に 32 バイトの秘密鍵を生成し、SYSTEM と Administrators
//! だけが読めるファイルへ書く。クライアントは SMB（管理者認証）でその鍵を読み、
//! 制御パイプで nonce を使った相互証明を行う。
//!
//! - クライアント → サービス: `MSGID_HELLO` に nonce と client proof
//! - サービス → クライアント: `MSGID_CHALLENGE` に server proof
//! - 出力ストリーム: 先頭 32 バイトにストリームごとのタグ
//!
//! 偽のパイプサーバは秘密鍵を持たないため、server proof とストリームタグを
//! 作れない。クライアントは server proof を検証するまで `SETTINGS` を送らない。

use sha2::{Digest, Sha256};

pub const SECRET_LEN: usize = 32;
pub const NONCE_LEN: usize = 32;
pub const PROOF_LEN: usize = 32;
pub const STREAM_TAG_LEN: usize = 32;
/// `MSGID_HELLO` のペイロード長（nonce + client proof）。
pub const HELLO_LEN: usize = NONCE_LEN + PROOF_LEN;

pub const STREAM_OUT: &[u8] = b"out";
pub const STREAM_ERR: &[u8] = b"err";

const CLIENT_TAG: &[u8] = b"psexec_rs client auth v1";
const SERVER_TAG: &[u8] = b"psexec_rs server auth v1";
const STREAM_TAG: &[u8] = b"psexec_rs stream auth v1";

/// 32 バイトの乱数（OS の乱数源）。
pub fn random_bytes() -> [u8; 32] {
    use rand::RngCore;
    let mut buf = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut buf);
    buf
}

/// サービスが生成する使い捨ての秘密鍵。
pub fn random_secret() -> zeroize::Zeroizing<[u8; SECRET_LEN]> {
    zeroize::Zeroizing::new(random_bytes())
}

fn tagged_proof(tag: &[u8], secret: &[u8; SECRET_LEN], nonce: &[u8; NONCE_LEN]) -> [u8; 32] {
    let mut h = Sha256::new();
    // タグは固定長ではないので長さを前置して区切りを曖昧にしない。
    h.update((tag.len() as u64).to_le_bytes());
    h.update(tag);
    h.update(secret);
    h.update(nonce);
    h.finalize().into()
}

/// クライアントがnonceと合わせて送る proof。サービスが秘密鍵を持つクライアントを認証する。
pub fn client_proof(secret: &[u8; SECRET_LEN], nonce: &[u8; NONCE_LEN]) -> [u8; PROOF_LEN] {
    tagged_proof(CLIENT_TAG, secret, nonce)
}

/// サービスが nonce に対して返す proof。クライアントが本物のサービスを認証する。
pub fn server_proof(secret: &[u8; SECRET_LEN], nonce: &[u8; NONCE_LEN]) -> [u8; PROOF_LEN] {
    tagged_proof(SERVER_TAG, secret, nonce)
}

/// `MSGID_HELLO` のペイロードを作る。
pub fn hello_payload(secret: &[u8; SECRET_LEN], nonce: &[u8; NONCE_LEN]) -> [u8; HELLO_LEN] {
    let mut out = [0u8; HELLO_LEN];
    out[..NONCE_LEN].copy_from_slice(nonce);
    out[NONCE_LEN..].copy_from_slice(&client_proof(secret, nonce));
    out
}

/// `MSGID_HELLO` のペイロードを検証し、nonce を返す。長さ・proof が不正なら `None`。
pub fn verify_hello(secret: &[u8; SECRET_LEN], payload: &[u8]) -> Option<[u8; NONCE_LEN]> {
    if payload.len() != HELLO_LEN {
        return None;
    }
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&payload[..NONCE_LEN]);
    let expected = client_proof(secret, &nonce);
    if !ct_eq(&payload[NONCE_LEN..], &expected) {
        return None;
    }
    Some(nonce)
}

/// `MSGID_CHALLENGE` のペイロードが期待する server proof か確認する。
pub fn verify_challenge(
    secret: &[u8; SECRET_LEN],
    nonce: &[u8; NONCE_LEN],
    payload: &[u8],
) -> bool {
    payload.len() == PROOF_LEN && ct_eq(payload, &server_proof(secret, nonce))
}

/// 出力ストリームの先頭に置くタグ。ストリームごとに別の値になる。
pub fn stream_tag(secret: &[u8; SECRET_LEN], stream: &[u8]) -> [u8; STREAM_TAG_LEN] {
    let mut h = Sha256::new();
    h.update((STREAM_TAG.len() as u64).to_le_bytes());
    h.update(STREAM_TAG);
    h.update((stream.len() as u64).to_le_bytes());
    h.update(stream);
    h.update(secret);
    h.finalize().into()
}

/// 一定時間で比較する（長さが違えば即 false）。
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= *x ^ *y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_round_trip_returns_nonce() {
        let secret = [7u8; SECRET_LEN];
        let nonce = [9u8; NONCE_LEN];
        let payload = hello_payload(&secret, &nonce);
        assert_eq!(payload.len(), HELLO_LEN);
        assert_eq!(verify_hello(&secret, &payload), Some(nonce));
    }

    #[test]
    fn wrong_secret_or_tampered_hello_is_rejected() {
        let secret = [7u8; SECRET_LEN];
        let other = [8u8; SECRET_LEN];
        let nonce = [9u8; NONCE_LEN];
        let payload = hello_payload(&secret, &nonce);
        assert!(verify_hello(&other, &payload).is_none());
        for i in 0..HELLO_LEN {
            let mut bad = payload;
            bad[i] ^= 1;
            assert!(
                verify_hello(&secret, &bad).is_none(),
                "tampered byte {i} must fail"
            );
        }
        assert!(verify_hello(&secret, &payload[..HELLO_LEN - 1]).is_none());
    }

    #[test]
    fn challenge_is_bound_to_secret_and_nonce() {
        let secret = [7u8; SECRET_LEN];
        let nonce = [9u8; NONCE_LEN];
        let proof = server_proof(&secret, &nonce);
        assert!(verify_challenge(&secret, &nonce, &proof));
        assert!(!verify_challenge(&[8u8; SECRET_LEN], &nonce, &proof));
        assert!(!verify_challenge(&secret, &[10u8; NONCE_LEN], &proof));
        let mut bad = proof;
        bad[0] ^= 1;
        assert!(!verify_challenge(&secret, &nonce, &bad));
        assert!(!verify_challenge(&secret, &nonce, &proof[..31]));
    }

    #[test]
    fn client_and_server_proofs_are_domain_separated() {
        let secret = [7u8; SECRET_LEN];
        let nonce = [9u8; NONCE_LEN];
        assert_ne!(client_proof(&secret, &nonce), server_proof(&secret, &nonce));
    }

    #[test]
    fn stream_tags_are_deterministic_and_distinct() {
        let secret = [7u8; SECRET_LEN];
        let out = stream_tag(&secret, STREAM_OUT);
        let err = stream_tag(&secret, STREAM_ERR);
        assert_eq!(out, stream_tag(&secret, STREAM_OUT));
        assert_ne!(out, err);
        assert_ne!(out, stream_tag(&[8u8; SECRET_LEN], STREAM_OUT));
    }

    #[test]
    fn ct_eq_checks_length_and_content() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
        assert!(ct_eq(b"", b""));
    }
}
