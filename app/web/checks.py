"""実行前の確認。画面の「実行」タブと、実行ボタンを押したときに使う。

level:
    error … このままでは 1 本も作れない（実行させない）
    warn  … 一部が作れない、または確認したほうがよい（実行はできる）
    ok    … 問題なし
"""
from __future__ import annotations

import os
import sys
import threading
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


NET_TIMEOUT_SEC = 5.0


class _TimedOut(Exception):
    pass


def _within(fn, timeout: float = NET_TIMEOUT_SEC):
    """共有フォルダ（UNC）の確認に上限を付ける。届かないサーバーでは SMB が数十秒待つことがあり、
    画面を開くたびにその分待たされるため。上限を超えたら _TimedOut（確認は裏で続いても結果は使わない）。"""
    box: Dict[str, object] = {}

    def run() -> None:
        try:
            box["v"] = fn()
        except Exception as e:  # noqa: BLE001
            box["e"] = e

    th = threading.Thread(target=run, daemon=True)
    th.start()
    th.join(timeout)
    if th.is_alive():
        raise _TimedOut()
    if "e" in box:
        raise box["e"]  # type: ignore[misc]
    return box.get("v")


def is_file_safe(p: Path) -> bool:
    """共有フォルダに届かない時、pathlib は False ではなく OSError（WinError 59 など）を出すことがある。"""
    try:
        return p.is_file()
    except OSError:
        return False


def is_dir_safe(p: Path) -> bool:
    try:
        return p.is_dir()
    except OSError:
        return False


