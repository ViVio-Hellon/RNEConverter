//! SymNavi が保存したタブ区切り / CSV テキスト（Shift-JIS）を、後段の TSV（UTF-8、1 行目が列名）にする。
//!
//! SymNavi のオプションで「表題」「脚注」を出す設定だと、表の前後に 1 列だけの行が付くので除く。

use std::path::Path;

use crate::cp932;
use crate::error::{Error, OnPath, Result};
use crate::pyfmt::strip;

const LOG: &str = "app.extract.symnavi";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Enc {
    Cp932,
    Utf8,
}

/// 引用符つきの CSV を行に分ける（Python の `csv.reader` の既定と同じ読み方）
pub fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let (mut row, mut cell) = (Vec::new(), String::new());
    let (mut quoted, mut any) = (false, false);
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if quoted {
            if c == '"' {
                if it.peek() == Some(&'"') {
                    cell.push('"');
                    it.next();
                } else {
                    quoted = false;
                }
            } else {
                cell.push(c);
            }
            continue;
        }
        match c {
            '"' if cell.is_empty() => {
                quoted = true;
                any = true;
            }
            ',' => {
                row.push(std::mem::take(&mut cell));
                any = true;
            }
            '\r' | '\n' => {
                if c == '\r' && it.peek() == Some(&'\n') {
                    it.next();
                }
                if any || !cell.is_empty() {
                    row.push(std::mem::take(&mut cell));
                }
                rows.push(std::mem::take(&mut row));
                any = false;
            }
            c => cell.push(c),
        }
    }
    if any || !cell.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

pub fn clean(s: &str) -> String {
    s.replace(['\t', '\r', '\n'], " ")
}

pub fn write_tsv(dst: &Path, rows: &[Vec<String>]) -> Result<()> {
    let mut out = String::new();
    for r in rows {
        for (i, c) in r.iter().enumerate() {
            if i > 0 {
                out.push('\t');
            }
            out.push_str(&clean(c));
        }
        out.push('\n');
    }
    std::fs::write(dst, out).on(dst)
}

/// 戻り値は (データ行数, 列数)
pub fn text_to_tsv(src: &Path, dst: &Path, csv: bool, enc: Enc) -> Result<(usize, usize)> {
    let raw = std::fs::read(src).on(src)?;
    let name = src.file_name().unwrap_or_default().to_string_lossy();
    if raw[..raw.len().min(4096)].contains(&0) {
        let head: String = raw.iter().take(8).map(|b| format!("{b:02x}")).collect();
        return Err(Error::extract(format!("SymNavi の結果がテキストではありません（{name}、先頭 {head}）"), "TSV-001"));
    }
    let text = match raw.strip_prefix(b"\xef\xbb\xbf") {
        Some(rest) => String::from_utf8_lossy(rest).into_owned(),
        None if enc == Enc::Utf8 => String::from_utf8_lossy(&raw).into_owned(),
        None => cp932::decode_lossy(&raw),
    };
    let mut rows: Vec<Vec<String>> = if csv {
        parse_csv(&text)
    } else {
        text.split(['\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}', '\u{2029}'])
            .map(|l| l.split('\t').map(str::to_string).collect())
            .collect()
    };
    rows.retain(|r| r.iter().any(|c| !strip(c).is_empty()));
    if rows.is_empty() {
        return Err(Error::extract(format!("SymNavi の保存結果が空です: {}", src.display()), "TSV-001"));
    }
    let width = rows.iter().take(50).map(Vec::len).max().unwrap_or(0);
    let head = rows.iter().position(|r| r.len() == width).unwrap_or(0);
    if head > 0 {
        let skipped: Vec<String> = rows[..head].iter().map(|r| r.join(" ").chars().take(60).collect()).collect();
        log::info!(target: LOG, "表の前の {head} 行を読み飛ばしました（表題とみなす）: {skipped:?}");
    }
    let mut body = rows.split_off(head);
    let mut tail = 0;
    while width > 1 && body.len() > 1 && body.last().is_some_and(|r| r.len() == 1) {
        body.pop();
        tail += 1;
    }
    if tail > 0 {
        log::info!(target: LOG, "表の後ろの {tail} 行を読み飛ばしました（脚注とみなす）");
    }
    write_tsv(dst, &body)?;
    Ok((body.len() - 1, width))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(data: &[u8], csv: bool) -> (Result<(usize, usize)>, String) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let d = std::env::temp_dir().join(format!("rne_text_{}_{n}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("in"), data).unwrap();
        let r = text_to_tsv(&d.join("in"), &d.join("out"), csv, Enc::Cp932);
        let out = std::fs::read_to_string(d.join("out")).unwrap_or_default();
        std::fs::remove_dir_all(&d).unwrap();
        (r, out)
    }

    #[test]
    fn 表題と脚注は除く() {
        let (r, out) = run(&cp932::encode("仕掛一覧\r\n\r\nﾛｯﾄ\t数\r\nA1\t10\r\nA2\t20\r\n以上\r\n"), false);
        assert_eq!(r.unwrap(), (2, 2));
        assert_eq!(out, "ﾛｯﾄ\t数\nA1\t10\nA2\t20\n");
    }

    #[test]
    fn 引用符つきのcsv() {
        let (r, out) = run(&cp932::encode("a,b\r\n\"x,\"\"y\"\"\",\"1\r\n2\"\r\n"), true);
        assert_eq!(r.unwrap(), (1, 2));
        assert_eq!(out, "a\tb\nx,\"y\"\t1  2\n");
    }

    #[test]
    fn 空と文字でないものは失敗() {
        assert_eq!(run(b"\r\n \r\n", false).0.unwrap_err().code, "TSV-001");
        let e = run(b"\xd0\xcf\x11\xe0\x00\x00abc", false).0.unwrap_err();
        assert!(e.message.contains("テキストではありません") && e.message.contains("d0cf11e0"));
    }
}
