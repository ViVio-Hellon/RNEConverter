//! 試し（`--trial`。「試しに起動.bat」）。**本番の設定・データ・共有フォルダには書かない。**
//!
//! 本番のデータの場所の隣（`…\RNEConverter_trial`）に、設定・RNE・控えの写しを作って、そこで動かす。
//! 印（`trial.json`）のある場所で動く間は、設定に何と書いてあっても、書き出す先をすべてその中に向ける（`confine`）。
//! RNE が見つからないなど、本番と同じ取り出しができない PC では、見本のデータで動かす。

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::config::{self, resolve_rne, RneEntry};
use crate::config_store::{self as store, read_json, Obj};
use crate::error::{within, OnPath, Result};
use crate::locking::{read_lock, same_process};
use crate::paths::AppPaths;
use crate::{buildinfo, instance};

const MARK: &str = "trial.json";
/// 見本の表（exe に入れてある）
const SAMPLE: &str = include_str!("../tests/fixtures/SAMPLE.tsv");
pub const OUT_DIR: &str = "output";

/// 本番のデータの場所 → 試しの場所
pub fn base_for(real: &Path) -> PathBuf {
    let mut name = real.file_name().unwrap_or_default().to_os_string();
    name.push("_trial");
    real.with_file_name(name)
}

fn mark(p: &AppPaths) -> Option<Value> {
    read_json(&p.base.join(MARK)).ok().flatten()
}

pub fn is_trial(p: &AppPaths) -> bool {
    p.base.join(MARK).exists()
}

/// 試しの間は、書き出す先をすべて試しの場所に向ける。**設定を読むたびに必ず通る**ので、画面で変えても本番へは書けない
pub fn confine(p: &AppPaths, raw: &mut Obj) {
    if !is_trial(p) {
        return;
    }
    for (sec, key, value) in [("output", "save_dir", format!("{{DATA}}/{OUT_DIR}")), ("log", "dir", "{DATA}/logs".into()), ("symnavi", "save_dir", "{DATA}/work".into())] {
        let s = raw.entry(sec).or_insert_with(|| Value::Object(Map::new()));
        if !s.is_object() {
            *s = json!({});
        }
        s[key] = json!(value);
    }
}

/// 画面の上に出す案内。試しでなければ空
pub fn banner(p: &AppPaths) -> String {
    let Some(m) = mark(p) else { return String::new() };
    let data = if m["sample"] == true { "見本のデータで動いています" } else { "本番の設定の写しで動いています" };
    format!("試し: {data}。本番の設定と共有フォルダには書き込みません。")
}

/// 本番の方が変換中か（SymNavi を取り合わないように、試しの実行を待ってもらう）
pub fn real_is_running(p: &AppPaths) -> bool {
    let Some(real) = mark(p).and_then(|m| m["real"].as_str().map(PathBuf::from)) else { return false };
    read_lock(&real.join("runtime").join("app.lock")).is_some_and(|v| same_process(&v))
}

