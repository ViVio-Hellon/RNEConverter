"""Navigator 拡張 API（C:\\NAVICL\\Rtl\\SymNaviA.dll）で問い合わせを実行し、各段階の時間を測る（試験）。

SymNaviA.dll は 32 bit の DLL なので、64 bit の Python からは読み込めない。Windows 標準の 32 bit PowerShell
（%SystemRoot%\\SysWOW64\\WindowsPowerShell\\v1.0\\powershell.exe）を仲介役にし、ps\\navi_api.ps1 を実行する。
追加のインストールは要らない。パスワードはコマンドの引数ではなく、子プロセスの環境変数で渡す。

  Python ── subprocess ── powershell.exe（32 bit）── Add-Type（P/Invoke）── SymNaviA.dll ── Navigator Server

関数と引数は docs/02_Navigator調査.md 12-2 章（逆アセンブルから読み取ったもの）。
"""
from __future__ import annotations

import base64
import json
import logging
import os
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Callable, Dict, List, Optional, Tuple

log = logging.getLogger(__name__)

PS_SCRIPT = Path(__file__).resolve().parent / "ps" / "navi_api.ps1"


class NaviApiError(Exception):
    pass


def powershell32() -> Path:
    root = os.environ.get("SystemRoot") or r"C:\Windows"
    return Path(root) / "SysWOW64" / "WindowsPowerShell" / "v1.0" / "powershell.exe"


def api_dll(symnavi_exe: str) -> Path:
    """SymNavi.exe（…\\bin）から見た SymNaviA.dll（…\\Rtl）。"""
    return Path(symnavi_exe).parent.parent / "Rtl" / "SymNaviA.dll"


def _bootstrap() -> str:
    # 実行ポリシーで .ps1 が止められていても動くよう、短い起動文だけをコマンドで渡し、本体は文字として読んで実行する
    cmd = "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; Invoke-Expression ([IO.File]::ReadAllText($env:RNE_NAVI_PS1, [Text.Encoding]::UTF8))"
    return base64.b64encode(cmd.encode("utf-16-le")).decode("ascii")


def run_probe(symnavi_exe: str, server: str, cred: Dict[str, str], jobs: List[Dict[str, str]], work: Path,
              timeout_sec: float, on_line: Optional[Callable[[str], None]] = None,
              register: Optional[Callable[[subprocess.Popen], None]] = None) -> Dict[str, object]:
    """jobs = [{"tag", "rne", "out"}]。戻り値は ps1 の結果（steps / jobs / error ほか）。"""
    if sys.platform != "win32":
        raise NaviApiError("拡張 API は Windows でのみ使えます")
    ps = powershell32()
    dll = api_dll(symnavi_exe)
    if not ps.is_file():
        raise NaviApiError(f"32 bit の PowerShell がありません: {ps}")
    if not dll.is_file():
        raise NaviApiError(f"拡張 API の DLL がありません: {dll}")
    work.mkdir(parents=True, exist_ok=True)
    stamp = f"{int(time.time())}_{os.getpid()}"
    jobs_file = work / f"navi_api_jobs_{stamp}.json"
    result_file = work / f"navi_api_result_{stamp}.json"
    jobs_file.write_text(json.dumps(jobs, ensure_ascii=False), encoding="utf-8")
    env = dict(os.environ)
    env.update({"RNE_NAVI_PS1": str(PS_SCRIPT), "RNE_NAVI_DLL": str(dll), "RNE_NAVI_BIN": str(Path(symnavi_exe).parent),
                "RNE_NAVI_ID": cred.get("id", ""), "RNE_NAVI_PASS": cred.get("pass", ""), "RNE_NAVI_SERVER": server,
                "RNE_NAVI_JOBS": str(jobs_file), "RNE_NAVI_RESULT": str(result_file)})
    cmd = [str(ps), "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", _bootstrap()]
    log.info("拡張 API の測定を始めます: %s（%d 本、32 bit PowerShell、DLL %s）", ps, len(jobs), dll)
    t0 = time.time()
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=env,
                            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    if register:
        register(proc)
    lines: List[str] = []
    # 何も出力しないまま止まっても必ず終わらせる（readline は出力が無いと戻らない）
    timed_out = threading.Event()

    def _kill() -> None:
        timed_out.set()
        try:
            proc.kill()
        except OSError:
            pass

    watchdog = threading.Timer(timeout_sec, _kill)
    watchdog.daemon = True
    watchdog.start()
    try:
        assert proc.stdout is not None
        for raw in iter(proc.stdout.readline, b""):
            line = _decode(raw).rstrip("\r\n")
            if line.startswith(("#< CLIXML", "<Objs ")):   # PowerShell の進み具合の記録（中身は無い）
                continue
            if line.strip():
                lines.append(line)
                log.info("  [api] %s", line)
                if on_line:
                    on_line(line)
        proc.wait(timeout=30)
        if timed_out.is_set():
            raise NaviApiError(f"拡張 API の測定が {timeout_sec:.0f} 秒で終わらないため止めました（最後の出力: {(lines or [''])[-1][:200]}）")
    finally:
        watchdog.cancel()
        if proc.poll() is None:
            proc.kill()
        if proc.stdout is not None:
            proc.stdout.close()
        try:
            jobs_file.unlink()
        except OSError:
            pass
    try:
        result = json.loads(result_file.read_text(encoding="utf-8-sig"))
    except (OSError, ValueError) as e:
        tail = " / ".join(lines[-5:])
        raise NaviApiError(f"拡張 API の結果がありません（rc={proc.returncode}）: {tail[-400:]}") from e
    finally:
        try:
            result_file.unlink()
        except OSError:
            pass
    result["seconds"] = round(time.time() - t0, 1)
    return result


