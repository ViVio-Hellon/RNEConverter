//! 設定ファイルの読み書き。
//!
//! - `<アプリ本体>/config/settings.json, rne_list.json` … 既定値（新しい版で入れ替わる）
//! - `<データの場所>/config/settings.json` … 既定値から**変えた項目だけ**（入れ替えても消えない）
//! - `<データの場所>/config/rne_list.json` … RNE 一覧（画面で保存したら、こちらを使う）
//! - `<データの場所>/config/credentials.json` … SymNavi の ID / パスワード（リポジトリ・共有フォルダには置かない）
//!
//! 書込は一時ファイル → 差し替えで行い、途中で落ちても壊れた JSON を残さない。

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::error::{Error, Kind, OnPath, Result};
use crate::paths::AppPaths;
use crate::pyfmt::{self, dumps_indent, py_eq, strip, truthy};

pub type Obj = Map<String, Value>;

/// 無ければ None。BOM 付きでも読める
pub fn read_json(path: &Path) -> Result<Option<Value>> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = std::fs::read(path).on(path)?;
    let text = std::str::from_utf8(raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw));
    match text.map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(t).map_err(|e| e.to_string())) {
        Ok(v) => Ok(Some(v)),
        Err(e) => Err(Error::new(Kind::Config, format!("設定ファイルの JSON が壊れています: {} ({e})", path.display()))),
    }
}

fn read_obj(path: &Path) -> Result<Obj> {
    Ok(match read_json(path)? {
        Some(Value::Object(o)) => o,
        _ => Obj::new(),
    })
}

pub(crate) fn write_json(path: &Path, data: &Value) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).on(d)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, dumps_indent(data, 2) + "\n").on(&tmp)?;
    std::fs::rename(&tmp, path).on(path)
}

/// 「作るファイル」で外した出力名（1.1.0 から。前はブラウザが覚えていた）。設定の版（revision）には数えない
pub fn picks_path(p: &AppPaths) -> PathBuf {
    p.config.join("picks.json")
}

/// 外した出力名。まだ 1 度も保存していなければ None。壊れていても画面は出す（外したものなし）
pub fn load_picks(p: &AppPaths) -> Option<Vec<String>> {
    let path = picks_path(p);
    if !path.exists() {
        return None;
    }
    let v = read_json(&path).ok().flatten().unwrap_or(Value::Null);
    Some(v["unpicked"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(str::to_string)).collect())
}

pub fn save_picks(p: &AppPaths, unpicked: &[String]) -> Result<()> {
    write_json(&picks_path(p), &serde_json::json!({"unpicked": unpicked}))
}

pub fn deep_update(base: &mut Obj, updates: &Obj) {
    for (k, v) in updates {
        match (base.get_mut(k), v) {
            (Some(Value::Object(b)), Value::Object(u)) => deep_update(b, u),
            _ => {
                base.insert(k.clone(), v.clone());
            }
        }
    }
}

/// new のうち base と違う項目だけ（入れ子も）
fn diff(base: &Obj, new: &Obj) -> Obj {
    let mut out = Obj::new();
    for (k, v) in new {
        match (base.get(k), v) {
            (Some(Value::Object(b)), Value::Object(n)) => {
                let d = diff(b, n);
                if !d.is_empty() {
                    out.insert(k.clone(), Value::Object(d));
                }
            }
            (Some(b), _) if py_eq(b, v) => {}
            _ => {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    out
}

pub fn default_settings_path(p: &AppPaths) -> PathBuf {
    p.root.join("config").join("settings.json")
}

pub fn user_settings_path(p: &AppPaths) -> PathBuf {
    p.config.join("settings.json")
}

pub fn default_rne_list_path(p: &AppPaths) -> PathBuf {
    p.root.join("config").join("rne_list.json")
}

pub fn user_rne_list_path(p: &AppPaths) -> PathBuf {
    p.config.join("rne_list.json")
}

pub fn credentials_path(p: &AppPaths) -> PathBuf {
    p.config.join("credentials.json")
}

pub fn load_raw_settings(p: &AppPaths) -> Result<Obj> {
    let mut data = read_obj(&default_settings_path(p))?;
    deep_update(&mut data, &read_obj(&user_settings_path(p))?);
    crate::trial::confine(p, &mut data);
    Ok(data)
}

pub fn save_settings(p: &AppPaths, updates: &Obj) -> Result<()> {
    let mut merged = load_raw_settings(p)?;
    deep_update(&mut merged, updates);
    write_json(&user_settings_path(p), &Value::Object(diff(&read_obj(&default_settings_path(p))?, &merged)))
}

pub fn load_raw_rne_list(p: &AppPaths) -> Result<Vec<Obj>> {
    let user = user_rne_list_path(p);
    let got = if user.exists() { read_json(&user)? } else { read_json(&default_rne_list_path(p))? };
    Ok(match got {
        Some(Value::Array(a)) => a.into_iter().filter_map(|v| if let Value::Object(o) = v { Some(o) } else { None }).collect(),
        _ => Vec::new(),
    })
}

pub fn text_of(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(v) => strip(&pyfmt::py_str(v)).to_string(),
    }
}

pub fn strings_of(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().map(|c| text_of(Some(c))).filter(|c| !c.is_empty()).collect())
        .unwrap_or_default()
}

pub fn save_rne_list(p: &AppPaths, entries: &[Obj]) -> Result<()> {
    let clean: Vec<Value> = entries
        .iter()
        .map(|e| {
            json!({
                "enabled": e.get("enabled").is_none_or(|v| truthy(Some(v))),
                "rne": text_of(e.get("rne")),
                "output": text_of(e.get("output")),
                "key_columns": strings_of(e.get("key_columns")),
                "type_overrides": e.get("type_overrides").filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({})),
            })
        })
        .collect();
    write_json(&user_rne_list_path(p), &Value::Array(clean))
}

#[derive(Clone, Default, PartialEq)]
pub struct Credentials {
    pub id: String,
    pub pass: String,
}

impl std::fmt::Debug for Credentials {
    /// パスワードをうっかり記録に出さない
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credentials(****)")
    }
}

pub fn load_credentials(p: &AppPaths) -> Result<Credentials> {
    let d = read_obj(&credentials_path(p))?;
    let get = |k: &str| d.get(k).map(pyfmt::py_str).unwrap_or_default();
    Ok(Credentials { id: get("id"), pass: get("pass") })
}

pub fn save_credentials(p: &AppPaths, id: &str, pass: &str) -> Result<()> {
    let path = credentials_path(p);
    write_json(&path, &json!({"id": id, "pass": pass}))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}
