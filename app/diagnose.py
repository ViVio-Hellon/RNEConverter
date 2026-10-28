"""失敗の分類と、なぜなぜ分析の材料づくり。

- classify()   : 例外と段階からエラーコードを決める（例: SYM-004 = SymNavi の結果が届かない）
- CATALOG      : エラーコードごとの意味と「なぜ？」の候補（確かめ方つき）
- analyze()    : 実行記録から、記録で分かる事実・前回成功時からの変化・再発状況を拾う
- sheet_text() : なぜなぜ分析シート（貼り付け用テキスト）

候補は「よくある原因」の一覧であって答えではない。事実（記録）で 1 つずつ確かめて絞る。
分析は表示のたびに作り直すので、ここを直せば過去の記録にも新しい候補が出る。
"""
from __future__ import annotations

import errno
import re
from datetime import datetime, timedelta
from typing import Any, Callable, Dict, List, Optional

PHASES = {"prepare": "準備", "extract": "抽出（SymNavi）", "convert": "変換", "build": "SQLite 生成",
          "publish": "配布", "backup": "バックアップ", "": "準備"}


def phase_label(name: Optional[str]) -> str:
    return PHASES.get(name or "", name or "")


# ---------------- 分類 ----------------
def classify(exc: BaseException, phase: str = "") -> str:
    code = getattr(exc, "code", "")
    if code:
        return str(code)
    name = type(exc).__name__
    msg = str(exc)
    if name == "LockHeld":
        return "LCK-002" if "別の PC" in msg else "LCK-001"
    if name == "PublishError":
        return "PUB-001" if "到達" in msg else "PUB-002"
    if name == "TsvFormatError":
        return "TSV-001"
    if name == "ConfigError":
        return "CFG-001"
    if isinstance(exc, OSError) and getattr(exc, "errno", None) == errno.ENOSPC:
        return "ENV-001"
    if phase == "extract":
        return "SYM-099"
    if phase == "convert":
        return "TSV-001"
    if phase == "build":
        return "DB-001"
    if phase == "publish":
        return "PUB-002" if isinstance(exc, PermissionError) else "PUB-001"
    return "UNK-000"


def C(cause: str, check: str) -> Dict[str, str]:
    return {"cause": cause, "check": check}


