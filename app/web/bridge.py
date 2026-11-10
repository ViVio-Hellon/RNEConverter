"""デスクトップ版の入口（**ポートを使わない**。標準ライブラリだけ）。

    RNEConverter.exe（Rust / Tauri） ──標準入力──▶ ここ ──▶ server.handle()（ブラウザ版と同じ処理）
                                     ◀──標準出力──

やりとりの形は app/bridge_io.py。画面の処理（実行・設定・履歴・データ）はブラウザ版と同じ handle() を呼ぶだけで、
ここが持つのは「待ち受けない受け付け」と「終わり方」だけ。

終わり方:
- 画面の「終了」・窓の × の確認（/api/shutdown）・stop.bat → 実行中なら中断し、quit を知らせる → exe が窓を閉じる
- exe が閉じた（標準入力が終わった）→ 実行中なら中断して終わる（SymNavi などの子は残さない）
- ブラウザ版のような「画面を閉じたら 120 秒後」「12 時間無操作」の自動終了はしない（窓を閉じる＝終了）
"""
from __future__ import annotations

import logging
import os
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import BinaryIO, Optional

from .. import bridge_io, config_store, instance
from ..paths import AppPaths
from .server import Request, WebApp, handle

log = logging.getLogger("rneconverter.web")

# 同時に捌く要求の数（画面は「操作 + 1 秒ごとの状態 + 静的ファイル」を同時に出す）
WORKERS = 8
STOP_POLL_SEC = 1.0
# 最初の 1 回だけログに残す（窓に画面が出た・画面の JS がつながった ことの記録。scripts/desktop_smoke.py が見る）
FIRST = {"/": "窓に画面を表示しました", "/api/status": "画面がツールにつながりました（状態の問い合わせ）"}


def exe_pid() -> int:
    try:
        return int(os.environ.get("RNE_EXE_PID", "") or 0)
    except ValueError:
        return 0


def serve_bridge(app_root: Path, paths: AppPaths, app_id: str, reader: BinaryIO,
                 writer: bridge_io.FrameWriter, token: str = "") -> int:
    config_store.set_user_dir(paths.config)
    app = WebApp(app_root, paths, app_id)
    app.mode = "desktop"
    if token:
        app.token = token     # exe が自分で /api/shutdown を呼ぶ時に使う（窓の × の確認）
    root_logger = logging.getLogger()
    if root_logger.level > logging.INFO or root_logger.level == logging.NOTSET:
        root_logger.setLevel(logging.INFO)
    root_logger.addHandler(app.logbuf)
    stopped = threading.Event()

    def stop() -> None:
        if stopped.is_set():
            return
        stopped.set()
        try:
            writer.event("quit")
        except OSError:
            pass

    app.stopper = stop
    me = exe_pid()
    try:   # 前回の stop.bat の頼みが残っていたら捨てる（起動したとたんに終わらないように）
        (paths.runtime / instance.STOP_REQUEST).unlink()
    except OSError:
        pass

    def watch_stop() -> None:
        while not stopped.is_set():
            time.sleep(STOP_POLL_SEC)
            if instance.take_stop_request(paths.runtime, me):
                log.info("stop.bat から終了を頼まれました")
                app.request_shutdown("stop.bat")
                return

    threading.Thread(target=watch_stop, name="stop-watch", daemon=True).start()
    pool = ThreadPoolExecutor(max_workers=WORKERS, thread_name_prefix="bridge")
    seen: set = set()

    def answer(head: dict, body: bytes) -> None:
        path = str(head.get("path") or "/")
        query = str(head.get("query") or "")
        try:
            headers = {str(k): str(v) for k, v in (head.get("headers") or [])}
            res = handle(app, Request(str(head.get("method") or "GET"), path + ("?" + query if query else ""),
                                      headers, body))
            status, hdrs, data = res.status, [[k, v] for k, v in res.header_list()], res.body
        except Exception as e:  # noqa: BLE001 - 1 件の失敗で止めない
            log.exception("画面からの要求を処理できませんでした: %s", path)
            status, hdrs = 500, [["Content-Type", "text/plain; charset=utf-8"]]
            data = f"内部エラー: {e}".encode("utf-8")
        try:
            writer.write({"id": head.get("id"), "status": status, "headers": hdrs}, data)
        except OSError:
            pass   # exe が先に終わった
        if status == 200 and path in FIRST and path not in seen:
            seen.add(path)
            log.info(FIRST[path])

    log.info("デスクトップ版の画面を開始しました（ポートは使いません。pid=%d、窓の pid=%s）", os.getpid(), me or "?")
    writer.event("started")
    try:
        while True:
            try:
                frame = bridge_io.read_frame(reader)
            except bridge_io.FrameError as e:
                log.error("画面からの要求を読めませんでした: %s", e)
                break
            if frame is None:
                log.info("窓が閉じました")
                break
            pool.submit(answer, *frame)
    finally:
        if app.state.running:
            app.state.cancel.set()
        try:
            from ..extract.symnavi import kill_children
            kill_children()
        except Exception:  # noqa: BLE001
            pass
        if app.state.thread is not None:
            app.state.thread.join(timeout=15)
        pool.shutdown(wait=True)
        stopped.set()
        root_logger.removeHandler(app.logbuf)
        log.info("デスクトップ版の画面を終了しました（%s）", app.shutdown_reason or "窓を閉じた")
    return 0


def fatal(writer: Optional[bridge_io.FrameWriter], message: str, hint: str = "", log_dir: str = "") -> None:
    if writer is None:
        return
    try:
        writer.event("fatal", message=message, hint=hint, log_dir=log_dir)
    except OSError:
        pass