def run_checks(s: Optional[Settings], config_error: Optional[ConfigError] = None) -> List[Dict[str, str]]:
    out: List[Dict[str, str]] = []
    if s is None:
        _add(out, "error", "設定", str(config_error) if config_error else "設定を読み込めません")
        return out

    # 配布先
    save_dir = Path(s.output.save_dir) if s.output.save_dir else None
    if not save_dir:
        _add(out, "error", "出力先", "配布先フォルダが未設定です（設定 → 出力先）")
    else:
        try:
            exists = _within(lambda: is_dir_safe(save_dir))
            err = _within(lambda: _writable(save_dir)) if exists else None
        except _TimedOut:
            _add(out, "warn", "出力先", f"配布先フォルダの応答が {NET_TIMEOUT_SEC:.0f} 秒ありません: {save_dir}（ネットワークが遅いか、届きません）")
        else:
            if not exists:
                _add(out, "error", "出力先", f"配布先フォルダに届きません: {save_dir}（ネットワーク・フォルダ名を確認）")
            elif err:
                _add(out, "error", "出力先", f"配布先フォルダに書き込めません: {save_dir}（{err}）")
            else:
                _add(out, "ok", "出力先", f"書き込めます: {save_dir}")

    # 抽出方式ごとの前提
    mode = s.extract.mode
    if mode == "symnavi":
        if sys.platform != "win32":
            _add(out, "error", "抽出方式", "SymNavi からの抽出は Windows でのみ動きます（検証には抽出方式 tsv_dir）")
        if not is_file_safe(Path(s.symnavi.exe)):
            _add(out, "error", "SymNavi", f"SymNavi.exe が見つかりません: {s.symnavi.exe}（設定 → 参照先）")
        else:
            _add(out, "ok", "SymNavi", s.symnavi.exe)
        if sys.platform == "win32":
            cs = s.cscript.path or "cscript.exe"
            if os.path.isabs(cs) and not is_file_safe(Path(cs)):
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
    try:
        rne_dir_ok = bool(_within(lambda: is_dir_safe(rne_dir)))
    except _TimedOut:
        rne_dir_ok = False
        _add(out, "warn", "RNE フォルダ", f"RNE フォルダの応答が {NET_TIMEOUT_SEC:.0f} 秒ありません: {rne_dir}")
    else:
        if not rne_dir_ok:
            _add(out, "error", "RNE フォルダ", f"RNE フォルダがありません: {rne_dir}（設定 → 参照先）")
    found = 0
    for r in enabled:
        p = resolve_rne(rne_dir, r.rne)
        if mode == "tsv_dir":
            tsv_dir = Path(s.extract.tsv_dir)
            cands = [tsv_dir / f"{r.output}.tsv", tsv_dir / f"{Path(r.rne).stem}.tsv"]
            hit = next((c for c in cands if is_file_safe(c)), None)
            if hit:
                found += 1
                _add(out, "ok", r.output, f"TSV: {hit}")
            else:
                _add(out, "warn", r.output, f"TSV が見つかりません: {cands[0]}")
            continue
        try:
            hit = bool(_within(lambda: is_file_safe(p)))
        except _TimedOut:
            _add(out, "warn", r.output, f"RNE の応答が {NET_TIMEOUT_SEC:.0f} 秒ありません: {p}")
            continue
        if hit:
            found += 1
            _add(out, "ok", r.output, f"RNE: {p}")
        else:
            _add(out, "warn", r.output, f"RNE が見つかりません: {p}（設定 → RNE 一覧で RNE ファイルを指定）")
    if enabled and found == 0 and rne_dir_ok:
        _add(out, "error", "RNE", f"有効な RNE が 1 つも見つかりません。RNE フォルダを確認してください: {rne_dir}")

    # Microsoft Store 版 Python: %LOCALAPPDATA% への書き込みが Python 専用の場所に振り替えられ、他のアプリから見えない
    store = store_python_redirect()
    if store:
        local = os.environ.get("LOCALAPPDATA", "")
        sd = os.path.normcase(str(s.symnavi.save_dir or ""))
        if mode == "symnavi" and local and sd.startswith(os.path.normcase(local)):
            _add(out, "error", "SymNavi 保存先",
                 f"SymNavi に保存させるフォルダが %LOCALAPPDATA% の中です（{s.symnavi.save_dir}）。"
                 "Microsoft Store 版の Python ではこのフォルダが SymNavi から見えず、保存に失敗します。"
                 "設定 → 参照先 → 詳細 で別のフォルダ（既定 {APP_ROOT}/work）にしてください")
        _add(out, "ok", "Python", f"Microsoft Store 版の Python です。ログ・実行記録などは実際には {store} に置かれます")

    # 見えない Excel（以前の Excel 経由の実行で残ったもの）。SymNavi や Excel 経由の連携を邪魔することがある
    if sys.platform == "win32":
        try:
            from ..extract.winwatch import hidden_excel_pids
            hidden = _within(hidden_excel_pids)
        except (_TimedOut, Exception):  # noqa: BLE001
            hidden = []
        if hidden:
            out.append({"level": "warn", "item": "Excel",
                        "message": f"画面の無い（見えない）Excel が {len(hidden)} 個残っています（pid {', '.join(map(str, hidden))}）。"
                                   "以前の実行（Excel 経由）の残りとみられます。終了させてから実行してください",
                        "action": "close_hidden_excel"})

    # ログ（書けなくても実行はできる。この PC に書く）
    if s.log.dir:
        log_dir = Path(s.log.dir)
        try:
            err = _within(lambda: _probe_dir(log_dir))
        except _TimedOut:
            _add(out, "warn", "ログ", f"ログの保存先の応答が {NET_TIMEOUT_SEC:.0f} 秒ありません: {log_dir}（届くまでこの PC に書きます）")
        else:
            if err:
                _add(out, "warn", "ログ", f"ログの保存先に書けません: {log_dir}（{err}）。届くまでこの PC に書きます")
            else:
                _add(out, "ok", "ログ", f"書き込めます: {log_dir}")
    return out


def _probe_dir(folder: Path) -> Optional[str]:
    try:
        folder.mkdir(parents=True, exist_ok=True)
    except OSError as e:
        return str(e)
    return _writable(folder)


def store_python_redirect() -> str:
    """Microsoft Store 版 Python なら、%LOCALAPPDATA% の振り替え先（エクスプローラーで見る場所）を返す。"""
    exe = sys.executable or ""
    if sys.platform != "win32" or "windowsapps" not in exe.lower():
        return ""
    from pathlib import PureWindowsPath
    pfn = next((part for part in PureWindowsPath(exe).parts if part.startswith("PythonSoftwareFoundation.")), "")
    local = os.environ.get("LOCALAPPDATA", "")
    if not pfn or not local:
        return ""
    return str(PureWindowsPath(local) / "Packages" / pfn / "LocalCache" / "Local" / "RNEConverter")


def has_blocking(checks: List[Dict[str, str]]) -> bool:
    return any(c["level"] == "error" for c in checks)


def resolve_rne(rne_dir: Path, rne: str) -> Path:
    """RNE ファイルの実際の場所。フルパスならそのまま、名前だけなら RNE フォルダの中。"""
    p = Path(rne)
    if p.is_absolute() or rne.startswith("\\\\") or (len(rne) > 1 and rne[1] == ":"):
        return p
    return rne_dir / rne
