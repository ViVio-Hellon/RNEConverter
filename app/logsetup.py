"""ログ（基盤仕様書 2.6）。後から追える・なぜなぜ分析に使える形で残す。

置き場所は設定（settings.json の log.dir = ログの出力パス）で決める。既定は <データの場所>\\logs（その下の rneconverter に書く）。
共有フォルダにすれば全 PC の記録を 1 か所で見られる（ファイル名に PC 名が入るので混ざらない）。

ログの決まり（日報複合ツールに合わせる）:
- <出力パス>\\rneconverter\\ を作ってその中に書く（出力パスの直下には置かない）。ファイル名は rneconverter_ で始め、PC 名を入れる。
- 出力パスが未設定・届かない時は、この端末の <データの場所>\\logs\\rneconverter\\ に同じ形で書く（ログが書けないことで止めない）。
- 前の場所・前の名前のログは、移さない・消さない・もう書かない。履歴（読む・探す）では前の場所の自分の分も読む。
- ほかのツールのファイル・フォルダは読まない・消さない。古いログを消すのは、このツールの、この端末の分だけ。

  <出力パス>\\rneconverter\\rneconverter_<PC名>_<YYYYMMDD>.log            … テキストログ。1 行ごとに [実行番号] が付く
  <出力パス>\\rneconverter\\runs\\<YYYYMM>\\rneconverter_<実行番号>.json  … 実行記録（実行番号に日時と PC 名が入る）
  <出力パス>\\rneconverter\\runs\\rneconverter_index_<PC名>.jsonl         … 実行記録の一覧（1 実行 1 行）
  <データの場所>\\logs\\rneconverter\\rneconverter_crash_<PC名>.log       … Python ごと落ちた時の最後の手がかり

書込は専用スレッドで行う。保存先（共有フォルダ）が応答しなくても、処理や画面は止まらない。
書けない間はこの端末（<データの場所>\\logs\\rneconverter）に書き、60 秒ごとに保存先へ戻れるか試す。
切り替えた時は両方のファイルにその旨を書くので、どこに何が残っているか後から分かる。
ファイルは書くたびに開いて閉じる（開きっぱなしにしない。日付が変わると自然に新しいファイルになる）。
"""
from __future__ import annotations

import atexit
import faulthandler
import getpass
import logging
import os
import queue
import re
import socket
import sys
import threading
import time
from datetime import datetime, timedelta
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

APP_LOGGER = "rneconverter"
FILE_PREFIX = "rneconverter"
RETRY_SEC = 60
DEFAULT_KEEP_DAYS = 90
FMT = "%(asctime)s %(levelname)-7s [%(run_id)s] %(name)s: %(message)s"


# ---------------- PC / 利用者 ----------------
def host_name() -> str:
    raw = os.environ.get("COMPUTERNAME") or socket.gethostname() or "PC"
    return re.sub(r"[^A-Za-z0-9_-]", "_", raw)[:40] or "PC"


def user_name() -> str:
    try:
        return getpass.getuser()
    except Exception:  # noqa: BLE001
        return os.environ.get("USERNAME", "")


# ---------------- 実行番号 ----------------
# 実行は同時に 1 本だけ（LocalLock / JobState）なので、プロセスで 1 つ持てばよい。
# 実行中は、どのスレッドの行にも同じ番号が付く（画面からの中断なども同じ実行の行として追える）。
_run = {"id": "-"}


def set_run_id(run_id: Optional[str]) -> None:
    _run["id"] = run_id or "-"


def current_run_id() -> str:
    return _run["id"]


_orig_factory = logging.getLogRecordFactory()


def _factory(*args: Any, **kwargs: Any) -> logging.LogRecord:
    rec = _orig_factory(*args, **kwargs)
    rec.run_id = _run["id"]
    return rec


logging.setLogRecordFactory(_factory)


