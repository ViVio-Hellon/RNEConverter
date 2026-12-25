# Rust 全面移行（Python → Rust）

目的: Python を使わず、**RNEConverter.exe 1 つ**（Rust）で動くようにする。Python が入っていない PC でも動く。
機能・画面・業務の規則・データの形は変えない。

## 1. 今の作りの調査（移行前）

- Python の画面サーバーは **Flask ではなく**標準ライブラリの `http.server`。追加ライブラリは 1 つも使っていない（依存は標準ライブラリだけ）。
- Python 本体は約 9,000 行（`app/`）+ 試験約 3,000 行。画面（JS / HTML / CSS）約 1,300 行はどの言語にも依存しない。
- デスクトップ版の外枠だけは既に Rust（Tauri）で、中で Python を子として動かしている。

### 1-1. Python が使っている標準ライブラリと、Rust での置き換え

| 使い道 | Python | Rust |
|---|---|---|
| 画面サーバー | `http.server` | **Axum**（tokio） |
| 窓 | Tauri + Python の子プロセス | Tauri（処理も同じプロセス。子プロセスなし） |
| 旧画面・進捗の小窓 | `tkinter` | Tauri の窓 |
| SQLite | `sqlite3` | `rusqlite`（SQLite 本体を exe に組み込む） |
| JSON・設定 | `json` / dataclass | `serde_json`（項目の順番を保つ） |
| CSV・cp932 | `csv` / `cp932` | 自前の書き出し + `encoding_rs`（Python の cp932 との差は表で補う） |
| Parquet | 自前（`gzip` / `struct`） | 同じ書き方を移植（`flate2`） |
| xls（BIFF8） | 自前（`struct`） | 同じ読み方を移植 |
| DDE・窓の見張り・クリップボード | `ctypes` | `windows-sys` |
| 子プロセス・スレッド・ログ | `subprocess` / `threading` / `logging` | 標準ライブラリ + `log` |
| ブラウザを開く | `webbrowser` | `ShellExecuteW` |
| ロック | `msvcrt` / `fcntl` | `File::try_lock` |

### 1-2. 機能の一覧（どれも残す）

| # | 機能 | 移行前 | 移行後 |
|---|---|---|---|
| 1 | 設定の読み書き（既定値 + 利用者の差分）、検証、認証 | `config.py` `config_store.py` | `config.rs` `config_store.rs` |
| 2 | データの場所、以前の場所からの写し | `paths.py` | `paths.rs` |
| 3 | 拡張 API（32bit PowerShell + SymNaviA.dll） | `naviapi.py` `navi_api.ps1` | `extract/naviapi.rs`（ps1 はそのまま） |
| 4 | DDE（直接）で開く・保存・コピー、送り直し、続けて使う | `symnavi.py` `dde.py` | `extract/symnavi.rs` `extract/dde.rs` |
| 5 | Excel 経由（予備）・ACE で xls を読む（予備）・accdb の移行 | `*.vbs` + cscript | VBScript はそのまま、起動側が Rust |
| 6 | クリップボードで受け取る・比べる・拡張 API と比べる | `clipboard.py` `symnavi.py` | `extract/clipboard.rs` ほか |
| 7 | 小窓の見張り・起動画面のキャンセル・最小化・見えない Excel | `winwatch.py` | `extract/winwatch.rs` |
| 8 | xls / テキスト → TSV、列名の重複、型の判定、値の変換 | `xls_reader.py` `tsv_reader.py` `typing_rules.py` | `transform/*.rs` |
| 9 | SQLite・CSV・Parquet の生成と Parquet の照合 | `store/*.py` | `store/*.rs` |
| 10 | 差し替え配布（再試行・世代・`.current.json`）、共有ロック、この PC の控え | `publisher.py` `locking.py` | `store/publisher.rs` `locking.rs` |
| 11 | バックアップ（旧 Ms1） | `backup.py` | `backup.rs` |
| 12 | 実行の流れ（取り出しは 1 本ずつ、生成は並行、中断） | `main.py` | `job.rs` |
| 13 | ログ（共有に書けない時はこの PC へ、60 秒ごとに戻る）、保持日数 | `logsetup.py` | `logsetup.rs` |
| 14 | 実行記録・履歴・なぜなぜ分析 | `runlog.py` `diagnose.py` | `runlog.rs` `diagnose.rs` |
| 15 | 画面の API 17 本、トークン・Host の確認、データ確認、フォルダ選択 | `web/*.py` | `web/*.rs` |
| 16 | 多重起動・古い版の入れ替え・応答しない画面の片付け・自動終了・スリープ復帰 | `server.py` | `web/serve.rs` |
| 17 | ブラウザ版とデスクトップ版の排他、stop.bat | `instance.py` | `instance.rs` |
| 18 | 待機画面の進み具合 | `bootstate.py` | `bootstate.rs` |
| 19 | 旧画面（`--gui`）・進捗だけの小窓（`--ui`） | `gui.py` `progress.py` | Tauri の窓 |
| 20 | コマンド: `--web --no-browser --stop --run --only --extract-mode --check-config` | `main.py` | 同じ名前で exe に付ける |
| 21 | accdb / TSV → sqlite3 の移行ツール | `tools/accdb_to_sqlite.py` | `RNEConverter.exe --to-sqlite …` |
| 22 | 読む側のヘルパー（読み取り専用・再試行） | `store/reader.py` | `store/reader.rs`。他の Python ツールは標準の `sqlite3` で今までどおり読める |

