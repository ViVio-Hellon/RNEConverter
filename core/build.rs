//! 版の指紋（buildinfo::current）を、ソース・画面・スクリプトの中身から作る。
use sha1::{Digest, Sha1};
use std::path::{Path, PathBuf};

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() { walk(&p, out) } else { out.push(p) }
    }
}

fn main() {
    let mut files = Vec::new();
    for d in ["src", "assets", "../src-tauri/src"] {
        println!("cargo:rerun-if-changed={d}");
        walk(Path::new(d), &mut files);
    }
    files.sort();
    let mut h = Sha1::new();
    for p in files {
        h.update(p.to_string_lossy().replace('\\', "/").as_bytes());
        h.update([0]);
        // 取り出し方（改行の変換）で変わらないように、CR は数えない
        h.update(std::fs::read(&p).unwrap_or_default().into_iter().filter(|b| *b != b'\r').collect::<Vec<_>>());
        h.update([0]);
    }
    let hex: String = h.finalize().iter().take(4).map(|b| format!("{b:02x}")).collect();
    println!("cargo:rustc-env=RNE_BUILD={hex}");
}
