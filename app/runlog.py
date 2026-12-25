"""実行記録。1 回の実行について「いつ・どの PC で・どの設定で・どこまで進み・どこで・なぜ失敗したか」を残す。

なぜなぜ分析は「事実」から始める。そのための材料を、人の記憶に頼らず機械的に残す:
- 実行番号（テキストログの各行にも付く。grep で 1 回分の行だけを抜ける）
- 設定の控え（パスワードは残さない）。前回成功時との「変化」を出すのに使う
- 環境（PC、利用者、版、Excel / SymNavi の残りプロセス数（前後）、作業フォルダの空き）
- RNE ごとの段階（抽出・変換・生成・配布）の開始時刻と所要秒、最後に出ていた進捗の文言
- 失敗: エラーコード、段階、例外の型・内容・原因の連鎖・トレースバック
- その実行中に出たログ行（上限あり）

置き場所: <log.dir>\\RNEConverter\\runs\\<YYYYMM>\\rneconverter_<実行番号>.json と
          <log.dir>\\RNEConverter\\runs\\rneconverter_index_<PC名>.jsonl（ファイル名にツール名を入れる）。
以前の名前（<実行番号>.json・index_<PC名>.jsonl）と以前の場所（<log.dir> 直下）も読む。
保存先に書けない時はこの PC（%LOCALAPPDATA%\\…\\logs）に書く。履歴は両方を合わせて見る。
"""
from __future__ import annotations

import json
import logging
import os
import platform
import re
import shutil
import subprocess
import sys
import threading
import time
import traceback
from datetime import datetime
from pathlib import Path
from typing import Any, Dict, Iterable, List, Optional

from . import __version__
from .logsetup import host_name, set_run_id, user_name

log = logging.getLogger("rneconverter.runlog")

SCHEMA = 1
MAX_EVENTS = 4000
RUN_ID_RE = re.compile(r"^\d{8}-\d{6}(?:_\d+)?-[A-Za-z0-9_-]{1,40}$")
WRITE_TIMEOUT_SEC = 10.0


_last_id = {"base": "", "n": 0}


def _build() -> str:
    from .buildinfo import current
    return current()


def new_run_id(now: Optional[datetime] = None) -> str:
    """例: 20261001-091503-PC123（同じ秒に 2 回目なら 20261001-091503_2-PC123）。"""
    base = f"{(now or datetime.now()):%Y%m%d-%H%M%S}"
    if base == _last_id["base"]:
        _last_id["n"] += 1
        stamp = f"{base}_{_last_id['n']}"
    else:
        _last_id.update(base=base, n=1)
        stamp = base
    return f"{stamp}-{host_name()}"


def _iso(t: Optional[float] = None) -> str:
    return datetime.fromtimestamp(t if t is not None else time.time()).isoformat(timespec="seconds")


# ---------------- 設定の控え ----------------
def settings_snapshot(s: Any) -> Dict[str, Any]:
    """後で「何が変わったか」を比べるための控え。パスワードは入れない（ID も入れない）。"""
    try:
        sy, out, ex, cs, lk = s.symnavi, s.output, s.extract, s.cscript, s.lock
        return {
            "extract.mode": ex.mode, "extract.rne_dir": ex.rne_dir, "extract.tsv_dir": ex.tsv_dir,
            "symnavi.exe": sy.exe, "symnavi.server": sy.server, "symnavi.args": sy.args,
            "symnavi.sheet_name": sy.sheet_name, "symnavi.startup_wait_sec": sy.startup_wait_sec,
            "symnavi.dde_timeout_sec": sy.dde_timeout_sec, "symnavi.reuse_session": sy.reuse_session, "symnavi.receive": sy.receive, "cscript.path": cs.path,
            "cscript.timeout_sec": cs.timeout_sec, "output.save_dir": out.save_dir,
            "output.table_name": out.table_name, "output.empty_as_null": out.empty_as_null,
            "output.write_sqlite": out.write_sqlite, "output.also_write_csv": out.also_write_csv,
            "output.also_write_parquet": out.also_write_parquet,
            "output.write_pointer": out.write_pointer, "output.csv_encoding": out.csv_encoding,
            "output.replace_retries": out.replace_retries, "output.replace_wait_sec": out.replace_wait_sec,
            "lock.share_lock": lk.share_lock,
            "credentials.registered": bool(s.credentials.get("id") and s.credentials.get("pass")),
            "rne_list": [{"output": r.output, "rne": r.rne, "enabled": r.enabled} for r in s.rne_list],
        }
    except Exception as e:  # noqa: BLE001
        return {"error": f"控えを取れません: {e}"}


