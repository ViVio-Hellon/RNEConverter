"""ブラウザ画面のサーバー（標準ライブラリの http.server のみ）。

【多重起動】  web.lock を取れたプロセスだけがサーバーになる。2 つ目の起動は、
             動いているサーバーの /api/health でアプリ ID を確かめてから、
             その画面をブラウザで開いて終わる（新しいサーバーは立てない）。
【複数タブ】  実行状態はサーバーに 1 つ。どのタブも同じ進捗を見る。
             実行中にもう一度「実行」を押しても 409 で弾き、今の実行を見せる。
             設定は revision で守る。別のタブが先に保存していたら 409 にして上書きしない。
【放置】      DB や共有フォルダの接続は持たない（実行のたびに開閉）。
             画面をすべて閉じたら（画面が閉じる時に /api/bye で知らせる）、少し待って自動で終わる。
             画面が開いたまま問い合わせが来ない時（ブラウザが裏のタブを眠らせた等）は、
             idle_exit_minutes（既定 12 時間）待ってから終わる。PC のスリープ中は数えない
             （復帰した時点から数え直す。復帰した瞬間に終わって、画面がつながらなくなるのを防ぐ）。
【安全】      127.0.0.1 だけで待ち受ける。Host ヘッダーを確かめ、API には起動ごとの
             トークンを要求する（他のサイトのページからこのツールを操作させない）。
"""
from __future__ import annotations

import json
import logging
import os
import secrets
import socket
import sys
import threading
import time
import urllib.request
from datetime import datetime
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Dict, Optional, Tuple
from urllib.parse import parse_qs, urlparse

from .. import __version__, bootstate, buildinfo, config_store, diagnose, instance, logsetup, runlog
from ..config import ConfigError, load_settings
from ..locking import LocalLock, LockHeld, kill_pid, pid_alive, read_lock, same_process
from ..paths import AppPaths
from . import settings_api
from .checks import has_blocking, run_checks
from .state import JobState, LogBuffer, WebReporter

log = logging.getLogger("rneconverter.web")

STATIC = Path(__file__).resolve().parent / "static"
CONTENT_TYPES = {".html": "text/html; charset=utf-8", ".js": "text/javascript; charset=utf-8",
                 ".css": "text/css; charset=utf-8", ".svg": "image/svg+xml", ".ico": "image/x-icon"}
DEFAULT_PORT = 8741


