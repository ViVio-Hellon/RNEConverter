//! 列型の推定と値の正規化。
//!
//! 旧 VBA は全列を Access の短いテキストにしていた。SQLite では実値から型を決める。
//! 実データ（accdb 3 本）の観察に基づく規則:
//!
//! - 日時はホスト側で `YYYY-MM-DD HH:MM:SS`（19 桁）の文字列で来る → TEXT のまま（文字列比較で並ぶ）
//! - 先頭ゼロ付きの番号・コード（`04082921` `0000000000` `00`）→ TEXT（INTEGER にすると失われる）
//! - それ以外で全行が整数 → INTEGER、整数または小数 → REAL
//! - 桁数が 15 を超える数字（コード・番号）→ TEXT
//! - 1 つでも数値に見えない値があれば TEXT（例: `1.5/1M`）
//! - 空値は既定で空文字のまま（旧 accdb と同じ）。empty_as_null で NULL
//!
//! 設定 type_overrides で列ごとに強制できる。推定結果は `_meta` テーブルにも記録する。

use std::sync::LazyLock;

use regex::Regex;

use crate::error::{Error, Kind, Result};
use crate::pyfmt::strip;

static ISO_DATETIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$").unwrap());
static INT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-?\d+$").unwrap());
static NUM_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-?(\d+\.\d*|\.\d+|\d+)$").unwrap());
static DIGIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d$").unwrap());

/// これより長い数字は番号とみなして TEXT（2^63 も倍精度の 15〜16 桁も超えうる）
const MAX_NUMERIC_DIGITS: usize = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColType {
    Text,
    Integer,
    Real,
}

impl ColType {
    pub fn name(self) -> &'static str {
        match self {
            ColType::Text => "TEXT",
            ColType::Integer => "INTEGER",
            ColType::Real => "REAL",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_uppercase().as_str() {
            "TEXT" => Some(ColType::Text),
            "INTEGER" => Some(ColType::Integer),
            "REAL" => Some(ColType::Real),
            _ => None,
        }
    }
}

/// SQLite・CSV・Parquet に入れる値
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
}

fn is_digit(c: char) -> bool {
    // 全角の数字なども数字（以前の版と同じ）
    c.is_ascii_digit() || (!c.is_ascii() && DIGIT.is_match(c.encode_utf8(&mut [0; 4])))
}

/// `0` と `0.5` は先頭ゼロ扱いにしない。`00` `0123` は先頭ゼロ
pub fn has_leading_zero(s: &str) -> bool {
    let mut t = s.strip_prefix('-').unwrap_or(s).chars();
    t.next() == Some('0') && t.next().is_some_and(is_digit)
}

pub fn infer_type<'a>(values: impl Iterator<Item = &'a str>) -> ColType {
    let (mut seen, mut all_int) = (false, true);
    for v in values.filter(|v| !v.is_empty()) {
        seen = true;
        if has_leading_zero(v) || v.chars().filter(|c| is_digit(*c)).count() > MAX_NUMERIC_DIGITS || ISO_DATETIME.is_match(v) {
            return ColType::Text;
        }
        all_int = all_int && INT_RE.is_match(v);
        if !all_int && !NUM_RE.is_match(v) {
            return ColType::Text;
        }
    }
    match (seen, all_int) {
        (false, _) => ColType::Text,
        (_, true) => ColType::Integer,
        _ => ColType::Real,
    }
}

pub fn infer_types(columns: &[String], rows: &[Vec<String>], overrides: &[(String, String)]) -> Result<Vec<ColType>> {
    let mut types: Vec<ColType> = (0..columns.len()).map(|i| infer_type(rows.iter().map(|r| r[i].as_str()))).collect();
    for (col, t) in overrides {
        let ty = ColType::parse(t).ok_or_else(|| Error::new(Kind::Value, format!("型指定が不正です: {col}={t}")))?;
        if let Some(i) = columns.iter().position(|c| c == col) {
            types[i] = ty;
        }
    }
    Ok(types)
}

