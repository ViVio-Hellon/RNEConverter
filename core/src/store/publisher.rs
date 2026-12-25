//! 完成したファイルを共有フォルダへ「差し替え」で配布する。
//!
//! 1. 共有フォルダに `<name>.sqlite3.tmp-<pid>` としてコピーする（書込中のファイルは誰も読まない）。
//! 2. `<name>.sqlite3` に一度で置き換える。誰かが開いていてできない場合は待って再試行する。
//! 3. それでも置き換えできなければ `<name>.<時刻>.sqlite3` として置き、`<name>.current.json` に最新ファイル名を書く。
//!    案内は設定 output.write_pointer で選ぶ（既定は書かない）。書かない設定の時は、前に書いた案内を消す。
//! 4. 古い世代ファイルは keep_versions 世代だけ残して削除する。

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use crate::error::{Error, Kind, OnPath, Result};
use crate::pyfmt::{dumps_indent, iso_now, stamp_now};
use crate::sys;

const LOG: &str = "app.store.publisher";
const DB: &str = ".sqlite3";

pub struct Options {
    pub retries: i64,
    pub wait_sec: f64,
    pub keep_versions: i64,
    pub pointer: bool,
}

fn files(dir: &Path) -> Vec<(String, PathBuf)> {
    std::fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).collect())
        .unwrap_or_default()
}

fn cleanup_tmp(dir: &Path, name: &str, ext: &str) {
    let head = format!("{name}{ext}.tmp-");
    for (n, p) in files(dir) {
        if n.starts_with(&head) {
            match std::fs::remove_file(&p) {
                Ok(()) => log::info!(target: LOG, "残っていた一時ファイルを削除: {}", p.display()),
                Err(e) => log::warn!(target: LOG, "一時ファイルを削除できません: {} ({e})", p.display()),
            }
        }
    }
}

/// `<name>.YYYYMMDDTHHMMSS<ext>` の形か
fn is_version(file: &str, name: &str, ext: &str) -> bool {
    file.strip_prefix(name).and_then(|r| r.strip_prefix('.')).and_then(|r| r.strip_suffix(ext)).is_some_and(|s| {
        s.len() == 15 && s.bytes().enumerate().all(|(i, b)| if i == 8 { b == b'T' } else { b.is_ascii_digit() })
    })
}

fn prune_versions(dir: &Path, name: &str, keep: i64, ext: &str) {
    let mut old: Vec<_> = files(dir).into_iter().filter(|(n, _)| is_version(n, name, ext)).collect();
    old.sort();
    old.truncate(old.len().saturating_sub(keep.max(0) as usize));
    for (_, p) in old {
        match std::fs::remove_file(&p) {
            Ok(()) => log::info!(target: LOG, "古い世代を削除: {}", p.display()),
            Err(e) => log::warn!(target: LOG, "古い世代を削除できません: {} ({e})", p.display()),
        }
    }
}

/// local を `dest/<name><ext>` として差し替え配布する
pub fn publish(local: &Path, dest: &Path, name: &str, ext: &str, o: &Options) -> Result<PathBuf> {
    if !dest.is_dir() {
        return Err(Error::new(Kind::Publish, format!("保存先フォルダに到達できません: {}", dest.display())));
    }
    cleanup_tmp(dest, name, ext);
    let tmp = dest.join(format!("{name}{ext}.tmp-{}", std::process::id()));
    let last = dest.join(format!("{name}{ext}"));
    std::fs::copy(local, &tmp).on(&tmp)?;
    if std::fs::metadata(&tmp).on(&tmp)?.len() != std::fs::metadata(local).on(local)?.len() {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::new(Kind::Publish, "コピー後のサイズが一致しません"));
    }
    let mut last_err = String::new();
    for attempt in 1..=o.retries {
        match std::fs::rename(&tmp, &last) {
            Ok(()) => {
                log::info!(target: LOG, "配布完了: {} (試行 {attempt})", last.display());
                if ext == DB {
                    if o.pointer {
                        write_pointer(dest, name, &format!("{name}{ext}"))?;
                    } else {
                        remove_pointer(dest, name);
                    }
                }
                prune_versions(dest, name, o.keep_versions, ext);
                return Ok(last);
            }
            Err(e) => {
                let e = Error::from(e);
                let what = if e.kind == Kind::Permission { "置き換えできません（誰かが開いている可能性）" } else { "置き換えに失敗" };
                log::warn!(target: LOG, "{what}: {} 試行 {attempt}/{}: {e}", last.display(), o.retries);
                last_err = e.message;
            }
        }
        std::thread::sleep(Duration::from_secs_f64((o.wait_sec * attempt.min(5) as f64).max(0.0)));
    }
    let versioned = dest.join(format!("{name}.{}{ext}", stamp_now()));
    std::fs::rename(&tmp, &versioned).on(&versioned)?;
    if ext == DB && o.pointer {
        write_pointer(dest, name, &versioned.file_name().unwrap().to_string_lossy())?;
    }
    prune_versions(dest, name, o.keep_versions, ext);
    log::error!(target: LOG, "差し替えできなかったため世代ファイルとして配布しました: {}（最後のエラー: {last_err}）", versioned.display());
    if ext == DB && !o.pointer {
        log::error!(target: LOG, "最新の案内（{name}.current.json）を書かない設定のため、読む側は古い {name}{ext} を見たままです");
    }
    Ok(versioned)
}

