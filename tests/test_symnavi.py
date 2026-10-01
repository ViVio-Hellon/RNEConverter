"""SymNavi 抽出の Python 側（VBScript は偽物に差し替える）。"""
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from app.config import CscriptConfig, SymNaviConfig
from app.extract import symnavi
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

    def extract(self, runner):
        ex = SymNaviExtractor(SymNaviConfig(), {"id": "u", "pass": "p"}, runner)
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


if __name__ == "__main__":
    unittest.main()