CATALOG: Dict[str, Dict[str, Any]] = {
    "RNE-001": {"title": "RNE ファイルが見つからない", "candidates": [
        C("RNE ファイルの名前・場所が設定と違う（移動・名前変更）", "設定 → RNE 一覧の各行に出る「見つかりません: …」の場所をエクスプローラーで開く"),
        C("RNE フォルダがネットワーク上で、その時つながっていなかった", "同じ時刻に配布先・ログの保存先も失敗していないか（履歴の他の項目）"),
        C("誰かが RNE を置き換え中だった", "RNE ファイルの更新日時が実行時刻の直前でないか"),
    ]},
    "SYM-001": {"title": "SymNavi.exe が見つからない", "candidates": [
        C("設定の SymNavi.exe の場所が違う", "設定 → 参照先 の SymNavi.exe と、実際の C:\\NAVICL\\bin を見比べる"),
        C("この PC に SymNavi が入っていない／入れ替えで場所が変わった", "動いている PC と同じ場所にあるか"),
    ]},
    "SYM-002": {"title": "SymNavi に接続できない（ログイン・起動）", "candidates": [
        C("ログイン ID / パスワードが違う、または期限切れ", "SymNavi を手で起動し、同じ ID でログインできるか"),
        C("サーバー名が違う、またはサーバーが止まっていた", "設定のサーバー名。同じ時刻に他の人・他の PC は使えていたか"),
        C("SymNavi の起動が遅く、起動待ち秒数に間に合わなかった", "記録の「接続待ち」の秒数と、設定の起動待ち秒数を比べる"),
        C("前回の SymNavi / Excel が残っていて、違う相手につながった", "記録の「実行前のプロセス数」。タスクマネージャーに SymNavi.exe / EXCEL.EXE が残っていないか"),
        C("Excel が起動できなかった（更新中・ライセンス・初回起動の画面）", "Excel を手で開いて、何か画面が出ないか"),
    ]},
    "SYM-003": {"title": "SymNavi が RNE を開けない", "candidates": [
        C("SymNavi がログインできていない・小窓（起動画面・ログイン失敗）を出していて命令を断った",
          "事実の「SymNavi の画面が出ました」の中身。設定 → 認証 のパスワード。3 本とも同じなら、まずこれ"),
        C("RNE が壊れている、または別の版の SymNavi で作られた", "SymNavi で同じ RNE を手で開けるか"),
        C("RNE の場所が長い・使えない文字を含む", "RNE を短い場所（例 C:\\RNE）に置いて試す"),
        C("RNE が保存中・更新中だった", "RNE の更新日時が実行時刻の直前でないか"),
    ]},
    "SYM-004": {"title": "SymNavi の結果が届かない（時間切れ）", "candidates": [
        C("SymNavi に確認画面・エラー画面が出て止まっていた", "記録の事実「SymNavi の小窓」。無ければ次に実行する時、待っている間にタスクバーの SymNavi を開いて見る"),
        C("SymNavi の起動・ログインが終わる前に命令を送り、受け流された", "事実に「保存の指示が 0 秒で返った」があるか（旧 VBA では保存に 15〜30 秒かかっていた）。SymNavi の画面が出るまでの秒数"),
        C("前のツールの Excel（見えない Excel）が残っていて、結果がそちらへ行った・邪魔をした", "実行前の EXCEL.EXE の数。タスクマネージャーで EXCEL.EXE をすべて終了してから試す"),
        C("問い合わせに時間がかかった（データ量の増加・サーバーの混雑）", "前回成功時の「抽出」の秒数と比べる。上限（保存完了待ち秒数）に近かったか"),
        C("結果が想定外の場所に出た（開いている Excel・別名のブック）", "記録の wait 行: file（ファイルの大きさ）/ own_books / other_books が 0 のままか"),
        C("作業フォルダに保存できなかった（権限・空き容量）", "記録の環境「作業フォルダの空き」。%LOCALAPPDATA%\\RNEConverter\\work に書けるか"),
        C("条件に合うデータが 0 件、またはシート名が違う", "SymNavi で手で実行し、結果のシート名（Page1）と件数を見る"),
    ]},
    "SYM-005": {"title": "SymNavi 連携の処理が時間切れ（cscript）", "candidates": [
        C("Excel / SymNavi が応答しなくなった", "実行後のプロセス数。タスクマネージャーで応答なしになっていないか"),
        C("cscript の上限（timeout_sec）が短い", "抽出の秒数と cscript.timeout_sec を比べる"),
    ]},
    "SYM-006": {"title": "SymNavi がエラーを表示した", "candidates": [
        C("保存先が %LOCALAPPDATA% の中で、Microsoft Store 版の Python が作ったフォルダが SymNavi から見えない",
          "環境の Python の場所に WindowsApps が含まれるか。設定 → 参照先 → 詳細 の「SymNavi に結果を保存させるフォルダ」"),
        C("Excel 97-2003 形式（BIFF）での保存ができない（SymNavi の Excel 出力の不調・制限）", "保存形式を「タブ区切りテキスト」にして試す（設定 → 参照先 → 詳細）"),
        C("保存先のフォルダに書けない・パスが長い", "メッセージの保存先をエクスプローラーで開き、ファイルを作れるか"),
        C("SymNavi の出力形式オプション（表題・脚注・改ページ）が合わない", "SymNavi のオプション → 出力形式タブ"),
        C("問い合わせ自体のエラー（条件・権限・サーバ）", "SymNavi で同じ RNE を手で開いて実行し、同じ小窓が出るか"),
    ]},
    "SYM-099": {"title": "SymNavi からの抽出で失敗", "candidates": [
        C("SymNavi / Excel 側のエラー", "メッセージと、直前のログ行（[dde] / [symnavi_dde] の行）を見る"),
        C("前回の SymNavi / Excel が残っていた", "記録の「実行前のプロセス数」"),
    ]},
    "XLS-001": {"title": "SymNavi の結果（xls）を読めない", "candidates": [
        C("ACE OLE DB が入っていない、または 32bit / 64bit が合っていない", "設定の cscript.exe を C:\\Windows\\SysWOW64\\cscript.exe にして試す"),
        C("結果のシート名が設定と違う", "残した一時 xls（work フォルダ）を Excel で開き、シート名を見る"),
        C("xls が壊れている・途中までしかない", "一時 xls を Excel で開けるか、大きさが 0 でないか"),
    ]},
    "TSV-001": {"title": "データの形が想定と違う", "candidates": [
        C("RNE の列が変わった（列名の重複・空の結果）", "前回成功時の列数と比べる。SymNavi で手で実行して見出しを見る"),
    ]},
    "TSV-002": {"title": "検証用の TSV が見つからない", "candidates": [
        C("抽出方式が tsv_dir のままになっている", "設定 → 参照先 の抽出方式"),
    ]},
    "DB-001": {"title": "SQLite を作れない", "candidates": [
        C("値・列名が SQLite に入らない（桁の多い番号、英字の大小だけ違う列名など）", "メッセージに出ている列名と値（何行目か）"),
        C("この PC の空き容量が足りない", "記録の環境「作業フォルダの空き」"),
        C("型指定（type_overrides）とデータが合わない", "メッセージに出ている列名と値"),
    ]},
    "PUB-001": {"title": "配布先に届かない", "candidates": [
        C("ネットワーク・VPN が切れていた、またはサーバーが止まっていた", "同じ時刻に他の PC からその共有フォルダを開けたか"),
        C("配布先フォルダの名前・場所・権限が変わった", "設定の配布先をエクスプローラーで開いて、ファイルを作れるか"),
    ]},
    "PUB-002": {"title": "配布先のファイルを置き換えられない", "candidates": [
        C("誰か（読み手のツール）がファイルを開いたままだった", "配布先に <出力名>.<時刻>.sqlite3 と .current.json ができていないか"),
        C("配布先の権限が変わった", "配布先で既存ファイルを上書きできるか"),
        C("ウイルス対策ソフトがコピー直後のファイルを掴んでいた", "再試行回数・待ち秒数を増やすと通るか"),
    ]},
    "LCK-001": {"title": "この PC で実行が重なった", "candidates": [
        C("画面と start.bat --run を同時に動かした", "同じ時刻の履歴に、この PC の別の実行がないか"),
    ]},
    "LCK-002": {"title": "別の PC が配布中だった（共有ロック）", "candidates": [
        C("別の PC が本当に同じ配布先へ配布していた", "メッセージの PC 名と時刻。その PC の履歴"),
        C("以前に異常終了した PC のロックが残っていた", "配布先の .rneconverter.lock の時刻（stale_minutes を過ぎると自動で回収）"),
    ]},
    "CAN-001": {"title": "利用者が中断した", "candidates": [
        C("時間がかかりすぎたので止めた", "中断前にどの段階で止まっていたか（段階の表）"),
    ]},
    "CFG-001": {"title": "設定が正しくない", "candidates": [
        C("設定の値が足りない・形が違う", "実行タブの「実行前の確認」"),
    ]},
    "ENV-001": {"title": "空き容量が足りない", "candidates": [
        C("この PC（C ドライブ）の空き不足", "記録の環境「作業フォルダの空き」"),
    ]},
    "ENV-002": {"title": "実行環境が整っていない（cscript など）", "candidates": [
        C("cscript.exe の場所が違う、または Windows 以外で実行した", "設定 → 参照先 → 詳細 の cscript.exe"),
    ]},
    "BAK-001": {"title": "バックアップに失敗", "candidates": [
        C("バックアップ元・先に届かない、または元ファイルが小さすぎる", "メッセージのパスと大きさ"),
    ]},
    "UNK-000": {"title": "想定していない失敗", "candidates": [
        C("プログラムの不具合", "トレースバック（詳細）を開発担当に渡す"),
    ]},
}


