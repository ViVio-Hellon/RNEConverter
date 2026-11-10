"""拡張 API（SymNaviA.dll）の測定の Python 側。PowerShell の代わりに小さな Python を使う。"""
import json
import os
import stat
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest import mock

from app.extract import naviapi

FAKE_PS = textwrap.dedent('''\
    #!{py}
    import json, os, sys, time
    if os.environ.get("FAKE_HANG"):
        time.sleep(60)
    jobs = json.load(open(os.environ["RNE_NAVI_JOBS"], encoding="utf-8"))
    argv = " ".join(sys.argv)
    res = {{"ok": True, "ps_version": "5.1", "ptr_size": 4, "language_mode": "FullLanguage", "error": "",
           "steps": [{{"name": "login", "sec": 0.8, "rc": 0, "err": ""}}], "jobs": {{}},
           "argv_has_password": os.environ["RNE_NAVI_PASS"] in argv, "got_pass": os.environ["RNE_NAVI_PASS"]}}
    for j in jobs:
        open(j["out"], "w", encoding="utf-8").write("L1\\t12\\tA\\nL2\\t3\\tB\\n")
        res["jobs"][j["tag"]] = {{"ok": True, "sec": {{"open": 0.5, "execute": 1.0, "download": 2.0, "read": 0.3, "total": 3.8}},
                                 "records": 2, "fields": 3, "rows_written": 2, "sample": ["L1<TAB>12<TAB>A"], "error": ""}}
        print("step name=open tag=" + j["tag"] + " sec=0.5 rc=0", flush=True)
    open(os.environ["RNE_NAVI_RESULT"], "w", encoding="utf-8-sig").write(json.dumps(res))
''')


class NaviApiTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        ps = self.dir / "powershell.exe"
        ps.write_text(FAKE_PS.format(py=sys.executable), encoding="utf-8")
        ps.chmod(ps.stat().st_mode | stat.S_IEXEC)
        (self.dir / "Rtl").mkdir()
        (self.dir / "Rtl" / "SymNaviA.dll").write_bytes(b"MZ")
        (self.dir / "bin").mkdir()
        self.exe = str(self.dir / "bin" / "SymNavi.exe")
        self.patches = [mock.patch.object(naviapi, "powershell32", lambda: ps),
                        mock.patch.object(naviapi.sys, "platform", "win32")]
        for p in self.patches:
            p.start()

    def tearDown(self):
        for p in self.patches:
            p.stop()
        self.tmp.cleanup()

    def jobs(self):
        return [{"tag": "SIKAHIKI", "rne": "C:/x/a.RNE", "out": str(self.dir / "SIKAHIKI.api.txt")}]

    @unittest.skipIf(os.name == "nt", "偽の PowerShell（#! 付きの Python）は Windows では起動できない。本物は実機で確認済み")
    def test_password_goes_by_environment_not_command_line(self):
        lines = []
        res = naviapi.run_probe(self.exe, "SRV", {"id": "u1", "pass": "secret-pass"}, self.jobs(), self.dir / "w", 30,
                                on_line=lines.append)
        self.assertEqual(res["got_pass"], "secret-pass")
        self.assertFalse(res["argv_has_password"])
        self.assertEqual(res["jobs"]["SIKAHIKI"]["rows_written"], 2)
        self.assertTrue(any(l.startswith("step name=open") for l in lines))
        self.assertEqual(list((self.dir / "w").iterdir()), [])         # 受け渡しのファイルは消す

    @unittest.skipIf(os.name == "nt", "偽の PowerShell（#! 付きの Python）は Windows では起動できない")
    def test_silent_hang_is_stopped(self):
        with mock.patch.dict(os.environ, {"FAKE_HANG": "1"}), self.assertRaises(naviapi.NaviApiError) as cm:
            naviapi.run_probe(self.exe, "SRV", {"id": "u", "pass": "p"}, self.jobs(), self.dir / "w", 1.5)
        self.assertIn("止めました", str(cm.exception))

    def test_missing_dll_is_clear(self):
        (self.dir / "Rtl" / "SymNaviA.dll").unlink()
        with self.assertRaises(naviapi.NaviApiError) as cm:
            naviapi.run_probe(self.exe, "SRV", {}, self.jobs(), self.dir / "w", 5)
        self.assertIn("SymNaviA.dll", str(cm.exception))

    def test_records_split_and_compare(self):
        out = self.dir / "a.txt"
        out.write_text("L1\t12\tA\nL2\t3\tB\n", encoding="utf-8")
        rows, how = naviapi.read_records(out, 3)
        self.assertEqual((rows, how), ([["L1", "12", "A"], ["L2", "3", "B"]], "タブ"))
        out.write_text("L1 12 A\n", encoding="utf-8")
        rows, how = naviapi.read_records(out, 3)
        self.assertIn("区切りが分かりません", how)
        tsv = self.dir / "dde.tsv"
        tsv.write_text("ﾛｯﾄ\t数\t備考\nL1\t12\tA\nL2\t3.0\tB\n", encoding="utf-8")
        out.write_text("L1\t12\tA\nL2\t3\tB\n", encoding="utf-8")
        job = {"ok": True, "sec": {"open": 0.5, "total": 3.8}, "rows_written": 2, "fields": 3, "out": str(out)}
        text = naviapi.compare_text("SIKAHIKI", job, tsv, 9.6)
        self.assertIn("拡張 API 3.8 秒", text)
        self.assertIn("そのまま 1 個 → 数の書式をそろえると 0 個", text)   # 3.0 と 3 は同じ数
        self.assertIn("今の方式 9.6 秒", text)
        out.write_text("L1\t12\tA\nL2\t3\tC\n", encoding="utf-8")
        text = naviapi.compare_text("SIKAHIKI", job, tsv, 9.6)
        self.assertIn("そのまま 2 個 → 数の書式をそろえると 1 個", text)
        self.assertIn("列: 備考 1", text)
        self.assertIn("「備考」3 行目 今「B」/ API「C」", text)

    def test_norm_number(self):
        for a, b in (("35.000", "35"), ("1220.00", "1220"), ("8.04000", "8.04"), ("0.0", "0"), ("-0.00", "0"),
                     ("1,234.50", "1234.5"), ("0012", "0012"), ("001.50", "001.50"), ("0.50", "0.5"), ("L3283B0", "L3283B0"), ("", ""), ("2026/10/21", "2026/10/21")):
            self.assertEqual(naviapi.norm_number(a), b, a)

    def test_layout_text(self):
        job = {"layout": ["cp kind=0 i=0 name0=ﾛｯﾄ番号 name1=", "di kind=1 i=0 name=数量", "cp kind=2 i=0 rc=1"]}
        text = naviapi.layout_text("X", job, ["ﾛｯﾄ番号", "数量", "備考"])
        self.assertIn("3 個のうち 2 個が見つかる", text)


if __name__ == "__main__":
    unittest.main()
