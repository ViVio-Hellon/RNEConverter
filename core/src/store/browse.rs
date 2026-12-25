//! 配布した sqlite3 の中身を見る（画面の「データ確認」タブ）。**読むだけ。**
//!
//! - 読み取り専用で開き、1 回読んだらすぐ閉じる（配布の差し替えを妨げない）。
//! - 絞り込みはどの列でも（部分一致）。
//! - 並び替えは見出しクリック。**数値は数値の大きさで、空欄は最後**（Excel と同じ）。
//!   文字で入った数値（"1100"）も数値として比べるので「200 が 1100 より後ろ」にならない。
//! - 列名・表名は実在するものだけを SQL に入れる（許可リスト）。

use std::path::Path;

use rusqlite::types::ValueRef;
use rusqlite::{params_from_iter, Connection};
use serde_json::{json, Map, Value};

use crate::error::Result;
use crate::pyfmt::strip;
use crate::store::reader::{connect_readonly, with_retry};
use crate::store::sqlite_writer::{qi, META_TABLE};

const PAGE_MAX: i64 = 500;

fn order_by(col: &str, desc: bool) -> String {
    if col.is_empty() {
        return "ORDER BY rowid ASC".into();
    }
    let d = if desc { "DESC" } else { "ASC" };
    let q = qi(col);
    let text = format!("COALESCE(TRIM(CAST({q} AS TEXT)), '')");
    let digits = format!("LTRIM({text}, '+-')");
    let numeric = format!(
        "(typeof({q}) IN ('integer', 'real') OR ({digits} <> '' AND {digits} NOT GLOB '*[^0-9.]*' AND {digits} GLOB '*[0-9]*' \
         AND {digits} NOT GLOB '*.*.*' AND LENGTH({text}) - LENGTH({digits}) <= 1))"
    );
    format!(
        "ORDER BY ({text} = '') ASC, (CASE WHEN {numeric} THEN 0 ELSE 1 END) {d}, \
         (CASE WHEN {numeric} THEN CAST({q} AS REAL) END) {d}, {text} {d}, rowid ASC"
    )
}

pub fn meta(db: &Path) -> Result<Map<String, Value>> {
    with_retry(|| {
        let conn = connect_readonly(db)?;
        let mut out = Map::new();
        let has: i64 = conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?", [META_TABLE], |r| r.get(0))?;
        if has > 0 {
            let mut st = conn.prepare(&format!("SELECT key, value FROM {}", qi(META_TABLE)))?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                out.insert(r.get(0)?, cell(r.get_ref(1)?));
            }
        }
        Ok(out)
    })
}

fn tables(conn: &Connection) -> Result<Vec<String>> {
    let mut st = conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name <> ? ORDER BY name")?;
    let v = st.query_map([META_TABLE], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(v)
}

fn cell(v: ValueRef) -> Value {
    match v {
        ValueRef::Null => json!(""),
        ValueRef::Integer(i) => json!(i),
        ValueRef::Real(f) => json!(f),
        ValueRef::Text(t) | ValueRef::Blob(t) => json!(String::from_utf8_lossy(t)),
    }
}

#[derive(Default, Clone)]
pub struct Query {
    pub table: String,
    pub query: String,
    pub sort: String,
    pub desc: bool,
    pub offset: i64,
    pub limit: i64,
}

pub fn page(db: &Path, q: &Query) -> Result<Value> {
    let (limit, offset) = (q.limit.clamp(1, PAGE_MAX), q.offset.max(0));
    with_retry(|| {
        let conn = connect_readonly(db)?;
        let names = tables(&conn)?;
        let Some(first) = names.first() else {
            return Ok(json!({"error": "表がありません", "columns": [], "rows": [], "total": 0}));
        };
        let t = names.iter().find(|n| **n == q.table).unwrap_or(first).clone();
        let cols: Vec<String> =
            conn.prepare(&format!("PRAGMA table_info({})", qi(&t)))?.query_map([], |r| r.get(1))?.collect::<rusqlite::Result<_>>()?;
        let sort = if cols.contains(&q.sort) { q.sort.as_str() } else { "" };
        let text = strip(&q.query);
        let (mut filter, mut params) = (String::new(), Vec::new());
        if !text.is_empty() {
            let each: Vec<String> = cols.iter().map(|c| format!("CAST({} AS TEXT) LIKE ?", qi(c))).collect();
            filter = format!(" WHERE ({})", each.join(" OR "));
            params = vec![rusqlite::types::Value::Text(format!("%{text}%")); cols.len()];
        }
        let total: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {}{filter}", qi(&t)), params_from_iter(&params), |r| r.get(0))?;
        params.extend([limit.into(), offset.into()]);
        let mut st = conn.prepare(&format!("SELECT * FROM {}{filter} {} LIMIT ? OFFSET ?", qi(&t), order_by(sort, q.desc)))?;
        let rows: Vec<Value> = st
            .query_map(params_from_iter(&params), |r| (0..cols.len()).map(|i| r.get_ref(i).map(cell)).collect::<rusqlite::Result<Vec<_>>>())?
            .map(|r| r.map(Value::from))
            .collect::<rusqlite::Result<_>>()?;
        Ok(json!({"table": t, "tables": names, "columns": cols, "rows": rows, "total": total, "offset": offset, "limit": limit,
                  "sort": sort, "direction": if q.desc { "desc" } else { "asc" }, "query": text}))
    })
}