def _candidates(code: str, phase: Optional[str]) -> List[Dict[str, str]]:
    cands = list((CATALOG.get(code) or CATALOG["UNK-000"])["candidates"])
    if code == "CAN-001" and phase == "extract":
        # 待ちきれずに止めた場合も、止まっていた理由は「結果が届かない」と同じ候補で調べる
        cands += CATALOG["SYM-004"]["candidates"]
    return cands


def title_of(code: str) -> str:
    return (CATALOG.get(code) or CATALOG["UNK-000"])["title"]


# ---------------- 記録から事実を拾う ----------------
_KV = re.compile(r"(\w+)=(\S+)")


def _kv(text: str) -> Dict[str, str]:
    return dict(_KV.findall(text))


def _fmt_size(n: Any) -> str:
    try:
        n = int(n)
    except (TypeError, ValueError):
        return "?"
    if n < 0:
        return "無し"
    return f"{n:,} bytes"


def _events_for(rec: Dict[str, Any], item: Dict[str, Any]) -> List[Dict[str, Any]]:
    """その出力を処理していた間のログ行。行に出力名が付いていればそれで、無い古い記録は時刻で分ける。"""
    events = rec.get("events", [])
    if any("item" in e for e in events):
        return [e for e in events if e.get("item") == item.get("output")]
    items = rec.get("items", [])
    t0 = item.get("t", 0)
    nxt = [i.get("t", 0) for i in items if i.get("t", 0) > t0]
    t1 = min(nxt) if nxt else float("inf")
    return [e for e in events if t0 <= e.get("t", 0) < t1]


