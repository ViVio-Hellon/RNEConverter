//! 失敗の分類と、なぜなぜ分析の材料づくり。
//!
//! - classify()   : 失敗の種類と段階からエラーコードを決める（例: SYM-004 = SymNavi の結果が届かない）
//! - CATALOG      : エラーコードごとの意味と「なぜ？」の候補（確かめ方つき）。assets/diagnose_catalog.json
//! - analyze()    : 実行記録から、記録で分かる事実・前回成功時からの変化・再発状況を拾う
//! - sheet_text() : なぜなぜ分析シート（貼り付け用テキスト）
//!
//! 候補は「よくある原因」の一覧であって答えではない。事実（記録）で 1 つずつ確かめて絞る。
//! 分析は表示のたびに作り直すので、ここを直せば過去の記録にも新しい候補が出る。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};

use crate::config::int_of;
use crate::error::{Error, Kind};
use crate::pyfmt::{comma, py_eq, py_str, truthy};

static NULL: Value = Value::Null;

pub fn phase_label(name: &str) -> &str {
    match name {
        "prepare" | "" => "準備",
        "extract" => "抽出（SymNavi）",
        "convert" => "変換",
        "build" => "SQLite 生成",
        "publish" => "配布",
        "backup" => "バックアップ",
        other => other,
    }
}

pub fn classify(e: &Error, phase: &str) -> String {
    if !e.code.is_empty() {
        return e.code.clone();
    }
    match (e.kind, phase) {
        (Kind::LockHeld, _) => if e.message.contains("別の PC") { "LCK-002" } else { "LCK-001" },
        (Kind::Publish, _) => if e.message.contains("到達") { "PUB-001" } else { "PUB-002" },
        (Kind::TsvFormat, _) => "TSV-001",
        (Kind::Config, _) => "CFG-001",
        (Kind::NoSpace, _) => "ENV-001",
        (_, "extract") => "SYM-099",
        (_, "convert") => "TSV-001",
        (_, "build") => "DB-001",
        (Kind::Permission, "publish") => "PUB-002",
        (_, "publish") => "PUB-001",
        _ => "UNK-000",
    }
    .into()
}

static CATALOG: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("../assets/diagnose_catalog.json")).expect("catalog"));

fn entry(code: &str) -> &'static Value {
    CATALOG.get(code).unwrap_or_else(|| &CATALOG["UNK-000"])
}

pub fn title_of(code: &str) -> &'static str {
    entry(code)["title"].as_str().unwrap_or("")
}

fn candidates(rec: &Value, code: &str, phase: &str) -> Vec<Value> {
    let mut c = list(entry(code), "candidates").to_vec();
    if code == "SYM-006" && s(at(rec, "environment"), "python_exe").contains("WindowsApps") {
        // Microsoft Store 版の Python で動かしていた頃の記録だけ（今の版では起きない）
        c.splice(0..0, list(&CATALOG["_store_python"], "candidates").iter().cloned());
    }
    if code == "CAN-001" && phase == "extract" {
        // 待ちきれずに止めた場合も、止まっていた理由は「結果が届かない」と同じ候補で調べる
        c.extend_from_slice(list(entry("SYM-004"), "candidates"));
    }
    c
}

// ---------------- 記録の読み方 ----------------
fn at<'a>(v: &'a Value, k: &str) -> &'a Value {
    v.get(k).unwrap_or(&NULL)
}
fn list<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}
/// 文字（無ければ空）
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}
fn n(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}
/// そのまま表示する時（無ければ None）
fn show(v: &Value, k: &str) -> String {
    py_str(at(v, k))
}
fn day(v: &str) -> String {
    v.replace('T', " ")
}

fn kv(text: &str) -> HashMap<&str, &str> {
    static KV: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\w+)=(\S+)").unwrap());
    KV.captures_iter(text).map(|c| (c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str())).collect()
}

fn val<'a>(m: &HashMap<&str, &'a str>, k: &str) -> &'a str {
    m.get(k).copied().unwrap_or("?")
}

fn fmt_size(v: Option<i64>) -> String {
    match v {
        None => "?".into(),
        Some(n) if n < 0 => "無し".into(),
        Some(n) => format!("{} bytes", comma(n)),
    }
}

