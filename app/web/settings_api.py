"""画面の設定フォーム ⇔ config/*.json と credentials.json。

- パスワードは**画面に返さない**（登録済みかどうかだけ返す）。空で送られたら変更しない。
- revision は保存内容から作る。別のタブが先に保存していたら 409 にして、上書きで消さない。
"""
from __future__ import annotations

import hashlib
import json
from pathlib import Path
from typing import Any, Dict, List, Tuple

from .. import config_store
from ..config import expand_path, log_folder


class SettingsInputError(ValueError):
    pass


def _files(app_root: Path, local_base: Path) -> List[Path]:
    out = [app_root / "config" / "settings.json", app_root / "config" / "rne_list.json",
           config_store.credentials_path(local_base)]
    for p in (config_store.user_settings_path(), config_store.user_rne_list_path()):
        if p is not None:
            out.append(p)
    return out


def revision(app_root: Path, local_base: Path) -> str:
    h = hashlib.sha1()
    for p in _files(app_root, local_base):
        try:
            h.update(p.read_bytes())
        except OSError:
            h.update(b"-")
        h.update(b"\0")
    return h.hexdigest()[:16]


def load_form(app_root: Path, local_base: Path) -> Dict[str, Any]:
    raw = config_store.load_raw_settings(app_root)
    out = raw.get("output", {})
    ex = raw.get("extract", {})
    sy = raw.get("symnavi", {})
    cs = raw.get("cscript", {})
    lk = raw.get("lock", {})
    lg = raw.get("log", {}) or {}
    cred = config_store.load_credentials(local_base)
    form = {
        "output": {
            "save_dir": out.get("save_dir", ""),
            "table_name": out.get("table_name", "仕掛"),
            "empty_as_null": bool(out.get("empty_as_null", False)),
            "write_sqlite": bool(out.get("write_sqlite", True)),
            "also_write_csv": bool(out.get("also_write_csv", False)),
            "also_write_parquet": bool(out.get("also_write_parquet", False)),
            "write_pointer": bool(out.get("write_pointer", False)),
            "csv_encoding": out.get("csv_encoding", "cp932"),
            "keep_versions": out.get("keep_versions", 3),
            "replace_retries": out.get("replace_retries", 10),
            "replace_wait_sec": out.get("replace_wait_sec", 3),
            "also_write_local_copy": bool(out.get("also_write_local_copy", True)),
        },
        "lock": {"share_lock": bool(lk.get("share_lock", True))},
        "extract": {
            "mode": ex.get("mode", "symnavi"),
            "rne_dir": ex.get("rne_dir", "{APP_ROOT}/rne"),
            "tsv_dir": ex.get("tsv_dir", "{APP_ROOT}/rne"),
        },
        "symnavi": {
            "exe": sy.get("exe", r"C:\NAVICL\bin\SymNavi.exe"),
            "server": sy.get("server", ""),
            "args": sy.get("args", "-d -u"),
            "sheet_name": sy.get("sheet_name", "Page1"),
            "startup_wait_sec": sy.get("startup_wait_sec", 30),
            "dde_timeout_sec": sy.get("dde_timeout_sec", 120),
            "dde_client": sy.get("dde_client", "python"),
            "save_format": sy.get("save_format", "BIFF"),
            "receive": sy.get("receive", "api"),
            "reuse_session": bool(sy.get("reuse_session", True)),
            "save_dir": sy.get("save_dir", "{DATA}/work"),
        },
        "cscript": {"path": cs.get("path", r"C:\Windows\System32\cscript.exe")},
        "log": {"dir": lg.get("dir", "{DATA}/logs"), "keep_days": lg.get("keep_days", 90),
                "debug": bool(lg.get("debug", False))},
        "rne_list": config_store.load_raw_rne_list(app_root),
        "credentials": {"id": cred["id"], "has_password": bool(cred["pass"])},
    }
    form["resolved"] = {
        "rne_dir": expand_path(form["extract"]["rne_dir"], app_root, local_base),
        "tsv_dir": expand_path(form["extract"]["tsv_dir"], app_root, local_base),
        "save_dir": expand_path(form["output"]["save_dir"], app_root, local_base),
        "credentials_file": str(config_store.credentials_path(local_base)),
        "data_dir": str(local_base),
        "user_settings": str(config_store.user_settings_path() or (app_root / "config" / "settings.json")),
        "log_dir": (log_folder(expand_path(form["log"]["dir"], app_root, local_base)) if str(form["log"]["dir"]).strip()
                    else str(local_base / "logs" / "rneconverter")),
        "log_local": str(local_base / "logs" / "rneconverter"),
        "symnavi_save_dir": expand_path(str(form["symnavi"]["save_dir"] or ""), app_root, local_base),
    }
    form["revision"] = revision(app_root, local_base)
    return form


