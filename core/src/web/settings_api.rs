//! 画面の設定フォーム ⇔ 設定ファイルと credentials.json。
//!
//! - パスワードは**画面に返さない**（登録済みかどうかだけ返す）。空で送られたら変更しない。
//! - revision は保存内容から作る。別のタブが先に保存していたら 409 にして、上書きで消さない。

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Value};
use sha1::{Digest, Sha1};

use crate::config::{expand_path, int_of, log_folder, RECEIVE};
use crate::config_store::{self as store, strings_of, text_of, Obj};
use crate::error::{Error, Kind, Result};
use crate::paths::AppPaths;
use crate::pyfmt::{py_repr, py_str, repr_float, truthy};

/// 入力の誤り（画面には 400 で返す）
#[track_caller]
fn bad(m: impl Into<String>) -> Error {
    Error::new(Kind::Value, m)
}

pub fn revision(p: &AppPaths) -> String {
    let mut h = Sha1::new();
    for f in [store::default_settings_path(p), store::default_rne_list_path(p), store::credentials_path(p), store::user_settings_path(p), store::user_rne_list_path(p)] {
        h.update(std::fs::read(f).unwrap_or_else(|_| b"-".to_vec()));
        h.update(b"\0");
    }
    h.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// 1 つの節。無い項目は既定値
struct Sec<'a>(&'a Value);

impl Sec<'_> {
    fn v(&self, k: &str, d: impl Into<Value>) -> Value {
        self.0.get(k).cloned().unwrap_or_else(|| d.into())
    }
    fn b(&self, k: &str, d: bool) -> bool {
        self.0.get(k).map_or(d, |v| truthy(Some(v)))
    }
    fn t(&self, k: &str) -> String {
        text_of(self.0.get(k))
    }
    fn t_or(&self, k: &str, d: &str) -> String {
        Some(self.t(k)).filter(|t| !t.is_empty()).unwrap_or_else(|| d.into())
    }
    fn int(&self, k: &str, d: i64, name: &str, lo: i64, hi: i64) -> Result<i64> {
        let v = self.v(k, d);
        let n = int_of(&v).ok_or_else(|| bad(format!("{name} は整数で入力してください（{}）", py_repr(&v))))?;
        if !(lo..=hi).contains(&n) {
            return Err(bad(format!("{name} は {lo}〜{hi} で入力してください（{n}）")));
        }
        Ok(n)
    }
    fn float(&self, k: &str, d: f64, name: &str, lo: i64, hi: i64) -> Result<f64> {
        let v = self.v(k, d);
        let n = v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()));
        let n = n.ok_or_else(|| bad(format!("{name} は数値で入力してください（{}）", py_repr(&v))))?;
        if !(lo as f64..=hi as f64).contains(&n) {
            return Err(bad(format!("{name} は {lo}〜{hi} で入力してください（{}）", repr_float(n))));
        }
        Ok(n)
    }
    fn choice(&self, k: &str, allowed: &[&str], d: &str, name: &str) -> Result<String> {
        let t = self.t_or(k, d);
        if allowed.contains(&t.as_str()) { Ok(t) } else { Err(bad(format!("{name}が不正です: {t}"))) }
    }
}

pub fn load_form(p: &AppPaths) -> Result<Value> {
    let raw = Value::Object(store::load_raw_settings(p)?);
    let null = Value::Null;
    let sec = |k: &str| Sec(raw.get(k).unwrap_or(&null));
    let (out, ex, sy, cs, lk, lg) = (sec("output"), sec("extract"), sec("symnavi"), sec("cscript"), sec("lock"), sec("log"));
    let cred = store::load_credentials(p)?;
    let mut form = json!({
        "output": {
            "save_dir": out.v("save_dir", ""), "table_name": out.v("table_name", "仕掛"), "empty_as_null": out.b("empty_as_null", false),
            "write_sqlite": out.b("write_sqlite", true), "also_write_csv": out.b("also_write_csv", false),
            "also_write_parquet": out.b("also_write_parquet", false), "write_pointer": out.b("write_pointer", false),
            "csv_encoding": out.v("csv_encoding", "cp932"), "keep_versions": out.v("keep_versions", 3),
            "replace_retries": out.v("replace_retries", 10), "replace_wait_sec": out.v("replace_wait_sec", 3),
            "also_write_local_copy": out.b("also_write_local_copy", true),
        },
        "lock": {"share_lock": lk.b("share_lock", true)},
        "extract": {"mode": ex.v("mode", "symnavi"), "rne_dir": ex.v("rne_dir", "{APP_ROOT}/rne"), "tsv_dir": ex.v("tsv_dir", "{APP_ROOT}/rne")},
        "symnavi": {
            "exe": sy.v("exe", r"C:\NAVICL\bin\SymNavi.exe"), "server": sy.v("server", ""), "args": sy.v("args", "-d -u"),
            "sheet_name": sy.v("sheet_name", "Page1"), "startup_wait_sec": sy.v("startup_wait_sec", 30),
            "dde_timeout_sec": sy.v("dde_timeout_sec", 120), "dde_client": sy.v("dde_client", "python"),
            "save_format": sy.v("save_format", "BIFF"), "receive": sy.v("receive", "api"),
            "reuse_session": sy.b("reuse_session", true), "save_dir": sy.v("save_dir", "{DATA}/work"),
        },
        "cscript": {"path": cs.v("path", r"C:\Windows\System32\cscript.exe")},
        "log": {"dir": lg.v("dir", "{DATA}/logs"), "keep_days": lg.v("keep_days", 90), "debug": lg.b("debug", false)},
        "rne_list": store::load_raw_rne_list(p)?,
        "credentials": {"id": cred.id, "has_password": !cred.pass.is_empty()},
    });
    let expand = |v: &Value| expand_path(&text_of(Some(v)), p);
    let log_dir = &form["log"]["dir"];
    form["resolved"] = json!({
        "rne_dir": expand(&form["extract"]["rne_dir"]), "tsv_dir": expand(&form["extract"]["tsv_dir"]), "save_dir": expand(&form["output"]["save_dir"]),
        "credentials_file": store::credentials_path(p), "data_dir": p.base, "user_settings": store::user_settings_path(p),
        "log_dir": if text_of(Some(log_dir)).is_empty() { p.logs.display().to_string() } else { log_folder(&expand(log_dir)) },
        "log_local": p.logs, "symnavi_save_dir": expand(&form["symnavi"]["save_dir"]),
    });
    form["revision"] = json!(revision(p));
    Ok(form)
}