_DDE_TAGS = ("[symnavi_dde] ", "[dde] ")


def _dde_lines(events: List[Dict[str, Any]]) -> List[tuple]:
    """SymNavi 連携の出力行（旧方式 [symnavi_dde] / 直接 [dde]）を (時刻, 行) で返す。"""
    out = []
    for e in events:
        m = e.get("msg", "")
        for tag in _DDE_TAGS:
            if tag in m:
                out.append((e.get("t", 0), m.split(tag, 1)[1]))
                break
    return out


def symnavi_facts(events: List[Dict[str, Any]]) -> List[str]:
    facts = []
    tl = _dde_lines(events)
    dde = [l for _, l in tl]
    direct = any("[dde] " in e.get("msg", "") for e in events)
    if dde:
        facts.append("SymNavi との連携方式: " + ("直接（Excel を使わない）" if direct else "Excel 経由"))
    waits = [l for l in dde if l.startswith("connect wait")]
    ok = next((l for l in dde if l.startswith("connect ok")), None)
    reuse = next((l for l in dde if l.startswith("connect reuse")), None)
    if ok:
        facts.append(f"SymNavi への接続: できた（{_kv(ok).get('sec', '?')} 秒）")
    elif reuse:
        facts.append(f"SymNavi への接続: 起動済みの SymNavi を続けて使った（{_kv(reuse).get('n', '?')} 本目。起動・ログインは省略）")
    elif waits or any(l.startswith("connect failed") for l in dde):
        last = _kv(waits[-1]).get("sec", "?") if waits else "?"
        facts.append(f"SymNavi への接続: できなかった（{last} 秒まで待った）")
    for name, label in (("open", "RNE を開く指示"), ("save", "保存の指示")):
        busy = [l for l in dde if l.startswith(f"cmd {name} busy")]
        if busy:
            facts.append(f"{label}: SymNavi が「忙しい」と {len(busy)} 回返した（ログイン中・処理中の疑い）")
        refused = [l for l in dde if l.startswith(f"cmd {name} notprocessed")]
        if refused:
            facts.append(f"{label}: SymNavi が「処理しない」と {len(refused)} 回返したので送り直した"
                         f"（最後は送り始めから {_kv(refused[-1]).get('waited', '?')} 秒）")
        for l in dde:
            if l.startswith(f"cmd {name} ok"):
                kv = _kv(l)
                took = f"、{kv['sec']} 秒で返答" if "sec" in kv else ""
                if kv.get("tries", "1") != "1":
                    took += f"（{kv['tries']} 回目、送り始めから {kv.get('waited', '?')} 秒）"
                facts.append(f"{label}: 受け付けられた{took}")
            if l.startswith(f"cmd {name} error"):
                facts.append(f"{label}: 処理されなかった（{l[len(f'cmd {name} error'):].strip(' =')}）")
    wl = [l for l in dde if l.startswith("wait ")]
    if wl:
        kv = _kv(wl[-1])
        text = (f"結果待ち: 最後の確認は {kv.get('sec', '?')} 秒（上限 {kv.get('limit', '?')} 秒）。"
                f"保存ファイル {_fmt_size(kv.get('file'))}")
        if "own_books" in kv:
            text += f"、裏の Excel のブック {kv.get('own_books')} 冊、開いている Excel の保存前ブック {kv.get('other_books', '?')} 冊"
        facts.append(text)
    for l in dde:
        if l.startswith("found workbook"):
            facts.append(f"Excel にブックが届いた: {l}")
        if l.startswith("output ok"):
            facts.append(f"結果の受け取り: できた（{_kv(l).get('via', '?').rstrip(':')}）")
        if l.startswith("output missing"):
            facts.append("結果の受け取り: できなかった（保存ファイルができていない）")
    # 保存の指示がすぐ返ったか（旧 VBA では保存に 15〜30 秒かかっていた = 問い合わせが動いていない疑い）
    t_conn = next((t for t, l in tl if l.startswith("connect ok")), None)
    save_ok = next(((t, l) for t, l in tl if l.startswith("cmd save ok")), None)
    if save_ok and not any(l.startswith("output ok") for l in dde):
        took = _kv(save_ok[1]).get("sec")
        quick = float(took) < 2 if took else (t_conn is not None and save_ok[0] - t_conn < 2)
        if quick:
            facts.append("保存の指示がすぐ（2 秒未満で）返ったのに結果が無い（旧 VBA では保存に 15〜30 秒）。"
                         "SymNavi が命令を受け流し、問い合わせが動いていない疑い")
    for e in events:
        if e.get("msg", "").startswith(("抽出の内訳", "比べる ", "API と比べる", "拡張 API")):
            facts.append(e["msg"])
    shown = [e["msg"] for e in events if "の画面が出ました" in e.get("msg", "") or "の画面が変わりました" in e.get("msg", "")]
    for m in shown[:12]:
        facts.append(m)
    if any("SymNavi の画面が" in m and "出ませんでした" in m for m in (e.get("msg", "") for e in events)):
        facts.append("SymNavi の画面が出ないまま命令を送った")
    for e in events:
        m = e.get("msg", "")
        if "[xls_to_tsv]" in m and ("error" in m.lower() or "失敗" in m):
            facts.append(f"xls の読込: {m.split('] ', 1)[-1]}")
        if (m.startswith("失敗したため") or m.startswith("残っていたツールの Excel を終了させました")
                or m.startswith("SymNavi の小窓を記録して OK を押しました") or m.startswith("SymNavi の起動画面が出ていたため")):
            facts.append(m)
    return facts


