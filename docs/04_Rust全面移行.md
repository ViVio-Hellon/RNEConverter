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
| 16 | 多重起動・古い版の入れ替え・応答しない画面の片付け・自動終了・スリープ復帰 | `server.py` | `web/mod.rs`、`src-tauri/src/browser.rs` |
| 17 | ブラウザ版とデスクトップ版の排他、stop.bat | `instance.py` | `instance.rs` |
| 18 | 待機画面の進み具合 | `bootstate.py` | 1.1.0 からは exe が自分で返す（`web/mod.rs` の `/api/health`・`assets/web/loading.html`） |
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
- **ブラウザ版（`--browser`・`--web`。Start.vbs / start.bat）**: Axum が 127.0.0.1 で受けて同じ `handle` に渡す。WebView2 が無い PC でも動く。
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


ほかに直したこと（移行中に見つけた、移行前からの不具合）:

- 別の起動で同じ秒に 2 回実行すると、実行番号が重なって前の記録を上書きしていた → 番号を進める
- 「選ぶ…」で続けて別の場所を開くと、遅い共有フォルダから後で届いた前の一覧が表示を上書きすることがあった → 後の操作を優先
- 応答しない前回の画面が残っている時、Windows では起動し直すまで約 27 秒待っていた → 10 秒まで
- ブラウザ版を新しい版に入れ替えた後、窓との排他のロックを取り直していなかった → 取り直す

Parquet は中身・型・付けた情報が同じで、圧縮後のバイト列だけが違う（圧縮の実装が違うため）。版は 1.0.0 になる。

## 3. 確かめ方

| 確かめ | 中身 | 場所 |
|---|---|---|
| 移行前の出力との突き合わせ | いろいろな値を並べた表 10 個と xls 12 個について、Python 版が出した結果と比べる（型・値・CSV のバイト列・Parquet の中身・列名・cp932 の全文字） | `core/tests/golden.rs`・`core/src/cp932.rs`。CI で毎回 |
| 両方を動かして比べる | Python 版と Rust 版を同じ設定で動かし、コマンド 6 通り・できたファイル・実行記録・画面の API・設定の保存・画面のログを比べた。加えて、でたらめな表 56 個と xls 72 個 | 移行時に 1 回（Python を消す前） |
| 部品の試験 | 下の表 | `cargo test --workspace` |
| 画面 | 実際の Chromium で 7 本 | `tests/browser/` |
| 窓・起動用のファイル | exe を起動。窓・小窓・ポート不使用・排他・Start.vbs・start.bat・stop.bat・終了コード | `tests/desktop_smoke.js` |
| SymNavi との連携 | 偽の SymNavi（DDE）と偽の SymNaviA.dll（32bit）。窓の見張り・クリップボード・32bit PowerShell は本物 | `tests/windows/e2e.js` |
| Python の無い Windows | Windows Server Core のコンテナで、変換・ブラウザ版・終了まで | `tests/windows/no_python.ps1` |

「両方を動かして比べる」で残った違いは、意図したもの（版の番号、環境の欄、「ログのフォルダを開く」ボタン）と、
生成を並べて走らせるために毎回変わる進み具合の行の順番だけ。壊れた xls は、どちらも失敗にする（文言だけ違う）。

## 4. 試験の対応

移行前の Python の試験を、どこへ移したか。

| 移行前 | 内容 | 移行後 |
|---|---|---|
| `test_bridge.py` 1〜3 | ソケットを使わず画面・実行・終了が通る、窓を閉じたら子が終わる | 子プロセスが無くなった。`desktop_smoke.js`（ポート不使用・何も残らない）、`web/tests.rs`（窓の宛先だけを受ける） |
| `test_bridge.py` 4〜8 | stop.bat、排他のロック、同時に動かない | `instance.rs`、`browser_tests.rs`、`desktop_smoke.js` |
| `test_browse.py` | 並び替え・絞り込み・ページ送り | `store/browse.rs` |
| `test_config_store.py` | 設定・RNE 一覧・認証の読み書き、未登録の案内 | `config_store.rs`、終了コードは `main.rs`・`desktop_smoke.js` |
| `test_locking_reuse.py` | 番号の使い回し、応答しない画面の片付け | `locking.rs`、`browser_tests.rs` |
| `test_logging.py` ファイル | 日付ごとのログ、届かない時の退避と復帰、詰まっても待たない、保持日数、ほかのツールに触らない、場所の決まり | `logsetup.rs` |
| `test_logging.py` 記録 | 記録と索引、以前の置き方、想定外のエラー、中断、退避、片付け | `job_tests.rs`、`runlog.rs` |
| `test_logging.py` 分析 | 事実・変化・再発・分類・シート | `diagnose.rs` |
| `test_logging.py` 画面の見張り | 起動画面のキャンセル、ID とパスワードの伏せ字 | `extract/symnavi_tests.rs`、`windows/e2e.js` |
| `test_main_flow.py` | 失敗しても続ける、選んだ形式だけ、照合、並行、進み具合 | `job_tests.rs`、`progress.rs` |
| `test_naviapi.py` | 環境変数で渡す、止まったら終わらせる、比べる | `extract/naviapi.rs`、`windows/e2e.js` |
| `test_parquet.py` | 型・空欄・型違いの値・どの値の違いも見つける・壊れたファイル | `store/parquet_check.rs`、`golden.rs` |
| `test_robustness.py` | UNC、ロック、遅い共有、待機画面、以前の場所からの写し | `store/reader.rs`、`locking.rs`、`web/checks.rs`、`tests/browser/boot_and_rne.js`、`paths.rs` |
| `test_store.py` | 生成・配布・世代ファイル・列名の重複 | `store/publisher.rs`、`transform/tsv_reader.rs`、`job_tests.rs`。「整数に入りきらない値」は型で防いだため起きない |
| `test_symnavi.py` | DDE の流れ 40 本（送り直し・小窓・続けて使う・クリップボード・拡張 API） | `extract/symnavi_tests.rs`、`transform/xls_reader.rs`、`transform/text.rs`。Store 版 Python の確認だけは対象が無くなった |
| `test_typing_rules.py` | 型の判定 | `transform/typing_rules.rs`、`golden.rs` |
| `test_web.py` | 複数タブ、設定の競合、履歴、終了、入れ替え、プロキシ | `web/tests.rs`、`browser_tests.rs` |
| `tests/manual/gui_*.py` | tkinter の旧画面 | 旧画面は窓に置き換え。同じ操作は `tests/browser/` と `desktop_smoke.js` |
| `tests/browser/*.js` | 画面 6 本 | そのまま（起動する相手を exe に変更） |