/// 全角などの数字を半角に、数字の間の `_` を除く（Python の int() / float() が受ける書き方）。だめなら None
fn plain_digits(s: &str) -> Option<String> {
    if s.is_ascii() && !s.contains('_') {
        return Some(s.into());
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    let mut prev_digit = false;
    while let Some(c) = chars.next() {
        if c == '_' {
            if !prev_digit || !chars.peek().is_some_and(|n| is_digit(*n)) {
                return None;
            }
            prev_digit = false;
            continue;
        }
        prev_digit = is_digit(c);
        if c.is_ascii() {
            out.push(c);
        } else if prev_digit {
            // 数字は 0〜9 の 10 個ずつ並んでいるので、手前に続く数字の数で値が決まる
            let n = (1..).take_while(|k| char::from_u32(c as u32 - k).is_some_and(is_digit)).count();
            out.push((b'0' + (n % 10) as u8) as char);
        } else {
            return None;
        }
    }
    Some(out)
}

/// Python の `int(s)`。整数の形でなければ None、大きすぎれば Some(None)
pub fn py_int(s: &str) -> Option<Option<i64>> {
    let t = plain_digits(strip(s))?;
    let d = t.strip_prefix(['+', '-']).unwrap_or(&t);
    if d.is_empty() || !d.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(t.parse().ok())
}

pub fn py_float(s: &str) -> Option<f64> {
    let t = plain_digits(strip(s))?;
    t.parse().ok()
}

pub fn convert_value(value: &str, ty: ColType, empty_as_null: bool) -> Cell {
    let v = if ty == ColType::Text { value } else { strip(value) };
    if v.is_empty() {
        return if empty_as_null { Cell::Null } else { Cell::Text(String::new()) };
    }
    let as_is = || Cell::Text(value.to_string());
    match ty {
        ColType::Text => as_is(),
        ColType::Integer => match py_int(v) {
            Some(Some(n)) => Cell::Int(n),
            // 型を INTEGER と指定されても、SQLite の整数に入りきらない値は文字のまま入れる
            Some(None) => as_is(),
            None if NUM_RE.is_match(v) => py_float(v).map(Cell::Real).unwrap_or_else(as_is),
            None => as_is(),
        },
        ColType::Real => py_float(v).map(Cell::Real).unwrap_or_else(as_is),
    }
}

pub fn convert_rows(rows: &[Vec<String>], types: &[ColType], empty_as_null: bool) -> Vec<Vec<Cell>> {
    rows.iter().map(|r| r.iter().zip(types).map(|(v, t)| convert_value(v, *t, empty_as_null)).collect()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ColType::*;

    fn infer(v: &[&str]) -> ColType {
        infer_type(v.iter().copied())
    }

    #[test]
    fn 先頭ゼロ() {
        for s in ["00", "0123", "-01", "00.5"] {
            assert!(has_leading_zero(s), "{s}");
        }
        for s in ["0", "0.5", "-0.5", "10", ""] {
            assert!(!has_leading_zero(s), "{s}");
        }
    }

    #[test]
    fn 型の判定() {
        assert_eq!(infer(&["1", "2", ""]), Integer);
        assert_eq!(infer(&["1", "2.5"]), Real);
        assert_eq!(infer(&["1", "-3", ".5", "2."]), Real);
        assert_eq!(infer(&["04082921", "1"]), Text);
        assert_eq!(infer(&["2026-09-01 00:00:00"]), Text);
        assert_eq!(infer(&["1.5/1M", "2"]), Text);
        assert_eq!(infer(&["", ""]), Text);
        assert_eq!(infer(&[]), Text);
    }

    #[test]
    fn 桁の多い番号は文字のまま() {
        assert_eq!(infer(&["1234567890123456"]), Text);
        assert_eq!(infer(&["123456789012345"]), Integer);
        assert_eq!(infer(&["12345678901.23456"]), Text);
    }

    #[test]
    fn 型の指定() {
        let cols = vec!["a".to_string(), "b".to_string()];
        let rows = vec![vec!["1".to_string(), "x".to_string()]];
        let ov = |c: &str, t: &str| vec![(c.to_string(), t.to_string())];
        assert_eq!(infer_types(&cols, &rows, &ov("a", "text")).unwrap(), [Text, Text]);
        assert_eq!(infer_types(&cols, &rows, &ov("無い列", "REAL")).unwrap(), [Integer, Text]);
        assert!(infer_types(&cols, &rows, &ov("a", "DATE")).is_err());
    }

    #[test]
    fn 値の変換() {
        assert_eq!(convert_value("12", Integer, false), Cell::Int(12));
        assert_eq!(convert_value(" 12 ", Integer, false), Cell::Int(12));
        assert_eq!(convert_value("1.5", Integer, false), Cell::Real(1.5));
        assert_eq!(convert_value("2.50", Real, false), Cell::Real(2.5));
        assert_eq!(convert_value("abc", Integer, false), Cell::Text("abc".into()));
        assert_eq!(convert_value("", Integer, false), Cell::Text("".into()));
        assert_eq!(convert_value("", Integer, true), Cell::Null);
        assert_eq!(convert_value("", Text, true), Cell::Null);
        assert_eq!(convert_value(" ", Text, true), Cell::Text(" ".into()));
        assert_eq!(convert_value("１２", Integer, false), Cell::Int(12));
        // 入りきらない整数は落とさず文字のまま
        assert_eq!(convert_value("99999999999999999999", Integer, false), Cell::Text("99999999999999999999".into()));
    }
}