# ---------------- 環境 ----------------
def count_processes(names: Iterable[str]) -> Optional[Dict[str, int]]:
    """Windows の tasklist で指定名のプロセス数を数える（残った Excel / SymNavi は定番の原因）。"""
    if sys.platform != "win32":
        return None
    try:
        out = subprocess.run(["tasklist", "/FO", "CSV", "/NH"], capture_output=True, timeout=10,
                             creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0)).stdout
        text = out.decode("cp932", errors="replace").lower()
    except Exception:  # noqa: BLE001
        return None
    res = {}
    for n in names:
        res[n] = text.count(f'"{n.lower()}"')
    return res


def environment(work_dir: Path, s: Any) -> Dict[str, Any]:
    env: Dict[str, Any] = {
        "os": platform.platform(), "python": sys.version.split()[0], "python_exe": sys.executable,
        "python_bits": 64 if sys.maxsize > 2 ** 32 else 32, "pid": os.getpid(), "cwd": os.getcwd(),
    }
    try:
        env["work_free_mb"] = shutil.disk_usage(work_dir).free // (1024 * 1024)
    except OSError:
        pass
    try:
        names = ["EXCEL.EXE", Path(s.symnavi.process_name or "SymNavi.exe").name, "cscript.exe"]
    except Exception:  # noqa: BLE001
        names = ["EXCEL.EXE", "SymNavi.exe", "cscript.exe"]
    procs = count_processes(names)
    if procs is not None:
        env["processes_before"] = procs
    try:
        from .extract.winwatch import excel_with_window
        vis = excel_with_window()
        if vis is not None:
            env["excel_with_window_before"] = vis
    except Exception:  # noqa: BLE001
        pass
    return env


def _file_info(p: Path, timeout: float = 5.0) -> Dict[str, Any]:
    box: Dict[str, Any] = {}

    def run() -> None:
        try:
            st = p.stat()
            box.update(size=st.st_size, modified=_iso(st.st_mtime), exists=True)
        except OSError as e:
            box.update(exists=False, error=str(e))

    th = threading.Thread(target=run, daemon=True)
    th.start()
    th.join(timeout)
    return box if box else {"exists": None, "error": f"{timeout:.0f} 秒以内に応答がありません"}


# ---------------- 例外 ----------------
def error_info(exc: BaseException, phase: str) -> Dict[str, Any]:
    from .diagnose import classify
    chain = []
    cur: Optional[BaseException] = exc
    while cur is not None and len(chain) < 6:
        chain.append({"type": type(cur).__name__, "message": str(cur)})
        cur = cur.__cause__ or cur.__context__
    return {
        "code": classify(exc, phase),
        "phase": phase,
        "type": type(exc).__name__,
        "message": str(exc),
        "chain": chain,
        "traceback": "".join(traceback.format_exception(type(exc), exc, exc.__traceback__))[-6000:],
        "time": _iso(),
    }


