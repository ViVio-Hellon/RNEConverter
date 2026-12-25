//! 実行記録。1 回の実行について「いつ・どの PC で・どの設定で・どこまで進み・どこで・なぜ失敗したか」を残す。
//!
//! なぜなぜ分析は「事実」から始める。そのための材料を、人の記憶に頼らず機械的に残す:
//! - 実行番号（テキストログの各行にも付く。検索で 1 回分の行だけを抜ける）
//! - 設定の控え（パスワードは残さない）。前回成功時との「変化」を出すのに使う
//! - 環境（PC、利用者、版、Excel / SymNavi の残りプロセス数（前後）、作業フォルダの空き）
//! - RNE ごとの段階（抽出・変換・生成・配布）の開始時刻と所要秒、最後に出ていた進捗の文言
//! - 失敗: エラーコード、段階、種類・内容・原因の連鎖・詳細
//! - その実行中に出たログ行（上限あり）
//!
//! 置き場所: `<ログのフォルダ>\runs\<YYYYMM>\rneconverter_<実行番号>.json` と
//!           `<ログのフォルダ>\runs\rneconverter_index_<PC名>.jsonl`（ファイル名にツール名を入れる）。
//! 以前の名前（`<実行番号>.json`・`index_<PC名>.jsonl`）と以前の場所（出力パスの直下）も読む。
//! 保存先に書けない時はこの PC に書く。履歴は両方を合わせて見る。

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Map, Value};

use crate::config::{RneEntry, Settings};
use crate::diagnose::{classify, phase_label};
use crate::error::{within, Error, Kind, OnPath, Result};
use crate::extract::winwatch::excel_with_window;
use crate::logsetup::{add_sink, remove_sink, set_run_id, Level, Rec, Sink};
use crate::paths::{norm, TOOL_ID};
use crate::pyfmt::{dumps, dumps_indent, iso, local, now, round_to};
use crate::sys::{self, count_processes, host_name, user_name};
use crate::{buildinfo, config_store::Obj};

const LOG: &str = "rneconverter.runlog";
const SCHEMA: i64 = 1;
const MAX_EVENTS: usize = 4000;
static RUN_ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{8}-[0-9]{6}(?:_[0-9]+)?-[A-Za-z0-9_-]{1,40}$").unwrap());

/// 例: 20261001-091503-PC123（同じ秒に 2 回目なら 20261001-091503_2-PC123）
/// 前回の実行（last_run: 同じ PC の別の起動の分も含む）と同じ秒なら、番号を進める（記録を上書きしないため）
pub fn new_run_id(last_run: &str) -> String {
    static LAST: Mutex<(String, u32)> = Mutex::new((String::new(), 0));
    let base = local(now()).format("%Y%m%d-%H%M%S").to_string();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let here = if last.0 == base { last.1 } else { 0 };
    let before = match last_run.strip_prefix(&base) {
        Some(r) => r.strip_prefix('_').and_then(|r| r.split('-').next()).and_then(|n| n.parse().ok()).unwrap_or(1),
        None => 0,
    };
    *last = (base.clone(), here.max(before) + 1);
    let n = if last.1 > 1 { format!("_{}", last.1) } else { String::new() };
    format!("{base}{n}-{}", host_name())
}

/// 設定に書いたとおり、整数は整数のまま（3.0 ではなく 3）
fn whole(f: f64) -> Value {
    if f.fract() == 0.0 && f.abs() < 1e15 { json!(f as i64) } else { json!(f) }
}

