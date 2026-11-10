"""デスクトップ版（RNEConverter.exe）を本当に起動して確かめる。標準ライブラリだけ。

    python tools/desktop_smoke.py --exe src-tauri/target/release/RNEConverter.exe
    xvfb-run -a python3 tools/desktop_smoke.py --exe src-tauri/target/debug/RNEConverter      （Linux）

確かめること:
  1. 窓に画面が出て、画面の JS がツール（Python）につながる
  2. exe・Python・WebView の**どのプロセスもポートで待ち受けていない**
  3. デスクトップ版が動いている間、ブラウザ版（start_app.py）は起動しない
  4. stop.bat（start_app.py --stop）で、exe も Python も終わる（取り残さない）
  5. ブラウザ版が動いている間、デスクトップ版は起動しない（Python を起こさず、理由の画面だけ出す）
"""
from __future__ import annotations

import argparse
import csv
import io
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Dict, List, Set

ROOT = Path(__file__).resolve().parent.parent
WIN = sys.platform == "win32"
results: List[tuple] = []


def check(name: str, ok: bool, detail: str = "") -> bool:
    results.append((name, ok))
    print(("OK  " if ok else "NG  ") + name + (f"  {detail}" if detail else ""), flush=True)
    return ok


def processes() -> Dict[int, tuple]:
    """pid → (親の pid, コマンドライン)"""
    out: Dict[int, tuple] = {}
    if WIN:
        ps = ("Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,CommandLine | "
              "ConvertTo-Csv -NoTypeInformation")
        text = subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True,
                              text=True, encoding="utf-8", errors="replace").stdout
        for row in csv.DictReader(io.StringIO(text)):
            try:
                out[int(row["ProcessId"])] = (int(row["ParentProcessId"]), row.get("CommandLine") or "")
            except (TypeError, ValueError):
                pass
        return out
    for d in Path("/proc").iterdir():
        if not d.name.isdigit():
            continue
        try:
            stat = (d / "stat").read_text()
            ppid = int(stat.rsplit(")", 1)[1].split()[1])
            cmd = (d / "cmdline").read_bytes().replace(b"\0", b" ").decode("utf-8", "replace")
            out[int(d.name)] = (ppid, cmd)
        except (OSError, ValueError, IndexError):
            pass
    return out


def tree(pid: int) -> Dict[int, str]:
    procs = processes()
    found = {pid: procs.get(pid, (0, ""))[1]}
    changed = True
    while changed:
        changed = False
        for p, (pp, cmd) in procs.items():
            if pp in found and p not in found:
                found[p] = cmd
                changed = True
    return found


def listening_pids() -> Set[int]:
    """TCP で待ち受けているプロセス。"""
    pids: Set[int] = set()
    if WIN:
        text = subprocess.run(["netstat", "-ano", "-p", "TCP"], capture_output=True, text=True, errors="replace").stdout
        text += subprocess.run(["netstat", "-ano", "-p", "TCPv6"], capture_output=True, text=True, errors="replace").stdout
        for line in text.splitlines():
            parts = line.split()
            if len(parts) >= 5 and parts[3].upper() == "LISTENING":
                try:
                    pids.add(int(parts[4]))
                except ValueError:
                    pass
        return pids
    inodes: Set[str] = set()
    for name in ("tcp", "tcp6"):
        try:
            for line in Path(f"/proc/net/{name}").read_text().splitlines()[1:]:
                f = line.split()
                if f[3] == "0A":   # LISTEN
                    inodes.add(f[9])
        except OSError:
            pass
    for d in Path("/proc").iterdir():
        if not d.name.isdigit():
            continue
        try:
            for fd in (d / "fd").iterdir():
                link = os.readlink(fd)
                if link.startswith("socket:[") and link[8:-1] in inodes:
                    pids.add(int(d.name))
        except OSError:
            pass
    return pids


def logs_text(home: Path) -> str:
    text = ""
    for p in sorted(home.rglob("rneconverter_*.log")):
        try:
            text += p.read_text(encoding="utf-8", errors="replace")
        except OSError:
            pass
    return text


def wait_for(fn, timeout: float, step: float = 0.5):
    t0 = time.time()
    while time.time() - t0 < timeout:
        v = fn()
        if v:
            return v
        time.sleep(step)
    return None


