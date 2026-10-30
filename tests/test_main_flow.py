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

    def test_default_writes_only_sqlite(self):
        """既定は .sqlite3 だけ。.csv も .current.json も置かない。前に書いた .current.json は消す。"""
        s = self.settings
        s.output = type(s.output)(save_dir=str(self.share), replace_wait_sec=0)
        (self.share / "SAMPLE.current.json").write_text('{"file": "SAMPLE.20260101T000000.sqlite3"}', encoding="utf-8")
        rc = run_job(s, self.paths, ConsoleReporter(), only=["SAMPLE"])
        self.assertEqual(rc, 0)
        self.assertEqual(sorted(p.name for p in self.share.iterdir()), ["SAMPLE.sqlite3"])

    def test_pointer_when_chosen(self):
        self.settings.output.also_write_csv = False
        self.settings.output.write_pointer = True
        run_job(self.settings, self.paths, ConsoleReporter(), only=["SAMPLE"])
        self.assertEqual(sorted(p.name for p in self.share.iterdir()), ["SAMPLE.current.json", "SAMPLE.sqlite3"])

    def test_csv_only(self):
        self.settings.output.write_sqlite = False
        rc = run_job(self.settings, self.paths, ConsoleReporter(), only=["SAMPLE"])
        self.assertEqual(rc, 0)
        self.assertEqual(sorted(p.name for p in self.share.iterdir()), ["SAMPLE.csv"])
        self.assertFalse((self.paths.backup / "SAMPLE.sqlite3").exists())

    def test_symnavi_is_closed_once_after_all_extractions(self):
        from unittest import mock
        from app.extract.symnavi import TsvDirExtractor
        order = []
        real = TsvDirExtractor.extract

        def ext(self_, *a, **k):
            order.append("extract")
            return real(self_, *a, **k)

        with mock.patch.object(TsvDirExtractor, "extract", ext), \
             mock.patch.object(TsvDirExtractor, "close_session", lambda self_: order.append("close")):
            run_job(self.settings, self.paths, ConsoleReporter())
        self.assertEqual(order, ["extract", "extract", "close"])   # 2 本取り出してから、閉じるのは最後に 1 回

    def test_nothing_chosen_is_a_setting_error(self):
        from app.config import validate
        self.settings.output.write_sqlite = False
        self.settings.output.also_write_csv = False
        with self.assertRaises(Exception) as cm:
            validate(self.settings)
        self.assertIn("出力するファイル", str(cm.exception))


class PipelineTest(unittest.TestCase):
    """SymNavi からの取り出しは 1 本ずつ、済んだ RNE の生成・配布は次の取り出しと並べて進む。"""

    def test_build_overlaps_next_extraction(self):
        import time as _t
        from unittest import mock
        from app import main as app_main
        from app import runlog
        from app.extract.symnavi import TsvDirExtractor
        case = MainFlowTest("test_only_filter")
        case.setUp()
        try:
            for n in ("B", "C"):
                shutil.copy(FIXTURE, case.rne_dir / f"{n}.tsv")
                (case.rne_dir / f"{n}.RNE").write_text("x", encoding="utf-8")
            case.settings.rne_list = [RneEntry(rne="SAMPLE.RNE", output="SAMPLE"), RneEntry(rne="B.RNE", output="B"),
                                      RneEntry(rne="C.RNE", output="C")]
            case.settings.log.dir = str(case.paths.logs)
            orig_extract, orig_build = TsvDirExtractor.extract, app_main.build_database
            active = {"extract": 0, "build": 0, "overlap": False}

            def slow_extract(self, *a, **k):
                active["extract"] += 1
                if active["build"]:
                    active["overlap"] = True
                _t.sleep(0.4)
                active["extract"] -= 1
                return orig_extract(self, *a, **k)

            def slow_build(*a, **k):
                active["build"] += 1
                if active["extract"]:
                    active["overlap"] = True
                _t.sleep(0.4)
                try:
                    return orig_build(*a, **k)
                finally:
                    active["build"] -= 1

            with mock.patch.object(TsvDirExtractor, "extract", slow_extract), \
                 mock.patch.object(app_main, "build_database", slow_build):
                t0 = _t.time()
                rc = run_job(case.settings, case.paths, ConsoleReporter())
                took = _t.time() - t0
            self.assertEqual(rc, 0)
            self.assertTrue(active["overlap"], "生成と次の取り出しが並んでいない")
            self.assertLess(took, 2.2)                     # 1 本ずつなら 0.8 秒 × 3 = 2.4 秒以上
            for n in ("SAMPLE", "B", "C"):
                self.assertTrue((case.share / f"{n}.sqlite3").exists())
            rec = runlog.load_run(runlog.list_runs(case.paths.logs, case.paths.logs)["runs"][0]["run_id"],
                                  case.paths.logs, case.paths.logs)
            b_lines = [e["msg"] for e in rec["events"] if e.get("item") == "SAMPLE"]
            self.assertTrue(any("sqlite 生成" in m for m in b_lines))   # 並べた生成の行も、その RNE の行として記録
        finally:
            case.tearDown()


