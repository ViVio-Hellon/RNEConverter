"""sqlite3 の URI を作る。**UNC（共有フォルダ）のパスを壊さない。**

`Path.as_uri()` は `\\\\サーバ\\共有\\x.sqlite3` を `file://サーバ/共有/...` にする。
SQLite はこの `//サーバ` を authority と解釈し、空か localhost 以外は
「invalid uri authority」で拒む。共有フォルダに置く仕掛台帳を読む側が
これを踏むので、authority を空にして UNC をパスとして書く:

    \\\\サーバ\\共有\\x.sqlite3  →  file:////サーバ/共有/x.sqlite3
"""
from __future__ import annotations

from pathlib import Path
from urllib.parse import quote


def to_uri(path, query: str = "") -> str:
    text = str(path)
    if text.startswith("\\\\") or text.startswith("//"):
        rest = text.replace("\\", "/").lstrip("/")
        uri = "file:////" + quote(rest, safe="/")
    elif len(text) >= 2 and text[1] == ":":        # Windows のドライブ文字（Linux 上の試験でも同じ結果に）
        uri = "file:///" + quote(text.replace("\\", "/"), safe="/:")
    else:
        uri = "file:" + quote(Path(text).as_posix(), safe="/")
    return uri + (("?" + query) if query else "")
