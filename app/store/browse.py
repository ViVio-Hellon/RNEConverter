"""配布した sqlite3 の中身を見る（画面の「データ確認」タブ）。**読むだけ。**

- 読み取り専用で開き、1 回読んだらすぐ閉じる（配布の差し替えを妨げない）。
- 絞り込みはどの列でも（部分一致）。
- 並び替えは見出しクリック。**数値は数値の大きさで、空欄は最後**（Excel と同じ）。
  文字で入った数値（"1100"）も数値として比べるので「200 が 1100 より後ろ」にならない。
- 列名・表名は実在するものだけを SQL に入れる（許可リスト）。
"""
from __future__ import annotations

import sqlite3
from pathlib import Path
from typing import Any, Dict, List, Optional

from .reader import connect_readonly, with_retry
from .sqlite_writer import META_TABLE, qi

PAGE_MAX = 500


def _sort_parts(col: str) -> tuple:
    """並び替えの式（空欄か / 数値か / 比べる文字）。"""
    q = qi(col)
    text = f"COALESCE(TRIM(CAST({q} AS TEXT)), '')"
    digits = f"LTRIM({text}, '+-')"
    blank = f"({text} = '')"
    numeric = (f"(typeof({q}) IN ('integer', 'real')"
               f" OR ({digits} <> '' AND {digits} NOT GLOB '*[^0-9.]*' AND {digits} GLOB '*[0-9]*'"
               f" AND {digits} NOT GLOB '*.*.*' AND LENGTH({text}) - LENGTH({digits}) <= 1))")
    return blank, numeric, text


def order_by(col: Optional[str], direction: str) -> str:
    if not col:
        return "ORDER BY rowid ASC"
    d = "DESC" if direction == "desc" else "ASC"
    blank, numeric, text = _sort_parts(col)
    return (f"ORDER BY {blank} ASC, (CASE WHEN {numeric} THEN 0 ELSE 1 END) {d},"
            f" (CASE WHEN {numeric} THEN CAST({qi(col)} AS REAL) END) {d}, {text} {d}, rowid ASC")


def meta(db_path: Path) -> Dict[str, str]:
    def _run():
        conn = connect_readonly(db_path)
        try:
            try:
                return {k: v for k, v in conn.execute(f"SELECT key, value FROM {qi(META_TABLE)}")}
            except sqlite3.OperationalError:
                return {}
        finally:
            conn.close()
    return with_retry(_run)


def tables(conn: sqlite3.Connection) -> List[str]:
    return [r[0] for r in conn.execute(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name <> ? ORDER BY name",
        (META_TABLE,))]


def page(db_path: Path, table: str = "", query: str = "", sort: str = "", direction: str = "asc",
         offset: int = 0, limit: int = 200) -> Dict[str, Any]:
    limit = max(1, min(PAGE_MAX, int(limit)))
    offset = max(0, int(offset))

    def _run():
        conn = connect_readonly(db_path)
        try:
            names = tables(conn)
            if not names:
                return {"error": "表がありません", "columns": [], "rows": [], "total": 0}
            t = table if table in names else names[0]
            cols = [r[1] for r in conn.execute(f"PRAGMA table_info({qi(t)})")]
            s = sort if sort in cols else ""
            where, params = "", []
            text = (query or "").strip()
            if text:
                where = " WHERE (" + " OR ".join(f"CAST({qi(c)} AS TEXT) LIKE ?" for c in cols) + ")"
                params = [f"%{text}%"] * len(cols)
            total = conn.execute(f"SELECT COUNT(*) FROM {qi(t)}{where}", params).fetchone()[0]
            cur = conn.execute(f"SELECT * FROM {qi(t)}{where} {order_by(s, direction)} LIMIT ? OFFSET ?",
                               [*params, limit, offset])
            rows = [["" if v is None else v for v in r] for r in cur.fetchall()]
            return {"table": t, "tables": names, "columns": cols, "rows": rows, "total": total,
                    "offset": offset, "limit": limit, "sort": s,
                    "direction": "desc" if direction == "desc" else "asc", "query": text}
        finally:
            conn.close()

    return with_retry(_run)
