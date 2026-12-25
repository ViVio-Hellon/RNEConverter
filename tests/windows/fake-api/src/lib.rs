//! 試験用の偽の拡張 API（SymNaviA.dll、32bit）。navi_api.ps1 が呼ぶ関数だけを、同じ形で持つ。
//! 答えの元: FAKE_API_TSV（1 行目が列名、Shift-JIS のタブ区切り）。名前に APIERR を含む RNE は開けない。
#![cfg(windows)]
#![allow(non_snake_case, clippy::missing_safety_doc)]

use std::ffi::{CStr, c_char, c_void};
use std::sync::Mutex;

type Ptr = *mut c_void;
type Bstr = *mut u16;

#[link(name = "oleaut32")]
unsafe extern "system" {
    fn SysAllocStringByteLen(p: *const u8, n: u32) -> Bstr;
}

struct State {
    login: bool,
    oracle: bool,
    rows: Vec<Vec<u8>>,
    loaded: i32,
}
static ST: Mutex<State> = Mutex::new(State { login: false, oracle: false, rows: Vec::new(), loaded: 0 });
const DOC: Ptr = 0x1000 as Ptr;

fn s(p: *const c_char) -> String {
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}
fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_default()
}
/// ANSI のバイト列をそのまま入れた BSTR（本物と同じ）
unsafe fn give(to: *mut Bstr, b: &[u8]) {
    unsafe { *to = SysAllocStringByteLen(b.as_ptr(), b.len() as u32) }
}
fn login_ok(id: *const c_char, pass: *const c_char) -> bool {
    s(id) == env("FAKE_ID") && s(pass) == env("FAKE_PASS")
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviOpenSession(rc: *mut i32, id: *const c_char, pass: *const c_char, server: *const c_char) {
    let ok = login_ok(id, pass) && !s(server).is_empty();
    ST.lock().unwrap().login = ok;
    unsafe { *rc = if ok { 0 } else { 1 } }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviCloseSession() {
    ST.lock().unwrap().login = false;
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviConnectResourceNoAuth(rc: *mut i32) {
    unsafe { *rc = 0 }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviConnectOracle(rc: *mut i32, id: *const c_char, pass: *const c_char) {
    let ok = login_ok(id, pass);
    ST.lock().unwrap().oracle = ok;
    unsafe { *rc = if ok { 0 } else { 1 } }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviOpenCatalog(rc: *mut i32, path: *const c_char) -> Ptr {
    let mut st = ST.lock().unwrap();
    let ok = st.login && st.oracle && !s(path).contains("APIERR") && std::path::Path::new(&s(path)).is_file();
    let raw = std::fs::read(env("FAKE_API_TSV")).unwrap_or_default();
    st.rows = raw.split(|b| *b == b'\n').filter(|l| !l.is_empty()).map(|l| l.to_vec()).collect();
    st.loaded = 0;
    unsafe { *rc = if ok { 0 } else { 2 } }
    if ok { DOC } else { std::ptr::null_mut() }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviCloseCatalog(_: Ptr) {}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviExecuteCatalog(_: Ptr, rc: *mut i32, state: *mut i32, _: i32, _: i32) {
    let mut st = ST.lock().unwrap();
    st.loaded = 100.min(st.rows.len() as i32 - 1); // 実行の直後は一部だけ届いている
    unsafe { (*rc, *state) = (0, 1) }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviGetRecordNumber(_: Ptr, rc: *mut i32, n: *mut i32) {
    unsafe { (*rc, *n) = (0, ST.lock().unwrap().loaded) }
}
fn fields() -> Vec<Vec<u8>> {
    ST.lock().unwrap().rows[0].split(|b| *b == b'\t').map(|c| c.to_vec()).collect()
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviGetFieldNumber(_: Ptr, rc: *mut i32, n: *mut i32) {
    unsafe { (*rc, *n) = (0, fields().len() as i32) }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviDownLoadData(_: Ptr, rc: *mut i32, count: i32, got: *mut i32) {
    let mut st = ST.lock().unwrap();
    let n = count.min(st.rows.len() as i32 - 1 - st.loaded);
    st.loaded += n;
    unsafe { (*rc, *got) = (0, n) }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviGetRecordData(_: Ptr, rc: *mut i32, row: i32, _: i32, text: *mut Bstr) {
    let st = ST.lock().unwrap();
    // 本物の行は 1 から
    match (1..=st.loaded).contains(&row).then(|| &st.rows[row as usize]) {
        Some(r) => unsafe {
            give(text, r);
            *rc = 0
        },
        None => unsafe { *rc = 3 },
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviGetErrorCode(code: *mut i32) {
    unsafe { *code = 70604 }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviGetErrorMessage(rc: *mut i32, text: *mut Bstr) {
    unsafe {
        *rc = 0;
        give(text, b"fake error")
    }
}
// 列の名前。実機と同じく、管理ポイントは種類 1、データ項目は種類 4（種類 3 は列ではない）。最初の 3 列を管理ポイントとする
const CP: usize = 3;
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviGetControlPointNumber(_: Ptr, rc: *mut i32, kind: i32, n: *mut i32) {
    unsafe { (*rc, *n) = (0, if kind == 1 { CP as i32 } else { 0 }) }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviGetDataItemNumber(_: Ptr, rc: *mut i32, kind: i32, n: *mut i32) {
    unsafe { (*rc, *n) = (0, match kind { 4 => (fields().len() - CP) as i32, 3 => 1, _ => 0 }) }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviGetControlPoint2(_: Ptr, rc: *mut i32, _: i32, i: i32) -> Ptr {
    unsafe { *rc = 0 }
    (i as usize + 1) as Ptr
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviGetDataItem2(_: Ptr, rc: *mut i32, _: i32, i: i32) -> Ptr {
    unsafe { *rc = 0 }
    (i as usize + 1 + CP) as Ptr
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviGetNameCP(cp: Ptr, rc: *mut i32, _: i32, text: *mut Bstr) {
    unsafe {
        *rc = 0;
        give(text, &fields()[cp as usize - 1])
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn NaviGetNameDI(di: Ptr, rc: *mut i32, text: *mut Bstr) {
    unsafe { NaviGetNameCP(di, rc, 0, text) }
}
