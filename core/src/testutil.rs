//! 試験の小道具
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

/// 空の一時フォルダ
pub fn tmp(name: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("rne_t_{name}_{}_{}", std::process::id(), N.fetch_add(1, SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

/// 何も書かれていない設定（すべて既定値）
pub fn settings() -> crate::config::Settings {
    let p = crate::paths::AppPaths::new("/", "RNEConverterTest", Some(std::env::temp_dir()));
    crate::config::from_raw(&Default::default(), &p).unwrap()
}