fn pointer_path(dest: &Path, name: &str) -> PathBuf {
    dest.join(format!("{name}.current.json"))
}

fn read_pointer(p: &Path) -> Option<String> {
    let v: Value = serde_json::from_slice(&std::fs::read(p).ok()?).ok()?;
    v.get("file").map(|f| f.as_str().unwrap_or_default().to_string())
}

fn write_pointer(dest: &Path, name: &str, file: &str) -> Result<()> {
    let p = pointer_path(dest, name);
    let tmp = dest.join(format!("{name}.current.json.tmp"));
    let data = json!({"file": file, "published_at": iso_now(), "host": sys::raw_host()});
    std::fs::write(&tmp, dumps_indent(&data, 2)).on(&tmp)?;
    std::fs::rename(&tmp, &p).on(&p)
}

fn remove_pointer(dest: &Path, name: &str) {
    let p = pointer_path(dest, name);
    if read_pointer(&p).is_none() {
        return; // このツールが書いたものだけ消す
    }
    match std::fs::remove_file(&p) {
        Ok(()) => log::info!(target: LOG, "最新の案内を書かない設定のため、前に書いた {name}.current.json を消しました"),
        Err(e) => log::warn!(target: LOG, "前に書いた {name}.current.json を消せません: {e}"),
    }
}

/// 読む側向け: 案内があればそれを、無ければ `<name>.sqlite3` を返す
pub fn resolve_current(dest: &Path, name: &str) -> PathBuf {
    read_pointer(&pointer_path(dest, name))
        .filter(|f| !f.is_empty())
        .map(|f| dest.join(f))
        .filter(|p| p.exists())
        .unwrap_or_else(|| dest.join(format!("{name}{DB}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);
    impl Dir {
        fn new(n: &str) -> Self {
            let d = std::env::temp_dir().join(format!("rne_pub_{n}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(d.join("share")).unwrap();
            std::fs::write(d.join("new"), "new").unwrap();
            Dir(d)
        }
        fn share(&self) -> PathBuf {
            self.0.join("share")
        }
        fn names(&self) -> Vec<String> {
            let mut v: Vec<_> = files(&self.share()).into_iter().map(|f| f.0).collect();
            v.sort();
            v
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn opt(pointer: bool) -> Options {
        Options { retries: 2, wait_sec: 0.0, keep_versions: 2, pointer }
    }

    #[test]
    fn 差し替えと案内() {
        let d = Dir::new("a");
        let s = d.share();
        std::fs::write(s.join("X.sqlite3"), "old").unwrap();
        std::fs::write(s.join("X.sqlite3.tmp-999"), "残り").unwrap();
        let p = publish(&d.0.join("new"), &s, "X", DB, &opt(true)).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
        assert_eq!(d.names(), ["X.current.json", "X.sqlite3"]);
        assert_eq!(resolve_current(&s, "X"), s.join("X.sqlite3"));
        publish(&d.0.join("new"), &s, "X", DB, &opt(false)).unwrap();
        assert_eq!(d.names(), ["X.sqlite3"], "書かない設定なら前の案内は消える");
        std::fs::write(s.join("X.current.json"), "{\"他のツール\": 1}").unwrap();
        publish(&d.0.join("new"), &s, "X", DB, &opt(false)).unwrap();
        assert!(s.join("X.current.json").exists(), "このツールが書いたもの以外は消さない");
    }

    #[test]
    fn 置き換えできなければ世代ファイル() {
        let d = Dir::new("b");
        let s = d.share();
        // 置き換え先がフォルダ（中身あり）なら、どの OS でも置き換えできない
        std::fs::create_dir_all(s.join("X.sqlite3").join("x")).unwrap();
        for v in ["20200101T000000", "20200102T000000", "20200103T000000"] {
            std::fs::write(s.join(format!("X.{v}.sqlite3")), v).unwrap();
        }
        let p = publish(&d.0.join("new"), &s, "X", DB, &opt(true)).unwrap();
        assert!(is_version(&p.file_name().unwrap().to_string_lossy(), "X", DB));
        assert_eq!(resolve_current(&s, "X"), p);
        assert_eq!(d.names().iter().filter(|n| is_version(n, "X", DB)).count(), 2, "残すのは 2 世代");
    }

    #[test]
    fn 届かない保存先() {
        let e = publish(Path::new("x"), Path::new("/無い/場所"), "X", DB, &opt(true)).unwrap_err();
        assert_eq!(e.kind, Kind::Publish);
        assert!(e.message.contains("到達"));
    }
}
