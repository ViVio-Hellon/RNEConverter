//! Windows の画面（ウィンドウ）の部品。winwatch と instance が使う。Windows 以外では何も見つからない。

/// ウィンドウの番号（HWND）
pub type Hwnd = usize;

#[cfg(windows)]
mod os {
    use super::Hwnd;
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    fn h(w: Hwnd) -> HWND {
        w as HWND
    }

    unsafe extern "system" fn collect(w: HWND, lp: LPARAM) -> BOOL {
        unsafe { (*(lp as *mut Vec<Hwnd>)).push(w as Hwnd) };
        1
    }

    pub fn top_windows() -> Vec<Hwnd> {
        let mut out: Vec<Hwnd> = Vec::new();
        unsafe { EnumWindows(Some(collect), &mut out as *mut _ as LPARAM) };
        out
    }
    pub fn child_windows(w: Hwnd) -> Vec<Hwnd> {
        let mut out: Vec<Hwnd> = Vec::new();
        unsafe { EnumChildWindows(h(w), Some(collect), &mut out as *mut _ as LPARAM) };
        out
    }
    pub fn visible(w: Hwnd) -> bool {
        unsafe { IsWindowVisible(h(w)) != 0 }
    }
    pub fn iconic(w: Hwnd) -> bool {
        unsafe { IsIconic(h(w)) != 0 }
    }
    pub fn owner(w: Hwnd) -> Hwnd {
        unsafe { GetWindow(h(w), GW_OWNER) as Hwnd }
    }
    pub fn has_minimize_box(w: Hwnd) -> bool {
        unsafe { GetWindowLongW(h(w), GWL_STYLE) as u32 & WS_MINIMIZEBOX != 0 }
    }
    pub fn class(w: Hwnd) -> String {
        let mut b = [0u16; 256];
        let n = unsafe { GetClassNameW(h(w), b.as_mut_ptr(), 256) };
        String::from_utf16_lossy(&b[..n.max(0) as usize])
    }
    pub fn title(w: Hwnd) -> String {
        let n = unsafe { GetWindowTextLengthW(h(w)) };
        if n <= 0 {
            return String::new();
        }
        let mut b = vec![0u16; n as usize + 1];
        let n = unsafe { GetWindowTextW(h(w), b.as_mut_ptr(), n + 1) };
        String::from_utf16_lossy(&b[..n.max(0) as usize])
    }
    /// 部品の文字。応答しない窓で止まらないよう 0.2 秒まで
    pub fn control_text(w: Hwnd) -> Option<String> {
        let mut b = [0u16; 256];
        let mut res = 0usize;
        let ok = unsafe { SendMessageTimeoutW(h(w), WM_GETTEXT, 256, b.as_mut_ptr() as LPARAM, SMTO_ABORTIFHUNG, 200, &mut res) };
        let n = b.iter().position(|c| *c == 0).unwrap_or(b.len());
        (ok != 0).then(|| String::from_utf16_lossy(&b[..n]))
    }
    pub fn pid(w: Hwnd) -> u32 {
        let mut p = 0;
        unsafe { GetWindowThreadProcessId(h(w), &mut p) };
        p
    }
    pub fn exe_of(pid: u32) -> String {
        unsafe {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p.is_null() {
                return String::new();
            }
            let mut b = [0u16; 1024];
            let mut n = 1024;
            let ok = QueryFullProcessImageNameW(p, 0, b.as_mut_ptr(), &mut n);
            CloseHandle(p);
            if ok != 0 { String::from_utf16_lossy(&b[..n as usize]) } else { String::new() }
        }
    }
    pub fn click(w: Hwnd) -> bool {
        unsafe { PostMessageW(h(w), BM_CLICK, 0, 0) != 0 }
    }
    pub fn close(w: Hwnd) -> bool {
        unsafe { PostMessageW(h(w), WM_CLOSE, 0, 0) != 0 }
    }
    /// 最小化（ほかの画面から前を奪わない）
    pub fn minimize(w: Hwnd) {
        unsafe { ShowWindow(h(w), SW_SHOWMINNOACTIVE) };
    }
    pub fn to_front(w: Hwnd) {
        unsafe {
            if iconic(w) {
                ShowWindow(h(w), SW_RESTORE);
            }
            SetForegroundWindow(h(w));
        }
    }
}

#[cfg(not(windows))]
mod os {
    use super::Hwnd;
    pub fn top_windows() -> Vec<Hwnd> {
        Vec::new()
    }
    pub fn child_windows(_: Hwnd) -> Vec<Hwnd> {
        Vec::new()
    }
    pub fn visible(_: Hwnd) -> bool {
        false
    }
    pub fn iconic(_: Hwnd) -> bool {
        false
    }
    pub fn owner(_: Hwnd) -> Hwnd {
        0
    }
    pub fn has_minimize_box(_: Hwnd) -> bool {
        false
    }
    pub fn class(_: Hwnd) -> String {
        String::new()
    }
    pub fn title(_: Hwnd) -> String {
        String::new()
    }
    pub fn control_text(_: Hwnd) -> Option<String> {
        None
    }
    pub fn pid(_: Hwnd) -> u32 {
        0
    }
    pub fn exe_of(_: u32) -> String {
        String::new()
    }
    pub fn click(_: Hwnd) -> bool {
        false
    }
    pub fn close(_: Hwnd) -> bool {
        false
    }
    pub fn minimize(_: Hwnd) {}
    pub fn to_front(_: Hwnd) {}
}

pub use os::*;
