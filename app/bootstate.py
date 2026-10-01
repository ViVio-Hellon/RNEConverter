"""起動の進み具合を、待機画面（loading.html）へ知らせる。

Start.vbs は Python を起動する前に、%LOCALAPPDATA%\\<app>\\runtime\\loading.html を開く。
その画面は同じフォルダの boot_state.js を 0.5 秒ごとに読み直し、段階・%・経過時間を出す。
Python は段階が進むたびに boot_state.js を書き換える（ファイルなのでサーバーが無くても伝わる）。

標準ライブラリだけを使い、重い import をしない（アプリ本体を読む前から呼ぶため）。
"""
from __future__ import annotations

import json
import os
import time
from pathlib import Path
from typing import Optional

STATE_FILE = "boot_state.js"


def runtime_dir(app_id: str = "RNEConverter") -> Path:
    local = os.environ.get("LOCALAPPDATA")
    base = Path(local) / app_id if local else Path.home() / ".local" / "share" / app_id
    return base / "runtime"


def write(stage: str, pct: int, *, url: str = "", error: str = "", log_dir: str = "",
          app_id: str = "RNEConverter", directory: Optional[Path] = None) -> None:
    """段階を書く。失敗しても起動は止めない（待機画面が出ないだけ）。"""
    d = directory or runtime_dir(app_id)
    try:
        d.mkdir(parents=True, exist_ok=True)
        data = {"stage": stage, "pct": max(0, min(100, int(pct))), "url": url, "error": error,
                "log_dir": log_dir, "time": time.time(), "pid": os.getpid()}
        body = "window.__rneBootState && window.__rneBootState(" + json.dumps(data, ensure_ascii=False) + ");\n"
        tmp = d / (STATE_FILE + f".{os.getpid()}.tmp")
        tmp.write_text(body, encoding="utf-8")
        os.replace(tmp, d / STATE_FILE)
    except OSError:
        pass
