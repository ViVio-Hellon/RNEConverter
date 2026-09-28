"""抽出を TSV 読取に置き換えて、main の流れ（型推定 → 生成 → 配布 → 実行記録）を通す。"""
import json
import shutil
import tempfile
import unittest
from pathlib import Path

from app.config import RneEntry, Settings
from app.main import run_job
from app.paths import AppPaths
from app.progress import ConsoleReporter
from app.store.reader import read_meta
from app.store.sqlite_writer import verify_database

FIXTURE = Path(__file__).parent / "fixtures" / "SAMPLE.tsv"


class MainFlowTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        base = Path(self.tmp.name)
        self.paths = AppPaths("RNEConverterTest", base / "local").ensure()
        self.share = base / "share"
        self.share.mkdir()
        self.rne_dir = base / "rne"
        self.rne_dir.mkdir()
        shutil.copy(FIXTURE, self.rne_dir / "SAMPLE.tsv")
        (self.rne_dir / "SAMPLE.RNE").write_text("dummy", encoding="utf-8")
        s = Settings()
        s.extract.mode = "tsv_dir"
        s.extract.rne_dir = str(self.rne_dir)
        s.extract.tsv_dir = str(self.rne_dir)
        s.output.save_dir = str(self.share)
        s.output.replace_wait_sec = 0
        s.output.also_write_csv = True
        s.rne_list = [RneEntry(rne="SAMPLE.RNE", output="SAMPLE", key_columns=["引当番号"]),
                      RneEntry(rne="MISSING.RNE", output="MISSING")]
        self.settings = s

    def tearDown(self):
        self.tmp.cleanup()

    def test_flow_continues_after_failure(self):
        rc = run_job(self.settings, self.paths, ConsoleReporter())
        self.assertEqual(rc, 1)  # MISSING が失敗するので 1
        out = self.share / "SAMPLE.sqlite3"
        self.assertTrue(out.exists())
        self.assertEqual(verify_database(out, "仕掛"), 4)
        meta = read_meta(out)
        self.assertEqual(meta["source_rne"], "SAMPLE.RNE")
        self.assertIn("generated_at", meta)
        rec = json.loads((self.paths.runtime / "last_run.json").read_text(encoding="utf-8"))
        statuses = {r.get("output"): r.get("status") for r in rec["results"] if "output" in r}
        self.assertEqual(statuses, {"SAMPLE": "ok", "MISSING": "error"})
        self.assertTrue((self.paths.backup / "SAMPLE.sqlite3").exists())
        csv_path = self.share / "SAMPLE.csv"
        self.assertTrue(csv_path.exists())
        lines = csv_path.read_text(encoding="cp932").splitlines()
        self.assertEqual(len(lines), 5)
        self.assertTrue(lines[0].startswith("ﾛｯﾄ番号,引当番号"))
        self.assertIn("04000001", lines[1])
        self.assertFalse((self.share / ".rneconverter.lock").exists())

    def test_only_filter(self):
        rc = run_job(self.settings, self.paths, ConsoleReporter(), only=["SAMPLE"])
        self.assertEqual(rc, 0)


if __name__ == "__main__":
    unittest.main()