class WebApp:
    def __init__(self, app_root: Path, paths: AppPaths, app_id: str) -> None:
        self.app_root = app_root
        self.paths = paths
        self.app_id = app_id
        self.state = JobState()
        self.logbuf = LogBuffer()
        self.token = secrets.token_urlsafe(24)
        self.instance = f"{os.getpid()}-{int(time.time())}-{secrets.token_hex(3)}"
        self.started_at = datetime.now().isoformat(timespec="seconds")
        self.last_seen = time.time()
        self.httpd: Optional[ThreadingHTTPServer] = None
        self.port = 0
        self.idle_exit_sec = 12 * 60 * 60
        self.tabs: Dict[str, float] = {}     # 開いている画面（タブ）→ 最後に問い合わせた時刻
        self.closed_at: Optional[float] = None   # 最後の画面が閉じられた時刻（/api/bye）
        self._last_tick: Optional[float] = None
        self.shutdown_reason = ""
        self.build = buildinfo.current()
        self.mode = "browser"          # "browser"（Start.vbs・ポート）/ "desktop"（exe・標準入出力）
        self.stopper: Optional[Any] = None   # 受け付けを止める関数（ブラウザ版は httpd.shutdown）

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.port}/" if self.mode == "browser" else "http://app.localhost/"

    def allowed_hosts(self) -> Tuple[str, ...]:
        """受け付ける Host。ほかのサイトのページから操作させない（DNS リバインディング対策）。"""
        if self.mode == "desktop":
            # exe の中の宛先（Windows の WebView2 は app.localhost、ほかは app://localhost）。ネットワークは通らない
            return ("app.localhost", "localhost")
        return (f"127.0.0.1:{self.port}", f"localhost:{self.port}")

    # ---------- 実行 ----------
    def start_run(self, only: Optional[list], started_by: str) -> Tuple[int, Dict[str, Any]]:
        try:
            s = load_settings(self.app_root, self.paths.base)
            err = None
        except ConfigError as e:
            s, err = None, e
        if only is not None and s is not None:
            names = {r.output for r in s.rne_list if r.enabled}
            if not only:
                return 400, {"error": "作るファイルが選ばれていません。1 つ以上チェックを付けてください。"}
            unknown = [n for n in only if n not in names]
            if unknown:
                return 400, {"error": f"選んだファイルが今の設定にありません: {', '.join(unknown)}。画面を読み直してください。"}
        checks = run_checks(s, err)
        if has_blocking(checks):
            return 400, {"error": "実行できません。下の確認結果を直してください。", "checks": checks}
        job_id = self.state.try_start(started_by)
        if job_id is None:
            return 409, {"error": "すでに実行中です（別のタブか、この画面から開始されています）。進捗を表示します。",
                         "status": self.state.snapshot()}
        t = threading.Thread(target=self._run_thread, args=(s, only), name=f"job-{job_id}", daemon=True)
        self.state.thread = t
        t.start()
        return 202, {"job_id": job_id, "checks": checks}

    def _run_thread(self, s, only) -> None:
        from ..main import run_job
        rc = 1
        rep = WebReporter(self.state)
        recorder = runlog.RunRecorder(trigger="web", started_by=self.state.started_by)
        self.state.update(run_id=recorder.run_id)
        try:
            with LocalLock(self.paths.runtime, name="app.lock"):
                rc = run_job(s, self.paths, rep, only=only or None, cancel=self.state.cancel, recorder=recorder)
        except LockHeld as e:
            rep.fail(f"{e}（start.bat など別の起動で実行中です）")
            rc = 3
        except Exception as e:  # noqa: BLE001
            log.exception("実行中に予期しないエラー")
            rep.fail(f"{type(e).__name__}: {e}")
            rc = 1
        finally:
            self.state.finish(rc)

    def cancel(self) -> Dict[str, Any]:
        if not self.state.running:
            return {"cancelled": False, "message": "実行していません"}
        self.state.cancel.set()
        from ..extract.symnavi import kill_children
        n = kill_children()
        log.warning("画面から中断されました（終了させた子プロセス: %d）", n)
        return {"cancelled": True}

    # ---------- 状態 ----------
    def last_run(self) -> Optional[Dict[str, Any]]:
        p = self.paths.runtime / "last_run.json"
        try:
            rec = json.loads(p.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return None
        return {"started": rec.get("started"), "finished": rec.get("finished"), "run_id": rec.get("run_id"),
                "result": rec.get("result"), "errors": rec.get("errors", [])[:20],
                "results": [r for r in rec.get("results", []) if "output" in r][:50]}

    def status(self, since: int) -> Dict[str, Any]:
        last, lines = self.logbuf.since(since)
        snap = self.state.snapshot()
        snap.update({
            "instance": self.instance,
            "log_seq": last,
            "log": lines,
            "settings_revision": settings_api.revision(self.app_root, self.paths.base),
            "last_run": self.last_run(),
            "server_time": datetime.now().isoformat(timespec="seconds"),
            "logging": logsetup.status(),
        })
        return snap

    # ---------- 必要なもの（入力と出力） ----------
    def requirements(self) -> Dict[str, Any]:
        """保存済みの設定で、実行に要るもの（RNE・SymNavi・ログイン・出力先）がそろっているか、何が作られるか。"""
        from ..config import expand_path
        from .checks import NET_TIMEOUT_SEC, _TimedOut, _within, _writable, is_dir_safe, is_file_safe, resolve_rne
        form = settings_api.load_form(self.app_root, self.paths.base)
        res = form["resolved"]

        def state_of(fn, timeout: float = 3.0) -> str:
            try:
                return "ok" if _within(fn, timeout) else "missing"
            except _TimedOut:
                return "timeout"

        mode = form["extract"]["mode"]
        items = []
        rne_dir = Path(res["rne_dir"])
        items.append({"key": "rne_dir", "label": "RNE ファイルのフォルダ", "value": str(rne_dir),
                      "state": state_of(lambda: is_dir_safe(rne_dir)), "where": "参照先"})
        if mode == "symnavi":
            exe = Path(form["symnavi"]["exe"] or "")
            items.append({"key": "symnavi", "label": "SymNavi.exe", "value": str(exe),
                          "state": state_of(lambda: is_file_safe(exe)), "where": "参照先"})
            cred = form["credentials"]
            items.append({"key": "cred", "label": "SymNavi のログイン",
                          "value": (f"ID {cred['id']}" if cred["id"] else "ID 未登録")
                                   + ("・パスワード登録済み" if cred["has_password"] else "・パスワード未登録"),
                          "state": "ok" if cred["id"] and cred["has_password"] else "missing", "where": "認証"})
        save_dir = Path(res["save_dir"]) if res["save_dir"] else None
        if save_dir is None:
            sd_state = "missing"
        else:
            sd_state = state_of(lambda: is_dir_safe(save_dir), NET_TIMEOUT_SEC)
            if sd_state == "ok":
                try:
                    sd_state = "ok" if _within(lambda: _writable(save_dir) is None, NET_TIMEOUT_SEC) else "readonly"
                except _TimedOut:
                    sd_state = "timeout"
        items.append({"key": "save_dir", "label": "出力先（配布先フォルダ）", "value": str(save_dir or "（未設定）"),
                      "state": sd_state, "where": "出力先"})
        outputs = []
        for r in form["rne_list"]:
            name = str(r.get("output") or "")
            rp = resolve_rne(rne_dir, str(r.get("rne") or "")) if r.get("rne") else None
            files = []
            if save_dir is not None and name:
                o = form["output"]
                if o.get("write_sqlite", True):
                    files.append(str(save_dir / f"{name}.sqlite3"))
                if o.get("also_write_csv"):
                    files.append(str(save_dir / f"{name}.csv"))
                if o.get("also_write_parquet"):
                    files.append(str(save_dir / f"{name}.parquet"))
                if o.get("write_sqlite", True) and o.get("write_pointer"):
                    files.append(str(save_dir / f"{name}.current.json"))
            outputs.append({"output": name, "enabled": bool(r.get("enabled", True)), "rne": r.get("rne") or "",
                            "rne_path": str(rp or ""), "rne_state": state_of(lambda p=rp: is_file_safe(p)) if rp else "missing",
                            "files": files})
        enabled = [o for o in outputs if o["enabled"]]
        ready = all(i["state"] == "ok" for i in items) and bool(enabled) and all(o["rne_state"] == "ok" for o in enabled)
        return {"items": items, "outputs": outputs, "ready": ready, "mode": mode,
                "data_dir": res.get("data_dir", str(self.paths.base)), "user_settings": res.get("user_settings", "")}

    # ---------- 履歴（実行記録・なぜなぜ） ----------
    def _log_dirs(self) -> Tuple[Path, Path]:
        cfg = logsetup.read_log_config(self.app_root, self.paths.base)
        return Path(cfg["dir"]), self.paths.logs

    def runs(self, q: Dict[str, list]) -> Dict[str, Any]:
        target, local = self._log_dirs()
        g = lambda k, d="": (q.get(k) or [d])[0]  # noqa: E731
        try:
            limit = max(1, min(1000, int(g("limit", "200") or 200)))
        except ValueError:
            limit = 200
        res = runlog.list_runs(target, local, limit=limit, failed_only=g("failed") == "1", host=g("host"))
        for r in res["runs"]:
            for it in r.get("items", []):
                if it.get("code"):
                    it["title"] = diagnose.title_of(it["code"])
        res.update({"dir": str(target), "local": str(local), "this_host": logsetup.host_name()})
        return res

    def run_detail(self, run_id: str) -> Tuple[int, Dict[str, Any]]:
        target, local = self._log_dirs()
        try:
            rec = runlog.load_run(run_id, target, local)
        except ValueError as e:
            return 400, {"error": str(e)}
        history = runlog.list_runs(target, local, limit=100000)["runs"]
        if rec is None:
            summ = next((r for r in history if r.get("run_id") == run_id), None)
            if summ is None:
                return 404, {"error": f"実行記録が見つかりません: {run_id}"}
            # 一覧（index）には残っているが、詳しい記録のファイルが無い。分かる範囲（要約）で見せる
            rec = {k: summ.get(k) for k in ("run_id", "host", "user", "version", "build", "trigger", "started",
                                            "finished", "seconds", "result", "rc", "errors")}
            rec["items"] = [{"output": i.get("output"), "status": i.get("status"), "rows": i.get("rows"),
                             "seconds": i.get("seconds"), "phases": [],
                             "error": ({"code": i.get("code"), "phase": i.get("phase"), "message": i.get("message")}
                                       if i.get("code") else None)} for i in summ.get("items", [])]
            rec["events"] = []
            rec["summary_only"] = (f"詳しい記録のファイルが見つからないため、一覧に残っている要約だけを表示しています"
                                   f"（{target / 'runs' / run_id[:6] / (run_id + '.json')}）。")
        cache: Dict[str, Any] = {}

        def load(rid: str) -> Optional[Dict[str, Any]]:
            if rid not in cache:
                cache[rid] = runlog.load_run(rid, target, local)
            return cache[rid]

        analysis = diagnose.analyze(rec, history, load)
        return 200, {"record": rec, "analysis": analysis, "sheet": diagnose.sheet_text(rec, analysis),
                     "phases": diagnose.PHASES}

    # ---------- RNE ファイルの場所 ----------
    def resolve_rne(self, data: Dict[str, Any]) -> Dict[str, Any]:
        """設定タブの入力（保存前でもよい）から、各 RNE ファイルの実際の場所と有無を返す。"""
        from ..config import expand_path
        from .checks import NET_TIMEOUT_SEC, _TimedOut, _within, resolve_rne
        rne_dir = Path(expand_path(str(data.get("rne_dir") or ""), self.app_root, self.paths.base))
        out = []
        for name in (data.get("rows") or [])[:50]:
            name = str(name or "").strip()
            if not name:
                out.append({"rne": "", "path": "", "exists": False, "state": "empty"})
                continue
            p = resolve_rne(rne_dir, name)
            try:
                hit = bool(_within(p.is_file, 3.0))
                state = "ok" if hit else "missing"
            except _TimedOut:
                hit, state = False, "timeout"
            out.append({"rne": name, "path": str(p), "exists": hit, "state": state})
        return {"rne_dir": str(rne_dir), "items": out}

    # ---------- データ確認 ----------
    def _data_files(self) -> Dict[str, Dict[str, Any]]:
        """出力名 → 開くファイル。**RNE 一覧の出力名だけ**（任意のパスは開かせない）。

        配布先に届かなければ、この PC の控え（%LOCALAPPDATA%\\…\\backup）を出す。
        """
        from ..store.publisher import resolve_current
        from .checks import _TimedOut, _within, is_file_safe
        raw = config_store.load_raw_settings(self.app_root)
        from ..config import expand_path
        save_dir = expand_path((raw.get("output") or {}).get("save_dir", ""), self.app_root, self.paths.base)
        out: Dict[str, Dict[str, Any]] = {}
        for r in config_store.load_raw_rne_list(self.app_root):
            name = str(r.get("output") or "").strip()
            if not name:
                continue
            cands = []
            if save_dir:
                try:   # 共有フォルダが届かないと、ここでも止まる・OSError になることがある
                    cur = _within(lambda n=name: resolve_current(Path(save_dir), n), 3.0)
                except (_TimedOut, OSError):
                    cur = Path(save_dir) / f"{name}.sqlite3"
                cands.append((cur, "配布先"))
            cands.append((self.paths.backup / f"{name}.sqlite3", "この PC の控え"))
            hit, note = None, ""
            for cand, where in cands:
                try:
                    if _within(lambda c=cand: is_file_safe(c), 3.0):
                        hit = (cand, where)
                        break
                except _TimedOut:
                    note = f"{where}（{cand.parent}）の応答がありません"
            out[name] = {"name": name, "enabled": bool(r.get("enabled", True)),
                         "path": str(hit[0]) if hit else str(cands[0][0]),
                         "where": hit[1] if hit else "", "exists": bool(hit), "note": note}
        return out

    def data_list(self) -> Dict[str, Any]:
        from ..store import browse
        items = []
        for name, f in self._data_files().items():
            item = dict(f)
            if f["exists"]:
                p = Path(f["path"])
                try:
                    st = p.stat()
                    item["size"] = st.st_size
                    item["modified"] = datetime.fromtimestamp(st.st_mtime).isoformat(timespec="seconds")
                    m = browse.meta(p)
                    item["rows"] = int(m["row_count"]) if m.get("row_count", "").isdigit() else None
                    item["generated_at"] = m.get("generated_at")
                    item["source_rne"] = m.get("source_rne")
                except Exception as e:  # noqa: BLE001
                    item["error"] = f"読めません: {e}"
            items.append(item)
        return {"items": items}

    def data_rows(self, name: str, q: Dict[str, list]) -> Tuple[int, Dict[str, Any]]:
        from ..store import browse
        files = self._data_files()
        f = files.get(name)
        if not f:
            return 400, {"error": f"出力名がありません: {name}"}
        if not f["exists"]:
            return 404, {"error": f"{name} はまだ作られていません（{f['path']}）。実行タブで実行してください。"}
        g = lambda k, d="": (q.get(k) or [d])[0]  # noqa: E731
        try:
            res = browse.page(Path(f["path"]), table=g("table"), query=g("q"), sort=g("sort"),
                              direction=g("dir", "asc"), offset=int(g("offset", "0") or 0),
                              limit=int(g("limit", "200") or 200))
        except ValueError:
            return 400, {"error": "offset / limit は数値で指定してください"}
        except Exception as e:  # noqa: BLE001
            return 500, {"error": f"{name} を読めません: {e}"}
        res.update({"name": name, "path": f["path"], "where": f["where"]})
        return 200, res

    # ---------- 終了 ----------
    def request_shutdown(self, reason: str) -> None:
        self.shutdown_reason = reason

        def _stop() -> None:
            time.sleep(0.3)  # 応答を返し切ってから止める
            if self.state.running:
                self.state.cancel.set()
                from ..extract.symnavi import kill_children
                kill_children()
                if self.state.thread:
                    self.state.thread.join(timeout=15)
            if self.stopper is not None:
                self.stopper()
            elif self.httpd:
                self.httpd.shutdown()

        threading.Thread(target=_stop, daemon=True).start()

    # 画面がすべて閉じられてから終わるまでの猶予（再読み込み・同じ画面の開き直しはこの間につながる）
    CLOSED_GRACE_SEC = 120
    # 見張りの間隔。これより大きく時間が飛んだら、PC がスリープしていたとみなす
    WATCH_SEC = 15
    SLEEP_GAP_SEC = 90

    def seen(self, tab: str = "") -> None:
        """画面から問い合わせがあった（tab = 画面ごとの番号）。"""
        now = time.time()
        self.last_seen = now
        if tab:
            self.tabs[tab[:40]] = now
            self.closed_at = None

    def bye(self, tab: str) -> None:
        """画面が閉じられた（pagehide）。全部閉じたら、猶予のあとに終わる。"""
        self.tabs.pop(tab[:40], None)
        if not self.tabs:
            self.closed_at = time.time()
            log.info("画面がすべて閉じられました。%d 秒たっても開かれなければ終了します", self.CLOSED_GRACE_SEC)

    def idle_check(self, now: float) -> Optional[str]:
        """終わる理由（終わらないなら None）。見張りから 1 回ずつ呼ぶ。"""
        if self._last_tick is not None and now - self._last_tick > self.SLEEP_GAP_SEC:
            # PC のスリープ（または長い停止）から戻った。止まっていた間は数えない
            log.info("PC がスリープから戻ったとみられます（約 %d 分止まっていました）。画面からの問い合わせを待ち直します",
                     int((now - self._last_tick) // 60))
            self.last_seen = now
            if self.closed_at is not None:
                self.closed_at = now
        self._last_tick = now
        if self.state.running:
            self.last_seen = now
            return None
        if self.closed_at is not None and not self.tabs and now - self.closed_at > self.CLOSED_GRACE_SEC \
                and now - self.last_seen > self.CLOSED_GRACE_SEC:
            return "closed"
        if self.idle_exit_sec > 0 and now - self.last_seen > self.idle_exit_sec:
            return "idle"
        return None

    def idle_watch(self) -> None:
        while True:
            time.sleep(self.WATCH_SEC)
            if self.httpd is None:
                return
            why = self.idle_check(time.time())
            if why == "closed":
                log.info("画面がすべて閉じられたため終了します")
            elif why == "idle":
                log.info("画面からの問い合わせが %d 分なかったため終了します（画面が開いたまま応答しない）", self.idle_exit_sec // 60)
            if why:
                self.request_shutdown(why)
                return


# ---------- 画面からの要求（通信の方法から切り離した処理） ----------
# ブラウザ版は http.server（127.0.0.1 のポート）から、デスクトップ版は標準入出力（bridge）から、同じ handle() を呼ぶ。
MAX_BODY = 2_000_000
_SECURITY_HEADERS = {"Cache-Control": "no-store", "X-Content-Type-Options": "nosniff", "Referrer-Policy": "no-referrer"}
_PAGE_CSP = ("default-src 'self'; style-src 'self'; script-src 'self'; "
             "img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'")


class Request:
    """画面からの要求 1 件。headers の名前は小文字にそろえる。"""

    def __init__(self, method: str, target: str, headers: Dict[str, str], body: bytes = b"") -> None:
        u = urlparse(target)
        self.method = method.upper()
        self.path = u.path or "/"
        self.query = u.query
        self.headers = {str(k).lower(): str(v) for k, v in headers.items()}
        self.body = body

    def header(self, name: str) -> str:
        return self.headers.get(name.lower(), "")


class Response:
    def __init__(self, status: int, body: bytes, ctype: str, extra: Optional[Dict[str, str]] = None) -> None:
        self.status = status
        self.body = body
        self.ctype = ctype
        self.extra = extra or {}

    def header_list(self) -> list:
        h = [("Content-Type", self.ctype)] + list(_SECURITY_HEADERS.items()) + list(self.extra.items())
        return h


def _text(code: int, msg: bytes) -> Response:
    return Response(code, msg, "text/plain; charset=utf-8")


def _json(code: int, obj: Any) -> Response:
    return Response(code, settings_api.to_json(obj), "application/json; charset=utf-8")


def _json_body(req: Request) -> Dict[str, Any]:
    if len(req.body) > MAX_BODY:
        raise ValueError("送信内容が大きすぎます")
    raw = req.body or b"{}"
    try:
        data = json.loads(raw.decode("utf-8") or "{}")
    except ValueError:
        raise ValueError("送信内容が JSON ではありません")
    if not isinstance(data, dict):
        raise ValueError("送信内容の形が不正です")
    return data


def handle(app: "WebApp", req: Request) -> Response:
    """要求 1 件に答える（ブラウザ版・デスクトップ版の共通の入口）。"""
    if req.method == "GET":
        return _handle_get(app, req)
    if req.method == "POST":
        return _handle_post(app, req)
    return _text(405, b"method not allowed")


def _host_ok(app: "WebApp", req: Request) -> bool:
    return req.header("Host").lower() in app.allowed_hosts()


def _guard(app: "WebApp", req: Request, api: bool) -> Optional[Response]:
    """守り（Host・トークン）。通さない時はその応答を返す。"""
    if not _host_ok(app, req):
        return _text(403, b"forbidden host")
    if api and not secrets.compare_digest(req.header("X-App-Token"), app.token):
        return _json(403, {"error": "画面の有効期限が切れました。ページを再読み込みしてください。", "reload": True})
    app.seen(req.header("X-Tab-Id"))
    return None


def _handle_get(app: "WebApp", req: Request) -> Response:
    if req.path == "/boot.js":
        # 待機画面（file:// のページ）が <script> で読む。起動していることと画面の URL だけを返す（トークンは返さない）
        if not _host_ok(app, req):
            return _text(403, b"forbidden host")
        info = {"rne": True, "app_id": app.app_id, "url": app.url, "instance": app.instance, "version": __version__}
        body = ("window.__rneBootProbe && window.__rneBootProbe(" + json.dumps(info, ensure_ascii=False) + ");\n")
        return Response(200, body.encode("utf-8"), "text/javascript; charset=utf-8")
    if req.path == "/api/health":
        if not _host_ok(app, req):
            return _text(403, b"forbidden host")
        return _json(200, {"app_id": app.app_id, "version": __version__, "build": app.build, "pid": os.getpid(),
                           "ready": True, "instance": app.instance, "started": app.started_at,
                           "running": app.state.running, "mode": app.mode})
    if req.path.startswith("/api/"):
        denied = _guard(app, req, api=True)
        if denied:
            return denied
        q = parse_qs(req.query)
        try:
            if req.path == "/api/status":
                return _json(200, app.status(int((q.get("since") or ["0"])[0] or 0)))
            if req.path == "/api/settings":
                return _json(200, settings_api.load_form(app.app_root, app.paths.base))
            if req.path == "/api/check":
                try:
                    s, err = load_settings(app.app_root, app.paths.base), None
                except ConfigError as e:
                    s, err = None, e
                return _json(200, {"checks": run_checks(s, err)})
            if req.path == "/api/requirements":
                return _json(200, app.requirements())
            if req.path == "/api/runs":
                return _json(200, app.runs(q))
            if req.path == "/api/runs/detail":
                code, body = app.run_detail((q.get("id") or [""])[0])
                return _json(code, body)
            if req.path == "/api/data/list":
                return _json(200, app.data_list())
            if req.path == "/api/data/rows":
                code, body = app.data_rows((q.get("name") or [""])[0], q)
                return _json(code, body)
            if req.path == "/api/fs":
                exts = tuple(e.lower() for e in (q.get("ext") or [".rne"])[0].split(",") if e)
                return _json(200, settings_api.list_dir((q.get("path") or [""])[0], exts))
        except settings_api.SettingsInputError as e:
            return _json(400, {"error": str(e)})
        except Exception as e:  # noqa: BLE001
            log.exception("画面からの問い合わせで予期しないエラー: GET %s", req.path)
            return _json(500, {"error": f"予期しないエラー: {type(e).__name__}: {e}（ログに詳細）"})
        return _json(404, {"error": "not found"})
    # 画面
    denied = _guard(app, req, api=False)
    if denied:
        return denied
    name = "index.html" if req.path in ("/", "/index.html") else req.path.lstrip("/")
    target = (STATIC / name).resolve()
    if STATIC not in target.parents or not target.is_file():
        return _text(404, b"not found")
    body = target.read_bytes()
    if target.name == "index.html":
        body = (body.decode("utf-8")
                .replace("{{TOKEN}}", app.token)
                .replace("{{INSTANCE}}", app.instance)
                .replace("{{MODE}}", app.mode)
                .replace("{{VERSION}}", f"{__version__} ({app.build})")).encode("utf-8")
    csp = _PAGE_CSP
    if app.mode == "desktop":
        # 窓（exe）とのやりとり（Tauri の ipc）だけを足す。ネットワークは通らない
        csp = csp.replace("connect-src 'self'", "connect-src 'self' ipc: http://ipc.localhost")
    return Response(200, body, CONTENT_TYPES.get(target.suffix, "application/octet-stream"),
                    {"Content-Security-Policy": csp})


def _handle_post(app: "WebApp", req: Request) -> Response:
    if req.path == "/api/bye":
        # 画面が閉じる時の知らせ（navigator.sendBeacon はヘッダーを付けられないので、トークンは本文で受ける）
        if not _host_ok(app, req):
            return _text(403, b"forbidden host")
        try:
            data = _json_body(req)
        except ValueError as e:
            return _json(400, {"error": str(e)})
        if not secrets.compare_digest(str(data.get("token") or ""), app.token):
            return _json(403, {"error": "token"})
        app.bye(str(data.get("tab") or ""))
        return _json(200, {"ok": True})
    denied = _guard(app, req, api=True)
    if denied:
        return denied
    try:
        data = _json_body(req)
    except ValueError as e:
        return _json(400, {"error": str(e)})
    try:
        if req.path == "/api/settings":
            current = settings_api.revision(app.app_root, app.paths.base)
            if data.get("revision") != current:
                return _json(409, {"error": "別のタブ（または別の操作）で設定が保存されています。"
                                            "最新を読み込んでから、もう一度変更してください。",
                                   "revision": current})
            rev, changes = settings_api.save_form(app.app_root, app.paths.base, data)
            try:
                load_settings(app.app_root, app.paths.base)
                problems = []
            except ConfigError as e:
                problems = str(e).splitlines()
            if changes:
                log.info("設定を保存しました（画面から、%d 件の変更）:\n  %s", len(changes), "\n  ".join(changes))
            else:
                log.info("設定を保存しました（画面から、変更なし）")
            logsetup.apply_settings(app.app_root, app.paths.base)
            return _json(200, {"revision": rev, "problems": problems})
        if req.path == "/api/rne/resolve":
            return _json(200, app.resolve_rne(data))
        if req.path == "/api/run":
            only = data.get("only")   # 無ければ全部。空の一覧を「全部」と取り違えない
            if only is not None and not (isinstance(only, list) and all(isinstance(n, str) for n in only)):
                return _json(400, {"error": "作るファイルの指定が不正です"})
            code, body = app.start_run(only, started_by=req.header("X-Tab-Id"))
            return _json(code, body)
        if req.path == "/api/excel/close-hidden":
            if app.state.running:
                return _json(409, {"error": "実行中は終了させられません（実行で使っている Excel かもしれないため）"})
            from ..extract.winwatch import close_hidden_excel
            return _json(200, close_hidden_excel())
        if req.path == "/api/cancel":
            return _json(200, app.cancel())
        if req.path == "/api/shutdown":
            if app.state.running and not data.get("force"):
                return _json(409, {"error": "実行中です。中断して終了する場合は、もう一度「終了」を押してください。",
                                   "message": "実行中です。中断して終了しますか？"})
            app.request_shutdown("user")
            return _json(200, {"stopping": True})
    except settings_api.SettingsInputError as e:
        return _json(400, {"error": str(e)})
    except OSError as e:
        log.exception("ファイルを保存できません: POST %s", req.path)
        return _json(500, {"error": f"ファイルを保存できません: {e}"})
    except Exception as e:  # noqa: BLE001
        log.exception("画面からの操作で予期しないエラー: POST %s", req.path)
        return _json(500, {"error": f"予期しないエラー: {type(e).__name__}: {e}（ログに詳細）"})
    return _json(404, {"error": "not found"})


def make_handler(app: WebApp):
    """ブラウザ版: http.server の要求を Request にして handle() へ渡す。"""
    class Handler(BaseHTTPRequestHandler):
        server_version = "RNEConverter"
        protocol_version = "HTTP/1.1"

        def log_message(self, fmt, *args):  # 1 秒ごとの状態取得でログが埋まらないようにする
            if not self.path.startswith("/api/status"):
                log.debug("http %s", fmt % args)

        def _respond(self, res: Response) -> None:
            self.send_response(res.status)
            for k, v in res.header_list():
                self.send_header(k, v)
            self.send_header("Content-Length", str(len(res.body)))
            self.end_headers()
            self.wfile.write(res.body)

        def _dispatch(self, method: str) -> None:
            n = int(self.headers.get("Content-Length") or 0)
            if n > MAX_BODY:
                self.close_connection = True   # 本文は読まない（読み捨てると大きな送信で止まる）
                return self._respond(_json(400, {"error": "送信内容が大きすぎます"}))
            body = self.rfile.read(n) if n else b""
            self._respond(handle(app, Request(method, self.path, dict(self.headers.items()), body)))

        def do_GET(self) -> None:  # noqa: N802
            self._dispatch("GET")

        def do_POST(self) -> None:  # noqa: N802
            self._dispatch("POST")

    return Handler


# ---------- 起動 ----------
def _log_dir_text(app_root: Path, paths: AppPaths) -> str:
    try:
        return logsetup.status().get("active") or str(paths.logs)
    except Exception:  # noqa: BLE001
        return str(paths.logs)


def _server_settings(app_root: Path) -> Dict[str, Any]:
    raw = config_store.load_raw_settings(app_root)
    sv = raw.get("server", {}) or {}
    return {"port": int(sv.get("port", DEFAULT_PORT)), "port_retry": int(sv.get("port_retry", 5)),
            "idle_exit_minutes": int(sv.get("idle_exit_minutes", 720)), "open_browser": bool(sv.get("open_browser", True))}


# 127.0.0.1 への確認は**プロキシを通さない**。urllib は Windows のプロキシ設定に従い、
# 社内プロキシが 127.0.0.1 を除外していないと、自分の確認がプロキシへ行って失敗し続ける
# （起動のたびに数十秒待ってからブラウザが開く原因になる）。
_LOCAL = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def _probe(url: str, app_id: str, timeout: float = 2.0) -> Optional[Dict[str, Any]]:
    try:
        with _LOCAL.open(url.rstrip("/") + "/api/health", timeout=timeout) as r:
            info = json.loads(r.read().decode("utf-8"))
        return info if info.get("app_id") == app_id else None
    except Exception:  # noqa: BLE001
        return None


def _open_browser(url: str) -> None:
    import webbrowser
    try:
        webbrowser.open(url, new=2)
    except Exception as e:  # noqa: BLE001
        log.warning("ブラウザを開けません: %s（%s を手で開いてください）", e, url)


def notify(message: str) -> None:
    """コンソールの無い起動（pythonw）でも気づけるように、Windows ではメッセージボックスも出す。"""
    log.error("%s", message)
    if sys.platform == "win32" and (sys.stdout is None or not getattr(sys.stdout, "isatty", lambda: False)()):
        try:
            import ctypes
            ctypes.windll.user32.MessageBoxW(None, message, "RNE Converter", 0x10)  # type: ignore[attr-defined]
        except Exception:  # noqa: BLE001
            pass


def serve(app_root: Path, paths: AppPaths, app_id: str, open_browser: Optional[bool] = None,
          port: Optional[int] = None, ready: Optional[threading.Event] = None,
          holder: Optional[Dict[str, Any]] = None) -> int:
    config_store.set_user_dir(paths.config)   # 画面で変えた設定はデータの場所に（ツールを入れ替えても消えない）
    return _serve(app_root, paths, app_id, open_browser, port, ready, holder)


def _serve(app_root: Path, paths: AppPaths, app_id: str, open_browser: Optional[bool],
           port: Optional[int], ready: Optional[threading.Event], holder: Optional[Dict[str, Any]]) -> int:
    """ブラウザ版とデスクトップ版の排他（instance.lock）を通してから、画面のサーバーを立てる。"""
    inst = instance.InstanceLock(paths.runtime)
    if not inst.acquire("browser"):
        other = instance.holder(paths.runtime) or {}
        web_running = (paths.runtime / "web.lock").exists()
        if other.get("kind") == "desktop" or (not other and not web_running):
            # デスクトップ版が動いている（印がまだ無いのは、デスクトップ版が起動している最中）
            front = instance.bring_to_front(int(other.get("pid", 0) or 0))
            msg = ("デスクトップ版の RNE Converter が動いています" + ("（窓を前に出しました）" if front else "")
                   + "。ブラウザ版は起動しません。デスクトップ版の窓を使ってください。")
            log.warning("%s（pid=%s）", msg, other.get("pid", "?"))
            bootstate.write("デスクトップ版が動いています", 100, error=msg, directory=paths.runtime)
            return 5
        # 握っているのはブラウザ版 → 今までどおり、開いている画面を表示する（web.lock の手順）
        return _serve_inner(app_root, paths, app_id, open_browser, port, ready, holder)
    try:
        return _serve_inner(app_root, paths, app_id, open_browser, port, ready, holder)
    finally:
        inst.release()


def _serve_inner(app_root: Path, paths: AppPaths, app_id: str, open_browser: Optional[bool],
                 port: Optional[int], ready: Optional[threading.Event], holder: Optional[Dict[str, Any]],
                 replaced: bool = False) -> int:
    cfg = _server_settings(app_root)
    if open_browser is None:
        open_browser = cfg["open_browser"]
    info_file = paths.runtime / "server.json"
    try:
        lock = LocalLock(paths.runtime, name="web.lock")
        lock.__enter__()
    except LockHeld:
        # 既に動いている → その画面を開いて終わる
        try:
            info = json.loads(info_file.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            info = {}
        url = info.get("url")
        health = _probe(url, app_id) if url else None
        if not health and not replaced:
            # 起動の途中かもしれないので少し待つ。それでも応答しなければ、応答しなくなった前回の画面（自分のもの）
            # なので終わらせて起動し直す（ロックの PID は起動時刻まで確かめてあり、別のプログラムではない）
            for _ in range(10):
                time.sleep(0.5)
                health = _probe(url, app_id) if url else None
                if health:
                    break
            if not health and _end_unresponsive(paths, "起動"):
                bootstate.write("応答しない前回の画面を終了しました。起動し直しています", 45, directory=paths.runtime)
                return _serve_inner(app_root, paths, app_id, open_browser, port, ready, holder, replaced=True)
        mine = buildinfo.current()
        if health and health.get("build") != mine and not health.get("running"):
            # フォルダを新しい版に入れ替えた後、古い版の画面が残っている。そのまま開くと古いコードで試すことになるので、
            # 古い画面を終了させて、この新しい版で起動し直す
            log.warning("動いている画面は古い版です（%s → %s）。終了させて新しい版で起動し直します",
                        health.get("build"), mine)
            bootstate.write("古い版の画面を終了しています", 40, directory=paths.runtime)
            if _request_shutdown(url) and _wait_lock_free(paths.runtime, "web.lock", 20):
                return _serve_inner(app_root, paths, app_id, open_browser, port, ready, holder, replaced=True)
            log.error("古い版の画面を終了できませんでした。そのまま開きます")
        elif health and health.get("build") != mine:
            log.warning("動いている画面は古い版ですが、実行中のため入れ替えません。終わってから起動し直してください")
        if health:
            log.info("すでに起動しています。開いている画面を表示します: %s", url)
            bootstate.write("すでに起動しています。画面に移ります", 100, url=url, directory=paths.runtime)
            if open_browser:
                _open_browser(url)
            return 0
        msg = ("RNE Converter は起動中ですが、画面に接続できません。少し待ってからもう一度起動するか、"
               "stop.bat で終了してから起動してください。")
        bootstate.write("起動できませんでした", 50, error=msg, log_dir=_log_dir_text(app_root, paths), directory=paths.runtime)
        notify(msg)
        return 3

    app = WebApp(app_root, paths, app_id)
    app.idle_exit_sec = cfg["idle_exit_minutes"] * 60
    root_logger = logging.getLogger()
    if root_logger.level > logging.INFO or root_logger.level == logging.NOTSET:
        root_logger.setLevel(logging.INFO)   # 画面のログ欄に INFO を出す
    root_logger.addHandler(app.logbuf)
    httpd = None
    first = port if port is not None else cfg["port"]
    tries = [first] if port == 0 else [first + i for i in range(max(1, cfg["port_retry"]))]
    last_err: Optional[Exception] = None
    for p in tries:
        try:
            httpd = ThreadingHTTPServer(("127.0.0.1", p), make_handler(app))
            break
        except OSError as e:
            last_err = e
            log.warning("ポート %d は使用中です（%s）", p, e)
    if httpd is None:
        lock.__exit__(None, None, None)
        msg = f"画面用のポートを確保できませんでした（{tries[0]}〜{tries[-1]}）: {last_err}"
        bootstate.write("起動できませんでした", 60, error=msg, log_dir=_log_dir_text(app_root, paths), directory=paths.runtime)
        notify(msg)
        return 4
    httpd.daemon_threads = True
    app.httpd = httpd
    app.port = httpd.server_address[1]
    url = f"http://127.0.0.1:{app.port}/"
    info_file.write_text(json.dumps({"url": url, "pid": os.getpid(), "port": app.port, "started": app.started_at,
                                     "instance": app.instance}, ensure_ascii=False), encoding="utf-8")
    log.info("画面を開始しました: %s (pid=%d)", url, os.getpid())
    bootstate.write("画面を準備しています", 70, directory=paths.runtime)
    if holder is not None:
        holder["app"] = app
        holder["url"] = url
    threading.Thread(target=app.idle_watch, daemon=True).start()

    def _after_start() -> None:
        # 実際に応答してからブラウザを開く（基盤仕様書 2.3）
        bootstate.write("接続を確認しています", 90, directory=paths.runtime)
        ok = False
        for _ in range(50):
            if _probe(url, app_id, timeout=0.5):
                ok = True
                break
            time.sleep(0.1)
        if ok:
            bootstate.write("起動しました", 100, url=url, directory=paths.runtime)
        else:
            bootstate.write("起動できませんでした", 90, log_dir=_log_dir_text(app_root, paths),
                            error=f"画面のサーバーに接続できません: {url}", directory=paths.runtime)
        if ready is not None:
            ready.set()
        if open_browser:
            _open_browser(url)

    threading.Thread(target=_after_start, daemon=True).start()
    try:
        httpd.serve_forever(poll_interval=0.5)
    except KeyboardInterrupt:
        log.info("Ctrl+C で終了します")
        app.state.cancel.set()
    finally:
        try:
            from ..extract.symnavi import kill_children
            kill_children()
        except Exception:  # noqa: BLE001
            pass
        httpd.server_close()
        logging.getLogger().removeHandler(app.logbuf)
        try:
            info_file.unlink()
        except OSError:
            pass
        lock.__exit__(None, None, None)
        log.info("画面を終了しました（%s）", app.shutdown_reason or "停止")
    return 0


def _request_shutdown(url: str) -> bool:
    """起動中の画面に終了を頼む（トークンは画面から 1 回取得する。同じ PC の同じユーザーだけが読める）。"""
    try:
        import re
        with _LOCAL.open(url, timeout=3) as r:
            html = r.read().decode("utf-8")
        token = re.search(r'name="app-token" content="([^"]+)"', html).group(1)  # type: ignore[union-attr]
        req = urllib.request.Request(url.rstrip("/") + "/api/shutdown", data=b'{"force": true}', method="POST",
                                     headers={"Content-Type": "application/json", "X-App-Token": token})
        with _LOCAL.open(req, timeout=5) as r:
            r.read()
        return True
    except Exception as e:  # noqa: BLE001
        log.error("終了を要求できませんでした: %s", e)
        return False


def _end_unresponsive(paths: AppPaths, why: str) -> bool:
    """画面のサーバーが応答しない時: ロックの持ち主が本当に前回のこのツールなら終わらせ、ロックと接続先の記録を片付ける。
    持ち主がもういなければ（PC の再起動・強制終了の後）、記録だけ片付ける。片付けたら True。"""
    lock_file = paths.runtime / "web.lock"
    info = read_lock(lock_file) or {}
    pid = int(info.get("pid", 0) or 0)
    if pid and same_process(info):
        log.warning("前回の画面（pid=%d、%s に起動）が応答しません。終了させます（%s）", pid, info.get("time"), why)
        kill_pid(pid)
        for _ in range(50):
            if not pid_alive(pid):
                break
            time.sleep(0.1)
        if pid_alive(pid):
            log.error("前回の画面（pid=%d）を終了できませんでした", pid)
            return False
    elif lock_file.exists():
        log.warning("前回の画面はもう動いていません。残っていた記録を片付けます（pid=%s）", pid or "?")
    for f in (lock_file, paths.runtime / "server.json"):
        try:
            f.unlink()
        except FileNotFoundError:
            pass
        except OSError as e:
            log.error("片付けられません: %s（%s）", f, e)
            return False
    return True


def _wait_lock_free(runtime: Path, name: str, timeout: float) -> bool:
    t0 = time.time()
    while time.time() - t0 < timeout:
        if not (runtime / name).exists():
            return True
        time.sleep(0.2)
    return False


def stop_running(paths: AppPaths, app_id: str) -> int:
    """stop.bat から。起動中のサーバーに正常終了を頼む（基盤仕様書 2.8: まずアプリ自身に終了を要求）。

    デスクトップ版が動いていれば、そちらに終了を頼む（ポートが無いので、runtime の stop_request.json で伝える）。
    """
    other = instance.holder(paths.runtime)
    if other and other.get("kind") == "desktop":
        return _stop_desktop(paths, other)
    info_file = paths.runtime / "server.json"
    try:
        info = json.loads(info_file.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        if (paths.runtime / "web.lock").exists():
            _end_unresponsive(paths, "stop.bat")   # 接続先の記録が無いのにロックだけ残っている
        log.info("起動中の画面はありません")
        return 0
    url = info.get("url", "")
    health = _probe(url, app_id) if url else None
    if not health:
        # 応答しない画面が残っている、または前回の記録だけが残っている。どちらも片付けて、次は普通に起動できるようにする
        log.info("起動中の画面に接続できません: %s", url)
        if _end_unresponsive(paths, "stop.bat"):
            log.info("片付けました。Start.vbs で起動できます")
            return 0
        return 1
    if not _request_shutdown(url):
        return 1
    for _ in range(40):
        time.sleep(0.5)
        if not info_file.exists():
            log.info("画面を終了しました")
            return 0
    log.warning("終了を要求しましたが、まだ終わっていません（実行中の処理を止めています）")
    return 1


def _stop_desktop(paths: AppPaths, info: Dict[str, Any], wait_sec: float = 30.0) -> int:
    """デスクトップ版に終了を頼む。応答しなければ exe を止める（exe の子の Python も OS がまとめて止める）。"""
    pid = int(info.get("pid", 0) or 0)
    log.info("デスクトップ版（pid=%d）に終了を頼みます", pid)
    instance.request_stop(paths.runtime, pid)
    t0 = time.time()
    while time.time() - t0 < wait_sec:
        if not same_process(info):
            log.info("デスクトップ版を終了しました")
            return 0
        time.sleep(0.5)
    log.warning("デスクトップ版が %d 秒たっても終わらないため、止めます（pid=%d）", int(wait_sec), pid)
    if same_process(info):
        kill_pid(pid)
    for _ in range(50):
        if not same_process(info):
            return 0
        time.sleep(0.1)
    log.error("デスクトップ版（pid=%d）を止められませんでした", pid)
    return 1
