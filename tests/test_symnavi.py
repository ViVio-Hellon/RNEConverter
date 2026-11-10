"""SymNavi 抽出の Python 側（VBScript は偽物に差し替える）。"""
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from app.config import CscriptConfig, SymNaviConfig
from app.extract import dde, symnavi
from app.extract.symnavi import ExtractError, SymNaviExtractor

# この試験は SymNavi・DDE・窓・クリップボードを偽物で置き換える。Windows で流しても本物の窓の見張りや
# クリップボード・taskkill に触れないよう、Linux と同じ道を通す（本物を使う試験は個別に available を True にする）
_AS_LINUX = []


class _SysAsLinux:
    platform = "linux"

    def __getattr__(self, name):
        import sys as _real_sys
        return getattr(_real_sys, name)


def setUpModule():
    from app.extract import clipboard, naviapi, winwatch
    _AS_LINUX[:] = [mock.patch.object(winwatch, "available", lambda: False),
                    mock.patch.object(clipboard, "available", lambda: False)]
    for mod in (symnavi, dde, naviapi):
        _AS_LINUX.append(mock.patch.object(mod, "sys", _SysAsLinux()))
    for x in _AS_LINUX:
        x.start()


def tearDownModule():
    for x in _AS_LINUX:
        x.stop()