fn head(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn tail(s: &str, n: usize) -> String {
    let skip = s.chars().count().saturating_sub(n);
    s.chars().skip(skip).collect()
}

/// 後で「何が変わったか」を比べるための控え。ID もパスワードも入れない
pub fn settings_snapshot(s: &Settings) -> Value {
    let (sy, out, ex, cs) = (&s.symnavi, &s.output, &s.extract, &s.cscript);
    json!({
        "extract.mode": ex.mode, "extract.rne_dir": ex.rne_dir, "extract.tsv_dir": ex.tsv_dir,
        "symnavi.exe": sy.exe, "symnavi.server": sy.server, "symnavi.args": sy.args,
        "symnavi.sheet_name": sy.sheet_name, "symnavi.startup_wait_sec": sy.startup_wait_sec,
        "symnavi.dde_timeout_sec": sy.dde_timeout_sec, "symnavi.reuse_session": sy.reuse_session, "symnavi.receive": sy.receive,
        "cscript.path": cs.path, "cscript.timeout_sec": cs.timeout_sec, "output.save_dir": out.save_dir,
        "output.table_name": out.table_name, "output.empty_as_null": out.empty_as_null,
        "output.write_sqlite": out.write_sqlite, "output.also_write_csv": out.also_write_csv,
        "output.also_write_parquet": out.also_write_parquet,
        "output.write_pointer": out.write_pointer, "output.csv_encoding": out.csv_encoding,
        "output.replace_retries": out.replace_retries, "output.replace_wait_sec": whole(out.replace_wait_sec),
        "lock.share_lock": s.lock.share_lock,
        "credentials.registered": !s.credentials.id.is_empty() && !s.credentials.pass.is_empty(),
        "rne_list": s.rne_list.iter().map(|r| json!({"output": r.output, "rne": r.rne, "enabled": r.enabled})).collect::<Vec<_>>(),
    })
}

fn counts(names: &[String]) -> Option<Value> {
    count_processes(names).map(|v| Value::Object(v.into_iter().map(|(k, n)| (k, json!(n))).collect()))
}

fn counts_text(v: &Value) -> String {
    v.as_object().map(|o| o.iter().map(|(k, n)| format!("{k}={n}")).collect::<Vec<_>>().join(", ")).unwrap_or_default()
}

fn environment(work: &Path, s: &Settings) -> Value {
    let exe = std::env::current_exe().unwrap_or_default();
    let mut env = json!({
        "os": sys::os_name(), "app": format!("RNEConverter {}（{}）", buildinfo::VERSION, buildinfo::current()),
        "app_exe": exe.display().to_string(), "app_bits": usize::BITS, "pid": std::process::id(),
        "cwd": std::env::current_dir().unwrap_or_default().display().to_string(),
    });
    if let Some(free) = sys::disk_free(work) {
        env["work_free_mb"] = json!(free / (1024 * 1024));
    }
    let sym = s.symnavi.process_name.rsplit(['\\', '/']).next().filter(|n| !n.is_empty()).unwrap_or("SymNavi.exe").to_string();
    if let Some(c) = counts(&["EXCEL.EXE".into(), sym, "cscript.exe".into()]) {
        env["processes_before"] = c;
    }
    if let Some(n) = excel_with_window() {
        env["excel_with_window_before"] = json!(n);
    }
    env
}

fn file_info(p: &Path) -> Value {
    let p = p.to_path_buf();
    let look = move || match std::fs::metadata(&p) {
        Ok(m) => {
            let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()).unwrap_or(0.0);
            json!({"size": m.len(), "modified": iso(t), "exists": true})
        }
        Err(e) => json!({"exists": false, "error": e.to_string()}),
    };
    within(Duration::from_secs(5), look).unwrap_or_else(|| json!({"exists": null, "error": "5 秒以内に応答がありません"}))
}

pub fn error_info(e: &Error, phase: &str) -> Value {
    let mut chain = Vec::new();
    let mut cur = Some(e);
    while let Some(c) = cur.filter(|_| chain.len() < 6) {
        chain.push(json!({"type": c.kind.name(), "message": c.message}));
        cur = c.cause.as_deref();
    }
    json!({
        "code": classify(e, phase), "phase": phase, "type": e.kind.name(), "message": e.message,
        "chain": chain, "traceback": tail(&e.detail(), 6000), "time": iso(now()),
    })
}

