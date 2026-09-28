"""設定ファイルの書き戻し（設定タブから使う）。

- settings.json  : ネストしたキーを部分更新する（他のキーは保持）
- rne_list.json  : 一覧をまるごと置き換える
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


def load_raw_settings(app_root: Path) -> Dict[str, Any]:
    return _read(app_root / "config" / "settings.json") or {}


def save_settings(app_root: Path, updates: Dict[str, Any]) -> Path:
    path = app_root / "config" / "settings.json"
    data = _read(path) or {}
    deep_update(data, updates)
    _write(path, data)
    return path


def load_raw_rne_list(app_root: Path) -> List[Dict[str, Any]]:
    return _read(app_root / "config" / "rne_list.json") or []


def save_rne_list(app_root: Path, entries: List[Dict[str, Any]]) -> Path:
    path = app_root / "config" / "rne_list.json"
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
