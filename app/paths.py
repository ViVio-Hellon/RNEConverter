r"""実行時ファイルの配置（基盤仕様書 4.6）。

アプリ本体（このリポジトリ）と、実行中に変化するファイル（設定の変更・認証・ログ・記録・作業）を分ける。

置き場所（データの場所）:
- 環境変数 RNE_CONVERTER_HOME があればそこ
- Windows: %USERPROFILE%\<app_id>（例 C:\Users\<利用者>\RNEConverter）
- それ以外: ~/.local/share/<app_id>

%LOCALAPPDATA% は使わない。Microsoft Store 版の Python は %LOCALAPPDATA% に新しく作ったファイルを Python 専用の場所へ
振り替えるため、SymNavi・ブラウザ・エクスプローラーから見えず、記録が「見つからない」ことがあった（docs/01 18-16）。
アプリ本体のフォルダにも置かない（新しい版に入れ替えると消えるため）。
以前の %LOCALAPPDATA%\<app_id> に残っているもの（認証・ログ・記録・控え）は、初回に migrate_legacy() で写す。
"""
from __future__ import annotations

import os
import shutil
import sys
from pathlib import Path
from typing import List


def default_base(app_id: str) -> Path:
    env = os.environ.get("RNE_CONVERTER_HOME")
    if env:
        return Path(env)
    if sys.platform == "win32":
        return Path(os.environ.get("USERPROFILE") or Path.home()) / app_id
    return Path.home() / ".local" / "share" / app_id


class AppPaths:
    """ユーザー別ローカル領域のフォルダ一式。"""

    SUBDIRS = ("runtime", "logs", "pycache", "cache", "work", "backup", "config")
    TOOL_ID = "rneconverter"   # ログのフォルダ名・ファイル名の頭（ログの決まり: logs\<ツールID>\<ツールID>_…）

    def __init__(self, app_id: str, base: Path | None = None) -> None:
        self.app_id = app_id
        if base is None:
            base = default_base(app_id)
        self.base = base
        self.runtime = base / "runtime"
        self.logs_root = base / "logs"
        self.logs = self.logs_root / self.TOOL_ID   # この端末のログ・実行記録（出力パスが届かない時もここ）
        self.logs_legacy = self.logs_root            # 以前の置き場所（読むだけ。書かない・消さない）
        self.pycache = base / "pycache"
        self.cache = base / "cache"
        self.work = base / "work"
        self.backup = base / "backup"
        self.config = base / "config"

    def ensure(self) -> "AppPaths":
        for name in self.SUBDIRS:
            (self.base / name).mkdir(parents=True, exist_ok=True)
        self.logs.mkdir(parents=True, exist_ok=True)
        return self

    def migrate_legacy(self) -> List[str]:
        """以前の置き場所（%LOCALAPPDATA% の <app_id>）から、認証・ログ・記録・控えを写す（新しい側に無いものだけ）。"""
        local = os.environ.get("LOCALAPPDATA")
        if not local:
            return []
        old = Path(local) / self.app_id
        done: List[str] = []
        if not old.is_dir() or os.path.normcase(str(old)) == os.path.normcase(str(self.base)):
            return done
        try:
            cred_old, cred_new = old / "config" / "credentials.json", self.config / "credentials.json"
            if cred_old.is_file() and not cred_new.exists():
                self.config.mkdir(parents=True, exist_ok=True)
                shutil.copy2(cred_old, cred_new)
                done.append("認証情報")
            for name, label in (("logs", "ログ・実行記録"), ("backup", "控え")):
                src, dst = old / name, self.base / name
                if src.is_dir() and not (dst / ".migrated").exists():
                    shutil.copytree(src, dst, dirs_exist_ok=True)
                    (dst / ".migrated").write_text(str(src), encoding="utf-8")
                    done.append(label)
        except OSError:
            pass
        return done

    @staticmethod
    def app_root() -> Path:
        """アプリ本体のルート（このファイルの 1 つ上）。"""
        return Path(__file__).resolve().parent.parent
