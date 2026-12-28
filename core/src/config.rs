//! 設定の読込と検証。
//!
//! - `config/settings.json` : 動作設定（SymNavi、cscript、出力先、ロック）
//! - `config/rne_list.json` : 旧 Ms2 シート相当（RNE ごとの出力定義）
//! - `config/backup_list.json` : 旧 Ms1 シート相当（バックアップ定義）
//! - `<データの場所>/config/credentials.json` : SymNavi の ID / パスワード（環境変数 `RNE_SYMNAVI_ID` / `RNE_SYMNAVI_PASS` が優先）
//!
//! パス中の `{APP_ROOT}` はアプリ本体のフォルダに、`{DATA}` はデータの場所に置き換える（`{LOCALAPPDATA}` は以前の書き方で同じ意味）。

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::config_store::{self as store, read_json, Credentials, Obj};
use crate::error::{Error, Kind, Result};
use crate::paths::{native, AppPaths, TOOL_ID};
use crate::pyfmt::{py_repr, py_str, truthy};

#[derive(Clone, Debug)]
pub struct SymNavi {
    pub exe: String,
    pub args: String,
    pub server: String,
    pub dde_app: String,
    pub dde_topic: String,
    pub sheet_name: String,
    pub process_name: String,
    pub startup_wait_sec: i64,
    pub dde_timeout_sec: i64,
    /// "python" = Windows の DDE を直接使う（値の名前は、既に保存された設定のために変えない）/ "excel" = 旧 VBA と同じ、見えない Excel 経由
    pub dde_client: String,
    /// SymNavi に結果を保存させるフォルダ
    pub save_dir: String,
    /// 直接で SymNavi が保存できない時、Excel 経由に自動で切り替える
    pub excel_fallback: bool,
    /// [Save] の形式。BIFF = Excel 97-2003 / TXT / CSV
    pub save_format: String,
    /// 受け取り方。api = 拡張 API（取り出せない RNE だけ file）/ api_compare / file = 保存させた xls / clipboard / compare
    pub receive: String,
    /// SymNavi を 1 回だけ起動し、すべての RNE を続けて処理する
    pub reuse_session: bool,
}

#[derive(Clone, Debug)]
pub struct Cscript {
    pub path: String,
    pub timeout_sec: i64,
}

#[derive(Clone, Debug)]
pub struct Output {
    pub save_dir: String,
    pub table_name: String,
    pub empty_as_null: bool,
    pub journal_mode: String,
    pub keep_versions: i64,
    pub replace_retries: i64,
    pub replace_wait_sec: f64,
    pub also_write_local_copy: bool,
    pub write_sqlite: bool,
    pub also_write_csv: bool,
    pub also_write_parquet: bool,
    pub write_pointer: bool,
    pub csv_encoding: String,
    /// 取り出し（1 本ずつ）の間に、済んだ RNE の変換・生成・配布を並べて進める
    pub parallel_build: bool,
}

#[derive(Clone, Debug)]
pub struct Extract {
    /// "symnavi" | "tsv_dir"（検証用: 既存 TSV を読む）
    pub mode: String,
    pub rne_dir: String,
    pub tsv_dir: String,
}

#[derive(Clone, Debug)]
pub struct Lock {
    pub share_lock: bool,
    pub stale_minutes: i64,
}

#[derive(Clone, Debug)]
pub struct LogCfg {
    pub dir: String,
    pub keep_days: Value,
    pub debug: bool,
}

