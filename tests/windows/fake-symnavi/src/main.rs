//! 試験用の偽の SymNavi。本物と同じ窓口（DDE: SymNavi|Macro の [Open] [Save] [Copy] [Close]）に答える。
//! 本物で確かめた癖をまねる:
//!   - 起動すると起動画面の小窓を出し、「キャンセル」が押されるまで [Open] を断る（NOTPROCESSED）
//!   - [Open] の後しばらく「処理中」の小窓を出し、画面を前に出す
//!   - 失敗は、OK だけの小窓で知らせる（名前に SAVEERR を含む RNE）
//! 答えの元: FAKE_XLS（保存する xls）・FAKE_CSV（クリップボードに出す Shift-JIS の CSV）。来た命令は FAKE_LOG に 1 行ずつ書く。
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    win::main()
}

#[cfg(windows)]
mod win {
    use std::ptr::null_mut;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst};
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::System::DataExchange::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    static INST: Mutex<u32> = Mutex::new(0);
    static READY: AtomicBool = AtomicBool::new(false);
    static MAIN: AtomicIsize = AtomicIsize::new(0);
    static BUSY: AtomicIsize = AtomicIsize::new(0);
    static OPENED: Mutex<String> = Mutex::new(String::new());

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }
    fn env(k: &str) -> String {
        std::env::var(k).unwrap_or_default()
    }
    fn log(s: &str) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).open(env("FAKE_LOG")) {
            let _ = writeln!(f, "{s}");
        }
    }

    unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            match m {
                WM_CLOSE if h as isize == MAIN.load(SeqCst) => {
                    log("window close");
                    PostQuitMessage(0);
                    0
                }
                WM_COMMAND if h as isize != MAIN.load(SeqCst) => {
                    // 起動画面の「キャンセル」。押されてから命令を受け付ける
                    log(&format!("start screen button={}", wp & 0xffff));
                    if wp & 0xffff == 2 {
                        READY.store(true, SeqCst);
                    }
                    DestroyWindow(h);
                    0
                }
                WM_TIMER => {
                    KillTimer(h, wp);
                    DestroyWindow(BUSY.swap(0, SeqCst) as HWND);
                    0
                }
                _ => DefWindowProcW(h, m, wp, lp),
            }
        }
    }

    /// 本物の小窓と同じクラス（#32770）の窓
    unsafe fn dialog(title: &str, parts: &[(&str, &str, u32)]) -> HWND {
        unsafe {
            let inst = GetModuleHandleW(null_mut());
            let d = CreateWindowExW(0, w("#32770").as_ptr(), w(title).as_ptr(), WS_POPUP | WS_CAPTION | WS_VISIBLE, 60, 60, 420, 200,
                                    MAIN.load(SeqCst) as HWND, null_mut(), inst, null_mut());
            SetWindowLongPtrW(d, GWLP_WNDPROC, proc as *const () as isize);
            for (i, (class, text, id)) in parts.iter().enumerate() {
                CreateWindowExW(0, w(class).as_ptr(), w(text).as_ptr(), WS_CHILD | WS_VISIBLE, 10, 10 + 28 * i as i32, 380, 24, d, *id as usize as HMENU, inst, null_mut());
            }
            d
        }
    }

    fn error_box(text: &str) {
        unsafe { MessageBoxW(MAIN.load(SeqCst) as HWND, w(text).as_ptr(), w("Navigator クライアント").as_ptr(), MB_OK) };
    }

    fn copy() -> bool {
        let Ok(csv) = std::fs::read(env("FAKE_CSV")) else { return false };
        unsafe {
            if OpenClipboard(MAIN.load(SeqCst) as HWND) == 0 {
                return false;
            }
            EmptyClipboard();
            let h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, csv.len() + 1);
            std::ptr::copy_nonoverlapping(csv.as_ptr(), GlobalLock(h) as *mut u8, csv.len());
            GlobalUnlock(h);
            SetClipboardData(RegisterClipboardFormatW(w("Csv").as_ptr()), h);
            CloseClipboard();
        }
        true
    }

    fn command(c: &str) -> bool {
        log(&format!("cmd {c} ready={}", READY.load(SeqCst)));
        let args: Vec<&str> = c.split('"').skip(1).step_by(2).collect();
        let main = MAIN.load(SeqCst) as HWND;
        if c.starts_with("[Open(") {
            if !READY.load(SeqCst) || !std::path::Path::new(args[0]).is_file() {
                return false;
            }
            *OPENED.lock().unwrap() = args[0].into();
            unsafe {
                ShowWindow(main, SW_SHOWNORMAL); // 本物（MFC）は開くたびに前に出る
                BUSY.store(dialog("処理中", &[("STATIC", "問い合わせ中です", 100)]) as isize, SeqCst);
                SetTimer(main, 1, 700, None);
            }
            return true;
        }
        if OPENED.lock().unwrap().is_empty() || BUSY.load(SeqCst) != 0 {
            return false;
        }
        if c.starts_with("[Save(") {
            if OPENED.lock().unwrap().contains("SAVEERR") {
                error_box(&format!("集計値を「{}」に保存できませんでした。", args[0]));
                return false;
            }
            let from = if c.contains("\"CSV\"") { "FAKE_CSV" } else { "FAKE_XLS" };
            return std::fs::copy(env(from), args[0]).is_ok();
        }
        if c.starts_with("[Copy()") {
            return copy();
        }
        if c.starts_with("[Close()") {
            OPENED.lock().unwrap().clear();
            return true;
        }
        false
    }

    unsafe extern "system" fn dde(kind: u32, _: u32, _: HCONV, _: HSZ, _: HSZ, data: HDDEDATA, _: usize, _: usize) -> HDDEDATA {
        match kind {
            XTYP_CONNECT => 1 as HDDEDATA,
            XTYP_EXECUTE => unsafe {
                let n = DdeGetData(data, null_mut(), 0, 0);
                let mut b = vec![0u8; n as usize];
                DdeGetData(data, b.as_mut_ptr(), n, 0);
                b.truncate(b.iter().position(|c| *c == 0).unwrap_or(b.len()));
                (if command(&String::from_utf8_lossy(&b)) { DDE_FACK } else { DDE_FNOTPROCESSED }) as usize as HDDEDATA
            },
            _ => null_mut(),
        }
    }

    pub fn main() {
        let line = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
        // 渡された ID・パスワード・サーバー名が、本物と同じ形（-d -u"ID","PASS","SRV"）で届いたか
        log(&format!("start args_ok={}", line == env("FAKE_ARGS")));
        unsafe {
            let class = w("FakeNavigator");
            let inst = GetModuleHandleW(null_mut());
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(proc);
            (wc.hInstance, wc.lpszClassName) = (inst, class.as_ptr());
            RegisterClassW(&wc);
            let main = CreateWindowExW(0, class.as_ptr(), w("Navigator クライアント").as_ptr(), WS_OVERLAPPEDWINDOW, 40, 40, 500, 300, null_mut(), null_mut(), inst, null_mut());
            MAIN.store(main as isize, SeqCst);
            ShowWindow(main, SW_SHOWMINNOACTIVE);
            dialog("Navigator クライアント", &[("BUTTON", "新規", 10), ("BUTTON", "開く", 11), ("BUTTON", "キャンセル", 2), ("BUTTON", "次回の起動時にもこの画面を表示", 12)]);
            let mut id = 0;
            DdeInitializeA(&mut id, Some(dde), APPCLASS_STANDARD, 0);
            *INST.lock().unwrap() = id;
            DdeNameService(id, DdeCreateStringHandleA(id, c"SymNavi".as_ptr().cast(), 1004), null_mut(), DNS_REGISTER);
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            DdeUninitialize(id);
        }
        log("exit");
    }
}