def _decode(b: bytes) -> str:
    for enc in ("cp932", "utf-8"):
        try:
            return b.decode(enc)
        except UnicodeDecodeError:
            continue
    return b.decode("cp932", errors="replace")


def read_records(path: Path, fields: int) -> Tuple[List[List[str]], str]:
    """API の出力（1 行 1 レコード）を列に分ける。戻り値: (行, 区切りの説明)。区切りが分からなければ 1 列のまま。"""
    rows = [l.rstrip("\n") for l in Path(path).read_text(encoding="utf-8").split("\n")]
    if rows and rows[-1] == "":
        rows.pop()
    if not rows:
        return [], "0 行"
    for sep, name in (("\t", "タブ"), (",", "カンマ")):
        counts = {r.count(sep) for r in rows[:50]}
        if fields > 1 and counts == {fields - 1}:
            return [r.split(sep) for r in rows], name
    return [[r] for r in rows], f"区切りが分かりません（1 行目: {rows[0][:80]!r}）"


def compare_text(tag: str, job: Dict[str, object], dde_tsv: Path, dde_sec: float) -> str:
    """拡張 API と今の方式（DDE・xls）の、時間と中身の違い。ログに 1 行で残す。"""
    from ..transform.tsv_reader import read_tsv
    sec = job.get("sec") or {}
    parts = " / ".join(f"{k} {v} 秒" for k, v in sec.items() if k != "total")   # type: ignore[union-attr]
    head = f"拡張 API {sec.get('total', '?')} 秒（{parts}）・{job.get('rows_written')} 行 × {job.get('fields')} 列"   # type: ignore[union-attr]
    if not job.get("ok"):
        return f"API と比べる {tag}: {head}・失敗（{job.get('error')}） ／ 今の方式 {dde_sec:.1f} 秒"
    cols, rows = read_tsv(dde_tsv)
    try:
        api_rows, how = read_records(Path(str(job.get("out"))), int(job.get("fields") or 0))
    except OSError as e:
        return f"API と比べる {tag}: {head}・出力を読めません（{e}） ／ 今の方式 {dde_sec:.1f} 秒"
    diffs, examples = 0, []
    if api_rows and len(api_rows[0]) == len(cols):
        for i in range(min(len(rows), len(api_rows))):
            for j, (a, b) in enumerate(zip(rows[i], api_rows[i])):
                if a != b:
                    diffs += 1
                    if len(examples) < 4:
                        examples.append(f"「{cols[j]}」{i + 2} 行目 今「{a[:30]}」/ API「{b[:30]}」")
        cmp = f"区切り {how}・値のちがい {diffs:,} 個" + (f"（例: {' / '.join(examples)}）" if examples else "")
    else:
        cmp = f"列の数が合いません（{how}）。1 行目: {(job.get('sample') or [''])[0][:120]}"   # type: ignore[index]
    return (f"API と比べる {tag}: {head}・{cmp} ／ 今の方式 {dde_sec:.1f} 秒・{len(rows):,} 行 × {len(cols)} 列")
