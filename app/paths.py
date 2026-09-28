"""実行時ファイルの配置（基盤仕様書 4.6）。

アプリ本体（このリポジトリ）と、実行中に変化するファイルを分ける。
Windows では %LOCALAPPDATA%\\<app_id> 配下、それ以外では ~/.local/share/<app_id> を使う。
"""
from __future__ import annotations

import os
from pathlib import Path


class AppPaths:
    """ユーザー別ローカル領域のフォルダ一式。"""

    SUBDIRS = ("runtime", "logs", "pycache", "cache", "work", "backup", "config")

    def __init__(self, app_id: str, base: Path | None = None) -> None:
        self.app_id = app_id
        if base is None:
            local = os.environ.get("LOCALAPPDATA")
            if local:
                base = Path(local) / app_id
            else:
                base = Path.home() / ".local" / "share" / app_id
        self.base = base
        self.runtime = base / "runtime"
        self.logs = base / "logs"
        self.pycache = base / "pycache"
        self.cache = base / "cache"
        self.work = base / "work"
        self.backup = base / "backup"
        self.config = base / "config"

    def ensure(self) -> "AppPaths":
        for name in self.SUBDIRS:
            (self.base / name).mkdir(parents=True, exist_ok=True)
        return self

    @staticmethod
    def app_root() -> Path:
        """アプリ本体のルート（このファイルの 1 つ上）。"""
        return Path(__file__).resolve().parent.parent
