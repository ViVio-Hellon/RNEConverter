"""デスクトップ版の入口（標準入出力。ポートを使わない）と、ブラウザ版との排他の試験。

exe（Rust）の代わりに、この試験が Python を子として起動し、同じやりとりの形で要求を渡す。
**ソケットを作ると落ちるようにして**起動し、画面・実行・終了が通ること（= ポートを使っていないこと）を確かめる。
"""
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

from app import instance, locking
from app.paths import AppPaths

ROOT = Path(__file__).resolve().parent.parent
FIXTURE = Path(__file__).parent / "fixtures" / "SAMPLE.tsv"

# ソケットを作ったら落とす（ポートで待ち受けない・どこにもつながないことの確かめ）
NO_SOCKET = r"""
import runpy, socket, sys
class _NoSocket(socket.socket):
    def __init__(self, *a, **k):
        raise OSError("この試験ではソケットを作ってはいけません")
socket.socket = _NoSocket
socket.create_connection = lambda *a, **k: (_ for _ in ()).throw(OSError("ソケット禁止"))
sys.argv = [sys.argv[1], "--bridge"]
runpy.run_path(sys.argv[0], run_name="__main__")
"""


class Exe:
    """exe の代わり。Python を起動し、要求を渡して応答を待つ。"""

    def __init__(self, home: Path, token: str = "tok-test", exe_pid: str = "0") -> None:
        env = dict(os.environ, RNE_CONVERTER_HOME=str(home), RNE_APP_TOKEN=token, RNE_EXE_PID=exe_pid,
                   PYTHONIOENCODING="utf-8", LOCALAPPDATA=str(home / "lad"))
        self.p = subprocess.Popen([sys.executable, "-X", "utf8", "-c", NO_SOCKET, str(ROOT / "start_app.py")],
                                  cwd=str(ROOT), env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE)
        self.token = token
        self.events = []
        self.replies = {}
        self.cv = threading.Condition()
        self.stderr = b""
        threading.Thread(target=self._read, daemon=True).start()
        threading.Thread(target=self._err, daemon=True).start()
        self.next = 1

    def _err(self):
        for line in self.p.stderr:
            self.stderr += line

    def _read(self):
        while True:
            line = self.p.stdout.readline()
            if not line:
                break
            head = json.loads(line)
            body = self.p.stdout.read(head["len"]) if head.get("len") else b""
            with self.cv:
                if "event" in head:
                    self.events.append(head)
                    if head["event"] == "quit":   # exe と同じ: 「終了してよい」で標準入力を閉じる
                        try:
                            self.p.stdin.close()
                        except OSError:
                            pass
                else:
                    self.replies[head["id"]] = (head, body)
                self.cv.notify_all()

    def wait_event(self, name, timeout=30):
        with self.cv:
            ok = self.cv.wait_for(lambda: any(e["event"] == name for e in self.events), timeout)
        if not ok:
            raise AssertionError(f"{name} が来ない: {self.events}\n{self.stderr.decode('utf-8', 'replace')[-3000:]}")
        return next(e for e in self.events if e["event"] == name)

    def call(self, method, path, body=None, token=True, host="app.localhost", timeout=30):
        i = self.next
        self.next += 1
        raw = b"" if body is None else json.dumps(body).encode("utf-8")
        hdr = [["Host", host], ["Content-Type", "application/json"]]
        if token:
            hdr.append(["X-App-Token", self.token])
        path, _, query = path.partition("?")
        head = {"id": i, "method": method, "path": path, "query": query, "headers": hdr, "len": len(raw)}
        self.p.stdin.write(json.dumps(head).encode("utf-8") + b"\n" + raw)
        self.p.stdin.flush()
        with self.cv:
            ok = self.cv.wait_for(lambda: i in self.replies, timeout)
        if not ok:
            raise AssertionError(f"応答が来ない: {path}\n{self.stderr.decode('utf-8', 'replace')[-3000:]}")
        head, data = self.replies.pop(i)
        ctype = dict((k.lower(), v) for k, v in head["headers"]).get("content-type", "")
        return head["status"], (json.loads(data) if "json" in ctype else data)

    def close(self, timeout=30):
        try:
            self.p.stdin.close()
        except OSError:
            pass
        rc = self.p.wait(timeout=timeout)
        self.p.stdout.close()
        self.p.stderr.close()
        return rc