/// その出力を処理していた間のログ行。行に出力名が付いていればそれで、無い古い記録は時刻で分ける
fn events_for<'a>(rec: &'a Value, item: &Value) -> Vec<&'a Value> {
    let events = list(rec, "events");
    if events.iter().any(|e| e.get("item").is_some()) {
        return events.iter().filter(|e| at(e, "item") == at(item, "output")).collect();
    }
    let t0 = n(item, "t");
    let t1 = list(rec, "items").iter().map(|i| n(i, "t")).filter(|t| *t > t0).fold(f64::INFINITY, f64::min);
    events.iter().filter(|e| (t0..t1).contains(&n(e, "t"))).collect()
}

/// SymNavi 連携の出力行（Excel 経由 [symnavi_dde] / 直接 [dde]）を (時刻, 行) で返す
fn dde_lines<'a>(events: &[&'a Value]) -> Vec<(f64, &'a str)> {
    events
        .iter()
        .filter_map(|e| {
            let m = s(e, "msg");
            ["[symnavi_dde] ", "[dde] "].iter().find_map(|tag| m.split_once(tag)).map(|(_, l)| (n(e, "t"), l))
        })
        .collect()
}

pub fn symnavi_facts(events: &[&Value]) -> Vec<String> {
    let mut facts = Vec::new();
    let tl = dde_lines(events);
    let dde: Vec<&str> = tl.iter().map(|l| l.1).collect();
    let first = |p: &str| dde.iter().find(|l| l.starts_with(p)).copied();
    let all = |p: &str| dde.iter().filter(|l| l.starts_with(p)).copied().collect::<Vec<_>>();
    if !dde.is_empty() {
        let direct = events.iter().any(|e| s(e, "msg").contains("[dde] "));
        facts.push(format!("SymNavi との連携方式: {}", if direct { "直接（Excel を使わない）" } else { "Excel 経由" }));
    }
    let waits = all("connect wait");
    if let Some(ok) = first("connect ok") {
        facts.push(format!("SymNavi への接続: できた（{} 秒）", val(&kv(ok), "sec")));
    } else if let Some(r) = first("connect reuse") {
        facts.push(format!("SymNavi への接続: 起動済みの SymNavi を続けて使った（{} 本目。起動・ログインは省略）", val(&kv(r), "n")));
    } else if !waits.is_empty() || first("connect failed").is_some() {
        let last = waits.last().map(|l| val(&kv(l), "sec").to_string()).unwrap_or_else(|| "?".into());
        facts.push(format!("SymNavi への接続: できなかった（{last} 秒まで待った）"));
    }
    for (name, label) in [("open", "RNE を開く指示"), ("save", "保存の指示")] {
        let busy = all(&format!("cmd {name} busy"));
        if !busy.is_empty() {
            facts.push(format!("{label}: SymNavi が「忙しい」と {} 回返した（ログイン中・処理中の疑い）", busy.len()));
        }
        let refused = all(&format!("cmd {name} notprocessed"));
        if let Some(last) = refused.last() {
            facts.push(format!("{label}: SymNavi が「処理しない」と {} 回返したので送り直した（最後は送り始めから {} 秒）", refused.len(), val(&kv(last), "waited")));
        }
        for l in &dde {
            if l.starts_with(&format!("cmd {name} ok")) {
                let m = kv(l);
                let mut took = m.get("sec").map(|x| format!("、{x} 秒で返答")).unwrap_or_default();
                if let Some(tries) = m.get("tries").filter(|t| **t != "1") {
                    took += &format!("（{tries} 回目、送り始めから {} 秒）", val(&m, "waited"));
                }
                facts.push(format!("{label}: 受け付けられた{took}"));
            }
            if let Some(rest) = l.strip_prefix(&format!("cmd {name} error")) {
                facts.push(format!("{label}: 処理されなかった（{}）", rest.trim_matches([' ', '='])));
            }
        }
    }
    if let Some(l) = all("wait ").last() {
        let m = kv(l);
        let mut text = format!(
            "結果待ち: 最後の確認は {} 秒（上限 {} 秒）。保存ファイル {}",
            val(&m, "sec"), val(&m, "limit"), fmt_size(m.get("file").and_then(|f| f.parse().ok()))
        );
        if let Some(own) = m.get("own_books") {
            text += &format!("、裏の Excel のブック {own} 冊、開いている Excel の保存前ブック {} 冊", val(&m, "other_books"));
        }
        facts.push(text);
    }
    for l in &dde {
        if l.starts_with("found workbook") {
            facts.push(format!("Excel にブックが届いた: {l}"));
        }
        if l.starts_with("output ok") {
            facts.push(format!("結果の受け取り: できた（{}）", val(&kv(l), "via").trim_end_matches(':')));
        }
        if l.starts_with("output missing") {
            facts.push("結果の受け取り: できなかった（保存ファイルができていない）".into());
        }
    }
    // 保存の指示がすぐ返ったか（旧 VBA では保存に 15〜30 秒かかっていた = 問い合わせが動いていない疑い）
    if let Some((t, l)) = tl.iter().find(|l| l.1.starts_with("cmd save ok")) {
        let t_conn = tl.iter().find(|l| l.1.starts_with("connect ok")).map(|l| l.0);
        let quick = match kv(l).get("sec") {
            Some(x) => x.parse::<f64>().is_ok_and(|v| v < 2.0),
            None => t_conn.is_some_and(|c| t - c < 2.0),
        };
        if quick && first("output ok").is_none() {
            facts.push("保存の指示がすぐ（2 秒未満で）返ったのに結果が無い（旧 VBA では保存に 15〜30 秒）。SymNavi が命令を受け流し、問い合わせが動いていない疑い".into());
        }
    }
    let msgs: Vec<&str> = events.iter().map(|e| s(e, "msg")).collect();
    let starts = |m: &str, heads: &[&str]| heads.iter().any(|h| m.starts_with(h));
    let pick = |f: &dyn Fn(&str) -> bool| msgs.iter().filter(|m| f(m)).map(|m| m.to_string()).collect::<Vec<_>>();
    facts.extend(pick(&|m| starts(m, &["抽出の内訳", "比べる ", "API と比べる", "拡張 API"])));
    facts.extend(pick(&|m| m.contains("の画面が出ました") || m.contains("の画面が変わりました")).into_iter().take(12));
    if msgs.iter().any(|m| m.contains("SymNavi の画面が") && m.contains("出ませんでした")) {
        facts.push("SymNavi の画面が出ないまま命令を送った".into());
    }
    for m in msgs {
        if m.contains("[xls_to_tsv]") && (m.to_lowercase().contains("error") || m.contains("失敗")) {
            facts.push(format!("xls の読込: {}", m.split_once("] ").map(|x| x.1).unwrap_or(m)));
        }
        if starts(m, &["失敗したため", "残っていたツールの Excel を終了させました", "SymNavi の小窓を記録して OK を押しました", "SymNavi の起動画面が出ていたため"]) {
            facts.push(m.into());
        }
    }
    facts
}

