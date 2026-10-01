"""実行状態とログ。**サーバーに 1 つだけ持ち、全タブが同じものを見る。**

どのタブから実行しても、どのタブを閉じても、処理はサーバー側で続く。
タブを開き直したり別のタブで開いたりしても、ここを読めば同じ進捗が出る。
"""
from __future__ import annotations

import logging
import threading
import time
from collections import deque
from datetime import datetime
from typing import Any, Deque, Dict, List, Optional, Tuple

from ..progress import ConsoleReporter

LOG_KEEP = 3000


class LogBuffer(logging.Handler):
    """ログを番号付きで保持する。画面は「前回の続きの番号から」取りに来る。"""

    def __init__(self, keep: int = LOG_KEEP) -> None:
        super().__init__()
        self._lines: Deque[Tuple[int, str]] = deque(maxlen=keep)
        self._seq = 0
        self._lock = threading.Lock()
        self.setFormatter(logging.Formatter("%(asctime)s %(levelname)-5s %(message)s", "%H:%M:%S"))

    def emit(self, record: logging.LogRecord) -> None:
        try:
            line = self.format(record)
        except Exception:  # noqa: BLE001
            return
        with self._lock:
            self._seq += 1
            self._lines.append((self._seq, line))

    def since(self, seq: int, limit: int = 500) -> Tuple[int, List[Dict[str, Any]]]:
        with self._lock:
            items = [{"seq": s, "line": l} for s, l in self._lines if s > seq]
            last = self._seq
        return last, items[-limit:]


class JobState:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self.job_id = 0
        self.running = False
        self.cancel = threading.Event()
        self.thread: Optional[threading.Thread] = None
        self._reset()

    def _reset(self) -> None:
        self.started: Optional[float] = None
        self.finished: Optional[float] = None
        self.rc: Optional[int] = None
        self.stage = "待機中"
        self.overall = 0.0
        self.current = 0.0
        self.text = ""
        self.items: Dict[str, Dict[str, str]] = {}
        self.result = ""
        self.result_ok: Optional[bool] = None
        self.started_by = ""
        self.run_id = ""

    def try_start(self, started_by: str) -> Optional[int]:
        """実行中でなければ新しい実行を始めて番号を返す。実行中なら None。"""
        with self._lock:
            if self.running:
                return None
            self.job_id += 1
            self._reset()
            self.running = True
            self.cancel.clear()
            self.started = time.time()
            self.stage = "開始しています"
            self.started_by = started_by
            return self.job_id

    def finish(self, rc: int) -> None:
        with self._lock:
            self.running = False
            self.finished = time.time()
            self.rc = rc
            if self.result_ok is None:
                self.result_ok = rc == 0

    def update(self, **kw: Any) -> None:
        with self._lock:
            for k, v in kw.items():
                setattr(self, k, v)

    def set_item(self, name: str, status: str, detail: str) -> None:
        with self._lock:
            self.items[name] = {"name": name, "status": status, "detail": detail}

    def snapshot(self) -> Dict[str, Any]:
        with self._lock:
            now = time.time()
            elapsed = None
            if self.started:
                elapsed = int((self.finished or now) - self.started)
            return {
                "job_id": self.job_id,
                "running": self.running,
                "cancelling": self.running and self.cancel.is_set(),
                "started": datetime.fromtimestamp(self.started).isoformat(timespec="seconds") if self.started else None,
                "finished": datetime.fromtimestamp(self.finished).isoformat(timespec="seconds") if self.finished else None,
                "elapsed": elapsed,
                "rc": self.rc,
                "stage": self.stage,
                "overall": round(self.overall, 1),
                "current": round(self.current, 1),
                "text": self.text,
                "items": list(self.items.values()),
                "result": self.result,
                "result_ok": self.result_ok,
                "started_by": self.started_by,
                "run_id": self.run_id,
            }


class WebReporter(ConsoleReporter):
    """run_job からの進捗を JobState に写す（ログにも従来どおり出す）。"""

    def __init__(self, state: JobState) -> None:
        super().__init__()
        self.state = state

    def stage(self, text: str) -> None:
        super().stage(text)
        self.state.update(stage=text)

    def step(self, i: int, n: int, text: str) -> None:
        super().step(i, n, text)

    def progress(self, overall: float, current: float, text: str = "") -> None:
        super().progress(overall, current, text)
        kw: Dict[str, Any] = {"overall": max(self.state.overall, overall), "current": current}
        if text:
            kw["text"] = text
        self.state.update(**kw)

    def item(self, name: str, status: str, detail: str = "") -> None:
        super().item(name, status, detail)
        self.state.set_item(name, status, detail)

    def done(self, text: str) -> None:
        super().done(text)
        self.state.update(stage="完了", result=text, result_ok=True)

    def fail(self, text: str) -> None:
        super().fail(text)
        self.state.update(stage="失敗あり", result=text, result_ok=False)
