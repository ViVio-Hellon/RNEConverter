"""SymNavi と Excel の画面（ウィンドウ）を見張る。Windows のみ（ctypes = 標準ライブラリ）。

目的は 2 つ:
- 後追い: 実行中に SymNavi / Excel が出した画面（ログイン・確認・エラーの小窓など）の題名をログに残す。
  「SymNavi は開いていたか」「何か画面が出て止まっていなかったか」を記録で確かめられるようにする。
- 待ち合わせ: SymNavi の画面が出る（起動・ログインが進む）まで、命令を送るのを待つ。

見るのは SymNavi.exe と同じフォルダの exe と EXCEL.EXE の画面だけ（他のアプリの画面は記録しない）。
"""
from __future__ import annotations

import logging
import os
import sys
import threading
import time
from typing import Callable, Dict, List, Optional

log = logging.getLogger(__name__)

DIALOG_CLASS = "#32770"   # Windows 標準の小窓（確認・エラー・入力）


def available() -> bool:
    return sys.platform == "win32"


_API: Dict[str, object] = {}


def _apis():  # type: ignore[no-untyped-def]
    """型を明示した user32 / kernel32（他のモジュールの windll の設定に影響しないよう別に読む）。"""
    if not _API:
        import ctypes
        from ctypes import wintypes
        user32 = ctypes.WinDLL("user32", use_last_error=True)  # type: ignore[attr-defined]
        k32 = ctypes.WinDLL("kernel32", use_last_error=True)  # type: ignore[attr-defined]
        user32.IsWindowVisible.argtypes = [wintypes.HWND]
        user32.IsIconic.argtypes = [wintypes.HWND]
        user32.GetWindowTextLengthW.argtypes = [wintypes.HWND]
        user32.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
        user32.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
        user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
        user32.GetWindowThreadProcessId.restype = wintypes.DWORD
        k32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        k32.OpenProcess.restype = wintypes.HANDLE
        k32.QueryFullProcessImageNameW.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR,
                                                   ctypes.POINTER(wintypes.DWORD)]
        k32.QueryFullProcessImageNameW.restype = wintypes.BOOL
        k32.CloseHandle.argtypes = [wintypes.HANDLE]
        _API.update(user32=user32, k32=k32)
    return _API["user32"], _API["k32"]


def list_windows() -> List[Dict[str, object]]:
    """見えているトップレベルウィンドウの一覧（題名・クラス・PID・exe・最小化）。"""
    if not available():
        return []
    import ctypes
    from ctypes import wintypes
    user32, k32 = _apis()
    out: List[Dict[str, object]] = []
    exe_cache: Dict[int, str] = {}

    def exe_of(pid: int) -> str:
        if pid in exe_cache:
            return exe_cache[pid]
        path = ""
        h = k32.OpenProcess(0x1000, False, pid)   # PROCESS_QUERY_LIMITED_INFORMATION
        if h:
            try:
                buf = ctypes.create_unicode_buffer(1024)
                size = wintypes.DWORD(1024)
                if k32.QueryFullProcessImageNameW(h, 0, buf, ctypes.byref(size)):
                    path = buf.value
            finally:
                k32.CloseHandle(h)
        exe_cache[pid] = path
        return path

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def cb(hwnd, _lp):  # type: ignore[no-untyped-def]
        try:
            if not user32.IsWindowVisible(hwnd):
                return True
            n = user32.GetWindowTextLengthW(hwnd)
            title = ""
            if n > 0:
                b = ctypes.create_unicode_buffer(n + 1)
                user32.GetWindowTextW(hwnd, b, n + 1)
                title = b.value
            cb_ = ctypes.create_unicode_buffer(256)
            user32.GetClassNameW(hwnd, cb_, 256)
            pid = wintypes.DWORD(0)
            user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
            out.append({"hwnd": int(hwnd or 0), "title": title, "class": cb_.value, "pid": int(pid.value),
                        "exe": exe_of(int(pid.value)), "iconic": bool(user32.IsIconic(hwnd))})
        except Exception:  # noqa: BLE001
            pass
        return True

    try:
        user32.EnumWindows(cb, 0)
    except Exception:  # noqa: BLE001
        return []
    return out