def item_facts(rec: Dict[str, Any], item: Dict[str, Any]) -> List[str]:
    facts: List[str] = []
    rf = item.get("rne_file") or {}
    if rf:
        if rf.get("exists"):
            facts.append(f"RNE: {item.get('rne_path')}（{_fmt_size(rf.get('size'))}、更新 {str(rf.get('modified', '')).replace('T', ' ')}）")
        elif rf.get("exists") is False:
            facts.append(f"RNE: {item.get('rne_path')} は無かった（{rf.get('error', '')}）")
        else:
            facts.append(f"RNE: {item.get('rne_path')} の確認に応答がなかった（{rf.get('error', '')}）")
    for ph in item.get("phases", []):
        mark = " ← ここで失敗" if ph.get("failed") else ""
        sec = ph.get("seconds")
        facts.append(f"段階 {phase_label(ph.get('name'))}: 開始 +{ph.get('t', 0):.0f} 秒、所要 "
                     f"{'?' if sec is None else f'{sec:.1f}'} 秒。最後の表示「{ph.get('last_text', '')}」{mark}")
    facts.extend(symnavi_facts(_events_for(rec, item)))
    env = rec.get("environment", {})
    pb, pa = env.get("processes_before") or {}, env.get("processes_after") or {}
    for name, n in pb.items():
        if name.lower() != "cscript.exe" and n:
            facts.append(f"実行前から {name} が {n} 個動いていた")
    for name, n in pa.items():
        before = pb.get(name, 0)
        if n > before:
            facts.append(f"実行後に {name} が {n - before} 個増えて残っていた（実行前 {before} → 実行後 {n}）")
    for when, key_p, key_v in (("実行前", "processes_before", "excel_with_window_before"),
                               ("実行後", "processes_after", "excel_with_window_after")):
        n_x = (env.get(key_p) or {}).get("EXCEL.EXE")
        vis = env.get(key_v)
        if n_x is not None and vis is not None and n_x > vis:
            facts.append(f"{when}: 画面の無い（見えない）Excel が {n_x - vis} 個あった（EXCEL.EXE {n_x} 個、画面のある Excel {vis} 個）。"
                         "以前のツールの Excel が残っている可能性")
    if env.get("work_free_mb") is not None and env["work_free_mb"] < 1024:
        facts.append(f"作業フォルダの空きが少ない: {env['work_free_mb']:,} MB")
    return facts