// ---------------- 記録係 ----------------
thread_local! {
    /// このスレッドの「いま処理している RNE」（生成を並べて走らせるため）
    static ITEM: RefCell<String> = const { RefCell::new(String::new()) };
}

struct State {
    rec: Obj,
    items: Vec<Obj>,
    current: String,
    events: Vec<Value>,
    dropped: usize,
}

/// 実行の間だけログの行と段階を集める
pub struct RunRecorder {
    pub run_id: String,
    t0: f64,
    st: Mutex<State>,
    sink: Mutex<u64>,
}

impl Sink for RunRecorder {
    fn emit(&self, r: &Rec) {
        if r.src == "rneconverter.web" && r.level < Level::Warning {
            return;
        }
        let mut ev = json!({"t": round_to(r.created - self.t0, 2), "lv": r.level.name(), "src": r.src, "msg": head(&r.msg, 2000)});
        let mine = ITEM.with(|i| i.borrow().clone());
        let mut s = self.st.lock().unwrap();
        let cur = if mine.is_empty() { &s.current } else { &mine };
        if !cur.is_empty() {
            ev["item"] = json!(cur); // どの出力を処理していた時の行か（なぜなぜで行を取り違えない）
        }
        if let Some(x) = r.exc.as_ref().filter(|_| r.level >= Level::Error) {
            ev["exc"] = json!(tail(x, 3000));
        }
        if s.events.len() >= MAX_EVENTS {
            // 先頭（開始の様子）は残し、途中を捨てる。最後（失敗の直前）は必ず残る
            s.events.remove(200);
            s.dropped += 1;
        }
        s.events.push(ev);
    }
}

fn status(i: &Obj) -> &str {
    i.get("status").and_then(Value::as_str).unwrap_or("")
}

impl RunRecorder {
    pub fn start(trigger: &str, started_by: &str, s: &Settings, work: &Path) -> Arc<Self> {
        let last = work.parent().and_then(|b| std::fs::read(b.join("runtime").join("last_run.json")).ok());
        let last: Value = last.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
        let (run_id, t0) = (new_run_id(last["run_id"].as_str().unwrap_or("")), now());
        let rec = json!({
            "schema": SCHEMA, "run_id": run_id, "host": host_name(), "user": user_name(),
            "version": buildinfo::VERSION, "build": buildinfo::current(), "trigger": trigger, "started_by": started_by,
            "started": iso(t0), "finished": null, "seconds": null, "result": "running", "rc": null,
            "settings": settings_snapshot(s), "environment": environment(work, s), "items": [], "errors": [], "events": [],
        });
        let Value::Object(rec) = rec else { unreachable!() };
        let env = rec["environment"].clone();
        let me = Arc::new(RunRecorder {
            run_id: run_id.clone(),
            t0,
            st: Mutex::new(State { rec, items: Vec::new(), current: String::new(), events: Vec::new(), dropped: 0 }),
            sink: Mutex::new(0),
        });
        ITEM.with(|i| i.borrow_mut().clear());
        set_run_id(&run_id);
        *me.sink.lock().unwrap() = add_sink(Level::Info, me.clone());
        log::info!(target: LOG, "実行を開始します 実行番号={run_id} PC={} 利用者={} 版={}（{}） 起動元={}", host_name(), user_name(),
                   buildinfo::VERSION, buildinfo::current(), if trigger.is_empty() { "-" } else { trigger });
        if let Some(pb) = env.get("processes_before") {
            let vis = env.get("excel_with_window_before").map(|v| format!("（うち画面のある Excel={v}）")).unwrap_or_default();
            log::info!(target: LOG, "実行前のプロセス数: {}{vis}", counts_text(pb));
        }
        me
    }

