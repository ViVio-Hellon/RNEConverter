"""ブラウザ版とデスクトップ版を同時に動かさない（OS のファイルロック 1 つ）。

両方が <データの場所>\\runtime\\instance.lock を OS のロックで握る。後から開いた方は取れないので、起動しない。
- ブラウザ版（start_app.py の画面のサーバー）: この InstanceLock で握る（Windows は msvcrt、ほかは fcntl。標準ライブラリ）
- デスクトップ版（RNEConverter.exe）: Rust の File::try_lock で同じファイルを握る（src-tauri/src/main.rs）

ロックはプロセスが終われば OS が外す。PC の再起動・強制終了の後に「起動中と誤って判断する」ことが起きない。

誰が握っているかは、隣の instance.json（kind・pid・起動時刻）に書く。ロックしたファイル自体は、
Windows では握っている間ほかから読めないため、中身は書かない。
instance.json の pid は、番号の使い回しと取り違えないよう、起動時刻まで確かめる（locking.same_process）。
"""
from __future__ import annotations

import json
import logging
import os
import sys
import time
from datetime import datetime
from pathlib import Path
from typing import IO, Optional

from .locking import process_started, same_process

log = logging.getLogger(__name__)

LOCK_NAME = "instance.lock"
INFO_NAME = "instance.json"
STOP_REQUEST = "stop_request.json"   # stop.bat → デスクトップ版への「終了して」


class InstanceLock:
    """ブラウザ版が握る錠。acquire() が False なら、ほかの版（または同じ版）が動いている。"""

    def __init__(self, runtime: Path) -> None:
        self.runtime = runtime
        self._f: Optional[IO[bytes]] = None

    def acquire(self, kind: str) -> bool:
        self.runtime.mkdir(parents=True, exist_ok=True)
        f = open(self.runtime / LOCK_NAME, "a+b")
        try:
            _lock(f)
        except OSError:
            f.close()
            return False
        self._f = f
        write_info(self.runtime, kind, os.getpid())
        return True

    def release(self) -> None:
        if self._f is None:
            return
        info = read_info(self.runtime)
        if info and int(info.get("pid", 0) or 0) == os.getpid():
            try:
                (self.runtime / INFO_NAME).unlink()
            except OSError:
                pass
        try:
            _unlock(self._f)
        except OSError:
            pass
        self._f.close()
        self._f = None


def _lock(f: IO[bytes]) -> None:
    if sys.platform == "win32":
        import msvcrt
        f.seek(0)
        # 先頭 1 バイトを握る。Rust の LockFileEx（ファイル全体）と重なるので、どちらか一方しか取れない
        msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)  # type: ignore[attr-defined]
    else:
        import fcntl
        fcntl.flock(f.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)   # Rust の try_lock も flock


def _unlock(f: IO[bytes]) -> None:
    if sys.platform == "win32":
        import msvcrt
        f.seek(0)
        msvcrt.locking(f.fileno(), msvcrt.LK_UNLCK, 1)  # type: ignore[attr-defined]
    else:
        import fcntl
        fcntl.flock(f.fileno(), fcntl.LOCK_UN)


def write_info(runtime: Path, kind: str, pid: int) -> None:
    try:
        (runtime / INFO_NAME).write_text(json.dumps({
            "kind": kind, "pid": pid, "started": process_started(pid),
            "time": datetime.now().isoformat(timespec="seconds")}, ensure_ascii=False), encoding="utf-8")
    except OSError as e:
        log.warning("動いている版の印を書けません: %s", e)


def read_info(runtime: Path) -> Optional[dict]:
    try:
        info = json.loads((runtime / INFO_NAME).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return info if isinstance(info, dict) else None


def holder(runtime: Path) -> Optional[dict]:
    """いま動いている版（{"kind": "browser" | "desktop", "pid": …}）。動いていなければ None。

    ロックは**外から試さない**（試すと一瞬握ることになり、ちょうど起動した方が「動いている」と見て止まる）。
    印の pid が、起動時刻まで同じプロセスとして生きているかで見る。
    """
    info = read_info(runtime)
    if info and same_process(info):
        return info
    return None


def describe(kind: str) -> str:
    return "デスクトップ版" if kind == "desktop" else "ブラウザ版"


def bring_to_front(pid: int) -> bool:
    """pid の見える窓を前に出す（Windows だけ。できなくても困らない）。"""
    if sys.platform != "win32" or pid <= 0:
        return False
    try:
        import ctypes
        from ctypes import wintypes
        u = ctypes.windll.user32  # type: ignore[attr-defined]
        found = []
        proto = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

        def cb(hwnd, _l):  # type: ignore[no-untyped-def]
            p = wintypes.DWORD(0)
            u.GetWindowThreadProcessId(hwnd, ctypes.byref(p))
            if p.value == pid and u.IsWindowVisible(hwnd) and not u.GetWindow(hwnd, 4):   # GW_OWNER: 持ち主の無い窓
                found.append(hwnd)
            return True

        u.EnumWindows(proto(cb), 0)
        for hwnd in found:
            if u.IsIconic(hwnd):
                u.ShowWindow(hwnd, 9)   # SW_RESTORE
            u.SetForegroundWindow(hwnd)
        return bool(found)
    except Exception:  # noqa: BLE001
        return False


# ---------- stop.bat → デスクトップ版 ----------
def request_stop(runtime: Path, pid: int) -> None:
    (runtime / STOP_REQUEST).write_text(json.dumps({"pid": pid, "time": time.time()}), encoding="utf-8")


def take_stop_request(runtime: Path, exe_pid: int) -> bool:
    """自分（exe_pid の窓）あての「終了して」があれば受け取って True。"""
    p = runtime / STOP_REQUEST
    try:
        req = json.loads(p.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False
    try:
        p.unlink()
    except OSError:
        pass
    want = int(req.get("pid", 0) or 0) if isinstance(req, dict) else 0
    return not want or not exe_pid or want == exe_pid