def _int(v: Any, name: str, lo: int, hi: int) -> int:
    try:
        n = int(v)
    except (TypeError, ValueError):
        raise SettingsInputError(f"{name} は整数で入力してください（{v!r}）")
    if not lo <= n <= hi:
        raise SettingsInputError(f"{name} は {lo}〜{hi} で入力してください（{n}）")
    return n


def _float(v: Any, name: str, lo: float, hi: float) -> float:
    try:
        n = float(v)
    except (TypeError, ValueError):
        raise SettingsInputError(f"{name} は数値で入力してください（{v!r}）")
    if not lo <= n <= hi:
        raise SettingsInputError(f"{name} は {lo}〜{hi} で入力してください（{n}）")
    return n


def _choice(v: Any, allowed: Tuple[str, ...], default: str, name: str) -> str:
    t = _text(v) or default
    if t not in allowed:
        raise SettingsInputError(f"{name}が不正です: {t}")
    return t


def _text(v: Any) -> str:
    return str(v if v is not None else "").strip()


def save_form(app_root: Path, local_base: Path, form: Dict[str, Any]) -> Tuple[str, List[str]]:
    """保存して新しい revision を返す。形が不正なら SettingsInputError（何も書かない）。"""
    o = form.get("output", {}) or {}
    e = form.get("extract", {}) or {}
    sy = form.get("symnavi", {}) or {}
    cs = form.get("cscript", {}) or {}
    lk = form.get("lock", {}) or {}
    lg = form.get("log", {}) or {}
    mode = _text(e.get("mode")) or "symnavi"
    if mode not in ("symnavi", "tsv_dir"):
        raise SettingsInputError(f"抽出方式が不正です: {mode}")
    if not (o.get("write_sqlite", True) or o.get("also_write_csv") or o.get("also_write_parquet")):
        raise SettingsInputError("出力するファイルを 1 つ以上選んでください（SQLite・CSV・Parquet）")
    enc = _text(o.get("csv_encoding")) or "cp932"
    if enc not in ("cp932", "utf-8-sig"):
        raise SettingsInputError(f"CSV の文字コードが不正です: {enc}")

    updates = {
        "output": {
            "save_dir": _text(o.get("save_dir")),
            "table_name": _text(o.get("table_name")) or "仕掛",
            "empty_as_null": bool(o.get("empty_as_null")),
            "write_sqlite": bool(o.get("write_sqlite", True)),
            "also_write_csv": bool(o.get("also_write_csv")),
            "also_write_parquet": bool(o.get("also_write_parquet")),
            "write_pointer": bool(o.get("write_pointer", False)),
            "csv_encoding": enc,
            "keep_versions": _int(o.get("keep_versions", 3), "残す世代数", 0, 50),
            "replace_retries": _int(o.get("replace_retries", 10), "再試行回数", 1, 100),
            "replace_wait_sec": _float(o.get("replace_wait_sec", 3), "再試行の待ち秒数", 0, 120),
            "also_write_local_copy": bool(o.get("also_write_local_copy", True)),
        },
        "lock": {"share_lock": bool(lk.get("share_lock", True))},
        "extract": {"mode": mode, "rne_dir": _text(e.get("rne_dir")), "tsv_dir": _text(e.get("tsv_dir"))},
        "symnavi": {
            "exe": _text(sy.get("exe")),
            "server": _text(sy.get("server")),
            "args": _text(sy.get("args")) or "-d -u",
            "sheet_name": _text(sy.get("sheet_name")) or "Page1",
            "startup_wait_sec": _int(sy.get("startup_wait_sec", 30), "起動待ち秒数", 1, 600),
            "dde_timeout_sec": _int(sy.get("dde_timeout_sec", 120), "保存完了待ち秒数", 10, 3600),
            "dde_client": _choice(sy.get("dde_client"), ("python", "excel"), "python", "SymNavi との連携方式"),
            "save_format": _choice(sy.get("save_format"), ("TXT", "CSV", "BIFF"), "BIFF", "SymNavi の保存形式"),
            "receive": _choice(sy.get("receive"), ("file", "clipboard", "compare", "api", "api_compare"), "api", "SymNavi からの受け取り方"),
            "reuse_session": bool(sy.get("reuse_session", True)),
            "save_dir": _text(sy.get("save_dir")) or "{DATA}/work",
        },
        "cscript": {"path": _text(cs.get("path"))},
        "log": {"dir": _text(lg.get("dir")) or "{DATA}/logs",
                "keep_days": _int(lg.get("keep_days", 90), "ログの保持日数", 1, 3650),
                "debug": bool(lg.get("debug", False))},
    }

    rne_list = []
    seen = set()
    for i, r in enumerate(form.get("rne_list", []) or [], 1):
        rne, output = _text(r.get("rne")), _text(r.get("output"))
        if not rne and not output:
            continue  # 空行は捨てる
        if not rne or not output:
            raise SettingsInputError(f"RNE 一覧の {i} 行目: RNE ファイル名と出力名は両方必要です")
        if any(ch in output for ch in '\\/:*?"<>|'):
            raise SettingsInputError(f"RNE 一覧の {i} 行目: 出力名に使えない文字があります（{output}）")
        if output.upper() in seen:
            raise SettingsInputError(f"RNE 一覧: 出力名 {output} が重複しています")
        seen.add(output.upper())
        keys = r.get("key_columns", [])
        if isinstance(keys, str):
            keys = keys.split(",")
        rne_list.append({"enabled": bool(r.get("enabled", True)), "rne": rne, "output": output,
                         "key_columns": [k.strip() for k in keys if str(k).strip()],
                         "type_overrides": dict(r.get("type_overrides") or {})})

    cred = form.get("credentials", {}) or {}
    current = config_store.load_credentials(local_base)
    new_id = _text(cred.get("id"))
    new_pass = cred.get("password") or ""
    if cred.get("clear_password"):
        new_pass_final = ""
    else:
        new_pass_final = new_pass if new_pass else current["pass"]

    # 何を変えたかを残す（設定の変更は、なぜなぜで「前回と何が違うか」を辿る手がかりになる）
    before_settings = _flatten(config_store.load_raw_settings(app_root))
    before_rne = config_store.load_raw_rne_list(app_root)

    # 全部検証してから書く（途中で失敗して半分だけ保存、を避ける）
    config_store.save_settings(app_root, updates)
    config_store.save_rne_list(app_root, rne_list)
    changes = []
    after_settings = _flatten(config_store.load_raw_settings(app_root))
    for k in sorted(set(before_settings) | set(after_settings)):
        if before_settings.get(k) != after_settings.get(k):
            changes.append(f"{k}: {before_settings.get(k, '（無し）')} → {after_settings.get(k, '（無し）')}")
    after_rne = config_store.load_raw_rne_list(app_root)
    if _rne_view(before_rne) != _rne_view(after_rne):
        changes.append(f"RNE 一覧: {_rne_view(before_rne)} → {_rne_view(after_rne)}")
    if new_id != current["id"] or new_pass_final != current["pass"]:
        config_store.save_credentials(local_base, new_id, new_pass_final)
        if new_id != current["id"]:
            changes.append("認証: ログイン ID を変更")
        if new_pass_final != current["pass"]:
            changes.append("認証: パスワードを" + ("削除" if not new_pass_final else "変更"))
    return revision(app_root, local_base), changes


