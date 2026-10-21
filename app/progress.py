"""進捗表示。旧 UF1（ラベル 1 つ）の置き換え。

- ConsoleReporter : ログに出すだけ（診断起動・自動実行向け）
- TkReporter      : tkinter の小窓に段階と経過時間を出す（通常起動向け、標準ライブラリのみ）

処理本体は別スレッドで走らせ、UI スレッドはキューを 200ms ごとに見る。
処理が終わっても、失敗した場合は窓を残してログの場所を表示する（基盤仕様書 2.2）。
"""
from __future__ import annotations

import logging
import queue
import threading
import time
from typing import Callable, Optional

log = logging.getLogger(__name__)


class Reporter:
    """進捗の受け口。

    stage    : いま何をしているか（文言）
    step     : 何本目 / 全何本
    progress : 全体 % と、いまの処理の %（0〜100）と補足文
    item     : RNE ごとの状態（waiting / running / ok / error）と補足
    """
    def stage(self, text: str) -> None: ...
    def step(self, i: int, n: int, text: str) -> None: ...
    def progress(self, overall: float, current: float, text: str = "") -> None: ...
    def item(self, name: str, status: str, detail: str = "") -> None: ...
    def done(self, text: str) -> None: ...
    def fail(self, text: str) -> None: ...


_frac_lock = threading.Lock()


class ProgressScope:
    """1 本の RNE の中で、段階ごとの % を全体 % に写す小道具。

    ranges: {"extract": (0, 45), "convert": (45, 55), "build": (55, 85), "publish": (85, 100)}
    """
    RANGES = {"extract": (0, 45), "convert": (45, 55), "build": (55, 85), "publish": (85, 100)}

    def __init__(self, reporter: "Reporter", index: int, total: int, name: str,
                 on_phase: Optional[Callable[[str, str, str], None]] = None) -> None:
        self.r = reporter
        self.index = index
        self.total = max(total, 1)
        self.name = name
        self.on_phase = on_phase   # 実行記録へ「いまどの段階か」を知らせる（失敗した段階を残すため）

    def update(self, phase: str, frac: float, text: str = "") -> None:
        if self.on_phase is not None:
            try:
                self.on_phase(self.name, phase, text)
            except Exception:  # noqa: BLE001  記録の失敗で処理は止めない
                pass
        lo, hi = self.RANGES[phase]
        cur = lo + (hi - lo) * max(0.0, min(1.0, frac))
        shared = getattr(self.r, "_fractions", None)
        if shared is not None:
            # 生成を並べて走らせる時: RNE ごとの進み具合の平均を全体にする（逆戻りしない）
            with _frac_lock:
                shared[self.index] = max(shared.get(self.index, 0.0), cur / 100.0)
                overall = sum(shared.values()) / self.total * 100.0
        else:
            overall = (self.index + cur / 100.0) / self.total * 100.0
        self.r.progress(overall, cur, text)


class ConsoleReporter(Reporter):
    def __init__(self) -> None:
        self._last = -10.0

    def stage(self, text: str) -> None:
        log.info("[stage] %s", text)

    def progress(self, overall: float, current: float, text: str = "") -> None:
        if overall - self._last >= 5 or current >= 100:
            self._last = overall
            log.info("[progress] 全体 %3.0f%%  現在 %3.0f%%  %s", overall, current, text)

    def item(self, name: str, status: str, detail: str = "") -> None:
        log.info("[item] %s: %s %s", name, status, detail)

    def step(self, i: int, n: int, text: str) -> None:
        log.info("[%d/%d] %s", i, n, text)

    def done(self, text: str) -> None:
        log.info("[done] %s", text)

    def fail(self, text: str) -> None:
        log.error("[fail] %s", text)