def pid_of_hwnd(hwnd: int) -> int:
    if not available() or not hwnd:
        return 0
    import ctypes
    from ctypes import wintypes
    pid = wintypes.DWORD(0)
    try:
        user32, _k = _apis()
        user32.GetWindowThreadProcessId(wintypes.HWND(hwnd), ctypes.byref(pid))
    except Exception:  # noqa: BLE001
        return 0
    return int(pid.value)


def excel_with_window() -> Optional[int]:
    """画面（XLMAIN）のある Excel の数。tasklist の EXCEL.EXE 数より少なければ、見えない Excel が残っている。"""
    if not available():
        return None
    return len({w["pid"] for w in list_windows()
                if os.path.basename(str(w.get("exe") or "")).lower() == "excel.exe" and w.get("class") == "XLMAIN"})


def describe(w: Dict[str, object]) -> str:
    kind = "小窓" if w.get("class") == DIALOG_CLASS else "画面"
    state = "、最小化" if w.get("iconic") else ""
    exe = os.path.basename(str(w.get("exe") or "")) or "?"
    return f"{kind}「{w.get('title') or '（題名なし）'}」({exe} pid={w.get('pid')} class={w.get('class')}{state})"


class WindowWatcher:
    """SymNavi / Excel の画面の出入りをログに書く。小窓が出たら on_dialog で知らせる。"""

    def __init__(self, symnavi_exe: str, interval: float = 1.0,
                 on_dialog: Optional[Callable[[Dict[str, object]], None]] = None) -> None:
        self.sym_dir = os.path.normcase(os.path.dirname(os.path.abspath(symnavi_exe))) if symnavi_exe else ""
        self.interval = interval
        self.on_dialog = on_dialog
        self._stop = threading.Event()
        self._th: Optional[threading.Thread] = None
        self._seen: Dict[int, str] = {}
        self.symnavi_seen = False

    def is_symnavi(self, w: Dict[str, object]) -> bool:
        exe = os.path.normcase(str(w.get("exe") or ""))
        return bool(self.sym_dir and exe and os.path.dirname(exe) == self.sym_dir)

    @staticmethod
    def is_excel(w: Dict[str, object]) -> bool:
        return os.path.basename(str(w.get("exe") or "")).lower() == "excel.exe"

    def snapshot(self) -> List[Dict[str, object]]:
        return [w for w in list_windows() if self.is_symnavi(w) or self.is_excel(w)]

    def poll(self) -> List[Dict[str, object]]:
        """1 回見る。変化をログに書き、今の対象画面を返す。"""
        now = self.snapshot()
        cur = {int(w["hwnd"]): describe(w) for w in now}
        for hwnd, text in cur.items():
            if self._seen.get(hwnd) != text:
                who = "SymNavi" if any(self.is_symnavi(w) for w in now if int(w["hwnd"]) == hwnd) else "Excel"
                log.info("%s の%s: %s", who, "画面が変わりました" if hwnd in self._seen else "画面が出ました", text)
                w = next(x for x in now if int(x["hwnd"]) == hwnd)
                if w.get("class") == DIALOG_CLASS and self.on_dialog:
                    try:
                        self.on_dialog(w)
                    except Exception:  # noqa: BLE001
                        pass
        for hwnd in set(self._seen) - set(cur):
            log.info("画面が閉じました: %s", self._seen[hwnd])
        self._seen = cur
        if any(self.is_symnavi(w) for w in now):
            self.symnavi_seen = True
        return now

    def wait_symnavi(self, timeout: float, cancel: Optional[Callable[[], bool]] = None,
                     tick: Optional[Callable[[float], None]] = None) -> bool:
        """SymNavi の画面が出るまで待つ。出たら True、timeout で False。"""
        t0 = time.time()
        while time.time() - t0 < timeout:
            if any(self.is_symnavi(w) for w in self.poll()):
                return True
            if cancel and cancel():
                return False
            if tick:
                tick(time.time() - t0)
            time.sleep(0.5)
        return False

    def start(self) -> "WindowWatcher":
        if not available():
            return self

        def loop() -> None:
            while not self._stop.wait(self.interval):
                try:
                    self.poll()
                except Exception:  # noqa: BLE001  見張りの失敗で処理は止めない
                    pass

        self._th = threading.Thread(target=loop, name="win-watch", daemon=True)
        self._th.start()
        return self

    def stop(self) -> None:
        self._stop.set()
        if self._th:
            self._th.join(timeout=3)
        try:
            self.poll()   # 最後の状態を残す
        except Exception:  # noqa: BLE001
            pass
