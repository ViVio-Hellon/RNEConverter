//! 連携契約 v1（ランチャー ⇔ 業務ツール。docs/連携契約_v1.md）の、標準出力と受け渡しのファイル。
//!
//! 標準出力には通知（JSON Lines）か、--status / --stop の 1 行だけを書く。**書けなくても止まらない**
//! （ランチャーが先に終わると標準出力は閉じる。`println!` は書けないと panic するので使わない）。
//!
//! 停止の頼みはファイルで受ける（窓はポートを持たないので、どちらの版も同じ通り道）。
//!   runtime\stop_request.json … 頼み {id, force, pid}
//!   runtime\stop_reply.json   … 答え {id, code, message}

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use serde_json::{json, Map, Value};

use crate::buildinfo;
use crate::locking::{pid_of, read_lock};
use crate::pyfmt::dumps;

pub const PROTOCOL: i64 = 1;
const REPLY: &str = "stop_reply.json";
/// 画面の無い実行（--run）への停止の頼み
const RUN_REQUEST: &str = "stop_request_run.json";

static LAUNCHER: AtomicBool = AtomicBool::new(false);

/// ランチャー管理下（--launcher-protocol 1）か。ブラウザもエラーの窓も自分では出さない
pub fn launcher() -> bool {
    LAUNCHER.load(SeqCst)
}

pub fn set_launcher(on: bool) {
    LAUNCHER.store(on, SeqCst);
}

/// 標準出力に 1 行書いて、すぐ渡す
pub fn out_line(text: &str) {
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(format!("{text}\n").as_bytes()).and_then(|()| o.flush());
}

/// 標準エラーに 1 行書く（`eprintln!` も、閉じていると panic する）
pub fn err_line(text: &str) {
    let _ = std::io::stderr().lock().write_all(format!("{text}\n").as_bytes());
}

/// ランチャーへの通知（管理下のときだけ）
pub fn emit(event: &str, app_id: &str, mode: &str, pid: u32, extra: Value) {
    if launcher() {
        out_line(&event_line(event, app_id, mode, pid, extra));
    }
}

fn event_line(event: &str, app_id: &str, mode: &str, pid: u32, extra: Value) -> String {
    let mut v = json!({"protocol": PROTOCOL, "event": event, "app_id": app_id, "mode": mode, "pid": pid, "version": buildinfo::VERSION});
    if let (Some(m), Value::Object(x)) = (v.as_object_mut(), extra) {
        m.extend(x);
    }
    v.to_string()
}

/// 起動できない（このあと 0 以外で終わる）
pub fn emit_error(app_id: &str, mode: &str, code: &str, message: &str) {
    emit("error", app_id, mode, std::process::id(), json!({"code": code, "message": message}));
}

/// 契約確認の試験のときだけ、起動直後から処理中として振る舞う（2 つの印がそろった時だけ）
pub fn test_busy() -> bool {
    launcher() && std::env::var("LAUNCHER_CONTRACT_TEST_BUSY").is_ok_and(|v| v.trim() == "1")
}

/// --status の 1 行
pub fn status_line(app_id: &str, state: &str, mode: Option<&str>, pid: Option<u32>, url: &str, message: &str) -> String {
    let mut m = Map::new();
    for (k, v) in [("protocol", json!(PROTOCOL)), ("app_id", json!(app_id)), ("state", json!(state)), ("mode", json!(mode)), ("pid", json!(pid))] {
        m.insert(k.into(), v);
    }
    if mode == Some("browser") && !url.is_empty() {
        m.insert("url".into(), json!(url));
    }
    m.insert("message".into(), json!(message));
    Value::Object(m).to_string()
}

// ---------- 停止の答え ----------

/// ほかのプロセスが読みかけを見ないように、別の名前で書いてから置き換える
pub fn write_file(path: &Path, v: &Value) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, dumps(v))?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

pub fn reply(runtime: &Path, id: &str, code: i32, message: &str) {
    let v = json!({"id": id, "code": code, "message": message});
    // 相手がちょうど読んでいると、Windows では置き換えに失敗することがある
    for _ in 0..20 {
        if write_file(&runtime.join(REPLY), &v).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// 自分の頼みへの答えがあれば受け取る
pub fn take_reply(runtime: &Path, id: &str) -> Option<(i32, String)> {
    let p = runtime.join(REPLY);
    let v = read_lock(&p).filter(|v| v["id"] == id)?;
    let _ = std::fs::remove_file(&p);
    Some((v["code"].as_i64()? as i32, v["message"].as_str()?.to_string()))
}

pub fn clear_reply(runtime: &Path) {
    let _ = std::fs::remove_file(runtime.join(REPLY));
}

// ---------- 画面の無い実行（--run）を止める ----------

pub fn request_run_stop(runtime: &Path, pid: u32) -> std::io::Result<()> {
    write_file(&runtime.join(RUN_REQUEST), &json!({"pid": pid}))
}

/// 自分あての頼みがあれば受け取って true
pub fn take_run_stop(runtime: &Path) -> bool {
    let p = runtime.join(RUN_REQUEST);
    let mine = read_lock(&p).is_some_and(|v| pid_of(&v) == std::process::id());
    if mine {
        let _ = std::fs::remove_file(p);
    }
    mine
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 通知と状態の形() {
        let l = event_line("ready", "RNEConverter", "browser", 12, json!({"url": "http://127.0.0.1:5/", "reused": false}));
        assert!(!l.contains('\n') && l.starts_with(r#"{"protocol":1,"event":"ready","app_id":"RNEConverter","mode":"browser","pid":12,"version":""#), "{l}");
        let s: Value = serde_json::from_str(&status_line("A", "stopped", None, None, "", "動いていません")).unwrap();
        assert_eq!(s, json!({"protocol": 1, "app_id": "A", "state": "stopped", "mode": null, "pid": null, "message": "動いていません"}));
        assert!(!status_line("A", "ready", Some("desktop"), Some(1), "http://x/", "m").contains("url"));
    }

    #[test]
    fn 停止の答えは自分の分だけ受け取る() {
        let d = crate::testutil::tmp("reply");
        reply(&d, "a", 3, "処理中です");
        assert!(take_reply(&d, "b").is_none());
        assert_eq!(take_reply(&d, "a"), Some((3, "処理中です".into())));
        assert!(take_reply(&d, "a").is_none());
        request_run_stop(&d, std::process::id() + 1).unwrap();
        assert!(!take_run_stop(&d));
        request_run_stop(&d, std::process::id()).unwrap();
        assert!(take_run_stop(&d) && !take_run_stop(&d));
    }
}