# ---------------- 記録係 ----------------
class RunRecorder(logging.Handler):
    """run_job の間だけ root ロガーに付けて、ログ行と段階を集める。"""

    def __init__(self, trigger: str = "", started_by: str = "") -> None:
        super().__init__(level=logging.INFO)
        self.run_id = new_run_id()
        self.t0 = time.time()
        self.events: List[Dict[str, Any]] = []
        self.dropped = 0
        self._lock = threading.Lock()
        self.items: Dict[str, Dict[str, Any]] = {}
        self.current = ""
        self._tl = threading.local()   # スレッドごとの「いま処理している RNE」（生成を並べて走らせるため）
        self.rec: Dict[str, Any] = {
            "schema": SCHEMA, "run_id": self.run_id, "host": host_name(), "user": user_name(),
            "version": __version__, "build": _build(), "trigger": trigger, "started_by": started_by,
            "started": _iso(self.t0), "finished": None, "seconds": None, "result": "running", "rc": None,
            "settings": {}, "environment": {}, "items": [], "errors": [], "events": [],
        }

    # ----- 開始と終了 -----
    def start(self, s: Any, work_dir: Path) -> "RunRecorder":
        set_run_id(self.run_id)
        root = logging.getLogger()
        self._root_level = None
        if root.getEffectiveLevel() > logging.INFO:   # INFO の行（段階・SymNavi の応答）も記録に残す
            self._root_level = root.level
            root.setLevel(logging.INFO)
        root.addHandler(self)
        self.rec["settings"] = settings_snapshot(s)
        self.rec["environment"] = environment(work_dir, s)
        log.info("実行を開始します 実行番号=%s PC=%s 利用者=%s 版=%s（%s） 起動元=%s", self.run_id, self.rec["host"],
                 self.rec["user"], __version__, self.rec["build"], self.rec["trigger"] or "-")
        pb = self.rec["environment"].get("processes_before")
        if pb:
            vis = self.rec["environment"].get("excel_with_window_before")
            log.info("実行前のプロセス数: %s%s", ", ".join(f"{k}={v}" for k, v in pb.items()),
                     "" if vis is None else f"（うち画面のある Excel={vis}）")
        return self

    def finish(self, rc: int, errors: List[str], cancelled: bool, s: Any = None) -> Dict[str, Any]:
        t1 = time.time()
        try:
            names = list((self.rec["environment"].get("processes_before") or {}).keys())
            after = count_processes(names) if names else None
            if after is not None:
                self.rec["environment"]["processes_after"] = after
                from .extract.winwatch import excel_with_window
                vis = excel_with_window()
                if vis is not None:
                    self.rec["environment"]["excel_with_window_after"] = vis
                log.info("実行後のプロセス数: %s", ", ".join(f"{k}={v}" for k, v in after.items()))
        except Exception:  # noqa: BLE001
            pass
        statuses = [i.get("status") for i in self.rec["items"]]
        if cancelled:
            result = "cancelled"
        elif rc == 0:
            result = "ok"
        elif statuses and any(x == "ok" for x in statuses):
            result = "partial"
        else:
            result = "error"
        self.rec.update(finished=_iso(t1), seconds=round(t1 - self.t0, 1), result=result, rc=rc, errors=list(errors))
        log.info("実行を終了します 実行番号=%s 結果=%s rc=%s 所要=%.1f 秒", self.run_id, result, rc, t1 - self.t0)
        root = logging.getLogger()
        root.removeHandler(self)
        if getattr(self, "_root_level", None) is not None:
            root.setLevel(self._root_level)
        set_run_id(None)
        with self._lock:
            self.rec["events"] = list(self.events)
            self.rec["events_dropped"] = self.dropped
        return self.rec

    # ----- ログ行 -----
    def emit(self, record: logging.LogRecord) -> None:
        if record.name == "rneconverter.web" and record.levelno < logging.WARNING:
            return
        try:
            msg = record.getMessage()
        except Exception:  # noqa: BLE001
            return
        ev = {"t": round(record.created - self.t0, 2), "lv": record.levelname, "src": record.name, "msg": msg[:2000]}
        cur = getattr(self._tl, "current", "") or self.current
        if cur:
            ev["item"] = cur   # どの出力を処理していた時の行か（なぜなぜで行を取り違えない）
        if record.exc_info and record.levelno >= logging.ERROR:
            try:
                ev["exc"] = "".join(traceback.format_exception(*record.exc_info))[-3000:]
            except Exception:  # noqa: BLE001
                pass
        with self._lock:
            if len(self.events) >= MAX_EVENTS:
                # 先頭（開始の様子）は残し、途中を捨てる。最後（失敗の直前）は必ず残る
                del self.events[200:201]
                self.dropped += 1
            self.events.append(ev)

    # ----- RNE ごと -----
    def item(self, entry: Any, rne_path: Optional[Path]) -> Dict[str, Any]:
        it: Dict[str, Any] = {"output": entry.output, "rne": entry.rne, "rne_path": str(rne_path or ""),
                              "status": "running", "started": _iso(), "t": round(time.time() - self.t0, 2),
                              "phases": [], "phase": ""}
        if rne_path is not None:
            it["rne_file"] = _file_info(rne_path)
        self.rec["items"].append(it)
        self.items[entry.output] = it
        self.current = entry.output        # 取り出し中の RNE（見張りなど、結び付けの無いスレッドの行はこれに付ける）
        self._tl.current = entry.output
        return it

    def bind(self, output: str) -> None:
        """このスレッドの行を output の行として記録する（並べて走らせる生成のスレッドで呼ぶ）。"""
        self._tl.current = output

    def phase(self, output: str, name: str, text: str = "") -> None:
        """段階の切り替わりを記録する（ProgressScope から呼ばれる）。同じ段階なら最後の文言だけ更新。"""
        it = self.items.get(output)
        if it is None:
            return
        now = time.time()
        ph = it["phases"][-1] if it["phases"] else None
        if ph is None or ph["name"] != name:
            if ph is not None and ph.get("seconds") is None:
                ph["seconds"] = max(0.0, round(now - self.t0 - ph["t"], 2))
            it["phases"].append({"name": name, "t": round(now - self.t0, 2), "seconds": None, "last_text": text})
            it["phase"] = name
        elif text:
            ph["last_text"] = text[:300]

    def item_done(self, output: str, result: Dict[str, Any]) -> None:
        it = self.items.get(output)
        if it is None:
            return
        self._close_phase(it)
        it.update({k: v for k, v in result.items() if k in ("rows", "columns", "published", "seconds")})
        it["status"] = "ok"

    def item_failed(self, output: str, exc: BaseException, cancelled: bool = False) -> Dict[str, Any]:
        it = self.items.get(output)
        info = error_info(exc, (it or {}).get("phase") or "prepare")
        if cancelled:
            # 中断で子プロセスを止めたための失敗。元のメッセージ（止めた結果のエラー）は detail に残す
            from .diagnose import phase_label
            info["code"] = "CAN-001"
            info["detail"] = info["message"]
            info["message"] = f"利用者が中断しました（{phase_label(info['phase'])}の途中）"
        if it is not None:
            self._close_phase(it, failed=True)
            it["status"] = "error"
            it["error"] = info
            it["seconds"] = max(0.0, round(time.time() - self.t0 - it["t"], 1))
        return info

    def item_cancelled(self, output: str) -> None:
        it = self.items.get(output)
        if it is not None and it["status"] == "running":
            self._close_phase(it, failed=True)
            it["status"] = "cancelled"

    def note_error(self, where: str, message: str, code: str) -> None:
        self.rec.setdefault("other_errors", []).append({"where": where, "message": message, "code": code, "time": _iso()})

    def _close_phase(self, it: Dict[str, Any], failed: bool = False) -> None:
        if it["phases"]:
            ph = it["phases"][-1]
            if ph.get("seconds") is None:
                ph["seconds"] = max(0.0, round(time.time() - self.t0 - ph["t"], 2))
            if failed:
                ph["failed"] = True


