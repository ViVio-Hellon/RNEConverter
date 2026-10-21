import json
import os
import sqlite3
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from app.locking import LocalLock, LockHeld
from app.store import publisher
from app.store.reader import read_all, read_meta
from app.store.sqlite_writer import build_database, verify_database
from app.transform.tsv_reader import read_tsv
from app.transform.typing_rules import convert_rows, infer_types

FIXTURE = Path(__file__).parent / "fixtures" / "SAMPLE.tsv"


class StoreTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        self.columns, self.raw = read_tsv(FIXTURE)
        self.types = infer_types(self.columns, self.raw)
        self.rows = convert_rows(self.columns, self.raw, self.types)

    def tearDown(self):
        self.tmp.cleanup()

    def test_tsv_and_types(self):
        self.assertEqual(len(self.columns), 14)
        self.assertEqual(len(self.raw), 4)
        self.assertEqual(self.types["引当番号"], "INTEGER")
        self.assertEqual(self.types["受注番号"], "TEXT")          # 04000001
        self.assertEqual(self.types["出荷日"], "TEXT")
        self.assertEqual(self.types["引当数量"], "INTEGER")
        self.assertEqual(self.types["板厚"], "REAL")
        self.assertEqual(self.types["備考"], "TEXT")

    def test_build_and_read(self):
        db = self.dir / "t.sqlite3"
        n = build_database(db, "仕掛", self.columns, self.types, self.rows, meta={"x": "1"}, key_columns=["引当番号"])
        self.assertEqual(n, 4)
        self.assertEqual(verify_database(db, "仕掛"), 4)
        rows = read_all(db, "仕掛", where='"引当数量" >= ?', params=(2,))
        self.assertEqual({r["引当番号"] for r in rows}, {80000002, 80000003, 80000004})
        meta = read_meta(db)
        self.assertEqual(meta["row_count"], "4")
        self.assertEqual(meta["x"], "1")
        self.assertEqual(json.loads(meta["column_types"])["受注番号"], "TEXT")
        conn = sqlite3.connect(db)
        try:
            self.assertEqual(conn.execute("PRAGMA journal_mode").fetchone()[0], "delete")
            idx = conn.execute("SELECT name FROM sqlite_master WHERE type='index'").fetchall()
            self.assertTrue(any("引当番号" in i[0] for i in idx))
        finally:
            conn.close()

    def test_publish_replace_and_versioned_fallback(self):
        db = self.dir / "local.sqlite3"
        build_database(db, "仕掛", self.columns, self.types, self.rows)
        dest = self.dir / "share"
        dest.mkdir()
        final = publisher.publish(db, dest, "SAMPLE", retries=2, wait_sec=0)
        self.assertEqual(final, dest / "SAMPLE.sqlite3")
        self.assertEqual(verify_database(final, "仕掛"), 4)
        self.assertEqual(publisher.resolve_current(dest, "SAMPLE"), final)
        # 2 回目: 置き換え
        final2 = publisher.publish(db, dest, "SAMPLE", retries=2, wait_sec=0)
        self.assertEqual(final2, final)
        self.assertFalse(list(dest.glob("*.tmp-*")))

        # 置き換えが拒否される（誰かが開いている）状況を模擬 → 世代ファイル + ポインタ
        real_replace = os.replace

        def deny_final(src, dst):
            if str(dst).endswith("SAMPLE.sqlite3"):
                raise PermissionError("in use")
            return real_replace(src, dst)

        with mock.patch.object(publisher.os, "replace", side_effect=deny_final):
            v = publisher.publish(db, dest, "SAMPLE", retries=2, wait_sec=0, keep_versions=1)
        self.assertNotEqual(v, final)
        self.assertTrue(v.name.startswith("SAMPLE.") and v.name.endswith(".sqlite3"))
        self.assertEqual(publisher.resolve_current(dest, "SAMPLE"), v)
        self.assertEqual(verify_database(v, "仕掛"), 4)

    def test_local_lock(self):
        with LocalLock(self.dir):
            with self.assertRaises(LockHeld):
                with LocalLock(self.dir):
                    pass
        # 解放後は取れる
        with LocalLock(self.dir):
            pass
        # 残骸（死んだ PID）は回収される
        (self.dir / "app.lock").write_text(json.dumps({"pid": 999999999, "time": "x"}), encoding="utf-8")
        with LocalLock(self.dir):
            pass


class BuildRobustnessTest(unittest.TestCase):
    """実機で 3 本とも「SQLite 生成」の始めで失敗した件の候補を、止めずに通す／原因を名指しする。"""

    def test_duplicate_columns_by_case_are_renamed(self):
        import tempfile
        from pathlib import Path
        from app.transform.tsv_reader import read_tsv
        from app.transform.typing_rules import convert_rows, infer_types
        from app.store.sqlite_writer import build_database
        with tempfile.TemporaryDirectory() as d:
            tsv = Path(d) / "a.tsv"
            tsv.write_text("BOX番号\tBox番号\t数\t数\n1\t2\t3\t4\n", encoding="utf-8")
            cols, rows = read_tsv(tsv)
            self.assertEqual(cols, ["BOX番号", "Box番号_2", "数", "数_2"])
            types = infer_types(cols, rows)
            self.assertEqual(build_database(Path(d) / "a.sqlite3", "仕掛", cols, types, convert_rows(cols, rows, types)), 1)

    def test_unwritable_value_names_the_column(self):
        import tempfile
        from pathlib import Path
        from app.store.sqlite_writer import build_database
        with tempfile.TemporaryDirectory() as d:
            with self.assertRaises(RuntimeError) as cm:
                build_database(Path(d) / "a.sqlite3", "t", ["品番", "数"], {"品番": "TEXT", "数": "INTEGER"},
                               [("A", 1), ("B", 2 ** 70)])
            self.assertIn("列「数」", str(cm.exception))
            self.assertIn("1〜2 行目", str(cm.exception))


if __name__ == "__main__":
    unittest.main()
