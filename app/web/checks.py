"""実行前の確認。画面の「実行」タブと、実行ボタンを押したときに使う。

level:
    error … このままでは 1 本も作れない（実行させない）
    warn  … 一部が作れない、または確認したほうがよい（実行はできる）
    ok    … 問題なし
"""
from __future__ import annotations

import os
import sys
import uuid
from pathlib import Path
from typing import Dict, List, Optional

from ..config import ConfigError, Settings


def _add(out: List[Dict[str, str]], level: str, item: str, message: str) -> None:
    out.append({"level": level, "item": item, "message": message})


def _writable(folder: Path) -> Optional[str]:
    probe = folder / f".rneconverter_write_test_{uuid.uuid4().hex[:8]}"
    try:
        probe.write_bytes(b"")
        probe.unlink()
        return None
    except OSError as e:
        return str(e)


def run_checks(s: Optional[Settings], config_error: Optional[ConfigError] = None) -> List[Dict[str, str]]:
    out: List[Dict[str, str]] = []
    if s is None:
        _add(out, "error", "設定", str(config_error) if config_error else "設定を読み込めません")
        return out

    # 配布先
    save_dir = Path(s.output.save_dir) if s.output.save_dir else None
    if not save_dir:
        _add(out, "error", "出力先", "配布先フォルダが未設定です（設定 → 出力先）")
    elif not save_dir.is_dir():
        _add(out, "error", "出力先", f"配布先フォルダに届きません: {save_dir}（ネットワーク・フォルダ名を確認）")
    else:
        err = _writable(save_dir)
        if err:
            _add(out, "error", "出力先", f"配布先フォルダに書き込めません: {save_dir}（{err}）")
        else:
            _add(out, "ok", "出力先", f"書き込めます: {save_dir}")

    # 抽出方式ごとの前提
    mode = s.extract.mode
    if mode == "symnavi":
        if sys.platform != "win32":
            _add(out, "error", "抽出方式", "SymNavi からの抽出は Windows でのみ動きます（検証には抽出方式 tsv_dir）")
        if not Path(s.symnavi.exe).is_file():
            _add(out, "error", "SymNavi", f"SymNavi.exe が見つかりません: {s.symnavi.exe}（設定 → 参照先）")
        else:
            _add(out, "ok", "SymNavi", s.symnavi.exe)
        if sys.platform == "win32":
            cs = s.cscript.path or "cscript.exe"
            if os.path.isabs(cs) and not Path(cs).is_file():
                _add(out, "error", "cscript", f"cscript.exe が見つかりません: {cs}")
        if not s.credentials.get("id") or not s.credentials.get("pass"):
            _add(out, "error", "認証", "SymNavi のログイン ID / パスワードが未登録です（設定 → 認証）")
        else:
            _add(out, "ok", "認証", f"ID {s.credentials.get('id')} で登録済み")

    # RNE ファイル
    rne_dir = Path(s.extract.rne_dir)
    enabled = [r for r in s.rne_list if r.enabled]
    if not enabled:
        _add(out, "error", "RNE 一覧", "有効な RNE がありません（設定 → RNE 一覧）")
    if not rne_dir.is_dir():
        _add(out, "error", "RNE フォルダ", f"RNE フォルダがありません: {rne_dir}（設定 → 参照先）")
    found = 0
    for r in enabled:
        p = Path(r.rne) if Path(r.rne).is_absolute() else rne_dir / r.rne
        if mode == "tsv_dir":
            tsv_dir = Path(s.extract.tsv_dir)
            cands = [tsv_dir / f"{r.output}.tsv", tsv_dir / f"{Path(r.rne).stem}.tsv"]
            hit = next((c for c in cands if c.is_file()), None)
            if hit:
                found += 1
                _add(out, "ok", r.output, f"TSV: {hit}")
            else:
                _add(out, "warn", r.output, f"TSV が見つかりません: {cands[0]}")
            continue
        if p.is_file():
            found += 1
            _add(out, "ok", r.output, f"RNE: {p}")
        else:
            _add(out, "warn", r.output, f"RNE が見つかりません: {p}")
    if enabled and found == 0 and rne_dir.is_dir():
        _add(out, "error", "RNE", f"有効な RNE が 1 つも見つかりません。RNE フォルダを確認してください: {rne_dir}")
    return out


def has_blocking(checks: List[Dict[str, str]]) -> bool:
    return any(c["level"] == "error" for c in checks)