    pub fn finish(&self, rc: i32, errors: &[String], cancelled: bool) -> Value {
        let t1 = now();
        let before = self.st.lock().unwrap().rec["environment"].get("processes_before").cloned();
        if let Some(Value::Object(b)) = before {
            if let Some(after) = counts(&b.keys().cloned().collect::<Vec<_>>()) {
                log::info!(target: LOG, "実行後のプロセス数: {}", counts_text(&after));
                let mut s = self.st.lock().unwrap();
                s.rec["environment"]["processes_after"] = after;
                if let Some(n) = excel_with_window() {
                    s.rec["environment"]["excel_with_window_after"] = json!(n);
                }
            }
        }
        let any_ok = self.st.lock().unwrap().items.iter().any(|i| status(i) == "ok");
        let result = match rc {
            _ if cancelled => "cancelled",
            0 => "ok",
            _ if any_ok => "partial",
            _ => "error",
        };
        log::info!(target: LOG, "実行を終了します 実行番号={} 結果={result} rc={rc} 所要={:.1} 秒", self.run_id, t1 - self.t0);
        remove_sink(*self.sink.lock().unwrap());
        set_run_id("");
        let mut s = self.st.lock().unwrap();
        let (items, events, dropped) = (s.items.clone(), std::mem::take(&mut s.events), s.dropped);
        for (k, v) in [
            ("finished", json!(iso(t1))), ("seconds", json!(round_to(t1 - self.t0, 1))), ("result", json!(result)), ("rc", json!(rc)),
            ("errors", json!(errors)), ("items", json!(items)), ("events", json!(events)), ("events_dropped", json!(dropped)),
        ] {
            s.rec.insert(k.into(), v);
        }
        Value::Object(s.rec.clone())
    }

    fn with_item<R>(&self, output: &str, f: impl FnOnce(&mut Obj, f64) -> R) -> Option<R> {
        let mut s = self.st.lock().unwrap();
        s.items.iter_mut().rev().find(|i| i.get("output").and_then(Value::as_str) == Some(output)).map(|i| f(i, now() - self.t0))
    }

    /// 1 本の処理を始める
    pub fn item(&self, e: &RneEntry, rne_path: Option<&Path>) {
        let mut it = json!({
            "output": e.output, "rne": e.rne, "rne_path": rne_path.map(|p| p.display().to_string()).unwrap_or_default(),
            "status": "running", "started": iso(now()), "t": round_to(now() - self.t0, 2), "phases": [], "phase": "",
        });
        if let Some(p) = rne_path {
            it["rne_file"] = file_info(p);
        }
        let Value::Object(it) = it else { unreachable!() };
        let mut s = self.st.lock().unwrap();
        s.items.push(it);
        s.current = e.output.clone(); // 取り出し中の RNE（見張りなど、結び付けの無いスレッドの行はこれに付ける）
        drop(s);
        self.bind(&e.output);
    }

    /// このスレッドの行を output の行として記録する（並べて走らせる生成のスレッドで呼ぶ）
    pub fn bind(&self, output: &str) {
        ITEM.with(|i| *i.borrow_mut() = output.into());
    }

    /// 段階の切り替わりを記録する。同じ段階なら最後の文言だけ更新
    pub fn phase(&self, output: &str, name: &str, text: &str) {
        self.with_item(output, |it, t| {
            let ph = it["phases"].as_array_mut().unwrap();
            if ph.last().is_none_or(|p| p["name"] != name) {
                if let Some(p) = ph.last_mut() {
                    close(p, t);
                }
                ph.push(json!({"name": name, "t": round_to(t, 2), "seconds": null, "last_text": text}));
                it.insert("phase".into(), json!(name));
            } else if !text.is_empty() {
                ph.last_mut().unwrap()["last_text"] = json!(head(text, 300));
            }
        });
    }

    pub fn item_done(&self, output: &str, rows: usize, columns: usize, published: &str, seconds: f64) {
        self.with_item(output, |it, t| {
            close_phase(it, t, false);
            for (k, v) in [("rows", json!(rows)), ("columns", json!(columns)), ("published", json!(published)), ("seconds", json!(seconds)), ("status", json!("ok"))] {
                it.insert(k.into(), v);
            }
        });
    }