XLS_FIXTURE = Path(__file__).parent / "fixtures" / "symnavi_page1.xls"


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
            Path(args[3]).write_bytes(XLS_FIXTURE.read_bytes())   # SymNavi が保存する Excel 97-2003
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
        try:
            tsv = ex.extract(self.rne, "SIKAHIKI", self.work, progress=lambda f, t: calls.append((f, t)))
        finally:
            ex.close_session()   # 実行の最後（run_job）と同じく閉じる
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

    @staticmethod
    def text_writer(command):
        path = command.split('"')[1]
        Path(path).write_bytes("ﾛｯﾄ番号\t数量\r\nL3283B0\t12\r\n0012\t\r\n".encode("cp932"))

    def test_direct_flow_without_excel(self):
        runner = FakeRunner([])
        fake = FakeDde(self.text_writer, connect_fail=2)
        tsv, calls = self.extract(runner, dde_client="python", fake=fake)
        self.assertTrue(tsv.exists())
        self.assertEqual(runner.calls, [])        # 既定（タブ区切りテキスト）では VBScript も ACE も使わない
        self.assertEqual(tsv.read_text(encoding="utf-8").splitlines(), ["ﾛｯﾄ番号\t数量", "L3283B0\t12", "0012\t"])
        self.assertEqual(fake.service, ("SymNavi", "Macro"))
        self.assertTrue(fake.commands[0].startswith('[Open("') and "【生産】引当仕掛.RNE" in fake.commands[0])
        self.assertRegex(fake.commands[1], r'^\[Save\(".*SIKAHIKI\.xls", "BIFF"\)\]$')   # 既定は旧 VBA と同じ形式
        self.assertEqual(fake.commands[-1], "[Close()]")
        self.assertTrue(fake.closed)
        texts = [t for _, t in calls]
        self.assertIn("SymNavi のログインを待っています（0 秒）", texts)
        self.assertIn("SymNavi に接続しました", texts)

    def test_symnavi_saves_outside_appdata(self):
        fake = FakeDde(self.text_writer)
        save_dir = self.dir / "toolroot" / "work"
        self.extract(FakeRunner([]), dde_client="python", fake=fake, save_dir=str(save_dir))
        save = next(c for c in fake.commands if c.startswith("[Save("))
        self.assertIn(str(save_dir / "SIKAHIKI.xls"), save)                 # 作業フォルダ（AppData）ではない
        self.assertFalse((save_dir / "SIKAHIKI.xls").exists())              # 読んだら消す

    def test_store_python_is_detected(self):
        from app.web import checks
        exe = r"C:\Users\u\AppData\Local\Microsoft\WindowsApps\PythonSoftwareFoundation.Python.3.12_qbz5n2kfra8p0\python.exe"
        with mock.patch.object(checks.sys, "platform", "win32"), mock.patch.object(checks.sys, "executable", exe), \
             mock.patch.dict("os.environ", {"LOCALAPPDATA": r"C:\Users\u\AppData\Local"}):
            got = checks.store_python_redirect()
        self.assertIn("Packages", got)
        self.assertIn("PythonSoftwareFoundation.Python.3.12_qbz5n2kfra8p0", got)

    def test_xls_is_read_in_python_whatever_was_asked(self):
        # 実機: TXT を指定しても SymNavi は Excel 97-2003 で保存した → 中身を見て Python で読む（ACE は使わない）
        runner = FakeRunner([])

        def xls_writer(command):
            Path(command.split('"')[1]).write_bytes(XLS_FIXTURE.read_bytes())

        fake = FakeDde(xls_writer)
        tsv, _ = self.extract(runner, dde_client="python", fake=fake, save_format="TXT")
        self.assertEqual(runner.calls, [])
        lines = tsv.read_text(encoding="utf-8").splitlines()
        self.assertEqual(lines[0].split("\t")[:3], ["ﾛｯﾄ番号", "引当番号", "数量"])
        self.assertEqual(lines[1].split("\t")[:5], ["L000001", "00000001", "1", "1.25", "2026-10-21 08:30:01"])
        self.assertEqual(len(lines), 502)

    def test_save_error_switches_to_excel_like_old_vba(self):
        # 実機: 直接の保存で「集計値を…に保存できませんでした」→ 旧 VBA と同じ Excel 経由で自動でやり直す
        runner = FakeRunner(["connect ok channel=1 sec=1", "cmd open ok", "cmd save ok", "output ok via=file: x (3 bytes)"])
        ex = SymNaviExtractor(SymNaviConfig(), {"id": "u", "pass": "p"}, runner)
        holder = {}
        real_direct = ex._dde_direct

        def direct(rne_path, xls, report, dialog, proc, watcher, fmt, **kw):
            holder["dialog"] = dialog
            return real_direct(rne_path, xls, report, dialog, proc, watcher, fmt, **kw)

        # SymNavi が保存の命令に「保存できませんでした」の小窓を出す
        fake = FakeDde(lambda c: holder["dialog"].__setitem__("error", "集計値を「x」に保存できませんでした。"))
        ex.dde_factory = lambda: fake
        ex._dde_direct = direct
        with self.assertLogs("app.extract.symnavi", "INFO") as cm:
            tsv = ex.extract(self.rne, "SIKAHIKI", self.work, progress=lambda f, t: None)
        self.assertTrue(tsv.exists())
        self.assertEqual([c[0] for c in runner.calls], ["symnavi_dde.vbs"])   # xls は Python で読む
        self.assertEqual(Path(runner.calls[0][1][3]).suffix, ".xls")
        self.assertTrue(any("Excel 経由に切り替えます" in l for l in cm.output))
        # 次の RNE は最初から Excel 経由（直接で小窓を出させない）
        runner.calls.clear()
        ex.extract(self.rne, "SIKALOT", self.work, progress=lambda f, t: None)
        self.assertEqual([c[0] for c in runner.calls], ["symnavi_dde.vbs"])

    def test_save_error_without_fallback_reports(self):
        ex = SymNaviExtractor(SymNaviConfig(dde_timeout_sec=5), {"id": "u", "pass": "p"}, FakeRunner([]))
        dialog = {"text": "", "error": ""}
        fake = FakeDde(lambda c: dialog.__setitem__("error", "集計値を「x」に保存できませんでした。"))
        ex.dde_factory = lambda: fake
        with self.assertRaises(ExtractError) as cm:
            ex._dde_direct(self.rne, self.dir / "SIKAHIKI.txt", lambda f, t: None, dialog, None, None, "TXT")
        self.assertEqual(cm.exception.code, "SYM-006")
        self.assertEqual(sum(1 for c in fake.commands if c.startswith("[Save(")), 1)   # 小窓を何度も出させない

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
        with mock.patch.object(SymNaviExtractor, "NOT_ACCEPTED_GRACE_SEC", 0), self.assertRaises(ExtractError) as cm:
            self.extract(FakeRunner([]), dde_client="python", fake=fake, startup_wait_sec=1, excel_fallback=False)
        self.assertEqual(cm.exception.code, "SYM-006")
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


