//! 取り出した TSV（UTF-8、1 行目が列名）を読む。
//!
//! 旧 VBA は Page1 シートの 1 行目を列名、2 行目以降をデータとして扱っていた。
//! 同じ前提で、列名の改行・前後空白を除去する。

use std::collections::HashMap;
use std::path::Path;

use crate::error::{Error, Kind, OnPath, Result};
use crate::pyfmt::strip;

const LOG: &str = "app.transform.tsv_reader";

fn fold(s: &str) -> String {
    caseless::default_case_fold_str(s)
}

/// 列名の重複を `_2` `_3` … を付けて解く。SQLite は英字の大文字・小文字を区別しないので、それも重複とみなす
/// （例: `BOX番号` と `Box番号`）。止めずに出力し、どの列を変えたかをログに残す。
pub fn unique_columns(names: Vec<String>) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::with_capacity(names.len());
    for n in names {
        let key = fold(&n);
        let Some(&first) = seen.get(&key) else {
            seen.insert(key, 1);
            out.push(n);
            continue;
        };
        let (k, cand) = (first + 1..)
            .map(|k| (k, format!("{n}_{k}")))
            .find(|(_, c)| !seen.contains_key(&fold(c)))
            .expect("無限に続く");
        seen.insert(key, k);
        seen.insert(fold(&cand), 1);
        log::warn!(target: LOG, "列名が重なるため変えました: {n} → {cand}");
        out.push(cand);
    }
    out
}

pub type Table = (Vec<String>, Vec<Vec<String>>);

/// 列名と行を返す。短い行は空文字で埋め、長い行は切り詰める
pub fn read_tsv(path: &Path) -> Result<Table> {
    let raw = std::fs::read(path).on(path)?;
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
    let text = std::str::from_utf8(raw).map_err(|e| Error::new(Kind::TsvFormat, format!("TSV を UTF-8 として読めません: {} ({e})", path.display())))?;
    let mut lines = split_lines(text);
    let header = lines.next().ok_or_else(|| Error::new(Kind::TsvFormat, format!("TSV が空です: {}", path.display())))?;
    let names = if header.is_empty() { Vec::new() } else { header.split('\t').collect() };
    let columns = unique_columns(
        names
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let n = strip(h);
                if n.is_empty() { format!("F{}", i + 1) } else { n.to_string() }
            })
            .collect(),
    );
    let n = columns.len();
    let rows = lines
        .filter(|l| !l.is_empty())
        .map(|l| {
            let mut r: Vec<String> = l.split('\t').map(str::to_string).collect();
            r.resize(n, String::new());
            r
        })
        .collect();
    Ok((columns, rows))
}

/// 改行（LF・CRLF・CR）で分ける。最後の改行の後の空は行に数えない
fn split_lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let end = rest.find(['\r', '\n']).unwrap_or(rest.len());
        let line = &rest[..end];
        rest = &rest[end..];
        rest = rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix(['\r', '\n'])).unwrap_or(rest);
        Some(line)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 列名の重複は番号を付けて解く() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(unique_columns(v(&["BOX番号", "Box番号", "a", "a", "a_2"])), v(&["BOX番号", "Box番号_2", "a", "a_2", "a_2_2"]));
    }

    #[test]
    fn 短い行は埋め長い行は切る() {
        let p = std::env::temp_dir().join(format!("rne_tsv_{}.tsv", std::process::id()));
        std::fs::write(&p, "\u{feff}a\t b \t\r\n1\t2\t3\t4\r\n\r\n5\n").unwrap();
        let (c, r) = read_tsv(&p).unwrap();
        assert_eq!(c, ["a", "b", "F3"]);
        assert_eq!(r, [["1", "2", "3"], ["5", "", ""]]);
        std::fs::write(&p, "").unwrap();
        assert_eq!(read_tsv(&p).unwrap_err().kind, Kind::TsvFormat);
        let _ = std::fs::remove_file(&p);
    }
}
