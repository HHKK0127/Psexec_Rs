// SPDX-License-Identifier: MIT OR Apache-2.0
//! CP932 固定の符号化統合テスト。コンソール CP を明示するので CI のロケールに依存しない。
#![cfg(windows)]

use psexec_rs::encoding::EncMode;
use psexec_rs::terminal::ChildEncoder;

const CP932: u32 = 932;
const UTF8: u32 = 65001;

fn enc(mode: EncMode, console_cp: u32) -> ChildEncoder {
    ChildEncoder::with_console_cp(mode, console_cp, CP932)
}

fn convert(mode: EncMode, console_cp: u32, input: &[u8]) -> Vec<u8> {
    let mut e = enc(mode, console_cp);
    let mut out = Vec::new();
    e.push(input, &mut out);
    e.finish(&mut out);
    out
}

/// CP932 の「あ」= 82 A0、「日」= 93 FA、「ソ」= 83 5C、「表」= 95 5C。
const A: [u8; 2] = [0x82, 0xA0];
const HI: [u8; 2] = [0x93, 0xFA];
const SO: [u8; 2] = [0x83, 0x5C];
const HYO: [u8; 2] = [0x95, 0x5C];

#[test]
fn cp932_input_on_cp932_console_is_byte_identical() {
    let input = [A, HI, SO, HYO].concat();
    assert_eq!(convert(EncMode::Auto, CP932, &input), input);
}

#[test]
fn utf8_input_on_cp932_console_is_reencoded() {
    let mut input = "あ".as_bytes().to_vec();
    input.extend_from_slice("日".as_bytes());
    assert_eq!(convert(EncMode::Auto, CP932, &input), [A, HI].concat());
}

#[test]
fn utf8_then_cp932_keeps_the_cp932_part_readable() {
    let mut input = "あ".as_bytes().to_vec();
    input.extend_from_slice(&HI);
    let out = convert(EncMode::Auto, CP932, &input);
    assert_eq!(out, [A, HI].concat(), "got {:02X?}", out);
    assert!(
        !out.contains(&b'?'),
        "CP932 部分が '?' に潰れている: {:02X?}",
        out
    );
}

#[test]
fn utf8_stays_converted_after_the_switch_point() {
    let input = "あいうえお".as_bytes();
    let out = convert(EncMode::Auto, CP932, input);
    assert_eq!(
        out,
        vec![0x82, 0xA0, 0x82, 0xA2, 0x82, 0xA4, 0x82, 0xA6, 0x82, 0xA8]
    );
}

#[test]
fn cp932_trail_byte_0x5c_is_not_ascii_backslash() {
    let input = [SO, HYO].concat();
    let out = convert(EncMode::Auto, CP932, &input);
    assert_eq!(out, input);
    assert_eq!(out.len(), 4);
}

#[test]
fn cp932_lead_split_across_chunks_is_held() {
    let mut e = enc(EncMode::Auto, CP932);
    let mut out = Vec::new();
    for b in HI {
        e.push(&[b], &mut out);
    }
    e.finish(&mut out);
    assert_eq!(out, HI);
    assert_eq!(e.state_name(), "raw");
}

#[test]
fn utf8_sequence_split_across_chunks_is_held() {
    let utf8 = "あ".as_bytes();
    let mut e = enc(EncMode::Auto, CP932);
    let mut out = Vec::new();
    e.push(&utf8[..2], &mut out);
    assert!(out.is_empty(), "未完シーケンスは保留されること");
    e.push(&utf8[2..], &mut out);
    assert_eq!(e.state_name(), "utf8");
    e.finish(&mut out);
    assert_eq!(out, A);
}

#[test]
fn utf8_bom_is_stripped_before_conversion() {
    let mut input = vec![0xEF, 0xBB, 0xBF];
    input.extend_from_slice("日本".as_bytes());
    assert_eq!(
        convert(EncMode::Auto, CP932, &input),
        vec![0x93, 0xFA, 0x96, 0x7B]
    );
}

#[test]
fn ascii_only_is_passthrough() {
    let input = b"hello\r\nworld";
    assert_eq!(convert(EncMode::Auto, CP932, input), input);
}

#[test]
fn cp932_input_on_utf8_console_becomes_utf8() {
    let out = convert(EncMode::Cp932, UTF8, &HI);
    assert_eq!(out, "日".as_bytes());
}

#[test]
fn utf8_input_on_utf8_console_is_passthrough() {
    let input = "日本語".as_bytes();
    assert_eq!(convert(EncMode::Auto, UTF8, input), input);
}

#[test]
fn raw_ignores_console_cp() {
    let input = [0x00, 0x93, 0xFA, 0xFF, 0x5C];
    assert_eq!(convert(EncMode::Raw, CP932, &input), input);
}

#[test]
fn large_cp932_volume_is_lossless() {
    let unit = [A, HI, SO, HYO].concat();
    let mut input = Vec::new();
    for _ in 0..2000 {
        input.extend_from_slice(&unit);
    }
    let out = convert(EncMode::Auto, CP932, &input);
    assert_eq!(out, input);
}

#[test]
fn undecided_ascii_volume_settles_to_passthrough() {
    let input = vec![b'a'; 64 * 1024 + 1];
    let mut e = enc(EncMode::Auto, CP932);
    let mut out = Vec::new();
    e.push(&input, &mut out);
    assert_eq!(e.state_name(), "raw");
    e.finish(&mut out);
    assert_eq!(out, input);
}