class SessionTest(SymNaviExtractTest):
    """SymNavi を 1 回だけ起動して、すべての RNE を続けて処理する。"""

    def setUp(self):
        super().setUp()
        self.starts, self.stops = [], []
        self.patches += [mock.patch.object(SymNaviExtractor, "_start", lambda s: self.starts.append(1)),
                         mock.patch.object(SymNaviExtractor, "_stop", lambda s, p: self.stops.append(1))]
        for p in self.patches[-2:]:
            p.start()

    def make(self, fakes, **cfg):
        ex = SymNaviExtractor(SymNaviConfig(dde_client="python", **cfg), {"id": "u", "pass": "p"}, FakeRunner([]))
        made = []

        def factory():
            made.append(fakes[len(made)])
            return made[-1]

        ex.dde_factory = factory
        return ex, made

    def run3(self, ex):
        return [ex.extract(self.rne, tag, self.work, progress=lambda f, t: None) for tag in ("SIKAHIKI", "SIKALOT", "SIKAODR")]

    def test_one_start_for_all_rne(self):
        fake = FakeDde(DirectDdeTest.writer)
        ex, made = self.make([fake])
        with self.assertLogs("app.extract.symnavi", "INFO") as cm:
            tsvs = self.run3(ex)
            self.assertEqual(self.stops, [])            # 処理の間は閉じない
            ex.close_session()
        self.assertTrue(all(t.exists() for t in tsvs))
        self.assertEqual(len(self.starts), 1)            # 起動は 1 回
        self.assertEqual(len(made), 1)                   # DDE の接続も 1 回
        self.assertEqual([c.split("(")[0] for c in fake.commands], ["[Open", "[Save", "[Close", "[Open", "[Save", "[Close",
                                                                   "[Open", "[Save", "[Close"])
        self.assertTrue(fake.closed)
        self.assertEqual(len(self.stops), 1)             # 最後に 1 回だけ閉じる
        self.assertTrue(any("続けて使います（2 本目" in l for l in cm.output))
        self.assertTrue(any("3 本を 1 回の起動で処理" in l for l in cm.output))
        self.assertTrue(any("connect reuse n=2" in l for l in cm.output))
        self.assertTrue(any("connect reuse n=3" in l for l in cm.output))
        first = next(l for l in cm.output if "抽出の内訳 SIKAHIKI:" in l)
        later = next(l for l in cm.output if "抽出の内訳 SIKALOT:" in l)
        self.assertIn("起動・画面待ち", first)
        self.assertIn("接続・ログイン", first)
        self.assertNotIn("起動・画面待ち", later)           # 2 本目は起動しない
        for part in ("開く", "問い合わせ（処理中）", "保存の指示", "保存の確認", "読込（TSV へ）", "合計"):
            self.assertIn(part, later)

    def test_window_is_minimized_again_after_open(self):
        # SymNavi は 2 本目以降の RNE を開くと画面を元に戻して前に出す → 開いた後に最小化に戻す
        minimized = []

        class P:
            pid = 4321

            @staticmethod
            def poll():
                return None

        fake = FakeDde(DirectDdeTest.writer)
        ex, _ = self.make([fake])
        with mock.patch.object(SymNaviExtractor, "_start", lambda s: P()), \
             mock.patch.object(symnavi.winwatch, "available", lambda: True), \
             mock.patch.object(symnavi.winwatch, "minimize_main", lambda pid: minimized.append(pid) or 1), \
             mock.patch.object(symnavi.winwatch.WindowWatcher, "poll", lambda self: []), \
             mock.patch.object(symnavi.winwatch.WindowWatcher, "start", lambda self: self), \
             mock.patch.object(symnavi.winwatch.WindowWatcher, "wait_symnavi", lambda self, *a, **k: True):
            self.run3(ex)
            ex.close_session()
        self.assertEqual(minimized, [4321] * 6)            # 1 本につき「開いた直後」と「処理中の後」の 2 回
        ex.close_session()                               # 2 回呼んでもよい
        self.assertEqual(len(self.stops), 1)

    def test_off_starts_each_time(self):
        ex, made = self.make([FakeDde(DirectDdeTest.writer) for _ in range(3)], reuse_session=False)
        self.run3(ex)
        self.assertEqual((len(self.starts), len(self.stops), len(made)), (3, 3, 3))

    def test_reused_symnavi_not_answering_is_restarted_once(self):
        # 2 本目で、続けて使った SymNavi が開く命令を断り続ける → 起動し直してやり直す。残りは 1 本ごとに起動
        refused = (False, 0, dde.NOTPROCESSED)
        first = FakeDde(DirectDdeTest.writer, open_results=[(True, dde.DDE_FACK, 0), refused])
        fresh = [FakeDde(DirectDdeTest.writer), FakeDde(DirectDdeTest.writer)]
        ex, made = self.make([first] + fresh, startup_wait_sec=1)
        with self.assertLogs("app.extract.symnavi", "INFO") as cm:
            tsvs = self.run3(ex)
            ex.close_session()
        self.assertTrue(all(t.exists() for t in tsvs))
        self.assertTrue(any("起動し直してやり直します" in l for l in cm.output))
        self.assertEqual(len(self.starts), 3)            # 1 本目 + 2 本目のやり直し + 3 本目（以降は 1 本ごと）
        self.assertEqual(len(self.stops), 3)

    def test_timeout_closes_symnavi_but_next_rne_runs(self):
        stuck = FakeDde(None)                            # 受け付けたが保存しない（固まった）
        ex, made = self.make([stuck, FakeDde(DirectDdeTest.writer)], dde_timeout_sec=1)
        with self.assertRaises(ExtractError) as cm:
            ex.extract(self.rne, "SIKAHIKI", self.work, progress=lambda f, t: None)
        self.assertEqual(cm.exception.code, "SYM-004")
        self.assertEqual(len(self.stops), 1)             # 固まった SymNavi は使い続けない
        tsv = ex.extract(self.rne, "SIKALOT", self.work, progress=lambda f, t: None)
        ex.close_session()
        self.assertTrue(tsv.exists())
        self.assertEqual(len(self.starts), 2)

    def test_save_error_keeps_symnavi(self):
        # 保存できない小窓（SYM-006）は SymNavi 自体は応答しているので、次の RNE も同じ SymNavi で続ける
        holder = {}

        def on_save(command):
            if "SIKAHIKI" in command:   # 1 本目だけ、SymNavi が「保存できませんでした」の小窓を出す
                holder["dialog"]["error"] = "集計値を「x」に保存できませんでした。"
            else:
                DirectDdeTest.writer(command)

        ex, made = self.make([FakeDde(on_save)], excel_fallback=False)
        real = ex._dde_direct

        def direct(rne_path, xls, report, dialog, proc, watcher, fmt, **kw):
            holder["dialog"] = dialog
            return real(rne_path, xls, report, dialog, proc, watcher, fmt, **kw)

        ex._dde_direct = direct
        with self.assertRaises(ExtractError) as cm:
            ex.extract(self.rne, "SIKAHIKI", self.work, progress=lambda f, t: None)
        self.assertEqual(cm.exception.code, "SYM-006")
        tsv = ex.extract(self.rne, "SIKALOT", self.work, progress=lambda f, t: None)
        ex.close_session()
        self.assertTrue(tsv.exists())
        self.assertEqual((len(self.starts), len(self.stops), len(made)), (1, 1, 1))

    def test_connect_failure_releases_dde(self):
        fake = FakeDde(None, connect_fail=10_000)
        ex, _ = self.make([fake], startup_wait_sec=0)
        with self.assertRaises(ExtractError):
            ex.extract(self.rne, "SIKAHIKI", self.work, progress=lambda f, t: None)
        self.assertTrue(fake.closed)
        self.assertEqual(len(self.stops), 1)

    def test_start_failure_is_not_reused(self):
        def bad_start(s):
            self.starts.append(1)
            raise ExtractError("SymNavi が見つかりません", "SYM-001")

        with mock.patch.object(SymNaviExtractor, "_start", bad_start):
            ex, _ = self.make([FakeDde(DirectDdeTest.writer)])
            for _ in range(2):
                with self.assertRaises(ExtractError):
                    ex.extract(self.rne, "SIKAHIKI", self.work, progress=lambda f, t: None)
        self.assertEqual(len(self.starts), 2)            # 起動できなかったものを「起動済み」と扱わない