/// 試しの場所を用意する。同じ版で用意済みなら、前に試した内容をそのまま使う
pub fn prepare(real: &AppPaths, t: &AppPaths) -> Result<()> {
    if instance::holder(&t.runtime).is_some() {
        return Ok(()); // もう開いている
    }
    let out = t.base.join(OUT_DIR);
    std::fs::create_dir_all(&out).on(&out)?;
    let source = within(Duration::from_secs(20), {
        let real = real.clone();
        move || find_real(&real)
    })
    .flatten();
    let build = buildinfo::current();
    if mark(t).is_some_and(|m| m["build"] == build.as_str() && (m["sample"] == false || source.is_none())) {
        return Ok(());
    }
    // 印を先に置く（途中で落ちても、写した本番の設定がそのまま使われることは無い）
    store::write_json(&t.base.join(MARK), &json!({"real": real.base, "build": build, "sample": source.is_none()}))?;

    for (from, to) in [
        (store::user_settings_path(real), store::user_settings_path(t)),
        (store::credentials_path(real), store::credentials_path(t)),
        (store::picks_path(real), store::picks_path(t)),
    ] {
        let _ = std::fs::remove_file(&to);
        if from.is_file() {
            std::fs::copy(&from, &to).on(&to)?;
        }
    }
    let rne = t.base.join("rne");
    std::fs::create_dir_all(&rne).on(&rne)?;
    let mut list = store::load_raw_rne_list(real)?;
    let mode = match &source {
        Some(s) => {
            for f in &s.files {
                let to = rne.join(f.file_name().unwrap_or_default());
                std::fs::copy(f, &to).on(&to)?;
            }
            s.mode.as_str()
        }
        None => "tsv_dir",
    };
    for r in &mut list {
        // どこにあっても、写した方を使う
        let name = store::text_of(r.get("rne"));
        let name = Path::new(&name.replace('\\', "/")).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if source.is_none() && !name.is_empty() {
            let stem = Path::new(&name).file_stem().unwrap_or_default().to_string_lossy().into_owned();
            for (file, text) in [(name.clone(), "見本"), (format!("{stem}.tsv"), SAMPLE)] {
                let f = rne.join(file);
                std::fs::write(&f, text).on(&f)?;
            }
        }
        r.insert("rne".into(), json!(name));
    }
    store::write_json(&store::user_rne_list_path(t), &Value::Array(list.iter().cloned().map(Value::Object).collect()))?;
    let set = json!({"extract": {"mode": mode, "rne_dir": "{DATA}/rne", "tsv_dir": "{DATA}/rne"}});
    store::save_settings(t, set.as_object().expect("object"))?;
    // 前に作ったファイルも見られるように、この PC の控えを写す（共有フォルダは触らない）
    for name in list.iter().map(|r| store::text_of(r.get("output"))).filter(|n| !n.is_empty()) {
        let (from, to) = (real.backup.join(format!("{name}.sqlite3")), t.backup.join(format!("{name}.sqlite3")));
        if from.is_file() {
            std::fs::copy(&from, &to).on(&to)?;
        }
    }
    Ok(())
}

struct Source {
    mode: String,
    files: Vec<PathBuf>,
}

/// 本番と同じ取り出しができるなら、写すファイル。**読むだけ**
fn find_real(real: &AppPaths) -> Option<Source> {
    if !real.config.is_dir() {
        return None; // この PC ではまだ使っていない
    }
    let s = config::load(real).ok()?;
    let entries: Vec<&RneEntry> = s.rne_list.iter().filter(|r| r.enabled).collect();
    let used = last_paths(real);
    let mut files = Vec::new();
    for e in &entries {
        // 試しの zip には RNE が入っていない。設定の場所に無ければ、前回の実行記録にある場所を見る
        let at = resolve_rne(Path::new(&s.extract.rne_dir), &e.rne);
        let at = if at.is_file() { at } else { used.iter().find(|u| u.0 == e.rne && u.1.is_file())?.1.clone() };
        if s.extract.mode == "tsv_dir" {
            let stem = at.file_stem()?.to_string_lossy().into_owned();
            let dir = Path::new(&s.extract.tsv_dir);
            let near = at.parent()?;
            let tsv = [dir.join(format!("{}.tsv", e.output)), dir.join(format!("{stem}.tsv")), near.join(format!("{}.tsv", e.output)), near.join(format!("{stem}.tsv"))];
            files.push(tsv.into_iter().find(|p| p.is_file())?);
        }
        files.push(at);
    }
    let usable = s.extract.mode == "tsv_dir" || Path::new(&s.symnavi.exe).is_file();
    (usable && !entries.is_empty()).then_some(Source { mode: s.extract.mode, files })
}

