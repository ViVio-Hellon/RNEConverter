"""メイン画面（tkinter、標準ライブラリのみ）。

タブ構成:
- 実行   : 現在の設定の要約、実行ボタン、進捗、ログ
- 設定   : 出力先 / 参照先 / RNE 一覧 / 認証 を編集して保存

設定の保存先:
- 出力先・参照先・RNE 一覧 → <アプリ本体>/config/settings.json, rne_list.json
- 認証情報 → %LOCALAPPDATA%\\RNEConverter\\config\\credentials.json
"""
from __future__ import annotations

import json
import logging
import queue
import threading
import tkinter as tk
from pathlib import Path
from tkinter import filedialog, messagebox, scrolledtext, ttk
from typing import Any, Dict, List, Optional

from . import config_store
from .config import ConfigError, Settings, load_settings
from .locking import LocalLock, LockHeld
from .paths import AppPaths
from .progress import Reporter

log = logging.getLogger(__name__)


class QueueLogHandler(logging.Handler):
    def __init__(self, q: "queue.Queue[tuple]") -> None:
        super().__init__()
        self.q = q
        self.setFormatter(logging.Formatter("%(asctime)s %(levelname)-5s %(message)s", "%H:%M:%S"))

    def emit(self, record: logging.LogRecord) -> None:
        try:
            self.q.put(("log", self.format(record)))
        except Exception:  # noqa: BLE001
            pass


class GuiReporter(Reporter):
    def __init__(self, q: "queue.Queue[tuple]") -> None:
        self.q = q

    def progress(self, overall: float, current: float, text: str = "") -> None:
        self.q.put(("progress", overall, current, text))

    def item(self, name: str, status: str, detail: str = "") -> None:
        self.q.put(("item", name, status, detail))

    def stage(self, text: str) -> None:
        self.q.put(("stage", text))

    def step(self, i: int, n: int, text: str) -> None:
        self.q.put(("step", i, n, text))

    def done(self, text: str) -> None:
        self.q.put(("done", text))

    def fail(self, text: str) -> None:
        self.q.put(("fail", text))


class RneDialog(tk.Toplevel):
    """RNE 一覧の 1 行を編集する小さなダイアログ。"""

    def __init__(self, master: tk.Misc, entry: Optional[Dict[str, Any]] = None) -> None:
        super().__init__(master)
        self.title("RNE 定義")
        self.resizable(False, False)
        self.result: Optional[Dict[str, Any]] = None
        e = entry or {}
        self.v_enabled = tk.BooleanVar(value=e.get("enabled", True))
        self.v_rne = tk.StringVar(value=e.get("rne", ""))
        self.v_output = tk.StringVar(value=e.get("output", ""))
        self.v_keys = tk.StringVar(value=",".join(e.get("key_columns", [])))
        frm = ttk.Frame(self, padding=12)
        frm.grid()
        ttk.Checkbutton(frm, text="有効", variable=self.v_enabled).grid(row=0, column=0, columnspan=2, sticky="w")
        ttk.Label(frm, text="RNE ファイル名（参照先フォルダ内、またはフルパス）").grid(row=1, column=0, sticky="w")
        ttk.Entry(frm, textvariable=self.v_rne, width=48).grid(row=1, column=1, sticky="we", pady=2)
        ttk.Label(frm, text="出力名（<出力名>.sqlite3）").grid(row=2, column=0, sticky="w")
        ttk.Entry(frm, textvariable=self.v_output, width=48).grid(row=2, column=1, sticky="we", pady=2)
        ttk.Label(frm, text="キー列（カンマ区切り。インデックスを作る）").grid(row=3, column=0, sticky="w")
        ttk.Entry(frm, textvariable=self.v_keys, width=48).grid(row=3, column=1, sticky="we", pady=2)
        btns = ttk.Frame(frm)
        btns.grid(row=4, column=0, columnspan=2, sticky="e", pady=(8, 0))
        ttk.Button(btns, text="OK", command=self._ok).pack(side="left", padx=4)
        ttk.Button(btns, text="キャンセル", command=self.destroy).pack(side="left")
        self.transient(master)
        self.grab_set()
        self.wait_window()

    def _ok(self) -> None:
        if not self.v_rne.get().strip() or not self.v_output.get().strip():
            messagebox.showwarning("入力不足", "RNE ファイル名と出力名は必須です", parent=self)
            return
        self.result = {
            "enabled": self.v_enabled.get(),
            "rne": self.v_rne.get().strip(),
            "output": self.v_output.get().strip(),
            "key_columns": [k.strip() for k in self.v_keys.get().split(",") if k.strip()],
            "type_overrides": {},
        }
        self.destroy()