class FakeClipboard:
    """Windows のクリップボードの代わり。SymNavi の [Copy()] で content が載る。"""

    def __init__(self, content=None, user_text="利用者のメモ", owner=0):
        self.seq, self.user_text, self.owner = 10, user_text, owner
        self.content, self.put = content, []

    def on_copy(self):
        if self.content is not None:
            self.seq += 1

    def patches(self):
        from app.extract import clipboard as cb
        return [mock.patch.object(cb, "available", lambda: True),
                mock.patch.object(cb, "sequence", lambda: self.seq),
                mock.patch.object(cb, "get_text", lambda: self.user_text),
                mock.patch.object(cb, "owner_pid", lambda: self.owner),
                mock.patch.object(cb, "read_table", lambda prefer=("Csv",): ("Csv", self.content, ["Csv", "CF_TEXT"])),
                mock.patch.object(cb, "put_text", lambda t: self.put.append(t))]


class CopyDde(FakeDde):
    def __init__(self, clip, *a, **k):
        super().__init__(*a, **k)
        self.clip = clip

    def execute(self, command, timeout_ms):
        if command == "[Copy()]":
            self.commands.append(command)
            self.clip.on_copy()
            return True, dde.DDE_FACK, 0
        return super().execute(command, timeout_ms)


class ClipboardReceiveTest(SymNaviExtractTest):
    CSV = "ﾛｯﾄ番号,数量,備考\r\nL3283B0,12,\"A, B\"\r\n0012,,\r\n".encode("cp932")

    def run_with(self, clip, receive, writer=DirectDdeTest.writer, **cfg):
        fake = CopyDde(clip, writer)
        ps = clip.patches()
        for x in ps:
            x.start()
        try:
            with self.assertLogs("app.extract.symnavi", "INFO") as cm:
                tsv, _ = self.extract(FakeRunner([]), dde_client="python", fake=fake, receive=receive, **cfg)
        finally:
            for x in ps:
                x.stop()
        return tsv, fake, cm.output

    def test_clipboard_is_used_without_saving(self):
        clip = FakeClipboard(self.CSV)
        tsv, fake, logs = self.run_with(clip, "clipboard")
        self.assertEqual(tsv.read_text(encoding="utf-8").splitlines(), ["ﾛｯﾄ番号\t数量\t備考", "L3283B0\t12\tA, B", "0012\t\t"])
        self.assertEqual([c.split("(")[0] for c in fake.commands], ["[Open", "[Copy", "[Close"])   # 保存させない
        self.assertEqual(clip.put, ["利用者のメモ"])                          # 利用者の文字を戻す
        self.assertTrue(any("コピー（クリップボード）" in l for l in logs))

    def test_someone_else_copied_falls_back_to_file(self):
        clip = FakeClipboard(self.CSV, owner=999)   # SymNavi 以外の持ち主（proc が無い試験では owner は比べない）
        with mock.patch.object(SymNaviExtractor, "_start", lambda s: type("P", (), {"pid": 1, "poll": staticmethod(lambda: None)})()):
            tsv, fake, logs = self.run_with(clip, "clipboard")
        self.assertTrue(any(c.startswith("[Save(") for c in fake.commands))     # ファイルで受け取り直した
        self.assertTrue(any("ファイル（保存）で受け取ります" in l for l in logs))

    def test_nothing_on_clipboard_falls_back(self):
        clip = FakeClipboard(None)
        tsv, fake, logs = self.run_with(clip, "clipboard")
        self.assertTrue(tsv.exists())
        self.assertTrue(any(c.startswith("[Save(") for c in fake.commands))
        self.assertEqual(clip.put, [])                                         # 何も載っていなければ触らない

    def test_compare_records_time_and_differences(self):
        clip = FakeClipboard(self.CSV)

        def xls_writer(command):
            Path(command.split('"')[1]).write_bytes(XLS_FIXTURE.read_bytes())

        tsv, fake, logs = self.run_with(clip, "compare", writer=xls_writer)
        saves = [c for c in fake.commands if c.startswith("[Save(")]
        self.assertEqual(len(saves), 2)
        self.assertRegex(saves[0], r'^\[Save\(".*_cmp\.csv","CSV"\)\]$')        # 空白なしの書き方で CSV を試す
        self.assertIn('", "BIFF")]', saves[1])
        line = next(l for l in logs if "比べる SIKAHIKI" in l)
        self.assertIn("ファイル（xls）", line)
        self.assertIn("クリップボード", line)
        self.assertIn("値のちがい", line)
        self.assertIn("CSV で保存", line)
        self.assertIn("中身は xls（形式の指定は効かない）", line)
        self.assertEqual(len(tsv.read_text(encoding="utf-8").splitlines()), 502)   # 出力はファイル（xls）の方
        self.assertEqual(sorted(p.name for p in tsv.parent.iterdir()), [tsv.name])  # 比べた一時ファイルは消す