# ---------------- 設定 ----------------
def read_log_config(app_root: Optional[Path], local_base: Path) -> Dict[str, Any]:
    """settings.json の log 節を読む（検証前の生の値。壊れていても既定で動く）。"""
    from .config import expand_path, log_folder
    raw: Dict[str, Any] = {}
    if app_root is not None:
        try:
            from .config_store import load_raw_settings
            raw = (load_raw_settings(app_root).get("log") or {})
        except Exception:  # noqa: BLE001
            raw = {}
    d = str(raw.get("dir") or "").strip()
    local_logs = local_base / "logs" / FILE_PREFIX   # この端末: logs\rneconverter\
    target = Path(log_folder(expand_path(d, app_root or Path("."), local_base))) if d else local_logs
    try:
        keep = int(raw.get("keep_days", DEFAULT_KEEP_DAYS))
    except (TypeError, ValueError):
        keep = DEFAULT_KEEP_DAYS
    return {"dir": target, "configured": d, "keep_days": max(1, keep), "debug": bool(raw.get("debug", False)),
            "local": local_logs}


def log_file_name(day: str, host: Optional[str] = None) -> str:
    return f"{FILE_PREFIX}_{host or host_name()}_{day}.log"


# ---------------- 書込スレッド ----------------
class AsyncFileHandler(logging.Handler):
    """日付ごとのファイルへ追記する。書けなければ fallback に書き、RETRY_SEC ごとに target へ戻る。"""

    def __init__(self, target: Path, fallback: Path, host: Optional[str] = None) -> None:
        super().__init__()
        self.target = Path(target)
        self.fallback = Path(fallback)
        self.host = host or host_name()
        self.q: "queue.Queue[Optional[Tuple[str, Any]]]" = queue.Queue(maxsize=100_000)
        self.failed_at: Optional[float] = None
        self.reason = ""
        self.active: Optional[Path] = None
        self.dropped = 0
        self.setFormatter(logging.Formatter(FMT))
        self._cnt_lock = threading.Lock()
        self._enq = 0      # 入れた数
        self._done = 0     # 書き終えた数
        self._th = threading.Thread(target=self._loop, name="log-writer", daemon=True)
        self._th.start()

    # ----- 呼び出し側（どのスレッドからでも。待たない） -----
    def emit(self, record: logging.LogRecord) -> None:
        try:
            line = self.format(record)
        except Exception:  # noqa: BLE001
            self.handleError(record)
            return
        day = time.strftime("%Y%m%d", time.localtime(record.created))
        self._put(("line", (day, line)))

    def _put(self, item: Tuple[str, Any]) -> int:
        with self._cnt_lock:
            try:
                self.q.put_nowait(item)
            except queue.Full:
                self.dropped += 1
                return self._enq
            self._enq += 1
            return self._enq

    def set_target(self, target: Path) -> None:
        self._put(("target", Path(target)))

    def flush_wait(self, timeout: float = 5.0) -> bool:
        """書き終わるまで待つ（試験・終了時用）。"""
        want = self._put(("noop", None))
        t0 = time.time()
        while time.time() - t0 < timeout:
            if self._done >= want:
                return True
            time.sleep(0.02)
        return False

    def close(self) -> None:
        try:
            self.flush_wait(3.0)
            self.q.put_nowait(None)
        except Exception:  # noqa: BLE001
            pass
        self._th.join(timeout=3.0)
        super().close()

    def status(self) -> Dict[str, Any]:
        return {"target": str(self.target), "active": str(self.active or self.target),
                "fallback": self.failed_at is not None, "reason": self.reason, "dropped": self.dropped,
                "file": str((self.active or self.target) / log_file_name(time.strftime("%Y%m%d"), self.host))}

    # ----- 書込スレッド -----
    def _loop(self) -> None:
        while True:
            item = self.q.get()
            if item is None:
                return
            batch = [item]
            while len(batch) < 1000:
                try:
                    nxt = self.q.get_nowait()
                except queue.Empty:
                    break
                if nxt is None:
                    self._handle(batch)
                    return
                batch.append(nxt)
            try:
                self._handle(batch)
            except Exception:  # noqa: BLE001  書込スレッドは何があっても止めない
                pass
            self._done += len(batch)

    def _handle(self, batch: List[Tuple[str, Any]]) -> None:
        lines: Dict[str, List[str]] = {}
        for kind, val in batch:
            if kind == "line":
                lines.setdefault(val[0], []).append(val[1])
            elif kind == "target":
                if lines:
                    self._write_all(lines)
                    lines = {}
                if Path(val) != self.target:
                    old = self.target
                    self.target, self.failed_at, self.reason = Path(val), None, ""
                    self._write_all({time.strftime("%Y%m%d"): [self._note(f"ログの保存先を変更しました: {old} → {val}")]})
        if lines:
            self._write_all(lines)

    def _note(self, text: str) -> str:
        return f"{datetime.now():%Y-%m-%d %H:%M:%S},000 WARNING [{current_run_id()}] {APP_LOGGER}.log: {text}"

    def _append(self, folder: Path, day: str, lines: List[str]) -> None:
        folder.mkdir(parents=True, exist_ok=True)
        with open(folder / log_file_name(day, self.host), "a", encoding="utf-8", newline="\n") as f:
            f.write("\n".join(lines) + "\n")

    def _write_all(self, lines: Dict[str, List[str]]) -> None:
        for day, ls in lines.items():
            self._write(day, ls)

    def _write(self, day: str, ls: List[str]) -> None:
        same = os.path.normcase(str(self.target)) == os.path.normcase(str(self.fallback))
        now = time.time()
        if same or self.failed_at is None or now - self.failed_at >= RETRY_SEC:
            try:
                if self.failed_at is not None and not same:
                    ls = [self._note(f"ログの保存先に戻りました。{datetime.fromtimestamp(self.failed_at):%H:%M:%S} からの間の行は "
                                     f"この PC の {self.fallback} にあります")] + ls
                self._append(self.target, day, ls)
                if self.failed_at is not None and not same:
                    try:
                        self._append(self.fallback, day, [self._note(f"ログの保存先 {self.target} に戻りました")])
                    except OSError:
                        pass
                self.failed_at, self.reason, self.active = None, "", self.target
                return
            except OSError as e:
                if same:
                    self._stderr(ls, e)
                    return
                first = self.failed_at is None
                self.failed_at, self.reason = now, str(e)
                if first:
                    ls = [self._note(f"ログの保存先 {self.target} に書けません（{e}）。この PC の {self.fallback} に書き、"
                                     f"{RETRY_SEC} 秒ごとに戻れるか試します")] + ls
        try:
            self._append(self.fallback, day, ls)
            self.active = self.fallback
        except OSError as e:
            self._stderr(ls, e)

    @staticmethod
    def _stderr(ls: List[str], e: Exception) -> None:
        if sys.stderr:
            try:
                sys.stderr.write(f"[log] 書けません: {e}\n" + "\n".join(ls[-5:]) + "\n")
            except Exception:  # noqa: BLE001
                pass


