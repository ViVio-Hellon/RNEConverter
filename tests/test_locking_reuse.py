"""ロックの PID が使い回された時（PC の再起動・強制終了の後）と、応答しない前回の画面の片付け。"""
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from datetime import datetime, timedelta
from pathlib import Path
from unittest import mock

from app import locking
from app.paths import AppPaths


class PidReuseTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def write(self, payload):
        (self.dir / "web.lock").write_text(json.dumps(payload), encoding="utf-8")

    def test_new_lock_records_start_time(self):
        with locking.LocalLock(self.dir, name="web.lock"):
            info = json.loads((self.dir / "web.lock").read_text(encoding="utf-8"))
        self.assertEqual(info["pid"], os.getpid())
        self.assertAlmostEqual(info["started"], locking.process_started(os.getpid()), delta=1)

    def test_reused_pid_is_reclaimed(self):
        # 生きている別のプロセスの PID だが、起動時刻が違う → 使い回し。ロックは取れる
        me = locking.process_started(os.getpid())
        self.write({"pid": os.getpid(), "time": "2026-11-01T09:00:00", "started": me - 3600})
        with self.assertLogs("app.locking", "WARNING") as cm, locking.LocalLock(self.dir, name="web.lock") as lk:
            self.assertTrue(lk.acquired)
        self.assertTrue(any("別のプログラムが使っています" in l for l in cm.output))

    def test_same_process_is_held(self):
        self.write({"pid": os.getpid(), "time": "x", "started": locking.process_started(os.getpid())})
        with self.assertRaises(locking.LockHeld):
            locking.LocalLock(self.dir, name="web.lock").__enter__()

    def test_old_lock_without_start_time(self):
        me = locking.process_started(os.getpid())
        before = datetime.fromtimestamp(me - 600).isoformat(timespec="seconds")   # このプロセスより前に書かれたロック
        after = datetime.fromtimestamp(me + 5).isoformat(timespec="seconds")
        self.assertFalse(locking.same_process({"pid": os.getpid(), "time": before}))   # 後から起動した = 書いた本人ではない
        self.assertTrue(locking.same_process({"pid": os.getpid(), "time": after}))
        self.assertFalse(locking.same_process({"pid": 0}))


class UnresponsiveServerTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.paths = AppPaths("RNELockTest", Path(self.tmp.name) / "home").ensure()

    def tearDown(self):
        self.tmp.cleanup()

    def test_hung_server_is_ended_and_records_removed(self):
        from app.web import server
        # 応答しない「前回の画面」の代わり: 眠るだけのプロセス
        proc = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        try:
            time.sleep(0.3)
            (self.paths.runtime / "web.lock").write_text(json.dumps(
                {"pid": proc.pid, "time": datetime.now().isoformat(timespec="seconds"),
                 "started": locking.process_started(proc.pid)}), encoding="utf-8")
            (self.paths.runtime / "server.json").write_text(json.dumps({"url": "http://127.0.0.1:9/"}), encoding="utf-8")
            rc = server.stop_running(self.paths, "RNELockTest")
            self.assertEqual(rc, 0)
            proc.wait(timeout=5)
            self.assertIsNotNone(proc.returncode)                              # 終わらせた
            self.assertFalse((self.paths.runtime / "web.lock").exists())
            self.assertFalse((self.paths.runtime / "server.json").exists())
        finally:
            if proc.poll() is None:
                proc.kill()

    def test_records_of_a_dead_server_are_removed_without_killing(self):
        from app.web import server
        (self.paths.runtime / "web.lock").write_text(json.dumps({"pid": 999999, "time": "2026-11-01T09:00:00"}), encoding="utf-8")
        (self.paths.runtime / "server.json").write_text(json.dumps({"url": "http://127.0.0.1:9/"}), encoding="utf-8")
        with mock.patch.object(server, "kill_pid", side_effect=AssertionError("終わらせてはいけない")):
            self.assertEqual(server.stop_running(self.paths, "RNELockTest"), 0)
        self.assertFalse((self.paths.runtime / "web.lock").exists())

    def test_second_launch_replaces_hung_server(self):
        from app.web import server
        proc = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        try:
            time.sleep(0.3)
            (self.paths.runtime / "web.lock").write_text(json.dumps(
                {"pid": proc.pid, "time": datetime.now().isoformat(timespec="seconds"),
                 "started": locking.process_started(proc.pid)}), encoding="utf-8")
            (self.paths.runtime / "server.json").write_text(json.dumps({"url": "http://127.0.0.1:9/"}), encoding="utf-8")
            calls = []
            real = server._serve_inner

            def fake_serve(*a, **k):
                if k.get("replaced"):
                    calls.append("restart")
                    return 0
                return real(*a, **k)

            with mock.patch.object(server, "_serve_inner", fake_serve), mock.patch.object(server.time, "sleep", lambda s: None):
                rc = real(Path(self.tmp.name), self.paths, "RNELockTest", False, 0, None, None)
            self.assertEqual((rc, calls), (0, ["restart"]))
            proc.wait(timeout=5)
            self.assertFalse((self.paths.runtime / "web.lock").exists())
        finally:
            if proc.poll() is None:
                proc.kill()


if __name__ == "__main__":
    unittest.main()
