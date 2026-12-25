"""実行フロー（旧 起動開始() + データ作成() の置き換え）。

1. ローカル領域の準備、ログ初期化、設定読込
2. 多重起動防止（LocalLock）
3. 作業フォルダの掃除
4. バックアップ（旧 Ms1）
5. RNE ごとに: 抽出（SymNavi → TSV）→ 型推定 → SQLite 生成（ローカル）→ 共有フォルダへ差し替え配布（ShareLock）
6. 実行記録（<log.dir>/runs/…/<実行番号>.json と runtime/last_run.json。runlog.py / diagnose.py）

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
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime
from pathlib import Path
from typing import Dict, List, Optional

from . import __version__
from .backup import run_backups
from .config import ConfigError, Settings, load_settings
from .extract.symnavi import ExtractError, Extractor, SymNaviExtractor, TsvDirExtractor, VbsRunner, kill_children
from .locking import LocalLock, LockHeld, ShareLock
from .diagnose import classify, phase_label, title_of
from .logsetup import flush as flush_logs
from .logsetup import setup_logging
from .runlog import RunRecorder, save_record
from .paths import AppPaths
from .progress import ConsoleReporter, ProgressScope, Reporter, run_with_ui
from .store.publisher import PublishError, publish
from .store.csv_writer import write_csv
from .store.parquet_check import ParquetMismatch, check_parquet
from .store.parquet_writer import write_parquet
from .store.sqlite_writer import build_database
from .transform.tsv_reader import TsvFormatError, read_tsv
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


def extract_rne(s: Settings, entry, extractor: Extractor, paths: AppPaths, reporter: Reporter,
                index: int = 0, total: int = 1, recorder: Optional[RunRecorder] = None) -> Dict[str, object]:
    """前半: SymNavi から取り出す（SymNavi は 1 つずつしか動かせないので、これは必ず 1 本ずつ）。"""
    from .web.checks import resolve_rne
    rne_path = resolve_rne(Path(s.extract.rne_dir), entry.rne)
    if recorder is not None:
        recorder.item(entry, rne_path)
    table = entry.table_name or s.output.table_name
    t0 = time.time()
    scope = ProgressScope(reporter, index, total, entry.output,
                          on_phase=recorder.phase if recorder is not None else None)
    last_text = {"t": ""}

    def ext_progress(frac, text):
        if text:
            last_text["t"] = text
        scope.update("extract", frac if frac is not None else scope_frac["extract"], last_text["t"])
        if frac is not None:
            scope_frac["extract"] = frac

    scope_frac = {"extract": 0.0}
    reporter.item(entry.output, "running", "抽出中")
    reporter.stage(f"{entry.output}: 取り出し中")
    scope.update("extract", 0.0, "開始")
    tsv = extractor.extract(rne_path, entry.output, paths.work, progress=ext_progress)

    return {"entry": entry, "rne_path": rne_path, "tsv": tsv, "t0": t0, "scope": scope, "table": table}


# 配布（共有フォルダのロック）は 1 本ずつ。同じプロセスの中で並んだ生成どうしが、共有ロックを取り合わないように
_publish_lock = threading.Lock()


def build_rne(s: Settings, ctx: Dict[str, object], extractor: Extractor, paths: AppPaths, reporter: Reporter,
              recorder: Optional[RunRecorder] = None, cancel: Optional[threading.Event] = None) -> Dict[str, object]:
    """後半: 変換 → SQLite 生成 → 配布。次の RNE の取り出しと並べて走らせてよい。
    中断されたら、段階の区切り（生成の前・配布の前）で止める（配布し終えたものは残る）。"""
    def check_cancel(where: str) -> None:
        if cancel is not None and cancel.is_set():
            raise Cancelled(f"利用者が中断しました（{where}の前）")

    entry = ctx["entry"]
    rne_path, tsv, t0, scope, table = ctx["rne_path"], ctx["tsv"], ctx["t0"], ctx["scope"], ctx["table"]
    if recorder is not None:
        recorder.bind(entry.output)

    reporter.item(entry.output, "running", "変換中")
    reporter.stage(f"{entry.output}: 変換中")
    scope.update("convert", 0.1, "TSV を読み込み中")
    columns, raw_rows = read_tsv(tsv)
    scope.update("convert", 0.5, f"{len(raw_rows):,} 行 × {len(columns)} 列、型を判定中")
    log.info("%s: %d 行 × %d 列（%s）", entry.output, len(raw_rows), len(columns), tsv.name)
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
    if recorder is not None:
        meta["run_id"] = recorder.run_id
    out = s.output
    lock_dir = Path(out.save_dir)

    def _publish(local: Path, ext: str) -> Path:
        with _publish_lock, ShareLock(lock_dir, enabled=s.lock.share_lock, stale_minutes=s.lock.stale_minutes):
            return publish(local, lock_dir, entry.output, retries=out.replace_retries, wait_sec=out.replace_wait_sec,
                           keep_versions=out.keep_versions, ext=ext, pointer=out.write_pointer)

    # SQLite のほかに選ばれた形式: (画面での名前, 拡張子, 書く関数)
    extras = []
    if out.also_write_csv:
        extras.append(("CSV", ".csv", lambda p: write_csv(p, columns, rows, out.csv_encoding)))
    if out.also_write_parquet:
        pq_meta = {"generated_at": datetime.now().isoformat(timespec="seconds"), "table": table, **meta}

        def _parquet(p: Path) -> None:
            write_parquet(p, columns, types, rows, pq_meta, table)
            reporter.stage(f"{entry.output}: Parquet を照合中")
            n = check_parquet(p, columns, types, rows, local_db if out.write_sqlite else None, table)
            log.info("%s: Parquet の照合 OK。%s と全 %d 行 × %d 列が一致", entry.output,
                     "SQLite" if out.write_sqlite else "元の値", n, len(columns))
        extras.append(("Parquet", ".parquet", _parquet))

    published = None
    count = len(rows)
    if out.write_sqlite:
        check_cancel("SQLite 生成")
        reporter.item(entry.output, "running", "SQLite 生成中")
        reporter.stage(f"{entry.output}: SQLite を生成中")
        scope.update("build", 0.0, "SQLite を生成中")
        count = build_database(local_db, table, columns, types, rows, meta=meta,
                               key_columns=entry.key_columns, journal_mode=out.journal_mode,
                               progress=lambda frac, text: scope.update("build", frac, text))
    else:
        scope.update("build", 1.0, "SQLite は出力しない設定")

    check_cancel("配布")
    reporter.item(entry.output, "running", "配布中")
    reporter.stage(f"{entry.output}: 共有フォルダへ配布中")
    scope.update("publish", 0.1, f"{out.save_dir} へコピー中")
    if out.write_sqlite:
        published = _publish(local_db, ".sqlite3")
        scope.update("publish", 0.7 if extras else 1.0, f"配布完了: {published.name}")
    for i, (label, ext, write) in enumerate(extras):
        reporter.stage(f"{entry.output}: {label} を配布中")
        local = local_db.with_suffix(ext)
        try:
            write(local)
            extra_published = _publish(local, ext)
        finally:
            try:
                local.unlink()
            except OSError:
                pass
        published = published or extra_published
        scope.update("publish", 0.7 + 0.3 * (i + 1) / len(extras), f"{label} 配布完了")
    if out.write_sqlite and out.also_write_local_copy:
        keep = paths.backup / f"{entry.output}.sqlite3"
        try:
            import shutil
            shutil.copyfile(local_db, keep)
        except OSError as e:
            log.warning("ローカル控えのコピーに失敗: %s", e)
    try:
        if local_db.exists():
            local_db.unlink()
        if extractor.__class__ is SymNaviExtractor:
            tsv.unlink()
    except OSError:
        pass
    return {"output": entry.output, "rows": count, "columns": len(columns), "published": str(published),
            "seconds": round(time.time() - t0, 1), "status": "ok"}




def process_rne(s: Settings, entry, extractor: Extractor, paths: AppPaths, reporter: Reporter,
                index: int = 0, total: int = 1, recorder: Optional[RunRecorder] = None) -> Dict[str, object]:
    """取り出しから配布まで 1 本分（並べない時）。"""
    ctx = extract_rne(s, entry, extractor, paths, reporter, index, total, recorder)
    return build_rne(s, ctx, extractor, paths, reporter, recorder)


class Cancelled(Exception):
    pass


# 想定している失敗（メッセージだけで分かる）。これ以外はトレースバックもログに残す
EXPECTED_ERRORS = (ExtractError, PublishError, LockHeld, TsvFormatError, ParquetMismatch)


def log_target(s: Settings, paths: AppPaths) -> Path:
    return Path(s.log.dir) if s.log.dir else paths.logs


def run_job(s: Settings, paths: AppPaths, reporter: Reporter, only: Optional[List[str]] = None,
            mode_override: Optional[str] = None, cancel: Optional[threading.Event] = None,
            recorder: Optional[RunRecorder] = None, trigger: str = "cli") -> int:
    """cancel がセットされたら、次の RNE に進む前に止める（処理中の RNE は子プロセスを止めて失敗扱い）。

    1 回の実行ごとに実行記録（runlog）を残す。途中で想定外の例外が出ても記録は必ず書く。
    """
    rec = recorder or RunRecorder(trigger=trigger)
    rec.start(s, paths.work)
    state = {"rc": 1, "cancelled": False}
    errors: List[str] = []
    try:
        state["rc"] = _run_job_body(s, paths, reporter, only, mode_override, cancel, rec, errors, state)
        return state["rc"]
    except BaseException as e:
        log.exception("実行中に予期しないエラー（実行番号 %s）", rec.run_id)
        rec.note_error("全体", f"{type(e).__name__}: {e}", classify(e))
        errors.append(f"{type(e).__name__}: {e}")
        raise
    finally:
        record = rec.finish(state["rc"], errors, state["cancelled"])
        saved = save_record(record, log_target(s, paths), paths.logs)
        lr = {
            "run_id": rec.run_id,
            "started": record["started"],
            "finished": record["finished"],
            "host": record["host"],
            "version": __version__,
            "result": record["result"],
            "record": saved.get("path", ""),
            "results": state.get("results", []),
            "errors": errors,
        }
        try:
            (paths.runtime / "last_run.json").write_text(json.dumps(lr, ensure_ascii=False, indent=2), encoding="utf-8")
        except OSError as e:
            log.warning("last_run.json を書けません: %s", e)
        flush_logs(3.0)


def _run_job_body(s: Settings, paths: AppPaths, reporter: Reporter, only, mode_override, cancel,
                  rec: RunRecorder, errors: List[str], state: Dict[str, object]) -> int:
    results: List[Dict[str, object]] = []
    state["results"] = results

    _cleanup_work(paths.work)

    if s.backup_list:
        reporter.stage("バックアップ中")
        for r in run_backups(s.backup_list, s.backup.min_size_bytes):
            results.append({"backup": r.file, "status": r.status, "detail": r.detail})
            if r.status == "error":
                errors.append(f"backup {r.file}: {r.detail}")
                rec.note_error(f"バックアップ {r.file}", r.detail, "BAK-001")

    extractor = make_extractor(s, mode_override)
    targets = [e for e in s.rne_list if e.enabled and (not only or e.output in only)]
    if not targets:
        msg = "処理対象の RNE がありません（enabled=true の定義が無い、または --only が一致しない）"
        errors.append(msg)
        rec.note_error("RNE 一覧", msg, "CFG-001")
    for entry in targets:
        reporter.item(entry.output, "waiting", entry.rne)
    try:
        from .web.checks import resolve_rne
        items = []
        for e in targets:
            try:
                items.append((e.output, resolve_rne(Path(s.extract.rne_dir), e.rne)))
            except Exception:  # noqa: BLE001
                items.append((e.output, None))
        mode = getattr(getattr(extractor, "cfg", None), "receive", "")
        if mode == "api_compare":
            reporter.stage("拡張 API で測っています（試験。終わったら今の方式で取り出します）")
        elif mode == "api":
            reporter.stage("拡張 API で全 RNE を取り出しています（SymNavi の画面は使いません）")
        extractor.before_run(items, paths.work)
    except Exception:  # noqa: BLE001  試験の測定で実行は止めない
        log.warning("実行前の準備でエラー（続けます）", exc_info=True)
    lock = threading.Lock()

    def failed(entry, e: BaseException, t_start: float) -> None:
        was_cancel = cancel is not None and cancel.is_set()
        info = rec.item_failed(entry.output, e, cancelled=was_cancel)
        if isinstance(e, EXPECTED_ERRORS) or was_cancel:
            log.error("%s 失敗 [%s %s / %s]: %s", entry.output, info["code"], title_of(info["code"]),
                      phase_label(info["phase"]), e)
        else:
            log.error("%s 失敗 [%s / %s]: %s", entry.output, info["code"], phase_label(info["phase"]), e,
                      exc_info=(type(e), e, e.__traceback__))
        msg = info["message"] if was_cancel else str(e)
        with lock:
            results.append({"output": entry.output, "status": "error", "error": msg, "code": info["code"]})
            errors.append(f"{entry.output}: {msg}")
            if was_cancel:
                state["cancelled"] = True
        reporter.item(entry.output, "error", f"[{info['code']}] {msg[:120]} ({time.time() - t_start:.0f} 秒)")

    def succeeded(entry, r: Dict[str, object]) -> None:
        with lock:
            results.append(r)
        rec.item_done(entry.output, r)
        reporter.item(entry.output, "ok", f"{r['rows']:,} 行 / {r['seconds']} 秒")

    # SymNavi からの取り出しは 1 本ずつ（SymNavi は同時に 1 つしか動かせない）。
    # 取り出し終わった RNE の変換・SQLite 生成・配布は、次の RNE の取り出しと並べて別のスレッドで進める
    reporter._fractions = {}   # type: ignore[attr-defined]  全体 % を RNE ごとの平均にする（並べても逆戻りしない）
    parallel = bool(getattr(s.output, "parallel_build", True)) and len(targets) > 1
    pool = ThreadPoolExecutor(max_workers=2, thread_name_prefix="build") if parallel else None
    futures = []

    def run_build(entry, ctx, t_start: float) -> None:
        try:
            succeeded(entry, build_rne(s, ctx, extractor, paths, reporter, recorder=rec, cancel=cancel))
        except Exception as e:  # noqa: BLE001
            failed(entry, e, t_start)

    try:
        for i, entry in enumerate(targets, 1):
            if cancel is not None and cancel.is_set():
                with lock:
                    state["cancelled"] = True
                    errors.append("利用者が中断しました")
                for rest in targets[i - 1:]:
                    reporter.item(rest.output, "error", "中断")
                break
            reporter.step(i - 1, len(targets), f"{entry.output} ({entry.rne})")
            t_start = time.time()
            try:
                ctx = extract_rne(s, entry, extractor, paths, reporter, index=i - 1, total=len(targets), recorder=rec)
            except Exception as e:  # noqa: BLE001  1 本の失敗で残りを止めない
                failed(entry, e, t_start)
                continue
            if pool is not None:
                reporter.item(entry.output, "running", "変換・生成・配布中（次の RNE と並行）")
                futures.append(pool.submit(run_build, entry, ctx, t_start))
            else:
                run_build(entry, ctx, t_start)
            reporter.step(i, len(targets), f"{entry.output} 取り出し完了")
    finally:
        # SymNavi は 1 回だけ起動して全 RNE を続けて処理する。取り出しが終わったらすぐ閉じる（生成の終わりは待たない）
        try:
            extractor.close_session()
        except Exception:  # noqa: BLE001
            log.warning("SymNavi を閉じる時にエラー", exc_info=True)
        if pool is not None:
            for f in futures:
                f.result()   # run_build は例外を外に出さない
            pool.shutdown(wait=True)
    if state.get("cancelled") and "利用者が中断しました" not in errors:
        errors.append("利用者が中断しました")
    reporter.progress(100.0, 100.0, "すべての処理が終わりました")

    if cancel is not None and cancel.is_set():
        kill_children()

    if errors:
        reporter.fail(f"{len(errors)} 件の失敗があります。実行番号 {rec.run_id}（「履歴」タブで原因の手がかりを見られます）")
        return 1
    ok = [r for r in results if r.get("status") == "ok"]
    reporter.done("、".join(f"{r['output']} {r['rows']}行" for r in ok) + f" を {s.output.save_dir} へ配布しました")
    return 0


def main(argv: Optional[List[str]] = None) -> int:
    ap = argparse.ArgumentParser(prog="rneconverter", description="RNE → SQLite 変換")
    ap.add_argument("--web", action="store_true", help="ブラウザで画面を開く（引数なしの既定）")
    ap.add_argument("--no-browser", action="store_true", help="--web でブラウザを自動で開かない")
    ap.add_argument("--stop", action="store_true", help="起動中の画面（サーバー）を終了させる")
    ap.add_argument("--bridge", action="store_true", help="デスクトップ版（RNEConverter.exe）から起動される（ポートを使わない）")
    ap.add_argument("--run", action="store_true", help="画面を出さずにすぐ実行する（コンソール）")
    ap.add_argument("--gui", action="store_true", help="旧画面（tkinter）を開く")
    ap.add_argument("--ui", action="store_true", help="すぐ実行し、進捗だけを tkinter の窓で表示する")
    ap.add_argument("--only", action="append", help="この output 名だけ処理する（--run を兼ねる。複数指定可）")
    ap.add_argument("--extract-mode", choices=["symnavi", "tsv_dir"], help="抽出方式を一時的に上書きする")
    ap.add_argument("--check-config", action="store_true", help="設定を検証して終了する")
    args = ap.parse_args(argv)

    app_root = AppPaths.app_root()
    paths = AppPaths(_read_app_id(app_root)).ensure()
    migrated = paths.migrate_legacy()
    from . import config_store
    config_store.set_user_dir(paths.config)   # 画面で変えた設定はデータの場所に（ツールを入れ替えても消えない）
    setup_logging(paths.logs, app_root=app_root, local_base=paths.base)
    log.info("データの場所: %s（設定の変更・認証・ログ・記録）", paths.base)
    if migrated:
        log.info("以前の場所（%%LOCALAPPDATA%%）から写しました: %s", "、".join(migrated))

    app_id = _read_app_id(app_root)
    if args.bridge:
        return _bridge(app_root, paths, app_id)
    if args.stop:
        from .web.server import stop_running
        return stop_running(paths, app_id)
    if args.gui:
        from .gui import run_gui
        return run_gui(app_root, paths)
    batch = args.run or args.ui or args.check_config or bool(args.only) or bool(args.extract_mode)
    if args.web or not batch:
        from . import bootstate
        bootstate.write("設定を確認しています", 45, directory=paths.runtime)
        from .web.server import serve
        return serve(app_root, paths, app_id, open_browser=False if args.no_browser else None)
    try:
        s = load_settings(app_root, paths.base)
    except ConfigError as e:
        log.error("設定エラー:\n%s", e)
        return 2
    if args.check_config:
        log.info("設定 OK: rne=%d backup=%d save_dir=%s mode=%s", len(s.rne_list), len(s.backup_list), s.output.save_dir, s.extract.mode)
        return 0

    try:
        with LocalLock(paths.runtime):
            trig = "ui" if args.ui else "cli"
            job = lambda rep: run_job(s, paths, rep, only=args.only, mode_override=args.extract_mode,  # noqa: E731
                                      trigger=trig)
            if args.ui:
                return run_with_ui(s.display_name, job, log_hint=f"ログ: {log_target(s, paths)}")
            return job(ConsoleReporter())
    except LockHeld as e:
        log.error("%s", e)
        return 3
    except Exception:  # noqa: BLE001
        log.exception("予期しないエラー")
        return 1


def _bridge(app_root: Path, paths: AppPaths, app_id: str) -> int:
    """デスクトップ版。標準出力は start_app.py が最初に守ってある（app/bridge_io.py）。"""
    import os
    from . import bridge_io
    from .web.bridge import fatal, serve_bridge
    writer = bridge_io.FrameWriter(bridge_io.protect_stdout())
    try:
        return serve_bridge(app_root, paths, app_id, sys.stdin.buffer, writer, token=os.environ.get("RNE_APP_TOKEN", ""))
    except Exception as e:  # noqa: BLE001 - 理由を窓に出す
        log.exception("デスクトップ版を起動できませんでした")
        fatal(writer, f"起動中に予期しないエラー: {type(e).__name__}: {e}", "ログを確認してください。", str(paths.logs))
        return 1


if __name__ == "__main__":
    sys.exit(main())
