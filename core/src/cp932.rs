//! Python の `cp932` と同じ変換。`encoding_rs` の Shift_JIS（ブラウザの決まり）とは一部の文字で違うので、差を補う。

use std::collections::HashMap;
use std::sync::LazyLock;

use encoding_rs::{EncoderResult, DecoderResult, SHIFT_JIS};

/// NEC 選定 IBM 拡張文字（ED40〜EEFC）
fn nec_selected() -> &'static HashMap<char, [u8; 2]> {
    static MAP: LazyLock<HashMap<char, [u8; 2]>> = LazyLock::new(|| {
        let mut m = HashMap::new();
        for b in (0xed..=0xee).flat_map(|a| (0x40..=0xfc).map(move |b| [a, b])) {
            if let Some(c) = decode_strict(&b).and_then(|s| s.chars().next()) {
                m.entry(c).or_insert(b);
            }
        }
        m
    });
    &MAP
}

/// 1 文字を cp932 に。表せなければ None
fn encode_char(c: char, out: &mut Vec<u8>) -> bool {
    match c {
        '\u{0}'..='\u{80}' => {
            out.push(c as u8);
            return true;
        }
        // Python の cp932 に無いもの（encoding_rs は似た文字に置き換える）
        '\u{a5}' | '\u{203e}' => return false,
        // JIS の字形ちがい（U+FFE0 などと同じ番号に書く）
        '\u{a2}' | '\u{a3}' | '\u{ac}' | '\u{2016}' | '\u{2212}' | '\u{301c}' => {
            out.extend_from_slice(match c {
                '\u{a2}' => b"\x81\x91",
                '\u{a3}' => b"\x81\x92",
                '\u{ac}' => b"\x81\xca",
                '\u{2016}' => b"\x81\x61",
                '\u{2212}' => b"\x81\x7c",
                _ => b"\x81\x60",
            });
            return true;
        }
        // Python だけが持つ 1 バイトの私用領域
        '\u{f8f0}' => {
            out.push(0xa0);
            return true;
        }
        '\u{f8f1}'..='\u{f8f3}' => {
            out.push((c as u32 - 0xf8f1 + 0xfd) as u8);
            return true;
        }
        // 外字（U+E000〜U+E757 → F040〜F9FC）
        '\u{e000}'..='\u{e757}' => {
            let n = c as u32 - 0xe000;
            let t = n % 188;
            out.push((0xf0 + n / 188) as u8);
            out.push((t + if t < 63 { 0x40 } else { 0x41 }) as u8);
            return true;
        }
        _ => {}
    }
    let mut buf = [0u8; 8];
    let mut s = [0u8; 4];
    let mut enc = SHIFT_JIS.new_encoder();
    let (r, _, n) = enc.encode_from_utf8_without_replacement(c.encode_utf8(&mut s), &mut buf, true);
    if matches!(r, EncoderResult::InputEmpty) {
        // IBM 拡張文字は 2 か所にある。Python は NEC が選んだ方（ED40〜）に書く
        if n == 2 && (0xfa..=0xfc).contains(&buf[0]) {
            if let Some(b) = nec_selected().get(&c) {
                out.extend_from_slice(b);
                return true;
            }
        }
        out.extend_from_slice(&buf[..n]);
        return true;
    }
    false
}

/// `s.encode("cp932", errors="replace")`（表せない文字は `?`。落とさない）
pub fn encode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        if !encode_char(c, &mut out) {
            out.push(b'?');
        }
    }
    out
}

/// `b.decode("cp932")`。読めないバイトがあれば None
pub fn decode_strict(b: &[u8]) -> Option<String> {
    let (s, bad) = decode(b);
    (!bad).then_some(s)
}

pub fn decode_lossy(b: &[u8]) -> String {
    decode(b).0
}

fn decode(b: &[u8]) -> (String, bool) {
    let mut out = String::with_capacity(b.len() * 2);
    let mut bad = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match c {
            0..=0x80 => {
                out.push(c as char);
                i += 1;
            }
            0xa0 => {
                out.push('\u{f8f0}');
                i += 1;
            }
            0xa1..=0xdf => {
                out.push(char::from_u32(0xff61 + (c - 0xa1) as u32).unwrap());
                i += 1;
            }
            0xfd..=0xff => {
                out.push(char::from_u32(0xf8f1 + (c - 0xfd) as u32).unwrap());
                i += 1;
            }
            _ => {
                let mut one = [0u8; 8];
                let ok = b.get(i + 1).and_then(|_| {
                    let mut d = SHIFT_JIS.new_decoder_without_bom_handling();
                    let (r, _, n) = d.decode_to_utf8_without_replacement(&b[i..i + 2], &mut one, true);
                    matches!(r, DecoderResult::InputEmpty).then_some(n)
                });
                match ok {
                    Some(n) => {
                        out.push_str(std::str::from_utf8(&one[..n]).unwrap());
                        i += 2;
                    }
                    None => {
                        out.push('\u{fffd}');
                        bad = true;
                        i += 1;
                    }
                }
            }
        }
    }
    (out, bad)
}

/// 子プロセスの出力 1 行（cp932 → だめなら UTF-8 → それもだめなら読める所だけ）
pub fn decode_console(b: &[u8]) -> String {
    decode_strict(b).or_else(|| String::from_utf8(b.to_vec()).ok()).unwrap_or_else(|| decode_lossy(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 移行前の Python の全対応（encode 9,408 字・decode 9,800 通り）と突き合わせる
    #[test]
    fn pythonのcp932と全部同じ() {
        let raw = include_bytes!("../tests/golden/cp932.json.gz");
        let mut text = String::new();
        std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(&raw[..]), &mut text).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let mut ng = Vec::new();
        for cp in (0..0x10000u32).filter_map(char::from_u32) {
            let mut out = Vec::new();
            let got = encode_char(cp, &mut out).then(|| hex(&out));
            let want = v["enc"][(cp as u32).to_string()].as_str().map(str::to_string);
            if got != want {
                ng.push(format!("U+{:04X} {got:?} / Python {want:?}", cp as u32));
            }
        }
        for a in 0..=255u8 {
            for b in 0..=255u8 {
                let Some(want) = v["dec"][format!("{a:02x}{b:02x}")].as_str() else { continue };
                if decode_strict(&[a, b]).as_deref() != Some(want) {
                    ng.push(format!("{a:02x}{b:02x} {:?} / Python {want:?}", decode_strict(&[a, b])));
                }
            }
        }
        assert!(ng.is_empty(), "{} 件: {:?}", ng.len(), &ng[..ng.len().min(20)]);
    }
}