fn counts(env: &Value, k: &str) -> Vec<(String, i64)> {
    at(env, k).as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_i64().unwrap_or(0))).collect()).unwrap_or_default()
}

fn item_facts(rec: &Value, item: &Value) -> Vec<String> {
    let mut facts = Vec::new();
    let rf = at(item, "rne_file");
    if truthy(Some(rf)) {
        let path = show(item, "rne_path");
        facts.push(match rf.get("exists") {
            Some(Value::Bool(true)) => format!("RNE: {path}（{}、更新 {}）", fmt_size(int_of(at(rf, "size"))), day(s(rf, "modified"))),
            Some(Value::Bool(false)) => format!("RNE: {path} は無かった（{}）", s(rf, "error")),
            _ => format!("RNE: {path} の確認に応答がなかった（{}）", s(rf, "error")),
        });
    }
    for ph in list(item, "phases") {
        let sec = at(ph, "seconds").as_f64().map(|x| format!("{x:.1}")).unwrap_or_else(|| "?".into());
        facts.push(format!(
            "段階 {}: 開始 +{:.0} 秒、所要 {sec} 秒。最後の表示「{}」{}",
            phase_label(s(ph, "name")), n(ph, "t"), s(ph, "last_text"), if truthy(ph.get("failed")) { " ← ここで失敗" } else { "" }
        ));
    }
    facts.extend(symnavi_facts(&events_for(rec, item)));
    let env = at(rec, "environment");
    let (pb, pa) = (counts(env, "processes_before"), counts(env, "processes_after"));
    for (name, k) in &pb {
        if !name.eq_ignore_ascii_case("cscript.exe") && *k != 0 {
            facts.push(format!("実行前から {name} が {k} 個動いていた"));
        }
    }
    for (name, k) in &pa {
        let before = pb.iter().find(|x| x.0 == *name).map(|x| x.1).unwrap_or(0);
        if *k > before {
            facts.push(format!("実行後に {name} が {} 個増えて残っていた（実行前 {before} → 実行後 {k}）", k - before));
        }
    }
    for (when, procs, vis) in [("実行前", &pb, "excel_with_window_before"), ("実行後", &pa, "excel_with_window_after")] {
        let x = procs.iter().find(|x| x.0 == "EXCEL.EXE").map(|x| x.1);
        if let (Some(x), Some(v)) = (x, at(env, vis).as_i64()) {
            if x > v {
                facts.push(format!("{when}: 画面の無い（見えない）Excel が {} 個あった（EXCEL.EXE {x} 個、画面のある Excel {v} 個）。以前のツールの Excel が残っている可能性", x - v));
            }
        }
    }
    if let Some(mb) = at(env, "work_free_mb").as_i64().filter(|m| *m < 1024) {
        facts.push(format!("作業フォルダの空きが少ない: {} MB", comma(mb)));
    }
    facts
}