#[derive(Clone, Debug)]
pub struct RneEntry {
    pub rne: String,
    pub output: String,
    pub enabled: bool,
    pub table_name: Option<String>,
    pub key_columns: Vec<String>,
    pub type_overrides: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct BackupEntry {
    pub source_dir: String,
    pub file_name: String,
    pub target_dir: String,
    pub enabled: bool,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub app_id: String,
    pub display_name: String,
    pub symnavi: SymNavi,
    pub cscript: Cscript,
    pub output: Output,
    pub extract: Extract,
    pub lock: Lock,
    pub backup_min_size: i64,
    pub log: LogCfg,
    pub rne_list: Vec<RneEntry>,
    pub backup_list: Vec<BackupEntry>,
    pub credentials: Credentials,
}

/// 1 つの節。欠けた項目は既定値、知らない項目は無視
struct Sec<'a>(&'a str, Option<&'a Obj>);

impl Sec<'_> {
    fn get(&self, k: &str) -> Option<&Value> {
        self.1.and_then(|o| o.get(k))
    }
    fn s(&self, k: &str, d: &str) -> String {
        self.get(k).map(|v| if v.is_null() { String::new() } else { py_str(v) }).unwrap_or_else(|| d.into())
    }
    /// パス
    fn p(&self, k: &str, d: &str) -> String {
        native(&self.s(k, d))
    }
    fn b(&self, k: &str, d: bool) -> bool {
        self.get(k).map(|v| truthy(Some(v))).unwrap_or(d)
    }
    fn f(&self, k: &str, d: f64) -> Result<f64> {
        let Some(v) = self.get(k) else { return Ok(d) };
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
            .ok_or_else(|| Error::new(Kind::Config, format!("{}.{k} が数値ではありません: {}", self.0, py_repr(v))))
    }
    fn i(&self, k: &str, d: i64) -> Result<i64> {
        self.f(k, d as f64).map(|v| v as i64)
    }
}

pub fn expand_path(value: &str, p: &AppPaths) -> String {
    let base = p.base.to_string_lossy();
    native(&value.replace("{APP_ROOT}", &p.root.to_string_lossy()).replace("{DATA}", &base).replace("{LOCALAPPDATA}", &base))
}

/// ログの出力パス（展開済み）の下の、このツールのフォルダ（`<出力パス>\rneconverter`）。
/// 出力パスとして rneconverter フォルダそのものが指定されていれば、そのまま使う。
pub fn log_folder(path: &str) -> String {
    if path.is_empty() || Path::new(path).file_name().is_some_and(|n| n == TOOL_ID) {
        return path.into();
    }
    Path::new(path).join(TOOL_ID).to_string_lossy().into_owned()
}

/// RNE ファイルの実際の場所。フルパスならそのまま、名前だけなら RNE フォルダの中。
pub fn resolve_rne(rne_dir: &Path, rne: &str) -> PathBuf {
    let rne = &native(rne);
    let p = Path::new(rne);
    if p.is_absolute() || rne.starts_with("\\\\") || rne.chars().nth(1) == Some(':') { p.into() } else { rne_dir.join(rne) }
}

fn must_read(path: &Path) -> Result<()> {
    match read_json(path)? {
        Some(_) => Ok(()),
        None => Err(Error::new(Kind::Config, format!("設定ファイルがありません: {}", path.display()))),
    }
}

pub fn load(p: &AppPaths) -> Result<Settings> {
    must_read(&store::default_settings_path(p))?; // 既定値のファイルが無い・壊れている時はここで知らせる
    let raw = store::load_raw_settings(p)?;
    let rne_list = store::load_raw_rne_list(p)?
        .iter()
        .map(|r| {
            let r = Sec("rne_list", Some(r));
            RneEntry {
                rne: r.s("rne", ""),
                output: r.s("output", ""),
                enabled: r.b("enabled", true),
                table_name: r.get("table_name").filter(|v| truthy(Some(v))).map(py_str),
                key_columns: r.get("key_columns").and_then(Value::as_array).map(|a| a.iter().map(py_str).collect()).unwrap_or_default(),
                type_overrides: r
                    .get("type_overrides")
                    .and_then(Value::as_object)
                    .map(|o| o.iter().map(|(k, v)| (k.clone(), py_str(v))).collect())
                    .unwrap_or_default(),
            }
        })
        .collect();
    let backup_list = match read_json(&p.root.join("config").join("backup_list.json"))? {
        Some(Value::Array(a)) if !crate::trial::is_trial(p) => a
            .iter()
            .filter_map(Value::as_object)
            .map(|b| {
                let b = Sec("backup_list", Some(b));
                BackupEntry {
                    source_dir: expand_path(&b.s("source_dir", ""), p),
                    file_name: b.s("file_name", ""),
                    target_dir: expand_path(&b.s("target_dir", ""), p),
                    enabled: b.b("enabled", true),
                }
            })
            .collect(),
        _ => Vec::new(),
    };

    let mut credentials = store::load_credentials(p)?;
    if let Ok(v) = std::env::var("RNE_SYMNAVI_ID") {
        if !v.is_empty() {
            credentials.id = v;
        }
    }
    if let Ok(v) = std::env::var("RNE_SYMNAVI_PASS") {
        if !v.is_empty() {
            credentials.pass = v;
        }
    }

    let s = Settings { rne_list, backup_list, credentials, ..from_raw(&raw, p)? };
    validate(&s, &store::credentials_path(p))?;
    Ok(s)
}