# ---------------- 初期化 ----------------
_state: Dict[str, Any] = {"handler": None, "crash": None, "keep_days": DEFAULT_KEEP_DAYS, "local": None}


def get_handler() -> Optional[AsyncFileHandler]:
    return _state["handler"]


def status() -> Dict[str, Any]:
    h = get_handler()
    st = h.status() if h else {"target": "", "active": "", "fallback": False, "reason": "", "dropped": 0, "file": ""}
    st["keep_days"] = _state["keep_days"]
    st["local"] = str(_state["local"] or "")
    st["host"] = host_name()
    return st


def setup_logging(log_dir: Path, name: str = APP_LOGGER, level: int = logging.INFO,
                  app_root: Optional[Path] = None, local_base: Optional[Path] = None) -> logging.Logger:
    """log_dir は「この PC のログフォルダ」（%LOCALAPPDATA%\\…\\logs）。
    app_root を渡すと settings.json の log 節（保存先・保持日数・詳細）に従う。"""
    log_dir = Path(log_dir)
    local_base = local_base or log_dir.parent
    cfg = read_log_config(app_root, local_base)
    cfg["local"] = log_dir
    if not cfg["configured"]:
        cfg["dir"] = log_dir
    log_dir.mkdir(parents=True, exist_ok=True)

    root = logging.getLogger()
    for h in list(root.handlers):
        root.removeHandler(h)
        if isinstance(h, AsyncFileHandler):
            h.close()
    file_level = logging.DEBUG if cfg["debug"] else level
    root.setLevel(min(level, file_level))

    fh = AsyncFileHandler(cfg["dir"], log_dir)
    fh.setLevel(file_level)
    root.addHandler(fh)
    _state.update(handler=fh, keep_days=cfg["keep_days"], local=log_dir)

    if sys.stdout is not None:   # pythonw ではコンソールが無い
        ch = logging.StreamHandler(sys.stdout)
        ch.setFormatter(logging.Formatter(FMT))
        ch.setLevel(level)
        root.addHandler(ch)

    _install_crash_hooks(log_dir)

    log = logging.getLogger(name)
    from .buildinfo import current as _build
    from . import __version__
    log.info("=== start pid=%s 版=%s（%s） python=%s exe=%s pc=%s user=%s", os.getpid(), __version__, _build(),
             sys.version.split()[0], sys.executable, host_name(), user_name())
    log.info("app_root=%s cwd=%s log_dir=%s keep_days=%d debug=%s", Path(__file__).resolve().parent.parent,
             os.getcwd(), cfg["dir"], cfg["keep_days"], cfg["debug"])
    # 古いログを消すのは、このツールの、この端末のものだけ。前の場所・前の名前のログは消さない（読むだけ）
    threading.Thread(target=cleanup_old, args=([cfg["dir"], log_dir], cfg["keep_days"]),
                     name="log-cleanup", daemon=True).start()
    return log