class ApiCompareTest(SymNaviExtractTest):
    """受け取り方「拡張 API と比べる」: 先に API で測り、取り出した後に今の方式と比べた行をログに残す。出力は今の方式。"""

    def test_before_run_then_compare_line(self):
        ex = SymNaviExtractor(SymNaviConfig(dde_client="python", receive="api_compare"), {"id": "u", "pass": "p"}, FakeRunner([]))
        fake = FakeDde(DirectDdeTest.text_writer)
        ex.dde_factory = lambda: fake
        seen = {}

        def probe(exe, server, cred, jobs, work, timeout, **kw):
            seen["jobs"] = jobs
            Path(jobs[0]["out"]).write_text("L3283B0\t12\n0012\t\n", encoding="utf-8")
            return {"ok": True, "seconds": 4.2, "ps_version": "5.1", "ptr_size": 4, "language_mode": "FullLanguage",
                    "steps": [{"name": "login", "sec": 0.7, "rc": 0, "err": ""}],
                    "jobs": {"SIKAHIKI": {"ok": True, "sec": {"open": 0.4, "execute": 1.1, "total": 3.0},
                                          "rows_written": 2, "fields": 2}}}

        with mock.patch.object(symnavi.naviapi, "run_probe", probe), self.assertLogs("app.extract.symnavi", "INFO") as cm:
            ex.before_run([("SIKAHIKI", self.rne), ("NONE", None)], self.work)
            tsv = ex.extract(self.rne, "SIKAHIKI", self.work, progress=lambda f, t: None)
            ex.close_session()
        self.assertEqual([j["tag"] for j in seen["jobs"]], ["SIKAHIKI"])          # RNE が無いものは測らない
        self.assertTrue(any("拡張 API の測定: 全体 4.2 秒" in l for l in cm.output))
        line = next(l for l in cm.output if "API と比べる SIKAHIKI" in l)
        self.assertIn("値のちがい そのまま 0 個 → 数の書式をそろえると 0 個", line)
        self.assertEqual(tsv.read_text(encoding="utf-8").splitlines()[0], "ﾛｯﾄ番号\t数量")   # 出力は今の方式
        self.assertFalse(list(self.work.glob("*_api_*.txt")))                     # API の出力は消す

    def test_probe_failure_does_not_stop_the_run(self):
        ex = SymNaviExtractor(SymNaviConfig(dde_client="python", receive="api_compare"), {"id": "u", "pass": "p"}, FakeRunner([]))
        ex.dde_factory = lambda: FakeDde(DirectDdeTest.text_writer)

        def probe(*a, **k):
            raise symnavi.naviapi.NaviApiError("32 bit の PowerShell がありません")

        with mock.patch.object(symnavi.naviapi, "run_probe", probe), self.assertLogs("app.extract.symnavi", "INFO") as cm:
            ex.before_run([("SIKAHIKI", self.rne)], self.work)
            tsv = ex.extract(self.rne, "SIKAHIKI", self.work, progress=lambda f, t: None)
            ex.close_session()
        self.assertTrue(tsv.exists())
        self.assertTrue(any("拡張 API で測れませんでした" in l for l in cm.output))

    def test_other_modes_do_not_probe(self):
        called = []
        for receive in ("file", "clipboard", "compare"):
            ex = SymNaviExtractor(SymNaviConfig(dde_client="python", receive=receive), {"id": "u", "pass": "p"}, FakeRunner([]))
            with mock.patch.object(symnavi.naviapi, "run_probe", lambda *a, **k: called.append(1) or {}):
                ex.before_run([("SIKAHIKI", self.rne)], self.work)
        self.assertEqual(called, [])


