//! ブラウザ版とデスクトップ版を同時に動かさない（OS のファイルロック 1 つ）。
//!
//! 両方が `<データの場所>\runtime\instance.lock` を OS のロックで握る。後から開いた方は取れないので、起動しない。
//! （まだ Python 版が動いている PC でも、Python は同じファイルの先頭を握るので、どちらか一方しか取れない）
//!
//! ロックはプロセスが終われば OS が外す。PC の再起動・強制終了の後に「起動中と誤って判断する」ことが起きない。
//!
//! 誰が握っているかは、隣の instance.json（kind・pid・起動時刻）に書く。ロックしたファイル自体は、
//! Windows では握っている間ほかから読めないため、中身は書かない。

use std::fs::File;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::error::{OnPath, Result};
use crate::locking::{pid_of, read_lock, same_process};
use crate::pyfmt::{dumps, iso_now, now};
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
        write_info(runtime, kind);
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

fn write_info(runtime: &Path, kind: &str) {
    let pid = std::process::id();
    let info = json!({"kind": kind, "pid": pid, "started": process_started(pid), "time": iso_now()});
    if let Err(e) = std::fs::write(runtime.join(INFO_NAME), dumps(&info)) {
        log::warn!(target: "app.instance", "動いている版の印を書けません: {e}");
    }
}

fn read_info(runtime: &Path) -> Option<Value> {
    read_lock(&runtime.join(INFO_NAME)).filter(Value::is_object)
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

pub fn request_stop(runtime: &Path, pid: u32) -> Result<()> {
    let p = runtime.join(STOP_REQUEST);
    std::fs::write(&p, dumps(&json!({"pid": pid, "time": now()}))).on(&p)
}

/// 自分あての「終了して」があれば受け取って true
pub fn take_stop_request(runtime: &Path) -> bool {
    let p = runtime.join(STOP_REQUEST);
    let Some(req) = read_lock(&p) else { return false };
    let _ = std::fs::remove_file(&p);
    let want = pid_of(&req);
    want == 0 || want == std::process::id()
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
        assert!(!take_stop_request(&d));
        request_stop(&d, std::process::id() + 1).unwrap();
        assert!(!take_stop_request(&d), "ほかの窓あて");
        request_stop(&d, std::process::id()).unwrap();
        assert!(take_stop_request(&d) && !take_stop_request(&d));
        drop(b);
        std::fs::remove_dir_all(d).unwrap();
    }
}
