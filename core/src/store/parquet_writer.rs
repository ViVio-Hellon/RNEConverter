//! Parquet 出力（任意）。
//!
//! - 列型は SQLite と同じ推定結果を使う: INTEGER → INT64、REAL → DOUBLE、TEXT → 文字列（UTF-8）。
//!   日時は SQLite と同じく "YYYY-MM-DD HH:MM:SS" の文字列のまま。
//! - Parquet の数値列には空文字を入れられないので、数値列の空欄は NULL にする。文字列の列の空文字はそのまま。
//! - 型を手で指定した列に数値でない値が混じる時は、値を落とさないよう、その列だけ文字列にする。
//! - 形式: 1 列 1 ページ、PLAIN、GZIP 圧縮（主な読み手がどれも読める）。

use std::borrow::Cow;
use std::io::Write;
use std::path::Path;

use crate::error::{OnPath, Result};
use crate::pyfmt::repr_float;
use crate::transform::typing_rules::{Cell, ColType};

pub const MAGIC: &[u8; 4] = b"PAR1";
const ROW_GROUP_ROWS: usize = 100_000;
// Parquet の物理型
pub const INT64: i64 = 2;
pub const DOUBLE: i64 = 5;
pub const BYTE_ARRAY: i64 = 6;
const PLAIN: i64 = 0;
const RLE: i64 = 3;
const GZIP: i64 = 2;
/// これを超える整数は小数にすると桁が落ちる
const EXACT_DOUBLE: i64 = 1 << 53;

// Thrift compact protocol の型番号
const T_I32: u8 = 5;
const T_I64: u8 = 6;
const T_BIN: u8 = 8;
const T_LIST: u8 = 9;
const T_STRUCT: u8 = 12;

fn varint(out: &mut Vec<u8>, mut n: u64) {
    while n > 0x7F {
        out.push((n & 0x7F) as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

/// 構造体。項目は番号の小さい順に足す
#[derive(Default)]
struct Struct {
    out: Vec<u8>,
    last: u8,
}

impl Struct {
    fn head(&mut self, number: u8, kind: u8) {
        self.out.push((number - self.last) << 4 | kind);
        self.last = number;
    }
    fn int(mut self, number: u8, kind: u8, v: i64) -> Self {
        self.head(number, kind);
        varint(&mut self.out, ((v << 1) ^ (v >> 63)) as u64);
        self
    }
    fn i32(self, number: u8, v: i64) -> Self {
        self.int(number, T_I32, v)
    }
    fn i64(self, number: u8, v: usize) -> Self {
        self.int(number, T_I64, v as i64)
    }
    fn text(mut self, number: u8, v: &str) -> Self {
        self.head(number, T_BIN);
        varint(&mut self.out, v.len() as u64);
        self.out.extend_from_slice(v.as_bytes());
        self
    }
    fn child(mut self, number: u8, v: Struct) -> Self {
        self.head(number, T_STRUCT);
        self.out.extend(v.done());
        self
    }
    /// items は 1 件ずつ書き終えたもの
    fn list(mut self, number: u8, kind: u8, items: Vec<Vec<u8>>) -> Self {
        self.head(number, T_LIST);
        if items.len() < 15 {
            self.out.push((items.len() as u8) << 4 | kind);
        } else {
            self.out.push(0xF0 | kind);
            varint(&mut self.out, items.len() as u64);
        }
        self.out.extend(items.into_iter().flatten());
        self
    }
    fn done(mut self) -> Vec<u8> {
        self.out.push(0);
        self.out
    }
}

/// 列の実際の値から Parquet の型を決める
fn column_type<'a>(values: impl Iterator<Item = &'a Cell> + Clone, declared: ColType) -> i64 {
    if declared == ColType::Text {
        return BYTE_ARRAY;
    }
    let present = values.filter(|v| !is_blank(v));
    if present.clone().any(|v| matches!(v, Cell::Text(_))) {
        BYTE_ARRAY
    } else if declared == ColType::Integer && present.clone().all(|v| matches!(v, Cell::Int(_))) {
        INT64
    } else if present.clone().all(|v| !matches!(v, Cell::Int(i) if i.unsigned_abs() > EXACT_DOUBLE as u64)) {
        DOUBLE
    } else {
        BYTE_ARRAY
    }
}

fn is_blank(v: &Cell) -> bool {
    match v {
        Cell::Null => true,
        Cell::Text(s) => s.is_empty(),
        _ => false,
    }
}

fn text(v: &Cell) -> Cow<'_, str> {
    match v {
        Cell::Null => "".into(),
        Cell::Int(i) => i.to_string().into(),
        Cell::Real(f) => repr_float(*f).into(),
        Cell::Text(s) => s.as_str().into(),
    }
}

fn page<'a>(ptype: i64, values: impl Iterator<Item = &'a Cell>) -> Vec<u8> {
    let (mut levels, mut data) = (Vec::new(), Vec::new());
    let mut run: (bool, u64) = (false, 0);
    let mut put = |run: (bool, u64)| {
        if run.1 > 0 {
            varint(&mut levels, run.1 << 1);
            levels.push(run.0 as u8);
        }
    };
    for v in values {
        let present = if ptype == BYTE_ARRAY { *v != Cell::Null } else { !is_blank(v) };
        if present != run.0 {
            put(run);
            run = (present, 0);
        }
        run.1 += 1;
        if !present {
            continue;
        }
        match (ptype, v) {
            (INT64, Cell::Int(i)) => data.extend(i.to_le_bytes()),
            (DOUBLE, Cell::Int(i)) => data.extend((*i as f64).to_le_bytes()),
            (DOUBLE, Cell::Real(f)) => data.extend(f.to_le_bytes()),
            _ => {
                let s = text(v);
                data.extend((s.len() as u32).to_le_bytes());
                data.extend(s.as_bytes());
            }
        }
    }
    put(run);
    let mut out = (levels.len() as u32).to_le_bytes().to_vec();
    out.extend(levels);
    out.extend(data);
    out
}

