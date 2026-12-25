//! SQLite ファイルを「この PC の作業フォルダに」新規生成する。
//!
//! - 接続はこの関数の中で開いて閉じる。保持しない。
//! - 書込は BEGIN IMMEDIATE で先に書込ロックを取り、1 トランザクションで全行を入れる。
//! - journal_mode は既定 DELETE。WAL は共有フォルダで使えないので設定で拒否している。
//! - 共有フォルダには完成後に publisher が置く。生成中に他 PC が読むことはない。
//! - `_meta` テーブルに生成時刻・元 RNE・行数・推定型を入れ、読む側が鮮度と型を確認できるようにする。

use std::path::Path;
use std::time::Duration;

use rusqlite::types::{ToSql, ToSqlOutput, Value as Sql, ValueRef};
use rusqlite::{params_from_iter, Connection, OpenFlags};
use serde_json::{json, Value};

use crate::error::{Error, Kind, OnPath, Result};
use crate::pyfmt::{commau, dumps, iso_now};
use crate::transform::typing_rules::{Cell, ColType};

const LOG: &str = "app.store.sqlite_writer";
pub const META_TABLE: &str = "_meta";
const CHUNK: usize = 500;

/// 識別子を二重引用符で囲む（日本語・半角ｶﾅ・記号を含む列名に対応）
pub fn qi(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

impl ToSql for Cell {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(match self {
            Cell::Null => ToSqlOutput::Owned(Sql::Null),
            Cell::Int(i) => ToSqlOutput::Owned(Sql::Integer(*i)),
            Cell::Real(f) => ToSqlOutput::Owned(Sql::Real(*f)),
            Cell::Text(s) => ToSqlOutput::Borrowed(ValueRef::Text(s.as_bytes())),
        })
    }
}

pub struct Spec<'a> {
    pub table: &'a str,
    pub columns: &'a [String],
    pub types: &'a [ColType],
    pub meta: &'a [(String, String)],
    pub key_columns: &'a [String],
    pub journal_mode: &'a str,
}

/// 新規 DB を作り、行を入れ、行数を返す。既存ファイルがあれば先に削除する
pub fn build_database(db_path: &Path, spec: &Spec, rows: &[Vec<Cell>], progress: &mut dyn FnMut(f64, String)) -> Result<usize> {
    if db_path.exists() {
        std::fs::remove_file(db_path).on(db_path)?;
    }
    // RNE の列が変わって鍵の列が無くなっても、出力そのものは止めない（索引だけ付けない）
    let (keys, missing): (Vec<&String>, Vec<&String>) = spec.key_columns.iter().partition(|c| spec.columns.contains(c));
    if !missing.is_empty() {
        log::warn!(target: LOG, "key_columns の列が無いため索引を作りません: {}", crate::pyfmt::py_repr(&json!(missing)));
    }
    let mut conn = Connection::open(db_path)?;
    conn.busy_timeout(Duration::from_secs(30))?;
    // エラーの時は ? で抜け、tx が落ちる時に ROLLBACK される
    conn.query_row(&format!("PRAGMA journal_mode={}", spec.journal_mode), [], |_| Ok(()))?;
    conn.execute_batch("PRAGMA synchronous=FULL")?;
    {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let cols: Vec<String> = spec.columns.iter().zip(spec.types).map(|(c, t)| format!("{} {}", qi(c), t.name())).collect();
        tx.execute_batch(&format!("CREATE TABLE {} ({})", qi(spec.table), cols.join(", "))).map_err(|e| {
            let names: String = spec.columns.join(", ").chars().take(500).collect();
            Error::new(Kind::Runtime, format!("表を作れません（{e}）。列 {} 個: {names}", spec.columns.len())).caused_by(e)
        })?;
        let total = rows.len();
        {
            let marks = vec!["?"; spec.columns.len()].join(", ");
            let mut ins = tx.prepare(&format!("INSERT INTO {} VALUES ({marks})", qi(spec.table)))?;
            for (n, row) in rows.iter().enumerate() {
                ins.execute(params_from_iter(row)).map_err(|e| {
                    Error::new(Kind::Runtime, format!("{} 行目を書けません（{e}）。値 {} 個 / 列 {} 個", n + 1, row.len(), spec.columns.len())).caused_by(e)
                })?;
                let done = n + 1;
                if done % CHUNK == 0 || done == total {
                    progress(done as f64 / total as f64, format!("{} / {} 行", commau(done), commau(total)));
                }
            }
        }
        if total == 0 {
            progress(1.0, "0 行".into());
        }
        if !keys.is_empty() {
            let list = |sep: &str, f: &dyn Fn(&String) -> String| keys.iter().map(|c| f(c)).collect::<Vec<_>>().join(sep);
            let idx = format!("ix_{}_{}", spec.table, list("_", &|c| c.clone()));
            tx.execute_batch(&format!("CREATE INDEX {} ON {} ({})", qi(&idx), qi(spec.table), list(", ", &|c| qi(c))))?;
        }
        tx.execute_batch(&format!("CREATE TABLE IF NOT EXISTS {} (key TEXT PRIMARY KEY, value TEXT)", qi(META_TABLE)))?;
        let types: Value = Value::Object(spec.columns.iter().zip(spec.types).map(|(c, t)| (c.clone(), json!(t.name()))).collect());
        let mut m: Vec<(String, String)> = vec![
            ("generated_at".into(), iso_now()),
            ("table".into(), spec.table.into()),
            ("row_count".into(), total.to_string()),
            ("columns".into(), dumps(&json!(spec.columns))),
            ("column_types".into(), dumps(&types)),
            ("key_columns".into(), dumps(&json!(keys))),
        ];
        m.extend(spec.meta.iter().cloned());
        let mut ins = tx.prepare(&format!("INSERT OR REPLACE INTO {} (key, value) VALUES (?, ?)", qi(META_TABLE)))?;
        for (k, v) in &m {
            ins.execute([k, v])?;
        }
        drop(ins);
        tx.commit()?;
    }
    conn.close().map_err(|(_, e)| Error::from(e))?;

    let count = verify_database(db_path, spec.table)?;
    if count != rows.len() {
        return Err(Error::new(Kind::Runtime, format!("書込後の行数が一致しません: {count} != {}", rows.len())));
    }
    log::info!(target: LOG, "sqlite 生成: {} table={} rows={count} cols={}", db_path.display(), spec.table, spec.columns.len());
    Ok(count)
}

pub fn open_ro(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(Duration::from_secs(10))?;
    Ok(conn)
}

pub fn verify_database(db_path: &Path, table: &str) -> Result<usize> {
    let conn = open_ro(db_path)?;
    let ok: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if ok != "ok" {
        return Err(Error::new(Kind::Runtime, format!("integrity_check 失敗: {ok}")));
    }
    Ok(conn.query_row(&format!("SELECT COUNT(*) FROM {}", qi(table)), [], |r| r.get::<_, i64>(0))? as usize)
}
