"""設定の読込と検証。

- config/settings.json : 動作設定（SymNavi、cscript、出力先、ロック）
- config/rne_list.json : 旧 Ms2 シート相当（RNE ごとの出力定義）
- config/backup_list.json : 旧 Ms1 シート相当（バックアップ定義）
- <LOCALAPPDATA>/<app_id>/config/credentials.json : SymNavi の ID/PASS（リポジトリには入れない）
  環境変数 RNE_SYMNAVI_ID / RNE_SYMNAVI_PASS があればそちらを優先する。

パス文字列中の "{APP_ROOT}" はアプリ本体のフォルダに、"{LOCALAPPDATA}" はローカル領域に置換する。
旧 VBA の "ThisWorkbook.Path" と同じ役割。
"""
from __future__ import annotations

import json
import os
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Dict, List, Optional


class ConfigError(Exception):
    """設定の誤り。credentials_only=True なら「SymNavi の ID/PASS が無い」だけが理由。"""

    def __init__(self, message: str, credentials_only: bool = False) -> None:
        super().__init__(message)
        self.credentials_only = credentials_only


@dataclass
class SymNaviConfig:
    exe: str = r"C:\NAVICL\bin\SymNavi.exe"
    args: str = "-d -u"
    server: str = "NlmFaNgyNavd"
    dde_app: str = "SymNavi"
    dde_topic: str = "Macro"
    sheet_name: str = "Page1"
    process_name: str = "SymNavi.exe"
    startup_wait_sec: int = 20
    dde_timeout_sec: int = 120
    dde_client: str = "python"     # "python" = Windows の DDE を直接使う（Excel 不要）/ "excel" = 旧方式（見えない Excel 経由）
    save_dir: str = "{DATA}/work"   # SymNavi に結果を保存させるフォルダ。%LOCALAPPDATA% の中は不可（Store 版 Python で SymNavi から見えない）
    excel_fallback: bool = True    # 直接で SymNavi が保存できない時、旧 VBA と同じ Excel 経由に自動で切り替える
    save_format: str = "BIFF"      # SymNavi の [Save] の形式。BIFF = Excel 97-2003（旧 VBA と同じ。Python で読む）/ TXT / CSV
    receive: str = "file"          # 結果の受け取り方。file = 保存させた xls / clipboard = [Copy()] でクリップボード（失敗したら file）/ compare = 両方で取り比べて記録（出力は file）
    reuse_session: bool = True     # SymNavi を 1 回だけ起動し、すべての RNE を続けて処理する（False = RNE ごとに起動し直す）


@dataclass
class CscriptConfig:
    path: str = r"C:\Windows\System32\cscript.exe"
    timeout_sec: int = 900


@dataclass
class OutputConfig:
    save_dir: str = ""
    table_name: str = "仕掛"
    empty_as_null: bool = False
    journal_mode: str = "DELETE"
    keep_versions: int = 3
    replace_retries: int = 10
    replace_wait_sec: float = 3.0
    also_write_local_copy: bool = True
    write_sqlite: bool = True          # <出力名>.sqlite3 を配布する
    also_write_csv: bool = False       # SQLite を読めないツール向けに <出力名>.csv も配布する
    write_pointer: bool = False        # <出力名>.current.json（差し替えできず世代ファイルにした時の最新の案内）を書く
    csv_encoding: str = "cp932"        # Excel / VBA がそのまま開ける既定。utf-8-sig も可
    parallel_build: bool = True        # 取り出し（SymNavi・1 本ずつ）の間に、済んだ RNE の変換・生成・配布を並べて進める


@dataclass
class ExtractConfig:
    mode: str = "symnavi"          # "symnavi" | "tsv_dir"（検証用: 既存 TSV を読む）
    rne_dir: str = "{APP_ROOT}/rne"
    tsv_dir: str = "{APP_ROOT}/rne"


@dataclass
class LockConfig:
    share_lock: bool = True
    stale_minutes: int = 120


@dataclass
class LogConfig:
    dir: str = ""                  # 空 = データの場所の logs。共有フォルダも可
    keep_days: int = 90            # この日数を過ぎた「この PC の」ログと実行記録を消す
    debug: bool = False            # 詳しく記録する（DEBUG 行もファイルに出す）


@dataclass
class BackupConfig:
    min_size_bytes: int = 90000


@dataclass
class RneEntry:
    rne: str
    output: str
    enabled: bool = True
    table_name: Optional[str] = None
    key_columns: List[str] = field(default_factory=list)
    type_overrides: Dict[str, str] = field(default_factory=dict)