def _setup_home(base: Path) -> Path:
    """データの場所に、試験用の設定（TSV を読む方式）と RNE 一覧を置く。"""
    home = base / "home"
    rne = base / "rne"
    share = base / "share"
    for d in (home / "config", rne, share):
        d.mkdir(parents=True, exist_ok=True)
    (rne / "A.tsv").write_bytes(FIXTURE.read_bytes())
    (rne / "A.RNE").write_text("x", encoding="utf-8")
    (home / "config" / "settings.json").write_text(json.dumps({
        "extract": {"mode": "tsv_dir", "rne_dir": str(rne), "tsv_dir": str(rne)},
        "output": {"save_dir": str(share), "replace_wait_sec": 0},
        "log": {"dir": str(base / "logs")}}, ensure_ascii=False), encoding="utf-8")
    (home / "config" / "rne_list.json").write_text(json.dumps(
        [{"enabled": True, "rne": "A.RNE", "output": "A", "key_columns": ["引当番号"]}], ensure_ascii=False),
        encoding="utf-8")
    return home


class BridgeTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.base = Path(self.tmp.name)
        self.home = _setup_home(self.base)
        self.exe = Exe(self.home)
        self.exe.wait_event("started")

    def tearDown(self):
        self.exe.close()
        self.tmp.cleanup()

    def test_page_api_run_and_shutdown_without_any_socket(self):
        code, html = self.exe.call("GET", "/", token=False)
        self.assertEqual(code, 200)
        self.assertIn(b'name="app-mode" content="desktop"', html)
        self.assertIn(b'content="tok-test"', html)            # exe が渡した合言葉が画面に入る
        code, h = self.exe.call("GET", "/api/health", token=False)
        self.assertEqual((code, h["mode"]), (200, "desktop"))
        code, css = self.exe.call("GET", "/app.css", token=False)
        self.assertEqual(code, 200)

        # 実行 → 進み具合 → できあがり（ブラウザ版と同じ処理）
        code, r = self.exe.call("POST", "/api/run", {})
        self.assertEqual(code, 202, r)
        t0 = time.time()
        while time.time() - t0 < 60:
            code, s = self.exe.call("GET", "/api/status?since=0")
            if not s.get("running") and s.get("finished"):
                break
            time.sleep(0.3)
        self.assertEqual(s.get("rc"), 0, s)
        self.assertTrue((self.base / "share" / "A.sqlite3").is_file())

        # 画面の「終了」 → quit → exe が閉じる → Python も終わる
        code, r = self.exe.call("POST", "/api/shutdown", {})
        self.assertEqual(code, 200)
        self.exe.wait_event("quit")
        self.assertEqual(self.exe.close(), 0)
        self.assertNotIn("ソケット", self.exe.stderr.decode("utf-8", "replace"))

    def test_guards_still_work(self):
        self.assertEqual(self.exe.call("GET", "/api/status", token=False)[0], 403)        # 合言葉が無い
        self.assertEqual(self.exe.call("GET", "/", host="evil.example")[0], 403)           # よその宛先
        self.assertEqual(self.exe.call("GET", "/api/nothing")[0], 404)

    def test_closing_the_window_ends_python(self):
        self.assertEqual(self.exe.close(), 0)                      # 標準入力が閉じた = 窓が閉じた

    def test_shutdown_while_running_asks_first(self):
        code, r = self.exe.call("POST", "/api/run", {})
        self.assertEqual(code, 202)
        code, r = self.exe.call("POST", "/api/shutdown", {})
        if code == 409:                                            # まだ実行中: 窓の × で確認を出すための答え
            self.assertIn("message", r)
            code, r = self.exe.call("POST", "/api/shutdown", {"force": True})
        self.assertEqual(code, 200)
        self.exe.wait_event("quit")

    def test_stop_bat_stops_the_desktop_version(self):
        # exe が書く印の代わり（この試験では Python 自身を「窓」とみなす）
        pid = self.exe.p.pid
        runtime = self.home / "runtime"
        (runtime / instance.INFO_NAME).write_text(json.dumps(
            {"kind": "desktop", "pid": pid, "started": locking.process_started(pid)}), encoding="utf-8")
        from app.web import server
        rc = server.stop_running(AppPaths("RNEConverter", self.home), "RNEConverter")
        self.assertEqual(rc, 0)
        self.assertTrue(any(e["event"] == "quit" for e in self.exe.events))


