"""読む側（ラインPC・他ツール）向けのヘルパー。

共有フォルダ上の SQLite を安全に読むための約束事:
- 読み取り専用で開く（mode=ro）。
- 開いたらすぐ読んで閉じる。開きっぱなしにすると配布側の差し替えが失敗する。
- immutable=1 を付けるとロックを取らずに読める（ネットワーク共有でのロック不確実性を避ける）。
  ただし読んでいる最中に差し替えられると壊れた結果を読む可能性があるので、短時間で読み切ること。
- "database is locked" が出たら待って再試行する。

使い方:
    from app.store.reader import read_all, connect_readonly
    rows = read_all(r"\\\\srv\\share\\SIKAHIKINOW.sqlite3", "仕掛", where="出荷日 >= ?", params=("2026-09-01",))
"""
from __future__ import annotations

import logging
import sqlite3
import time
from pathlib import Path
from typing import Any, Iterable, List, Optional, Sequence, Tuple

from .uri import to_uri

log = logging.getLogger(__name__)


def connect_readonly(db_path, immutable: bool = True, timeout_sec: float = 30.0) -> sqlite3.Connection:
    p = Path(db_path)
    if not p.exists():
        raise FileNotFoundError(str(p))
    uri = to_uri(p, "mode=ro" + ("&immutable=1" if immutable else ""))
    conn = sqlite3.connect(uri, uri=True, timeout=timeout_sec)
    conn.row_factory = sqlite3.Row
    return conn


def with_retry(fn, retries: int = 5, base_wait: float = 0.5):
    """database is locked / disk I/O error のときに指数バックオフで再試行する。"""
    last: Optional[Exception] = None
    for i in range(retries):
        try:
            return fn()
        except sqlite3.OperationalError as e:
            msg = str(e).lower()
            if "locked" in msg or "busy" in msg or "i/o" in msg:
                last = e
                wait = base_wait * (2 ** i)
                log.warning("SQLite が使用中のため %.1f 秒待って再試行 (%d/%d): %s", wait, i + 1, retries, e)
                time.sleep(wait)
                continue
            raise
    raise last  # type: ignore[misc]


def read_all(db_path, table: str, where: str = "", params: Sequence[Any] = (), columns: Optional[Iterable[str]] = None) -> List[sqlite3.Row]:
    cols = ", ".join('"' + c.replace('"', '""') + '"' for c in columns) if columns else "*"
    sql = f'SELECT {cols} FROM "{table}"' + (f" WHERE {where}" if where else "")

    def _run():
        conn = connect_readonly(db_path)
        try:
            return conn.execute(sql, tuple(params)).fetchall()
        finally:
            conn.close()

    return with_retry(_run)


def read_meta(db_path) -> dict:
    def _run():
        conn = connect_readonly(db_path)
        try:
            return {k: v for k, v in conn.execute('SELECT key, value FROM "_meta"')}
        finally:
            conn.close()

    return with_retry(_run)
