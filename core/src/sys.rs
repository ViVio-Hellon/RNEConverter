//! PC・利用者・プロセスのこと（OS ごとの違いをここに閉じ込める）。

use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

pub fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// PC の名前そのまま（ロック・案内・記録の「host」に書く）
pub fn raw_host() -> String {
    static H: OnceLock<String> = OnceLock::new();
    H.get_or_init(os::host).clone()
}

/// ファイル名に使える形の PC 名
pub fn host_name() -> String {
    let raw = env("COMPUTERNAME");
    let raw = if raw.is_empty() { raw_host() } else { raw };
    let s: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).take(40).collect();
    if s.is_empty() { "PC".into() } else { s }
}

pub fn user_name() -> String {
    ["LOGNAME", "USER", "LNAME", "USERNAME"].iter().map(|n| env(n)).find(|v| !v.is_empty()).unwrap_or_default()
}

/// 子プロセス。黒い窓を出さない
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    c
}

pub struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
}

/// 名前（大文字小文字は区別しない）ごとのプロセス数。Windows 以外は None
pub fn count_processes(names: &[String]) -> Option<Vec<(String, usize)>> {
    if !cfg!(windows) {
        return None;
    }
    let all = os::processes();
    Some(names.iter().map(|n| (n.clone(), all.iter().filter(|p| p.name.eq_ignore_ascii_case(n)).count())).collect())
}

/// プロセスと、その子・孫を終わらせる
pub fn kill_tree(pid: u32) -> bool {
    let all = os::processes();
    let mut targets = vec![pid];
    let mut i = 0;
    while i < targets.len() {
        let t = targets[i];
        // 番号の使い回しで無関係のプロセスを子と取り違えないよう、親より後に起動したものだけ
        let born = process_started(t);
        targets.extend(all.iter().filter(|p| p.parent == t && p.pid != t && process_started(p.pid) >= born).map(|p| p.pid));
        i += 1;
    }
    let ok = kill_pid(pid);
    for t in &targets[1..] {
        kill_pid(*t);
    }
    ok
}

pub fn copy_with_time(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::copy(src, dst)?;
    if let Ok(t) = std::fs::metadata(src).and_then(|m| m.modified()) {
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(dst) {
            let _ = f.set_modified(t);
        }
    }
    Ok(())
}

/// 既定のアプリ（ブラウザ・エクスプローラー）で開く
pub fn open_path(target: &str) -> bool {
    #[cfg(debug_assertions)] // 試験で、ブラウザを何回開いたかを数えるため（配る exe には入らない）
    if let Some(f) = std::env::var_os("RNE_TEST_OPEN_LOG") {
        use std::io::Write;
        return std::fs::OpenOptions::new().create(true).append(true).open(f).and_then(|mut f| writeln!(f, "{target}")).is_ok();
    }
    os::open_path(target)
}

pub use os::{alert, attach_console, can_ask, file_released, disk_free, kill_pid, os_name, pid_alive, process_started, processes};

