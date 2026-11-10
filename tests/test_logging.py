"""後追い用のログと実行記録、なぜなぜ分析の材料の試験。"""
import json
import logging
import os
import shutil
import tempfile
import threading
import time
import unittest
from datetime import datetime, timedelta
from pathlib import Path
from unittest import mock

from app import diagnose, logsetup, runlog
from app import main as app_main
from app.config import RneEntry, Settings
from app.extract.symnavi import ExtractError
from app.main import run_job
from app.paths import AppPaths
from app.progress import ConsoleReporter

FIXTURE = Path(__file__).parent / "fixtures" / "SAMPLE.tsv"


def reset_logging():
    root = logging.getLogger()
    for h in list(root.handlers):
        root.removeHandler(h)
        if isinstance(h, logsetup.AsyncFileHandler):
            h.close()
    logsetup._state["handler"] = None
    crash = logsetup._state.get("crash")
    if crash is not None:   # Windows では開いたままのファイルを消せない（一時フォルダの片付けで落ちる）
        import faulthandler
        faulthandler.disable()
        crash.close()
        logsetup._state["crash"] = None


class AsyncFileHandlerTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.base = Path(self.tmp.name)
        self.logger = logging.getLogger("rneconverter.test.async")
        self.logger.propagate = False
        self.logger.setLevel(logging.INFO)

    def tearDown(self):
        for h in list(self.logger.handlers):
            self.logger.removeHandler(h)
            h.close()
        self.tmp.cleanup()

    def today_file(self, folder):
        return Path(folder) / logsetup.log_file_name(time.strftime("%Y%m%d"))

    def test_writes_dated_file_with_run_id(self):
        h = logsetup.AsyncFileHandler(self.base / "share", self.base / "local")
        self.logger.addHandler(h)
        logsetup.set_run_id("20261001-091503-PCX")
        try:
            self.logger.info("抽出開始")
        finally:
            logsetup.set_run_id(None)
        self.logger.info("待機中")
        self.assertTrue(h.flush_wait(5))
        text = self.today_file(self.base / "share").read_text(encoding="utf-8")
        self.assertIn("[20261001-091503-PCX] rneconverter.test.async: 抽出開始", text)
        self.assertIn("[-] rneconverter.test.async: 待機中", text)
        self.assertFalse((self.base / "local").exists())

    def test_falls_back_to_local_and_returns(self):
        blocker = self.base / "share"
        blocker.write_text("ファイルなのでフォルダを作れない", encoding="utf-8")
        h = logsetup.AsyncFileHandler(blocker, self.base / "local")
        self.logger.addHandler(h)
        with mock.patch.object(logsetup, "RETRY_SEC", 0):
            self.logger.error("共有に書けない間の行")
            self.assertTrue(h.flush_wait(5))
            self.assertTrue(h.status()["fallback"])
            local = self.today_file(self.base / "local").read_text(encoding="utf-8")
            self.assertIn("共有に書けない間の行", local)
            self.assertIn("ログの保存先", local)            # 切り替えた理由を残す
            blocker.unlink()                                # 共有が戻った
            self.logger.info("戻ったあとの行")
            self.assertTrue(h.flush_wait(5))
        shared = self.today_file(blocker).read_text(encoding="utf-8")
        self.assertIn("戻ったあとの行", shared)
        self.assertIn("この PC の", shared)                 # 間の行がどこにあるかを書く
        self.assertFalse(h.status()["fallback"])

    def test_slow_target_does_not_block_caller(self):
        h = logsetup.AsyncFileHandler(self.base / "share", self.base / "local")
        gate = threading.Event()
        orig = h._append

        def slow_append(folder, day, lines):
            gate.wait(5)
            return orig(folder, day, lines)

        h._append = slow_append
        self.logger.addHandler(h)
        t0 = time.time()
        for i in range(200):
            self.logger.info("行 %d", i)
        self.assertLess(time.time() - t0, 1.0)              # 書込が詰まっても呼び出し側は待たない
        gate.set()
        self.assertTrue(h.flush_wait(5))
        self.assertEqual(self.today_file(self.base / "share").read_text(encoding="utf-8").count("行 "), 200)

    def test_set_target(self):
        h = logsetup.AsyncFileHandler(self.base / "a", self.base / "local")
        self.logger.addHandler(h)
        self.logger.info("前")
        h.set_target(self.base / "b")
        self.logger.info("後")
        self.assertTrue(h.flush_wait(5))
        self.assertIn("前", self.today_file(self.base / "a").read_text(encoding="utf-8"))
        b = self.today_file(self.base / "b").read_text(encoding="utf-8")
        self.assertIn("後", b)
        self.assertIn("ログの保存先を変更しました", b)

    def test_cleanup_only_own_old_files(self):
        d = self.base / "logs"
        d.mkdir()
        host = logsetup.host_name()
        old = (datetime.now() - timedelta(days=40)).strftime("%Y%m%d")
        new = datetime.now().strftime("%Y%m%d")
        for name in (f"rneconverter_{host}_{old}.log", f"rneconverter_{host}_{new}.log", f"rneconverter_OTHERPC_{old}.log"):
            (d / name).write_text("x", encoding="utf-8")
        self.assertEqual(logsetup.cleanup_old([d], 30), 1)
        self.assertEqual(sorted(p.name for p in d.iterdir()),
                         sorted([f"rneconverter_{host}_{new}.log", f"rneconverter_OTHERPC_{old}.log"]))


class RunRecordTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        base = Path(self.tmp.name)
        self.paths = AppPaths("RNELogTest", base / "local").ensure()
        self.share = base / "share"
        self.share.mkdir()
        self.logdir = base / "logshare"
        rne = base / "rne"
        rne.mkdir()
        for n in ("A", "B"):
            shutil.copy(FIXTURE, rne / f"{n}.tsv")
            (rne / f"{n}.RNE").write_text("x", encoding="utf-8")
        s = Settings()
        s.extract.mode = "tsv_dir"
        s.extract.rne_dir = str(rne)
        s.extract.tsv_dir = str(rne)
        s.output.save_dir = str(self.share)
        s.output.replace_wait_sec = 0
        s.log.dir = str(self.logdir)
        s.rne_list = [RneEntry(rne="A.RNE", output="A"), RneEntry(rne="B.RNE", output="B"),
                      RneEntry(rne="C.RNE", output="C")]
        self.s = s

    def tearDown(self):
        self.tmp.cleanup()

    def runs(self):
        return runlog.list_runs(self.logdir, self.paths.logs)["runs"]

    def test_names_carry_tool_name(self):
        run_job(self.s, self.paths, ConsoleReporter())
        run_id = self.runs()[0]["run_id"]
        self.assertTrue((self.logdir / "runs" / run_id[:6] / f"rneconverter_{run_id}.json").is_file())
        self.assertTrue(list((self.logdir / "runs").glob("rneconverter_index_*.jsonl")))
        self.assertFalse(list((self.logdir / "runs").glob("index_*.jsonl")))

    def test_old_names_and_old_place_are_read_but_never_deleted(self):
        # 前の置き方: <出力パス>\\runs\\<月>\\<実行番号>.json と index_<PC>.jsonl（ツールのフォルダ・名前なし）
        run_job(self.s, self.paths, ConsoleReporter())
        run_id = self.runs()[0]["run_id"]
        share = self.logdir.parent / "oldshare"
        old_runs = share / "runs"
        (old_runs / run_id[:6]).mkdir(parents=True)
        new_runs = self.logdir / "runs"
        (new_runs / run_id[:6] / f"rneconverter_{run_id}.json").rename(old_runs / run_id[:6] / f"{run_id}.json")
        idx = next(new_runs.glob("rneconverter_index_*.jsonl"))
        idx.rename(old_runs / idx.name.replace("rneconverter_", ""))
        target = share / "rneconverter"                                # 今の場所（ツールのフォルダ）
        got = runlog.list_runs(target, self.paths.logs)["runs"]
        self.assertEqual([r["run_id"] for r in got], [run_id])
        self.assertEqual(runlog.load_run(run_id, target, self.paths.logs)["run_id"], run_id)
        # 古いものの片付けは今の場所だけ。保持日数を過ぎても、前の場所のログは消さない
        with mock.patch.object(logsetup, "datetime", wraps=datetime) as dt:
            dt.now.return_value = datetime.now() + timedelta(days=400)
            logsetup.cleanup_old([target, self.paths.logs], 1, host=got[0]["host"])
        self.assertTrue((old_runs / run_id[:6] / f"{run_id}.json").is_file())
        self.assertTrue(list(old_runs.glob("index_*.jsonl")))

    def test_other_tools_files_are_left_alone(self):
        share = self.logdir.parent / "allshare"
        other = ["nippou/nippou_動作記録_PC1.log", "kanban/記録/202610/kanban_記録_PC1_20261024.jsonl",
                 "記録_PC1_20200101.jsonl", "dbviewer_PC1_20200101.log"]
        for rel in other:
            (share / rel).parent.mkdir(parents=True, exist_ok=True)
            (share / rel).write_text("x", encoding="utf-8")
        target = share / "rneconverter"
        target.mkdir()
        old = (datetime.now() - timedelta(days=400)).strftime("%Y%m%d")
        (target / f"rneconverter_{logsetup.host_name()}_{old}.log").write_text("x", encoding="utf-8")
        self.assertEqual(logsetup.cleanup_old([target], 30), 1)        # 自分の古い分だけ消す
        for rel in other:
            self.assertTrue((share / rel).is_file(), rel)              # ほかのツールのファイルは消さない
        self.assertEqual(runlog.list_runs(target, target)["runs"], [])   # ほかのツールの記録は読まない

    def test_log_folder_rule(self):
        from app.config import log_folder
        base = Path(self.tmp.name)
        self.assertEqual(log_folder(str(base / "share")), str(base / "share" / "rneconverter"))
        self.assertEqual(log_folder(str(base / "share" / "rneconverter")), str(base / "share" / "rneconverter"))
        self.assertEqual(log_folder(""), "")
        self.assertEqual(self.paths.logs.name, "rneconverter")         # この端末も logs\\rneconverter\\
        self.assertEqual(self.paths.logs.parent.name, "logs")

    def test_record_and_index(self):
        rc = run_job(self.s, self.paths, ConsoleReporter())
        self.assertEqual(rc, 1)                                  # C は TSV が無いので失敗
        runs = self.runs()
        self.assertEqual(len(runs), 1)
        run_id = runs[0]["run_id"]
        self.assertRegex(run_id, runlog.RUN_ID_RE)
        self.assertEqual(runs[0]["result"], "partial")
        rec = runlog.load_run(run_id, self.logdir, self.paths.logs)
        items = {i["output"]: i for i in rec["items"]}
        self.assertEqual(items["A"]["status"], "ok")
        self.assertEqual([p["name"] for p in items["A"]["phases"]], ["extract", "convert", "build", "publish"])
        self.assertEqual(items["C"]["status"], "error")
        self.assertEqual(items["C"]["error"]["code"], "TSV-002")
        self.assertEqual(items["C"]["error"]["phase"], "extract")
        self.assertTrue(items["C"]["phases"][-1]["failed"])
        self.assertIn("ExtractError", items["C"]["error"]["traceback"])
        self.assertTrue(any("実行を開始します" in e["msg"] for e in rec["events"]))
        self.assertNotIn("pass", json.dumps(rec["settings"]))     # パスワード（の項目）は控えない
        lr = json.loads((self.paths.runtime / "last_run.json").read_text(encoding="utf-8"))
        self.assertEqual(lr["run_id"], run_id)
        from app.store.reader import read_meta
        self.assertEqual(read_meta(self.share / "A.sqlite3")["run_id"], run_id)   # 配布物から実行を辿れる

    def test_unexpected_error_is_recorded_and_next_rne_continues(self):
        orig = app_main.build_database

        def flaky(*a, **k):
            # 生成は並べて走るので「最初の呼び出し」ではなく A の生成で落とす（順番に頼らない）
            if Path(a[0]).name.startswith("A_"):
                raise KeyError("想定外")
            return orig(*a, **k)

        with mock.patch.object(app_main, "build_database", flaky):
            rc = run_job(self.s, self.paths, ConsoleReporter())
        self.assertEqual(rc, 1)
        rec = runlog.load_run(self.runs()[0]["run_id"], self.logdir, self.paths.logs)
        items = {i["output"]: i for i in rec["items"]}
        self.assertEqual(items["A"]["error"]["code"], "DB-001")    # 生成の段階で落ちた
        self.assertEqual(items["A"]["error"]["phase"], "build")
        self.assertEqual(items["B"]["status"], "ok")               # 次の RNE は続ける
        self.assertTrue(any(e.get("exc") for e in rec["events"]))  # トレースバックがログ行にも残る

    def test_record_falls_back_to_local(self):
        self.logdir.write_text("フォルダではない", encoding="utf-8")
        run_job(self.s, self.paths, ConsoleReporter())
        res = runlog.list_runs(self.logdir, self.paths.logs)
        self.assertEqual(len(res["runs"]), 1)
        self.assertTrue(list((self.paths.logs / "runs").glob("*/*.json")))

    def test_cancel_is_coded(self):
        ev = threading.Event()
        orig = app_main.build_database

        def cancel_then_fail(*a, **k):
            ev.set()
            raise ExtractError("子プロセスを止めたため失敗")

        # 生成を並べると、2 本目の生成が先に中断を起こすことがある（試験の狙いは中断の記録なので並べない）
        self.s.output.parallel_build = False
        with mock.patch.object(app_main, "build_database", cancel_then_fail):
            run_job(self.s, self.paths, ConsoleReporter(), cancel=ev)
        rec = runlog.load_run(self.runs()[0]["run_id"], self.logdir, self.paths.logs)
        self.assertEqual(rec["result"], "cancelled")
        self.assertEqual(rec["items"][0]["error"]["code"], "CAN-001")
        self.assertTrue(rec["items"][0]["error"]["message"].startswith("利用者が中断しました"))
        self.assertIn("子プロセスを止めた", rec["items"][0]["error"]["detail"])

    def test_prune(self):
        run_job(self.s, self.paths, ConsoleReporter())
        self.assertEqual(len(self.runs()), 1)
        n = runlog.prune_runs(self.logdir, datetime.now() + timedelta(days=1), logsetup.host_name())
        self.assertEqual(n, 1)
        self.assertEqual(self.runs(), [])


