//! Navigator 拡張 API（C:\NAVICL\Rtl\SymNaviA.dll）で問い合わせを実行し、各段階の時間を測る。
//!
//! SymNaviA.dll は 32 bit の DLL なので、64 bit の exe からは読み込めない。Windows 標準の 32 bit PowerShell
//! （%SystemRoot%\SysWOW64\WindowsPowerShell\v1.0\powershell.exe）を仲介役にし、navi_api.ps1 を実行する。
//! 追加のインストールは要らない。パスワードはコマンドの引数ではなく、子プロセスの環境変数で渡す。
//!
//! 関数と引数は docs/02_Navigator調査.md 12-2 章（逆アセンブルから読み取ったもの）。

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{json, Value};

use crate::config_store::Credentials;
use crate::error::{Error, Kind, OnPath, Result};
use crate::extract::procs;
use crate::pyfmt::{commau, dumps, now, py_str, repr_str, round_to, strip, truthy};
use crate::sys;
use crate::transform::tsv_reader::read_tsv;

const LOG: &str = "app.extract.naviapi";

#[track_caller]
fn fail(m: impl Into<String>) -> Error {
    Error::new(Kind::Runtime, m)
}

fn powershell32() -> PathBuf {
    let root = Some(sys::env("SystemRoot")).filter(|r| !r.is_empty()).unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&root).join("SysWOW64").join("WindowsPowerShell").join("v1.0").join("powershell.exe")
}

/// SymNavi.exe（…\bin）から見た SymNaviA.dll（…\Rtl）
pub fn api_dll(symnavi_exe: &str) -> PathBuf {
    let bin = Path::new(symnavi_exe).parent().unwrap_or(Path::new(""));
    bin.parent().unwrap_or(Path::new("")).join("Rtl").join("SymNaviA.dll")
}

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    b.chunks(3)
        .flat_map(|c| {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            (0..4).map(move |i| if i > c.len() { '=' } else { T[(n >> (18 - 6 * i) & 63) as usize] as char })
        })
        .collect()
}

/// 実行ポリシーで .ps1 が止められていても動くよう、短い起動文だけをコマンドで渡し、本体は文字として読んで実行する
fn bootstrap() -> String {
    const CMD: &str = "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; Invoke-Expression ([IO.File]::ReadAllText($env:RNE_NAVI_PS1, [Text.Encoding]::UTF8))";
    base64(&CMD.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>())
}

#[derive(Clone, Debug)]
pub struct Job {
    pub tag: String,
    pub rne: PathBuf,
    pub out: PathBuf,
}

pub struct Probe<'a> {
    pub symnavi_exe: &'a str,
    pub server: &'a str,
    pub cred: &'a Credentials,
    pub jobs: &'a [Job],
    pub work: &'a Path,
    pub scripts: &'a Path,
    pub limit: Duration,
}

/// 戻り値は ps1 の結果（steps / jobs / error ほか）
pub fn run_probe(a: &Probe) -> Result<Value> {
    if !cfg!(windows) {
        return Err(fail("拡張 API は Windows でのみ使えます"));
    }
    run_with(&powershell32(), a)
}