// ---------------- 変化と再発 ----------------
fn flat_settings(snap: &Value) -> BTreeMap<String, Value> {
    let mut out: BTreeMap<String, Value> =
        snap.as_object().into_iter().flatten().filter(|(k, _)| *k != "rne_list").map(|(k, v)| (k.clone(), v.clone())).collect();
    for r in list(snap, "rne_list") {
        let on = if truthy(r.get("enabled")) { "有効" } else { "無効" };
        out.insert(format!("rne_list[{}]", show(r, "output")), json!(format!("{}（{on}）", show(r, "rne"))));
    }
    out
}

fn changes_since(rec: &Value, item: &Value, ok_rec: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let ok_item = list(ok_rec, "items").iter().find(|i| at(i, "output") == at(item, "output")).unwrap_or(&NULL);
    for (k, label) in [("host", "PC"), ("user", "利用者"), ("version", "ツールの版"), ("build", "ツールの中身（build）")] {
        if at(rec, k) != at(ok_rec, k) {
            out.push(format!("{label}: {} → {}", show(ok_rec, k), show(rec, k)));
        }
    }
    let (a, b) = (flat_settings(at(ok_rec, "settings")), flat_settings(at(rec, "settings")));
    for k in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
        let (x, y) = (a.get(k), b.get(k));
        if !py_eq(x.unwrap_or(&NULL), y.unwrap_or(&NULL)) {
            let t = |v: Option<&Value>| v.map(py_str).unwrap_or_else(|| "（無し）".into());
            out.push(format!("設定 {k}: {} → {}", t(x), t(y)));
        }
    }
    let (ra, rb) = (at(ok_item, "rne_file"), at(item, "rne_file"));
    if truthy(Some(ra)) && truthy(Some(rb)) && at(ra, "modified") != at(rb, "modified") {
        out.push(format!(
            "RNE ファイルが更新されていた: {} → {}（{} → {}）",
            show(ra, "modified"), show(rb, "modified"), fmt_size(int_of(at(ra, "size"))), fmt_size(int_of(at(rb, "size")))
        ));
    }
    let (pa, pb) = (counts(at(ok_rec, "environment"), "processes_before"), counts(at(rec, "environment"), "processes_before"));
    for name in pa.iter().chain(&pb).map(|x| &x.0).collect::<BTreeSet<_>>() {
        let of = |v: &[(String, i64)]| v.iter().find(|x| x.0 == *name).map(|x| x.1).unwrap_or(0);
        if of(&pa) != of(&pb) && !name.eq_ignore_ascii_case("cscript.exe") {
            out.push(format!("実行前の {name} の数: {} → {}", of(&pa), of(&pb)));
        }
    }
    for p in list(item, "phases") {
        let prev = list(ok_item, "phases").iter().rev().find(|x| at(x, "name") == at(p, "name")).map(|x| n(x, "seconds")).unwrap_or(0.0);
        let sec = n(p, "seconds");
        if prev != 0.0 && sec > prev * 1.5 + 5.0 {
            out.push(format!("{} の所要: 前回成功時 {prev:.0} 秒 → 今回 {sec:.0} 秒", phase_label(s(p, "name"))));
        }
    }
    out
}

