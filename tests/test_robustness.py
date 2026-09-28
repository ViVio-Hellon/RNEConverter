"""長時間放置・2重起動・中断に関する確認。"""
import json
import sqlite3
import tempfile
import threading
import unittest
from pathlib import Path

from app.locking import LocalLock, LockHeld
from app.store.uri import to_uri


class UriTest(unittest.TestCase):
    def test_unc_path_has_empty_authority(self):
        self.assertEqual(to_uri(r"\\nlmsrvngy03\Read\台帳\SIKALOT.sqlite3", "mode=ro"),
                         "file:////nlmsrvngy03/Read/%E5%8F%B0%E5%B8%B3/SIKALOT.sqlite3?mode=ro")

    def test_windows_drive(self):
        self.assertEqual(to_uri(r"C:\work\a b.sqlite3"), "file:///C:/work/a%20b.sqlite3")

    def test_posix_roundtrip_opens(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "日本語 名.sqlite3"
            sqlite3.connect(p).close()
            conn = sqlite3.connect(to_uri(p, "mode=ro"), uri=True)
            conn.execute("select 1").fetchone()
            conn.close()


class DoubleLaunchTest(unittest.TestCase):
    def test_gui_lock_and_run_lock_are_independent(self):
        with tempfile.TemporaryDirectory() as d:
            rt = Path(d)
            with LocalLock(rt, name="gui.lock"):
                with self.assertRaises(LockHeld):
                    with LocalLock(rt, name="gui.lock"):
                        pass
                # 画面のロックを持っていても実行のロックは別に取れる
                with LocalLock(rt, name="app.lock"):
                    pass

    def test_dead_pid_lock_is_reclaimed(self):
        with tempfile.TemporaryDirectory() as d:
            rt = Path(d)
            (rt / "gui.lock").write_text(json.dumps({"pid": 999999999}), encoding="utf-8")
            with LocalLock(rt, name="gui.lock"):
                pass


class CancelTest(unittest.TestCase):
    def test_cancel_stops_before_next_rne(self):
        from tests.test_main_flow import MainFlowTest
        from app.main import run_job
        from app.progress import ConsoleReporter
        case = MainFlowTest("test_only_filter")
        case.setUp()
        try:
            ev = threading.Event()
            ev.set()  # 最初から中断 → 1 本も処理しない
            rc = run_job(case.settings, case.paths, ConsoleReporter(), cancel=ev)
            self.assertEqual(rc, 1)
            rec = json.loads((case.paths.runtime / "last_run.json").read_text(encoding="utf-8"))
            self.assertIn("利用者が中断しました", rec["errors"])
            self.assertFalse((case.share / "SAMPLE.sqlite3").exists())
        finally:
            case.tearDown()


if __name__ == "__main__":
    unittest.main()