def _flatten(d: Dict[str, Any], prefix: str = "") -> Dict[str, Any]:
    out: Dict[str, Any] = {}
    for k, v in (d or {}).items():
        key = f"{prefix}{k}"
        if isinstance(v, dict):
            out.update(_flatten(v, key + "."))
        else:
            out[key] = v
    return out


def _rne_view(lst: List[Dict[str, Any]]) -> str:
    return "; ".join(f"{'' if r.get('enabled', True) else '(無効)'}{r.get('output')}={r.get('rne')}" for r in lst or [])


def list_dir(path_text: str, exts: Tuple[str, ...] = (".rne",)) -> Dict[str, Any]:
    """フォルダ選択用。サブフォルダと、指定拡張子のファイルを返す。空ならドライブ一覧（Windows）。"""
    import os
    import string
    import sys
    path_text = (path_text or "").strip()
    if not path_text:
        if sys.platform == "win32":
            drives = [f"{d}:\\" for d in string.ascii_uppercase if os.path.exists(f"{d}:\\")]
            return {"path": "", "parent": None, "dirs": drives, "files": []}
        path_text = "/"
    p = Path(path_text)
    if not p.is_dir():
        raise SettingsInputError(f"フォルダがありません: {p}")
    dirs, files = [], []
    try:
        for child in sorted(p.iterdir(), key=lambda c: c.name.lower()):
            try:
                if child.is_dir():
                    if not child.name.startswith("."):
                        dirs.append(child.name)
                elif child.suffix.lower() in exts:
                    files.append(child.name)
            except OSError:
                continue
    except OSError as e:
        raise SettingsInputError(f"フォルダを開けません: {p}（{e}）")
    parent = str(p.parent) if p.parent != p else ("" if sys.platform == "win32" else None)
    return {"path": str(p), "parent": parent, "dirs": dirs[:500], "files": files[:500]}


def to_json(obj: Any) -> bytes:
    return json.dumps(obj, ensure_ascii=False).encode("utf-8")