    pub fn item_failed(&self, output: &str, e: &Error, cancelled: bool) -> Value {
        let phase = self.with_item(output, |it, _| it["phase"].as_str().unwrap_or("").to_string()).filter(|p| !p.is_empty());
        let mut info = error_info(e, phase.as_deref().unwrap_or("prepare"));
        if cancelled {
            // 中断で子プロセスを止めたための失敗。元のメッセージ（止めた結果のエラー）は detail に残す
            info["code"] = json!("CAN-001");
            info["detail"] = info["message"].take();
            info["message"] = json!(format!("利用者が中断しました（{}の途中）", phase_label(info["phase"].as_str().unwrap_or(""))));
        }
        self.with_item(output, |it, t| {
            close_phase(it, t, true);
            it.insert("status".into(), json!("error"));
            it.insert("error".into(), info.clone());
            let began = it["t"].as_f64().unwrap_or(0.0);
            it.insert("seconds".into(), json!(round_to((t - began).max(0.0), 1)));
        });
        info
    }

    pub fn item_cancelled(&self, output: &str) {
        self.with_item(output, |it, t| {
            if status(it) == "running" {
                close_phase(it, t, true);
                it.insert("status".into(), json!("cancelled"));
            }
        });
    }

    pub fn note_error(&self, place: &str, message: &str, code: &str) {
        let v = json!({"where": place, "message": message, "code": code, "time": iso(now())});
        let mut s = self.st.lock().unwrap();
        s.rec.entry("other_errors").or_insert_with(|| json!([])).as_array_mut().unwrap().push(v);
    }
}

fn close(p: &mut Value, t: f64) {
    if p["seconds"].is_null() {
        p["seconds"] = json!(round_to((t - p["t"].as_f64().unwrap_or(0.0)).max(0.0), 2));
    }
}

fn close_phase(it: &mut Obj, t: f64, failed: bool) {
    if let Some(p) = it["phases"].as_array_mut().and_then(|a| a.last_mut()) {
        close(p, t);
        if failed {
            p["failed"] = json!(true);
        }
    }
}

// ---------------- 保存と読み出し ----------------
fn list<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

pub fn summary(rec: &Value) -> Value {
    let g = |v: &Value, k: &str| v.get(k).cloned().unwrap_or(Value::Null);
    let items: Vec<Value> = list(rec, "items")
        .iter()
        .map(|it| {
            let e = g(it, "error");
            json!({"output": g(it, "output"), "status": g(it, "status"), "rows": g(it, "rows"), "seconds": g(it, "seconds"),
                   "code": g(&e, "code"), "phase": g(&e, "phase"),
                   "message": head(e.get("message").and_then(Value::as_str).unwrap_or(""), 200)})
        })
        .collect();
    let mut out = Map::new();
    for k in ["run_id", "host", "user", "version", "build", "trigger", "started", "finished", "seconds", "result", "rc"] {
        out.insert(k.into(), g(rec, k));
    }
    out.insert("items".into(), json!(items));
    out.insert("errors".into(), list(rec, "errors").iter().take(10).map(|e| json!(head(e.as_str().unwrap_or(""), 200))).collect());
    Value::Object(out)
}

fn record_name(run_id: &str) -> String {
    format!("{TOOL_ID}_{run_id}.json")
}

fn index_name(host: &str) -> String {
    format!("{TOOL_ID}_index_{host}.jsonl")
}