# ---------------- 保存と読み出し ----------------
def _within(fn, timeout: float) -> Any:
    box: Dict[str, Any] = {}

    def run() -> None:
        try:
            box["v"] = fn()
        except Exception as e:  # noqa: BLE001
            box["e"] = e

    th = threading.Thread(target=run, daemon=True)
    th.start()
    th.join(timeout)
    if th.is_alive():
        raise TimeoutError(f"{timeout:.0f} 秒以内に応答がありません")
    if "e" in box:
        raise box["e"]
    return box.get("v")


def summary(rec: Dict[str, Any]) -> Dict[str, Any]:
    items = []
    for it in rec.get("items", []):
        e = it.get("error") or {}
        items.append({"output": it.get("output"), "status": it.get("status"), "rows": it.get("rows"),
                      "seconds": it.get("seconds"), "code": e.get("code"), "phase": e.get("phase"),
                      "message": (e.get("message") or "")[:200]})
    return {"run_id": rec.get("run_id"), "host": rec.get("host"), "user": rec.get("user"),
            "version": rec.get("version"), "build": rec.get("build"), "trigger": rec.get("trigger"),
            "started": rec.get("started"),
            "finished": rec.get("finished"), "seconds": rec.get("seconds"), "result": rec.get("result"),
            "rc": rec.get("rc"), "items": items,
            "errors": [x[:200] for x in rec.get("errors", [])][:10]}