fn run_with(ps: &Path, a: &Probe) -> Result<Value> {
    let dll = api_dll(a.symnavi_exe);
    if !ps.is_file() {
        return Err(fail(format!("32 bit の PowerShell がありません: {}", ps.display())));
    }
    if !dll.is_file() {
        return Err(fail(format!("拡張 API の DLL がありません: {}", dll.display())));
    }
    std::fs::create_dir_all(a.work).on(a.work)?;
    let stamp = format!("{}_{}", now() as i64, std::process::id());
    let (jobs_file, result_file) = (a.work.join(format!("navi_api_jobs_{stamp}.json")), a.work.join(format!("navi_api_result_{stamp}.json")));
    let jobs: Vec<Value> = a.jobs.iter().map(|j| json!({"tag": j.tag, "rne": j.rne, "out": j.out})).collect();
    std::fs::write(&jobs_file, dumps(&json!(jobs))).on(&jobs_file)?;
    let mut cmd = sys::command(ps);
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &bootstrap()])
        .env("RNE_NAVI_PS1", procs::script(a.scripts, "navi_api.ps1")?)
        .env("RNE_NAVI_DLL", &dll)
        .env("RNE_NAVI_BIN", Path::new(a.symnavi_exe).parent().unwrap_or(Path::new("")))
        .env("RNE_NAVI_ID", &a.cred.id)
        .env("RNE_NAVI_PASS", &a.cred.pass)
        .env("RNE_NAVI_SERVER", a.server)
        .env("RNE_NAVI_JOBS", &jobs_file)
        .env("RNE_NAVI_RESULT", &result_file);
    log::info!(target: LOG, "拡張 API を呼びます: {}（{} 本、32 bit PowerShell、DLL {}）", ps.display(), a.jobs.len(), dll.display());
    let t0 = Instant::now();
    let ran = procs::run_lines(cmd, a.limit, &mut |line| {
        // PowerShell の進み具合の記録（中身は無い）は出さない
        if !is_clixml(line) {
            log::info!(target: LOG, "  [api] {line}");
        }
        Ok(())
    });
    let _ = std::fs::remove_file(&jobs_file);
    let raw = std::fs::read(&result_file);
    let _ = std::fs::remove_file(&result_file);
    let out = ran?;
    let lines: Vec<&String> = out.lines.iter().filter(|l| !is_clixml(l)).collect();
    if out.timed_out {
        let last: String = lines.last().map(|l| l.chars().take(200).collect()).unwrap_or_default();
        return Err(fail(format!("拡張 API の測定が {} 秒で終わらないため止めました（最後の出力: {last}）", a.limit.as_secs())));
    }
    let parsed = raw.ok().and_then(|r| serde_json::from_slice::<Value>(r.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&r)).ok()).filter(Value::is_object);
    let Some(mut result) = parsed else {
        let tail = lines[lines.len().saturating_sub(5)..].iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" / ");
        let skip = tail.chars().count().saturating_sub(400);
        return Err(fail(format!("拡張 API の結果がありません（rc={}）: {}", out.rc, tail.chars().skip(skip).collect::<String>())));
    };
    result["seconds"] = json!(round_to(t0.elapsed().as_secs_f64(), 1));
    Ok(result)
}

fn is_clixml(line: &str) -> bool {
    line.starts_with("#< CLIXML") || line.starts_with("<Objs ")
}

/// API の出力（1 行 1 レコード）
fn read_lines(path: &Path) -> Result<Vec<String>> {
    let raw = std::fs::read(path).on(path)?;
    let text = String::from_utf8(raw).map_err(|e| fail(format!("拡張 API の出力を UTF-8 として読めません: {e}")))?;
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut rows: Vec<String> = text.split('\n').map(str::to_string).collect();
    if rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    Ok(rows)
}

/// 列に分ける。戻り値: (行, 区切りの説明)。区切りが分からなければ 1 列のまま
fn read_records(path: &Path, fields: usize) -> Result<(Vec<Vec<String>>, String)> {
    let rows = read_lines(path)?;
    let Some(first) = rows.first() else { return Ok((Vec::new(), "0 行".into())) };
    for (sep, name) in [('\t', "タブ"), (',', "カンマ")] {
        if fields > 1 && rows.iter().take(50).all(|r| r.matches(sep).count() == fields - 1) {
            return Ok((rows.iter().map(|r| r.split(sep).map(str::to_string).collect()).collect(), name.into()));
        }
    }
    let how = format!("区切りが分かりません（1 行目: {}）", repr_str(&first.chars().take(80).collect::<String>()));
    Ok((rows.into_iter().map(|r| vec![r]).collect(), how))
}

/// 表示用の書式の数（35.000 / 1220.00 / 1,234.50）を、xls と同じ形（35 / 1220 / 1234.5）にする。数でなければそのまま
pub fn norm_number(v: &str) -> String {
    // 先頭が 0 の数字の並び（コード・番号。例 0012、001.50）は数ではないので変えない
    static DEC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-?(?:0|[1-9]\d*|[1-9]\d{0,2}(?:,\d{3})+)(?:\.\d+)?$").unwrap());
    let t = strip(v);
    if !DEC.is_match(t) {
        return v.into();
    }
    let mut t = t.replace(',', "");
    if t.contains('.') {
        t = t.trim_end_matches('0').trim_end_matches('.').into();
    }
    if t == "-0" || t.is_empty() { "0".into() } else { t }
}

fn show(v: &Value, k: &str) -> String {
    v.get(k).map(py_str).unwrap_or_else(|| "None".into())
}

