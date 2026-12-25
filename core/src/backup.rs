//! 旧 Ms1 シート相当のバックアップ処理（BuckUpFile の置き換え）。
//!
//! 旧 VBA と同じ規則: 元フォルダが存在し、ファイルが min_size_bytes 以上のときだけ上書きコピー。
//! 違い: 元ファイルが無くても全体を止めず、結果を返してログに残す。

use std::path::Path;

use crate::config::BackupEntry;
use crate::sys;

const LOG: &str = "app.backup";

pub struct BackupResult {
    pub file: String,
    /// copied / skipped_small / missing / error
    pub status: &'static str,
    pub detail: String,
}

pub fn run_backups(entries: &[BackupEntry], min_size: i64) -> Vec<BackupResult> {
    entries
        .iter()
        .filter(|e| e.enabled)
        .map(|e| {
            let (src, dst) = (Path::new(&e.source_dir).join(&e.file_name), Path::new(&e.target_dir).join(&e.file_name));
            let (status, detail) = one(&src, &dst, min_size).unwrap_or_else(|ex| {
                log::error!(target: LOG, "バックアップ失敗: {} ({ex})", src.display());
                ("error", ex.to_string())
            });
            BackupResult { file: e.file_name.clone(), status, detail }
        })
        .collect()
}

fn one(src: &Path, dst: &Path, min_size: i64) -> std::io::Result<(&'static str, String)> {
    if !src.exists() {
        log::warn!(target: LOG, "バックアップ元がありません: {}", src.display());
        return Ok(("missing", src.display().to_string()));
    }
    let size = std::fs::metadata(src)?.len();
    if (size as i64) < min_size {
        log::info!(target: LOG, "サイズが小さいためスキップ: {} ({size} bytes)", src.display());
        return Ok(("skipped_small", format!("{size} bytes")));
    }
    if let Some(d) = dst.parent() {
        std::fs::create_dir_all(d)?;
    }
    sys::copy_with_time(src, dst)?;
    log::info!(target: LOG, "バックアップ: {} -> {}", src.display(), dst.display());
    Ok(("copied", dst.display().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 旧vbaと同じ規則() {
        let d = std::env::temp_dir().join(format!("rne_bk_{}", std::process::id()));
        std::fs::create_dir_all(d.join("a")).unwrap();
        std::fs::write(d.join("a/big"), vec![0; 100]).unwrap();
        std::fs::write(d.join("a/small"), vec![0; 10]).unwrap();
        let e = |f: &str, enabled| BackupEntry {
            source_dir: d.join("a").to_string_lossy().into(),
            file_name: f.into(),
            target_dir: d.join("b").to_string_lossy().into(),
            enabled,
        };
        let r = run_backups(&[e("big", true), e("small", true), e("none", true), e("big", false)], 50);
        assert_eq!(r.iter().map(|x| x.status).collect::<Vec<_>>(), ["copied", "skipped_small", "missing"]);
        assert!(d.join("b/big").exists() && !d.join("b/small").exists());
        std::fs::remove_dir_all(d).unwrap();
    }
}
