"""実行フロー（旧 起動開始() + データ作成() の置き換え）。

1. ローカル領域の準備、ログ初期化、設定読込
2. 多重起動防止（LocalLock）
3. 作業フォルダの掃除
4. バックアップ（旧 Ms1）
5. RNE ごとに: 抽出（SymNavi → TSV）→ 型推定 → SQLite 生成（ローカル）→ 共有フォルダへ差し替え配布（ShareLock）
6. 実行記録（runtime/last_run.json）

旧 VBA との違い:
- 1 つの RNE が失敗しても次の RNE を処理し、最後にまとめて失敗を報告する。
- 失敗しても Excel が残ることはなく、終了コードとログで分かる。
- 出力は「完成してから差し替え」なので、読む側が古いファイルを開いていても処理は止まらない。
"""
from __future__ import annotations

import argparse
import json
import logging
import sys
import threading
import time
from datetime import datetime
from pathlib import Path
from typing import Dict, List, Optional

from . import __version__
from .backup import run_backups
from .config import ConfigError, Settings, load_settings
from .extract.symnavi import ExtractError, Extractor, SymNaviExtractor, TsvDirExtractor, VbsRunner, kill_children
from .locking import LocalLock, LockHeld, ShareLock
from .logsetup import setup_logging
from .paths import AppPaths
from .progress import ConsoleReporter, ProgressScope, Reporter, run_with_ui
from .store.publisher import PublishError, publish
from .store.csv_writer import write_csv
from .store.sqlite_writer import build_database
from .transform.tsv_reader import read_tsv
from .transform.typing_rules import convert_rows, infer_types

log = logging.getLogger("rneconverter")


def _read_app_id(app_root: Path) -> str:
    try:
        return json.loads((app_root / "config" / "settings.json").read_text(encoding="utf-8-sig")).get("app_id", "RNEConverter")
    except Exception:  # noqa: BLE001
        return "RNEConverter"


def _cleanup_work(work: Path, max_age_hours: int = 24) -> None:
    now = time.time()
    for p in work.iterdir():
        try:
            if p.is_file() and now - p.stat().st_mtime > max_age_hours * 3600:
                p.unlink()
        except OSError:
            pass


def make_extractor(s: Settings, mode_override: Optional[str] = None) -> Extractor:
    mode = mode_override or s.extract.mode
    if mode == "tsv_dir":
        return TsvDirExtractor(Path(s.extract.tsv_dir))
    return SymNaviExtractor(s.symnavi, s.credentials, VbsRunner(s.cscript))