# ---------------- 変化と再発 ----------------
def _flat_settings(snap: Dict[str, Any]) -> Dict[str, Any]:
    out = {k: v for k, v in snap.items() if k != "rne_list"}
    for r in snap.get("rne_list", []) or []:
        out[f"rne_list[{r.get('output')}]"] = f"{r.get('rne')}（{'有効' if r.get('enabled') else '無効'}）"
    return out


def changes_since(rec: Dict[str, Any], item: Dict[str, Any], ok_rec: Dict[str, Any]) -> List[str]:
    out: List[str] = []
    ok_item = next((i for i in ok_rec.get("items", []) if i.get("output") == item.get("output")), {})
    for k in ("host", "user", "version", "build"):
        if rec.get(k) != ok_rec.get(k):
            label = {"host": "PC", "user": "利用者", "version": "ツールの版", "build": "ツールの中身（build）"}[k]
            out.append(f"{label}: {ok_rec.get(k)} → {rec.get(k)}")
    a, b = _flat_settings(ok_rec.get("settings", {})), _flat_settings(rec.get("settings", {}))
    for k in sorted(set(a) | set(b)):
        if a.get(k) != b.get(k):
            out.append(f"設定 {k}: {a.get(k, '（無し）')} → {b.get(k, '（無し）')}")
    ra, rb = ok_item.get("rne_file") or {}, item.get("rne_file") or {}
    if ra and rb and ra.get("modified") != rb.get("modified"):
        out.append(f"RNE ファイルが更新されていた: {ra.get('modified')} → {rb.get('modified')}"
                   f"（{_fmt_size(ra.get('size'))} → {_fmt_size(rb.get('size'))}）")
    pa = (ok_rec.get("environment") or {}).get("processes_before") or {}
    pb = (rec.get("environment") or {}).get("processes_before") or {}
    for name in sorted(set(pa) | set(pb)):
        if pa.get(name, 0) != pb.get(name, 0) and name.lower() != "cscript.exe":
            out.append(f"実行前の {name} の数: {pa.get(name, 0)} → {pb.get(name, 0)}")
    oa = {p.get("name"): p.get("seconds") for p in ok_item.get("phases", [])}
    for p in item.get("phases", []):
        prev = oa.get(p.get("name"))
        if prev and p.get("seconds") and p["seconds"] > prev * 1.5 + 5:
            out.append(f"{phase_label(p.get('name'))} の所要: 前回成功時 {prev:.0f} 秒 → 今回 {p['seconds']:.0f} 秒")
    return out