@dataclass
class BackupEntry:
    source_dir: str
    file_name: str
    target_dir: str
    enabled: bool = True


@dataclass
class Settings:
    app_id: str = "RNEConverter"
    display_name: str = "RNE Converter"
    symnavi: SymNaviConfig = field(default_factory=SymNaviConfig)
    cscript: CscriptConfig = field(default_factory=CscriptConfig)
    output: OutputConfig = field(default_factory=OutputConfig)
    extract: ExtractConfig = field(default_factory=ExtractConfig)
    lock: LockConfig = field(default_factory=LockConfig)
    backup: BackupConfig = field(default_factory=BackupConfig)
    log: LogConfig = field(default_factory=LogConfig)
    rne_list: List[RneEntry] = field(default_factory=list)
    backup_list: List[BackupEntry] = field(default_factory=list)
    credentials: Dict[str, str] = field(default_factory=dict)


def _read_json(path: Path, required: bool = True) -> Any:
    if not path.exists():
        if required:
            raise ConfigError(f"設定ファイルがありません: {path}")
        return None
    try:
        return json.loads(path.read_text(encoding="utf-8-sig"))
    except json.JSONDecodeError as e:
        raise ConfigError(f"設定ファイルの JSON が壊れています: {path} ({e})") from e


def _fill(dc_type, data: Optional[dict]):
    """dict から dataclass を作る。未知のキーは無視、欠けたキーは既定値。"""
    if not data:
        return dc_type()
    known = {f for f in dc_type.__dataclass_fields__}
    return dc_type(**{k: v for k, v in data.items() if k in known})


def expand_path(value: str, app_root: Path, local_base: Path) -> str:
    # {DATA} = データの場所（例 C:\Users\<利用者>\RNEConverter）。{LOCALAPPDATA} は以前の書き方で、同じ意味
    return (value.replace("{APP_ROOT}", str(app_root))
                 .replace("{DATA}", str(local_base))
                 .replace("{LOCALAPPDATA}", str(local_base)))


LOG_TOOL_DIR = "RNEConverter"


def log_folder(path: str, local_base: Path) -> str:
    """ログの保存先（展開済み）に、このツールのフォルダ（RNEConverter）を付ける。
    共有のログフォルダには ほかのツールのログも置かれるので、どのツールのものか分かるようにする。
    データの場所（%USERPROFILE%\\RNEConverter）の中や、すでに RNEConverter という名前のフォルダならそのまま。"""
    if not path:
        return path
    p = Path(path)
    if p.name.lower() == LOG_TOOL_DIR.lower():
        return path
    try:
        if os.path.normcase(os.path.abspath(p)).startswith(os.path.normcase(os.path.abspath(local_base)) + os.sep) \
                or os.path.normcase(os.path.abspath(p)) == os.path.normcase(os.path.abspath(local_base)):
            return path
    except (OSError, ValueError):
        pass
    return str(p / LOG_TOOL_DIR)


def load_settings(app_root: Path, local_base: Path) -> Settings:
    cfg_dir = app_root / "config"
    _read_json(cfg_dir / "settings.json")          # 既定値のファイルが無い・壊れている時はここで知らせる
    from .config_store import load_raw_rne_list, load_raw_settings, user_settings_path
    up = user_settings_path()
    if up is not None and up.exists():
        _read_json(up)                              # 利用者の設定が壊れている時も知らせる
    raw = load_raw_settings(app_root)
    s = Settings(
        app_id=raw.get("app_id", "RNEConverter"),
        display_name=raw.get("display_name", "RNE Converter"),
        symnavi=_fill(SymNaviConfig, raw.get("symnavi")),
        cscript=_fill(CscriptConfig, raw.get("cscript")),
        output=_fill(OutputConfig, raw.get("output")),
        extract=_fill(ExtractConfig, raw.get("extract")),
        lock=_fill(LockConfig, raw.get("lock")),
        backup=_fill(BackupConfig, raw.get("backup")),
        log=_fill(LogConfig, raw.get("log")),
    )

    rne_raw = load_raw_rne_list(app_root)
    s.rne_list = [_fill(RneEntry, r) for r in rne_raw]
    bk_raw = _read_json(cfg_dir / "backup_list.json", required=False) or []
    s.backup_list = [_fill(BackupEntry, b) for b in bk_raw]

    # パス展開
    s.output.save_dir = expand_path(s.output.save_dir, app_root, local_base)
    s.extract.rne_dir = expand_path(s.extract.rne_dir, app_root, local_base)
    s.extract.tsv_dir = expand_path(s.extract.tsv_dir, app_root, local_base)
    s.symnavi.save_dir = expand_path(s.symnavi.save_dir, app_root, local_base) if s.symnavi.save_dir else ""
    s.log.dir = log_folder(expand_path(s.log.dir, app_root, local_base), local_base) if s.log.dir else ""
    for b in s.backup_list:
        b.source_dir = expand_path(b.source_dir, app_root, local_base)
        b.target_dir = expand_path(b.target_dir, app_root, local_base)

    # 認証情報（環境変数 > ローカル config）
    cred: Dict[str, str] = {}
    cred_file = local_base / "config" / "credentials.json"
    data = _read_json(cred_file, required=False)
    if isinstance(data, dict):
        cred.update({k: str(v) for k, v in data.items()})
    if os.environ.get("RNE_SYMNAVI_ID"):
        cred["id"] = os.environ["RNE_SYMNAVI_ID"]
    if os.environ.get("RNE_SYMNAVI_PASS"):
        cred["pass"] = os.environ["RNE_SYMNAVI_PASS"]
    s.credentials = cred

    validate(s, cred_file)
    return s


