"""ブラウザ画面のサーバー（API）の試験。実際にサーバーを立てて HTTP で叩く。

複数タブ = 同じサーバーに複数のクライアントが同時にアクセスする状況として試す。
"""
import json
import logging
import re
import shutil
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.request
from pathlib import Path
from unittest import mock

from app import main as app_main
from app.paths import AppPaths
from app.web import server as web_server

FIXTURE = Path(__file__).parent / "fixtures" / "SAMPLE.tsv"


class Client:
    """1 つのブラウザタブに相当する。"""

    def __init__(self, url: str) -> None:
        self.url = url.rstrip("/")
        html = urllib.request.urlopen(self.url + "/", timeout=5).read().decode("utf-8")
        self.token = re.search(r'name="app-token" content="([^"]+)"', html).group(1)
        self.instance = re.search(r'name="app-instance" content="([^"]+)"', html).group(1)

    def call(self, path, body=None, token=True, host=None):
        data = None if body is None else json.dumps(body).encode("utf-8")
        req = urllib.request.Request(self.url + path, data=data, method="POST" if body is not None else "GET")
        if token:
            req.add_header("X-App-Token", self.token)
        if data is not None:
            req.add_header("Content-Type", "application/json")
        if host:
            req.add_header("Host", host)
        try:
            with urllib.request.urlopen(req, timeout=10) as r:
                return r.status, json.loads(r.read().decode("utf-8") or "{}")
        except urllib.error.HTTPError as e:
            raw = e.read().decode("utf-8")
            try:
                return e.code, json.loads(raw)
            except ValueError:
                return e.code, {"raw": raw}


class IdleExitTest(unittest.TestCase):
    """自動で終わる条件。スリープから戻った直後に終わらない・画面を閉じたら終わる・眠らせたタブでは長く待つ。"""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.app = web_server.WebApp(Path(self.tmp.name), AppPaths("RNEIdleTest", Path(self.tmp.name) / "l"), "RNEIdleTest")
        self.app.idle_exit_sec = 30 * 60

    def tearDown(self):
        self.tmp.cleanup()

    def tick(self, now):
        return self.app.idle_check(now)

    def test_sleep_gap_is_not_counted(self):
        t = 1_000_000.0
        self.app.last_seen = t
        self.assertIsNone(self.tick(t + 15))
        # 2 時間スリープ。戻った直後は終わらず、そこから数え直す
        woke = t + 2 * 3600
        with self.assertLogs("rneconverter.web", "INFO") as cm:
            self.assertIsNone(self.tick(woke))
        self.assertTrue(any("スリープから戻った" in l for l in cm.output))
        # 戻ってから画面の問い合わせが無ければ、15 秒ごとに見て 30 分を過ぎたところで終わる
        k, why = 0, None
        while why is None and k < 1000:
            k += 1
            why = self.tick(woke + 15 * k)
        self.assertEqual(why, "idle")
        self.assertGreater(15 * k, 30 * 60)
        self.assertLess(15 * k, 31 * 60)

    def test_closed_tabs_exit_after_grace(self):
        t = 2_000_000.0
        self.app.seen("tabA")
        self.app.last_seen = t
        self.app._last_tick = t
        self.app.tabs["tabA"] = t
        self.app.bye("tabA")
        self.app.closed_at = t
        self.assertIsNone(self.tick(t + 60))                        # 再読み込みの間は待つ
        self.assertEqual(self.tick(t + 60 + 75), "closed")           # 2 分を過ぎたら終わる

    def test_reload_reopens_before_grace(self):
        t = 3_000_000.0
        self.app._last_tick = t
        self.app.bye("tabA")
        self.app.closed_at = t
        self.app.seen("tabB")                                        # 開き直した
        self.app.last_seen = t + 5
        self.assertIsNone(self.tick(t + 15))
        self.assertIsNone(self.tick(t + 300))

    def test_running_never_exits(self):
        t = 4_000_000.0
        self.app._last_tick = t
        self.app.last_seen = t - 10 * 3600
        self.app.state.running = True
        try:
            self.assertIsNone(self.tick(t + 15))
        finally:
            self.app.state.running = False


class WebServerTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        base = Path(self.tmp.name)
        self.root = base / "app"
        (self.root / "config").mkdir(parents=True)
        (self.root / "rne").mkdir()
        self.share = base / "share"
        self.share.mkdir()
        for n in ("A", "B"):
            shutil.copy(FIXTURE, self.root / "rne" / f"{n}.tsv")
            (self.root / "rne" / f"{n}.RNE").write_text("x", encoding="utf-8")
        cfg = {"app_id": "RNEWebTest", "server": {"idle_exit_minutes": 30},
               "extract": {"mode": "tsv_dir", "rne_dir": "{APP_ROOT}/rne", "tsv_dir": "{APP_ROOT}/rne"},
               "output": {"save_dir": str(self.share), "replace_wait_sec": 0, "also_write_csv": True, "also_write_parquet": True},
               "symnavi": {"exe": "C:/NAVICL/bin/SymNavi.exe", "server": "SRV"}}
        (self.root / "config" / "settings.json").write_text(json.dumps(cfg, ensure_ascii=False), encoding="utf-8")
        (self.root / "config" / "rne_list.json").write_text(json.dumps(
            [{"enabled": True, "rne": "A.RNE", "output": "A", "key_columns": ["引当番号"]},
             {"enabled": True, "rne": "B.RNE", "output": "B"}], ensure_ascii=False), encoding="utf-8")
        self.paths = AppPaths("RNEWebTest", base / "local").ensure()
        self.slow = 0.0
        orig = app_main.build_database

        def slow_build(*a, **k):
            time.sleep(self.slow)
            return orig(*a, **k)

        self.patch = mock.patch.object(app_main, "build_database", slow_build)
        self.patch.start()
        self.ready = threading.Event()
        self.holder = {}
        self.rc = {}
        self.thread = threading.Thread(target=lambda: self.rc.setdefault("rc", web_server.serve(
            self.root, self.paths, "RNEWebTest", open_browser=False, port=0, ready=self.ready, holder=self.holder)),
            daemon=True)
        self.thread.start()
        self.assertTrue(self.ready.wait(10), "サーバーが起動しない")
        self.url = self.holder["url"]
        self.tab1 = Client(self.url)
        self.tab2 = Client(self.url)

    def tearDown(self):
        app = self.holder.get("app")
        if app and app.httpd:
            app.request_shutdown("test")
        self.thread.join(10)
        self.patch.stop()
        from app import config_store
        config_store.set_user_dir(None)
        self.tmp.cleanup()

    def wait_done(self, client, timeout=30):
        t0 = time.time()
        while time.time() - t0 < timeout:
            code, s = client.call("/api/status?since=0")
            if not s.get("running"):
                return s
            time.sleep(0.1)
        self.fail("実行が終わらない")

    # ---------- 安全 ----------
    def test_health_and_security(self):
        code, h = self.tab1.call("/api/health", token=False)
        self.assertEqual((code, h["app_id"], h["ready"]), (200, "RNEWebTest", True))
        code, body = self.tab1.call("/api/status", token=False)
        self.assertEqual(code, 403)
        self.assertTrue(body.get("reload"))
        port = self.url.rsplit(":", 1)[1].strip("/")
        code, _ = self.tab1.call("/api/health", token=False, host=f"evil.example:{port}")
        self.assertEqual(code, 403)
        self.assertEqual(self.tab1.token, self.tab2.token)

    # ---------- 設定 ----------
    def test_settings_conflict_between_tabs(self):
        _, f1 = self.tab1.call("/api/settings")
        _, f2 = self.tab2.call("/api/settings")
        self.assertEqual(f1["revision"], f2["revision"])
        self.assertEqual(set(f1["credentials"]), {"id", "has_password"})   # パスワードそのものは返さない
        # タブ1が保存
        f1["output"]["table_name"] = "仕掛X"
        f1["credentials"] = {"id": "user1", "password": "pw1"}
        code, r1 = self.tab1.call("/api/settings", body=f1)
        self.assertEqual(code, 200, r1)
        # タブ2は古い revision のまま保存 → 409（タブ1の変更を消さない）
        f2["output"]["table_name"] = "仕掛Y"
        code, r2 = self.tab2.call("/api/settings", body=f2)
        self.assertEqual(code, 409)
        self.assertEqual(r2["revision"], r1["revision"])
        _, now = self.tab2.call("/api/settings")
        self.assertEqual(now["output"]["table_name"], "仕掛X")
        self.assertEqual(now["credentials"], {"id": "user1", "has_password": True})
        # パスワード欄を空で保存しても消えない
        now["output"]["table_name"] = "仕掛Z"
        now["credentials"] = {"id": "user1"}
        code, _ = self.tab2.call("/api/settings", body=now)
        self.assertEqual(code, 200)
        cred = json.loads((self.paths.base / "config" / "credentials.json").read_text(encoding="utf-8"))
        self.assertEqual(cred, {"id": "user1", "pass": "pw1"})
        # status の settings_revision で他のタブが変更に気づける
        _, s = self.tab1.call("/api/status?since=0")
        _, latest = self.tab1.call("/api/settings")
        self.assertEqual(s["settings_revision"], latest["revision"])

    def test_settings_survive_tool_replacement(self):
        # 実機: 新しい版の zip で入れ替えるたびに config/ が既定に戻り、設定が消えていた
        app_cfg = self.root / "config" / "settings.json"
        app_rne = self.root / "config" / "rne_list.json"
        before = (app_cfg.read_bytes(), app_rne.read_bytes())
        _, f = self.tab1.call("/api/settings")
        f["output"]["save_dir"] = str(self.share / "sub")
        f["rne_list"][0]["rne"] = "【生産】引当仕掛.RNE"
        code, r = self.tab1.call("/api/settings", body=f)
        self.assertEqual(code, 200, r)
        self.assertEqual((app_cfg.read_bytes(), app_rne.read_bytes()), before)    # ツールのフォルダは書き換えない
        user = json.loads((self.paths.config / "settings.json").read_text(encoding="utf-8"))
        self.assertEqual(user["output"]["save_dir"], str(self.share / "sub"))   # 変えた項目はデータの場所に
        self.assertNotIn("app_id", user)                                         # 既定のままの項目は書かない
        # 新しい版で入れ替えた（ツールのフォルダの config が既定に戻った）
        app_cfg.write_bytes(before[0]); app_rne.write_bytes(before[1])
        _, f2 = self.tab2.call("/api/settings")
        self.assertEqual(f2["output"]["save_dir"], str(self.share / "sub"))
        self.assertEqual(f2["rne_list"][0]["rne"], "【生産】引当仕掛.RNE")
        self.assertEqual(f2["resolved"]["data_dir"], str(self.paths.base))

    def test_settings_validation(self):
        _, f = self.tab1.call("/api/settings")
        f["rne_list"].append({"enabled": True, "rne": "C.RNE", "output": "A"})
        code, r = self.tab1.call("/api/settings", body=f)
        self.assertEqual(code, 400)
        self.assertIn("重複", r["error"])
        _, f = self.tab1.call("/api/settings")
        f["output"]["keep_versions"] = "abc"
        code, r = self.tab1.call("/api/settings", body=f)
        self.assertEqual(code, 400)

    # ---------- 実行（複数タブ） ----------
    def test_run_from_two_tabs(self):
        self.slow = 0.6
        code, r = self.tab1.call("/api/run", body={})
        self.assertEqual(code, 202, r)
        code, r = self.tab2.call("/api/run", body={})
        self.assertEqual(code, 409)            # 2 本目は始めない
        self.assertTrue(r["status"]["running"])
        seen = set()
        while True:
            _, s1 = self.tab1.call("/api/status?since=0")
            _, s2 = self.tab2.call("/api/status?since=0")
            seen.add((s1["job_id"], s2["job_id"]))
            if not s1["running"] and not s2["running"]:
                break
            time.sleep(0.1)
        self.assertEqual(seen, {(1, 1)})       # どちらのタブも同じ実行を見ている
        s = self.wait_done(self.tab2)
        self.assertEqual(s["rc"], 0, s)
        self.assertEqual(s["overall"], 100.0)
        self.assertEqual({i["name"]: i["status"] for i in s["items"]}, {"A": "ok", "B": "ok"})
        self.assertTrue((self.share / "A.sqlite3").exists() and (self.share / "B.csv").exists())
        self.assertTrue((self.share / "B.parquet").exists())
        self.assertTrue(any("配布完了" in l["line"] for l in s["log"]))
        self.assertEqual(s["last_run"]["errors"], [])
        # 終わったあとは、もう一方のタブから再実行できる
        code, _ = self.tab2.call("/api/run", body={})
        self.assertEqual(code, 202)
        self.assertEqual(self.wait_done(self.tab1)["job_id"], 2)

    def test_run_only_chosen(self):
        for bad in ([], ["無い"], "A", [1]):
            code, r = self.tab1.call("/api/run", body={"only": bad})
            self.assertEqual(code, 400, bad)
            self.assertNotIn("checks", r)
        self.assertEqual(list(self.share.iterdir()), [])
        code, _ = self.tab1.call("/api/run", body={"only": ["B"]})
        self.assertEqual(code, 202)
        s = self.wait_done(self.tab1)
        self.assertEqual({i["name"]: i["status"] for i in s["items"]}, {"B": "ok"})
        self.assertEqual({p.name.split(".")[0] for p in self.share.iterdir()}, {"B"})

    def test_history_and_why_analysis(self):
        # B の TSV を消して失敗させる
        (self.root / "rne" / "B.tsv").unlink()
        code, _ = self.tab1.call("/api/run", body={})
        self.assertEqual(code, 202)
        s = self.wait_done(self.tab2)
        run_id = s["run_id"]
        self.assertTrue(run_id)
        self.assertEqual(s["last_run"]["run_id"], run_id)
        self.assertIn(run_id, s["result"])                      # 失敗の案内に実行番号
        self.assertIn("logging", s)
        code, lst = self.tab2.call("/api/runs")
        self.assertEqual(code, 200)
        self.assertEqual(lst["runs"][0]["run_id"], run_id)
        self.assertEqual(lst["runs"][0]["result"], "partial")
        bad = [i for i in lst["runs"][0]["items"] if i["status"] == "error"]
        self.assertEqual((bad[0]["output"], bad[0]["code"]), ("B", "TSV-002"))
        code, lst = self.tab2.call("/api/runs?failed=1")
        self.assertEqual(len(lst["runs"]), 1)
        code, d = self.tab1.call("/api/runs/detail?id=" + run_id)
        self.assertEqual(code, 200)
        self.assertEqual(d["analysis"]["items"][0]["code"], "TSV-002")
        self.assertTrue(d["analysis"]["items"][0]["candidates"])
        self.assertIn("【なぜなぜ分析】", d["sheet"])
        self.assertTrue(d["record"]["events"])
        code, _ = self.tab1.call("/api/runs/detail?id=../../etc/passwd")
        self.assertEqual(code, 400)
        code, _ = self.tab1.call("/api/runs/detail?id=20200101-000000-NOPC")
        self.assertEqual(code, 404)

    def test_settings_changes_are_logged_and_log_dir_applied(self):
        from app import logsetup
        h = logsetup.AsyncFileHandler(self.paths.logs, self.paths.logs)
        logging.getLogger().addHandler(h)
        logsetup._state["handler"] = h

        def cleanup():
            logging.getLogger().removeHandler(h)
            h.close()
            logsetup._state["handler"] = None
        self.addCleanup(cleanup)
        _, f = self.tab1.call("/api/settings")
        self.assertIn("log", f)
        new_dir = Path(self.tmp.name) / "logshare"
        f["log"]["dir"] = str(new_dir)
        f["log"]["keep_days"] = 30
        f["symnavi"]["dde_timeout_sec"] = 200
        code, r = self.tab1.call("/api/settings", body=f)
        self.assertEqual(code, 200, r)
        _, s = self.tab1.call("/api/status?since=0")
        text = "\n".join(l["line"] for l in s["log"])
        self.assertRegex(text, r"symnavi.dde_timeout_sec: .* → 200")
        self.assertIn("log.keep_days", text)
        # ログの決まり: <出力パス>\rneconverter\ を作ってその中に書く
        self.assertEqual(s["logging"]["target"], str(new_dir / "rneconverter"))
        self.assertIn("rneconverter_", s["logging"]["file"])
        logsetup.flush(5)
        self.assertTrue(list((new_dir / "rneconverter").glob("rneconverter_*.log")))
        self.assertFalse(list(new_dir.glob("*.log")))                 # 保存先の直下には置かない
        # 範囲外は保存しない
        _, f = self.tab1.call("/api/settings")
        f["log"]["keep_days"] = 0
        code, _ = self.tab1.call("/api/settings", body=f)
        self.assertEqual(code, 400)

    def test_bye_needs_token_and_marks_closed(self):
        app = self.holder["app"]
        code, _ = self.tab1.call("/api/bye", body={"token": "wrong", "tab": "t1"}, token=False)
        self.assertEqual(code, 403)
        code, _ = self.tab1.call("/api/bye", body={"token": self.tab1.token, "tab": "t1"}, token=False)
        self.assertEqual(code, 200)
        self.assertIsNotNone(app.closed_at)

    def test_close_hidden_excel(self):
        from app.extract import winwatch
        with mock.patch.object(winwatch, "close_hidden_excel", lambda: {"closed": 2, "failed": 0, "pids": [1, 2]}):
            code, r = self.tab1.call("/api/excel/close-hidden", body={})
            self.assertEqual((code, r["closed"]), (200, 2))
            self.slow = 0.6
            self.tab1.call("/api/run", body={})
            code, r = self.tab2.call("/api/excel/close-hidden", body={})
            self.assertEqual(code, 409)                      # 実行中は終了させない
        self.wait_done(self.tab1)

    def test_hidden_excel_check_has_action(self):
        from app.extract import winwatch
        from app.web import checks
        with mock.patch.object(checks.sys, "platform", "win32"), \
             mock.patch.object(winwatch, "hidden_excel_pids", lambda: [111, 222]):
            from app.config import load_settings
            out = checks.run_checks(load_settings(self.root, self.paths.base))
        ex = [c for c in out if c["item"] == "Excel"]
        self.assertEqual(ex[0]["action"], "close_hidden_excel")
        self.assertIn("2 個", ex[0]["message"])

    def test_boot_probe_for_waiting_screen(self):
        # 待機画面が <script> で読む。トークン無しで読めるが、トークンそのものは返さない
        req = urllib.request.Request(self.url + "/boot.js")
        body = urllib.request.urlopen(req, timeout=5).read().decode("utf-8")
        self.assertIn("window.__rneBootProbe", body)
        self.assertIn(self.url.rstrip("/") + "/", body)
        self.assertNotIn(self.tab1.token, body)
        port = self.url.rsplit(":", 1)[1].strip("/")
        code, _ = self.tab1.call("/boot.js", token=False, host=f"evil.example:{port}")
        self.assertEqual(code, 403)

    def test_data_list_survives_network_error(self):
        # 実機: 配布先に届かず WinError 59（OSError）→ 500 になっていた
        from pathlib import Path as _P
        real = _P.is_file

        def flaky(self_):
            if str(self_).startswith(str(self_test.share)):
                raise OSError(59, "予期しないネットワーク エラーが発生しました。")
            return real(self_)

        self_test = self
        with mock.patch.object(_P, "is_file", flaky):
            code, body = self.tab1.call("/api/data/list")
        self.assertEqual(code, 200, body)
        self.assertTrue(all(not i["exists"] or i["where"] != "配布先" for i in body["items"]))

    def test_log_since(self):
        _, s = self.tab1.call("/api/status?since=0")
        seq = s["log_seq"]
        self.tab1.call("/api/run", body={})
        self.wait_done(self.tab1)
        _, s2 = self.tab1.call(f"/api/status?since={seq}")
        self.assertTrue(all(l["seq"] > seq for l in s2["log"]))
        self.assertTrue(s2["log"])

    def test_cancel_from_other_tab(self):
        self.slow = 1.0
        self.tab1.call("/api/run", body={})
        time.sleep(0.3)
        code, r = self.tab2.call("/api/cancel", body={})
        self.assertTrue(r["cancelled"])
        s = self.wait_done(self.tab1)
        self.assertEqual(s["rc"], 1)
        self.assertIn("利用者が中断しました", s["last_run"]["errors"])

    def test_run_blocked_by_checks(self):
        _, f = self.tab1.call("/api/settings")
        f["output"]["save_dir"] = str(self.share / "nowhere")
        self.tab1.call("/api/settings", body=f)
        code, r = self.tab1.call("/api/run", body={})
        self.assertEqual(code, 400)
        self.assertTrue(any(c["level"] == "error" and c["item"] == "出力先" for c in r["checks"]))
        _, s = self.tab1.call("/api/status?since=0")
        self.assertFalse(s["running"])
        self.assertEqual(s["job_id"], 0)

    def test_check_reports_missing_rne(self):
        (self.root / "rne" / "B.tsv").unlink()
        _, r = self.tab1.call("/api/check")
        by = {c["item"]: c["level"] for c in r["checks"]}
        self.assertEqual(by["A"], "ok")
        self.assertEqual(by["B"], "warn")

    def test_fs_listing(self):
        code, r = self.tab1.call("/api/fs?path=" + urllib.request.quote(str(self.root / "rne")) + "&ext=.rne")
        self.assertEqual(code, 200)
        self.assertEqual(r["files"], ["A.RNE", "B.RNE"])
        code, r = self.tab1.call("/api/fs?path=" + urllib.request.quote(str(self.root / "nai")))
        self.assertEqual(code, 400)

    # ---------- 起動の速さ・進み具合 ----------
    def test_boot_state_reaches_100_with_url(self):
        js = (self.paths.runtime / "boot_state.js").read_text(encoding="utf-8")
        data = json.loads(js[js.index("(") + 1: js.rindex(")")])
        self.assertEqual((data["pct"], data["url"]), (100, self.url))
        self.assertEqual(data["error"], "")

    def test_local_probe_ignores_proxy_settings(self):
        import os
        # 社内プロキシが 127.0.0.1 を除外していない状況（プロキシは届かない先）
        dead = {"http_proxy": "http://127.0.0.1:9", "HTTP_PROXY": "http://127.0.0.1:9", "no_proxy": "", "NO_PROXY": ""}
        with mock.patch.dict(os.environ, dead):
            t0 = time.time()
            info = web_server._probe(self.url, "RNEWebTest")
            self.assertIsNotNone(info)
            self.assertLess(time.time() - t0, 1.0)
            # 素の urllib はプロキシへ行って失敗する（直す前の動き）
            with self.assertRaises(Exception):
                urllib.request.build_opener().open(self.url + "api/health", timeout=1)

    def test_second_launch_reports_ready_to_waiting_screen(self):
        (self.paths.runtime / "boot_state.js").unlink()
        rc = web_server.serve(self.root, self.paths, "RNEWebTest", open_browser=False, port=0)
        self.assertEqual(rc, 0)
        js = (self.paths.runtime / "boot_state.js").read_text(encoding="utf-8")
        self.assertIn('"pct": 100', js)
        self.assertIn(self.url, js)

    # ---------- RNE ファイルの指定 ----------
    def test_resolve_rne_rows(self):
        absolute = str(self.root / "rne" / "B.RNE")
        code, r = self.tab1.call("/api/rne/resolve", body={"rne_dir": "{APP_ROOT}/rne",
                                                           "rows": ["A.RNE", "NAI.RNE", absolute, ""]})
        self.assertEqual(code, 200)
        self.assertEqual([i["state"] for i in r["items"]], ["ok", "missing", "ok", "empty"])
        self.assertEqual(r["items"][0]["path"], str(self.root / "rne" / "A.RNE"))
        self.assertEqual(r["items"][2]["path"], absolute)          # フルパスはそのまま
        # 保存前の RNE フォルダでも確かめられる
        other = self.root / "other"
        other.mkdir()
        (other / "A.RNE").write_text("x", encoding="utf-8")
        _, r = self.tab1.call("/api/rne/resolve", body={"rne_dir": str(other), "rows": ["A.RNE", "B.RNE"]})
        self.assertEqual([i["state"] for i in r["items"]], ["ok", "missing"])

    def test_run_uses_full_path_rne(self):
        # 別フォルダの RNE をフルパスで指定しても実行できる（tsv_dir では出力名の TSV を読む）
        _, f = self.tab1.call("/api/settings")
        elsewhere = self.root / "elsewhere"
        elsewhere.mkdir()
        (elsewhere / "X.RNE").write_text("x", encoding="utf-8")
        f["rne_list"][0]["rne"] = str(elsewhere / "X.RNE")
        code, _ = self.tab1.call("/api/settings", body=f)
        self.assertEqual(code, 200)
        _, chk = self.tab1.call("/api/check")
        self.assertTrue(any(c["item"] == "A" and c["level"] == "ok" for c in chk["checks"]), chk)

    # ---------- データ確認 ----------
    def test_data_check(self):
        _, lst = self.tab1.call("/api/data/list")
        self.assertEqual([(i["name"], i["exists"]) for i in lst["items"]], [("A", False), ("B", False)])
        code, r = self.tab1.call("/api/data/rows?name=A")
        self.assertEqual(code, 404)                       # まだ作っていない
        self.tab1.call("/api/run", body={})
        self.wait_done(self.tab1)
        _, lst = self.tab2.call("/api/data/list")
        a = lst["items"][0]
        self.assertEqual((a["exists"], a["rows"], a["where"]), (True, 4, "配布先"))
        self.assertTrue(a["generated_at"])
        code, r = self.tab2.call("/api/data/rows?name=A&sort=" + urllib.request.quote("引当数量") + "&dir=desc")
        self.assertEqual(code, 200, r)
        col = r["columns"].index("引当数量")
        self.assertEqual([row[col] for row in r["rows"]], [1000, 4, 2, 0])
        self.assertEqual((r["sort"], r["direction"], r["total"], r["table"]), ("引当数量", "desc", 4, "仕掛"))
        code, r = self.tab2.call("/api/data/rows?name=A&q=" + urllib.request.quote("1.5/1M"))
        self.assertEqual(r["total"], 1)
        code, r = self.tab2.call("/api/data/rows?name=../../etc")
        self.assertEqual(code, 400)                       # RNE 一覧の出力名しか開けない
        code, r = self.tab2.call("/api/data/rows?name=A&offset=x")
        self.assertEqual(code, 400)
        # 配布先に届かなくなったら、この PC の控えを読む
        for f in self.share.glob("A.*"):
            f.unlink()
        _, lst = self.tab1.call("/api/data/list")
        self.assertEqual(lst["items"][0]["where"], "この PC の控え")
        code, r = self.tab1.call("/api/data/rows?name=A")
        self.assertEqual((code, r["total"]), (200, 4))

    # ---------- 多重起動・終了 ----------
    def test_second_launch_reuses_running_server(self):
        rc = web_server.serve(self.root, self.paths, "RNEWebTest", open_browser=False, port=0)
        self.assertEqual(rc, 0)
        code, h = self.tab1.call("/api/health", token=False)
        self.assertEqual(code, 200)                  # 元のサーバーは生きている
        self.assertEqual(h["instance"], self.tab1.instance)

    def test_second_launch_replaces_old_build(self):
        # フォルダを新しい版に入れ替えた後の起動: 古い版の画面は終了させ、新しい版で起動し直す
        from app import buildinfo
        holder2, ready2 = {}, threading.Event()
        with mock.patch.object(buildinfo, "current", lambda: "newbuild"):
            th = threading.Thread(target=lambda: web_server.serve(
                self.root, self.paths, "RNEWebTest", open_browser=False, port=0, ready=ready2, holder=holder2), daemon=True)
            th.start()
            self.assertTrue(ready2.wait(20), "新しい版が起動しない")
        try:
            self.thread.join(10)
            self.assertFalse(self.thread.is_alive())                 # 古い版の画面は終わった
            new = Client(holder2["url"])
            code, h = new.call("/api/health", token=False)
            self.assertEqual((code, h["build"]), (200, "newbuild"))
            self.assertNotEqual(new.instance, self.tab1.instance)
        finally:
            holder2["app"].request_shutdown("test")
            th.join(10)

    def test_second_launch_keeps_old_build_while_running(self):
        from app import buildinfo
        self.slow = 1.5
        self.tab1.call("/api/run", body={})
        with mock.patch.object(buildinfo, "current", lambda: "newbuild"):
            rc = web_server.serve(self.root, self.paths, "RNEWebTest", open_browser=False, port=0)
        self.assertEqual(rc, 0)
        code, h = self.tab1.call("/api/health", token=False)
        self.assertEqual(h["instance"], self.tab1.instance)        # 実行中は入れ替えない
        self.wait_done(self.tab1)

    def test_shutdown_refuses_while_running_then_force(self):
        self.slow = 1.0
        self.tab1.call("/api/run", body={})
        code, r = self.tab2.call("/api/shutdown", body={})
        self.assertEqual(code, 409)
        code, r = self.tab2.call("/api/shutdown", body={"force": True})
        self.assertEqual(code, 200)
        self.thread.join(20)
        self.assertFalse(self.thread.is_alive())
        self.assertFalse((self.paths.runtime / "server.json").exists())
        self.assertFalse((self.paths.runtime / "web.lock").exists())

    def test_idle_exit(self):
        app = self.holder["app"]
        app.idle_exit_sec = 1
        app.last_seen = time.time() - 10
        # idle_watch は 15 秒ごとなので、ここでは判定だけ直接呼ぶ
        with mock.patch("time.sleep", lambda s: None):
            t = threading.Thread(target=app.idle_watch, daemon=True)
            t.start()
            t.join(5)
        self.thread.join(10)
        self.assertFalse(self.thread.is_alive())
        self.assertEqual(app.shutdown_reason, "idle")


if __name__ == "__main__":
    unittest.main()
