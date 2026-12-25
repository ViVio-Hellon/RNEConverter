//! 共有フォルダ上の SQLite を安全に読むための約束事:
//! - 読み取り専用で開き、すぐ読んで閉じる。開きっぱなしにすると配布側の差し替えが失敗する。
//! - `immutable=1` でロックを取らずに読む（ネットワーク共有でのロックの不確実さを避ける）。
//! - "database is locked" が出たら待って再試行する。

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::error::{Error, Kind, Result};

const LOG: &str = "app.store.reader";

/// sqlite3 の URI。**UNC（共有フォルダ）のパスを壊さない。**
/// `file://サーバ/共有/…` だと SQLite は「invalid uri authority」で拒むので、authority を空にして書く:
/// `\\サーバ\共有\x.sqlite3` → `file:////サーバ/共有/x.sqlite3`
pub fn to_uri(path: &str, query: &str) -> String {
    let quote = |s: &str, safe: &str| {
        s.bytes()
            .map(|b| if b.is_ascii_alphanumeric() || b"_.-~".contains(&b) || safe.as_bytes().contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
            .collect::<String>()
    };
    let slashed = path.replace('\\', "/");
    let uri = if path.starts_with("\\\\") || path.starts_with("//") {
        format!("file:////{}", quote(slashed.trim_start_matches('/'), "/"))
    } else if path.as_bytes().get(1) == Some(&b':') {
        format!("file:///{}", quote(&slashed, "/:"))
    } else {
        format!("file:{}", quote(path, "/"))
    };
    if query.is_empty() { uri } else { format!("{uri}?{query}") }
}

pub fn connect_readonly(path: &Path) -> Result<Connection> {
    if !path.exists() {
        return Err(Error::new(Kind::NotFound, path.display().to_string()));
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(to_uri(&path.to_string_lossy(), "mode=ro&immutable=1"), flags)?;
    conn.busy_timeout(Duration::from_secs(30))?;
    Ok(conn)
}

fn busy(e: &Error) -> bool {
    let m = e.message.to_lowercase();
    e.kind == Kind::Runtime && ["locked", "busy", "i/o"].iter().any(|w| m.contains(w))
}

/// 使用中のときは待つ時間を倍にしながら再試行する
pub fn with_retry_wait<T>(retries: u32, base_wait: f64, mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let mut i = 0;
    loop {
        match f() {
            Err(e) if busy(&e) && i + 1 < retries => {
                let wait = base_wait * 2f64.powi(i as i32);
                i += 1;
                log::warn!(target: LOG, "SQLite が使用中のため {wait:.1} 秒待って再試行 ({i}/{retries}): {e}");
                std::thread::sleep(Duration::from_secs_f64(wait));
            }
            other => return other,
        }
    }
}

pub fn with_retry<T>(f: impl FnMut() -> Result<T>) -> Result<T> {
    with_retry_wait(5, 0.5, f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 共有フォルダのuriは壊れない() {
        assert_eq!(to_uri(r"\\srv\共有\x y.sqlite3", "mode=ro"), "file:////srv/%E5%85%B1%E6%9C%89/x%20y.sqlite3?mode=ro");
        assert_eq!(to_uri(r"C:\a#b\x.sqlite3", ""), "file:///C:/a%23b/x.sqlite3");
        assert_eq!(to_uri("/tmp/a?b", "mode=ro"), "file:/tmp/a%3Fb?mode=ro");
    }

    #[test]
    fn 使用中なら待って読み直す() {
        let mut n = 0;
        let r = with_retry_wait(5, 0.001, || {
            n += 1;
            if n < 3 { Err(Error::new(Kind::Runtime, "database is locked")) } else { Ok(n) }
        });
        assert_eq!(r.unwrap(), 3);
        let mut n = 0;
        let r: Result<()> = with_retry_wait(3, 0.001, || {
            n += 1;
            Err(Error::new(Kind::Runtime, "no such table: x"))
        });
        assert!(r.is_err() && n == 1);
    }
}