def validate(s: Settings, cred_file: Optional[Path] = None) -> None:
    errors: List[str] = []
    cred_missing = False
    if not s.output.save_dir:
        errors.append("output.save_dir が未設定です")
    if s.output.journal_mode.upper() not in ("DELETE", "TRUNCATE", "PERSIST", "MEMORY", "WAL", "OFF"):
        errors.append(f"output.journal_mode が不正です: {s.output.journal_mode}")
    if s.output.journal_mode.upper() == "WAL":
        errors.append("output.journal_mode=WAL は共有フォルダでは使えません（同一ホストの共有メモリが前提）")
    if not (s.output.write_sqlite or s.output.also_write_csv):
        errors.append("出力するファイルが 1 つも選ばれていません（SQLite か CSV のどちらかは必要）")
    if s.output.csv_encoding.lower().replace("_", "-") not in ("cp932", "shift-jis", "utf-8", "utf-8-sig", "utf8", "utf8-sig"):
        errors.append(f"output.csv_encoding が不正です: {s.output.csv_encoding}")
    try:
        if int(s.log.keep_days) < 1:
            errors.append(f"log.keep_days は 1 以上にしてください: {s.log.keep_days}")
    except (TypeError, ValueError):
        errors.append(f"log.keep_days が数値ではありません: {s.log.keep_days}")
    if s.symnavi.save_format.upper() not in ("TXT", "CSV", "BIFF"):
        errors.append(f"symnavi.save_format が不正です: {s.symnavi.save_format}（TXT / CSV / BIFF）")
    if s.symnavi.receive not in ("file", "clipboard", "compare"):
        errors.append(f"symnavi.receive が不正です: {s.symnavi.receive}（file / clipboard / compare）")
    if s.symnavi.dde_client not in ("python", "excel"):
        errors.append(f"symnavi.dde_client が不正です: {s.symnavi.dde_client}（python / excel）")
    if s.extract.mode not in ("symnavi", "tsv_dir"):
        errors.append(f"extract.mode が不正です: {s.extract.mode}")
    if not s.rne_list:
        errors.append("rne_list.json に定義がありません")
    seen = set()
    for r in s.rne_list:
        if not r.rne or not r.output:
            errors.append(f"rne_list の rne / output は必須です: {r}")
        if r.output in seen:
            errors.append(f"rne_list の output が重複しています: {r.output}")
        seen.add(r.output)
        for col, t in r.type_overrides.items():
            if t.upper() not in ("TEXT", "INTEGER", "REAL"):
                errors.append(f"type_overrides の型が不正です: {r.output}.{col}={t}")
    if s.extract.mode == "symnavi" and any(r.enabled for r in s.rne_list):
        if not s.credentials.get("id") or not s.credentials.get("pass"):
            cred_missing = True
            where = str(cred_file) if cred_file else "%LOCALAPPDATA%\\RNEConverter\\config\\credentials.json"
            errors.append("SymNavi のログイン ID / パスワードが登録されていません。\n"
                          "  登録方法: Start.vbs（または引数なしの start.bat）でブラウザの画面を開き、\n"
                          "           「設定」タブ →「認証」に入力して「保存」\n"
                          f"  保存先  : {where}\n"
                          "  または環境変数 RNE_SYMNAVI_ID / RNE_SYMNAVI_PASS")
    if errors:
        raise ConfigError("\n".join(errors), credentials_only=(cred_missing and len(errors) == 1))