def process_rne(s: Settings, entry, extractor: Extractor, paths: AppPaths, reporter: Reporter,
                index: int = 0, total: int = 1) -> Dict[str, object]:
    rne_path = Path(entry.rne)
    if not rne_path.is_absolute():
        rne_path = Path(s.extract.rne_dir) / entry.rne
    table = entry.table_name or s.output.table_name
    t0 = time.time()
    scope = ProgressScope(reporter, index, total, entry.output)
    last_text = {"t": ""}

    def ext_progress(frac, text):
        if text:
            last_text["t"] = text
        scope.update("extract", frac if frac is not None else scope_frac["extract"], last_text["t"])
        if frac is not None:
            scope_frac["extract"] = frac

    scope_frac = {"extract": 0.0}
    reporter.item(entry.output, "running", "抽出中")
    reporter.stage(f"{entry.output}: SymNavi から抽出中")
    scope.update("extract", 0.0, "開始")
    tsv = extractor.extract(rne_path, entry.output, paths.work, progress=ext_progress)

    reporter.item(entry.output, "running", "変換中")
    reporter.stage(f"{entry.output}: 変換中")
    scope.update("convert", 0.1, "TSV を読み込み中")
    columns, raw_rows = read_tsv(tsv)
    scope.update("convert", 0.5, f"{len(raw_rows):,} 行 × {len(columns)} 列、型を判定中")
    types = infer_types(columns, raw_rows, entry.type_overrides)
    rows = convert_rows(columns, raw_rows, types, s.output.empty_as_null)
    scope.update("convert", 1.0, "変換完了")
    local_db = paths.work / f"{entry.output}_{datetime.now():%Y%m%dT%H%M%S}.sqlite3"
    meta = {
        "source_rne": rne_path.name,
        "source_tsv": tsv.name,
        "tool_version": __version__,
        "empty_as_null": str(s.output.empty_as_null),
    }
    reporter.item(entry.output, "running", "SQLite 生成中")
    reporter.stage(f"{entry.output}: SQLite を生成中")
    count = build_database(local_db, table, columns, types, rows, meta=meta,
                           key_columns=entry.key_columns, journal_mode=s.output.journal_mode,
                           progress=lambda frac, text: scope.update("build", frac, text))

    reporter.item(entry.output, "running", "配布中")
    reporter.stage(f"{entry.output}: 共有フォルダへ配布中")
    scope.update("publish", 0.1, f"{s.output.save_dir} へコピー中")
    with ShareLock(Path(s.output.save_dir), enabled=s.lock.share_lock, stale_minutes=s.lock.stale_minutes):
        published = publish(local_db, Path(s.output.save_dir), entry.output,
                            retries=s.output.replace_retries, wait_sec=s.output.replace_wait_sec,
                            keep_versions=s.output.keep_versions)
    scope.update("publish", 0.7 if s.output.also_write_csv else 1.0, f"配布完了: {published.name}")
    if s.output.also_write_csv:
        reporter.stage(f"{entry.output}: CSV を配布中")
        local_csv = local_db.with_suffix(".csv")
        write_csv(local_csv, columns, rows, s.output.csv_encoding)
        with ShareLock(Path(s.output.save_dir), enabled=s.lock.share_lock, stale_minutes=s.lock.stale_minutes):
            publish(local_csv, Path(s.output.save_dir), entry.output, retries=s.output.replace_retries,
                    wait_sec=s.output.replace_wait_sec, keep_versions=s.output.keep_versions, ext=".csv")
        try:
            local_csv.unlink()
        except OSError:
            pass
        scope.update("publish", 1.0, "CSV 配布完了")
    if s.output.also_write_local_copy:
        keep = paths.backup / f"{entry.output}.sqlite3"
        try:
            import shutil
            shutil.copyfile(local_db, keep)
        except OSError as e:
            log.warning("ローカル控えのコピーに失敗: %s", e)
    try:
        local_db.unlink()
        if extractor.__class__ is SymNaviExtractor:
            tsv.unlink()
    except OSError:
        pass
    return {"output": entry.output, "rows": count, "columns": len(columns), "published": str(published),
            "seconds": round(time.time() - t0, 1), "status": "ok"}


class Cancelled(Exception):
    pass


def run_job(s: Settings, paths: AppPaths, reporter: Reporter, only: Optional[List[str]] = None,
            mode_override: Optional[str] = None, cancel: Optional[threading.Event] = None) -> int:
    """cancel がセットされたら、次の RNE に進む前に止める（処理中の RNE は子プロセスを止めて失敗扱い）。"""
    started = datetime.now()
    results: List[Dict[str, object]] = []
    errors: List[str] = []

    _cleanup_work(paths.work)

    if s.backup_list:
        reporter.stage("バックアップ中")
        for r in run_backups(s.backup_list, s.backup.min_size_bytes):
            results.append({"backup": r.file, "status": r.status, "detail": r.detail})
            if r.status == "error":
                errors.append(f"backup {r.file}: {r.detail}")

    extractor = make_extractor(s, mode_override)
    targets = [e for e in s.rne_list if e.enabled and (not only or e.output in only)]
    if not targets:
        errors.append("処理対象の RNE がありません（enabled=true の定義が無い、または --only が一致しない）")
    for entry in targets:
        reporter.item(entry.output, "waiting", entry.rne)
    for i, entry in enumerate(targets, 1):
        if cancel is not None and cancel.is_set():
            for rest in targets[i - 1:]:
                reporter.item(rest.output, "error", "中断")
            errors.append("利用者が中断しました")
            break
        reporter.step(i - 1, len(targets), f"{entry.output} ({entry.rne})")
        t_start = time.time()
        try:
            r = process_rne(s, entry, extractor, paths, reporter, index=i - 1, total=len(targets))
            results.append(r)
            reporter.item(entry.output, "ok", f"{r['rows']:,} 行 / {r['seconds']} 秒")
        except (ExtractError, PublishError, LockHeld, OSError, ValueError, RuntimeError) as e:
            log.error("%s 失敗: %s", entry.output, e)
            results.append({"output": entry.output, "status": "error", "error": str(e)})
            errors.append(f"{entry.output}: {e}")
            reporter.item(entry.output, "error", f"{str(e)[:120]} ({time.time() - t_start:.0f} 秒)")
        reporter.step(i, len(targets), f"{entry.output} 完了")
    reporter.progress(100.0, 100.0, "すべての処理が終わりました")

    if cancel is not None and cancel.is_set():
        kill_children()
    record = {
        "started": started.isoformat(timespec="seconds"),
        "finished": datetime.now().isoformat(timespec="seconds"),
        "host": __import__("socket").gethostname(),
        "version": __version__,
        "results": results,
        "errors": errors,
    }
    (paths.runtime / "last_run.json").write_text(json.dumps(record, ensure_ascii=False, indent=2), encoding="utf-8")

    if errors:
        reporter.fail(f"{len(errors)} 件の失敗があります。ログ: {paths.logs}")
        return 1
    ok = [r for r in results if r.get("status") == "ok"]
    reporter.done("、".join(f"{r['output']} {r['rows']}行" for r in ok) + f" を {s.output.save_dir} へ配布しました")
    return 0


