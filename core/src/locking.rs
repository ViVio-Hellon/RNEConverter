//! 多重起動防止。
//!
//! - LocalLock : 同じ PC で 2 つ目のコンバータが走らないようにする（runtime フォルダのロックファイル + PID）。
//! - ShareLock : 別 PC が同じ共有フォルダへ同時に配布しないようにする（共有フォルダのロックファイル + 時刻）。
//!
//! どちらも「無ければ作る」（create_new）で原子的に取得する。
//! 残骸（前回の異常終了）は、LocalLock は PID の生死、ShareLock は経過時間で判定して回収する。

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::config::int_of;
use crate::error::{Error, Kind, OnPath, Result};
use crate::pyfmt::{dumps, iso_now, now, py_str};
use crate::sys::{self, pid_alive, process_started};

const LOG: &str = "app.locking";

pub fn pid_of(info: &Value) -> u32 {
    info.get("pid").and_then(int_of).and_then(|p| u32::try_from(p).ok()).unwrap_or(0)
}

/// ロックに書いた PID が、今もその時のプロセスか（生きていて、起動時刻も同じ）
pub fn same_process(info: &Value) -> bool {
    let pid = pid_of(info);
    if pid == 0 || !pid_alive(pid) {
        return false;
    }
    let Some(born) = process_started(pid) else { return true }; // 起動時刻を調べられない。PID だけで判断する
    if let Some(then) = info.get("started").and_then(Value::as_f64) {
        return (then - born).abs() < 2.0;
    }
    // 起動時刻を書いていない前の版のロック: 書いた時刻より後に起動したプロセスは、書いた本人ではない（番号の使い回し）
    let written = info.get("time").and_then(Value::as_str).and_then(|t| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S").ok());
    match written.and_then(|t| t.and_local_timezone(chrono::Local).earliest()) {
        Some(t) => born <= t.timestamp() as f64 + 2.0,
        None => true,
    }
}

fn write_lock(path: &Path, payload: &Value) -> std::io::Result<()> {
    std::fs::OpenOptions::new().write(true).create_new(true).open(path)?.write_all(dumps(payload).as_bytes())
}

pub fn read_lock(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// 消したら取れる（取れたら消えるまで持つ）ロック
#[derive(Debug)]
pub struct Held(Option<PathBuf>);

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn acquire(path: &Path, payload: &Value, reclaim: impl Fn(&Value) -> Result<()>, label: &str) -> Result<Held> {
    for _ in 0..2 {
        match write_lock(path, payload) {
            Ok(()) => return Ok(Held(Some(path.into()))),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                reclaim(&read_lock(path).unwrap_or(Value::Null))?;
                match std::fs::remove_file(path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(Error::from(e).on(path)),
                    _ => {}
                }
            }
            Err(e) => return Err(Error::from(e).on(path)),
        }
    }
    Err(Error::new(Kind::LockHeld, format!("{label}を取得できません: {}", path.display())))
}

/// この PC の中で 1 つだけ（name は app.lock / web.lock）
pub fn local_lock(runtime: &Path, name: &str) -> Result<Held> {
    std::fs::create_dir_all(runtime).on(runtime)?;
    let path = runtime.join(name);
    let me = std::process::id();
    let payload = json!({"pid": me, "host": sys::raw_host(), "time": iso_now(), "started": process_started(me)});
    let reclaim = |other: &Value| {
        let pid = pid_of(other);
        if same_process(other) {
            let t = other.get("time").map(py_str).unwrap_or_default();
            return Err(Error::new(Kind::LockHeld, format!("同じアプリが既に実行中です (pid={pid}, {t})。終了を待ってから再実行してください。")));
        }
        if pid_alive(pid) {
            log::warn!(target: LOG, "ロックの PID {pid} は別のプログラムが使っています（PC の再起動などで番号が使い回された）。残っていたロックとして回収します: {}", path.display());
        }
        log::warn!(target: LOG, "残っていたロックを回収します: {} ({})", path.display(), dumps(other));
        Ok(())
    };
    acquire(&path, &payload, reclaim, "ロック")
}

pub const SHARE_LOCK: &str = ".rneconverter.lock";

/// 共有フォルダ上のロック。enabled=false なら何もしない
pub fn share_lock(share: &Path, enabled: bool, stale_minutes: i64) -> Result<Held> {
    if !enabled {
        return Ok(Held(None));
    }
    let path = share.join(SHARE_LOCK);
    let payload = json!({"pid": std::process::id(), "host": sys::raw_host(), "time": iso_now(), "epoch": now()});
    let reclaim = |other: &Value| {
        let age = now() - other.get("epoch").and_then(Value::as_f64).unwrap_or(0.0);
        if age < stale_minutes as f64 * 60.0 {
            let s = |k: &str| other.get(k).map(py_str).unwrap_or_else(|| "None".into());
            return Err(Error::new(Kind::LockHeld, format!("別の PC が配布中です: {} pid={} {}（{} 秒前）。", s("host"), s("pid"), s("time"), age as i64)));
        }
        log::warn!(target: LOG, "古い共有ロックを回収します: {} ({})", path.display(), dumps(other));
        Ok(())
    };
    acquire(&path, &payload, reclaim, "共有ロック")
}

/// この PC の pid が配布の途中で終わった（強制終了）とき、共有フォルダに残る書きかけの一時ファイルと印を片付ける。
/// 印が無い・ほかの PC やほかのプロセスのものなら、何もしない（番号だけでは、ほかの PC の一時ファイルと区別できない）
pub fn clear_share_of(share: &Path, pid: u32) {
    let lock = share.join(SHARE_LOCK);
    let mine = read_lock(&lock).is_some_and(|v| pid_of(&v) == pid && v["host"] == sys::raw_host().as_str());
    if !mine {
        return;
    }
    let tail = format!(".tmp-{pid}");
    for e in std::fs::read_dir(share).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(&tail)) {
        let _ = std::fs::remove_file(e.path());
    }
    let _ = std::fs::remove_file(lock);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rne_lock_{n}_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn 二つ目は取れず_離せば取れる() {
        let d = dir("a");
        let a = local_lock(&d, "app.lock").unwrap();
        assert_eq!(local_lock(&d, "app.lock").unwrap_err().kind, Kind::LockHeld);
        drop(a);
        drop(local_lock(&d, "app.lock").unwrap());
        assert!(!d.join("app.lock").exists());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn 番号の使い回しは残骸とみなす() {
        let d = dir("b");
        let me = std::process::id();
        let born = process_started(me).unwrap();
        let put = |v: Value| std::fs::write(d.join("app.lock"), v.to_string()).unwrap();
        for stale in [
            json!({"pid": me, "started": born - 100.0, "time": "2020-01-01T00:00:00"}),
            json!({"pid": me, "time": "2020-01-01T00:00:00"}),
            json!({"pid": 4_000_000}),
            json!("壊れた"),
        ] {
            put(stale);
            drop(local_lock(&d, "app.lock").unwrap());
        }
        for alive in [json!({"pid": me, "started": born}), json!({"pid": me, "time": iso_now()}), json!({"pid": me.to_string()})] {
            put(alive);
            assert!(local_lock(&d, "app.lock").is_err());
        }
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn 自分が残した書きかけだけを片付ける() {
        let d = dir("d");
        for n in ["A.sqlite3", "A.sqlite3.tmp-77", "B.csv.tmp-78"] {
            std::fs::write(d.join(n), "x").unwrap();
        }
        let left = || { let mut v: Vec<_> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect(); v.sort(); v };
        clear_share_of(&d, 77);
        std::fs::write(d.join(SHARE_LOCK), json!({"host": "ほかの PC", "pid": 77}).to_string()).unwrap();
        clear_share_of(&d, 77);
        assert_eq!(left().len(), 4);
        std::fs::write(d.join(SHARE_LOCK), json!({"host": sys::raw_host(), "pid": 77}).to_string()).unwrap();
        clear_share_of(&d, 77);
        assert_eq!(left(), ["A.sqlite3", "B.csv.tmp-78"]);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn 共有ロックは時間で回収する() {
        let d = dir("c");
        let p = d.join(SHARE_LOCK);
        std::fs::write(&p, json!({"host": "PC9", "pid": 1, "time": "t", "epoch": now() - 60.0}).to_string()).unwrap();
        let e = share_lock(&d, true, 120).unwrap_err();
        assert!(e.message.contains("PC9") && e.message.contains("60 秒前"), "{e}");
        assert!(share_lock(&d, false, 120).is_ok());
        assert!(p.exists());
        drop(share_lock(&d, true, 0).unwrap());
        assert!(!p.exists());
        std::fs::remove_dir_all(d).unwrap();
    }
}