/// 保存して (新しい revision, 変えたことの一覧) を返す。形が不正なら何も書かない
pub fn save_form(p: &AppPaths, form: &Value) -> Result<(String, Vec<String>)> {
    let null = Value::Null;
    let sec = |k: &str| Sec(form.get(k).unwrap_or(&null));
    let (o, e, sy, cs, lk, lg) = (sec("output"), sec("extract"), sec("symnavi"), sec("cscript"), sec("lock"), sec("log"));
    let mode = e.choice("mode", &["symnavi", "tsv_dir"], "symnavi", "抽出方式")?;
    if !(o.b("write_sqlite", true) || o.b("also_write_csv", false) || o.b("also_write_parquet", false)) {
        return Err(bad("出力するファイルを 1 つ以上選んでください（SQLite・CSV・Parquet）"));
    }
    let updates = json!({
        "output": {
            "save_dir": o.t("save_dir"), "table_name": o.t_or("table_name", "仕掛"), "empty_as_null": o.b("empty_as_null", false),
            "write_sqlite": o.b("write_sqlite", true), "also_write_csv": o.b("also_write_csv", false),
            "also_write_parquet": o.b("also_write_parquet", false), "write_pointer": o.b("write_pointer", false),
            "csv_encoding": o.choice("csv_encoding", &["cp932", "utf-8-sig"], "cp932", "CSV の文字コード")?,
            "keep_versions": o.int("keep_versions", 3, "残す世代数", 0, 50)?,
            "replace_retries": o.int("replace_retries", 10, "再試行回数", 1, 100)?,
            "replace_wait_sec": o.float("replace_wait_sec", 3.0, "再試行の待ち秒数", 0, 120)?,
            "also_write_local_copy": o.b("also_write_local_copy", true),
        },
        "lock": {"share_lock": lk.b("share_lock", true)},
        "extract": {"mode": mode, "rne_dir": e.t("rne_dir"), "tsv_dir": e.t("tsv_dir")},
        "symnavi": {
            "exe": sy.t("exe"), "server": sy.t("server"), "args": sy.t_or("args", "-d -u"), "sheet_name": sy.t_or("sheet_name", "Page1"),
            "startup_wait_sec": sy.int("startup_wait_sec", 30, "起動待ち秒数", 1, 600)?,
            "dde_timeout_sec": sy.int("dde_timeout_sec", 120, "保存完了待ち秒数", 10, 3600)?,
            "dde_client": sy.choice("dde_client", &["python", "excel"], "python", "SymNavi との連携方式")?,
            "save_format": sy.choice("save_format", &["TXT", "CSV", "BIFF"], "BIFF", "SymNavi の保存形式")?,
            "receive": sy.choice("receive", &RECEIVE, "api", "SymNavi からの受け取り方")?,
            "reuse_session": sy.b("reuse_session", true), "save_dir": sy.t_or("save_dir", "{DATA}/work"),
        },
        "cscript": {"path": cs.t("path")},
        "log": {"dir": lg.t_or("dir", "{DATA}/logs"), "keep_days": lg.int("keep_days", 90, "ログの保持日数", 1, 3650)?, "debug": lg.b("debug", false)},
    });

    let mut rne_list: Vec<Obj> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (i, r) in form.get("rne_list").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let (n, r) = (i + 1, Sec(r));
        let (rne, output) = (r.t("rne"), r.t("output"));
        if rne.is_empty() && output.is_empty() {
            continue; // 空行は捨てる
        }
        if rne.is_empty() || output.is_empty() {
            return Err(bad(format!("RNE 一覧の {n} 行目: RNE ファイル名と出力名は両方必要です")));
        }
        if output.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
            return Err(bad(format!("RNE 一覧の {n} 行目: 出力名に使えない文字があります（{output}）")));
        }
        if seen.contains(&output.to_uppercase()) {
            return Err(bad(format!("RNE 一覧: 出力名 {output} が重複しています")));
        }
        seen.push(output.to_uppercase());
        let keys: Vec<String> = match r.0.get("key_columns") {
            Some(Value::String(s)) => s.split(',').map(|k| text_of(Some(&json!(k)))).filter(|k| !k.is_empty()).collect(),
            v => strings_of(v),
        };
        let types = r.0.get("type_overrides").filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({}));
        let Value::Object(row) = json!({"enabled": r.b("enabled", true), "rne": rne, "output": output, "key_columns": keys, "type_overrides": types}) else {
            unreachable!()
        };
        rne_list.push(row);
    }

    let cred = sec("credentials");
    let current = store::load_credentials(p)?;
    let new_id = cred.t("id");
    let typed = cred.0.get("password").filter(|v| truthy(Some(v))).map(py_str);
    let new_pass = if cred.b("clear_password", false) { String::new() } else { typed.unwrap_or_else(|| current.pass.clone()) };

    // 何を変えたかを残す（設定の変更は、なぜなぜで「前回と何が違うか」を辿る手がかりになる）
    let (before, before_rne) = (flatten(p)?, rne_view(&store::load_raw_rne_list(p)?));
    // 全部検証してから書く（途中で失敗して半分だけ保存、を避ける）
    store::save_settings(p, updates.as_object().unwrap())?;
    store::save_rne_list(p, &rne_list)?;
    let (after, after_rne) = (flatten(p)?, rne_view(&store::load_raw_rne_list(p)?));
    let show = |m: &BTreeMap<String, Value>, k: &str| m.get(k).map_or_else(|| "（無し）".into(), py_str);
    let mut keys: Vec<&String> = before.keys().chain(after.keys()).collect();
    keys.sort();
    keys.dedup();
    let mut changes: Vec<String> = keys
        .into_iter()
        .filter(|k| match (before.get(*k), after.get(*k)) {
            (Some(a), Some(b)) => !crate::pyfmt::py_eq(a, b),
            _ => true,
        })
        .map(|k| format!("{k}: {} → {}", show(&before, k), show(&after, k)))
        .collect();
    if before_rne != after_rne {
        changes.push(format!("RNE 一覧: {before_rne} → {after_rne}"));
    }
    if new_id != current.id || new_pass != current.pass {
        store::save_credentials(p, &new_id, &new_pass)?;
        if new_id != current.id {
            changes.push("認証: ログイン ID を変更".into());
        }
        if new_pass != current.pass {
            changes.push(format!("認証: パスワードを{}", if new_pass.is_empty() { "削除" } else { "変更" }));
        }
    }
    Ok((revision(p), changes))
}