def _is_interactive() -> bool:
    try:
        return bool(sys.stdin and sys.stdin.isatty())
    except Exception:  # noqa: BLE001
        return False


def _prompt_credentials(paths: AppPaths) -> bool:
    """コンソールで ID / パスワードを聞いて保存する。パスワードは画面に出さない。"""
    import getpass
    from .config_store import save_credentials
    try:
        user_id = input("SymNavi ログイン ID: ").strip()
        if not user_id:
            return False
        password = getpass.getpass("パスワード（入力は表示されません）: ")
        if not password:
            return False
    except (EOFError, KeyboardInterrupt):
        return False
    path = save_credentials(paths.base, user_id, password)
    log.info("認証情報を保存しました: %s", path)
    return True


def main(argv: Optional[List[str]] = None) -> int:
    ap = argparse.ArgumentParser(prog="rneconverter", description="RNE → SQLite 変換")
    ap.add_argument("--gui", action="store_true", help="実行・設定タブのある画面を開く（通常起動）")
    ap.add_argument("--ui", action="store_true", help="即実行し、進捗だけを tkinter の窓で表示する")
    ap.add_argument("--only", action="append", help="この output 名だけ処理する（複数指定可）")
    ap.add_argument("--extract-mode", choices=["symnavi", "tsv_dir"], help="抽出方式を一時的に上書きする")
    ap.add_argument("--check-config", action="store_true", help="設定を検証して終了する")
    args = ap.parse_args(argv)

    app_root = AppPaths.app_root()
    paths = AppPaths(_read_app_id(app_root)).ensure()
    setup_logging(paths.logs)

    if args.gui:
        from .gui import run_gui
        return run_gui(app_root, paths)
    try:
        s = load_settings(app_root, paths.base)
    except ConfigError as e:
        if e.credentials_only and not args.ui and _is_interactive():
            log.warning("SymNavi のログイン ID / パスワードが未登録です。ここで入力してください。")
            if not _prompt_credentials(paths):
                log.error("入力が取り消されました。")
                return 2
            try:
                s = load_settings(app_root, paths.base)
            except ConfigError as e2:
                log.error("設定エラー:\n%s", e2)
                return 2
        else:
            log.error("設定エラー:\n%s", e)
            return 2
    if args.check_config:
        log.info("設定 OK: rne=%d backup=%d save_dir=%s mode=%s", len(s.rne_list), len(s.backup_list), s.output.save_dir, s.extract.mode)
        return 0

    try:
        with LocalLock(paths.runtime):
            job = lambda rep: run_job(s, paths, rep, only=args.only, mode_override=args.extract_mode)  # noqa: E731
            if args.ui:
                return run_with_ui(s.display_name, job, log_hint=f"ログ: {paths.logs}")
            return job(ConsoleReporter())
    except LockHeld as e:
        log.error("%s", e)
        return 3
    except Exception:  # noqa: BLE001
        log.exception("予期しないエラー")
        return 1


if __name__ == "__main__":
    sys.exit(main())
