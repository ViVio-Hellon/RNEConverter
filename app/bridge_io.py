"""デスクトップ版（exe）とのやりとりの形。**ポートを使わない**（標準ライブラリだけ・重い import をしない）。

exe（Rust / Tauri、src-tauri/）がこの Python を子として起動し、標準入出力で画面からの要求を渡す。

    要求  {"id": 7, "method": "POST", "path": "/api/run", "query": "", "headers": [["Content-Type", "..."]], "len": 12}\\n<本文>
    応答  {"id": 7, "status": 200, "headers": [[...]], "len": 345}\\n<本文>
    知らせ {"event": "started" | "quit" | "fatal", ...}\\n        （本文なし）

    started … 受け付けを始めた
    quit    … 終了してよい（画面の「終了」・窓の × の確認・stop.bat）。exe が窓を閉じる
    fatal   … 起動できない（message・hint・log_dir）。exe が理由を窓に出す

本文を JSON に埋めない（base64 にしない）のは、見出しと生のバイト列を分ければ変換が要らないため。

【標準出力を守る】やりとりに使う標準出力へ、ほかの誰かが 1 文字でも書くと以降すべてずれる。
そこで**最初に**本物の標準出力を別に取っておき、ファイル記述子 1 は標準エラーへ付け替える
（print も子プロセスの出力も標準エラーへ行く）。
"""
from __future__ import annotations

import json
import os
import sys
import threading
from typing import Any, BinaryIO, Optional, Tuple

# 1 件の本文の上限（壊れた見出しで巨大な読み込みをしないため）。画面が送るのは設定の JSON 程度
MAX_FRAME = 8 * 1024 * 1024

_proto: Optional[BinaryIO] = None


class FrameError(Exception):
    """区切りが分からなくなった（続けて読めない）。"""


def protect_stdout() -> BinaryIO:
    """本物の標準出力を取っておき、記述子 1 は標準エラーへ向ける。2 回目以降は同じものを返す。"""
    global _proto
    if _proto is None:
        sys.stdout.flush()
        _proto = os.fdopen(os.dup(sys.stdout.fileno()), "wb", buffering=0)
        os.dup2(sys.stderr.fileno(), sys.stdout.fileno())
        sys.stdout = sys.stderr
    return _proto


def protected() -> Optional[BinaryIO]:
    return _proto


def read_frame(stream: BinaryIO) -> Optional[Tuple[dict, bytes]]:
    """1 件読む。相手が閉じたら None。"""
    line = stream.readline()
    if not line:
        return None
    try:
        head = json.loads(line.decode("utf-8"))
        size = int(head.get("len", 0) or 0)
    except (ValueError, AttributeError) as e:
        raise FrameError(f"見出しを読めません: {e}")
    if size < 0 or size > MAX_FRAME:
        raise FrameError(f"本文の長さが不正です: {size}")
    body = b""
    while len(body) < size:
        chunk = stream.read(size - len(body))
        if not chunk:
            raise FrameError("本文の途中で終わりました")
        body += chunk
    return head, body


class FrameWriter:
    """応答と知らせを書く。**1 件ずつ丸ごと**書く（複数のスレッドから来る）。"""

    def __init__(self, stream: BinaryIO) -> None:
        self._stream = stream
        self._lock = threading.Lock()

    def write(self, head: dict, body: bytes = b"") -> None:
        head = dict(head)
        if body or "id" in head:
            head["len"] = len(body)
        data = json.dumps(head, ensure_ascii=False).encode("utf-8") + b"\n" + body
        with self._lock:
            self._stream.write(data)
            self._stream.flush()

    def event(self, name: str, **fields: Any) -> None:
        self.write({"event": name, **fields})
