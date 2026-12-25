//! Python 版と同じ「値の書き方」。出力ファイル・設定の比較・記録の形を移行前と同じにするため。

use serde_json::ser::{CompactFormatter, Formatter, PrettyFormatter, Serializer};
use serde_json::Value;
use std::io;

use chrono::{DateTime, Local, TimeZone};

/// Python の `str.strip()`。Rust の `trim()` と違い、U+001C〜U+001F も空白とみなす
pub fn strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// 10 進の桁と指数（`d.ddd` × 10^exp）に分ける。digits は先頭が 0 でない（0 の時は "0"）
fn split_exp(s: &str) -> (String, i32) {
    let (m, e) = s.split_once('e').unwrap_or((s, "0"));
    (m.chars().filter(|c| c.is_ascii_digit()).collect(), e.parse().unwrap_or(0))
}

fn place(neg: bool, digits: &str, exp: i32, sci: bool, keep_point: bool) -> String {
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if sci {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push_str(&format!("e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs()));
        return out;
    }
    if exp < 0 {
        out.push_str("0.");
        out.push_str(&"0".repeat((-exp - 1) as usize));
        out.push_str(digits);
    } else {
        let n = exp as usize + 1;
        if digits.len() <= n {
            out.push_str(digits);
            out.push_str(&"0".repeat(n - digits.len()));
            if keep_point {
                out.push_str(".0");
            }
        } else {
            out.push_str(&digits[..n]);
            out.push('.');
            out.push_str(&digits[n..]);
        }
    }
    out
}

/// Python の `repr(float)`（12.0 / 0.1 / 1e+16 / 1e-05 / nan / inf）
pub fn repr_float(v: f64) -> String {
    if v.is_nan() {
        return "nan".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "inf" } else { "-inf" }.into();
    }
    let (digits, exp) = split_exp(&format!("{:e}", v.abs()));
    place(v.is_sign_negative(), &digits, exp, !(-4..16).contains(&exp), true)
}

/// Python の `format(v, ".15g")`
pub fn g15(v: f64) -> String {
    if v.is_nan() || v.is_infinite() {
        return repr_float(v);
    }
    let (digits, exp) = split_exp(&format!("{:.14e}", v.abs()));
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    place(v.is_sign_negative(), digits, exp, !(-4..15).contains(&exp), false)
}

/// Python の `f"{n:,}"`
pub fn comma(n: impl Into<i128>) -> String {
    let n: i128 = n.into();
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 {
        out.insert(0, '-');
    }
    out
}

pub fn commau(n: usize) -> String {
    comma(n as i128)
}

struct PyCompact;

impl Formatter for PyCompact {
    fn begin_array_value<W: ?Sized + io::Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_key<W: ?Sized + io::Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_value<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(b": ")
    }
    fn write_f64<W: ?Sized + io::Write>(&mut self, w: &mut W, v: f64) -> io::Result<()> {
        w.write_all(repr_float(v).as_bytes())
    }
}

fn ser<F: Formatter>(v: &Value, f: F) -> String {
    let mut out = Vec::new();
    let mut s = Serializer::with_formatter(&mut out, f);
    serde::Serialize::serialize(v, &mut s).expect("json");
    String::from_utf8(out).expect("utf-8")
}

/// `json.dumps(v, ensure_ascii=False)`
pub fn dumps(v: &Value) -> String {
    ser(v, PyCompact)
}

/// `json.dumps(v, ensure_ascii=False, indent=n)`
pub fn dumps_indent(v: &Value, n: usize) -> String {
    ser(v, PrettyFormatter::with_indent(" ".repeat(n).as_bytes()))
}

/// 空白なし（画面への応答）
pub fn dumps_min(v: &Value) -> String {
    ser(v, CompactFormatter)
}

/// Python の `==`（3 と 3.0 は同じ）
pub fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            if let (Some(i), Some(j)) = (x.as_i64(), y.as_i64()) { i == j } else { x.as_f64() == y.as_f64() }
        }
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(i, j)| py_eq(i, j)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w)))
        }
        _ => a == b,
    }
}

/// Python の `str(v)`
pub fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        _ => py_repr(v),
    }
}

/// Python の `repr(v)`
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.to_string(),
            None => n.as_u64().map(|u| u.to_string()).unwrap_or_else(|| repr_float(n.as_f64().unwrap_or(0.0))),
        },
        Value::String(s) => repr_str(s),
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => {
            format!("{{{}}}", o.iter().map(|(k, v)| format!("{}: {}", repr_str(k), py_repr(v))).collect::<Vec<_>>().join(", "))
        }
    }
}

pub fn repr_str(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::from(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

/// Python の `bool(v)`
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

// ---------------- 時刻 ----------------
pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn local(epoch: f64) -> DateTime<Local> {
    let secs = epoch.floor();
    Local.timestamp_opt(secs as i64, ((epoch - secs) * 1e9) as u32).earliest().unwrap_or_else(Local::now)
}

/// `datetime.fromtimestamp(t).isoformat(timespec="seconds")`
pub fn iso(epoch: f64) -> String {
    local(epoch).format("%Y-%m-%dT%H:%M:%S").to_string()
}

pub fn iso_now() -> String {
    iso(now())
}

/// 例: 20261225T044301
pub fn stamp_now() -> String {
    Local::now().format("%Y%m%dT%H%M%S").to_string()
}

pub fn round_to(v: f64, digits: usize) -> f64 {
    format!("{v:.digits$}").parse().unwrap_or(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn 小数の書き方はpythonと同じ() {
        for (v, want) in [
            (12.0, "12.0"), (0.1, "0.1"), (1e16, "1e+16"), (123456789012345680.0, "1.2345678901234568e+17"),
            (1e15, "1000000000000000.0"), (0.0001, "0.0001"), (0.00001, "1e-05"), (-0.0, "-0.0"), (1.5e-7, "1.5e-07"),
            (1e100, "1e+100"),
        ] {
            assert_eq!(repr_float(v), want);
        }
        for (v, want) in [(0.1 + 0.2, "0.3"), (1e15, "1e+15"), (123456.789, "123456.789"), (1.0 / 3.0, "0.333333333333333"), (1e-5, "1e-05")] {
            assert_eq!(g15(v), want);
        }
    }

    #[test]
    fn jsonと比べ方はpythonと同じ() {
        let v = json!({"a": [1, 2.0, "あ"], "b": {}, "c": null});
        assert_eq!(dumps(&v), r#"{"a": [1, 2.0, "あ"], "b": {}, "c": null}"#);
        assert_eq!(dumps_indent(&json!({"a": [], "b": [1]}), 2), "{\n  \"a\": [],\n  \"b\": [\n    1\n  ]\n}");
        assert!(py_eq(&json!(3), &json!(3.0)) && !py_eq(&json!(3), &json!("3")));
        assert_eq!(py_str(&json!(true)), "True");
        assert_eq!(comma(-1234567), "-1,234,567");
        assert_eq!(strip("\u{3000}\u{1f} a \n"), "a");
    }
}