PREFIX = "rneconverter_"   # 共有のログフォルダで、どのツールのファイルか分かるように


def record_name(run_id: str) -> str:
    return f"{PREFIX}{run_id}.json"


def index_name(host: str) -> str:
    return f"{PREFIX}index_{host}.jsonl"


def _write_to(folder: Path, rec: Dict[str, Any]) -> Path:
    month = rec["run_id"][:6]
    d = folder / "runs" / month
    d.mkdir(parents=True, exist_ok=True)
    p = d / record_name(rec["run_id"])
    tmp = p.with_name(p.name + f".tmp-{os.getpid()}")
    tmp.write_text(json.dumps(rec, ensure_ascii=False, indent=1), encoding="utf-8")
    os.replace(tmp, p)
    idx = folder / "runs" / index_name(rec.get("host") or host_name())
    with open(idx, "a", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(summary(rec), ensure_ascii=False) + "\n")
    return p


def save_record(rec: Dict[str, Any], target: Path, local: Path) -> Dict[str, Any]:
    """保存先に書く。書けなければこの PC に書く。どこに書いたかを返す。"""
    errors = []
    for folder, label in ((Path(target), "保存先"), (Path(local), "この PC")):
        try:
            p = _within(lambda f=folder: _write_to(f, rec), WRITE_TIMEOUT_SEC)
            if errors:
                log.warning("実行記録を保存先に書けなかったため、この PC に書きました: %s（%s）", p, "; ".join(errors))
            return {"path": str(p), "where": label}
        except Exception as e:  # noqa: BLE001
            errors.append(f"{folder}: {e}")
            if os.path.normcase(str(target)) == os.path.normcase(str(local)):
                break
    log.error("実行記録を書けません: %s", "; ".join(errors))
    return {"path": "", "where": "", "error": "; ".join(errors)}


def _folders(target: Path, local: Path) -> List[Path]:
    """読む場所: 今の場所（出力パス・この端末）と、前の場所（読むだけ。書かない・消さない）。"""
    out: List[Path] = []
    seen = set()

    def add(p: Path) -> None:
        key = os.path.normcase(os.path.abspath(str(p)))
        if key not in seen:
            seen.add(key)
            out.append(Path(p))

    add(Path(target))
    add(Path(local))
    for base in (Path(target), Path(local)):
        if base.name == PREFIX.rstrip("_"):
            add(base.parent)                    # ツールのフォルダを作る前（出力パス・logs の直下の runs）
            add(base.parent / "RNEConverter")   # 2026-10-23 版のフォルダ名（Windows では同じフォルダ）
    return out