class DiagnoseTest(unittest.TestCase):
    def dde_events(self, *lines):
        return [{"t": i, "lv": "INFO", "src": "app.extract.symnavi", "msg": f"  [symnavi_dde] {l}"} for i, l in enumerate(lines)]

    def test_symnavi_facts(self):
        facts = diagnose.symnavi_facts(self.dde_events(
            "connect wait sec=1", "connect ok channel=1 sec=3", "cmd open ok", "cmd save ok",
            "wait sec=120 limit=120 file=-1 own_books=0 other_books=0", "output missing after 121s: C:\\w\\A.xls"))
        text = "\n".join(facts)
        self.assertIn("接続: できた（3 秒）", text)
        self.assertIn("最後の確認は 120 秒（上限 120 秒）", text)
        self.assertIn("保存ファイル 無し", text)
        self.assertIn("受け取り: できなかった", text)

    def test_instant_save_is_flagged(self):
        ev = [{"t": 3.9, "lv": "INFO", "src": "x", "msg": "  [symnavi_dde] connect ok channel=1 sec=1"},
              {"t": 3.9, "lv": "INFO", "src": "x", "msg": "  [symnavi_dde] cmd open ok"},
              {"t": 3.9, "lv": "INFO", "src": "x", "msg": "  [symnavi_dde] cmd save ok"},
              {"t": 54.5, "lv": "INFO", "src": "x", "msg": "  [symnavi_dde] wait sec=50 limit=120 file=-1 own_books=0 other_books=0"},
              {"t": 5.0, "lv": "INFO", "src": "x", "msg": "SymNavi の画面が出ました: 画面「Navigator クライアント」(SymNavi.exe pid=1 class=X、最小化)"}]
        text = "\n".join(diagnose.symnavi_facts(ev))
        self.assertIn("保存の指示がすぐ", text)
        self.assertIn("Navigator クライアント", text)

    def test_direct_dde_facts(self):
        ev = [{"t": 1, "lv": "INFO", "src": "x", "msg": "  [dde] connect ok sec=3"},
              {"t": 2, "lv": "INFO", "src": "x", "msg": "  [dde] cmd open ok sec=0.1 tries=1 flags=0x8000"},
              {"t": 3, "lv": "INFO", "src": "x", "msg": "  [dde] cmd save busy tries=1 (retry)"},
              {"t": 4, "lv": "INFO", "src": "x", "msg": "  [dde] cmd save error=NOTPROCESSED sec=0.0 tries=2"}]
        text = "\n".join(diagnose.symnavi_facts(ev))
        self.assertIn("直接（Excel を使わない）", text)
        self.assertIn("「忙しい」と 1 回", text)
        self.assertIn("保存の指示: 処理されなかった（NOTPROCESSED", text)
        ev2 = [{"t": 1, "lv": "INFO", "src": "x", "msg": "  [dde] cmd open notprocessed tries=1 waited=0.0 (retry)"},
               {"t": 9, "lv": "INFO", "src": "x", "msg": "  [dde] cmd open ok sec=0.1 tries=8 waited=7.2 flags=0x8000"}]
        text2 = "\n".join(diagnose.symnavi_facts(ev2))
        self.assertIn("「処理しない」と 1 回返したので送り直した", text2)
        self.assertIn("受け付けられた、0.1 秒で返答（8 回目、送り始めから 7.2 秒）", text2)

    def test_events_are_split_by_item(self):
        rec = {"items": [{"output": "A", "t": 0}, {"output": "B", "t": 3}],
               "events": [{"t": 2.99, "item": "A", "msg": "a"}, {"t": 3.0, "item": "A", "msg": "a-last"},
                          {"t": 3.0, "item": "B", "msg": "b"}]}
        self.assertEqual([e["msg"] for e in diagnose._events_for(rec, rec["items"][1])], ["b"])

    def test_cancel_during_extract_shows_wait_candidates(self):
        causes = [c["cause"] for c in diagnose._candidates("CAN-001", "extract")]
        self.assertTrue(any("受け流され" in c for c in causes))

    def test_symnavi_command_log_hides_id_and_password(self):
        from app.config import CscriptConfig, SymNaviConfig
        from app.extract.symnavi import SymNaviExtractor, VbsRunner
        x = SymNaviExtractor(SymNaviConfig(), {"id": "user-abc", "pass": "pw-xyz"}, VbsRunner(CscriptConfig()))
        shown = x._shown_command()
        self.assertNotIn("user-abc", shown)
        self.assertNotIn("pw-xyz", shown)
        self.assertIn("user-abc", x._command_line())

    def test_start_screen_is_dismissed_once(self):
        from app.extract import winwatch
        exe = os.path.abspath("NAVICL/bin/SymNavi.exe")
        w = winwatch.WindowWatcher(exe)
        start = {"hwnd": 10, "class": "#32770", "title": "Navigator クライアント", "pid": 5,
                 "exe": exe, "texts": ["新規", "開く", "キャンセル", "次回の起動時にもこの画面を表示"]}
        notice = dict(start, hwnd=11, texts=["概要", "閉じる", "次を受信"])     # 広報メッセージは押さない
        w.current = [notice, start]
        clicked = []
        with mock.patch.object(winwatch, "click_button", lambda h, label: clicked.append((h, label)) or True):
            self.assertTrue(w.dismiss_start_screen())
            self.assertFalse(w.dismiss_start_screen())      # 同じ画面は 1 回だけ
        self.assertEqual(clicked, [(10, "キャンセル")])

    def test_window_watch_is_safe_off_windows(self):
        from app.extract import winwatch
        if winwatch.available():
            self.skipTest("Windows では実際の画面を読む")
        w = winwatch.WindowWatcher("C:/NAVICL/bin/SymNavi.exe")
        self.assertEqual(w.poll(), [])
        self.assertFalse(w.wait_symnavi(0.2))
        w.start().stop()

    def test_classify(self):
        from app.locking import LockHeld
        from app.store.publisher import PublishError
        self.assertEqual(diagnose.classify(ExtractError("x", "SYM-004"), "extract"), "SYM-004")
        self.assertEqual(diagnose.classify(LockHeld("別の PC が配布中です"), "publish"), "LCK-002")
        self.assertEqual(diagnose.classify(PublishError("保存先フォルダに到達できません"), "publish"), "PUB-001")
        self.assertEqual(diagnose.classify(PermissionError("x"), "publish"), "PUB-002")
        self.assertEqual(diagnose.classify(KeyError("x"), "build"), "DB-001")
        self.assertEqual(diagnose.classify(KeyError("x"), ""), "UNK-000")
        for code in ("SYM-001", "SYM-002", "SYM-003", "SYM-004", "SYM-005", "XLS-001", "RNE-001", "TSV-002", "ENV-002"):
            self.assertIn(code, diagnose.CATALOG)

    def rec(self, run_id, started, status, code=None, dde=120, rne_mod="2026-09-01T08:00:00", excel=0):
        it = {"output": "SIKALOT", "status": status, "t": 0.5, "rne_path": "C:\\RNE\\SIKALOT.RNE",
              "rne_file": {"exists": True, "size": 1000, "modified": rne_mod},
              "phases": [{"name": "extract", "t": 0.5, "seconds": 20.0 if status == "ok" else 125.0,
                          "last_text": "x", "failed": status != "ok"}]}
        if code:
            it["error"] = {"code": code, "phase": "extract", "message": "届きません", "chain": [], "traceback": ""}
        return {"run_id": run_id, "started": started, "finished": started, "host": "PC1", "user": "u", "version": "0.2.0",
                "result": "ok" if status == "ok" else "error", "rc": 0 if status == "ok" else 1,
                "settings": {"symnavi.dde_timeout_sec": dde, "rne_list": [{"output": "SIKALOT", "rne": "SIKALOT.RNE", "enabled": True}]},
                "environment": {"processes_before": {"EXCEL.EXE": excel}}, "items": [it],
                "events": self.dde_events("connect ok channel=1 sec=2", "wait sec=120 limit=120 file=-1 own_books=0 other_books=1")}

    def test_analyze_changes_and_recurrence(self):
        ok = self.rec("20260930-080000-PC1", "2026-09-30T08:00:00", "ok", dde=300)
        f1 = self.rec("20260930-120000-PC1", "2026-09-30T12:00:00", "error", "SYM-004")
        now = self.rec("20261001-080000-PC1", "2026-10-01T08:00:00", "error", "SYM-004",
                       rne_mod="2026-09-30T18:00:00", excel=2)
        recs = {r["run_id"]: r for r in (ok, f1, now)}
        history = [runlog.summary(r) for r in (now, f1, ok)]
        a = diagnose.analyze(now, history, recs.get)["items"][0]
        self.assertEqual(a["code"], "SYM-004")
        self.assertEqual(a["last_ok"]["run_id"], ok["run_id"])
        changes = "\n".join(a["changes"])
        self.assertIn("symnavi.dde_timeout_sec: 300 → 120", changes)
        self.assertIn("RNE ファイルが更新されていた", changes)
        self.assertIn("EXCEL.EXE の数: 0 → 2", changes)
        self.assertIn("抽出（SymNavi） の所要: 前回成功時 20 秒 → 今回 125 秒", changes)
        self.assertEqual(a["recurrence"]["count"], 2)
        self.assertIn("実行前から EXCEL.EXE が 2 個動いていた", "\n".join(a["facts"]))
        sheet = diagnose.sheet_text(now, {"items": [a]})
        for key in ("【なぜなぜ分析】", "■ 現象: SIKALOT", "▼ 事実", "▼ 前回成功", "▼ 原因の候補", "なぜ5:", "対策（再発防止）"):
            self.assertIn(key, sheet)


if __name__ == "__main__":
    unittest.main()
