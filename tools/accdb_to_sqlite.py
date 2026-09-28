"""既存の仕掛.accdb（または TSV）を SQLite に変換する移行・検証ツール。

Windows: accdb を VBScript(ADODB/ACE) で TSV にしてから変換
    python tools/accdb_to_sqlite.py --accdb "\\\\srv\\share\\SIKAHIKINOW.accdb" --out SIKAHIKINOW.sqlite3 --key 引当番号
どの OS でも: TSV から変換
    python tools/accdb_to_sqlite.py --tsv SIKAHIKINOW.tsv --out SIKAHIKINOW.sqlite3 --key 引当番号

変換後に行数と推定型を表示する。本番のコンバータと同じ transform / store モジュールを使う。
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from app.config import CscriptConfig  # noqa: E402
from app.store.sqlite_writer import build_database  # noqa: E402
from app.transform.tsv_reader import read_tsv  # noqa: E402
from app.transform.typing_rules import convert_rows, infer_types  # noqa: E402


def main() -> int:
    ap = argparse.ArgumentParser(description="accdb/TSV → sqlite3")
    src = ap.add_mutually_exclusive_group(required=True)
    src.add_argument("--accdb", help="Access ファイル（Windows のみ）")
    src.add_argument("--tsv", help="UTF-8 TSV（1 行目が列名）")
    ap.add_argument("--table", default="仕掛", help="テーブル名（既定: 仕掛）")
    ap.add_argument("--out", required=True, help="出力 sqlite3 ファイル")
    ap.add_argument("--key", default="", help="インデックスを付ける列（カンマ区切り）")
    ap.add_argument("--empty-as-null", action="store_true", help="空文字を NULL にする")
    ap.add_argument("--override", action="append", default=[], help="列型の強制 列名=TEXT|INTEGER|REAL（複数可）")
    ap.add_argument("--cscript", default=r"C:\Windows\System32\cscript.exe")
    args = ap.parse_args()

    if args.accdb:
        from app.extract.symnavi import VBS_DIR, VbsRunner
        tsv = Path(args.out).with_suffix(".tsv")
        VbsRunner(CscriptConfig(path=args.cscript)).run(VBS_DIR / "accdb_to_tsv.vbs", [args.accdb, args.table, str(tsv)])
    else:
        tsv = Path(args.tsv)

    overrides = dict(o.split("=", 1) for o in args.override)
    columns, raw = read_tsv(tsv)
    types = infer_types(columns, raw, overrides)
    rows = convert_rows(columns, raw, types, args.empty_as_null)
    keys = [k for k in args.key.split(",") if k]
    n = build_database(Path(args.out), args.table, columns, types, rows,
                       meta={"source_file": str(args.accdb or args.tsv)}, key_columns=keys)
    print(f"rows={n} cols={len(columns)} -> {args.out}")
    print(json.dumps(types, ensure_ascii=False, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
