"""いま動いているコードの「版の指紋」（build）。

__version__ は手で上げるまで変わらないので、フォルダを新しい版に入れ替えても区別できない。
app フォルダの中身（.py / .js / .html / .css / .vbs）から短い指紋を作り、
- 画面の右上・ログ・実行記録に出す（どのコードで動いたかを後から確かめられる）
- 2 回目の起動で、動いている画面が古い版なら終了させて新しい版で起動し直す
のに使う。
"""
from __future__ import annotations

import hashlib
from pathlib import Path
from typing import Optional

_SUFFIXES = {".py", ".js", ".html", ".css", ".vbs"}
_cache: Optional[str] = None


def current() -> str:
    global _cache
    if _cache is None:
        root = Path(__file__).resolve().parent
        h = hashlib.sha1()
        try:
            for p in sorted(root.rglob("*")):
                if p.is_file() and p.suffix.lower() in _SUFFIXES and "__pycache__" not in p.parts:
                    h.update(p.relative_to(root).as_posix().encode("utf-8") + b"\0")
                    h.update(p.read_bytes())
                    h.update(b"\0")
            _cache = h.hexdigest()[:8]
        except OSError:
            _cache = "unknown"
    return _cache