class ExclusionTest(unittest.TestCase):
    """ブラウザ版とデスクトップ版は同時に動かない（後から開いた方が起動しない）。"""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        # 片付けは最後に（錠を握る子プロセスを止めてから消す。Windows は握られたファイルを消せない）
        self.addCleanup(self.tmp.cleanup)
        self.runtime = Path(self.tmp.name) / "runtime"
        self.runtime.mkdir()

    def _hold_as_desktop(self):
        """別プロセスが instance.lock を握り、デスクトップ版の印を書く（exe の代わり）。"""
        code = ("import sys, time; sys.path.insert(0, sys.argv[2]); from pathlib import Path; from app import instance;"
                "l = instance.InstanceLock(Path(sys.argv[1])); assert l.acquire('desktop'); print('held', flush=True);"
                "time.sleep(60)")
        p = subprocess.Popen([sys.executable, "-c", code, str(self.runtime), str(ROOT)], stdout=subprocess.PIPE)
        self.assertEqual(p.stdout.readline().strip(), b"held")
        self.addCleanup(lambda: (p.kill(), p.wait(), p.stdout.close()))
        return p

    def test_lock_is_exclusive_and_released_with_the_process(self):
        p = self._hold_as_desktop()
        self.assertFalse(instance.InstanceLock(self.runtime).acquire("browser"))
        self.assertEqual(instance.holder(self.runtime)["kind"], "desktop")
        p.kill()
        p.wait()
        p.stdout.close()
        mine = instance.InstanceLock(self.runtime)
        self.assertTrue(mine.acquire("browser"))                    # 落ちたら OS が外す（片付け不要）
        self.assertEqual(instance.holder(self.runtime)["kind"], "browser")
        mine.release()
        self.assertIsNone(instance.holder(self.runtime))

    def test_browser_does_not_start_while_desktop_runs(self):
        from app.web import server
        base = Path(self.tmp.name)
        paths = AppPaths("RNEExTest", base)
        paths.ensure()
        self.runtime = paths.runtime
        self._hold_as_desktop()
        rc = server._serve(base, paths, "RNEExTest", False, 0, None, None)
        self.assertEqual(rc, 5)
        state = (paths.runtime / "boot_state.js").read_text(encoding="utf-8")
        self.assertIn("デスクトップ版の RNE Converter が動いています", state)
        self.assertFalse((paths.runtime / "web.lock").exists())     # サーバーは立てていない

    def test_stop_request_is_for_this_window_only(self):
        instance.request_stop(self.runtime, 1234)
        self.assertFalse(instance.take_stop_request(self.runtime, 999))   # 別の窓あて（捨てる）
        instance.request_stop(self.runtime, 1234)
        self.assertTrue(instance.take_stop_request(self.runtime, 1234))
        self.assertFalse(instance.take_stop_request(self.runtime, 1234))  # 1 回だけ


if __name__ == "__main__":
    unittest.main()
