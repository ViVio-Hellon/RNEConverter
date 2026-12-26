//! 子プロセス（SymNavi / cscript / PowerShell）の起動と後始末。
//!
//! 画面を閉じられた・中断されたときに必ず終了させる。exe ごと落ちた時も残さない（Windows のジョブ）。

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::cp932::decode_console;
use crate::error::{OnPath, Result};
use crate::extract::winwatch;
use crate::sys;

const LOG: &str = "app.extract.symnavi";

/// 動いているプロセス（試験では偽物に差し替える）
pub trait Process: Send + Sync {
    fn pid(&self) -> u32;
    /// 終わっていれば終了コード
    fn poll(&self) -> Option<i32>;
    fn kill(&self);
    fn wait(&self, limit: Duration) -> Option<i32> {
        let t0 = Instant::now();
        loop {
            match self.poll() {
                Some(rc) => return Some(rc),
                None if t0.elapsed() >= limit => return None,
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }
}

static CHILDREN: Mutex<Vec<Arc<dyn Process>>> = Mutex::new(Vec::new());
/// symnavi_dde.vbs が作った（見えない）Excel の PID。cscript を止めても Excel は残るので、PID で終了させる
static OWNED: Mutex<Vec<u32>> = Mutex::new(Vec::new());

pub fn register(p: Arc<dyn Process>) -> Arc<dyn Process> {
    CHILDREN.lock().unwrap().push(p.clone());
    p
}

pub fn unregister(p: &Arc<dyn Process>) {
    CHILDREN.lock().unwrap().retain(|c| c.pid() != p.pid());
}

pub fn own_excel(pid: u32) {
    OWNED.lock().unwrap().push(pid);
}

/// ツールが作った Excel が残っていれば終了させる
pub fn close_excel(pid: u32) {
    if pid == 0 {
        return;
    }
    // VBScript が自分で閉じるのを最大 3 秒待つ
    let t0 = Instant::now();
    while sys::pid_alive(pid) && t0.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(100));
    }
    kill_excel(pid);
    OWNED.lock().unwrap().retain(|p| *p != pid);
}

fn kill_excel(pid: u32) -> bool {
    if !sys::pid_alive(pid) {
        return false;
    }
    let ok = sys::kill_pid(pid);
    log::warn!(target: LOG, "残っていたツールの Excel を終了させました (pid={pid} rc={})", !ok as i32);
    ok
}

/// 残っている子プロセスをすべて終了させる。戻り値は終了させた数
pub fn kill_children() -> usize {
    let mut n = std::mem::take(&mut *OWNED.lock().unwrap()).into_iter().filter(|p| kill_excel(*p)).count();
    for p in std::mem::take(&mut *CHILDREN.lock().unwrap()) {
        if p.poll().is_some() {
            continue;
        }
        // まず普通に閉じる（SymNavi はサーバからログオフできる）。応答が無ければ強制終了
        if winwatch::post_close(p.pid()) == 0 || p.wait(Duration::from_secs(5)).is_none() {
            p.kill();
            p.wait(Duration::from_secs(5));
        }
        n += 1;
    }
    n
}

pub struct Output {
    pub rc: i32,
    pub lines: Vec<String>,
    pub timed_out: bool,
}