fn flatten(p: &AppPaths) -> Result<BTreeMap<String, Value>> {
    fn walk(o: &Obj, prefix: &str, out: &mut BTreeMap<String, Value>) {
        for (k, v) in o {
            match v {
                Value::Object(c) => walk(c, &format!("{prefix}{k}."), out),
                _ => drop(out.insert(format!("{prefix}{k}"), v.clone())),
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(&store::load_raw_settings(p)?, "", &mut out);
    Ok(out)
}

fn rne_view(list: &[Obj]) -> String {
    list.iter()
        .map(|r| {
            let on = r.get("enabled").is_none_or(|v| truthy(Some(v)));
            format!("{}{}={}", if on { "" } else { "(無効)" }, text_of(r.get("output")), text_of(r.get("rne")))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// フォルダ選択用。サブフォルダと、指定した拡張子のファイルを返す。空ならドライブ一覧（Windows）
pub fn list_dir(path: &str, exts: &[String]) -> Result<Value> {
    let mut path = path.trim();
    if path.is_empty() {
        if cfg!(windows) {
            let drives: Vec<String> = ('A'..='Z').map(|d| format!("{d}:\\")).filter(|d| Path::new(d).exists()).collect();
            return Ok(json!({"path": "", "parent": null, "dirs": drives, "files": []}));
        }
        path = "/";
    }
    let p = Path::new(path);
    if !p.is_dir() {
        return Err(bad(format!("フォルダがありません: {}", p.display())));
    }
    let mut names: Vec<_> = std::fs::read_dir(p)
        .map_err(|e| bad(format!("フォルダを開けません: {}（{e}）", p.display())))?
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    names.sort_by_cached_key(|n| n.0.to_lowercase());
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    for (name, full) in names {
        if full.is_dir() {
            if !name.starts_with('.') {
                dirs.push(name);
            }
        } else if exts.contains(&full.extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default()) {
            files.push(name);
        }
    }
    dirs.truncate(500);
    files.truncate(500);
    let up = p.parent().map(|x| json!(x)).unwrap_or(if cfg!(windows) { json!("") } else { Value::Null });
    Ok(json!({"path": p, "parent": up, "dirs": dirs, "files": files}))
}
