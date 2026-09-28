"""VBScript が書き出した TSV（UTF-8、1 行目が列名）を読む。

旧 VBA は Page1 シートの 1 行目を列名、2 行目以降をデータとして扱っていた。
ここでも同じ前提で、列名の改行・前後空白を除去する（fldAccdb の vbLf 除去と同じ）。
"""
from __future__ import annotations

import csv
from pathlib import Path
from typing import List, Tuple


class TsvFormatError(Exception):
    pass


def _clean_header(name: str, index: int) -> str:
    n = name.replace("\r", "").replace("\n", "").strip()
    return n if n else f"F{index + 1}"


def read_tsv(path: Path, encoding: str = "utf-8-sig") -> Tuple[List[str], List[List[str]]]:
    """列名リストと行リスト（各行は文字列のリスト）を返す。短い行は空文字で埋め、長い行は切り詰める。"""
    with open(path, "r", encoding=encoding, newline="") as f:
        reader = csv.reader(f, delimiter="\t", quoting=csv.QUOTE_NONE, escapechar=None)
        try:
            header = next(reader)
        except StopIteration:
            raise TsvFormatError(f"TSV が空です: {path}")
        columns = [_clean_header(h, i) for i, h in enumerate(header)]
        if len(set(columns)) != len(columns):
            dup = sorted({c for c in columns if columns.count(c) > 1})
            raise TsvFormatError(f"列名が重複しています: {dup}")
        n = len(columns)
        rows: List[List[str]] = []
        for raw in reader:
            if not raw or (len(raw) == 1 and raw[0] == ""):
                continue
            if len(raw) < n:
                raw = raw + [""] * (n - len(raw))
            elif len(raw) > n:
                raw = raw[:n]
            rows.append(raw)
    return columns, rows
