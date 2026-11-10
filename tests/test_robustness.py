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


class NetworkCheckTimeoutTest(unittest.TestCase):
    def test_slow_share_does_not_block_checks(self):
        import time as _time
        from app.web import checks
        t0 = _time.time()
        with self.assertRaises(checks._TimedOut):
            checks._within(lambda: _time.sleep(2), timeout=0.2)
        self.assertLess(_time.time() - t0, 1.0)
        self.assertEqual(checks._within(lambda: 5, timeout=1), 5)

    def test_resolve_rne(self):
        from app.web.checks import resolve_rne
        base = Path("/x/rne")
        self.assertEqual(resolve_rne(base, "A.RNE"), base / "A.RNE")
        self.assertEqual(resolve_rne(base, "/y/B.RNE"), Path("/y/B.RNE"))   # 区切り文字は OS に合わせる
        self.assertEqual(str(resolve_rne(base, r"\\srv\share\C.RNE")), r"\\srv\share\C.RNE")
        self.assertEqual(str(resolve_rne(base, r"D:\rne\D.RNE")), r"D:\rne\D.RNE")


class BootStateTest(unittest.TestCase):
    def test_write_and_overwrite(self):
        import json as _json
        from app import bootstate
        with tempfile.TemporaryDirectory() as d:
            bootstate.write("アプリを読み込んでいます", 25, directory=Path(d))
            bootstate.write("起動しました", 100, url="http://127.0.0.1:8741/", directory=Path(d))
            js = (Path(d) / "boot_state.js").read_text(encoding="utf-8")
            data = _json.loads(js[js.index("(") + 1: js.rindex(")")])
            self.assertEqual((data["stage"], data["pct"]), ("起動しました", 100))
            self.assertEqual(list(Path(d).glob("*.tmp")), [])


class BootStateInPlaceTest(unittest.TestCase):
    """Microsoft Store 版 Python 対策: Start.vbs が作った boot_state.js を、新しく作らずにその場で書き換える。"""

    def test_rewrites_existing_file_in_place(self):
        import os
        import tempfile
        from pathlib import Path
        from app import bootstate
        with tempfile.TemporaryDirectory() as d:
            target = Path(d) / bootstate.STATE_FILE
            target.write_text("/* waiting for Python */" + " " * 500, encoding="utf-8")
            ino = os.stat(target).st_ino
            bootstate.write("設定を確認しています", 45, directory=Path(d))
            self.assertEqual(os.stat(target).st_ino, ino)                    # 同じファイルのまま
            text = target.read_text(encoding="utf-8")
            self.assertTrue(text.startswith("window.__rneBootState"))
            self.assertNotIn("waiting for Python", text)                    # 古い中身が後ろに残らない
            self.assertIn('"pct": 45', text)
            self.assertEqual(sorted(p.name for p in Path(d).iterdir()), [bootstate.STATE_FILE])   # 一時ファイルを作らない


class DataHomeTest(unittest.TestCase):
    def test_default_is_outside_localappdata(self):
        import os
        from unittest import mock
        from app.paths import default_base
        with mock.patch.dict(os.environ, {"RNE_CONVERTER_HOME": ""}, clear=False), \
             mock.patch("app.paths.sys.platform", "win32"), \
             mock.patch.dict(os.environ, {"USERPROFILE": "C:/Users/u", "LOCALAPPDATA": "C:/Users/u/AppData/Local"}):
            self.assertEqual(default_base("RNEConverter").as_posix(), "C:/Users/u/RNEConverter")

    def test_migrate_legacy_copies_credentials_and_logs_once(self):
        import os
        import tempfile
        from pathlib import Path
        from unittest import mock
        from app.paths import AppPaths
        with tempfile.TemporaryDirectory() as d:
            old = Path(d) / "AppData" / "RNEConverter"
            (old / "config").mkdir(parents=True)
            (old / "config" / "credentials.json").write_text('{"id": "a", "pass": "b"}', encoding="utf-8")
            (old / "logs" / "runs" / "202610").mkdir(parents=True)
            (old / "logs" / "runs" / "202610" / "x.json").write_text("{}", encoding="utf-8")
            with mock.patch.dict(os.environ, {"LOCALAPPDATA": str(Path(d) / "AppData")}):
                paths = AppPaths("RNEConverter", Path(d) / "home" / "RNEConverter").ensure()
                self.assertEqual(paths.migrate_legacy(), ["認証情報", "ログ・実行記録", "控え"][:2])
                self.assertTrue((paths.config / "credentials.json").is_file())
                # 以前のログは前の置き場所（logs の直下）へ写すだけ。今のログは logs\rneconverter\ に書く
                self.assertTrue((paths.logs_legacy / "runs" / "202610" / "x.json").is_file())
                self.assertEqual(paths.logs, paths.base / "logs" / "rneconverter")
                self.assertEqual(paths.migrate_legacy(), [])          # 2 回目は何もしない
