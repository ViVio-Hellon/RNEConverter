"""完成した SQLite ファイルを共有フォルダへ「差し替え」で配布する（案A）。

手順:
1. 共有フォルダに <name>.sqlite3.tmp-<pid> としてコピーする（書込中のファイルは誰も読まない）。
2. os.replace で <name>.sqlite3 に原子的に置き換える。
   誰かが開いていて置き換えできない（PermissionError）場合は待って再試行する。
3. 再試行しても置き換えできなければ、<name>.<時刻>.sqlite3 として置き、
   <name>.current.json に最新ファイル名を書く（読む側はこのポインタを見れば最新を辿れる）。
   ポインタは設定 output.write_pointer で選ぶ（既定は書かない）。書かない設定の時は、前に書いたポインタを消す
   （古いファイルを指したまま残さない）。
4. 古い世代ファイルは keep_versions 世代だけ残して削除する。

旧 VBA は既存 accdb を削除してから作り直していたため、読み手が開いていると失敗し、
以降の処理も止まっていた。ここでは「完成品を作ってから置き換える」ので中途半端な状態を見せない。
"""
from __future__ import annotations

import json
import logging
import os
import re
import shutil
import socket
import time
from datetime import datetime
from pathlib import Path
from typing import List, Optional

log = logging.getLogger(__name__)


class PublishError(Exception):
    pass


def _cleanup_tmp(dest_dir: Path, name: str, ext: str = ".sqlite3") -> None:
    for p in dest_dir.glob(f"{name}{ext}.tmp-*"):
        try:
            p.unlink()
            log.info("残っていた一時ファイルを削除: %s", p)
        except OSError as e:
            log.warning("一時ファイルを削除できません: %s (%s)", p, e)


def _prune_versions(dest_dir: Path, name: str, keep: int, ext: str = ".sqlite3") -> None:
    pat = re.compile(re.escape(name) + r"\.\d{8}T\d{6}" + re.escape(ext) + "$")
    files = sorted((p for p in dest_dir.iterdir() if pat.match(p.name)), key=lambda p: p.name)
    for p in files[:-keep] if keep > 0 else files:
        try:
            p.unlink()
            log.info("古い世代を削除: %s", p)
        except OSError as e:
            log.warning("古い世代を削除できません: %s (%s)", p, e)


def publish(local_db: Path, dest_dir: Path, name: str, retries: int = 10, wait_sec: float = 3.0,
            keep_versions: int = 3, ext: str = ".sqlite3", pointer: bool = True) -> Path:
    """local_db を dest_dir/<name><ext> として差し替え配布する。ext は ".sqlite3" のほか ".csv" などにも使える。"""
    dest_dir = Path(dest_dir)
    if not dest_dir.is_dir():
        raise PublishError(f"保存先フォルダに到達できません: {dest_dir}")
    _cleanup_tmp(dest_dir, name, ext)

    tmp = dest_dir / f"{name}{ext}.tmp-{os.getpid()}"
    final = dest_dir / f"{name}{ext}"
    shutil.copyfile(local_db, tmp)
    if tmp.stat().st_size != Path(local_db).stat().st_size:
        tmp.unlink(missing_ok=True)
        raise PublishError("コピー後のサイズが一致しません")

    last_err: Optional[Exception] = None
    for attempt in range(1, retries + 1):
        try:
            os.replace(tmp, final)
            log.info("配布完了: %s (試行 %d)", final, attempt)
            if ext == ".sqlite3":
                if pointer:
                    _write_pointer(dest_dir, name, final.name)
                else:
                    _remove_pointer(dest_dir, name)
            _prune_versions(dest_dir, name, keep_versions, ext)
            return final
        except PermissionError as e:
            last_err = e
            log.warning("置き換えできません（誰かが開いている可能性）: %s 試行 %d/%d: %s", final, attempt, retries, e)
        except OSError as e:
            last_err = e
            log.warning("置き換えに失敗: %s 試行 %d/%d: %s", final, attempt, retries, e)
        time.sleep(wait_sec * min(attempt, 5))

    versioned = dest_dir / f"{name}.{datetime.now():%Y%m%dT%H%M%S}{ext}"
    os.replace(tmp, versioned)
    if ext == ".sqlite3" and pointer:
        _write_pointer(dest_dir, name, versioned.name)
    _prune_versions(dest_dir, name, keep_versions, ext)
    log.error("差し替えできなかったため世代ファイルとして配布しました: %s（最後のエラー: %s）", versioned, last_err)
    if ext == ".sqlite3" and not pointer:
        log.error("最新の案内（%s.current.json）を書かない設定のため、読む側は古い %s%s を見たままです", name, name, ext)
    return versioned


def _write_pointer(dest_dir: Path, name: str, filename: str) -> None:
    pointer = dest_dir / f"{name}.current.json"
    data = {"file": filename, "published_at": datetime.now().isoformat(timespec="seconds"), "host": socket.gethostname()}
    tmp = pointer.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
    os.replace(tmp, pointer)


def _remove_pointer(dest_dir: Path, name: str) -> None:
    pointer = dest_dir / f"{name}.current.json"
    try:
        data = json.loads(pointer.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return
    if not isinstance(data, dict) or "file" not in data:   # このツールが書いたものだけ消す
        return
    try:
        pointer.unlink()
        log.info("最新の案内を書かない設定のため、前に書いた %s を消しました", pointer.name)
    except OSError as e:
        log.warning("前に書いた %s を消せません: %s", pointer.name, e)


def resolve_current(dest_dir: Path, name: str) -> Path:
    """読む側向け: ポインタがあればそれを、無ければ <name>.sqlite3 を返す。"""
    pointer = Path(dest_dir) / f"{name}.current.json"
    try:
        has_pointer = pointer.exists()
    except OSError:   # 共有フォルダに届かない（WinError 59 など）
        has_pointer = False
    if has_pointer:
        try:
            data = json.loads(pointer.read_text(encoding="utf-8"))
            p = Path(dest_dir) / data["file"]
            if p.exists():
                return p
        except Exception:
            pass
    return Path(dest_dir) / f"{name}.sqlite3"