fn gzip(raw: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut e = flate2::GzBuilder::new().mtime(0).write(Vec::new(), flate2::Compression::new(6));
    e.write_all(raw)?;
    e.finish()
}

pub fn write_parquet(path: &Path, columns: &[String], types: &[ColType], rows: &[Vec<Cell>], meta: &[(String, String)], table: &str) -> Result<usize> {
    write_groups(path, columns, types, rows, meta, table, ROW_GROUP_ROWS)
}

pub fn write_groups(
    path: &Path, columns: &[String], types: &[ColType], rows: &[Vec<Cell>], meta: &[(String, String)], table: &str, group_rows: usize,
) -> Result<usize> {
    let ptypes: Vec<i64> = types.iter().enumerate().map(|(i, t)| column_type(rows.iter().map(|r| &r[i]), *t)).collect();
    let mut schema = vec![Struct::default().text(4, table).i32(5, columns.len() as i64).done()];
    for (name, pt) in columns.iter().zip(&ptypes) {
        let mut s = Struct::default().i32(1, *pt).i32(3, 1).text(4, name); // 3=1: NULL 可
        if *pt == BYTE_ARRAY {
            s = s.i32(6, 0).child(10, Struct::default().child(1, Struct::default())); // 文字列の印（旧・新の両方）
        }
        schema.push(s.done());
    }
    let mut out = MAGIC.to_vec();
    let mut groups = Vec::new();
    for part in rows.chunks(group_rows) {
        let (mut chunks, mut raw_total) = (Vec::new(), 0);
        for (i, (name, pt)) in columns.iter().zip(&ptypes).enumerate() {
            let raw = page(*pt, part.iter().map(|r| &r[i]));
            let packed = gzip(&raw).on(path)?;
            let data_header = Struct::default().i32(1, part.len() as i64).i32(2, PLAIN).i32(3, RLE).i32(4, RLE);
            let header = Struct::default().i32(1, 0).i32(2, raw.len() as i64).i32(3, packed.len() as i64).child(5, data_header).done();
            let (offset, raw_size) = (out.len(), header.len() + raw.len());
            raw_total += raw_size;
            let mut one = Vec::new();
            varint(&mut one, name.len() as u64);
            one.extend_from_slice(name.as_bytes());
            let meta = Struct::default()
                .i32(1, *pt)
                .list(2, T_I32, vec![vec![(PLAIN * 2) as u8], vec![(RLE * 2) as u8]])
                .list(3, T_BIN, vec![one])
                .i32(4, GZIP)
                .i64(5, part.len())
                .i64(6, raw_size)
                .i64(7, header.len() + packed.len())
                .i64(9, offset);
            chunks.push(Struct::default().i64(2, offset).child(3, meta).done());
            out.extend(header);
            out.extend(packed);
        }
        groups.push(Struct::default().list(1, T_STRUCT, chunks).i64(2, raw_total).i64(3, part.len()).done());
    }
    let mut foot = Struct::default().i32(1, 1).list(2, T_STRUCT, schema).i64(3, rows.len()).list(4, T_STRUCT, groups);
    if !meta.is_empty() {
        foot = foot.list(5, T_STRUCT, meta.iter().map(|(k, v)| Struct::default().text(1, k).text(2, v).done()).collect());
    }
    let foot = foot.text(6, "RNEConverter").done();
    out.extend(&foot);
    out.extend((foot.len() as u32).to_le_bytes());
    out.extend(MAGIC);
    std::fs::write(path, out).on(path)?;
    Ok(rows.len())
}
