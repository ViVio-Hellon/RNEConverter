"""ログ初期化（基盤仕様書 2.6）。

起動日時・Python・配置場所・PID を最初に記録し、日付付きファイルへ追記する。
ファイルは %LOCALAPPDATA% 側に置くので共有フォルダを汚さない。
"""
from __future__ import annotations

import logging
import logging.handlers
import os
import sys
from datetime import datetime
from pathlib import Path


def setup_logging(log_dir: Path, name: str = "rneconverter", level: int = logging.INFO) -> logging.Logger:
    log_dir.mkdir(parents=True, exist_ok=True)
    logfile = log_dir / f"{name}.log"

    root = logging.getLogger()
    root.setLevel(level)
    for h in list(root.handlers):
        root.removeHandler(h)

    fmt = logging.Formatter("%(asctime)s %(levelname)-7s %(name)s: %(message)s")

    # 画面を開いたまま日付が変わっても、その日のファイルに切り替わる（保持 14 日）
    fh = logging.handlers.TimedRotatingFileHandler(logfile, when="midnight", backupCount=14, encoding="utf-8")
    fh.suffix = "%Y%m%d"
    fh.setFormatter(fmt)
    root.addHandler(fh)

    ch = logging.StreamHandler(sys.stdout)
    ch.setFormatter(fmt)
    root.addHandler(ch)

    log = logging.getLogger(name)
    log.info("=== start pid=%s python=%s exe=%s", os.getpid(), sys.version.split()[0], sys.executable)
    log.info("app_root=%s cwd=%s logfile=%s", Path(__file__).resolve().parent.parent, os.getcwd(), logfile)
    return log
