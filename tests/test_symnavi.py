"""SymNavi 抽出の Python 側（VBScript は偽物に差し替える）。"""
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from app.config import CscriptConfig, SymNaviConfig
from app.extract import dde, symnavi
from app.extract.symnavi import ExtractError, SymNaviExtractor


class FakeRunner:
    """symnavi_dde.vbs / xls_to_tsv.vbs の代わり。lines を順に流し、mode に応じて結果を作る。"""

    def __init__(self, lines, mode="file"):
        self.lines, self.mode, self.calls = lines, mode, []
        self.cfg = CscriptConfig()

    def run(self, script, args, on_line=None):
        self.calls.append((script.name, list(args)))
        if script.name == "symnavi_dde.vbs":
            for line in self.lines:
                if on_line:
                    on_line(line)
            if self.mode == "timeout":
                raise ExtractError("VBScript が失敗しました (symnavi_dde.vbs rc=6): output missing")
            Path(args[3]).write_bytes(b"xls")
            return "ok"
        Path(args[2]).write_text("a\tb\n1\t2\n", encoding="utf-8")
        return "rows=1"


class SymNaviExtractTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        self.rne = self.dir / "【生産】引当仕掛.RNE"
        self.rne.write_text("x", encoding="utf-8")
        self.work = self.dir / "work_folder_with_a_long_name"
        self.patches = [mock.patch.object(SymNaviExtractor, "_start", lambda s: None),
                        mock.patch.object(SymNaviExtractor, "_stop", lambda s, p: None),
                        mock.patch.object(symnavi.time, "sleep", lambda s: None)]
        for p in self.patches:
            p.start()

    def tearDown(self):
        for p in self.patches:
            p.stop()
        self.tmp.cleanup()

    def extract(self, runner, dde_client="excel", fake=None, **cfg):
        ex = SymNaviExtractor(SymNaviConfig(dde_client=dde_client, **cfg), {"id": "u", "pass": "p"}, runner)
        if fake is not None:
            ex.dde_factory = lambda: fake
        calls = []
        tsv = ex.extract(self.rne, "SIKAHIKI", self.work, progress=lambda f, t: calls.append((f, t)))
        return tsv, calls

    def test_progress_in_japanese_and_short_save_path(self):
        lines = ["connect wait sec=1", "connect ok channel=1 sec=2", "cmd open ok", "cmd save ok",
                 "wait sec=5 limit=300 file=-1 own_books=0 other_books=0",
                 "wait sec=60 limit=300 file=-1 own_books=0 other_books=0",
                 "found workbook Book1 in own Excel -> saved", "output ok via=own-excel: x (10 bytes)"]
        runner = FakeRunner(lines)
        tsv, calls = self.extract(runner)
        self.assertTrue(tsv.exists())
        dde_args = runner.calls[0][1]
        self.assertEqual(Path(dde_args[3]).name, "SIKAHIKI.xls")          # 短い名前
        self.assertEqual(dde_args[6], "Page1")                            # シート名を渡す
        texts = [t for _, t in calls]
        self.assertIn("SymNavi に接続しました", texts)
        self.assertIn("SymNavi の結果を待っています（5 秒 / 上限 300 秒）", texts)
        slow = [x for x in texts if x.startswith("SymNavi の結果を待っています（60 秒")]
        self.assertEqual(len(slow), 1)
        self.assertIn("通常より時間がかかっています", slow[0])         # 60 秒を過ぎたら案内
        self.assertIn("SymNavi の結果を Excel から受け取りました", texts)
        fracs = [f for f, _ in calls if f is not None]
        self.assertEqual(fracs, sorted(fracs), "進み具合が逆戻りしている")
        self.assertFalse(any("wait sec" in t for t in texts), "英語のまま画面に出ている")

    def test_timeout_message_explains_what_to_check(self):
        runner = FakeRunner(["connect ok channel=1 sec=1", "cmd open ok", "cmd save ok"], mode="timeout")
        with self.assertRaises(ExtractError) as cm:
            self.extract(runner)
        msg = str(cm.exception)
        self.assertIn("届きませんでした", msg)
        self.assertIn("保存完了待ち秒数", msg)
        self.assertIn("【生産】引当仕掛.RNE", msg)


import time as _time  # noqa: E402

_sleep = _time.sleep


class FakeDde:
    """Windows の DDE の代わり。connect_fail 回は接続に失敗し、save_results の順に保存の結果を返す。"""

    def __init__(self, xls_writer=None, connect_fail=0, save_results=((True, dde.DDE_FACK, 0),),
                 open_results=((True, dde.DDE_FACK, 0),)):
        self.connect_fail = connect_fail
        self.save_results = list(save_results)
        self.open_results = list(open_results)
        self.commands = []
        self.xls_writer = xls_writer
        self.closed = False

    def connect(self, service, topic):
        self.service = (service, topic)
        if self.connect_fail > 0:
            self.connect_fail -= 1
            return False
        return True

    def last_error(self):
        return 0x400A

    def execute(self, command, timeout_ms):
        self.commands.append(command)
        if command.startswith("[Save("):
            r = self.save_results.pop(0) if len(self.save_results) > 1 else self.save_results[0]
            if r[0] and self.xls_writer:
                self.xls_writer(command)
            return r
        if command.startswith("[Open("):
            return self.open_results.pop(0) if len(self.open_results) > 1 else self.open_results[0]
        return True, dde.DDE_FACK, 0

    def pump(self, seconds):
        _sleep(min(seconds, 0.02))

    def close(self):
        self.closed = True