### 1-3. 変えないデータ

- 配布する `.sqlite3`（表・列の型・`_meta`・索引）、`.csv`、`.parquet`、`.current.json`
- `%USERPROFILE%\RNEConverter`（設定・認証・ログ・実行記録・控え）。**移さない・作り直さない。そのまま読み書きする**
- ロックのファイル（`app.lock` `web.lock` `instance.lock` `.rneconverter.lock`）。まだ Python 版の PC とも取り合える
- 設定の値（`symnavi.dde_client` の `"python"` は「直接」の意味で、既に保存された設定のためにそのまま受け付ける）

## 2. 設計

```
RNEConverter.exe（Rust。Python 不要）
 ├─ src-tauri/          入口・コマンド・窓（Tauri）・ブラウザ版（Axum）
 └─ core/               処理のすべて（窓にも通信にも依存しない）
     ├─ web::handle(Request) -> Response      画面からの要求 1 件に答える。窓もブラウザ版も同じこれを呼ぶ
     ├─ job                                   実行の流れ
     ├─ extract / transform / store           取り出し・変換・保存
     ├─ logsetup / runlog / diagnose          ログ・記録・分析
     └─ assets/  画面（HTML・CSS・JS）・ps1・vbs   exe に組み込む
```

- **窓（既定）**: `app://localhost` の要求を同じプロセスの `handle` に渡す。**ポートも子プロセスも使わない**。
- **ブラウザ版（`--web`。Start.vbs / start.bat）**: Axum が 127.0.0.1 で受けて同じ `handle` に渡す。WebView2 が無い PC でも動く。
- vbs は cscript がファイルとして読むので、使う時に `<データの場所>\runtime\scripts` へ書き出す。
- 32bit の `SymNaviA.dll` は 64bit の exe から読めないため、Windows 標準の 32bit PowerShell を今までどおり仲介に使う。
- C ランタイム・SQLite は exe に組み込む（PC に何も入れなくてよい）。

### 2-1. 変わること（機能ではなく、Python に由来する部分）

| 項目 | 変わる理由 |
|---|---|
| `config\python_path.txt`・`RNE_CONVERTER_PYTHON`・`--bridge` | Python を起動しないので使わない（ファイルが残っていても無視） |
| 「Microsoft Store 版 Python」の確認 | Python が無いので起きない |
| 履歴の「環境」の Python 欄 | 「実行ファイル」になる。以前の記録は今までどおり Python を表示 |
| `--gui`（tkinter の旧画面） | デスクトップ版の窓を開く。旧画面にあった「ログフォルダを開く」は窓の画面に付ける |
| `--ui`（進捗だけの tkinter の小窓） | 同じ内容の小窓を Tauri で出す。窓を出せない PC ではコンソール表示（今までと同じ） |
| クラッシュの記録 | faulthandler の代わりに、panic と Windows の例外を同じファイル名で残す |

## 3. 確かめ方

1. **比べる**: 移行前の Python に同じ入力を与えた結果を `core/tests/golden/` に残し、Rust の結果と突き合わせる
   （型の判定・数の書き方・cp932・xls・TSV・SQLite・CSV・Parquet・設定・API の応答・なぜなぜシート）。
2. **試験の移植**: Python の試験を 1 つずつ Rust に移す。対応は「4. 試験の対応」に残す。
3. **画面の試験**: Playwright の試験 6 本を exe に対して流す。
4. **Windows の部品**: 偽の SymNavi（DDE に答える exe）・偽の SymNaviA.dll（32bit）・本物の窓とクリップボードで、GitHub Actions の Windows 上で通しで動かす。
5. **Python の無い Windows**: Python の入っていない Windows コンテナで exe を動かす。

