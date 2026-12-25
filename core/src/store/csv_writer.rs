//! SQLite を直接読めないツール向けの CSV 出力（任意）。
//!
//! - 1 行目は列名。値は SQLite に入れたものと同じ（数値は数値、空は空欄）。
//! - 既定の文字コードは cp932（Excel / VBA がそのまま開ける）。utf-8-sig も選べる。
//! - cp932 で表せない文字は `?` に置き換える（落とさない）。

use std::path::Path;

use crate::cp932;
use crate::error::{OnPath, Result};
use crate::pyfmt::repr_float;
use crate::transform::typing_rules::Cell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Cp932,
    Utf8,
    Utf8Bom,
}

impl Encoding {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_lowercase().replace('_', "-").as_str() {
            "cp932" | "shift-jis" => Some(Encoding::Cp932),
            "utf8" | "utf-8" => Some(Encoding::Utf8),
            "utf8-sig" | "utf-8-sig" => Some(Encoding::Utf8Bom),
            _ => None,
        }
    }
}

/// 1 行を足す（Python の `csv.writer` の既定と同じ引用の付け方）
fn put_row<'a>(out: &mut String, cells: impl Iterator<Item = std::borrow::Cow<'a, str>>) {
    let start = out.len();
    let mut n = 0;
    for c in cells {
        if n > 0 {
            out.push(',');
        }
        n += 1;
        if c.contains([',', '"', '\r', '\n']) {
            out.push('"');
            out.push_str(&c.replace('"', "\"\""));
            out.push('"');
        } else {
            out.push_str(&c);
        }
    }
    if n == 1 && out.len() == start {
        out.push_str("\"\""); // 1 列だけで空の行は、空行と区別できるよう引用符を付ける
    }
    out.push_str("\r\n");
}

pub fn write_csv(path: &Path, columns: &[String], rows: &[Vec<Cell>], enc: Encoding) -> Result<usize> {
    let mut out = String::new();
    put_row(&mut out, columns.iter().map(|c| c.as_str().into()));
    for r in rows {
        put_row(
            &mut out,
            r.iter().map(|v| match v {
                Cell::Null => "".into(),
                Cell::Int(i) => i.to_string().into(),
                Cell::Real(f) => repr_float(*f).into(),
                Cell::Text(s) => s.as_str().into(),
            }),
        );
    }
    let data = match enc {
        Encoding::Cp932 => cp932::encode(&out),
        Encoding::Utf8 => out.into_bytes(),
        Encoding::Utf8Bom => [b"\xef\xbb\xbf", out.as_bytes()].concat(),
    };
    std::fs::write(path, data).on(path)?;
    Ok(rows.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csvの書き方() {
        let p = std::env::temp_dir().join(format!("rne_csv_{}.csv", std::process::id()));
        let cols = ["列,1".to_string(), "b".to_string()];
        let rows = vec![vec![Cell::Text("a\"b".into()), Cell::Real(2.0)], vec![Cell::Null, Cell::Int(3)], vec![Cell::Text("😀~".into()), Cell::Null]];
        write_csv(&p, &cols, &rows, Encoding::Cp932).unwrap();
        assert_eq!(cp932::decode_strict(&std::fs::read(&p).unwrap()).unwrap(), "\"列,1\",b\r\n\"a\"\"b\",2.0\r\n,3\r\n?~,\r\n");
        write_csv(&p, &cols[1..], &[vec![Cell::Null]], Encoding::Utf8Bom).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"\xef\xbb\xbfb\r\n\"\"\r\n");
        std::fs::remove_file(p).unwrap();
    }
}