class ApiReceiveTest(SymNaviExtractTest):
    """受け取り方「拡張 API」: 全 RNE を API で取り出し、SymNavi の画面は起動しない。だめな RNE だけ画面で取り出す。"""

    COLS = [{"what": "cp", "kind": 1, "i": 0, "name": "ﾛｯﾄ番号"}, {"what": "di", "kind": 3, "i": 0, "name": "条件"},
            {"what": "di", "kind": 4, "i": 0, "name": "数量"}, {"what": "di", "kind": 4, "i": 1, "name": "板厚"}]

    def probe_with(self, jobs_out):
        def probe(exe, server, cred, jobs, work, timeout, **kw):
            res = {"ok": True, "seconds": 2.0, "steps": [], "jobs": {}}
            for j in jobs:
                spec = jobs_out[j["tag"]]
                Path(j["out"]).write_text(spec["text"], encoding="utf-8")
                res["jobs"][j["tag"]] = {"ok": True, "sec": {"open": 0.2, "total": 1.0}, "fields": 3,
                                         "records": spec.get("records", spec["text"].count("\n")), "cols": spec.get("cols", self.COLS)}
            return res
        return probe

    def test_api_rows_become_tsv_without_symnavi(self):
        starts = []
        ex = SymNaviExtractor(SymNaviConfig(dde_client="python", receive="api"), {"id": "u", "pass": "p"}, FakeRunner([]))
        probe = self.probe_with({"SIKAHIKI": {"text": "L1\t35.000\t1220.00\n0012\t0.0\t1,234.50\n"}})
        with mock.patch.object(symnavi.naviapi, "run_probe", probe), \
             mock.patch.object(SymNaviExtractor, "_start", lambda s: starts.append(1)):
            ex.before_run([("SIKAHIKI", self.rne)], self.work)
            tsv = ex.extract(self.rne, "SIKAHIKI", self.work, progress=lambda f, t: None)
            ex.close_session()
        self.assertEqual(tsv.read_text(encoding="utf-8").splitlines(),
                         ["ﾛｯﾄ番号\t数量\t板厚", "L1\t35\t1220", "0012\t0\t1234.5"])   # 種類 3 は列ではない・数は xls と同じ形
        self.assertEqual(starts, [])                                                       # SymNavi の画面は起動しない
        self.assertFalse(list(self.work.glob("*_api_*.txt")))

    def test_bad_api_result_falls_back_to_screen_for_that_rne(self):
        fake = FakeDde(DirectDdeTest.text_writer)
        ex = SymNaviExtractor(SymNaviConfig(dde_client="python", receive="api"), {"id": "u", "pass": "p"}, FakeRunner([]))
        ex.dde_factory = lambda: fake
        probe = self.probe_with({"SIKAHIKI": {"text": "L1\t1\t2\n", "cols": self.COLS[:2]},       # 列名が足りない
                                 "SIKALOT": {"text": "L1\t1\t2\n", "records": 5}})              # 行数が合わない
        with mock.patch.object(symnavi.naviapi, "run_probe", probe), self.assertLogs("app.extract.symnavi", "INFO") as cm:
            ex.before_run([("SIKAHIKI", self.rne), ("SIKALOT", self.rne)], self.work)
            a = ex.extract(self.rne, "SIKAHIKI", self.work, progress=lambda f, t: None)
            b = ex.extract(self.rne, "SIKALOT", self.work, progress=lambda f, t: None)
            ex.close_session()
        for t in (a, b):
            self.assertEqual(t.read_text(encoding="utf-8").splitlines()[0], "ﾛｯﾄ番号\t数量")   # 画面の方式の結果
        self.assertTrue(any("列名を決められません" in l for l in cm.output))
        self.assertTrue(any("行数が合いません" in l for l in cm.output))
        self.assertTrue(any("SymNavi の画面で取り出します" in l for l in cm.output))