class DirectDdeTest(SymNaviExtractTest):
    """連携方式「直接」: Excel も symnavi_dde.vbs も使わない。"""

    @staticmethod
    def writer(command):
        path = command.split('"')[1]
        Path(path).write_bytes(b"x" * 100)

    def test_direct_flow_without_excel(self):
        runner = FakeRunner([])
        fake = FakeDde(self.writer, connect_fail=2)
        tsv, calls = self.extract(runner, dde_client="python", fake=fake)
        self.assertTrue(tsv.exists())
        self.assertEqual([c[0] for c in runner.calls], ["xls_to_tsv.vbs"])      # Excel を使う VBScript は呼ばない
        self.assertEqual(fake.service, ("SymNavi", "Macro"))
        self.assertTrue(fake.commands[0].startswith('[Open("') and "【生産】引当仕掛.RNE" in fake.commands[0])
        self.assertRegex(fake.commands[1], r'^\[Save\(".*SIKAHIKI\.xls", "BIFF"\)\]$')
        self.assertEqual(fake.commands[-1], "[Close()]")
        self.assertTrue(fake.closed)
        texts = [t for _, t in calls]
        self.assertIn("SymNavi のログインを待っています（0 秒）", texts)
        self.assertIn("SymNavi に接続しました", texts)

    def test_busy_is_retried(self):
        fake = FakeDde(self.writer, save_results=[(False, 0, dde.BUSY), (False, 0, dde.BUSY), (True, dde.DDE_FACK, 0)])
        with self.assertLogs("app.extract.symnavi", "INFO") as cm:
            tsv, _ = self.extract(FakeRunner([]), dde_client="python", fake=fake)
        self.assertTrue(tsv.exists())
        self.assertEqual(sum(1 for c in fake.commands if c.startswith("[Save(")), 3)
        self.assertTrue(any("cmd save busy" in l for l in cm.output))
        self.assertTrue(any("cmd save ok" in l and "tries=3" in l for l in cm.output))

    def test_not_processed_is_retried_then_reported(self):
        fake = FakeDde(self.writer, save_results=[(False, 0, dde.NOTPROCESSED)])
        with self.assertRaises(ExtractError) as cm:
            self.extract(FakeRunner([]), dde_client="python", fake=fake, startup_wait_sec=1)
        self.assertEqual(cm.exception.code, "SYM-004")
        self.assertIn("NOTPROCESSED", str(cm.exception))
        self.assertGreater(sum(1 for c in fake.commands if c.startswith("[Save(")), 1)   # 送り直した
        self.assertEqual(fake.commands[-1], "[Close()]")

    def test_open_refused_while_starting_then_accepted(self):
        # 実機: 起動直後（ログイン中とみられる）は開く命令を NOTPROCESSED で断る
        refused = (False, 0, dde.NOTPROCESSED)
        fake = FakeDde(self.writer, open_results=[refused, refused, (True, dde.DDE_FACK, 0)])
        with self.assertLogs("app.extract.symnavi", "INFO") as cm:
            tsv, calls = self.extract(FakeRunner([]), dde_client="python", fake=fake, startup_wait_sec=30)
        self.assertTrue(tsv.exists())
        self.assertEqual(sum(1 for c in fake.commands if c.startswith("[Open(")), 3)
        self.assertTrue(any("cmd open notprocessed tries=1" in l for l in cm.output))
        self.assertTrue(any("cmd open ok" in l and "tries=3" in l for l in cm.output))
        self.assertTrue(any(t.startswith("SymNavi の準備ができるのを待っています") for _, t in calls))

    def test_open_never_accepted(self):
        fake = FakeDde(self.writer, open_results=[(False, 0, dde.NOTPROCESSED)])
        with self.assertRaises(ExtractError) as cm:
            self.extract(FakeRunner([]), dde_client="python", fake=fake, startup_wait_sec=1)
        self.assertEqual(cm.exception.code, "SYM-003")
        self.assertIn("送り直しても", str(cm.exception))

    def test_no_file_times_out_with_guidance(self):
        fake = FakeDde(None)   # 受け付けたがファイルを作らない（実機で起きたこと）
        with self.assertRaises(ExtractError) as cm:
            self.extract(FakeRunner([]), dde_client="python", fake=fake, dde_timeout_sec=1)
        self.assertEqual(cm.exception.code, "SYM-004")
        self.assertIn("届きませんでした", str(cm.exception))

    def test_connect_failure(self):
        fake = FakeDde(None, connect_fail=10_000)
        with self.assertRaises(ExtractError) as cm:
            self.extract(FakeRunner([]), dde_client="python", fake=fake, startup_wait_sec=0)
        self.assertEqual(cm.exception.code, "SYM-002")


if __name__ == "__main__":
    unittest.main()
