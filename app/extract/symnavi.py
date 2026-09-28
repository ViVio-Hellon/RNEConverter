"""SymNavi 連携。

旧 VBA の データ作成() の前半に相当する:
  Shell で SymNavi.exe を起動 → DDE [Open][Save BIFF][Close] → Temp.xls → 配列

Python 標準ライブラリには DDE も BIFF 読取も無いので、その 2 点だけ VBScript に委ねる。
  Python ── subprocess ── cscript.exe ── symnavi_dde.vbs ── Excel.Application (COM) ── DDE ── SymNavi.exe
                                     └── xls_to_tsv.vbs ── ADODB + ACE OLEDB (Excel 8.0) ── Temp.xls → TSV

SymNavi プロセスの起動と終了は Python が握る（PID で終了。旧 VBA の Word.Tasks による強制 Close は不要）。
"""
from __future__ import annotations

import logging
import os
import subprocess
import sys
import time
from datetime import datetime
from pathlib import Path
from typing import Dict, List, Optional, Sequence

from ..config import CscriptConfig, SymNaviConfig

log = logging.getLogger(__name__)

VBS_DIR = Path(__file__).resolve().parent / "vbs"


class ExtractError(Exception):
    pass


class VbsRunner:
    """cscript.exe で VBScript を実行し、終了コードと標準出力を扱う。"""

    def __init__(self, cfg: CscriptConfig) -> None:
        self.cfg = cfg

    def run(self, script: Path, args: Sequence[str]) -> str:
        if sys.platform != "win32":
            raise ExtractError("VBScript の実行は Windows でのみ可能です（検証には extract.mode=tsv_dir を使ってください）")
        cscript = self.cfg.path or "cscript.exe"
        cmd: List[str] = [cscript, "//Nologo", str(script), *[str(a) for a in args]]
        log.info("cscript: %s", " ".join(cmd))
        creation = getattr(subprocess, "CREATE_NO_WINDOW", 0)
        try:
            cp = subprocess.run(cmd, capture_output=True, timeout=self.cfg.timeout_sec, creationflags=creation)
        except subprocess.TimeoutExpired as e:
            raise ExtractError(f"VBScript がタイムアウトしました ({self.cfg.timeout_sec}s): {script.name}") from e
        except FileNotFoundError as e:
            raise ExtractError(f"cscript が見つかりません: {cscript}") from e
        out = _decode(cp.stdout) + _decode(cp.stderr)
        for line in out.splitlines():
            if line.strip():
                log.info("  [%s] %s", script.stem, line.rstrip())
        if cp.returncode != 0:
            raise ExtractError(f"VBScript が失敗しました ({script.name} rc={cp.returncode}): {out.strip()[-500:]}")
        return out


def _decode(b: bytes) -> str:
    for enc in ("cp932", "utf-8"):
        try:
            return b.decode(enc)
        except UnicodeDecodeError:
            continue
    return b.decode("cp932", errors="replace")


class Extractor:
    def extract(self, rne_path: Path, tag: str, work_dir: Path) -> Path:
        raise NotImplementedError


class SymNaviExtractor(Extractor):
    def __init__(self, cfg: SymNaviConfig, credentials: Dict[str, str], runner: VbsRunner) -> None:
        self.cfg = cfg
        self.cred = credentials
        self.runner = runner

    def _command_line(self) -> str:
        # 旧 VBA: MYEXE & " " & "-d -u" & """ID"",""PASS"",""SRV"""  → -u の直後に引用符付きの 3 値
        return f'"{self.cfg.exe}" {self.cfg.args}"{self.cred["id"]}","{self.cred["pass"]}","{self.cfg.server}"'

    def _start(self) -> subprocess.Popen:
        if not Path(self.cfg.exe).exists():
            raise ExtractError(f"SymNavi が見つかりません: {self.cfg.exe}")
        cmd = self._command_line()
        log.info("SymNavi 起動: %s", cmd.replace(self.cred["pass"], "****"))
        si = None
        if sys.platform == "win32":
            si = subprocess.STARTUPINFO()  # type: ignore[attr-defined]
            si.dwFlags |= subprocess.STARTF_USESHOWWINDOW  # type: ignore[attr-defined]
            si.wShowWindow = 7  # SW_SHOWMINNOACTIVE
        return subprocess.Popen(cmd, startupinfo=si)

    def _stop(self, proc: Optional[subprocess.Popen]) -> None:
        if proc is None:
            return
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
        log.info("SymNavi 終了 rc=%s", proc.returncode)
        # SymNavi が別プロセス（Navigator クライアント）を残す場合に備えて名前でも終了する
        if sys.platform == "win32" and self.cfg.process_name:
            subprocess.run(["taskkill", "/F", "/IM", self.cfg.process_name], capture_output=True,
                           creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))

    def extract(self, rne_path: Path, tag: str, work_dir: Path) -> Path:
        if not rne_path.exists():
            raise ExtractError(f"RNE ファイルがありません: {rne_path}")
        stamp = f"{datetime.now():%Y%m%dT%H%M%S}_{os.getpid()}"
        xls = work_dir / f"{tag}_{stamp}.xls"
        tsv = work_dir / f"{tag}_{stamp}.tsv"
        proc = None
        ok = False
        try:
            proc = self._start()
            time.sleep(1.0)
            self.runner.run(VBS_DIR / "symnavi_dde.vbs",
                            [self.cfg.dde_app, self.cfg.dde_topic, str(rne_path), str(xls),
                             str(self.cfg.startup_wait_sec), str(self.cfg.dde_timeout_sec)])
            if not xls.exists() or xls.stat().st_size == 0:
                raise ExtractError(f"SymNavi の保存結果がありません: {xls}")
            log.info("xls 取得: %s (%d bytes)", xls, xls.stat().st_size)
            self.runner.run(VBS_DIR / "xls_to_tsv.vbs", [str(xls), self.cfg.sheet_name, str(tsv)])
            if not tsv.exists():
                raise ExtractError(f"TSV が作られませんでした: {tsv}")
            ok = True
            return tsv
        finally:
            self._stop(proc)
            if ok and xls.exists():
                xls.unlink()
            elif xls.exists():
                log.warning("失敗したため一時 xls を残します（調査用）: %s", xls)


class TsvDirExtractor(Extractor):
    """検証用: 既に TSV があるものとして読む（Windows 以外や、SymNavi なしでの動作確認）。"""

    def __init__(self, tsv_dir: Path) -> None:
        self.tsv_dir = tsv_dir

    def extract(self, rne_path: Path, tag: str, work_dir: Path) -> Path:
        cand = [self.tsv_dir / f"{tag}.tsv", self.tsv_dir / f"{rne_path.stem}.tsv"]
        for p in cand:
            if p.exists():
                log.info("TSV を使用: %s", p)
                return p
        raise ExtractError(f"TSV が見つかりません: {cand}")
