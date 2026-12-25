//! 作った Parquet を読み戻し、SQLite（出さない設定の時は元の値）と全行・全列が同じかを確かめる。
//!
//! 書いた側の都合に引きずられないよう、Parquet はファイルのバイト列から読み直す。
//! 読めるのは parquet_writer が書く形（1 列 1 ページ・PLAIN・GZIP）だけ。
//!
//! 違いとして数えないもの（Parquet の決まりによる表し方の差）:
//! - 数値の列の空文字と NULL
//! - 数値でない値が混じって文字列にした列の、数値と「その数値の文字」

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use rusqlite::types::ValueRef;

use crate::error::{Error, Kind, OnPath, Result};
use crate::pyfmt::{repr_float, repr_str};
use crate::store::parquet_writer::{BYTE_ARRAY, INT64, MAGIC};
use crate::store::sqlite_writer::{open_ro, qi};
use crate::transform::typing_rules::{py_float, py_int, Cell, ColType};

#[track_caller]
fn bad(msg: impl Into<String>) -> Error {
    Error::new(Kind::ParquetMismatch, msg)
}

#[track_caller]
fn broken() -> Error {
    bad("作った Parquet を読み戻せません（途中で切れているか、壊れています）")
}

/// Thrift compact protocol のうち、Parquet の見出しに出てくる型だけの読み手
struct Thrift<'a> {
    d: &'a [u8],
    p: usize,
}

enum Item {
    Int(i64),
    Bin(Vec<u8>),
    List(Vec<Item>),
    Struct(BTreeMap<u8, Item>),
}

impl Item {
    fn at(&self, n: u8) -> Result<&Item> {
        if let Item::Struct(m) = self { m.get(&n).ok_or_else(broken) } else { Err(broken()) }
    }
    fn int(&self) -> Result<i64> {
        if let Item::Int(n) = self { Ok(*n) } else { Err(broken()) }
    }
    fn text(&self) -> Result<String> {
        if let Item::Bin(b) = self { String::from_utf8(b.clone()).map_err(|_| broken()) } else { Err(broken()) }
    }
    fn list(&self) -> Result<&[Item]> {
        if let Item::List(v) = self { Ok(v) } else { Err(broken()) }
    }
}

impl<'a> Thrift<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let r = self.p.checked_add(n).and_then(|e| self.d.get(self.p..e)).ok_or_else(broken)?;
        self.p += n;
        Ok(r)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn varint(&mut self) -> Result<u64> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            n |= ((b & 0x7F) as u64) << shift;
            if b < 0x80 {
                return Ok(n);
            }
        }
        Err(broken())
    }
    fn value(&mut self, kind: u8, depth: usize) -> Result<Item> {
        if depth > 16 {
            return Err(broken());
        }
        Ok(match kind {
            5 | 6 => {
                let n = self.varint()?;
                Item::Int((n >> 1) as i64 ^ -((n & 1) as i64))
            }
            8 => {
                let n = self.varint()? as usize;
                Item::Bin(self.take(n)?.to_vec())
            }
            9 => {
                let head = self.byte()?;
                let n = if head >> 4 == 15 { self.varint()? } else { (head >> 4) as u64 };
                Item::List((0..n).map(|_| self.value(head & 15, depth + 1)).collect::<Result<_>>()?)
            }
            12 => {
                let (mut out, mut number) = (BTreeMap::new(), 0u8);
                loop {
                    let head = self.byte()?;
                    if head == 0 {
                        break Item::Struct(out);
                    }
                    number = number.checked_add(head >> 4).ok_or_else(broken)?;
                    out.insert(number, self.value(head & 15, depth + 1)?);
                }
            }
            _ => return Err(bad(format!("Parquet の見出しを読めません（型 {kind}）"))),
        })
    }
}

fn read_page(raw: &[u8], ptype: i64, n: usize) -> Result<Vec<Cell>> {
    let mut t = Thrift { d: raw, p: 0 };
    let end = 4 + u32::from_le_bytes(t.take(4)?.try_into().unwrap()) as usize;
    let mut runs = Vec::new();
    while t.p < end {
        runs.push(((t.varint()? >> 1) as usize, t.byte()? != 0));
    }
    let wrong = || bad("Parquet のページの長さが合いません");
    if runs.iter().try_fold(0usize, |a, r| a.checked_add(r.0)) != Some(n) || t.p != end {
        return Err(wrong());
    }
    let mut out = Vec::new();
    for (count, present) in runs {
        for _ in 0..count {
            out.push(match (present, ptype) {
                (false, _) => Cell::Null,
                (_, INT64) => Cell::Int(i64::from_le_bytes(t.take(8)?.try_into().unwrap())),
                (_, BYTE_ARRAY) => {
                    let size = u32::from_le_bytes(t.take(4)?.try_into().unwrap()) as usize;
                    Cell::Text(String::from_utf8(t.take(size)?.to_vec()).map_err(|_| broken())?)
                }
                _ => Cell::Real(f64::from_le_bytes(t.take(8)?.try_into().unwrap())),
            });
        }
    }
    if t.p != raw.len() { Err(wrong()) } else { Ok(out) }
}