class TkReporter(Reporter):
    def __init__(self, q: "queue.Queue[tuple]") -> None:
        self.q = q

    def progress(self, overall: float, current: float, text: str = "") -> None:
        self.q.put(("progress", overall, current, text))

    def item(self, name: str, status: str, detail: str = "") -> None:
        self.q.put(("item", name, status, detail))

    def stage(self, text: str) -> None:
        log.info("[stage] %s", text)
        self.q.put(("stage", text))

    def step(self, i: int, n: int, text: str) -> None:
        log.info("[%d/%d] %s", i, n, text)
        self.q.put(("step", i, n, text))

    def done(self, text: str) -> None:
        log.info("[done] %s", text)
        self.q.put(("done", text))

    def fail(self, text: str) -> None:
        log.error("[fail] %s", text)
        self.q.put(("fail", text))


def run_with_ui(title: str, job: Callable[[Reporter], int], log_hint: str = "") -> int:
    """tkinter の窓を出しながら job を別スレッドで実行し、終了コードを返す。tkinter が無ければコンソールで実行。"""
    try:
        import tkinter as tk
        from tkinter import ttk
    except Exception:  # noqa: BLE001
        log.warning("tkinter が使えないためコンソール表示で実行します")
        return job(ConsoleReporter())

    q: "queue.Queue[tuple]" = queue.Queue()
    result = {"code": 1}

    def worker() -> None:
        try:
            result["code"] = job(TkReporter(q))
        except Exception as e:  # noqa: BLE001
            log.exception("処理中に例外")
            q.put(("fail", f"{type(e).__name__}: {e}"))
            result["code"] = 1
        finally:
            q.put(("exit", result["code"]))

    root = tk.Tk()
    root.title(title)
    root.geometry("560x260")
    root.resizable(False, False)
    frm = ttk.Frame(root, padding=12)
    frm.pack(fill="both", expand=True)
    v_stage = tk.StringVar(value="準備中")
    v_step = tk.StringVar(value="")
    v_time = tk.StringVar(value="経過 0 秒")
    ttk.Label(frm, textvariable=v_stage, font=("", 11, "bold")).pack(anchor="w")
    ttk.Label(frm, textvariable=v_step, wraplength=520).pack(anchor="w", pady=(4, 6))
    ttk.Label(frm, text="全体").pack(anchor="w")
    bar = ttk.Progressbar(frm, mode="determinate", maximum=100)
    bar.pack(fill="x")
    v_cur = tk.StringVar(value="")
    ttk.Label(frm, textvariable=v_cur, foreground="#666").pack(anchor="w", pady=(4, 0))
    bar2 = ttk.Progressbar(frm, mode="determinate", maximum=100)
    bar2.pack(fill="x")
    ttk.Label(frm, textvariable=v_time).pack(anchor="w", pady=(6, 0))
    hint = ttk.Label(frm, text=log_hint, foreground="#666", wraplength=520)
    hint.pack(anchor="w", pady=(6, 0))
    btn = ttk.Button(frm, text="閉じる", command=root.destroy, state="disabled")
    btn.pack(anchor="e", pady=(6, 0))

    t0 = time.time()
    state = {"finished": False, "failed": False}

    def poll() -> None:
        try:
            while True:
                msg = q.get_nowait()
                kind = msg[0]
                if kind == "stage":
                    v_stage.set(msg[1])
                elif kind == "step":
                    _, i, n, text = msg
                    v_step.set(text)
                    bar["value"] = 100 * i / n if n else 0
                elif kind == "progress":
                    _, overall, current, text = msg
                    bar["value"] = overall
                    bar2["value"] = current
                    if text:
                        v_cur.set(text)
                elif kind == "item":
                    pass
                elif kind == "done":
                    v_stage.set("完了")
                    v_step.set(msg[1])
                    bar["value"] = 100
                elif kind == "fail":
                    state["failed"] = True
                    v_stage.set("失敗")
                    v_step.set(msg[1])
                elif kind == "exit":
                    state["finished"] = True
                    btn["state"] = "normal"
                    if not state["failed"]:
                        root.after(1500, root.destroy)
        except queue.Empty:
            pass
        if not state["finished"]:
            v_time.set(f"経過 {int(time.time() - t0)} 秒")
        root.after(200, poll)

    threading.Thread(target=worker, daemon=True).start()
    root.after(200, poll)
    root.mainloop()
    return result["code"]
