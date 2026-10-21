"""列型の推定と値の正規化。

旧 VBA は全列を Access の短いテキストにしていた。SQLite では実値から型を決める。
実データ（accdb 3 本）の観察に基づく規則:

- 日時はホスト側で "YYYY-MM-DD HH:MM:SS"（19 桁）の文字列で来る → TEXT のまま保持（ISO 8601 なので文字列比較で並ぶ）
- 先頭ゼロ付きの番号・コード（"04082921", "0000000000", "00"）→ TEXT（INTEGER にすると失われる）
- それ以外で全行が整数 → INTEGER、整数または小数 → REAL
- 桁数が 15 を超える数字（コード・番号）→ TEXT（SQLite の整数に入りきらない／小数では桁が落ちるため）
- 1 つでも数値に見えない値があれば TEXT（例: 指示_ﾗﾃﾗﾙﾎﾞｰ "1.5/1M"）
- 空値は既定で空文字のまま（旧 accdb と同じ）。empty_as_null=True で NULL

設定 type_overrides で列ごとに強制できる。推定結果は _meta テーブルにも記録する。
"""
from __future__ import annotations

import re
from typing import Dict, Iterable, List, Optional, Sequence

ISO_DATETIME = re.compile(r"^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$")
INT_RE = re.compile(r"^-?\d+$")
NUM_RE = re.compile(r"^-?(\d+\.\d*|\.\d+|\d+)$")

TEXT, INTEGER, REAL = "TEXT", "INTEGER", "REAL"
MAX_NUMERIC_DIGITS = 15   # これより長い数字は番号とみなして TEXT（2^63 も倍精度の 15〜16 桁も超えうる）
VALID_TYPES = (TEXT, INTEGER, REAL)


def has_leading_zero(s: str) -> bool:
    """"0" と "0.5" は先頭ゼロ扱いにしない。"00", "0123" は先頭ゼロ。"""
    t = s[1:] if s.startswith("-") else s
    return len(t) > 1 and t[0] == "0" and t[1].isdigit()


def infer_type(values: Iterable[str]) -> str:
    seen = False
    all_int = True
    all_num = True
    for v in values:
        if v == "":
            continue
        seen = True
        if ISO_DATETIME.match(v):
            return TEXT
        if has_leading_zero(v):
            return TEXT
        if sum(ch.isdigit() for ch in v) > MAX_NUMERIC_DIGITS:
            return TEXT
        if all_int and not INT_RE.match(v):
            all_int = False
        if not NUM_RE.match(v):
            return TEXT
    if not seen:
        return TEXT
    if all_int:
        return INTEGER
    return REAL if all_num else TEXT


def infer_types(columns: Sequence[str], rows: Sequence[Sequence[str]],
                overrides: Optional[Dict[str, str]] = None) -> Dict[str, str]:
    types: Dict[str, str] = {}
    for i, col in enumerate(columns):
        types[col] = infer_type(r[i] for r in rows)
    for col, t in (overrides or {}).items():
        tu = t.upper()
        if tu not in VALID_TYPES:
            raise ValueError(f"型指定が不正です: {col}={t}")
        if col in types:
            types[col] = tu
    return types


def convert_value(value: str, col_type: str, empty_as_null: bool):
    v = value.strip() if col_type != TEXT else value
    if v == "":
        return None if empty_as_null else ""
    if col_type == INTEGER:
        try:
            n = int(v)
        except ValueError:
            return float(v) if NUM_RE.match(v) else value
        # 型を INTEGER と指定されても、SQLite の整数に入りきらない値は文字のまま入れる
        return n if -2 ** 63 <= n < 2 ** 63 else value
    if col_type == REAL:
        try:
            return float(v)
        except ValueError:
            return value
    return value


def convert_rows(columns: Sequence[str], rows: Sequence[Sequence[str]], types: Dict[str, str],
                 empty_as_null: bool = False) -> List[tuple]:
    col_types = [types[c] for c in columns]
    out: List[tuple] = []
    for r in rows:
        out.append(tuple(convert_value(v, t, empty_as_null) for v, t in zip(r, col_types)))
    return out