def recurrence(history: List[Dict[str, Any]], output: str, code: str, before: str,
               days: int = 30) -> Dict[str, Any]:
    """同じ出力・同じコードの失敗が直近 days 日に何回あったか（history は summary の一覧）。"""
    since = (datetime.fromisoformat(before) - timedelta(days=days)).isoformat(timespec="seconds") if before else ""
    same, ok_n, hosts = [], 0, set()
    for r in history:
        st = r.get("started") or ""
        if not st or st > before or st < since:
            continue
        for it in r.get("items", []):
            if it.get("output") != output:
                continue
            if it.get("code") == code and it.get("status") == "error":
                same.append(st)
                hosts.add(r.get("host"))
            elif it.get("status") == "ok":
                ok_n += 1
    same.sort()
    return {"days": days, "count": len(same), "first": same[0] if same else None, "ok_count": ok_n,
            "hosts": sorted(h for h in hosts if h)}


def last_ok(history: List[Dict[str, Any]], output: str, before: str) -> Optional[Dict[str, Any]]:
    for r in history:   # 新しい順
        if (r.get("started") or "") >= before:
            continue
        if any(i.get("output") == output and i.get("status") == "ok" for i in r.get("items", [])):
            return r
    return None


# ---------------- まとめ ----------------
def analyze(rec: Dict[str, Any], history: List[Dict[str, Any]],
            load: Callable[[str], Optional[Dict[str, Any]]]) -> Dict[str, Any]:
    """失敗した出力ごとに、なぜなぜの材料をまとめる。load(run_id) は前回成功時の記録の読み出し。"""
    started = rec.get("started") or ""
    failed = [i for i in rec.get("items", []) if i.get("status") in ("error", "cancelled")]
    codes = [((i.get("error") or {}).get("code") or ("CAN-001" if i.get("status") == "cancelled" else "UNK-000")) for i in failed]
    out = []
    for it, code in zip(failed, codes):
        e = it.get("error") or {}
        prev = last_ok(history, it.get("output", ""), started)
        prev_rec = load(prev["run_id"]) if prev else None
        a = {
            "output": it.get("output"), "code": code, "title": title_of(code),
            "phase": e.get("phase") or it.get("phase"), "phase_label": phase_label(e.get("phase") or it.get("phase")),
            "message": e.get("message") or ("利用者が中断しました" if it.get("status") == "cancelled" else ""),
            "chain": e.get("chain", []), "traceback": e.get("traceback", ""),
            "facts": item_facts(rec, it),
            "candidates": _candidates(code, e.get("phase") or it.get("phase")),
            "last_ok": ({"run_id": prev.get("run_id"), "started": prev.get("started"), "host": prev.get("host")}
                        if prev else None),
            "changes": changes_since(rec, it, prev_rec) if prev_rec else [],
            "recurrence": recurrence(history, it.get("output", ""), code, started),
            "tail": [f"+{ev.get('t', 0):.1f}s {ev.get('lv', '')} {ev.get('msg', '')}"
                     for ev in _events_for(rec, it)][-40:],
        }
        if len(set(codes)) == 1 and len(codes) > 1:
            a["common"] = f"この実行では {len(codes)} 本すべてが同じ {code} で失敗しています（RNE ごとの問題より、共通の原因を先に疑う）"
        out.append(a)
    for oe in rec.get("other_errors", []) or []:
        out.append({"output": oe.get("where"), "code": oe.get("code"), "title": title_of(oe.get("code", "UNK-000")),
                    "phase": "", "phase_label": "", "message": oe.get("message"), "chain": [], "traceback": "",
                    "facts": [], "candidates": (CATALOG.get(oe.get("code", "")) or CATALOG["UNK-000"])["candidates"],
                    "last_ok": None, "changes": [], "recurrence": {"count": 0, "days": 30, "ok_count": 0, "hosts": []},
                    "tail": []})
    return {"run_id": rec.get("run_id"), "result": rec.get("result"), "items": out}