pub struct Parquet {
    /// (列名, 物理型)
    pub schema: Vec<(String, i64)>,
    pub columns: Vec<Vec<Cell>>,
    pub rows: usize,
    pub meta: Vec<(String, String)>,
}

pub fn read_parquet(path: &Path) -> Result<Parquet> {
    let d = std::fs::read(path).on(path)?;
    if d.len() < 12 || !d.starts_with(MAGIC) || !d.ends_with(MAGIC) {
        return Err(bad("Parquet のファイルではないか、途中で切れています"));
    }
    let foot_len = u32::from_le_bytes(d[d.len() - 8..d.len() - 4].try_into().unwrap()) as usize;
    let start = (d.len() - 8).checked_sub(foot_len).ok_or_else(broken)?;
    let foot = Thrift { d: &d, p: start }.value(12, 0)?;
    let schema: Vec<(String, i64)> = foot.at(2)?.list()?.iter().skip(1).map(|c| Ok((c.at(4)?.text()?, c.at(1)?.int()?))).collect::<Result<_>>()?;
    let mut columns = vec![Vec::new(); schema.len()];
    for group in foot.at(4)?.list()? {
        let chunks = group.at(1)?.list()?;
        if chunks.len() != schema.len() {
            return Err(broken());
        }
        for (i, chunk) in chunks.iter().enumerate() {
            let mut t = Thrift { d: &d, p: chunk.at(3)?.at(9)?.int()? as usize };
            let head = t.value(12, 0)?;
            let packed = t.take(head.at(3)?.int()? as usize)?;
            let mut raw = Vec::new();
            flate2::read::GzDecoder::new(packed).read_to_end(&mut raw).map_err(|_| broken())?;
            columns[i].extend(read_page(&raw, schema[i].1, head.at(5)?.at(1)?.int()? as usize)?);
        }
    }
    let meta = match foot.at(5) {
        Ok(v) => v.list()?.iter().map(|k| Ok((k.at(1)?.text()?, k.at(2)?.text()?))).collect::<Result<_>>()?,
        Err(_) => Vec::new(),
    };
    Ok(Parquet { schema, columns, rows: foot.at(3)?.int()? as usize, meta })
}

fn show(v: &Cell) -> String {
    match v {
        Cell::Null => "None".into(),
        Cell::Int(i) => i.to_string(),
        Cell::Real(f) => repr_float(*f),
        Cell::Text(s) => repr_str(s),
    }
}

fn int_eq_float(i: i64, f: f64) -> bool {
    f.fract() == 0.0 && f as i128 == i as i128
}

fn same(p: &Cell, s: &Cell, numeric: bool) -> bool {
    use Cell::*;
    let nan = |v: &Cell| matches!(v, Real(f) if f.is_nan()); // NaN は SQLite では NULL
    let (p, s) = (if nan(p) { &Null } else { p }, if nan(s) { &Null } else { s });
    let blank = |v: &Cell| matches!(v, Null) || matches!(v, Text(t) if t.is_empty());
    match (p, s) {
        (Null, Null) => true,
        (Null, o) | (o, Null) => numeric && blank(o),
        (Text(a), Text(b)) => a == b,
        (Int(a), Int(b)) => a == b,
        (Real(a), Real(b)) => a == b,
        (Int(i), Real(f)) | (Real(f), Int(i)) => int_eq_float(*i, *f),
        // 文字列にした列: 文字が表す数値で比べる
        (Text(t), n) if numeric => match (py_int(t).flatten(), n) {
            (Some(i), Int(j)) => i == *j,
            (Some(i), Real(f)) => int_eq_float(i, *f),
            (None, Real(f)) => py_float(t) == Some(*f),
            (None, Int(j)) => py_float(t).is_some_and(|f| int_eq_float(*j, f)),
            _ => false,
        },
        _ => false,
    }
}