/// 前回の実行で使った RNE（名前, 場所）
fn last_paths(real: &AppPaths) -> Vec<(String, PathBuf)> {
    let rec = read_json(&real.runtime.join("last_run.json")).ok().flatten().and_then(|l| read_json(Path::new(l["record"].as_str()?)).ok().flatten());
    let items = rec.as_ref().and_then(|r| r["items"].as_array()).cloned().unwrap_or_default();
    items.iter().filter_map(|i| Some((i["rne"].as_str()?.to_string(), PathBuf::from(i["rne_path"].as_str()?)))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::tmp;

    fn put(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn tree(d: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            if e.path().is_dir() { out.extend(tree(&e.path())) } else { out.push((e.path(), std::fs::read(e.path()).unwrap())) }
        }
        out.sort();
        out
    }

    fn bench() -> (PathBuf, AppPaths, AppPaths) {
        let d = tmp("trial");
        put(&d.join("app/config/settings.json"), r#"{"output": {"save_dir": "/no/such/share"}, "extract": {"mode": "tsv_dir"}}"#);
        put(&d.join("app/config/rne_list.json"), r#"[{"enabled": true, "rne": "A.RNE", "output": "OUTA"}]"#);
        let real = AppPaths::new(d.join("app"), "T", Some(d.join("home")));
        let t = AppPaths::new(d.join("app"), "T", Some(base_for(&real.base))).ensure().unwrap();
        (d, real, t)
    }

    #[test]
    fn 使っていない_pc_では見本で動く() {
        let (d, real, t) = bench();
        assert!(!is_trial(&t) && banner(&t).is_empty());
        prepare(&real, &t).unwrap();
        assert!(!real.base.exists(), "本番の場所を作らない");
        let s = config::load(&t).unwrap();
        assert_eq!((s.extract.mode.as_str(), Path::new(&s.output.save_dir)), ("tsv_dir", t.base.join(OUT_DIR).as_path()));
        assert!(t.base.join(OUT_DIR).is_dir() && t.base.join("rne/A.tsv").is_file() && banner(&t).contains("見本"));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn 本番の設定を写し_どう変えても本番へは書かない() {
        let (d, real, t) = bench();
        let share = d.join("share");
        put(&real.config.join("settings.json"), &json!({"output": {"save_dir": share, "table_name": "本番の表"}, "log": {"dir": share}, "symnavi": {"save_dir": share}}).to_string());
        put(&real.config.join("credentials.json"), r#"{"SYMNAVI_ID": "x"}"#);
        put(&real.backup.join("OUTA.sqlite3"), "控え");
        put(&share.join("OUTA.sqlite3"), "本番");
        // RNE は、前回の実行記録にある場所から見つける
        put(&d.join("tool/rne/A.RNE"), "本物");
        put(&d.join("tool/rne/A.tsv"), SAMPLE);
        put(&d.join("rec.json"), &json!({"items": [{"rne": "A.RNE", "rne_path": d.join("tool/rne/A.RNE")}]}).to_string());
        put(&real.runtime.join("last_run.json"), &json!({"record": d.join("rec.json")}).to_string());
        std::fs::create_dir_all(real.base.join("logs")).unwrap();
        let before = (tree(&real.base), tree(&share), tree(&d.join("tool")));
        prepare(&real, &t).unwrap();
        assert!(banner(&t).contains("写し") && t.credentials_exists() && t.backup.join("OUTA.sqlite3").is_file());
        assert_eq!(std::fs::read_to_string(t.base.join("rne/A.RNE")).unwrap(), "本物");
        let inside = |s: &config::Settings| [&s.output.save_dir, &s.log.dir, &s.symnavi.save_dir].iter().all(|x| Path::new(x).starts_with(&t.base));
        let s = config::load(&t).unwrap();
        assert!(inside(&s) && s.output.table_name == "本番の表" && s.backup_list.is_empty());
        // 画面で本番の場所に変えても、向かない
        store::save_settings(&t, json!({"output": {"save_dir": share, "table_name": "変更"}, "log": {"dir": share}}).as_object().unwrap()).unwrap();
        let s = config::load(&t).unwrap();
        assert!(inside(&s) && s.output.table_name == "変更");
        // 開き直しても、試しで変えた内容は残る
        prepare(&real, &t).unwrap();
        assert_eq!(config::load(&t).unwrap().output.table_name, "変更");
        assert!((tree(&real.base), tree(&share), tree(&d.join("tool"))) == before, "本番が変わった");
        // 本番が変換中
        assert!(!real_is_running(&t));
        put(&real.runtime.join("app.lock"), &json!({"pid": std::process::id(), "started": crate::sys::process_started(std::process::id())}).to_string());
        assert!(real_is_running(&t));
        std::fs::remove_dir_all(d).unwrap();
    }

    impl AppPaths {
        fn credentials_exists(&self) -> bool {
            store::credentials_path(self).is_file()
        }
    }
}