#[cfg(windows)]
mod os {
    use super::Proc;
    use std::path::Path;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    use windows_sys::Win32::System::SystemInformation::*;
    use windows_sys::Win32::System::Threading::*;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;

    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }
    fn open(pid: u32, access: u32) -> Option<Handle> {
        if pid == 0 {
            return None;
        }
        let h = unsafe { OpenProcess(access, 0, pid) };
        (!h.is_null()).then_some(Handle(h))
    }

    pub fn host() -> String {
        let mut buf = [0u16; 256];
        let mut n = 256;
        if unsafe { GetComputerNameExW(ComputerNameDnsHostname, buf.as_mut_ptr(), &mut n) } == 0 {
            return super::env("COMPUTERNAME");
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }

    pub fn pid_alive(pid: u32) -> bool {
        let Some(h) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { return false };
        let mut code = 0;
        unsafe { GetExitCodeProcess(h.0, &mut code) != 0 && code == STILL_ACTIVE as u32 }
    }

    /// プロセスの起動時刻（エポック秒）。Windows は PID を使い回すので、起動時刻も比べる
    pub fn process_started(pid: u32) -> Option<f64> {
        let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
        let p = t.as_mut_ptr();
        if unsafe { GetProcessTimes(h.0, p, p.add(1), p.add(2), p.add(3)) } == 0 {
            return None;
        }
        let v = (t[0].dwHighDateTime as u64) << 32 | t[0].dwLowDateTime as u64; // 1601-01-01 からの 100ns
        Some(v as f64 / 1e7 - 11_644_473_600.0)
    }

    /// ほかのプログラムが書き込みのために開いていなければ true。
    /// 共有なしで開いてみて、開けなければ（共有違反）まだ書いている
    pub fn file_released(p: &Path) -> bool {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(0).open(p).is_ok()
    }

    pub fn kill_pid(pid: u32) -> bool {
        open(pid, PROCESS_TERMINATE).is_some_and(|h| unsafe { TerminateProcess(h.0, 1) } != 0)
    }

    pub fn processes() -> Vec<Proc> {
        let mut out = Vec::new();
        unsafe {
            let h = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if h == INVALID_HANDLE_VALUE {
                return out;
            }
            let h = Handle(h);
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(h.0, &mut e);
            while ok != 0 {
                let n = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
                out.push(Proc { pid: e.th32ProcessID, parent: e.th32ParentProcessID, name: String::from_utf16_lossy(&e.szExeFile[..n]) });
                ok = Process32NextW(h.0, &mut e);
            }
        }
        out
    }

    pub fn disk_free(p: &Path) -> Option<u64> {
        let mut free = 0u64;
        let ok = unsafe { GetDiskFreeSpaceExW(wide(&p.to_string_lossy()).as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
        (ok != 0).then_some(free)
    }

    pub fn os_name() -> String {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        // GetVersionEx は互換のため古い版を答えるので、ntdll に聞く
        unsafe {
            let m = GetModuleHandleW(wide("ntdll.dll").as_ptr());
            if let Some(f) = GetProcAddress(m, c"RtlGetVersion".as_ptr() as *const u8) {
                let f: unsafe extern "system" fn(*mut OSVERSIONINFOW) -> i32 = std::mem::transmute(f);
                let mut v: OSVERSIONINFOW = std::mem::zeroed();
                v.dwOSVersionInfoSize = size_of::<OSVERSIONINFOW>() as u32;
                if f(&mut v) == 0 {
                    let name = if v.dwMajorVersion == 10 && v.dwBuildNumber >= 22000 { 11 } else { v.dwMajorVersion };
                    return format!("Windows-{name}-{}.{}.{}", v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber);
                }
            }
        }
        "Windows".into()
    }

    /// 既定のアプリで開く（URL・フォルダ）
    /// 呼び出し元のコンソール（start.bat・コマンドプロンプト）に出力をつなぐ。
    /// exe は窓のアプリとして作ってあるので、自分からつながないと何も表示されない
    pub fn attach_console() {
        use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_CHAR, FILE_TYPE_DISK, FILE_TYPE_PIPE, FILE_TYPE_UNKNOWN};
        use windows_sys::Win32::System::Console::{
            AttachConsole, GetConsoleMode, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        // AttachConsole は、start.bat の `> 記録.txt` や `| find` で渡された出力先もコンソールに置き換えるので、つないだ後に戻す
        unsafe {
            // 標準出力がもうパイプかファイルなら、つなぐ必要が無い（連携契約 v1 §10）
            let out = GetStdHandle(STD_OUTPUT_HANDLE);
            if matches!(GetFileType(out), FILE_TYPE_DISK | FILE_TYPE_PIPE) {
                return;
            }
            let given = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|n| (n, GetStdHandle(n))).map(|(n, h)| (n, h, GetFileType(h)));
            if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                return;
            }
            for (n, h, kind) in given {
                let console = kind == FILE_TYPE_CHAR && GetConsoleMode(h, &mut 0) != 0; // nul は文字の装置だがコンソールではない
                if kind != FILE_TYPE_UNKNOWN && !console {
                    SetStdHandle(n, h);
                }
            }
        }
    }

    /// 利用者がキーを押して答えられるか: 入力も出力もコンソールで、その窓が見えている
    pub fn can_ask() -> bool {
        use windows_sys::Win32::System::Console::{GetConsoleMode, GetConsoleWindow, GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetClassNameW, IsWindowVisible};
        unsafe {
            if [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE].iter().any(|n| GetConsoleMode(GetStdHandle(*n), &mut 0) == 0) {
                return false;
            }
            let w = GetConsoleWindow();
            let mut name = [0u16; 64];
            let n = GetClassNameW(w, name.as_mut_ptr(), 64).max(0) as usize;
            // Windows Terminal の中では、見えない代わりの窓（PseudoConsoleWindow）が返る
            !w.is_null() && (IsWindowVisible(w) != 0 || String::from_utf16_lossy(&name[..n]) == "PseudoConsoleWindow")
        }
    }

    pub fn alert(title: &str, text: &str) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
        unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide(title).as_ptr(), MB_ICONERROR) };
    }

    pub fn open_path(target: &str) -> bool {
        let r = unsafe { ShellExecuteW(std::ptr::null_mut(), wide("open").as_ptr(), wide(target).as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
        r as isize > 32
    }
}

#[cfg(unix)]
mod os {
    use super::Proc;
    use std::path::Path;

    pub fn host() -> String {
        let mut buf = [0u8; 256];
        unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, 255) };
        let n = buf.iter().position(|b| *b == 0).unwrap_or(255);
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }

    /// /proc/<pid>/stat の「)」より後ろ（状態・親・…）
    fn stat(pid: u32) -> Option<Vec<String>> {
        let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        Some(s.rsplit_once(')')?.1.split_whitespace().map(str::to_string).collect())
    }

    pub fn file_released(_: &Path) -> bool {
        true
    }

    pub fn pid_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        if unsafe { libc::kill(pid as i32, 0) } != 0 {
            return std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
        }
        // 終わったが親が片付けていないプロセス（ゾンビ）は終わったものとみなす
        stat(pid).is_none_or(|f| f[0] != "Z")
    }

    pub fn process_started(pid: u32) -> Option<f64> {
        let ticks: f64 = stat(pid)?.get(19)?.parse().ok()?;
        let boot = std::fs::read_to_string("/proc/stat").ok()?;
        let boot: f64 = boot.lines().find_map(|l| l.strip_prefix("btime "))?.trim().parse().ok()?;
        Some(boot + ticks / unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64)
    }

    pub fn kill_pid(pid: u32) -> bool {
        pid > 0 && unsafe { libc::kill(pid as i32, libc::SIGKILL) } == 0
    }

    pub fn processes() -> Vec<Proc> {
        let pids = std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok());
        pids.filter_map(|pid: u32| {
            let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?.trim().to_string();
            Some(Proc { pid, parent: stat(pid)?.get(1)?.parse().ok()?, name })
        })
        .collect()
    }

    pub fn disk_free(p: &Path) -> Option<u64> {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        (unsafe { libc::statvfs(c.as_ptr(), &mut s) } == 0).then(|| s.f_bavail as u64 * s.f_frsize as u64)
    }

    pub fn os_name() -> String {
        format!("Linux-{}", std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim())
    }

    pub fn attach_console() {}

    pub fn can_ask() -> bool {
        use std::io::IsTerminal;
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
    }

    pub fn alert(_title: &str, _text: &str) {}

    pub fn open_path(target: &str) -> bool {
        super::command("xdg-open").arg(target).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().is_ok()
    }
}

#[cfg(windows)]
pub use os::wide;
