"""データ確認（読むだけ）の並び替え・絞り込み・ページ送り。"""
import sqlite3
import tempfile
import unittest
from pathlib import Path

from app.store import browse


def make_db(path: Path) -> None:
    conn = sqlite3.connect(path)
    # 型を書かない表（他のツールが作った sqlite3 でも同じように並ぶこと）
    conn.execute('CREATE TABLE "仕掛" ("記号", "幅", "備考")')
    conn.executemany('INSERT INTO "仕掛" VALUES (?,?,?)', [
        ("A", "1100", ""), ("B", "200", "x"), ("C", 1000, None), ("D", "", "y"),
        ("E", "95", "z"), ("F", "1100.5", ""), ("G", None, "w"), ("H", "12A", ""),
        ("I", " -5 ", "v"), ("J", "1-2", "u")])
    conn.execute('CREATE TABLE "_meta" (key TEXT PRIMARY KEY, value TEXT)')
    conn.execute("INSERT INTO _meta VALUES ('row_count', '10')")
    conn.commit()
    conn.close()


class BrowseTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.db = Path(self.tmp.name) / "T.sqlite3"
        make_db(self.db)

    def tearDown(self):
        self.tmp.cleanup()

    def keys(self, **kw):
        return [r[0] for r in browse.page(self.db, **kw)["rows"]]

    def test_数値は大きさの順_空欄は最後(self):
        self.assertEqual(self.keys(sort="幅", direction="asc"), ["I", "E", "B", "C", "A", "F", "J", "H", "D", "G"])
        self.assertEqual(self.keys(sort="幅", direction="desc"), ["H", "J", "F", "A", "C", "B", "E", "I", "D", "G"])

    def test_文字の列と空欄(self):
        asc = self.keys(sort="備考", direction="asc")
        self.assertEqual(asc[:6], ["J", "I", "G", "B", "D", "E"])
        self.assertEqual(asc[-4:], ["A", "C", "F", "H"])
        self.assertEqual(self.keys(sort="備考", direction="desc")[-4:], ["A", "C", "F", "H"])

    def test_無い列は取り込み順_meta表は出さない(self):
        res = browse.page(self.db, sort="無い列")
        self.assertEqual(res["sort"], "")
        self.assertEqual([r[0] for r in res["rows"]], list("ABCDEFGHIJ"))
        self.assertEqual(res["tables"], ["仕掛"])
        self.assertEqual(res["rows"][2], ["C", 1000, ""])  # NULL は空で返す

    def test_絞り込みとページ送り(self):
        res = browse.page(self.db, query="1", sort="幅")
        self.assertEqual(res["total"], 5)
        self.assertEqual([r[0] for r in res["rows"]], ["C", "A", "F", "J", "H"])
        p2 = browse.page(self.db, sort="幅", offset=8, limit=4)
        self.assertEqual(([r[0] for r in p2["rows"]], p2["total"]), (["D", "G"], 10))

    def test_meta(self):
        self.assertEqual(browse.meta(self.db)["row_count"], "10")


if __name__ == "__main__":
    unittest.main()
