//! ブラウザ版とデスクトップ版を同時に動かさない（OS のファイルロック 1 つ）。
//!
//! 両方が `<データの場所>\runtime\instance.lock` を OS のロックで握る。後から開いた方は取れないので、起動しない。
//! （まだ Python 版が動いている PC でも、Python は同じファイルの先頭を握るので、どちらか一方しか取れない）
//!
//! ロックはプロセスが終われば OS が外す。PC の再起動・強制終了の後に「起動中と誤って判断する」ことが起きない。
//!
//! 誰が握っているかは、隣の instance.json（kind・pid・起動時刻）に書く。ロックしたファイル自体は、
//! Windows では握っている間ほかから読めないため、中身は書かない。
//! 1.1.0 からは、いまの状態（state・url・why）もここに書く（`--status` が読む）。前の版は余分な項目を読み飛ばす。

use std::fs::File;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::error::{OnPath, Result};
use crate::control::write_file;
use crate::locking::{pid_of, read_lock, same_process};
use crate::pyfmt::{iso_now, now};
use crate::sys::process_started;
use crate::winapi;

const LOCK_NAME: &str = "instance.lock";
const INFO_NAME: &str = "instance.json";
const STOP_REQUEST: &str = "stop_request.json"; // stop.bat → 動いている版への「終了して」

pub struct InstanceLock {
    file: File,
    runtime: PathBuf,
}

impl InstanceLock {
    /// None なら、ほかの版（または同じ版）が動いている
    pub fn acquire(runtime: &Path, kind: &str) -> Result<Option<Self>> {
        std::fs::create_dir_all(runtime).on(runtime)?;
        let path = runtime.join(LOCK_NAME);
        let file = std::fs::OpenOptions::new().read(true).append(true).create(true).open(&path).on(&path)?;
        if file.try_lock().is_err() {
            return Ok(None);
        }
        if !write_info(runtime, kind, "starting", "", "") {
            log::warn!(target: "app.instance", "動いている版の印を書けません");
        }
        Ok(Some(InstanceLock { file, runtime: runtime.into() }))
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        if read_info(&self.runtime).is_some_and(|i| pid_of(&i) == std::process::id()) {
            let _ = std::fs::remove_file(self.runtime.join(INFO_NAME));
        }
        let _ = self.file.unlock();
    }
}

/// いまの状態を書く（握っている本人だけが呼ぶ）。ちょうど読まれていて置き換えられなければ false（次の見回りで書き直す）
pub fn write_info(runtime: &Path, kind: &str, state: &str, url: &str, why: &str) -> bool {
    let pid = std::process::id();
    let info = json!({"kind": kind, "pid": pid, "started": process_started(pid), "time": iso_now(), "state": state, "url": url, "why": why});
    write_file(&runtime.join(INFO_NAME), &info).is_ok()
}

/// 印がこのプロセスのものか
pub fn is_mine(runtime: &Path) -> bool {
    read_info(runtime).is_some_and(|i| pid_of(&i) == std::process::id())
}

fn read_info(runtime: &Path) -> Option<Value> {
    let p = runtime.join(INFO_NAME);
    // 書き手がちょうど置き換えている間は読めないことがある。あるのに読めなければ、少し待って読み直す
    for _ in 0..10 {
        if let Some(v) = read_lock(&p).filter(Value::is_object) {
            return Some(v);
        }
        if !p.exists() {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    None
}

/// いま動いている版（{"kind": "browser" | "desktop", "pid": …}）。動いていなければ None。
///
/// ロックは**外から試さない**（試すと一瞬握ることになり、ちょうど起動した方が「動いている」と見て止まる）。
/// 印の pid が、起動時刻まで同じプロセスとして生きているかで見る。
pub fn holder(runtime: &Path) -> Option<Value> {
    read_info(runtime).filter(same_process)
}

pub fn describe(info: &Value) -> &'static str {
    if info.get("kind").and_then(Value::as_str) == Some("desktop") { "デスクトップ版" } else { "ブラウザ版" }
}

/// pid の見える窓を前に出す（Windows だけ。できなくても困らない）
pub fn bring_to_front(pid: u32) -> bool {
    let found: Vec<_> = winapi::top_windows().into_iter().filter(|w| winapi::pid(*w) == pid && winapi::visible(*w) && winapi::owner(*w) == 0).collect();
    found.iter().for_each(|w| winapi::to_front(*w));
    !found.is_empty()
}

pub fn request_stop(runtime: &Path, pid: u32, id: &str, force: bool) -> Result<()> {
    let p = runtime.join(STOP_REQUEST);
    write_file(&p, &json!({"pid": pid, "time": now(), "id": id, "force": force})).on(&p)
}

pub struct StopRequest {
    /// 答えを書く時の番号。空なら前の版の stop.bat から（答えを待たず、中断して終わらせるつもりで頼んでいる）
    pub id: String,
    pub force: bool,
}

/// 自分あての「終了して」があれば受け取る
pub fn take_stop_request(runtime: &Path) -> Option<StopRequest> {
    let p = runtime.join(STOP_REQUEST);
    let req = read_lock(&p)?;
    let _ = std::fs::remove_file(&p);
    let want = pid_of(&req);
    let id = req["id"].as_str().unwrap_or("").to_string();
    (want == 0 || want == std::process::id()).then(|| StopRequest { force: id.is_empty() || req["force"] == true, id })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 一つだけ動く() {
        let d = std::env::temp_dir().join(format!("rne_inst_{}", std::process::id()));
        let a = InstanceLock::acquire(&d, "browser").unwrap().unwrap();
        assert!(InstanceLock::acquire(&d, "desktop").unwrap().is_none());
        assert_eq!(describe(&holder(&d).unwrap()), "ブラウザ版");
        drop(a);
        assert!(holder(&d).is_none());
        let b = InstanceLock::acquire(&d, "desktop").unwrap().unwrap();
        assert_eq!(describe(&holder(&d).unwrap()), "デスクトップ版");
        assert!(is_mine(&d) && write_info(&d, "desktop", "busy", "", "変換中"));
        assert_eq!(holder(&d).unwrap()["state"], "busy");
        assert!(take_stop_request(&d).is_none());
        request_stop(&d, std::process::id() + 1, "a", false).unwrap();
        assert!(take_stop_request(&d).is_none(), "ほかの窓あて");
        request_stop(&d, std::process::id(), "a", false).unwrap();
        let r = take_stop_request(&d).unwrap();
        assert!(r.id == "a" && !r.force && take_stop_request(&d).is_none());
        // 前の版（1.0.0）の stop.bat からの頼み
        std::fs::write(d.join(STOP_REQUEST), json!({"pid": std::process::id(), "time": 1.0}).to_string()).unwrap();
        assert!(take_stop_request(&d).unwrap().force);
        drop(b);
        std::fs::remove_dir_all(d).unwrap();
    }
}
