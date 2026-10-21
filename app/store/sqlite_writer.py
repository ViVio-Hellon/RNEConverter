"""SQLite ファイルを「ローカルの作業フォルダに」新規生成する。

設計上の要点（確認事項への対応）:
- 接続はこの関数の中で開いて閉じる。保持しない。
- 書込は BEGIN IMMEDIATE で先に書込ロックを取り、1 トランザクションで全行を入れる（executemany）。
- journal_mode は既定 DELETE。WAL は共有フォルダで使えないので設定で拒否している。
- 生成先はローカル（%LOCALAPPDATA%\\work）。共有フォルダには完成後に publisher が置く。
  したがって生成中に他 PC が読むことはなく、"database is locked" もここでは起きない。
- _meta テーブルに生成時刻・元 RNE・行数・推定型を入れ、読む側が鮮度と型を確認できるようにする。
"""
from __future__ import annotations

import json
import logging
import sqlite3
from datetime import datetime
from pathlib import Path
from typing import Callable, Dict, Optional, Sequence

from .uri import to_uri

log = logging.getLogger(__name__)

META_TABLE = "_meta"


def qi(name: str) -> str:
    """識別子を二重引用符で囲む（日本語・半角ｶﾅ・記号を含む列名に対応）。"""
    return '"' + name.replace('"', '""') + '"'


def create_table_sql(table: str, columns: Sequence[str], types: Dict[str, str]) -> str:
    cols = ", ".join(f"{qi(c)} {types[c]}" for c in columns)
    return f"CREATE TABLE {qi(table)} ({cols})"


def build_database(db_path: Path, table: str, columns: Sequence[str], types: Dict[str, str],
                   rows: Sequence[tuple], meta: Optional[Dict[str, str]] = None,
                   key_columns: Sequence[str] = (), journal_mode: str = "DELETE",
                   busy_timeout_sec: float = 30.0,
                   progress: Optional[Callable[[float, str], None]] = None,
                   chunk: int = 500) -> int:
    """新規 DB を作り、行を入れ、行数を返す。既存ファイルがあれば先に削除する。"""
    db_path = Path(db_path)
    if db_path.exists():
        db_path.unlink()
    # RNE の列が変わって鍵の列が無くなっても、出力そのものは止めない（索引だけ付けない）
    missing = [c for c in key_columns if c not in columns]
    if missing:
        log.warning("key_columns の列が無いため索引を作りません: %s", missing)
        key_columns = [c for c in key_columns if c in columns]

    conn = sqlite3.connect(str(db_path), timeout=busy_timeout_sec, isolation_level=None)
    try:
        conn.execute(f"PRAGMA journal_mode={journal_mode}")
        conn.execute("PRAGMA synchronous=FULL")
        conn.execute("BEGIN IMMEDIATE")
        try:
            conn.execute(create_table_sql(table, columns, types))
        except sqlite3.Error as e:
            raise RuntimeError(f"表を作れません（{e}）。列 {len(columns)} 個: {', '.join(columns)[:500]}") from e
        placeholders = ", ".join("?" for _ in columns)
        sql = f"INSERT INTO {qi(table)} VALUES ({placeholders})"
        total = len(rows)
        for start in range(0, total, chunk):
            part = rows[start:start + chunk]
            try:
                conn.executemany(sql, part)
            except (sqlite3.Error, OverflowError, ValueError) as e:
                raise RuntimeError(f"{start + 1}〜{start + len(part)} 行目を書けません（{type(e).__name__}: {e}）。"
                                   f"{_find_bad_value(columns, types, part)}") from e
            if progress:
                done_n = min(start + chunk, total)
                progress(done_n / total if total else 1.0, f"{done_n:,} / {total:,} 行")
        if progress and total == 0:
            progress(1.0, "0 行")
        if key_columns:
            idx = f"ix_{table}_" + "_".join(key_columns)
            conn.execute(f"CREATE INDEX {qi(idx)} ON {qi(table)} ({', '.join(qi(c) for c in key_columns)})")
        conn.execute(f"CREATE TABLE IF NOT EXISTS {qi(META_TABLE)} (key TEXT PRIMARY KEY, value TEXT)")
        m = {
            "generated_at": datetime.now().isoformat(timespec="seconds"),
            "table": table,
            "row_count": str(len(rows)),
            "columns": json.dumps(list(columns), ensure_ascii=False),
            "column_types": json.dumps(types, ensure_ascii=False),
            "key_columns": json.dumps(list(key_columns), ensure_ascii=False),
        }
        m.update(meta or {})
        conn.executemany(f"INSERT OR REPLACE INTO {qi(META_TABLE)} (key, value) VALUES (?, ?)", list(m.items()))
        conn.execute("COMMIT")
    except Exception:
        try:
            conn.execute("ROLLBACK")
        except sqlite3.Error:
            pass
        raise
    finally:
        conn.close()

    count = verify_database(db_path, table)
    if count != len(rows):
        raise RuntimeError(f"書込後の行数が一致しません: {count} != {len(rows)}")
    log.info("sqlite 生成: %s table=%s rows=%d cols=%d", db_path, table, count, len(columns))
    return count


def _find_bad_value(columns: Sequence[str], types: Dict[str, str], rows: Sequence[tuple]) -> str:
    """書けなかった時に、原因になった列と値を探す（なぜなぜの材料）。"""
    for r_i, row in enumerate(rows):
        if len(row) != len(columns):
            return f"{r_i + 1} 件目の値の数が {len(row)}（列は {len(columns)}）"
        for c, v in zip(columns, row):
            if isinstance(v, int) and not -2 ** 63 <= v < 2 ** 63:
                return f"列「{c}」（{types.get(c)}）の値 {v} が大きすぎます"
    return ""


def verify_database(db_path: Path, table: str) -> int:
    conn = sqlite3.connect(to_uri(Path(db_path), "mode=ro"), uri=True, timeout=10)
    try:
        ok = conn.execute("PRAGMA integrity_check").fetchone()[0]
        if ok != "ok":
            raise RuntimeError(f"integrity_check 失敗: {ok}")
        return conn.execute(f"SELECT COUNT(*) FROM {qi(table)}").fetchone()[0]
    finally:
        conn.close()