class App(tk.Tk):
    def __init__(self, app_root: Path, paths: AppPaths) -> None:
        super().__init__()
        self.app_root = app_root
        self.paths = paths
        self.title("RNE Converter (SQLite)")
        self.geometry("820x600")
        self.minsize(720, 520)
        self.q: "queue.Queue[tuple]" = queue.Queue()
        self.running = False
        self.cancel = threading.Event()
        self.protocol("WM_DELETE_WINDOW", self.on_close)
        self.settings: Optional[Settings] = None
        self.rne_entries: List[Dict[str, Any]] = []

        nb = ttk.Notebook(self)
        nb.pack(fill="both", expand=True, padx=8, pady=8)
        self.tab_run = ttk.Frame(nb, padding=10)
        self.tab_cfg = ttk.Frame(nb, padding=10)
        nb.add(self.tab_run, text="  実行  ")
        nb.add(self.tab_cfg, text="  設定  ")
        self._build_run_tab()
        self._build_settings_tab()

        logging.getLogger().addHandler(QueueLogHandler(self.q))
        self.reload_settings()
        self.after(200, self._poll)

    # ---------------- 実行タブ ----------------
    def _build_run_tab(self) -> None:
        f = self.tab_run
        self.v_summary = tk.StringVar()
        ttk.Label(f, textvariable=self.v_summary, justify="left").pack(anchor="w")
        row = ttk.Frame(f)
        row.pack(fill="x", pady=(8, 4))
        self.btn_run = ttk.Button(row, text="実行", command=self.start_run)
        self.btn_run.pack(side="left")
        ttk.Button(row, text="設定を再読込", command=lambda: self.reload_settings(confirm=True)).pack(side="left", padx=6)
        ttk.Button(row, text="ログフォルダを開く", command=self.open_logs).pack(side="left")
        self.v_stage = tk.StringVar(value="待機中")
        self.v_elapsed = tk.StringVar(value="")
        head = ttk.Frame(f)
        head.pack(fill="x", pady=(6, 0))
        ttk.Label(head, textvariable=self.v_stage, font=("", 10, "bold")).pack(side="left")
        ttk.Label(head, textvariable=self.v_elapsed, foreground="#666").pack(side="right")
        ttk.Label(f, text="全体").pack(anchor="w")
        self.bar = ttk.Progressbar(f, mode="determinate", maximum=100)
        self.bar.pack(fill="x", pady=(0, 4))
        self.v_current = tk.StringVar(value="")
        ttk.Label(f, textvariable=self.v_current, foreground="#444").pack(anchor="w")
        self.bar2 = ttk.Progressbar(f, mode="determinate", maximum=100)
        self.bar2.pack(fill="x", pady=(0, 6))
        self.items = ttk.Treeview(f, columns=("status", "detail"), show="headings", height=4)
        self.items.heading("status", text="状態")
        self.items.heading("detail", text="内容")
        self.items.column("status", width=90, anchor="w")
        self.items.column("detail", width=600, anchor="w")
        self.items.pack(fill="x", pady=(0, 6))
        self.txt = scrolledtext.ScrolledText(f, height=12, state="disabled", font=("Consolas", 9))
        self.txt.pack(fill="both", expand=True)
        self._run_started: Optional[float] = None
        self._tick()

    def _form_snapshot(self) -> Dict[str, Any]:
        snap = {k: v.get() for k, v in self.v.items()}
        snap["_rne"] = json.dumps(self.rne_entries, ensure_ascii=False, sort_keys=True)
        return snap

    def form_dirty(self) -> bool:
        """設定タブに保存していない変更があるか。"""
        return bool(self.v) and self._form_snapshot() != getattr(self, "_loaded_snapshot", self._form_snapshot())

    def reload_settings(self, confirm: bool = False) -> None:
        """設定を読み直す。confirm=True（ボタンから）のときは未保存の変更があれば確認する。"""
        if confirm and self.form_dirty():
            if not messagebox.askyesno("未保存の変更", "設定タブに保存していない変更があります。破棄して読み直しますか？", parent=self):
                return
        try:
            self.settings = load_settings(self.app_root, self.paths.base)
            s = self.settings
            n = sum(1 for r in s.rne_list if r.enabled)
            self.v_summary.set(f"出力先: {s.output.save_dir}\n参照先(RNE): {s.extract.rne_dir}\n"
                               f"抽出方式: {s.extract.mode}    有効な RNE: {n} / {len(s.rne_list)}")
        except ConfigError as e:
            self.settings = None
            self.v_summary.set(f"設定エラー（設定タブで修正してください）:\n{e}")
        self._load_settings_into_form()

    LOG_MAX_LINES = 2000

    def on_close(self) -> None:
        if self.running:
            if not messagebox.askyesno("実行中", "処理を実行中です。中断して閉じますか？\n（SymNavi と cscript は終了させます。配布済みのファイルはそのまま残ります）", parent=self):
                return
            self.cancel.set()
            from .extract.symnavi import kill_children
            kill_children()
        self.destroy()

    def start_run(self) -> None:
        if self.running:
            return
        # 窓を開いたまま放置している間に設定が変わっていても、実行時は保存済みの設定を使う
        # （設定タブの未保存の入力は触らない。保存していない変更は実行に使われない）
        try:
            self.settings = load_settings(self.app_root, self.paths.base)
        except ConfigError as e:
            self.settings = None
            self.v_summary.set(f"設定エラー（設定タブで修正してください）:\n{e}")
        if self.settings is None:
            messagebox.showerror("設定エラー", "設定に誤りがあります。設定タブを確認してください。")
            return
        self.running = True
        self.cancel.clear()
        self.btn_run["state"] = "disabled"
        self.bar["value"] = 0
        self.bar2["value"] = 0
        self.v_current.set("")
        for i in self.items.get_children():
            self.items.delete(i)
        import time as _t
        self._run_started = _t.time()
        self._append_log("---- 実行開始 ----")
        s = self.settings

        def worker() -> None:
            from .locking import LocalLock, LockHeld
            from .main import run_job
            try:
                with LocalLock(self.paths.runtime):
                    rc = run_job(s, self.paths, GuiReporter(self.q), cancel=self.cancel, trigger="gui")
            except LockHeld as e:
                self.q.put(("fail", str(e)))
                rc = 3
            except Exception as e:  # noqa: BLE001
                log.exception("実行中に例外")
                self.q.put(("fail", f"{type(e).__name__}: {e}"))
                rc = 1
            self.q.put(("exit", rc))

        threading.Thread(target=worker, daemon=True).start()

    def open_logs(self) -> None:
        import subprocess
        import sys
        p = str(self.paths.logs)
        try:
            if sys.platform == "win32":
                subprocess.Popen(["explorer", p])
            else:
                subprocess.Popen(["xdg-open", p])
        except Exception as e:  # noqa: BLE001
            messagebox.showinfo("ログ", f"{p}\n({e})")

    _STATUS_LABEL = {"waiting": "待機", "running": "処理中", "ok": "完了", "error": "失敗"}

    def _set_item(self, name: str, status: str, detail: str) -> None:
        label = self._STATUS_LABEL.get(status, status)
        if self.items.exists(name):
            self.items.item(name, values=(label, detail))
        else:
            self.items.insert("", "end", iid=name, text=name, values=(label, detail))
        # 名前は 1 列目に含めて見せる
        self.items.item(name, values=(f"{label}", f"{name}: {detail}"))

    def _tick(self) -> None:
        if self.running and self._run_started:
            import time as _t
            sec = int(_t.time() - self._run_started)
            self.v_elapsed.set(f"経過 {sec // 60:02d}:{sec % 60:02d}")
        self.after(500, self._tick)

    def _append_log(self, line: str) -> None:
        self.txt["state"] = "normal"
        self.txt.insert("end", line + "\n")
        # 長時間開いたままでもメモリを食い続けないように、古い行を捨てる
        excess = int(self.txt.index("end-1c").split(".")[0]) - self.LOG_MAX_LINES
        if excess > 0:
            self.txt.delete("1.0", f"{excess + 1}.0")
        self.txt.see("end")
        self.txt["state"] = "disabled"

    def _poll(self) -> None:
        try:
            while True:
                msg = self.q.get_nowait()
                kind = msg[0]
                if kind == "log":
                    self._append_log(msg[1])
                elif kind == "stage":
                    self.v_stage.set(msg[1])
                elif kind == "step":
                    pass  # 全体 % は progress で更新する
                elif kind == "progress":
                    _, overall, current, text = msg
                    self.bar["value"] = overall
                    self.bar2["value"] = current
                    if text:
                        self.v_current.set(text)
                elif kind == "item":
                    _, name, status, detail = msg
                    self._set_item(name, status, detail)
                elif kind == "done":
                    self.v_stage.set("完了: " + msg[1])
                    self.bar["value"] = 100
                elif kind == "fail":
                    self.v_stage.set("失敗: " + msg[1])
                elif kind == "exit":
                    self.running = False
                    self._run_started = None
                    self.btn_run["state"] = "normal"
                    self._append_log(f"---- 終了 (code={msg[1]}) ----")
        except queue.Empty:
            pass
        self.after(200, self._poll)

    # ---------------- 設定タブ ----------------
    def _build_settings_tab(self) -> None:
        f = self.tab_cfg
        sub = ttk.Notebook(f)
        sub.pack(fill="both", expand=True)
        self.v: Dict[str, tk.Variable] = {}

        # --- 出力先 ---
        t1 = ttk.Frame(sub, padding=10)
        sub.add(t1, text="出力先")
        self._path_row(t1, 0, "save_dir", "配布先フォルダ（<出力名>.sqlite3 を置く共有フォルダ）", kind="dir")
        self._entry_row(t1, 1, "table_name", "テーブル名（既定: 仕掛）")
        self._check_row(t1, 2, "empty_as_null", "空値を NULL にする（オフ = 空文字のまま。現行 accdb と同じ）")
        self._entry_row(t1, 3, "keep_versions", "差し替えできなかった時に残す世代数")
        self._entry_row(t1, 4, "replace_retries", "差し替えの再試行回数")
        self._entry_row(t1, 5, "replace_wait_sec", "再試行の待ち秒数")
        self._check_row(t1, 6, "also_write_local_copy", "配布した sqlite3 の控えを %LOCALAPPDATA% にも残す")
        self._check_row(t1, 7, "share_lock", "共有フォルダにロックファイルを置いて他 PC との同時配布を防ぐ")
        self._check_row(t1, 8, "also_write_csv", "CSV も一緒に配布する（SQLite を直接読めない Excel / VBA などのツール向け）")
        ttk.Label(t1, text="CSV の文字コード").grid(row=9, column=0, sticky="w", pady=2)
        self.v["csv_encoding"] = tk.StringVar()
        ttk.Combobox(t1, textvariable=self.v["csv_encoding"], values=["cp932", "utf-8-sig"], state="readonly", width=12).grid(row=9, column=1, sticky="w", pady=2)
        self._check_row(t1, 10, "also_write_parquet", "Parquet も一緒に配布する（Power BI / pandas などの分析ツール向け）")
        t1.columnconfigure(1, weight=1)

        # --- 参照先 ---
        t2 = ttk.Frame(sub, padding=10)
        sub.add(t2, text="参照先")
        self._path_row(t2, 0, "rne_dir", "RNE ファイルのフォルダ", kind="dir")
        ttk.Label(t2, text="抽出方式").grid(row=1, column=0, sticky="w", pady=2)
        self.v["mode"] = tk.StringVar()
        ttk.Combobox(t2, textvariable=self.v["mode"], values=["symnavi", "tsv_dir"], state="readonly", width=12).grid(row=1, column=1, sticky="w", pady=2)
        self._path_row(t2, 2, "tsv_dir", "TSV フォルダ（抽出方式 tsv_dir のとき。検証用）", kind="dir")
        self._path_row(t2, 3, "symnavi_exe", "SymNavi.exe", kind="file")
        self._entry_row(t2, 4, "server", "SymNavi サーバー名")
        self._entry_row(t2, 5, "symnavi_args", "SymNavi 起動オプション（既定: -d -u）")
        self._entry_row(t2, 6, "sheet_name", "SymNavi が出力するシート名（既定: Page1）")
        self._entry_row(t2, 7, "startup_wait_sec", "SymNavi 起動待ち秒数")
        self._entry_row(t2, 8, "dde_timeout_sec", "保存完了待ち秒数")
        self._path_row(t2, 9, "cscript", "cscript.exe（ACE が 32bit なら SysWOW64 側）", kind="file")
        t2.columnconfigure(1, weight=1)

        # --- RNE 一覧 ---
        t3 = ttk.Frame(sub, padding=10)
        sub.add(t3, text="RNE 一覧")
        cols = ("enabled", "rne", "output", "keys")
        self.tree = ttk.Treeview(t3, columns=cols, show="headings", height=10)
        for c, w, h in (("enabled", 50, "有効"), ("rne", 260, "RNE ファイル"), ("output", 160, "出力名"), ("keys", 200, "キー列")):
            self.tree.heading(c, text=h)
            self.tree.column(c, width=w, anchor="w")
        self.tree.pack(fill="both", expand=True)
        b = ttk.Frame(t3)
        b.pack(fill="x", pady=(6, 0))
        ttk.Button(b, text="追加", command=self._rne_add).pack(side="left")
        ttk.Button(b, text="編集", command=self._rne_edit).pack(side="left", padx=4)
        ttk.Button(b, text="削除", command=self._rne_delete).pack(side="left")
        ttk.Button(b, text="有効/無効", command=self._rne_toggle).pack(side="left", padx=4)

        # --- 認証 ---
        t4 = ttk.Frame(sub, padding=10)
        sub.add(t4, text="認証")
        self._entry_row(t4, 0, "cred_id", "SymNavi ログイン ID")
        self._entry_row(t4, 1, "cred_pass", "パスワード", show="*")
        ttk.Label(t4, text=f"保存先: {config_store.credentials_path(self.paths.base)}\n"
                           "（この PC のユーザー領域。共有フォルダやリポジトリには置かれません。環境変数 RNE_SYMNAVI_ID / RNE_SYMNAVI_PASS があればそちらが優先）",
                  foreground="#666", wraplength=700, justify="left").grid(row=2, column=0, columnspan=2, sticky="w", pady=(8, 0))
        t4.columnconfigure(1, weight=1)

        bottom = ttk.Frame(f)
        bottom.pack(fill="x", pady=(8, 0))
        ttk.Button(bottom, text="保存", command=self.save_settings).pack(side="right")
        ttk.Button(bottom, text="読み直す（変更を破棄）", command=lambda: self.reload_settings(confirm=True)).pack(side="right", padx=6)
        self.v_cfg_msg = tk.StringVar()
        ttk.Label(bottom, textvariable=self.v_cfg_msg, foreground="#0a555d").pack(side="left")

    def _entry_row(self, parent: ttk.Frame, row: int, key: str, label: str, show: Optional[str] = None) -> None:
        ttk.Label(parent, text=label).grid(row=row, column=0, sticky="w", pady=2, padx=(0, 8))
        self.v[key] = tk.StringVar()
        ttk.Entry(parent, textvariable=self.v[key], show=show).grid(row=row, column=1, sticky="we", pady=2)

    def _check_row(self, parent: ttk.Frame, row: int, key: str, label: str) -> None:
        self.v[key] = tk.BooleanVar()
        ttk.Checkbutton(parent, text=label, variable=self.v[key]).grid(row=row, column=0, columnspan=2, sticky="w", pady=2)

    def _path_row(self, parent: ttk.Frame, row: int, key: str, label: str, kind: str) -> None:
        ttk.Label(parent, text=label).grid(row=row, column=0, sticky="w", pady=2, padx=(0, 8))
        self.v[key] = tk.StringVar()
        cell = ttk.Frame(parent)
        cell.grid(row=row, column=1, sticky="we", pady=2)
        cell.columnconfigure(0, weight=1)
        ttk.Entry(cell, textvariable=self.v[key]).grid(row=0, column=0, sticky="we")

        def browse() -> None:
            cur = self.v[key].get()
            if kind == "dir":
                p = filedialog.askdirectory(initialdir=cur or None, parent=self)
            else:
                p = filedialog.askopenfilename(initialdir=str(Path(cur).parent) if cur else None, parent=self)
            if p:
                self.v[key].set(str(Path(p)))

        ttk.Button(cell, text="参照...", command=browse, width=8).grid(row=0, column=1, padx=(4, 0))

    def _load_settings_into_form(self) -> None:
        raw = config_store.load_raw_settings(self.app_root)
        out = raw.get("output", {})
        ex = raw.get("extract", {})
        sy = raw.get("symnavi", {})
        cs = raw.get("cscript", {})
        lk = raw.get("lock", {})
        setv = lambda k, val: self.v[k].set(val)  # noqa: E731
        setv("save_dir", out.get("save_dir", ""))
        setv("table_name", out.get("table_name", "仕掛"))
        setv("empty_as_null", bool(out.get("empty_as_null", False)))
        setv("keep_versions", str(out.get("keep_versions", 3)))
        setv("replace_retries", str(out.get("replace_retries", 10)))
        setv("replace_wait_sec", str(out.get("replace_wait_sec", 3)))
        setv("also_write_local_copy", bool(out.get("also_write_local_copy", True)))
        setv("share_lock", bool(lk.get("share_lock", True)))
        setv("also_write_csv", bool(out.get("also_write_csv", False)))
        setv("also_write_parquet", bool(out.get("also_write_parquet", False)))
        setv("csv_encoding", out.get("csv_encoding", "cp932"))
        setv("rne_dir", ex.get("rne_dir", "{APP_ROOT}/rne"))
        setv("mode", ex.get("mode", "symnavi"))
        setv("tsv_dir", ex.get("tsv_dir", "{APP_ROOT}/rne"))
        setv("symnavi_exe", sy.get("exe", ""))
        setv("server", sy.get("server", ""))
        setv("symnavi_args", sy.get("args", "-d -u"))
        setv("sheet_name", sy.get("sheet_name", "Page1"))
        setv("startup_wait_sec", str(sy.get("startup_wait_sec", 30)))
        setv("dde_timeout_sec", str(sy.get("dde_timeout_sec", 120)))
        setv("cscript", cs.get("path", ""))
        cred = config_store.load_credentials(self.paths.base)
        setv("cred_id", cred["id"])
        setv("cred_pass", cred["pass"])
        self.rne_entries = config_store.load_raw_rne_list(self.app_root)
        self._refresh_tree()
        self._loaded_snapshot = self._form_snapshot()

    def _refresh_tree(self) -> None:
        for i in self.tree.get_children():
            self.tree.delete(i)
        for idx, e in enumerate(self.rne_entries):
            self.tree.insert("", "end", iid=str(idx), values=("○" if e.get("enabled", True) else "－", e.get("rne", ""),
                                                            e.get("output", ""), ",".join(e.get("key_columns", []))))

    def _selected_index(self) -> Optional[int]:
        sel = self.tree.selection()
        return int(sel[0]) if sel else None

    def _rne_add(self) -> None:
        d = RneDialog(self)
        if d.result:
            self.rne_entries.append(d.result)
            self._refresh_tree()

    def _rne_edit(self) -> None:
        i = self._selected_index()
        if i is None:
            return
        d = RneDialog(self, self.rne_entries[i])
        if d.result:
            d.result["type_overrides"] = self.rne_entries[i].get("type_overrides", {})
            self.rne_entries[i] = d.result
            self._refresh_tree()

    def _rne_delete(self) -> None:
        i = self._selected_index()
        if i is None:
            return
        if messagebox.askyesno("削除", f"{self.rne_entries[i].get('output')} を一覧から削除しますか？", parent=self):
            del self.rne_entries[i]
            self._refresh_tree()

    def _rne_toggle(self) -> None:
        i = self._selected_index()
        if i is None:
            return
        self.rne_entries[i]["enabled"] = not self.rne_entries[i].get("enabled", True)
        self._refresh_tree()

    def collect_updates(self) -> Dict[str, Any]:
        g = lambda k: self.v[k].get()  # noqa: E731

        def num(k: str, cast, default):
            try:
                return cast(g(k))
            except (TypeError, ValueError):
                raise ConfigError(f"{k} は数値で入力してください: {g(k)!r}")

        return {
            "output": {
                "save_dir": g("save_dir").strip(),
                "table_name": g("table_name").strip() or "仕掛",
                "empty_as_null": bool(g("empty_as_null")),
                "keep_versions": num("keep_versions", int, 3),
                "replace_retries": num("replace_retries", int, 10),
                "replace_wait_sec": num("replace_wait_sec", float, 3.0),
                "also_write_local_copy": bool(g("also_write_local_copy")),
                "also_write_csv": bool(g("also_write_csv")),
                "also_write_parquet": bool(g("also_write_parquet")),
                "csv_encoding": g("csv_encoding") or "cp932",
            },
            "lock": {"share_lock": bool(g("share_lock"))},
            "extract": {"mode": g("mode"), "rne_dir": g("rne_dir").strip(), "tsv_dir": g("tsv_dir").strip()},
            "symnavi": {
                "exe": g("symnavi_exe").strip(),
                "server": g("server").strip(),
                "args": g("symnavi_args").strip(),
                "sheet_name": g("sheet_name").strip() or "Page1",
                "startup_wait_sec": num("startup_wait_sec", int, 30),
                "dde_timeout_sec": num("dde_timeout_sec", int, 120),
            },
            "cscript": {"path": g("cscript").strip()},
        }

    def save_settings(self) -> None:
        try:
            updates = self.collect_updates()
            config_store.save_settings(self.app_root, updates)
            config_store.save_rne_list(self.app_root, self.rne_entries)
            config_store.save_credentials(self.paths.base, self.v["cred_id"].get().strip(), self.v["cred_pass"].get())
            load_settings(self.app_root, self.paths.base)  # 検証
        except ConfigError as e:
            self.v_cfg_msg.set("保存しましたが設定に問題があります")
            messagebox.showwarning("設定の確認", str(e), parent=self)
        except OSError as e:
            messagebox.showerror("保存失敗", str(e), parent=self)
            return
        else:
            self.v_cfg_msg.set("保存しました")
        self.reload_settings()


def run_gui(app_root: Path, paths: AppPaths) -> int:
    """窓は 1 つだけ。2 つ目は案内を出して終わる（実行の重複は別途 app.lock で防ぐ）。"""
    try:
        with LocalLock(paths.runtime, name="gui.lock"):
            app = App(app_root, paths)
            app.mainloop()
            return 0
    except LockHeld as e:
        log.warning("%s", e)
        root = tk.Tk()
        root.withdraw()
        messagebox.showinfo("RNE Converter", f"すでに画面が開いています。そちらを使ってください。\n\n{e}")
        root.destroy()
        return 3