def apply_settings(app_root: Path, local_base: Path) -> Dict[str, Any]:
    """設定タブで保存された log 節を、起動したまま反映する。"""
    h = get_handler()
    local = _state["local"] or (local_base / "logs" / FILE_PREFIX)
    cfg = read_log_config(app_root, local_base)
    target = cfg["dir"] if cfg["configured"] else local
    root = logging.getLogger()
    if h is not None:
        if Path(target) != h.target:
            logging.getLogger(APP_LOGGER).info("ログの保存先を変更します: %s → %s", h.target, target)
            h.set_target(target)
        h.setLevel(logging.DEBUG if cfg["debug"] else logging.INFO)
    root.setLevel(logging.DEBUG if cfg["debug"] else logging.INFO)
    _state["keep_days"] = cfg["keep_days"]
    return cfg


def _install_crash_hooks(log_dir: Path) -> None:
    """拾われなかった例外と、Python ごと落ちた場合の手がかりを残す。"""
    log = logging.getLogger(APP_LOGGER)

    def hook(exc_type, exc, tb):  # type: ignore[no-untyped-def]
        if issubclass(exc_type, KeyboardInterrupt):
            return sys.__excepthook__(exc_type, exc, tb)
        log.critical("拾われなかった例外で終了します", exc_info=(exc_type, exc, tb))
        flush()

    def thook(args):  # type: ignore[no-untyped-def]
        if args.exc_type is SystemExit:
            return
        log.critical("スレッド %s で拾われなかった例外", getattr(args.thread, "name", "?"),
                     exc_info=(args.exc_type, args.exc_value, args.exc_traceback))

    sys.excepthook = hook
    threading.excepthook = thook
    if _state["crash"] is None:
        try:
            f = open(log_dir / f"{FILE_PREFIX}_crash_{host_name()}.log", "a", encoding="utf-8")
            f.write(f"--- {datetime.now():%Y-%m-%d %H:%M:%S} pid={os.getpid()} 起動（この下に何か出ていれば強制終了の跡）\n")
            f.flush()
            faulthandler.enable(file=f, all_threads=True)
            _state["crash"] = f
        except Exception:  # noqa: BLE001
            pass


def flush(timeout: float = 5.0) -> None:
    h = get_handler()
    if h is not None:
        h.flush_wait(timeout)


atexit.register(flush, 3.0)


# ---------------- 古いログの削除 ----------------
_DATED = re.compile(r"_(\d{8})\.log$")


def cleanup_old(folders: List[Path], keep_days: int, host: Optional[str] = None) -> int:
    """保持日数を過ぎた**この PC の**ログと実行記録を消す（他の PC の分には触らない）。"""
    host = host or host_name()
    limit = datetime.now() - timedelta(days=keep_days)
    n = 0
    seen = set()
    for folder in folders:
        key = os.path.normcase(str(folder))
        if key in seen:
            continue
        seen.add(key)
        try:
            for p in Path(folder).glob(f"{FILE_PREFIX}_{host}_*.log"):
                m = _DATED.search(p.name)
                if m and datetime.strptime(m.group(1), "%Y%m%d") < limit:
                    p.unlink()
                    n += 1
            from .runlog import prune_runs
            n += prune_runs(Path(folder), limit, host)
        except Exception:  # noqa: BLE001
            continue
    return n