/// 設定ファイルの中身から（一覧と認証は空のまま）
pub fn from_raw(raw: &Obj, p: &AppPaths) -> Result<Settings> {
    let sec = |name: &'static str| Sec(name, raw.get(name).and_then(Value::as_object));
    let top = Sec("", Some(raw));
    let (sy, cs, out, ex, lk, bk, lg) =
        (sec("symnavi"), sec("cscript"), sec("output"), sec("extract"), sec("lock"), sec("backup"), sec("log"));
    let log_dir = lg.s("dir", "");
    Ok(Settings {
        app_id: top.s("app_id", "RNEConverter"),
        display_name: top.s("display_name", "RNE Converter"),
        symnavi: SymNavi {
            exe: sy.p("exe", r"C:\NAVICL\bin\SymNavi.exe"),
            args: sy.s("args", "-d -u"),
            server: sy.s("server", "NlmFaNgyNavd"),
            dde_app: sy.s("dde_app", "SymNavi"),
            dde_topic: sy.s("dde_topic", "Macro"),
            sheet_name: sy.s("sheet_name", "Page1"),
            process_name: sy.s("process_name", "SymNavi.exe"),
            startup_wait_sec: sy.i("startup_wait_sec", 20)?,
            dde_timeout_sec: sy.i("dde_timeout_sec", 120)?,
            dde_client: sy.s("dde_client", "python"),
            save_dir: expand_path(&sy.s("save_dir", "{DATA}/work"), p),
            excel_fallback: sy.b("excel_fallback", true),
            save_format: sy.s("save_format", "BIFF"),
            receive: sy.s("receive", "api"),
            reuse_session: sy.b("reuse_session", true),
        },
        cscript: Cscript {
            path: cs.s("path", r"C:\Windows\System32\cscript.exe"),
            timeout_sec: cs.i("timeout_sec", 900)?,
        },
        output: Output {
            save_dir: expand_path(&out.s("save_dir", ""), p),
            table_name: out.s("table_name", "仕掛"),
            empty_as_null: out.b("empty_as_null", false),
            journal_mode: out.s("journal_mode", "DELETE"),
            keep_versions: out.i("keep_versions", 3)?,
            replace_retries: out.i("replace_retries", 10)?,
            replace_wait_sec: out.f("replace_wait_sec", 3.0)?,
            also_write_local_copy: out.b("also_write_local_copy", true),
            write_sqlite: out.b("write_sqlite", true),
            also_write_csv: out.b("also_write_csv", false),
            also_write_parquet: out.b("also_write_parquet", false),
            write_pointer: out.b("write_pointer", false),
            csv_encoding: out.s("csv_encoding", "cp932"),
            parallel_build: out.b("parallel_build", true),
        },
        extract: Extract {
            mode: ex.s("mode", "symnavi"),
            rne_dir: expand_path(&ex.s("rne_dir", "{APP_ROOT}/rne"), p),
            tsv_dir: expand_path(&ex.s("tsv_dir", "{APP_ROOT}/rne"), p),
        },
        lock: Lock { share_lock: lk.b("share_lock", true), stale_minutes: lk.i("stale_minutes", 120)? },
        backup_min_size: bk.i("min_size_bytes", 90000)?,
        log: LogCfg {
            dir: if log_dir.is_empty() { String::new() } else { log_folder(&expand_path(&log_dir, p)) },
            keep_days: lg.get("keep_days").cloned().unwrap_or(Value::from(90)),
            debug: lg.b("debug", false),
        },
        rne_list: Vec::new(),
        backup_list: Vec::new(),
        credentials: Credentials::default(),
    })
}

