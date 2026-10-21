"""設定ファイルの書き戻し（設定タブから使う）。

- settings.json  : 既定値（アプリ本体）から変えた項目だけを、データの場所に書く
- rne_list.json  : 一覧をまるごと、データの場所に書く
- credentials.json : %LOCALAPPDATA% 側に書く（リポジトリ・共有フォルダには置かない）

書込は一時ファイル → os.replace で行い、途中で落ちても壊れた JSON を残さない。
"""
from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any, Dict, List


def _read(path: Path) -> Any:
    if not path.exists():
        return None
    return json.loads(path.read_text(encoding="utf-8-sig"))


def _write(path: Path, data: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    os.replace(tmp, path)


def deep_update(base: Dict[str, Any], updates: Dict[str, Any]) -> Dict[str, Any]:
    for k, v in updates.items():
        if isinstance(v, dict) and isinstance(base.get(k), dict):
            deep_update(base[k], v)
        else:
            base[k] = v
    return base


# 利用者の設定の置き場所（データの場所の config）。起動時に set_user_dir() で決める。
# 決まっていなければ、従来どおりアプリ本体の config を読み書きする（試験・旧画面向け）。
#   アプリ本体の config/settings.json, rne_list.json … 既定値（新しい版で入れ替わる）
#   <データの場所>/config/settings.json            … 既定値から**変えた項目だけ**（入れ替えても消えない）
#   <データの場所>/config/rne_list.json            … RNE 一覧（画面で保存したら、こちらを使う）
_user_dir: "Path | None" = None


def set_user_dir(path: "Path | None") -> None:
    global _user_dir
    _user_dir = Path(path) if path else None


def user_dir() -> "Path | None":
    return _user_dir


def default_settings(app_root: Path) -> Dict[str, Any]:
    return _read(app_root / "config" / "settings.json") or {}


def user_settings_path() -> "Path | None":
    return _user_dir / "settings.json" if _user_dir else None


def user_rne_list_path() -> "Path | None":
    return _user_dir / "rne_list.json" if _user_dir else None


def load_raw_settings(app_root: Path) -> Dict[str, Any]:
    data = default_settings(app_root)
    up = user_settings_path()
    if up is not None:
        deep_update(data, _read(up) or {})
    return data


def _diff(base: Dict[str, Any], new: Dict[str, Any]) -> Dict[str, Any]:
    """new のうち base と違う項目だけ（入れ子も）。"""
    out: Dict[str, Any] = {}
    for k, v in new.items():
        if isinstance(v, dict) and isinstance(base.get(k), dict):
            d = _diff(base[k], v)
            if d:
                out[k] = d
        elif base.get(k, object()) != v:
            out[k] = v
    return out


def save_settings(app_root: Path, updates: Dict[str, Any]) -> Path:
    up = user_settings_path()
    if up is None:
        path = app_root / "config" / "settings.json"
        data = _read(path) or {}
        deep_update(data, updates)
        _write(path, data)
        return path
    merged = load_raw_settings(app_root)
    deep_update(merged, updates)
    _write(up, _diff(default_settings(app_root), merged))
    return up


def load_raw_rne_list(app_root: Path) -> List[Dict[str, Any]]:
    up = user_rne_list_path()
    if up is not None and up.exists():
        return _read(up) or []
    return _read(app_root / "config" / "rne_list.json") or []


def save_rne_list(app_root: Path, entries: List[Dict[str, Any]]) -> Path:
    path = user_rne_list_path() or (app_root / "config" / "rne_list.json")
    clean = []
    for e in entries:
        clean.append({
            "enabled": bool(e.get("enabled", True)),
            "rne": str(e.get("rne", "")).strip(),
            "output": str(e.get("output", "")).strip(),
            "key_columns": [c.strip() for c in e.get("key_columns", []) if str(c).strip()],
            "type_overrides": dict(e.get("type_overrides", {}) or {}),
        })
    _write(path, clean)
    return path


def credentials_path(local_base: Path) -> Path:
    return local_base / "config" / "credentials.json"


def load_credentials(local_base: Path) -> Dict[str, str]:
    data = _read(credentials_path(local_base)) or {}
    return {"id": str(data.get("id", "")), "pass": str(data.get("pass", ""))}


def save_credentials(local_base: Path, user_id: str, password: str) -> Path:
    path = credentials_path(local_base)
    _write(path, {"id": user_id, "pass": password})
    try:
        os.chmod(path, 0o600)
    except OSError:
        pass
    return path