fn replace_file(p: &Path, text: &str) -> Result<()> {
    let tmp = p.with_file_name(format!("{}.tmp-{}", p.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    std::fs::write(&tmp, text).on(&tmp)?;
    std::fs::rename(&tmp, p).on(p)
}

fn write_to(folder: &Path, rec: &Value) -> Result<PathBuf> {
    let id = rec["run_id"].as_str().unwrap_or("");
    let runs = folder.join("runs");
    let d = runs.join(&id[..6]);
    std::fs::create_dir_all(&d).on(&d)?;
    let p = d.join(record_name(id));
    replace_file(&p, &dumps_indent(rec, 1))?;
    let idx = runs.join(index_name(rec["host"].as_str().unwrap_or("PC")));
    let mut f = std::fs::OpenOptions::new().append(true).create(true).open(&idx).on(&idx)?;
    f.write_all((dumps(&summary(rec)) + "\n").as_bytes()).on(&idx)?;
    Ok(p)
}

/// 保存先に書く。書けなければこの PC に書く。どこに書いたかを返す
pub fn save_record(rec: &Value, target: &Path, local: &Path) -> Value {
    let mut errors: Vec<String> = Vec::new();
    for (folder, label) in [(target, "保存先"), (local, "この PC")] {
        let (f, r) = (folder.to_path_buf(), rec.clone());
        let got = within(Duration::from_secs(10), move || write_to(&f, &r)).unwrap_or_else(|| Err(Error::new(Kind::Os, "10 秒以内に応答がありません")));
        match got {
            Ok(p) => {
                if !errors.is_empty() {
                    log::warn!(target: LOG, "実行記録を保存先に書けなかったため、この PC に書きました: {}（{}）", p.display(), errors.join("; "));
                }
                return json!({"path": p.display().to_string(), "where": label});
            }
            Err(e) => errors.push(format!("{}: {e}", folder.display())),
        }
        if norm(target) == norm(local) {
            break;
        }
    }
    let e = errors.join("; ");
    log::error!(target: LOG, "実行記録を書けません: {e}");
    json!({"path": "", "where": "", "error": e})
}

/// 読む場所: 今の場所（出力パス・この端末）と、前の場所（読むだけ。書かない・消さない）
fn folders(target: &Path, local: &Path) -> Vec<PathBuf> {
    let mut all = vec![target.to_path_buf(), local.to_path_buf()];
    for base in [target, local] {
        if let Some(up) = base.parent().filter(|_| base.file_name().is_some_and(|n| n == TOOL_ID)) {
            all.push(up.into()); // ツールのフォルダを作る前（出力パス・logs の直下の runs）
            all.push(up.join("RNEConverter")); // 2026-10-23 版のフォルダ名（Windows では同じフォルダ）
        }
    }
    let mut seen = Vec::new();
    all.retain(|p| {
        let k = norm(p);
        !seen.contains(&k) && {
            seen.push(k);
            true
        }
    });
    all
}

const READ_LIMIT: Duration = Duration::from_secs(8);

fn read_index(folder: &Path) -> Vec<Value> {
    let mut names: Vec<(bool, PathBuf)> = std::fs::read_dir(folder.join("runs"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            let new = n.starts_with(&format!("{TOOL_ID}_index_"));
            ((new || n.starts_with("index_")) && n.ends_with(".jsonl")).then(|| (!new, e.path()))
        })
        .collect();
    names.sort();
    names
        .iter()
        .filter_map(|(_, p)| std::fs::read(p).ok())
        .flat_map(|raw| String::from_utf8_lossy(&raw).lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(Value::is_object).collect::<Vec<_>>())
        .collect()
}

/// 一覧を全部（全 PC 分）読んで、新しい順に返す
pub fn list_runs(target: &Path, local: &Path, limit: usize, failed_only: bool, host: &str) -> Value {
    let mut seen: HashMap<String, Value> = HashMap::new();
    let mut notes = Vec::new();
    for folder in folders(target, local) {
        let f = folder.clone();
        match within(READ_LIMIT, move || read_index(&f)) {
            Some(rows) => rows.into_iter().for_each(|r| {
                if let Some(id) = r["run_id"].as_str().filter(|i| !i.is_empty()) {
                    seen.entry(id.into()).or_insert(r);
                }
            }),
            None => notes.push(format!("{} を読めません（{} 秒以内に応答がありません）", folder.display(), READ_LIMIT.as_secs())),
        }
    }
    let s = |r: &Value, k: &str| r[k].as_str().unwrap_or("").to_string();
    let mut rows: Vec<Value> = seen.into_values().collect();
    rows.sort_by_key(|r| std::cmp::Reverse((s(r, "started"), s(r, "run_id"))));
    let mut hosts: Vec<String> = rows.iter().map(|r| s(r, "host")).collect();
    hosts.sort();
    hosts.dedup();
    rows.retain(|r| (host.is_empty() || s(r, "host") == host) && !(failed_only && r["result"] == "ok"));
    let total = rows.len();
    rows.truncate(limit);
    json!({"runs": rows, "total": total, "hosts": hosts, "notes": notes})
}

pub fn load_run(run_id: &str, target: &Path, local: &Path) -> Result<Option<Value>> {
    if !RUN_ID_RE.is_match(run_id) {
        return Err(Error::new(Kind::Value, "実行番号の形が不正です"));
    }
    for folder in folders(target, local) {
        for name in [record_name(run_id), format!("{run_id}.json")] {
            // 今の名前、以前の名前
            let p = folder.join("runs").join(&run_id[..6]).join(name);
            let got = within(READ_LIMIT, move || serde_json::from_slice::<Value>(&std::fs::read(p).ok()?).ok()).flatten();
            if got.is_some() {
                return Ok(got);
            }
        }
    }
    Ok(None)
}

/// 保持期間を過ぎた**この PC の**実行記録を消し、一覧から外す（今の名前・以前の名前の両方）
pub fn prune_runs(folder: &Path, limit: f64, host: &str) -> usize {
    let runs = folder.join("runs");
    let stamp = local(limit).format("%Y%m%d-%H%M%S").to_string();
    let end = format!("-{host}.json");
    let entries = |d: &Path| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let mut n = 0;
    for month in entries(&runs).into_iter().filter(|p| p.is_dir()) {
        for p in entries(&month) {
            let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let id = name.strip_prefix(&format!("{TOOL_ID}_")).unwrap_or(&name).strip_suffix(".json").unwrap_or("");
            // 実行番号の形をしていて、PC 名が最後まで同じものだけ
            let mine = name.ends_with(&end) && RUN_ID_RE.is_match(id) && id.splitn(3, '-').nth(2) == Some(host);
            if mine && id < stamp.as_str() && std::fs::remove_file(&p).is_ok() {
                n += 1;
            }
        }
        let _ = std::fs::remove_dir(&month); // 空の時だけ消える
    }
    if n > 0 {
        for idx in [runs.join(index_name(host)), runs.join(format!("index_{host}.jsonl"))] {
            let Ok(text) = std::fs::read_to_string(&idx) else { continue };
            let keep: Vec<&str> = text
                .lines()
                .filter(|l| serde_json::from_str::<Value>(l).is_ok_and(|v| v["run_id"].as_str().unwrap_or("") >= stamp.as_str()))
                .collect();
            if keep.is_empty() {
                let _ = std::fs::remove_file(&idx);
            } else {
                let _ = replace_file(&idx, &(keep.join("\n") + "\n"));
            }
        }
    }
    let _ = std::fs::remove_dir(&runs);
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 同じ秒に始めても番号が重ならない() {
        let a = new_run_id("");
        let head = &a[..15];
        let b = new_run_id(&format!("{head}_7-PC")); // 別の起動がこの秒に 7 回目まで使った
        if let Some(r) = b.strip_prefix(head) {
            assert!(r[1..].split('-').next().unwrap().parse::<u32>().unwrap() >= 8, "{b}");
        }
        assert_ne!(b, new_run_id(&b));
        assert!(RUN_ID_RE.is_match(&b));
    }
}