pub const RECEIVE: [&str; 5] = ["file", "clipboard", "compare", "api", "api_compare"];

pub fn validate(s: &Settings, cred_file: &Path) -> Result<()> {
    let mut errors: Vec<String> = Vec::new();
    let o = &s.output;
    if o.save_dir.is_empty() {
        errors.push("output.save_dir が未設定です".into());
    }
    let jm = o.journal_mode.to_uppercase();
    if !["DELETE", "TRUNCATE", "PERSIST", "MEMORY", "WAL", "OFF"].contains(&jm.as_str()) {
        errors.push(format!("output.journal_mode が不正です: {}", o.journal_mode));
    }
    if jm == "WAL" {
        errors.push("output.journal_mode=WAL は共有フォルダでは使えません（同一ホストの共有メモリが前提）".into());
    }
    if !(o.write_sqlite || o.also_write_csv || o.also_write_parquet) {
        errors.push("出力するファイルが 1 つも選ばれていません（SQLite・CSV・Parquet のどれかは必要）".into());
    }
    if crate::store::csv_writer::Encoding::parse(&o.csv_encoding).is_none() {
        errors.push(format!("output.csv_encoding が不正です: {}", o.csv_encoding));
    }
    match int_of(&s.log.keep_days) {
        Some(n) if n < 1 => errors.push(format!("log.keep_days は 1 以上にしてください: {}", py_str(&s.log.keep_days))),
        Some(_) => {}
        None => errors.push(format!("log.keep_days が数値ではありません: {}", py_str(&s.log.keep_days))),
    }
    let sy = &s.symnavi;
    if !["TXT", "CSV", "BIFF"].contains(&sy.save_format.to_uppercase().as_str()) {
        errors.push(format!("symnavi.save_format が不正です: {}（TXT / CSV / BIFF）", sy.save_format));
    }
    if !RECEIVE.contains(&sy.receive.as_str()) {
        errors.push(format!("symnavi.receive が不正です: {}（file / clipboard / compare / api / api_compare）", sy.receive));
    }
    if !["python", "excel"].contains(&sy.dde_client.as_str()) {
        errors.push(format!("symnavi.dde_client が不正です: {}（python / excel）", sy.dde_client));
    }
    if !["symnavi", "tsv_dir"].contains(&s.extract.mode.as_str()) {
        errors.push(format!("extract.mode が不正です: {}", s.extract.mode));
    }
    if s.rne_list.is_empty() {
        errors.push("rne_list.json に定義がありません".into());
    }
    let mut seen = Vec::new();
    for r in &s.rne_list {
        if r.rne.is_empty() || r.output.is_empty() {
            errors.push(format!("rne_list の rne / output は必須です: rne={} output={}", r.rne, r.output));
        }
        if seen.contains(&&r.output) {
            errors.push(format!("rne_list の output が重複しています: {}", r.output));
        }
        seen.push(&r.output);
        for (col, t) in &r.type_overrides {
            if !["TEXT", "INTEGER", "REAL"].contains(&t.to_uppercase().as_str()) {
                errors.push(format!("type_overrides の型が不正です: {}.{col}={t}", r.output));
            }
        }
    }
    if s.extract.mode == "symnavi" && s.rne_list.iter().any(|r| r.enabled) && (s.credentials.id.is_empty() || s.credentials.pass.is_empty()) {
        errors.push(format!(
            "SymNavi のログイン ID / パスワードが登録されていません。\n  登録方法: ツールの画面（RNEConverter.exe、または Start.vbs）を開き、\n           \
             「設定」タブ →「認証」に入力して「保存」\n  保存先  : {}\n  または環境変数 RNE_SYMNAVI_ID / RNE_SYMNAVI_PASS",
            cred_file.display()
        ));
    }
    if errors.is_empty() { Ok(()) } else { Err(Error::new(Kind::Config, errors.join("\n"))) }
}

/// Python の `int(v)`（文字の数字・小数も受ける）
pub fn int_of(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(*b as i64),
        _ => None,
    }
}