def screenshot(path: Path) -> None:
    if WIN or not path:
        return
    subprocess.run(["import", "-window", "root", str(path)], capture_output=True)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--exe", required=True)
    ap.add_argument("--shots", default="", help="画面の写しを置くフォルダ（Linux のみ）")
    args = ap.parse_args()
    exe = str(Path(args.exe).resolve())
    shots = Path(args.shots) if args.shots else None
    if shots:
        shots.mkdir(parents=True, exist_ok=True)
    tmp = Path(tempfile.mkdtemp(prefix="rne_smoke_"))
    home = tmp / "home"
    (home / "config").mkdir(parents=True)
    (home / "config" / "settings.json").write_text(json.dumps({"log": {"dir": str(tmp / "logs")}}), encoding="utf-8")
    env = dict(os.environ, RNE_CONVERTER_HOME=str(home), RNE_CONVERTER_ROOT=str(ROOT),
               RNE_CONVERTER_PYTHON=sys.executable, PYTHONIOENCODING="utf-8")
    py = [sys.executable, "-X", "utf8", str(ROOT / "start_app.py")]

    # ---- 1〜4: デスクトップ版を起動 ----
    proc = subprocess.Popen([exe], env=env, cwd=str(tmp), stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    try:
        ok = wait_for(lambda: "画面がツールにつながりました" in logs_text(tmp), 90)
        check("窓に画面が出て、画面がツール（Python）につながる", bool(ok),
              "" if ok else (proc.stderr.read1(4000).decode("utf-8", "replace") if proc.poll() is not None else "（90 秒待った）"))
        if shots:
            time.sleep(2)
            screenshot(shots / "desktop_main.png")
        info = json.loads((home / "runtime" / "instance.json").read_text(encoding="utf-8"))
        check("錠を握っているのはデスクトップ版", info.get("kind") == "desktop" and info.get("pid") == proc.pid, str(info))
        mine = tree(proc.pid)
        bridge = [p for p, c in mine.items() if "--bridge" in c]
        check("Python（--bridge）が exe の子として動いている", bool(bridge), f"{len(mine)} プロセス")
        listening = listening_pids() & set(mine)
        check("どのプロセスもポートで待ち受けていない", not listening, f"待ち受けていたもの: {sorted(listening)}" if listening else "")

        r = subprocess.run(py + ["--no-browser"], env=env, capture_output=True, timeout=60)
        state = (home / "runtime" / "boot_state.js").read_text(encoding="utf-8", errors="replace") \
            if (home / "runtime" / "boot_state.js").exists() else ""
        check("デスクトップ版が動いている間、ブラウザ版は起動しない", r.returncode == 5 and "デスクトップ版" in state,
              f"rc={r.returncode}")

        r = subprocess.run(py + ["--stop"], env=env, capture_output=True, timeout=90)
        gone = wait_for(lambda: proc.poll() is not None, 30)
        left = [p for p in bridge if p in processes()]
        check("stop.bat で exe も Python も終わる", r.returncode == 0 and gone and not left,
              f"rc={r.returncode} exe={'終了' if gone else '残った'} python={'残った' if left else '終了'}")
    finally:
        if proc.poll() is None:
            proc.kill()
        proc.wait()

    # ---- 5: ブラウザ版が先に動いている ----
    web = subprocess.Popen(py + ["--no-browser"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    proc = None
    try:
        up = wait_for(lambda: (home / "runtime" / "server.json").exists(), 60)
        check("ブラウザ版が起動する（デスクトップ版の後片付けが済んでいる）", bool(up))
        proc = subprocess.Popen([exe], env=env, cwd=str(tmp), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(8)
        if shots:
            screenshot(shots / "desktop_blocked.png")
        started_python = [p for p, c in tree(proc.pid).items() if "--bridge" in c]
        info = json.loads((home / "runtime" / "instance.json").read_text(encoding="utf-8"))
        check("ブラウザ版が動いている間、デスクトップ版は Python を起こさない（理由の画面だけ）",
              proc.poll() is None and not started_python and info.get("kind") == "browser",
              f"exe={'動いている' if proc.poll() is None else '終わった'} python={len(started_python)}")
    finally:
        if proc is not None and proc.poll() is None:
            proc.kill()
            proc.wait()
        subprocess.run(py + ["--stop"], env=env, capture_output=True, timeout=90)
        try:
            web.wait(timeout=30)
        except subprocess.TimeoutExpired:
            web.kill()

    ng = [n for n, ok in results if not ok]
    print(f"\n{len(results) - len(ng)}/{len(results)} OK")
    return 1 if ng else 0


if __name__ == "__main__":
    sys.exit(main())