/// 同じ出力・同じコードの失敗が直近 30 日に何回あったか（history は summary の一覧）
fn recurrence(history: &[Value], output: &str, code: &str, before: &str) -> Value {
    const DAYS: i64 = 30;
    const FMT: &str = "%Y-%m-%dT%H:%M:%S";
    let since = chrono::NaiveDateTime::parse_from_str(before, FMT).map(|t| (t - chrono::Duration::days(DAYS)).format(FMT).to_string()).unwrap_or_default();
    let (mut same, mut ok, mut hosts) = (Vec::new(), 0, BTreeSet::new());
    for r in history {
        let st = s(r, "started");
        if st.is_empty() || st > before || st < since.as_str() {
            continue;
        }
        for it in list(r, "items").iter().filter(|i| s(i, "output") == output) {
            match s(it, "status") {
                "error" if s(it, "code") == code => {
                    same.push(st);
                    hosts.insert(s(r, "host"));
                }
                "ok" => ok += 1,
                _ => {}
            }
        }
    }
    same.sort();
    hosts.remove("");
    json!({"days": DAYS, "count": same.len(), "first": same.first(), "ok_count": ok, "hosts": hosts})
}

/// history は新しい順
fn last_ok<'a>(history: &'a [Value], output: &str, before: &str) -> Option<&'a Value> {
    history.iter().find(|r| s(r, "started") < before && list(r, "items").iter().any(|i| s(i, "output") == output && s(i, "status") == "ok"))
}

// ---------------- まとめ ----------------
/// 失敗した出力ごとに、なぜなぜの材料をまとめる。load(run_id) は前回成功時の記録の読み出し
pub fn analyze(rec: &Value, history: &[Value], load: &dyn Fn(&str) -> Option<Value>) -> Value {
    let started = s(rec, "started");
    let failed: Vec<&Value> = list(rec, "items").iter().filter(|i| ["error", "cancelled"].contains(&s(i, "status"))).collect();
    let code_of = |i: &Value| {
        let c = s(at(i, "error"), "code");
        match c {
            "" if s(i, "status") == "cancelled" => "CAN-001".to_string(),
            "" => "UNK-000".into(),
            c => c.into(),
        }
    };
    let codes: Vec<String> = failed.iter().map(|i| code_of(i)).collect();
    let mut out = Vec::new();
    for (it, code) in failed.iter().zip(&codes) {
        let (e, output) = (at(it, "error"), s(it, "output"));
        let prev = last_ok(history, output, started);
        let prev_rec = prev.and_then(|p| load(s(p, "run_id")));
        let phase = Some(s(e, "phase")).filter(|p| !p.is_empty()).unwrap_or(s(it, "phase"));
        let message = match s(e, "message") {
            "" if s(it, "status") == "cancelled" => "利用者が中断しました",
            m => m,
        };
        let tail: Vec<String> = events_for(rec, it).iter().map(|ev| format!("+{:.1}s {} {}", n(ev, "t"), s(ev, "lv"), s(ev, "msg"))).collect();
        let mut a = json!({
            "output": output, "code": code, "title": title_of(code), "phase": phase, "phase_label": phase_label(phase), "message": message,
            "chain": list(e, "chain"), "traceback": s(e, "traceback"), "facts": item_facts(rec, it), "candidates": candidates(rec, code, phase),
            "last_ok": prev.map(|p| json!({"run_id": at(p, "run_id"), "started": at(p, "started"), "host": at(p, "host")})),
            "changes": prev_rec.map(|p| changes_since(rec, it, &p)).unwrap_or_default(),
            "recurrence": recurrence(history, output, code, started),
            "tail": &tail[tail.len().saturating_sub(40)..],
        });
        if codes.len() > 1 && codes.iter().all(|c| c == code) {
            a["common"] = json!(format!("この実行では {} 本すべてが同じ {code} で失敗しています（RNE ごとの問題より、共通の原因を先に疑う）", codes.len()));
        }
        out.push(a);
    }
    for oe in list(rec, "other_errors") {
        let code = s(oe, "code");
        out.push(json!({
            "output": at(oe, "where"), "code": code, "title": title_of(code), "phase": "", "phase_label": "", "message": at(oe, "message"),
            "chain": [], "traceback": "", "facts": [], "candidates": list(entry(code), "candidates"), "last_ok": null, "changes": [],
            "recurrence": {"count": 0, "days": 30, "ok_count": 0, "hosts": []}, "tail": [],
        }));
    }
    json!({"run_id": at(rec, "run_id"), "result": at(rec, "result"), "items": out})
}

