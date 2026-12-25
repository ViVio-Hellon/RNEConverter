"""Parquet 出力（任意）。Python 標準ライブラリだけで書く（ライン PC に pyarrow を入れられないため）。

- 列型は SQLite と同じ推定結果を使う: INTEGER → INT64、REAL → DOUBLE、TEXT → 文字列（UTF-8）。
  日時は SQLite と同じく "YYYY-MM-DD HH:MM:SS" の文字列のまま。
- Parquet の数値列には空文字を入れられないので、数値列の空欄は NULL にする。文字列の列の空文字はそのまま。
- 型を手で指定した列に数値でない値が混じる時は、値を落とさないよう、その列だけ文字列にする。
- 形式: 1 列 1 ページ、PLAIN、GZIP 圧縮（標準ライブラリにある圧縮で、主な読み手がどれも読める）。
"""
from __future__ import annotations

import gzip
import struct
from itertools import groupby
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple

MAGIC = b"PAR1"
ROW_GROUP_ROWS = 100_000
INT64, DOUBLE, BYTE_ARRAY = 2, 5, 6          # Parquet の物理型
_PLAIN, _RLE, _GZIP = 0, 3, 2
_EXACT_DOUBLE = 2 ** 53                       # これを超える整数は小数にすると桁が落ちる

# Thrift compact protocol の型番号
_I32, _I64, _BINARY, _LIST, _STRUCT = 5, 6, 8, 9, 12


def _varint(n: int) -> bytes:
    out = bytearray()
    while n > 0x7F:
        out.append(n & 0x7F | 0x80)
        n >>= 7
    out.append(n)
    return bytes(out)


def _encode(kind: int, value) -> bytes:
    if kind in (_I32, _I64):
        return _varint(value * 2 if value >= 0 else -value * 2 - 1)
    if kind == _BINARY:
        b = value if isinstance(value, bytes) else str(value).encode("utf-8", "replace")
        return _varint(len(b)) + b
    if kind == _LIST:
        item_kind, items = value
        n = len(items)
        head = bytes([n << 4 | item_kind]) if n < 15 else bytes([0xF0 | item_kind]) + _varint(n)
        return head + b"".join(_encode(item_kind, i) for i in items)
    return value                              # _STRUCT は _struct() の結果をそのまま


def _struct(*fields: Tuple[int, int, object]) -> bytes:
    """(番号, 型, 値) を番号の小さい順に渡す。"""
    out, last = bytearray(), 0
    for number, kind, value in fields:
        out.append((number - last) << 4 | kind)
        out += _encode(kind, value)
        last = number
    out.append(0)
    return bytes(out)


def _column(values: List[object], declared: str) -> Tuple[int, List[object]]:
    """列の実際の値から Parquet の型を決め、値をその型にそろえる。"""
    if declared != "TEXT":
        vals = [None if v is None or v == "" else v for v in values]
        present = [v for v in vals if v is not None]
        if not any(isinstance(v, str) for v in present):
            if declared == "INTEGER" and all(isinstance(v, int) for v in present):
                return INT64, vals
            if all(isinstance(v, float) or abs(v) <= _EXACT_DOUBLE for v in present):
                return DOUBLE, vals
    return BYTE_ARRAY, [None if v is None else str(v).encode("utf-8", "replace") for v in values]


def _page(ptype: int, values: List[object]) -> bytes:
    levels = b"".join(_varint(sum(1 for _ in run) << 1) + (b"\x01" if present else b"\x00")
                      for present, run in groupby(values, key=lambda v: v is not None))
    vals = [v for v in values if v is not None]
    if ptype == BYTE_ARRAY:
        data = b"".join(struct.pack("<I", len(v)) + v for v in vals)
    else:
        data = struct.pack(f"<{len(vals)}{'q' if ptype == INT64 else 'd'}", *vals)
    return struct.pack("<I", len(levels)) + levels + data


def write_parquet(path: Path, columns: Sequence[str], types: Dict[str, str], rows: Sequence[tuple],
                  meta: Optional[Dict[str, str]] = None, table: str = "schema",
                  row_group_rows: int = ROW_GROUP_ROWS) -> int:
    """path に Parquet を書き、行数を返す。"""
    cols = [_column([r[i] for r in rows], types[c]) for i, c in enumerate(columns)]
    schema = [_struct((4, _BINARY, table), (5, _I32, len(columns)))]
    for name, (ptype, _) in zip(columns, cols):
        fields = [(1, _I32, ptype), (3, _I32, 1), (4, _BINARY, name)]        # 3=1: NULL 可
        if ptype == BYTE_ARRAY:                                             # 文字列の印（旧・新の両方）
            fields += [(6, _I32, 0), (10, _STRUCT, _struct((1, _STRUCT, _struct())))]
        schema.append(_struct(*fields))

    groups = []
    with open(path, "wb") as f:
        f.write(MAGIC)
        for start in range(0, len(rows), row_group_rows):
            n = min(row_group_rows, len(rows) - start)
            chunks, raw_total = [], 0
            for name, (ptype, values) in zip(columns, cols):
                raw = _page(ptype, values[start:start + n])
                packed = gzip.compress(raw, 6, mtime=0)
                header = _struct((1, _I32, 0), (2, _I32, len(raw)), (3, _I32, len(packed)),
                                 (5, _STRUCT, _struct((1, _I32, n), (2, _I32, _PLAIN), (3, _I32, _RLE), (4, _I32, _RLE))))
                offset = f.tell()
                f.write(header + packed)
                raw_size = len(header) + len(raw)
                raw_total += raw_size
                column_meta = _struct((1, _I32, ptype), (2, _LIST, (_I32, [_PLAIN, _RLE])), (3, _LIST, (_BINARY, [name])),
                                      (4, _I32, _GZIP), (5, _I64, n), (6, _I64, raw_size),
                                      (7, _I64, len(header) + len(packed)), (9, _I64, offset))
                chunks.append(_struct((2, _I64, offset), (3, _STRUCT, column_meta)))
            groups.append(_struct((1, _LIST, (_STRUCT, chunks)), (2, _I64, raw_total), (3, _I64, n)))
        fields = [(1, _I32, 1), (2, _LIST, (_STRUCT, schema)), (3, _I64, len(rows)), (4, _LIST, (_STRUCT, groups))]
        if meta:
            fields.append((5, _LIST, (_STRUCT, [_struct((1, _BINARY, k), (2, _BINARY, v)) for k, v in meta.items()])))
        fields.append((6, _BINARY, "RNEConverter"))
        footer = _struct(*fields)
        f.write(footer + struct.pack("<I", len(footer)) + MAGIC)
    return len(rows)