def list_runs(target: Path, local: Path, limit: int = 200, failed_only: bool = False,
              host: str = "", timeout: float = 8.0) -> Dict[str, Any]:
    """index_*.jsonl を全部（全 PC 分）読んで、新しい順に返す。"""
    seen: Dict[str, Dict[str, Any]] = {}
    notes = []
    for folder in _folders(target, local):
        def read(folder: Path = folder) -> List[Dict[str, Any]]:
            rows = []
            runs = folder / "runs"
            for idx in sorted(list(runs.glob(f"{PREFIX}index_*.jsonl")) + list(runs.glob("index_*.jsonl"))):
                try:
                    with open(idx, encoding="utf-8") as f:
                        for line in f:
                            line = line.strip()
                            if not line:
                                continue
                            try:
                                rows.append(json.loads(line))
                            except ValueError:
                                continue
                except OSError:
                    continue
            return rows
        try:
            rows = _within(read, timeout)
        except Exception as e:  # noqa: BLE001
            notes.append(f"{folder} を読めません（{e}）")
            continue
        for r in rows:
            rid = r.get("run_id")
            if rid and rid not in seen:
                seen[rid] = r
    rows = sorted(seen.values(), key=lambda r: (r.get("started") or "", r.get("run_id") or ""), reverse=True)
    hosts = sorted({r.get("host") or "" for r in rows})
    if host:
        rows = [r for r in rows if r.get("host") == host]
    if failed_only:
        rows = [r for r in rows if r.get("result") not in ("ok",)]
    return {"runs": rows[:limit], "total": len(rows), "hosts": hosts, "notes": notes}


def load_run(run_id: str, target: Path, local: Path, timeout: float = 8.0) -> Optional[Dict[str, Any]]:
    if not RUN_ID_RE.match(run_id or ""):
        raise ValueError("実行番号の形が不正です")
    for folder in _folders(target, local):
        for name in (record_name(run_id), f"{run_id}.json"):   # 今の名前、以前の名前
            p = folder / "runs" / run_id[:6] / name
            try:
                got = _within(lambda p=p: json.loads(p.read_text(encoding="utf-8")) if p.is_file() else None, timeout)
            except Exception:  # noqa: BLE001
                continue
            if got is not None:
                return got
    return None


def prune_runs(folder: Path, limit: datetime, host: str) -> int:
    """保持期間を過ぎた**この PC の**実行記録を消し、index から外す（今の名前・以前の名前の両方）。"""
    runs = folder / "runs"
    if not runs.is_dir():
        return 0
    n = 0
    stamp = limit.strftime("%Y%m%d-%H%M%S")
    for month in runs.iterdir():
        if not month.is_dir():
            continue
        for p in month.glob(f"*-{host}.json"):
            run_id = p.stem[len(PREFIX):] if p.stem.startswith(PREFIX) else p.stem
            if run_id < stamp:
                try:
                    p.unlink()
                    n += 1
                except OSError:
                    pass
        try:
            if not any(month.iterdir()):
                month.rmdir()
        except OSError:
            pass
    for idx in (runs / index_name(host), runs / f"index_{host}.jsonl"):
        if not (idx.is_file() and n):
            continue
        try:
            keep = [l for l in idx.read_text(encoding="utf-8").splitlines()
                    if l.strip() and (json.loads(l).get("run_id") or "") >= stamp]
            if not keep:
                idx.unlink()
                continue
            tmp = idx.with_name(idx.name + f".tmp-{os.getpid()}")
            tmp.write_text("\n".join(keep) + "\n", encoding="utf-8")
            os.replace(tmp, idx)
        except (OSError, ValueError):
            pass
    try:
        if not any(runs.iterdir()):
            runs.rmdir()
    except OSError:
        pass
    return n
