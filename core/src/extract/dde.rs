//! DDE クライアント（Windows の DDEML を直接呼ぶ。Excel 不要）。
//!
//! 旧 VBA は Excel の DDEInitiate / DDEExecute を使っていた。Excel 経由だと見えない Excel を 1 つ起動する必要があり、
//! 命令が「処理された」のか「受け流された」のか分からないので、Windows の DDEML（user32.dll）を直接使う。命令ごとに
//!   受け付けた / 忙しい（BUSY）/ 処理しなかった（NOTPROCESSED）/ 時間切れ
//! が分かる。
//!
//! DDEML は「初期化したスレッド」で全部の呼び出しを行い、待つ間もそのスレッドのメッセージを流す必要がある
//! （流さないと、他のアプリの DDE 一斉呼びかけを止めてしまう）。待ちには pump() を使う。

use std::time::{Duration, Instant};

use crate::error::Result;

pub const FACK: u32 = 0x8000;
pub const BUSY: u32 = 0x4001;
pub const EXECACKTIMEOUT: u32 = 0x4005;
pub const NOTPROCESSED: u32 = 0x4009;

pub fn err_name(code: u32) -> String {
    const NAMES: [&str; 18] = [
        "ADVACKTIMEOUT", "BUSY", "DATAACKTIMEOUT", "DLL_NOT_INITIALIZED", "DLL_USAGE", "EXECACKTIMEOUT", "INVALIDPARAMETER", "LOW_MEMORY",
        "MEMORY_ERROR", "NOTPROCESSED", "NO_CONV_ESTABLISHED", "POKEACKTIMEOUT", "POSTMSG_FAILED", "REENTRANCY", "SERVER_DIED", "SYS_ERROR",
        "UNADVACKTIMEOUT", "UNFOUND_QUEUE_ID",
    ];
    match code {
        0 => "NO_ERROR".into(),
        _ => code.checked_sub(0x4000).and_then(|i| NAMES.get(i as usize)).map(|s| s.to_string()).unwrap_or_else(|| format!("0x{code:04X}")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reply {
    /// 受け付けたか
    pub ok: bool,
    pub flags: u32,
    pub err: u32,
}

/// DDE の会話 1 つ。落とすと切れる
pub trait Dde {
    fn connect(&mut self, service: &str, topic: &str) -> bool;
    fn last_error(&self) -> u32;
    fn execute(&mut self, command: &str, timeout_ms: u32) -> Reply;
    /// 待つ間もこのスレッドのメッセージを流す
    fn pump(&mut self, seconds: f64);
}

/// 断られた命令を送り直す間隔
const RETRY_INTERVAL_SEC: f64 = 0.5;

pub struct Retry<'a> {
    pub name: &'a str,
    pub timeout_ms: u32,
    /// 送り直す上限
    pub limit_sec: f64,
    pub cancel: &'a dyn Fn() -> bool,
    /// (秒, 断られた理由)
    pub on_retry: &'a mut dyn FnMut(f64, &str),
}

/// 命令を送る。「忙しい」「処理しない」と返されたら上限まで送り直す。
///
/// 実機の SymNavi は、起動して「Navigator クライアント」の小窓を出した直後（ログイン中とみられる）は
/// 命令を NOTPROCESSED で断る。旧 VBA（Excel 経由）ではこの返事が見えず、受け付けられたように見えていた。
pub fn execute_with_retry(api: &mut dyn Dde, command: &str, r: Retry, line: &dyn Fn(String)) -> Reply {
    let (t0, name) = (Instant::now(), r.name);
    for tries in 1.. {
        let ts = Instant::now();
        let got = api.execute(command, r.timeout_ms);
        let (took, waited) = (ts.elapsed().as_secs_f64(), t0.elapsed().as_secs_f64());
        if got.ok {
            line(format!("cmd {name} ok sec={took:.1} tries={tries} waited={waited:.1} flags=0x{:04X}", got.flags));
            return got;
        }
        let why = err_name(got.err);
        if matches!(got.err, BUSY | NOTPROCESSED) && waited < r.limit_sec && !(r.cancel)() {
            line(format!("cmd {name} {} tries={tries} waited={waited:.1} (retry)", why.to_lowercase()));
            (r.on_retry)(waited, &why);
            api.pump(RETRY_INTERVAL_SEC);
            continue;
        }
        line(format!("cmd {name} error={why} sec={took:.1} tries={tries} waited={waited:.1}"));
        return got;
    }
    unreachable!()
}

pub fn sleep_rest(end: Instant, step: Duration) -> bool {
    let left = end.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return false;
    }
    std::thread::sleep(left.min(step));
    true
}

#[cfg(windows)]
pub fn open() -> Result<Box<dyn Dde>> {
    os::Win32Dde::new().map(|d| Box::new(d) as Box<dyn Dde>)
}

#[cfg(not(windows))]
pub fn open() -> Result<Box<dyn Dde>> {
    Err(crate::error::Error::extract("DDE は Windows でのみ使えます", "ENV-002"))
}

#[cfg(windows)]
mod os {
    use super::*;
    use crate::error::Error;
    use crate::sys::wide;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Globalization::{WideCharToMultiByte, CP_ACP};
    use windows_sys::Win32::System::DataExchange::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const CP_WINANSI: i32 = 1004;

    /// Windows の既定の文字コード（日本語なら Shift-JIS）。終端の 0 付き。SymNavi のような古いアプリと同じ
    fn ansi(s: &str) -> Vec<u8> {
        let w = wide(s);
        unsafe {
            let n = WideCharToMultiByte(CP_ACP, 0, w.as_ptr(), w.len() as i32, std::ptr::null_mut(), 0, std::ptr::null(), std::ptr::null_mut());
            let mut out = vec![0u8; n.max(0) as usize];
            WideCharToMultiByte(CP_ACP, 0, w.as_ptr(), w.len() as i32, out.as_mut_ptr(), n, std::ptr::null(), std::ptr::null_mut());
            out
        }
    }

    unsafe extern "system" fn callback(_: u32, _: u32, _: HCONV, _: HSZ, _: HSZ, _: HDDEDATA, _: usize, _: usize) -> HDDEDATA {
        std::ptr::null_mut() // クライアントだけなので何もしない
    }

    /// DDEML の薄い包み（ANSI 版）
    pub struct Win32Dde {
        inst: u32,
        conv: HCONV,
    }

    impl Win32Dde {
        pub fn new() -> Result<Self> {
            let mut inst = 0;
            let rc = unsafe { DdeInitializeA(&mut inst, Some(callback), APPCMD_CLIENTONLY, 0) };
            if rc != 0 {
                return Err(Error::extract(format!("DDE を初期化できません（{}）", err_name(rc)), "ENV-002"));
            }
            Ok(Win32Dde { inst, conv: std::ptr::null_mut() })
        }
    }

    impl Dde for Win32Dde {
        fn connect(&mut self, service: &str, topic: &str) -> bool {
            unsafe {
                let hs = DdeCreateStringHandleA(self.inst, ansi(service).as_ptr(), CP_WINANSI);
                let ht = DdeCreateStringHandleA(self.inst, ansi(topic).as_ptr(), CP_WINANSI);
                self.conv = DdeConnect(self.inst, hs, ht, std::ptr::null());
                DdeFreeStringHandle(self.inst, hs);
                DdeFreeStringHandle(self.inst, ht);
            }
            !self.conv.is_null()
        }

        fn last_error(&self) -> u32 {
            unsafe { DdeGetLastError(self.inst) }
        }

        fn execute(&mut self, command: &str, timeout_ms: u32) -> Reply {
            let data = ansi(command);
            let mut flags = 0;
            let h = unsafe {
                DdeClientTransaction(data.as_ptr(), data.len() as u32, self.conv, std::ptr::null_mut(), 0, XTYP_EXECUTE, timeout_ms, &mut flags)
            };
            let ok = !h.is_null();
            let err = if ok { 0 } else { self.last_error() };
            if h as usize > 1 {
                unsafe { DdeFreeDataHandle(h) }; // 同期の実行は TRUE(1) を返す。データハンドルが来たら解放する
            }
            Reply { ok, flags, err }
        }

        fn pump(&mut self, seconds: f64) {
            let end = Instant::now() + Duration::from_secs_f64(seconds);
            loop {
                unsafe {
                    let mut m: MSG = std::mem::zeroed();
                    while PeekMessageW(&mut m, 0 as HWND, 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&m);
                        DispatchMessageW(&m);
                    }
                }
                if !sleep_rest(end, Duration::from_millis(50)) {
                    return;
                }
            }
        }
    }

    impl Drop for Win32Dde {
        fn drop(&mut self) {
            unsafe {
                if !self.conv.is_null() {
                    DdeDisconnect(self.conv);
                }
                DdeUninitialize(self.inst);
            }
        }
    }
}
