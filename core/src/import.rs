//! 既存の 仕掛.accdb（または TSV）を SQLite に変換する移行・検証用（`RNEConverter.exe --to-sqlite`）。
//! 本番の変換と同じ transform / store を使う。

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::config::Cscript;
use crate::error::Result;
use crate::extract::symnavi::{Vbs, VbsRunner};
use crate::pyfmt::dumps_indent;
use crate::store::sqlite_writer::{build_database, Spec};
use crate::transform::tsv_reader::read_tsv;
use crate::transform::typing_rules::{convert_rows, infer_types};

pub struct Import {
    /// Access ファイル（Windows のみ）。無ければ tsv を読む
    pub accdb: Option<PathBuf>,
    pub tsv: Option<PathBuf>,
    pub table: String,
    pub out: PathBuf,
    pub keys: Vec<String>,
    pub empty_as_null: bool,
    pub overrides: Vec<(String, String)>,
    pub cscript: String,
}

/// 結果の説明（行数・列数・推定型）を返す
pub fn run(a: &Import, scripts: &Path) -> Result<String> {
    let (src, tsv) = match (&a.accdb, &a.tsv) {
        (Some(db), _) => {
            let tsv = a.out.with_extension("tsv");
            let runner = VbsRunner { cfg: Cscript { path: a.cscript.clone(), timeout_sec: 900 }, scripts: scripts.into() };
            runner.run("accdb_to_tsv.vbs", &[db.display().to_string(), a.table.clone(), tsv.display().to_string()], &mut |_| Ok(()))?;
            (db, tsv)
        }
        (None, Some(t)) => (t, t.clone()),
        (None, None) => unreachable!("入力は引数の確認で必須にしている"),
    };
    let (columns, raw) = read_tsv(&tsv)?;
    let types = infer_types(&columns, &raw, &a.overrides)?;
    let rows = convert_rows(&raw, &types, a.empty_as_null);
    let meta = [("source_file".to_string(), src.display().to_string())];
    let spec = Spec { table: &a.table, columns: &columns, types: &types, meta: &meta, key_columns: &a.keys, journal_mode: "DELETE" };
    let n = build_database(&a.out, &spec, &rows, &mut |_, _| {})?;
    let shown: Map<String, Value> = columns.iter().zip(&types).map(|(c, t)| (c.clone(), t.name().into())).collect();
    Ok(format!("rows={n} cols={} -> {}\n{}", columns.len(), a.out.display(), dumps_indent(&Value::Object(shown), 1)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{fixture, tmp};

    #[test]
    fn tsv_から作れる() {
        let out = tmp("import").join("X.sqlite3");
        let a = Import {
            accdb: None, tsv: Some(fixture("SAMPLE.tsv")), table: "仕掛".into(), out: out.clone(), keys: vec!["引当番号".into()],
            empty_as_null: false, overrides: vec![("引当番号".into(), "TEXT".into())], cscript: String::new(),
        };
        let text = run(&a, Path::new("")).unwrap();
        assert!(text.starts_with("rows=4 cols="), "{text}");
        assert!(text.contains("\"引当番号\": \"TEXT\""));
        assert_eq!(crate::store::browse::meta(&out).unwrap()["row_count"], "4");
    }
}
