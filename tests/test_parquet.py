"""Parquet の書き出し。読み戻しと、SQLite との照合を確かめる。"""
import tempfile
import unittest
from pathlib import Path

from app.store.parquet_check import ParquetMismatch, check_parquet, read_parquet
from app.store.parquet_writer import write_parquet
from app.store.sqlite_writer import build_database


class ParquetTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.path = Path(self.tmp.name) / "a.parquet"
        self.addCleanup(self.tmp.cleanup)

    def write(self, types, rows, **kw):
        write_parquet(self.path, list(types), types, rows, **kw)
        return read_parquet(self.path)

    def test_types_blanks_and_meta(self):
        types = {"ﾛｯﾄ番号": "TEXT", "数量": "INTEGER", "板厚": "REAL"}
        rows = [("0012", 5, 1.5), ("", "", ""), ("①髙", -2 ** 63, -0.25), (None, None, None)]
        schema, cols, n, meta = self.write(types, rows, meta={"source_rne": "仕掛.RNE"})
        self.assertEqual(schema, {"ﾛｯﾄ番号": 6, "数量": 2, "板厚": 5})
        self.assertEqual(cols, {"ﾛｯﾄ番号": ["0012", "", "①髙", None], "数量": [5, None, -2 ** 63, None],
                                "板厚": [1.5, None, -0.25, None]})
        self.assertEqual((n, meta), (4, {"source_rne": "仕掛.RNE"}))

    def test_forced_type_with_other_values_is_not_lost(self):
        types = {"a": "INTEGER", "b": "INTEGER", "c": "INTEGER"}
        schema, cols, _, _ = self.write(types, [(1, 1, 2 ** 60 + 1), ("1.5/1M", 2.5, 0.5)])
        self.assertEqual(schema, {"a": 6, "b": 5, "c": 6})
        self.assertEqual(cols, {"a": ["1", "1.5/1M"], "b": [1.0, 2.5], "c": [str(2 ** 60 + 1), "0.5"]})

    def test_empty_many_columns_and_row_groups(self):
        types = {f"c{i}": "INTEGER" for i in range(40)}
        self.assertEqual(self.write(types, [])[2], 0)
        rows = [tuple(r * 40 + i for i in range(40)) for r in range(25)]
        _, cols, n, _ = self.write(types, rows, row_group_rows=10)
        self.assertEqual(n, 25)
        self.assertEqual(list(zip(*cols.values())), rows)


    TYPES = {"番号": "TEXT", "数量": "INTEGER", "板厚": "REAL", "混在": "INTEGER"}
    ROWS = [("0012", 5, 1.5, 1), ("", "", "", "1.5/1M"), ("①髙", -2 ** 63, 2.0, 2.0), (None, None, float("nan"), "1e5"),
            ("a\r\n\t'", 0, -0.0, 2 ** 60 + 1)]

    def check(self, written, types=None):
        db = self.path.with_suffix(".sqlite3")
        build_database(db, "仕掛", list(self.TYPES), self.TYPES, self.ROWS)
        write_parquet(self.path, list(self.TYPES), types or self.TYPES, written)
        return check_parquet(self.path, list(self.TYPES), self.TYPES, [], db, "仕掛")

    def test_check_same(self):
        self.assertEqual(self.check(self.ROWS), 5)
        self.assertEqual(check_parquet(self.path, list(self.TYPES), self.TYPES, self.ROWS), 5)

    def test_check_finds_every_single_change(self):
        for r, row in enumerate(self.ROWS):
            for c in range(len(row)):
                bad = [list(x) for x in self.ROWS]
                bad[r][c] = "違う" if c == 0 else 7
                with self.subTest(r=r, c=c), self.assertRaisesRegex(ParquetMismatch, f"{r + 1} 行目「{list(self.TYPES)[c]}」"):
                    self.check(bad)

    def test_check_finds_missing_row_order_and_damage(self):
        with self.assertRaisesRegex(ParquetMismatch, "行数"):
            self.check(self.ROWS[:-1])
        with self.assertRaisesRegex(ParquetMismatch, "値"):
            self.check(self.ROWS[::-1])
        self.check(self.ROWS)
        good = self.path.read_bytes()
        for bad in (good[:-20], good[:60] + bytes([good[60] ^ 255]) + good[61:]):
            self.path.write_bytes(bad)
            with self.assertRaises(ParquetMismatch):
                check_parquet(self.path, list(self.TYPES), self.TYPES, self.ROWS)


if __name__ == "__main__":
    unittest.main()
