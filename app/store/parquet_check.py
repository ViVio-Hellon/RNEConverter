"""作った Parquet を読み戻し、SQLite（出さない設定の時は元の値）と全行・全列が同じかを確かめる。

書いた側の都合に引きずられないよう、Parquet はファイルのバイト列から読み直す（標準ライブラリだけ）。
読めるのは parquet_writer が書く形（1 列 1 ページ・PLAIN・GZIP）だけ。

違いとして数えないもの（Parquet の決まりによる表し方の差）:
- 数値の列の空文字と NULL
- 数値でない値が混じって文字列にした列の、数値と「その数値の文字」
"""
from __future__ import annotations

import gzip
import sqlite3
import struct
from contextlib import closing
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple

from .parquet_writer import BYTE_ARRAY, INT64, MAGIC
from .sqlite_writer import qi
from .uri import to_uri


class ParquetMismatch(Exception):
    pass


class _Thrift:
    """Thrift compact protocol のうち、Parquet の見出しに出てくる型だけの読み手。"""

    def __init__(self, data: bytes, pos: int = 0) -> None:
        self.d, self.p = data, pos

    def byte(self) -> int:
        self.p += 1
        return self.d[self.p - 1]

    def varint(self) -> int:
        n = shift = 0
        while True:
            b = self.byte()
            n |= (b & 0x7F) << shift
            shift += 7
            if b < 0x80:
                return n

    def value(self, kind: int):
        if kind in (5, 6):                    # 整数
            n = self.varint()
            return (n >> 1) ^ -(n & 1)
        if kind == 8:                         # 文字列
            n = self.varint()
            self.p += n
            return self.d[self.p - n:self.p]
        if kind == 9:                         # 並び
            head = self.byte()
            n = self.varint() if head >> 4 == 15 else head >> 4
            return [self.value(head & 15) for _ in range(n)]
        if kind != 12:
            raise ParquetMismatch(f"Parquet の見出しを読めません（型 {kind}）")
        out, number = {}, 0                   # 構造体: {番号: 値}
        while True:
            head = self.byte()
            if head == 0:
                return out
            number += head >> 4
            out[number] = self.value(head & 15)


def _read_page(raw: bytes, ptype: int, n: int) -> List[object]:
    end = 4 + struct.unpack_from("<I", raw)[0]
    levels = _Thrift(raw, 4)
    runs: List[Tuple[int, int]] = []
    while levels.p < end:
        count = levels.varint() >> 1
        runs.append((count, levels.byte()))
    present = sum(c for c, flag in runs if flag)
    pos = end
    if ptype == BYTE_ARRAY:
        vals: List[object] = []
        for _ in range(present):
            size = struct.unpack_from("<I", raw, pos)[0]
            pos += 4 + size
            vals.append(raw[pos - size:pos].decode("utf-8"))
    else:
        vals = list(struct.unpack_from(f"<{present}{'q' if ptype == INT64 else 'd'}", raw, pos))
        pos += 8 * present
    if pos != len(raw) or sum(c for c, _ in runs) != n:
        raise ParquetMismatch("Parquet のページの長さが合いません")
    out: List[object] = []
    i = 0
    for count, flag in runs:
        out += vals[i:i + count] if flag else [None] * count
        i += count if flag else 0
    return out


def read_parquet(path: Path) -> Tuple[Dict[str, int], Dict[str, List[object]], int, Dict[str, str]]:
    """({列名: 物理型}, {列名: 値}, 行数, 付加情報)"""
    d = Path(path).read_bytes()
    if len(d) < 12 or d[:4] != MAGIC or d[-4:] != MAGIC:
        raise ParquetMismatch("Parquet のファイルではないか、途中で切れています")
    foot = _Thrift(d, len(d) - 8 - struct.unpack("<I", d[-8:-4])[0]).value(12)
    schema = [(c[4].decode("utf-8"), c[1]) for c in foot[2][1:]]
    cols: Dict[str, List[object]] = {name: [] for name, _ in schema}
    for group in foot[4]:
        for (name, ptype), chunk in zip(schema, group[1]):
            t = _Thrift(d, chunk[3][9])
            page = t.value(12)
            raw = gzip.decompress(d[t.p:t.p + page[3]])
            cols[name] += _read_page(raw, ptype, page[5][1])
    meta = {k[1].decode("utf-8"): k[2].decode("utf-8") for k in foot.get(5, [])}
    return dict(schema), cols, foot[3], meta


def _same(pq: object, sq: object, numeric: bool) -> bool:
    if pq != pq:                              # NaN は SQLite では NULL
        pq = None
    if sq != sq:
        sq = None
    if pq is None or sq is None:
        return pq is sq or (numeric and pq in (None, "") and sq in (None, ""))
    if isinstance(pq, str) == isinstance(sq, str):
        return pq == sq
    if not numeric or not isinstance(pq, str):
        return False
    try:                                      # 文字列にした列: 文字が表す数値で比べる
        return int(pq) == sq
    except ValueError:
        try:
            return float(pq) == sq
        except ValueError:
            return False


def check_parquet(path: Path, columns: Sequence[str], types: Dict[str, str], rows: Sequence[tuple],
                  sqlite_db: Optional[Path] = None, table: str = "") -> int:
    """違いがあれば ParquetMismatch。同じなら行数を返す。sqlite_db が無い時は rows と比べる。"""
    try:
        schema, cols, n, _ = read_parquet(path)
    except ParquetMismatch:
        raise
    except Exception as e:  # noqa: BLE001  壊れたファイルはどこで読めなくなるか決まらない
        raise ParquetMismatch(f"作った Parquet を読み戻せません（{type(e).__name__}: {e}）") from e
    base = "SQLite" if sqlite_db is not None else "元の値"
    names: Sequence[str] = columns
    if sqlite_db is not None:
        with closing(sqlite3.connect(to_uri(Path(sqlite_db), "mode=ro"), uri=True, timeout=10)) as conn:
            cur = conn.execute(f"SELECT * FROM {qi(table)} ORDER BY rowid")
            names = [c[0] for c in cur.description]
            rows = cur.fetchall()
    if list(schema) != list(names):
        raise ParquetMismatch(f"Parquet の列が {base} と違います: {list(schema)} / {list(names)}")
    if n != len(rows) or any(len(v) != n for v in cols.values()):
        raise ParquetMismatch(f"Parquet の行数が {base} と違います: {n} / {len(rows)}")
    for i, name in enumerate(names):
        numeric = types[name] != "TEXT"
        for r, (p, row) in enumerate(zip(cols[name], rows), 1):
            q = row[i]
            if (p != q or type(p) is not type(q)) and not _same(p, q, numeric):
                raise ParquetMismatch(f"Parquet の値が {base} と違います: {r} 行目「{name}」 Parquet={p!r} / {base}={q!r}")
    return n
