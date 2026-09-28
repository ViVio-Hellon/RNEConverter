"""旧 Ms1 シート相当のバックアップ処理（BuckUpFile の置き換え）。

旧 VBA と同じ規則: 元フォルダが存在し、ファイルが min_size_bytes 以上のときだけ上書きコピー。
違い: 元ファイルが無くても例外で全体を止めず、結果を返してログに残す。
"""
from __future__ import annotations

import logging
import shutil
from dataclasses import dataclass
from pathlib import Path
from typing import List

from .config import BackupEntry

log = logging.getLogger(__name__)


@dataclass
class BackupResult:
    file: str
    status: str   # copied / skipped_small / missing / error
    detail: str = ""


def run_backups(entries: List[BackupEntry], min_size_bytes: int) -> List[BackupResult]:
    results: List[BackupResult] = []
    for e in entries:
        if not e.enabled:
            continue
        src = Path(e.source_dir) / e.file_name
        dst = Path(e.target_dir) / e.file_name
        try:
            if not src.exists():
                results.append(BackupResult(e.file_name, "missing", str(src)))
                log.warning("バックアップ元がありません: %s", src)
                continue
            size = src.stat().st_size
            if size < min_size_bytes:
                results.append(BackupResult(e.file_name, "skipped_small", f"{size} bytes"))
                log.info("サイズが小さいためスキップ: %s (%d bytes)", src, size)
                continue
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dst)
            results.append(BackupResult(e.file_name, "copied", str(dst)))
            log.info("バックアップ: %s -> %s", src, dst)
        except Exception as ex:  # noqa: BLE001
            results.append(BackupResult(e.file_name, "error", str(ex)))
            log.error("バックアップ失敗: %s (%s)", src, ex)
    return results