/// 子プロセスを動かし、標準出力（標準エラーも）を 1 行ずつ on_line に渡す。
/// 何も出力しないまま止まっても必ず終わらせる。on_line が Err を返したら止めて、その Err を返す。
pub fn run_lines(mut cmd: Command, limit: Duration, on_line: &mut dyn FnMut(&str) -> Result<()>) -> Result<Output> {
    let (reader, writer) = std::io::pipe()?;
    cmd.stdin(std::process::Stdio::null()).stdout(writer.try_clone()?).stderr(writer);
    let child = cmd.spawn()?;
    drop(cmd); // 書き手を閉じる（子が終わったら読み終わるように）
    let proc = register(os::wrap(child));
    let (over, done) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (p, o, d) = (proc.clone(), over.clone(), done.clone());
    std::thread::spawn(move || {
        let t0 = Instant::now();
        while !d.load(SeqCst) {
            if t0.elapsed() >= limit {
                o.store(true, SeqCst);
                p.kill();
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let mut lines = Vec::new();
    let mut result = Ok(());
    let mut r = BufReader::new(reader);
    let mut raw = Vec::new();
    while result.is_ok() {
        raw.clear();
        match r.read_until(b'\n', &mut raw) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line = decode_console(&raw).trim_end_matches(['\r', '\n']).to_string();
        if !line.trim().is_empty() {
            result = on_line(&line);
            lines.push(line);
        }
    }
    if result.is_err() {
        proc.kill();
    }
    let rc = proc.wait(Duration::from_secs(30));
    done.store(true, SeqCst);
    if rc.is_none() {
        proc.kill();
    }
    unregister(&proc);
    result.map(|()| Output { rc: rc.unwrap_or(-1), lines, timed_out: over.load(SeqCst) })
}

/// 組み込みのスクリプトをファイルにして場所を返す（cscript・PowerShell はファイルを読むため）
pub fn script(dir: &Path, name: &str) -> Result<PathBuf> {
    let text = match name {
        "symnavi_dde.vbs" => include_str!("../../assets/scripts/symnavi_dde.vbs"),
        "xls_to_tsv.vbs" => include_str!("../../assets/scripts/xls_to_tsv.vbs"),
        "accdb_to_tsv.vbs" => include_str!("../../assets/scripts/accdb_to_tsv.vbs"),
        "navi_api.ps1" => include_str!("../../assets/scripts/navi_api.ps1"),
        _ => unreachable!("{name}"),
    };
    let p = dir.join(name);
    if std::fs::read(&p).ok().as_deref() != Some(text.as_bytes()) {
        std::fs::create_dir_all(dir).on(dir)?;
        std::fs::write(&p, text).on(&p)?;
    }
    Ok(p)
}

/// SymNavi を「最小化・フォーカスあり」で起動する（旧 VBA の vbMinimizedFocus と同じ）。
/// args は引用符も含めてそのまま渡す（-u の直後に引用符付きの 3 値が続く書き方のため）
pub fn launch(exe: &Path, args: &str, cwd: Option<&Path>) -> Result<Arc<dyn Process>> {
    os::launch(exe, args, cwd).on(exe).map(register)
}

#[cfg(windows)]
mod os {
    use super::Process;
    use crate::sys::wide;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::sync::{Arc, OnceLock};
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::System::JobObjects::*;
    use windows_sys::Win32::System::Threading::*;

    struct Handle(OwnedHandle, u32);

    impl Process for Handle {
        fn pid(&self) -> u32 {
            self.1
        }
        fn poll(&self) -> Option<i32> {
            let h = self.0.as_raw_handle();
            let mut code = 0;
            unsafe { (WaitForSingleObject(h, 0) == WAIT_OBJECT_0 && GetExitCodeProcess(h, &mut code) != 0).then_some(code as i32) }
        }
        fn kill(&self) {
            unsafe { TerminateProcess(self.0.as_raw_handle(), 1) };
        }
    }

    /// この exe が終わったら（落ちても）子も終わるジョブ
    fn job() -> HANDLE {
        static JOB: OnceLock<usize> = OnceLock::new();
        *JOB.get_or_init(|| unsafe {
            let j = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            let mut i: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            i.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(j, JobObjectExtendedLimitInformation, &i as *const _ as *const _, size_of_val(&i) as u32);
            j as usize
        }) as HANDLE
    }

    fn adopt(h: OwnedHandle, pid: u32) -> Arc<dyn Process> {
        unsafe { AssignProcessToJobObject(job(), h.as_raw_handle()) };
        Arc::new(Handle(h, pid))
    }

    pub fn wrap(c: std::process::Child) -> Arc<dyn Process> {
        let pid = c.id();
        adopt(c.into(), pid)
    }

    pub fn launch(exe: &Path, args: &str, cwd: Option<&Path>) -> std::io::Result<Arc<dyn Process>> {
        let mut line = wide(&format!("\"{}\" {args}", exe.display()));
        let dir = cwd.map(|d| wide(&d.to_string_lossy()));
        unsafe {
            let mut si: STARTUPINFOW = std::mem::zeroed();
            si.cb = size_of::<STARTUPINFOW>() as u32;
            si.dwFlags = STARTF_USESHOWWINDOW;
            si.wShowWindow = 2; // SW_SHOWMINIMIZED
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let d = dir.as_ref().map_or(std::ptr::null(), |d| d.as_ptr());
            if CreateProcessW(std::ptr::null(), line.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, 0, std::ptr::null(), d, &si, &mut pi) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            CloseHandle(pi.hThread);
            Ok(adopt(OwnedHandle::from_raw_handle(pi.hProcess), pi.dwProcessId))
        }
    }
}

#[cfg(unix)]
mod os {
    use super::Process;
    use std::path::Path;
    use std::process::Child;
    use std::sync::{Arc, Mutex};

    struct Kid(Mutex<Child>, u32);

    impl Process for Kid {
        fn pid(&self) -> u32 {
            self.1
        }
        fn poll(&self) -> Option<i32> {
            self.0.lock().unwrap().try_wait().ok().flatten().map(|s| s.code().unwrap_or(-1))
        }
        fn kill(&self) {
            let _ = self.0.lock().unwrap().kill();
        }
    }

    pub fn wrap(c: Child) -> Arc<dyn Process> {
        let pid = c.id();
        Arc::new(Kid(Mutex::new(c), pid))
    }

    pub fn launch(exe: &Path, args: &str, cwd: Option<&Path>) -> std::io::Result<Arc<dyn Process>> {
        let mut c = std::process::Command::new(exe);
        c.arg(args);
        if let Some(d) = cwd {
            c.current_dir(d);
        }
        c.spawn().map(wrap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{Error, Kind};

    /// 同じことをする命令を、Windows は PowerShell（本番の相手と同じ）、ほかは sh で
    fn sh(unix: &str, windows: &str) -> Command {
        let mut c = Command::new(if cfg!(windows) { "powershell" } else { "sh" });
        if cfg!(windows) {
            c.args(["-NoProfile", "-Command", windows]);
        } else {
            c.args(["-c", unix]);
        }
        c
    }

    #[test]
    fn 出力を1行ずつ受け取る() {
        let mut got = Vec::new();
        let o = run_lines(sh("echo a; echo; echo b >&2; exit 3", "'a'; ''; Start-Sleep 1; [Console]::Error.WriteLine('b'); exit 3"), Duration::from_secs(60), &mut |l| {
            got.push(l.to_string());
            Ok(())
        })
        .unwrap();
        assert_eq!((o.rc, o.lines.clone(), o.timed_out), (3, vec!["a".to_string(), "b".into()], false));
        assert_eq!(got, o.lines);
    }

    #[test]
    fn 黙って止まっても時間で終わる_途中で止められる() {
        let t0 = Instant::now();
        assert!(run_lines(sh("exec sleep 90", "Start-Sleep 90"), Duration::from_millis(200), &mut |_| Ok(())).unwrap().timed_out);
        let e = run_lines(sh("echo x; exec sleep 90", "'x'; Start-Sleep 90"), Duration::from_secs(80), &mut |_| Err(Error::new(Kind::Runtime, "止める")));
        assert_eq!(e.err().unwrap().message, "止める");
        assert!(t0.elapsed() < Duration::from_secs(60));
    }
}