class XlsReaderTest(unittest.TestCase):
    """標準ライブラリだけの xls 読み取り（期待値は xlrd で読んだ値と全セル一致を確認済み）。"""

    def test_page1_values(self):
        from app.transform.xls_reader import read_xls
        name, rows = read_xls(XLS_FIXTURE)
        self.assertEqual(name, "Page1")                                   # 先頭の別シートではなく Page1
        self.assertEqual(len(rows), 502)
        self.assertEqual(rows[0][7:9], ["BOX番号", "Box番号"])
        self.assertEqual(rows[2][:6], ["L000002", "00000002", "2", "2.5", "2026-10-21 08:30:02", "2026-11-03"])
        self.assertEqual(rows[2][9], "12345678901234567892")              # 20 桁は文字のまま
        self.assertEqual(rows[7][6], "")                                  # 空セル
        self.assertTrue(rows[39][6].startswith("備考備考"))                # 共有文字列が CONTINUE にまたがっても読める
        self.assertEqual(rows[-1][0], "最後の行")

    def test_small_book_and_missing_sheet(self):
        from app.transform.xls_reader import read_xls
        name, rows = read_xls(Path(__file__).parent / "fixtures" / "symnavi_tiny.xls", sheet="無いシート")
        self.assertEqual(name, "Sheet0")                                  # 無ければ先頭のシート
        self.assertEqual(rows, [["ちがうシート"]])

    def test_not_xls(self):
        from app.transform.xls_reader import XlsFormatError, is_xls, read_xls
        self.assertFalse(is_xls(Path(__file__).parent / "fixtures" / "SAMPLE.tsv"))
        with self.assertRaises(XlsFormatError):
            read_xls(Path(__file__).parent / "fixtures" / "SAMPLE.tsv")

    def test_text_that_is_binary_is_rejected_clearly(self):
        import tempfile
        with tempfile.TemporaryDirectory() as d:
            src = Path(d) / "a.txt"
            src.write_bytes(XLS_FIXTURE.read_bytes())
            with self.assertRaises(ExtractError) as cm:
                symnavi.text_to_tsv(src, Path(d) / "a.tsv")
            self.assertIn("テキストではありません", str(cm.exception))


class TextToTsvTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def conv(self, text, fmt="TXT"):
        src = self.dir / "a.txt"
        src.write_bytes(text.encode("cp932"))
        dst = self.dir / "a.tsv"
        n = symnavi.text_to_tsv(src, dst, fmt)
        return n, dst.read_text(encoding="utf-8").splitlines()

    def test_title_and_footnote_are_skipped(self):
        n, lines = self.conv("【生産】引当仕掛\r\n\r\n品番\t数\t日付\r\nA\t1\t2026/10/02\r\nB\t\t\r\n条件：工場=稲沢\r\n")
        self.assertEqual(n, (2, 3))
        self.assertEqual(lines, ["品番\t数\t日付", "A\t1\t2026/10/02", "B\t\t"])

    def test_csv_with_quotes(self):
        n, lines = self.conv('品名,数\r\n"ﾎﾞﾙﾄ, M8",3\r\n', "CSV")
        self.assertEqual(lines, ["品名\t数", "ﾎﾞﾙﾄ, M8\t3"])

    def test_empty_is_error(self):
        with self.assertRaises(ExtractError):
            self.conv("\r\n")


class DialogHandlingTest(unittest.TestCase):
    """SymNavi の小窓: OK だけのエラーは記録して OK、確認（はい/いいえ）は押さない。"""

    def setUp(self):
        import os
        from app.extract import winwatch
        self.winwatch = winwatch
        self.exe = os.path.abspath("NAVICL/bin/SymNavi.exe")
        self.watcher = winwatch.WindowWatcher(self.exe, mask=["secret-id"])
        self.ex = SymNaviExtractor(SymNaviConfig(exe=self.exe), {"id": "secret-id", "pass": "pw"}, FakeRunner([]))

    def handle(self, labels, buttons):
        w = {"hwnd": 7, "class": "#32770", "title": "Navigator クライアント", "pid": 1, "exe": self.exe,
             "labels": labels, "buttons": buttons, "texts": labels + buttons}
        self.watcher.current = [w]
        dialog, shown, clicked = {"text": "", "error": ""}, [], []
        with mock.patch.object(self.winwatch, "click_button", lambda h, b: clicked.append(b) or True):
            self.ex._on_dialog(w, self.watcher, dialog, lambda f, t: shown.append(t))
        return dialog, shown, clicked

    def test_error_box_is_recorded_and_closed(self):
        dialog, shown, clicked = self.handle(["集計値を「C:\\w\\SIKAHIKI.xls」に保存できませんでした。"], ["OK"])
        self.assertEqual(clicked, ["OK"])
        self.assertIn("保存できませんでした", dialog["error"])

    def test_info_box_is_closed_without_error(self):
        dialog, _, clicked = self.handle(["問い合わせが終了しました。"], ["OK"])
        self.assertEqual(clicked, ["OK"])
        self.assertEqual(dialog["error"], "")

    def test_question_is_not_pressed(self):
        dialog, shown, clicked = self.handle(["ユーザ secret-id で接続中です。続けますか？"], ["はい", "いいえ"])
        self.assertEqual(clicked, [])
        self.assertIn("小窓", shown[0])
        self.assertNotIn("secret-id", shown[0])                  # ID は伏せる


if __name__ == "__main__":
    unittest.main()