RESULT_LABEL = {"ok": "成功", "partial": "一部失敗", "error": "失敗", "cancelled": "中断", "running": "実行中"}


def sheet_text(rec: Dict[str, Any], analysis: Dict[str, Any]) -> str:
    """なぜなぜ分析シート（Excel やメールに貼る用）。事実は記録から、なぜ 1〜5 と対策は人が書く。"""
    L: List[str] = []
    L.append(f"【なぜなぜ分析】RNE Converter 実行番号 {rec.get('run_id')}")
    L.append(f"発生日時　: {str(rec.get('started', '')).replace('T', ' ')} 〜 {str(rec.get('finished') or '').replace('T', ' ')}"
             f"（{rec.get('seconds')} 秒）")
    L.append(f"PC / 利用者: {rec.get('host')} / {rec.get('user')}　ツール v{rec.get('version')}（{rec.get('build') or '-'}）　起動元 {rec.get('trigger') or '-'}")
    L.append(f"結果　　　: {RESULT_LABEL.get(rec.get('result', ''), rec.get('result'))}（rc={rec.get('rc')}）")
    ok = [i for i in rec.get("items", []) if i.get("status") == "ok"]
    if ok:
        L.append("成功した出力: " + "、".join(f"{i.get('output')}（{i.get('rows')} 行）" for i in ok))
    for a in analysis.get("items", []):
        L.append("")
        L.append("━" * 30)
        L.append(f"■ 現象: {a.get('output')} — {a.get('title')}（{a.get('code')}）")
        if a.get("phase_label"):
            L.append(f"  発生箇所: {a['phase_label']}")
        L.append(f"  メッセージ: {a.get('message')}")
        if a.get("common"):
            L.append(f"  ※ {a['common']}")
        rc = a.get("recurrence") or {}
        if rc.get("count"):
            L.append(f"  再発: 直近 {rc.get('days')} 日で同じ失敗 {rc.get('count')} 回（初回 {str(rc.get('first', '')).replace('T', ' ')}、"
                     f"PC: {', '.join(rc.get('hosts', [])) or '-'}）。同じ期間の成功 {rc.get('ok_count')} 回")
        L.append("")
        L.append("  ▼ 事実（記録から）")
        for f in a.get("facts", []) or ["（記録なし）"]:
            L.append(f"   ・{f}")
        if a.get("last_ok"):
            lo = a["last_ok"]
            L.append(f"  ▼ 前回成功（{str(lo.get('started', '')).replace('T', ' ')}、{lo.get('host')}、{lo.get('run_id')}）からの変化")
            for c in a.get("changes", []) or ["（記録上の変化なし）"]:
                L.append(f"   ・{c}")
        else:
            L.append("  ▼ 前回成功: 記録の範囲には見つかりません")
        L.append("  ▼ 原因の候補（確かめ方）")
        for c in a.get("candidates", []):
            L.append(f"   □ {c['cause']}")
            L.append(f"      → {c['check']}")
        L.append("")
        L.append("  ▼ なぜなぜ（事実で確かめながら書く）")
        for n in range(1, 6):
            L.append(f"   なぜ{n}: ")
        L.append("   真因　: ")
        L.append("   対策（応急）: ")
        L.append("   対策（再発防止）: ")
        L.append("   確認者 / 日付: ")
    if not analysis.get("items"):
        L.append("")
        L.append("失敗はありません。")
    L.append("")
    L.append(f"詳細ログ: 実行番号 {rec.get('run_id')} の行（テキストログで検索）")
    return "\n".join(L)
