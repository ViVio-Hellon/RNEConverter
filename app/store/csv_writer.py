"""SQLite を直接読めないツール向けの CSV 出力（任意）。

- 1 行目は列名。値は SQLite に入れたものと同じ（数値は数値、空は空文字または空欄）。
- 既定の文字コードは cp932（Excel / VBA がそのまま開ける）。utf-8-sig も選べる。
- cp932 で表せない文字は "?" に置き換える（落とさない）。
"""
from __future__ import annotations

import csv
from pathlib import Path
from typing import Sequence


def write_csv(path: Path, columns: Sequence[str], rows: Sequence[tuple], encoding: str = "cp932") -> int:
    enc = encoding.lower().replace("_", "-")
    if enc in ("cp932", "shift-jis"):
        enc = "cp932"
    elif enc in ("utf8", "utf-8"):
        enc = "utf-8"
    elif enc in ("utf8-sig", "utf-8-sig"):
        enc = "utf-8-sig"
    with open(path, "w", encoding=enc, errors="replace", newline="") as f:
        w = csv.writer(f, lineterminator="\r\n")
        w.writerow(columns)
        for r in rows:
            w.writerow(["" if v is None else v for v in r])
    return len(rows)
