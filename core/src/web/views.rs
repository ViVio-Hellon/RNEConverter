//! 画面に見せる情報（必要なもの・履歴・データ確認・RNE の場所）。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use super::checks::{ask, write_error};
use super::{settings_api, App, Query};
use crate::config::{expand_path, resolve_rne};
use crate::config_store::{self as store, text_of};
use crate::error::{within, Result};
use crate::logsetup;
use crate::pyfmt::{iso, truthy};
use crate::store::{browse, publisher::resolve_current};
use crate::{diagnose, runlog};

const SHORT: Duration = Duration::from_secs(3);

/// 有無を 3 秒までで確かめる
fn exists(p: &Path, dir: bool) -> &'static str {
    let q = p.to_path_buf();
    match within(SHORT, move || if dir { q.is_dir() } else { q.is_file() }) {
        Some(true) => "ok",
        Some(false) => "missing",
        None => "timeout",
    }
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

impl App {
    pub(super) fn last_run(&self) -> Value {
        let rec = std::fs::read(self.paths.runtime.join("last_run.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let Some(rec) = rec.filter(Value::is_object) else { return Value::Null };
        let list = |k: &str| rec.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
        json!({
            "started": rec["started"], "finished": rec["finished"], "run_id": rec["run_id"], "result": rec["result"],
            "errors": list("errors").into_iter().take(20).collect::<Vec<_>>(),
            "results": list("results").into_iter().filter(|r| r.get("output").is_some()).take(50).collect::<Vec<_>>(),
        })
    }

    /// 保存済みの設定で、実行に要るもの（RNE・SymNavi・ログイン・出力先）がそろっているか、何が作られるか
    pub(super) fn requirements(&self) -> Result<Value> {
        let form = settings_api::load_form(&self.paths)?;
        let res = &form["resolved"];
        let mode = s(&form["extract"]["mode"]);
        let rne_dir = Path::new(s(&res["rne_dir"]));
        let mut items = vec![json!({"key": "rne_dir", "label": "RNE ファイルのフォルダ", "value": rne_dir, "state": exists(rne_dir, true), "where": "参照先"})];
        if mode == "symnavi" {
            let exe = Path::new(s(&form["symnavi"]["exe"]));
            items.push(json!({"key": "symnavi", "label": "SymNavi.exe", "value": exe, "state": exists(exe, false), "where": "参照先"}));
            let (id, pass) = (s(&form["credentials"]["id"]), truthy(form["credentials"].get("has_password")));
            let value = format!(
                "{}{}",
                if id.is_empty() { "ID 未登録".into() } else { format!("ID {id}") },
                if pass { "・パスワード登録済み" } else { "・パスワード未登録" }
            );
            let state = if !id.is_empty() && pass { "ok" } else { "missing" };
            items.push(json!({"key": "cred", "label": "SymNavi のログイン", "value": value, "state": state, "where": "認証"}));
        }
        let save = s(&res["save_dir"]);
        let state = if save.is_empty() {
            "missing"
        } else {
            match ask(Path::new(save), |p| p.is_dir().then(|| write_error(p).is_none())) {
                None => "timeout",
                Some(None) => "missing",
                Some(Some(true)) => "ok",
                Some(Some(false)) => "readonly",
            }
        };
        let shown = if save.is_empty() { "（未設定）" } else { save };
        items.push(json!({"key": "save_dir", "label": "出力先（配布先フォルダ）", "value": shown, "state": state, "where": "出力先"}));

        let o = &form["output"];
        let on = |k: &str| truthy(o.get(k));
        let outputs: Vec<Value> = form["rne_list"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| {
                let (name, rne) = (text_of(r.get("output")), text_of(r.get("rne")));
                let mut files = Vec::new();
                if !save.is_empty() && !name.is_empty() {
                    for (want, ext) in [
                        (on("write_sqlite"), "sqlite3"), (on("also_write_csv"), "csv"), (on("also_write_parquet"), "parquet"),
                        (on("write_sqlite") && on("write_pointer"), "current.json"),
                    ] {
                        if want {
                            files.push(Path::new(save).join(format!("{name}.{ext}")));
                        }
                    }
                }
                let path = if rne.is_empty() { PathBuf::new() } else { resolve_rne(rne_dir, &rne) };
                let state = if rne.is_empty() { "missing" } else { exists(&path, false) };
                json!({"output": name, "enabled": r.get("enabled").is_none_or(|v| truthy(Some(v))), "rne": rne, "rne_path": path, "rne_state": state, "files": files})
            })
            .collect();
        let mut enabled = outputs.iter().filter(|o| o["enabled"] == true).peekable();
        let ready = items.iter().all(|i| i["state"] == "ok") && enabled.peek().is_some() && enabled.all(|o| o["rne_state"] == "ok");
        Ok(json!({"items": items, "outputs": outputs, "ready": ready, "mode": mode, "data_dir": res["data_dir"], "user_settings": res["user_settings"]}))
    }

    /// 設定タブの入力（保存前でもよい）から、各 RNE ファイルの実際の場所と有無を返す
    pub(super) fn resolve_rne(&self, data: &Value) -> Value {
        let dir = PathBuf::from(expand_path(&text_of(data.get("rne_dir")), &self.paths));
        let rows = data.get("rows").and_then(Value::as_array).into_iter().flatten().take(50);
        let items: Vec<Value> = rows
            .map(|n| {
                let name = text_of(Some(n));
                if name.is_empty() {
                    return json!({"rne": "", "path": "", "exists": false, "state": "empty"});
                }
                let p = resolve_rne(&dir, &name);
                let state = exists(&p, false);
                json!({"rne": name, "path": p, "exists": state == "ok", "state": state})
            })
            .collect();
        json!({"rne_dir": if dir.as_os_str().is_empty() { Path::new(".") } else { &dir }, "items": items})
    }

    // ---------- 履歴（実行記録・なぜなぜ） ----------
    pub(super) fn runs(&self, q: &Query) -> Value {
        let (target, local) = (logsetup::read_log_config(&self.paths).dir, &self.paths.logs);
        let limit = q.get("limit", "200").parse::<i64>().unwrap_or(200).clamp(1, 1000) as usize;
        let mut res = runlog::list_runs(&target, local, limit, q.get("failed", "") == "1", &q.get("host", ""));
        for it in res["runs"].as_array_mut().into_iter().flatten().flat_map(|r| r.get_mut("items").and_then(Value::as_array_mut)).flatten() {
            let code = s(&it["code"]).to_string();
            if !code.is_empty() {
                it["title"] = json!(diagnose::title_of(&code));
            }
        }
        res["dir"] = json!(target);
        res["local"] = json!(local);
        res["this_host"] = json!(crate::sys::host_name());
        res
    }

    pub(super) fn run_detail(&self, id: &str) -> Result<(u16, Value)> {
        let (target, local) = (logsetup::read_log_config(&self.paths).dir, &self.paths.logs);
        let found = runlog::load_run(id, &target, local)?;
        let history = runlog::list_runs(&target, local, 100_000, false, "")["runs"].as_array().cloned().unwrap_or_default();
        let rec = match found {
            Some(r) => r,
            None => match history.iter().find(|r| r["run_id"] == id) {
                None => return Ok((404, json!({"error": format!("実行記録が見つかりません: {id}")}))),
                // 一覧（index）には残っているが、詳しい記録のファイルが無い。分かる範囲（要約）で見せる
                Some(summary) => from_summary(id, summary, &target),
            },
        };
        let cache = RefCell::new(HashMap::<String, Option<Value>>::new());
        let load = |rid: &str| {
            cache.borrow_mut().entry(rid.into()).or_insert_with(|| runlog::load_run(rid, &target, local).ok().flatten()).clone()
        };
        let analysis = diagnose::analyze(&rec, &history, &load);
        let sheet = diagnose::sheet_text(&rec, &analysis);
        let phases: serde_json::Map<String, Value> =
            ["prepare", "extract", "convert", "build", "publish", "backup", ""].map(|p| (p.into(), json!(diagnose::phase_label(p)))).into_iter().collect();
        Ok((200, json!({"record": rec, "analysis": analysis, "sheet": sheet, "phases": phases})))
    }

    // ---------- データ確認 ----------
    /// 出力名 → 開くファイル。**RNE 一覧の出力名だけ**（任意のパスは開かせない）。
    /// 配布先に届かなければ、この PC の控え（<データの場所>\backup）を出す
    fn data_files(&self, only: Option<&str>) -> Result<Vec<Value>> {
        let raw = store::load_raw_settings(&self.paths)?;
        let save = expand_path(&text_of(raw.get("output").and_then(|o| o.get("save_dir"))), &self.paths);
        let mut out = Vec::new();
        for r in store::load_raw_rne_list(&self.paths)? {
            let name = text_of(r.get("output"));
            if name.is_empty() || only.is_some_and(|o| o != name) {
                continue;
            }
            let mut cands = Vec::new();
            if !save.is_empty() {
                let (d, n) = (PathBuf::from(&save), name.clone());
                let cur = within(SHORT, move || resolve_current(&d, &n)).unwrap_or_else(|| Path::new(&save).join(format!("{name}.sqlite3")));
                cands.push((cur, "配布先"));
            }
            cands.push((self.paths.backup.join(format!("{name}.sqlite3")), "この PC の控え"));
            let (mut hit, mut note) = (None, String::new());
            for (p, place) in &cands {
                match exists(p, false) {
                    "ok" => {
                        hit = Some((p, *place));
                        break;
                    }
                    "timeout" => note = format!("{place}（{}）の応答がありません", p.parent().unwrap_or(p).display()),
                    _ => {}
                }
            }
            out.push(json!({
                "name": name, "enabled": r.get("enabled").is_none_or(|v| truthy(Some(v))), "path": hit.map_or(&cands[0].0, |h| h.0),
                "where": hit.map_or("", |h| h.1), "exists": hit.is_some(), "note": note,
            }));
        }
        Ok(out)
    }

    pub(super) fn data_list(&self) -> Result<Value> {
        let mut items = self.data_files(None)?;
        for it in items.iter_mut().filter(|i| i["exists"] == true) {
            let p = PathBuf::from(s(&it["path"]));
            let read = (|| {
                let st = std::fs::metadata(&p)?;
                it["size"] = json!(st.len());
                it["modified"] = json!(st.modified()?.duration_since(std::time::UNIX_EPOCH).map(|d| iso(d.as_secs_f64())).ok());
                let m = browse::meta(&p)?;
                it["rows"] = json!(m.get("row_count").and_then(Value::as_str).and_then(|n| n.parse::<u64>().ok()));
                it["generated_at"] = json!(m.get("generated_at"));
                it["source_rne"] = json!(m.get("source_rne"));
                Result::Ok(())
            })();
            if let Err(e) = read {
                it["error"] = json!(format!("読めません: {e}"));
            }
        }
        Ok(json!({"items": items}))
    }

    pub(super) fn data_rows(&self, name: &str, q: &Query) -> Result<(u16, Value)> {
        let files = self.data_files(Some(name))?;
        let Some(f) = files.first() else {
            return Ok((400, json!({"error": format!("出力名がありません: {name}")})));
        };
        if f["exists"] != true {
            return Ok((404, json!({"error": format!("{name} はまだ作られていません（{}）。実行タブで実行してください。", s(&f["path"]))})));
        }
        let (Ok(offset), Ok(limit)) = (q.get("offset", "0").trim().parse(), q.get("limit", "200").trim().parse()) else {
            return Ok((400, json!({"error": "offset / limit は数値で指定してください"})));
        };
        let query = browse::Query { table: q.get("table", ""), query: q.get("q", ""), sort: q.get("sort", ""), desc: q.get("dir", "asc") == "desc", offset, limit };
        match browse::page(Path::new(s(&f["path"])), &query) {
            Err(e) => Ok((500, json!({"error": format!("{name} を読めません: {e}")}))),
            Ok(mut r) => {
                r["name"] = json!(name);
                r["path"] = f["path"].clone();
                r["where"] = f["where"].clone();
                Ok((200, r))
            }
        }
    }
}

/// 一覧の要約から作る、詳しくない記録
fn from_summary(id: &str, sum: &Value, target: &Path) -> Value {
    let mut rec = json!({});
    for k in ["run_id", "host", "user", "version", "build", "trigger", "started", "finished", "seconds", "result", "rc", "errors"] {
        rec[k] = sum.get(k).cloned().unwrap_or(Value::Null);
    }
    let items = sum.get("items").and_then(Value::as_array).into_iter().flatten();
    rec["items"] = items
        .map(|i| {
            let error = if truthy(i.get("code")) { json!({"code": i["code"], "phase": i["phase"], "message": i["message"]}) } else { Value::Null };
            json!({"output": i["output"], "status": i["status"], "rows": i["rows"], "seconds": i["seconds"], "phases": [], "error": error})
        })
        .collect();
    rec["events"] = json!([]);
    let file = target.join("runs").join(id.chars().take(6).collect::<String>()).join(format!("{id}.json"));
    rec["summary_only"] = json!(format!("詳しい記録のファイルが見つからないため、一覧に残っている要約だけを表示しています（{}）。", file.display()));
    rec
}