fn int(v: &Value, k: &str) -> usize {
    v.get(k).and_then(Value::as_u64).unwrap_or(0) as usize
}

/// 段階ごとの秒（total 以外）
pub fn steps_text(job: &Value) -> String {
    let sec = job.get("sec").and_then(Value::as_object);
    sec.into_iter().flatten().filter(|(k, _)| *k != "total").map(|(k, v)| format!("{k} {} 秒", py_str(v))).collect::<Vec<_>>().join(" / ")
}

pub fn total_sec(job: &Value) -> String {
    job.get("sec").and_then(|s| s.get("total")).map(py_str).unwrap_or_else(|| "?".into())
}

/// 拡張 API と今の方式（DDE・xls）の、時間と中身の違い。ログに 1 行で残す。
/// 値は、そのまま比べた数と、数の書式（末尾の 0・桁区切り）をそろえて比べた数の両方を出す
pub fn compare_text(tag: &str, job: &Value, dde_tsv: &Path, dde_sec: f64) -> Result<String> {
    let head = format!("API と比べる {tag}: 拡張 API {} 秒（{}）・{} 行 × {} 列", total_sec(job), steps_text(job), show(job, "rows_written"), show(job, "fields"));
    if !truthy(job.get("ok")) {
        return Ok(format!("{head}・失敗（{}） ／ 今の方式 {dde_sec:.1} 秒", show(job, "error")));
    }
    let (cols, rows) = read_tsv(dde_tsv)?;
    let (api, how) = match read_records(Path::new(job["out"].as_str().unwrap_or("")), int(job, "fields")) {
        Ok(x) => x,
        Err(e) => return Ok(format!("{head}・出力を読めません（{e}） ／ 今の方式 {dde_sec:.1} 秒")),
    };
    let now_text = format!("今の方式 {dde_sec:.1} 秒・{} 行 × {} 列", commau(rows.len()), cols.len());
    if api.first().map(Vec::len) != Some(cols.len()) {
        let sample: String = job.get("sample").and_then(|s| s.get(0)).and_then(Value::as_str).unwrap_or("").chars().take(120).collect();
        return Ok(format!("{head}・列の数が合いません（{how}）。1 行目: {sample} ／ {now_text}"));
    }
    let (mut raw, mut left, mut examples) = (0, 0, Vec::new());
    let mut by_col: Vec<(usize, usize)> = Vec::new();
    let short = |s: &str| s.chars().take(30).collect::<String>();
    for (i, (a, b)) in rows.iter().zip(&api).enumerate() {
        for (j, (x, y)) in a.iter().zip(b).enumerate().filter(|(_, (x, y))| x != y) {
            raw += 1;
            if norm_number(x) == norm_number(y) {
                continue;
            }
            left += 1;
            match by_col.iter_mut().find(|c| c.0 == j) {
                Some(c) => c.1 += 1,
                None => by_col.push((j, 1)),
            }
            if examples.len() < 6 {
                examples.push(format!("「{}」{} 行目 今「{}」/ API「{}」", cols[j], i + 2, short(x), short(y)));
            }
        }
    }
    by_col.sort_by_key(|c| std::cmp::Reverse(c.1));
    let worst: Vec<String> = by_col.iter().take(6).map(|(j, n)| format!("{} {}", cols[*j], commau(*n))).collect();
    let same = if rows.len() == api.len() { "同じ".into() } else { format!("ちがう（今 {} / API {}）", commau(rows.len()), commau(api.len())) };
    let tail = if left > 0 { format!("（列: {}。例: {}）", worst.join("、"), examples.join(" / ")) } else { String::new() };
    Ok(format!("{head}・区切り {how}・行数 {same}・値のちがい そのまま {} 個 → 数の書式をそろえると {} 個{tail} ／ {now_text}", commau(raw), commau(left)))
}

