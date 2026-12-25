//! SymNavi からの取り出し
pub mod clipboard;
pub mod dde;
pub mod naviapi;
pub mod procs;
pub mod symnavi;
pub mod winwatch;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::error::{Error, Result};

const LOG: &str = "app.extract.symnavi";

/// 進み具合。割合が None の時は文言だけ変える
pub type Progress = Arc<dyn Fn(Option<f64>, &str) + Send + Sync>;

pub trait Extractor {
    /// 1 本取り出して TSV の場所を返す
    fn extract(&mut self, rne: &Path, tag: &str, work: &Path, progress: Progress) -> Result<PathBuf>;
    /// 続けて使っている相手（SymNavi）があれば閉じる。実行の最後に必ず呼ぶ
    fn close_session(&mut self) {}
    /// 実行の最初に 1 回（取り出しの前）。items = (出力名, RNE のパス)
    fn before_run(&mut self, _items: &[(String, PathBuf)], _work: &Path) {}
    /// 受け取り方（画面の文言用）
    fn receive(&self) -> &str {
        ""
    }
    /// 取り出した TSV は使い終わったら消してよいか
    fn owns_tsv(&self) -> bool {
        false
    }
}

/// 検証用: 既に TSV があるものとして読む（Windows 以外や、SymNavi なしでの動作確認）
pub struct TsvDirExtractor(pub PathBuf);

impl Extractor for TsvDirExtractor {
    fn extract(&mut self, rne: &Path, tag: &str, _work: &Path, progress: Progress) -> Result<PathBuf> {
        let stem = rne.file_stem().unwrap_or_default().to_string_lossy();
        let cand = [self.0.join(format!("{tag}.tsv")), self.0.join(format!("{stem}.tsv"))];
        match cand.iter().find(|p| p.exists()) {
            Some(p) => {
                log::info!(target: LOG, "TSV を使用: {}", p.display());
                progress(Some(1.0), &format!("TSV を使用: {}", p.file_name().unwrap_or_default().to_string_lossy()));
                Ok(p.clone())
            }
            None => Err(Error::extract(format!("TSV が見つかりません: {} / {}", cand[0].display(), cand[1].display()), "TSV-002")),
        }
    }
}