if __name__ == "__main__":
    unittest.main()


class RecordingReporter(ConsoleReporter):
    def __init__(self):
        super().__init__()
        self.progress_calls = []
        self.items = {}

    def progress(self, overall, current, text=""):
        self.progress_calls.append((overall, current, text))

    def item(self, name, status, detail=""):
        self.items[name] = (status, detail)


class ProgressTest(MainFlowTest):
    def test_progress_is_reported(self):
        rep = RecordingReporter()
        run_job(self.settings, self.paths, rep)
        overall = [c[0] for c in rep.progress_calls]
        self.assertTrue(overall, "progress が一度も呼ばれていない")
        self.assertEqual(overall[-1], 100.0)
        self.assertEqual(overall, sorted(overall), "全体 % が逆行している")
        self.assertTrue(any("行" in c[2] for c in rep.progress_calls), "書込の行数進捗が無い")
        self.assertEqual(rep.items["SAMPLE"][0], "ok")
        self.assertEqual(rep.items["MISSING"][0], "error")


class SingleJobTest(unittest.TestCase):
    """--rne / --output / --save-dir: 呼ぶ側のツールが決めた RNE を 1 本だけ（RNE 一覧・バックアップは使わない）。"""

    def test_single_job(self):
        import argparse
        from app.config import BackupEntry
        from app.main import apply_single_job
        from app.store.reader import read_meta
        with tempfile.TemporaryDirectory() as t:
            base = Path(t)
            paths = AppPaths("RNEConverterTest", base / "local").ensure()
            rne_dir = base / "somewhere"
            rne_dir.mkdir()
            shutil.copy(FIXTURE, rne_dir / "SAMPLE.tsv")
            (rne_dir / "SAMPLE.RNE").write_text("dummy", encoding="utf-8")
            out_dir = base / "out"
            out_dir.mkdir()
            s = Settings()
            s.extract.mode = "tsv_dir"
            s.extract.rne_dir = str(base / "rne")
            s.extract.tsv_dir = str(rne_dir)
            s.output.save_dir = str(base / "default_share")
            s.output.replace_wait_sec = 0
            s.rne_list = [RneEntry(rne="OTHER.RNE", output="OTHER")]
            s.backup_list = [BackupEntry(source_dir=str(base), file_name="x", target_dir=str(base))]
            args = argparse.Namespace(rne=str(rne_dir / "SAMPLE.RNE"), output="KURAIRE_T", save_dir=str(out_dir),
                                      table="倉入実績", key_column=["ﾛｯﾄ番号"], text_column=["ﾛｯﾄ番号"])
            apply_single_job(s, args)
            rc = run_job(s, paths, ConsoleReporter(), only=["KURAIRE_T"])
            self.assertEqual(rc, 0)
            out = out_dir / "KURAIRE_T.sqlite3"
            self.assertEqual(verify_database(out, "倉入実績"), 4)
            self.assertEqual(read_meta(out)["source_rne"], "SAMPLE.RNE")
            self.assertFalse((base / "default_share").exists())     # 設定の配布先には出さない
            self.assertEqual([e.output for e in s.rne_list], ["KURAIRE_T"])
            self.assertEqual(s.backup_list, [])