/// 違いがあれば ParquetMismatch。同じなら行数を返す。sqlite（ファイル, 表名）が無い時は rows と比べる
pub fn check_parquet(path: &Path, columns: &[String], types: &[ColType], rows: &[Vec<Cell>], sqlite: Option<(&Path, &str)>) -> Result<usize> {
    let pq = read_parquet(path)?;
    let base = if sqlite.is_some() { "SQLite" } else { "元の値" };
    let (mut names, mut read) = (columns.to_vec(), Vec::new());
    let rows = if let Some((db, table)) = sqlite {
        let conn = open_ro(db)?;
        let mut st = conn.prepare(&format!("SELECT * FROM {} ORDER BY rowid", qi(table)))?;
        names = st.column_names().into_iter().map(str::to_string).collect();
        let mut it = st.query([])?;
        while let Some(r) = it.next()? {
            read.push(
                (0..names.len())
                    .map(|i| {
                        Ok(match r.get_ref(i)? {
                            ValueRef::Null => Cell::Null,
                            ValueRef::Integer(n) => Cell::Int(n),
                            ValueRef::Real(f) => Cell::Real(f),
                            ValueRef::Text(t) | ValueRef::Blob(t) => Cell::Text(String::from_utf8_lossy(t).into_owned()),
                        })
                    })
                    .collect::<Result<Vec<Cell>>>()?,
            );
        }
        &read[..]
    } else {
        rows
    };
    let got: Vec<&String> = pq.schema.iter().map(|s| &s.0).collect();
    if got != names.iter().collect::<Vec<_>>() {
        return Err(bad(format!("Parquet の列が {base} と違います: {got:?} / {names:?}")));
    }
    if pq.rows != rows.len() || pq.columns.iter().any(|v| v.len() != pq.rows) {
        return Err(bad(format!("Parquet の行数が {base} と違います: {} / {}", pq.rows, rows.len())));
    }
    for (i, name) in names.iter().enumerate() {
        let numeric = types[i] != ColType::Text;
        for (r, (p, row)) in pq.columns[i].iter().zip(rows).enumerate() {
            if !same(p, &row[i], numeric) {
                return Err(bad(format!("Parquet の値が {base} と違います: {} 行目「{name}」 Parquet={} / {base}={}", r + 1, show(p), show(&row[i]))));
            }
        }
    }
    Ok(pq.rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{parquet_writer, sqlite_writer};
    use ColType::*;

    fn dir() -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let d = std::env::temp_dir().join(format!("rne_pq_{}_{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn data() -> (Vec<String>, Vec<ColType>, Vec<Vec<Cell>>) {
        let t = |s: &str| Cell::Text(s.into());
        let cols = ["整数", "小数", "文字", "混ざり", "大きい"].map(String::from).to_vec();
        let rows = vec![
            vec![Cell::Int(1), Cell::Real(0.5), t("あ\"い"), Cell::Int(3), Cell::Int(i64::MAX)],
            vec![t(""), t(""), t(""), t("x"), Cell::Real(1.5)],
            vec![Cell::Int(-9), Cell::Int(7), Cell::Null, Cell::Real(2.0), Cell::Null],
        ];
        (cols, vec![Integer, Real, Text, Integer, Integer], rows)
    }

    #[test]
    fn 書いて読み戻すとsqliteと同じ() {
        let d = dir();
        let (cols, types, rows) = data();
        let (pq, db) = (d.join("a.parquet"), d.join("a.sqlite3"));
        let spec = sqlite_writer::Spec { table: "仕掛", columns: &cols, types: &types, meta: &[], key_columns: &[], journal_mode: "DELETE" };
        sqlite_writer::build_database(&db, &spec, &rows, &mut |_, _| {}).unwrap();
        for group in [1, 2, 100] {
            parquet_writer::write_groups(&pq, &cols, &types, &rows, &[("k".into(), "値".into())], "仕掛", group).unwrap();
            assert_eq!(check_parquet(&pq, &cols, &types, &rows, Some((&db, "仕掛"))).unwrap(), 3);
            assert_eq!(check_parquet(&pq, &cols, &types, &rows, None).unwrap(), 3);
        }
        let p = read_parquet(&pq).unwrap();
        assert_eq!(p.schema.iter().map(|s| s.1).collect::<Vec<_>>(), [2, 5, 6, 6, 6]);
        assert_eq!(p.meta, [("k".to_string(), "値".to_string())]);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn 違いを見つける() {
        let d = dir();
        let (cols, types, rows) = data();
        let pq = d.join("a.parquet");
        parquet_writer::write_parquet(&pq, &cols, &types, &rows, &[], "t").unwrap();
        let mut other = rows.clone();
        other[1][2] = Cell::Text("違う".into());
        let e = check_parquet(&pq, &cols, &types, &other, None).unwrap_err();
        assert!(e.message.contains("2 行目「文字」"), "{e}");
        assert!(check_parquet(&pq, &cols, &types, &rows[..2], None).unwrap_err().message.contains("行数"));
        let mut c2 = cols.clone();
        c2.swap(0, 1);
        assert!(check_parquet(&pq, &c2, &types, &rows, None).unwrap_err().message.contains("列が"));
        // 途中で切れた・1 バイト壊れたファイルで落ちない
        let good = std::fs::read(&pq).unwrap();
        for i in 0..good.len() {
            let mut b = good.clone();
            b[i] ^= 0xFF;
            std::fs::write(&pq, &b).unwrap();
            let _ = check_parquet(&pq, &cols, &types, &rows, None);
            std::fs::write(&pq, &good[..i]).unwrap();
            assert!(check_parquet(&pq, &cols, &types, &rows, None).is_err());
        }
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn 列も行も無い() {
        let d = dir();
        let (cols, types, _) = data();
        let pq = d.join("a.parquet");
        parquet_writer::write_parquet(&pq, &cols, &types, &[], &[], "t").unwrap();
        assert_eq!(check_parquet(&pq, &cols, &types, &[], None).unwrap(), 0);
        std::fs::remove_dir_all(d).unwrap();
    }
}
