"""多重起動防止（基盤仕様書 2.4）。

- LocalLock : 同じ PC で 2 つ目のコンバータが走らないようにする（runtime フォルダのロックファイル + PID）。
- ShareLock : 別 PC が同じ共有フォルダへ同時に配布しないようにする（共有フォルダのロックファイル + 時刻）。

どちらも O_EXCL でファイルを作ることで原子的に取得する。
残骸（前回の異常終了）は、LocalLock は PID の生死、ShareLock は経過時間で判定して回収する。
"""
from __future__ import annotations

import ctypes
import json
import logging
import os
import socket
import sys
import time
from datetime import datetime
from pathlib import Path
from typing import Optional

log = logging.getLogger(__name__)


class LockHeld(Exception):
    pass


def pid_alive(pid: int) -> bool:
    """PID が生きているか。Windows では os.kill(pid, 0) が使えない（TerminateProcess される）ので API を使う。"""
    if pid <= 0:
        return False
    if sys.platform == "win32":
        PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
        STILL_ACTIVE = 259
        k32 = ctypes.windll.kernel32  # type: ignore[attr-defined]
        h = k32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
        if not h:
            return False
        try:
            code = ctypes.c_ulong()
            if not k32.GetExitCodeProcess(h, ctypes.byref(code)):
                return False
            return code.value == STILL_ACTIVE
        finally:
            k32.CloseHandle(h)
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    try:   # 終わったが親が片付けていないプロセス（ゾンビ）は終わったものとみなす
        state = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0]
        return state != "Z"
    except (OSError, IndexError):
        return True


def process_started(pid: int) -> Optional[float]:
    """プロセスの起動時刻（エポック秒）。分からなければ None。
    Windows は PID を使い回すので、PID だけでは「同じプロセス」と言えない。起動時刻も比べる。"""
    if pid <= 0:
        return None
    if sys.platform == "win32":
        from ctypes import wintypes
        k32 = ctypes.WinDLL("kernel32", use_last_error=True)  # type: ignore[attr-defined]
        k32.OpenProcess.restype = wintypes.HANDLE
        k32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        h = k32.OpenProcess(0x1000, False, pid)   # PROCESS_QUERY_LIMITED_INFORMATION
        if not h:
            return None
        try:
            ft = [wintypes.FILETIME() for _ in range(4)]
            k32.GetProcessTimes.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(wintypes.FILETIME)] * 4
            if not k32.GetProcessTimes(h, *[ctypes.byref(x) for x in ft]):
                return None
            v = (ft[0].dwHighDateTime << 32) | ft[0].dwLowDateTime     # 1601-01-01 からの 100ns
            return v / 1e7 - 11644473600.0
        finally:
            k32.CloseHandle(h)
    try:   # Linux（試験用）: /proc/<pid>/stat の 22 番目（起動からの tick）
        fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
        ticks = int(fields[19])
        boot = next(float(l.split()[1]) for l in Path("/proc/stat").read_text().splitlines() if l.startswith("btime"))
        return boot + ticks / os.sysconf("SC_CLK_TCK")
    except Exception:  # noqa: BLE001
        return None


def same_process(info: dict) -> bool:
    """ロックに書いた PID が、今もその時のプロセスか（生きていて、起動時刻も同じ）。"""
    pid = int(info.get("pid", 0) or 0)
    if not pid or not pid_alive(pid):
        return False
    now = process_started(pid)
    if now is None:
        return True   # 起動時刻を調べられない。PID だけで判断する
    then = info.get("started")
    if then is not None:
        return abs(float(then) - now) < 2.0
    # 起動時刻を書いていない前の版のロック: ロックを書いた時刻より後に起動したプロセスは、書いた本人ではない（番号の使い回し）
    try:
        written = datetime.fromisoformat(str(info.get("time"))).timestamp()
    except (TypeError, ValueError):
        return True
    return now <= written + 2.0


def kill_pid(pid: int) -> bool:
    """プロセスを終わらせる（応答しなくなった自分の画面のサーバーだけに使う）。"""
    try:
        if sys.platform == "win32":
            import subprocess
            r = subprocess.run(["taskkill", "/F", "/PID", str(pid)], capture_output=True,
                               creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
            return r.returncode == 0
        import signal
        os.kill(pid, signal.SIGKILL)
        return True
    except Exception:  # noqa: BLE001
        return False


def _write_lock(path: Path, payload: dict) -> None:
    fd = os.open(str(path), os.O_CREAT | os.O_EXCL | os.O_WRONLY)
    with os.fdopen(fd, "w", encoding="utf-8") as f:
        json.dump(payload, f, ensure_ascii=False)


def _read_lock(path: Path) -> Optional[dict]:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return None


class LocalLock:
    def __init__(self, runtime_dir: Path, name: str = "app.lock") -> None:
        self.path = runtime_dir / name
        self.acquired = False

    def __enter__(self) -> "LocalLock":
        self.path.parent.mkdir(parents=True, exist_ok=True)
        payload = {"pid": os.getpid(), "host": socket.gethostname(), "time": datetime.now().isoformat(timespec="seconds"),
                   "started": process_started(os.getpid())}
        for _ in range(2):
            try:
                _write_lock(self.path, payload)
                self.acquired = True
                return self
            except FileExistsError:
                other = _read_lock(self.path) or {}
                pid = int(other.get("pid", 0) or 0)
                if pid and same_process(other):
                    raise LockHeld(f"同じアプリが既に実行中です (pid={pid}, {other.get('time')})。終了を待ってから再実行してください。")
                if pid and pid_alive(pid):
                    log.warning("ロックの PID %d は別のプログラムが使っています（PC の再起動などで番号が使い回された）。"
                                "残っていたロックとして回収します: %s", pid, self.path)
                log.warning("残っていたロックを回収します: %s (%s)", self.path, other)
                try:
                    self.path.unlink()
                except FileNotFoundError:
                    pass
        raise LockHeld(f"ロックを取得できません: {self.path}")

    def __exit__(self, *exc) -> None:
        if self.acquired:
            try:
                self.path.unlink()
            except FileNotFoundError:
                pass


class ShareLock:
    """共有フォルダ上のロック。無効化（enabled=False）すると何もしない。"""

    def __init__(self, share_dir: Path, enabled: bool = True, stale_minutes: int = 120, name: str = ".rneconverter.lock") -> None:
        self.path = share_dir / name
        self.enabled = enabled
        self.stale_sec = stale_minutes * 60
        self.acquired = False

    def __enter__(self) -> "ShareLock":
        if not self.enabled:
            return self
        payload = {"pid": os.getpid(), "host": socket.gethostname(), "time": datetime.now().isoformat(timespec="seconds"), "epoch": time.time()}
        for _ in range(2):
            try:
                _write_lock(self.path, payload)
                self.acquired = True
                return self
            except FileExistsError:
                other = _read_lock(self.path) or {}
                age = time.time() - float(other.get("epoch", 0) or 0)
                if age < self.stale_sec:
                    raise LockHeld(f"別の PC が配布中です: {other.get('host')} pid={other.get('pid')} {other.get('time')}（{int(age)} 秒前）。")
                log.warning("古い共有ロックを回収します: %s (%s)", self.path, other)
                try:
                    self.path.unlink()
                except FileNotFoundError:
                    pass
        raise LockHeld(f"共有ロックを取得できません: {self.path}")

    def __exit__(self, *exc) -> None:
        if self.acquired:
            try:
                self.path.unlink()
            except FileNotFoundError:
                pass


def read_lock(path: Path) -> Optional[dict]:
    return _read_lock(path)