/// API が返した列の情報（管理ポイント・データ項目の名前）と、今の方式の列名がどれだけ合うか
pub fn layout_text(tag: &str, job: &Value, dde_cols: &[String]) -> String {
    let lay: Vec<String> = job.get("layout").and_then(Value::as_array).map(|a| a.iter().map(py_str).collect()).unwrap_or_default();
    let names: Vec<&str> = lay
        .iter()
        .flat_map(|x| [" name0=", " name1=", " name="].iter().filter_map(|k| x.split_once(k)).map(|(_, v)| v.split(" name1=").next().unwrap_or("").trim()).filter(|n| !n.is_empty()).collect::<Vec<_>>())
        .collect();
    let hit = dde_cols.iter().filter(|c| names.contains(&c.as_str())).count();
    format!(
        "拡張 API の列の情報 {tag}: {} 件・今の列名 {} 個のうち {hit} 個が見つかる。中身: {}",
        lay.len(), dde_cols.len(), lay.join(" | ").chars().take(1500).collect::<String>()
    )
}

/// API の行の列名。実機の 4 本では、管理ポイント（種類 1）の後にデータ項目（種類 4）が、行の列と同じ順に並んだ。
/// 種類 3 のデータ項目は列ではなかった（2026-10-28）
fn header_of(job: &Value) -> Vec<String> {
    let cols = job.get("cols").and_then(Value::as_array).cloned().unwrap_or_default();
    let pick = |what: &str, kind: i64| {
        cols.iter()
            .filter(|c| c.get("what").and_then(Value::as_str) == Some(what) && c.get("kind").and_then(crate::config::int_of) == Some(kind))
            .map(|c| c.get("name").and_then(Value::as_str).unwrap_or("").to_string())
            .collect::<Vec<_>>()
    };
    [pick("cp", 1), pick("di", 4)].concat()
}

/// API の結果を、今の方式と同じ形の TSV（UTF-8、1 行目が列名、数は xls と同じ書き方）にする。
/// 列名の数・行数が合わなければ Err（その RNE は今の方式で取り出し直す）
pub fn build_tsv(job: &Value, dst: &Path) -> Result<(usize, usize)> {
    if !truthy(job.get("ok")) {
        return Err(fail(format!("拡張 API で取り出せませんでした: {}", show(job, "error"))));
    }
    let (fields, header) = (int(job, "fields"), header_of(job));
    if fields == 0 || header.len() != fields || header.iter().any(String::is_empty) {
        return Err(fail(format!("列名を決められません（列 {fields} 個、名前 {} 個）", header.len())));
    }
    let lines = read_lines(Path::new(job["out"].as_str().unwrap_or("")))?;
    let want = int(job, "records");
    if want > 0 && lines.len() != want {
        return Err(fail(format!("行数が合いません（件数 {}、読めた行 {}）", commau(want), commau(lines.len()))));
    }
    let mut out = header.iter().map(|h| h.replace('\t', " ")).collect::<Vec<_>>().join("\t") + "\n";
    for (n, line) in lines.iter().enumerate() {
        let cells: Vec<&str> = line.split('\t').collect();
        if cells.len() != fields {
            return Err(fail(format!("{} 行目の列の数が {} 個です（{fields} 個のはず）", n + 1, cells.len())));
        }
        out += &cells.iter().map(|c| norm_number(&c.replace("\\r", " ").replace("\\n", " "))).collect::<Vec<_>>().join("\t");
        out.push('\n');
    }
    std::fs::write(dst, out).on(dst)?;
    Ok((lines.len(), fields))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 数の書き方をそろえる() {
        for (v, want) in [
            ("35.000", "35"), ("1220.00", "1220"), ("1,234.50", "1234.5"), ("0.0", "0"), ("-0.00", "0"), ("0012", "0012"), ("001.50", "001.50"),
            ("12,34", "12,34"), ("2026-10-02", "2026-10-02"), (" 5.0 ", "5"), ("", ""), ("abc", "abc"), ("-1.250", "-1.25"),
        ] {
            assert_eq!(norm_number(v), want, "{v}");
        }
    }

    #[test]
    fn 起動文() {
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
        assert!(bootstrap().starts_with("JABFAHIAcgBvAHIA"));
        assert!(api_dll("/navi/bin/SymNavi.exe").ends_with("navi/Rtl/SymNaviA.dll"));
    }

    #[test]
    fn 列の情報() {
        let job = json!({"layout": ["cp 0 kind=1 name0=ﾛｯﾄ番号 name1=LOT", "di 0 name=数量"]});
        let t = layout_text("X", &job, &["ﾛｯﾄ番号".into(), "数量".into(), "無い".into()]);
        assert!(t.contains("2 件・今の列名 3 個のうち 2 個が見つかる"), "{t}");
    }
}