/// なぜなぜ分析シート（Excel やメールに貼る用）。事実は記録から、なぜ 1〜5 と対策は人が書く
pub fn sheet_text(rec: &Value, analysis: &Value) -> String {
    let or_dash = |k: &str| Some(s(rec, k)).filter(|v| !v.is_empty()).unwrap_or("-").to_string();
    let result = match s(rec, "result") {
        "ok" => "成功",
        "partial" => "一部失敗",
        "error" => "失敗",
        "cancelled" => "中断",
        "running" => "実行中",
        other => other,
    };
    let mut l: Vec<String> = vec![
        format!("【なぜなぜ分析】RNE Converter 実行番号 {}", show(rec, "run_id")),
        format!("発生日時　: {} 〜 {}（{} 秒）", day(s(rec, "started")), day(s(rec, "finished")), show(rec, "seconds")),
        format!("PC / 利用者: {} / {}　ツール v{}（{}）　起動元 {}", show(rec, "host"), show(rec, "user"), show(rec, "version"), or_dash("build"), or_dash("trigger")),
        format!("結果　　　: {result}（rc={}）", show(rec, "rc")),
    ];
    let ok: Vec<String> = list(rec, "items").iter().filter(|i| s(i, "status") == "ok").map(|i| format!("{}（{} 行）", show(i, "output"), show(i, "rows"))).collect();
    if !ok.is_empty() {
        l.push(format!("成功した出力: {}", ok.join("、")));
    }
    let items = list(analysis, "items");
    for a in items {
        l.extend([String::new(), "━".repeat(30), format!("■ 現象: {} — {}（{}）", show(a, "output"), show(a, "title"), show(a, "code"))]);
        if !s(a, "phase_label").is_empty() {
            l.push(format!("  発生箇所: {}", s(a, "phase_label")));
        }
        l.push(format!("  メッセージ: {}", show(a, "message")));
        if !s(a, "common").is_empty() {
            l.push(format!("  ※ {}", s(a, "common")));
        }
        let rc = at(a, "recurrence");
        if n(rc, "count") > 0.0 {
            let hosts: Vec<&str> = list(rc, "hosts").iter().filter_map(Value::as_str).collect();
            l.push(format!(
                "  再発: 直近 {} 日で同じ失敗 {} 回（初回 {}、PC: {}）。同じ期間の成功 {} 回",
                show(rc, "days"), show(rc, "count"), day(s(rc, "first")), if hosts.is_empty() { "-".into() } else { hosts.join(", ") }, show(rc, "ok_count")
            ));
        }
        let mut bullets = |title: String, rows: &[Value], none: &str| {
            l.push(title);
            l.extend(rows.iter().map(|f| format!("   ・{}", py_str(f))));
            if rows.is_empty() {
                l.push(format!("   ・{none}"));
            }
        };
        bullets("\n  ▼ 事実（記録から）".into(), list(a, "facts"), "（記録なし）");
        let lo = at(a, "last_ok");
        if lo.is_null() {
            l.push("  ▼ 前回成功: 記録の範囲には見つかりません".into());
        } else {
            let title = format!("  ▼ 前回成功（{}、{}、{}）からの変化", day(s(lo, "started")), show(lo, "host"), show(lo, "run_id"));
            bullets(title, list(a, "changes"), "（記録上の変化なし）");
        }
        l.push("  ▼ 原因の候補（確かめ方）".into());
        for c in list(a, "candidates") {
            l.extend([format!("   □ {}", s(c, "cause")), format!("      → {}", s(c, "check"))]);
        }
        l.push("\n  ▼ なぜなぜ（事実で確かめながら書く）".into());
        l.extend((1..6).map(|k| format!("   なぜ{k}: ")));
        l.extend(["   真因　: ", "   対策（応急）: ", "   対策（再発防止）: ", "   確認者 / 日付: "].map(String::from));
    }
    if items.is_empty() {
        l.push("\n失敗はありません。".into());
    }
    l.push(format!("\n詳細ログ: 実行番号 {} の行（テキストログで検索）", show(rec, "run_id")));
    l.join("\n")
}
