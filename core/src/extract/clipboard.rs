//! Windows のクリップボードを読む。
//!
//! SymNavi の [Copy()]（富士通の Excel / Word 連携のマクロも使っている命令）で出した問い合わせ表を受け取るため。
//!
//! クリップボードは PC の利用者と共有なので:
//! - 読む前後の通し番号と持ち主（SymNavi の画面か）を確かめ、途中で利用者が別の物をコピーしていたら使わない。
//! - 利用者が入れていた文字は、読み終わったら戻す（文字以外は戻せない）。

use crate::error::Result;

pub struct Table {
    /// "Csv" = SymNavi が登録した CSV（Shift-JIS）/ "CF_UNICODETEXT" = タブ区切りの文字（UTF-8 にして持つ）
    pub format: String,
    pub data: Vec<u8>,
    /// 載っていた形式の一覧
    pub names: Vec<String>,
}

pub trait Clipboard {
    fn available(&self) -> bool;
    /// 通し番号（中身が変わるたびに増える）
    fn sequence(&self) -> u32;
    fn owner_pid(&self) -> u32;
    fn read_table(&self) -> Result<Table>;
    /// 利用者がクリップボードに入れていた文字（無ければ None）
    fn get_text(&self) -> Option<String>;
    /// クリップボードを text にする（None なら空にする）
    fn put_text(&self, text: Option<&str>);
}

pub struct RealClipboard;

#[cfg(not(windows))]
impl Clipboard for RealClipboard {
    fn available(&self) -> bool {
        false
    }
    fn sequence(&self) -> u32 {
        0
    }
    fn owner_pid(&self) -> u32 {
        0
    }
    fn read_table(&self) -> Result<Table> {
        Err(crate::error::Error::extract("クリップボードは Windows でのみ使えます", "CLP-001"))
    }
    fn get_text(&self) -> Option<String> {
        None
    }
    fn put_text(&self, _: Option<&str>) {}
}

#[cfg(windows)]
mod os {
    use super::*;
    use crate::error::Error;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::DataExchange::*;
    use windows_sys::Win32::System::Memory::*;

    const CF_TEXT: u32 = 1;
    const CF_UNICODETEXT: u32 = 13;

    /// 開いている間だけ使える。ほかのアプリが開いている間は少し待って取り直す
    struct Open;
    impl Open {
        fn new(limit: Duration) -> Result<Self> {
            let t0 = Instant::now();
            while unsafe { OpenClipboard(std::ptr::null_mut()) } == 0 {
                if t0.elapsed() > limit {
                    return Err(Error::extract("クリップボードを開けません（ほかのアプリが使用中）", "CLP-001"));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(Open)
        }

        fn formats(&self) -> Vec<(u32, String)> {
            let (mut out, mut f) = (Vec::new(), 0);
            loop {
                f = unsafe { EnumClipboardFormats(f) };
                if f == 0 {
                    return out;
                }
                let mut b = [0u16; 128];
                let n = unsafe { GetClipboardFormatNameW(f, b.as_mut_ptr(), 128) };
                out.push((f, match f {
                    _ if n > 0 => String::from_utf16_lossy(&b[..n as usize]),
                    CF_TEXT => "CF_TEXT".into(),
                    CF_UNICODETEXT => "CF_UNICODETEXT".into(),
                    _ => f.to_string(),
                }));
            }
        }

        fn bytes(&self, format: u32) -> Option<Vec<u8>> {
            unsafe {
                let h = GetClipboardData(format);
                if h.is_null() {
                    return None;
                }
                let p = GlobalLock(h);
                if p.is_null() {
                    return None;
                }
                let v = std::slice::from_raw_parts(p as *const u8, GlobalSize(h)).to_vec();
                GlobalUnlock(h);
                Some(v)
            }
        }

        fn text(&self) -> Option<String> {
            let units: Vec<u16> = self.bytes(CF_UNICODETEXT)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
            Some(String::from_utf16_lossy(&units))
        }
    }
    impl Drop for Open {
        fn drop(&mut self) {
            unsafe { CloseClipboard() };
        }
    }

    impl Clipboard for RealClipboard {
        fn available(&self) -> bool {
            true
        }
        fn sequence(&self) -> u32 {
            unsafe { GetClipboardSequenceNumber() }
        }
        fn owner_pid(&self) -> u32 {
            let w = unsafe { GetClipboardOwner() };
            if w.is_null() { 0 } else { crate::winapi::pid(w as usize) }
        }
        fn read_table(&self) -> Result<Table> {
            let c = Open::new(Duration::from_secs(5))?;
            let formats = c.formats();
            let names: Vec<String> = formats.iter().map(|f| f.1.clone()).collect();
            if let Some((f, n)) = formats.iter().find(|f| f.1.eq_ignore_ascii_case("csv")) {
                if let Some(mut data) = c.bytes(*f) {
                    data.truncate(data.iter().position(|b| *b == 0).unwrap_or(data.len()));
                    return Ok(Table { format: n.clone(), data, names });
                }
            }
            if let Some(t) = c.text() {
                return Ok(Table { format: "CF_UNICODETEXT".into(), data: t.into_bytes(), names });
            }
            let on = if names.is_empty() { "なし".into() } else { names.join(", ") };
            Err(Error::extract(format!("クリップボードに表がありません（載っていた形式: {on}）"), "CLP-001"))
        }
        fn get_text(&self) -> Option<String> {
            Open::new(Duration::from_secs(1)).ok()?.text()
        }
        fn put_text(&self, text: Option<&str>) {
            let Ok(_c) = Open::new(Duration::from_secs(1)) else { return };
            unsafe {
                EmptyClipboard();
                let Some(t) = text else { return };
                let w = crate::sys::wide(t);
                let h = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
                let p = if h.is_null() { std::ptr::null_mut() } else { GlobalLock(h) };
                if p.is_null() {
                    return;
                }
                std::ptr::copy_nonoverlapping(w.as_ptr(), p as *mut u16, w.len());
                GlobalUnlock(h);
                SetClipboardData(CF_UNICODETEXT, h); // 渡したものは Windows の持ち物になる
            }
        }
    }
}
