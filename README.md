# RNEConverter（Python 版）

SymNavi の RNE 問合せ結果を **SQLite (.sqlite3)** に変換して共有フォルダへ配布するツールです。
旧 Excel VBA 版（仕掛.accdb を作っていたもの）の置き換えです。解析結果は `docs/01_現行VBA解析.md` にあります。

- Python 標準ライブラリだけで動きます（sqlite3 / csv / logging / subprocess / tkinter）。
- Python 標準ライブラリでできない 2 点（SymNavi の DDE 操作、BIFF .xls の読取）だけ VBScript を `cscript.exe` で実行します。ACE OLEDB が必要なのはこの xls 読取だけです。
- SQLite への書込と共有フォルダへの配布は Python 直結です。

```
Python (標準ライブラリ)
  ├─ subprocess ── SymNavi.exe を起動 / 終了（PID で管理）
  ├─ ctypes ────── Windows の DDE（user32.dll の DDEML）── SymNavi に [Open][Save BIFF][Close]（Excel は使わない）
  ├─ subprocess ── cscript.exe ── app/extract/vbs/xls_to_tsv.vbs ── ADODB + ACE(Excel 8.0) ── 結果の xls → TSV
  │               （設定で「Excel 経由」にした時だけ symnavi_dde.vbs ── 見えない Excel ── DDE。旧 VBA と同じ方式）
  ├─ csv ───────── TSV を読む
  ├─ transform ─── 列型を推定（日時 TEXT / 先頭ゼロ TEXT / INTEGER / REAL）
  ├─ sqlite3 ───── ローカル work に <出力名>.sqlite3 を生成（1 トランザクション、_meta 付き）
  ├─ publisher ─── 共有フォルダへ tmp コピー → os.replace で差し替え（失敗時は世代ファイル + ポインタ）
  └─ logging ───── ログの保存先（設定で指定。既定 %LOCALAPPDATA%\RNEConverter\logs）にテキストログと実行記録
```

## フォルダ構成

```
RNEConverter/
├─ Start.vbs            通常起動（コンソール非表示、tkinter の進捗窓）
├─ start.bat            診断起動（コンソール表示、引数をそのまま渡す）
├─ start_app.py         Python 側の起動開始点
├─ app/
│  ├─ main.py           実行フロー
│  ├─ config.py         設定読込・検証
│  ├─ paths.py          %LOCALAPPDATA% 配置
│  ├─ locking.py        多重起動防止（ローカル / 共有）
│  ├─ backup.py         旧 Ms1 のバックアップ
│  ├─ progress.py       進捗表示（tkinter / コンソール）
│  ├─ extract/          SymNavi 抽出（symnavi.py + vbs/）
│  ├─ transform/        TSV 読取・型推定
│  └─ store/            SQLite 生成・配布・読取ヘルパー
├─ config/
│  ├─ settings.json     動作設定
│  ├─ rne_list.json     旧 Ms2（RNE ごとの出力定義）
│  ├─ backup_list.json  旧 Ms1（バックアップ定義）
│  └─ credentials.example.json
├─ rne/                 RNE ファイル置き場（git 管理外）
├─ tools/accdb_to_sqlite.py   既存 accdb → sqlite3 の移行・検証
├─ tests/               単体テスト（python -m unittest discover -s tests -t .）
└─ docs/                解析ドキュメント
```

ユーザー別ローカル領域 `%LOCALAPPDATA%\RNEConverter\` に runtime（ロック、last_run.json）、logs（ログの保存先の既定。保存先に届かない間の書き先）、work（一時 xls/tsv/sqlite3）、backup（配布した sqlite3 の控え）、config（credentials.json）を置きます。

## セットアップ

1. Python 3.8 以上を用意する（追加パッケージ不要）。
2. `rne/` に RNE ファイルを置き、`config/rne_list.json` の `rne` / `output` / `key_columns` を合わせる。
3. `config/settings.json` の `output.save_dir`（配布先の共有フォルダ）と `symnavi.*` を確認する。
   ACE OLEDB が 32bit の場合は `cscript.path` を `C:\Windows\SysWOW64\cscript.exe` にする。
4. SymNavi の ID / パスワードを登録する。どれか 1 つでよい。
   - `Start.vbs` で画面を開き「設定」タブ →「認証」に入力して「保存」
   - `start.bat` を実行すると、未登録ならその場で聞かれる（パスワードは画面に出ない）
   - `config/credentials.example.json` を `%LOCALAPPDATA%\RNEConverter\config\credentials.json` にコピーして値を入れる（環境変数 `RNE_SYMNAVI_ID` / `RNE_SYMNAVI_PASS` でも可）
5. `start.bat --check-config` で設定を検証する。

## 実行（ブラウザの画面）

- 通常: `Start.vbs` をダブルクリック → すぐに**起動の待機画面**が開き、段階（Python の起動 → アプリの読み込み → 設定の確認 → 画面の準備 → 接続の確認）と進み具合のバー、経過秒数が出る。準備ができたら自動で画面（`http://127.0.0.1:8741/`）に移る。起動できない時は理由とログの場所を表示する。
  - **実行タブ**: いまの設定の要約、実行前の確認（RNE が見つかるか、配布先に書けるか、認証が登録済みか）、実行・中断、全体と現在処理の進捗、RNE ごとの状態、前回の結果。
  - **履歴タブ**: 実行ごとの記録（全 PC 分を見られる）。失敗した実行を選ぶと、どの段階で止まったか・記録から分かる事実・前回成功時からの変化・再発の回数・原因の候補（確かめ方つき）が出る。「なぜなぜ分析シートをコピー」で Excel やメールに貼れる。詳しくは下の「エラーの後追い・なぜなぜ分析」。
  - **データ確認タブ**: 作ったファイル（SIKAHIKI / SIKALOT / SIKAODR）の中身を見る。どの列でも絞り込み、見出しを押すと並び替え（もう一度で逆順。数値は大きさの順、空欄は最後）。200 行ずつ前へ・次へ。配布先に届かない時は、この PC の控えを読む。見るだけで、ここからは直さない（実行のたびに作り直すため）。
  - **設定タブ**: 出力先（配布先フォルダ、CSV 併出力、空値の扱いなど）／参照先（RNE フォルダ、抽出方式、SymNavi.exe、サーバー名）／RNE 一覧（RNE ごとに RNE ファイルを指定。名前だけなら RNE フォルダの中、フルパスならその場所。「選ぶ…」でどのフォルダからでも選べ、各行に実際の場所と「見つかりました／見つかりません」が保存前に出る）／ログ（保存先フォルダ・保持日数・詳しく記録する）／認証（ID・パスワード）。フォルダとファイルは「選ぶ…」で選べる。パスワードは画面に表示しない。
  - **ログタブ**: 起動してからのログと、いま書いているログファイルの場所。
- 診断: `start.bat`（同じ画面を開き、コンソールにもログを出す）。`start.bat --run` で画面なしにすぐ実行、`--only SIKAHIKI` で 1 本だけ、`--check-config` で設定の検証だけ。
- 終了: 画面右上の「ツールを終了」、または `stop.bat`。画面から 30 分問い合わせが無く、実行もしていなければ自動で終わる（`settings.json` の `server.idle_exit_minutes`）。
- 終了コード（start.bat --run）: 0 成功 / 1 一部失敗 / 2 設定エラー / 3 多重起動。詳細は履歴タブ、またはログの保存先（既定 `%LOCALAPPDATA%\RNEConverter\logs\`）。

### 複数タブ・2 重起動・放置の扱い

| 場面 | 挙動 |
|---|---|
| Start.vbs を 2 回実行 | 新しいサーバーは立てず、動いている画面をブラウザで開く |
| 同じ画面をタブ 2 つ以上で開く | 実行状態はサーバーに 1 つ。どのタブも同じ進捗を表示する |
| 実行中に別のタブで「実行」 | 2 本目は始めない（409）。今の実行の進捗を見せる |
| 別のタブで中断 | どのタブからでも中断できる |
| 別のタブが設定を保存 | 未編集のタブは自動で読み直す。編集中のタブには知らせ、古いまま保存しようとしたら拒否する（上書きで消さない） |
| 実行中に設定を保存 | 保存できる。実行中の処理は開始時の設定のまま、次の実行から新しい設定 |
| タブを閉じる | 実行はサーバーで続く。開き直せば進捗が見える |
| ツールを終了・再起動 | 開いているタブは「切断」と出して再接続を試み、再起動後は自動で読み直す（未保存の変更がある時は知らせる） |
| 長時間放置 | 接続を持ち続けない（実行のたびに開閉）。問い合わせが無ければ自動終了 |
| 安全 | 127.0.0.1 のみで待ち受け、起動ごとのトークンが無い操作は拒否する |

### 実行が「SymNavi の結果を待っています」で止まって見える時

SymNavi とのやり取り（DDE）は、既定では **Excel を使わず** Windows の DDE を直接呼びます（設定 → 参照先 → 詳細 →「SymNavi との連携方式」）。命令（開く・保存・閉じる）ごとに、SymNavi が処理したか・「忙しい」と返したか・処理しなかったかをログに残します。SymNavi は起動直後（「Navigator クライアント」の小窓が出ている間）は命令を断るので、「忙しい」「処理しない」と返された時は、起動待ち秒数（設定 → 参照先 → 詳細）まで 1 秒おきに送り直します。SymNavi の小窓に出ている文字（ラベル・ボタン）もログに残します。SymNavi の「起動画面」（新規 / 開く / キャンセル）が出ていた時は、自動で「キャンセル」を押します（SymNavi のオプション → 画面タブ →「起動画面 表示する」をオフにすると出なくなります）。SymNavi は普通に閉じます（強制終了するとサーバに接続が残り、しばらく次のログインができないことがあるため）。SymNavi 本体の調査結果は `docs/02_Navigator調査.md` にあります。保存は既定で **タブ区切りテキスト**（`%LOCALAPPDATA%\RNEConverter\work\<出力名>.txt`）で頼み、できて大きさが落ち着くまで待ってから Python で読みます（xls も ACE も使いません。設定 → 参照先 → 詳細 →「SymNavi の保存形式」で CSV / Excel 97-2003 も選べます）。SymNavi が「OK」だけの小窓（例:「集計値を…に保存できませんでした」）を出したら、文言を記録して OK を押します。直接の方式で保存できなかった時は、**旧 VBA と同じ Excel 経由に自動で切り替えて**やり直します（設定の変更は不要。この実行の残りの RNE も Excel 経由）。

「Excel 経由」（旧 VBA と同じ）にした時は、見えない Excel を 1 つ起動して命令を送り、毎秒「xls ファイル」「ツールの Excel に届いたブック」「開いている Excel に届いた保存前の Page1 ブック」を確かめます。

画面には経過秒数と上限（既定 120 秒。旧 VBA は SIKALOT でも 15〜30 秒ほど）が出ます。35 秒を過ぎると確認を促す文が出ます。

SymNavi を起動したあと、ツールは **SymNavi の画面が出るまで（最大 15 秒）待ってから** 命令を送ります（起動・ログインの途中で命令を送って受け流されるのを避けるため）。実行中は SymNavi と Excel の画面（題名）を見張ってログに残し、SymNavi か Excel が小窓（確認・エラー・入力）を出したら、進捗の欄にその題名を出します。中断・時間切れの時は、ツールが使った見えない Excel も必ず終了させます。上限まで届かなければ、その RNE を失敗にして次へ進みます。止まって見える時は、次を確かめてください。

- タスクバーの SymNavi に、確認やエラーの画面が出ていないか（SymNavi は旧 VBA と同じく最小化で起動します）
- 時間のかかる RNE なら、設定 → 参照先 → 詳細 の「保存完了待ち秒数」を増やす
- 履歴タブの「事実」に「開く・保存の指示が接続から 0 秒で返った」と出ていたら、SymNavi が命令を受け流しています（旧 VBA では保存に 15〜30 秒かかっていた）。「SymNavi の画面が出ました」の行で、SymNavi がどんな画面を出していたかを確かめてください
- 「画面の無い（見えない）Excel が N 個あった」と出ていたら、実行タブの「実行前の確認」にある「見えない Excel を終了」を押してから実行し直してください（以前の Excel 経由の実行で残ったもの）
- ログタブの `wait sec=… file=… own_books=… other_books=…` の行。`file` がファイルの大きさ（-1 は無い）、`own_books` / `other_books` が見えているブックの数です

## エラーの後追い・なぜなぜ分析

失敗した時に「何が起きたか」を人の記憶に頼らず追えるよう、次を残します。置き場所は **設定タブ →「ログ」→ ログの保存先フォルダ**（`settings.json` の `log.dir`。既定 `{LOCALAPPDATA}/logs`）。

```
<ログの保存先>\
├─ rneconverter_<PC名>_<YYYYMMDD>.log   テキストログ。各行に [実行番号]（例 20261001-091503-PC123）
├─ runs\<YYYYMM>\<実行番号>.json        実行記録（履歴タブで見るもの）
└─ runs\index_<PC名>.jsonl               実行記録の一覧（1 実行 1 行）
%LOCALAPPDATA%\RNEConverter\logs\crash.log   Python ごと落ちた時の手がかり（faulthandler）
```

- **保存先を共有フォルダにすると、全 PC の履歴を 1 か所で見られる**。ファイル名に PC 名が入るので混ざらない。古いものは各 PC が自分の分だけ消す（保持日数）。
- 保存先が届かない時は、処理を止めずにこの PC（`%LOCALAPPDATA%\RNEConverter\logs`）へ書き、60 秒ごとに戻れるか試す。切り替えた時刻と場所は両方のログに書く。履歴タブは両方を合わせて表示する。
- 書込は専用スレッドで行うので、共有フォルダが遅くても画面や処理は待たされない。
- 「詳しく記録する」をオンにすると DEBUG 行もファイルに出る（調べる時だけ）。

実行記録に残すもの（なぜなぜの「事実」）:

| 項目 | 内容 |
|---|---|
| いつ・どこで・誰が | 実行番号、開始・終了・所要、PC 名、利用者、ツールの版、起動元（画面 / start.bat） |
| 設定の控え | 配布先・RNE フォルダ・SymNavi の設定・待ち秒数・RNE 一覧など（**パスワードと ID は残さない**） |
| 環境 | OS、Python（32/64bit）、作業フォルダの空き、**実行前後の EXCEL.EXE / SymNavi.exe / cscript.exe の数**（残ったプロセスは定番の原因） |
| RNE ごと | RNE ファイルの場所・大きさ・更新日時、段階（抽出 → 変換 → 生成 → 配布）ごとの開始と所要秒、最後に出ていた表示、行数・列数 |
| 失敗 | エラーコード、失敗した段階、メッセージ、原因の連鎖、トレースバック |
| ログ行 | その実行中のログ（SymNavi 連携の `connect` / `cmd` / `wait` 行を含む） |

設定を画面から保存すると、**変わった項目（前 → 後）をログに書く**（パスワードは「変更」とだけ）。配布した `.sqlite3` の `_meta` にも `run_id` を入れるので、ファイルからどの実行で作られたかを辿れる。

履歴タブの分析（表示のたびに記録から作る）:

- **事実**: SymNavi に接続できたか（何秒）、RNE を開けたか、結果待ちが何秒で、ファイル・ブックが届いていたか、残っていたプロセスなど
- **前回成功時からの変化**: 同じ出力が最後に成功した実行と比べ、設定・版・PC・利用者・RNE ファイルの更新・プロセス数・段階の所要時間の違いを出す
- **再発**: 直近 30 日に同じ出力・同じエラーコードが何回あったか（どの PC で）
- **共通原因の示唆**: 全部の RNE が同じコードで失敗していたら、RNE ごとの問題より共通の原因（ログイン・ネットワーク）を先に疑うよう示す
- **原因の候補**: エラーコードごとのよくある原因と確かめ方（答えではない。事実で 1 つずつ消す）
- **なぜなぜ分析シートをコピー**: 上の事実を埋め、なぜ1〜5・真因・対策（応急 / 再発防止）・確認者の欄を空けたテキスト

エラーコード:

| コード | 意味 | コード | 意味 |
|---|---|---|---|
| RNE-001 | RNE ファイルが見つからない | XLS-001 | SymNavi の結果（xls）を読めない（ACE・シート名） |
| SYM-001 | SymNavi.exe が見つからない | TSV-001 / 002 | データの形が想定と違う / 検証用 TSV が無い |
| SYM-002 | SymNavi に接続できない（ログイン・起動） | DB-001 | SQLite を作れない |
| SYM-003 | SymNavi が RNE を開けない | PUB-001 / 002 | 配布先に届かない / 置き換えられない |
| SYM-004 | SymNavi の結果が届かない（時間切れ） | LCK-001 / 002 | この PC で実行が重なった / 別 PC が配布中 |
| SYM-005 | SymNavi 連携が時間切れ（cscript） | CAN-001 | 利用者が中断 |
| SYM-099 | その他の抽出の失敗 | CFG / ENV / BAK / UNK | 設定 / 環境 / バックアップ / 想定外 |

ログをテキストで追う時は、実行番号で検索すると 1 回分の行だけが拾える（例: `findstr "20261001-091503-PC123" rneconverter_PC123_20261001.log`）。

## 出力

配布先に `<output>.sqlite3` ができます。テーブル名は `仕掛`（`rne_list.json` の `table_name` で変更可）。
`_meta` テーブルに生成時刻・元 RNE・行数・列型を記録します。読む側は `app/store/reader.py` の `read_all` / `read_meta` を参照してください（読み取り専用で開き、すぐ閉じる）。

### 読む側のツール別の注意

| 読む側 | SQLite の読み方 |
|---|---|
| Python | 標準の `sqlite3`。`app/store/reader.py` をそのまま使える |
| Excel / VBA / Access | ACE では SQLite を読めない。SQLite ODBC ドライバを入れるか、設定タブの「CSV も一緒に配布する」を有効にして `<出力名>.csv`（既定 cp932）を読む |
| Power Query / BI ツール | ODBC ドライバ経由、または CSV |
| 他の Python ツール | `sqlite3` で直接。`_meta.generated_at` で鮮度を確認 |

CSV 併出力は SQLite と同じ値（同じ行・同じ列順）を、同じ差し替え方式で `<出力名>.csv` として置きます。

## python-web-tools（梱包資材総合ツール）との整合

梱包資材総合ツールは仕掛台帳を **sqlite3 のまま**読みます（`packaging_tool/config.py` の `LOT_DB_FILES`、`import_specs.py` の `LOT_IMPORT_SPECS`）。本ツールの既定値はそれに合わせてあります。

| 梱包資材総合ツールが期待するもの | 本ツールの出力 |
|---|---|
| ファイル名 `SIKALOT.sqlite3` / `SIKAHIKI.sqlite3` / `SIKAODR.sqlite3`（NOW なし） | `config/rne_list.json` の `output` を SIKALOT / SIKAHIKI / SIKAODR にしてある |
| 置き場所 `\\nlmsrvngy03\Read\【New】仕掛\台帳`（設定画面で変更可） | `output.save_dir` の既定値と同じ |
| テーブル名「仕掛」 | 同じ |
| 列名は RNE のまま（`ﾛｯﾄ番号`、`ｵｰﾀﾞｰ板厚`、`品質ｸﾞﾚｰﾄﾞ_表面処理` など半角カナ） | Page1 の 1 行目をそのまま列名にするので同じ |
| 型は向こうで変換（to_text / to_real / to_int）。引当番号は文字列扱い | TEXT / INTEGER / REAL のどれでも読める。引当番号は先頭ゼロ保持のため TEXT |
| 文字は UTF-8（CP932 も自動判定するが UTF-8 が本来） | UTF-8 |
| WAL 不可（共有フォルダで開けない） | journal_mode=DELETE。WAL は設定検証で拒否 |
| 読むときは手元に写してすぐ閉じる。上流が差し替えられずに `.pending_` が溜まる問題を避ける | 完成後に `os.replace` で差し替え。開かれていた場合だけ世代ファイルに逃がす |
| 仕掛ロットに `BOX最終実績_設備名/板厚/板幅/板丈/枚本数` の列がある前提（2026-09-24 以降の RNE） | RNE が出す列をそのまま通す。受領した SIKALOTNOW.accdb は旧形式で、この列が無い。新しい RNE を使うこと |

CSV は梱包資材総合ツールでは使いません（sqlite3 だけを探す）。CSV は Excel / VBA など SQLite を読めないツール向けです。

## 既存 accdb からの移行・検証

```
python tools\accdb_to_sqlite.py --accdb \\srv\share\SIKAHIKINOW.accdb --out SIKAHIKINOW.sqlite3 --key 引当番号
```

## 長時間放置・2重起動・複数起動の扱い

| 場面 | 挙動 |
|---|---|
| 画面を開いたまま長時間放置 | DB 接続や共有フォルダのハンドルは持たない（実行のたびに開いて閉じる）。実行ボタンを押した時点で設定と認証情報を読み直す。ログは日付が変わると当日のファイルに切り替わる（保持日数は設定。既定 90 日）。ログファイルも開きっぱなしにしない。ログ欄は 2,000 行で古い行を捨てる |
| 実行中に窓を閉じる | 「中断して閉じますか」を確認し、はいなら SymNavi と cscript を終了させてから閉じる。配布済みのファイルは残る。次の RNE には進まない |
| Start.vbs を 2 回実行（窓の 2 重起動） | 2 つ目は「すでに画面が開いています」と案内して終了（`gui.lock`） |
| 同じ PC で実行が重なる（画面 + start.bat など） | 2 つ目の実行は「同じアプリが既に実行中です」で止まる（`app.lock`、PID の生死で残骸を回収） |
| 別 PC から同じ共有フォルダへ同時に配布 | 共有フォルダの `.rneconverter.lock` で排他。相手が異常終了して残った場合は 120 分で回収 |
| 異常終了でロックが残った | ローカルは PID が死んでいれば回収、共有は経過時間で回収 |
| ブラウザ | 本ツールはブラウザを使わない。該当なし |

## 画面のテスト（手動）

`tests/manual/` に、仮想ディスプレイ（Linux は `xvfb-run -a`）または実機で動かす画面のチェックがあります。

- `gui_smoke_check.py`: 設定タブの保存 → JSON 反映、実行タブの実行 → sqlite3 / csv の配布、窓の 2 重起動ロック
- `gui_tabs_check.py`: 旧画面（tkinter、`--gui`）で、実行中に設定タブへ切り替えて保存・再実行ボタン連打・再読込をしても進捗と完了通知が届くことを確認

ブラウザ画面の試験:

- `tests/test_web.py`（単体テストに含まれる）: サーバーを立てて API を 2 つのクライアント（= 2 タブ）から叩く。実行の重複拒否、設定の競合、中断、2 重起動、終了、自動終了、トークンと Host の確認。
- `tests/browser/two_tabs.js`: 実際の Chromium でタブを 2 つ開いて操作する（Node.js と playwright が必要。ツール本体には不要）。

```
python tests\browser\prepare.py C:\temp\rne_webtest
node tests\browser\two_tabs.js C:\temp\rne_webtest
```

## 設計上の判断（確認事項への対応）

| 確認事項 | 対応 |
|---|---|
| DB 接続方式 | Python 標準 `sqlite3` に直結。ACE / ADO は xls 読取と accdb 移行だけ |
| SQL 方言・データ型 | 実値から TEXT / INTEGER / REAL を推定。日時は ISO 文字列のまま、先頭ゼロは TEXT。`type_overrides` で強制可 |
| 複数 PC からの共有アクセス | 書くのはコンバータ 1 台だけ（案A）。読む側は読み取り専用 |
| 書き込み競合 | 生成はローカルで行い、完成後に共有フォルダへ差し替え。共有フォルダ上で書き足さない |
| Access 特有の処理 | ADOX / Recordset / laccdb は廃止 |
| 長時間放置・接続保持 | バッチは処理ごとに接続を開閉して終了する。常駐しない |
| 古いデータ | `_meta.generated_at` で鮮度が分かる。配布は必ず完成品 |
| セッション・ブラウザ | 該当なし（ブラウザを使わない） |
| メモリ・ハンドル・ロック | with / finally で必ず閉じる。cscript は timeout 付き。SymNavi は PID で終了 |
| 日付変更・マスタ更新 | 設定は実行ごとに読む。一時ファイル名は時刻 + PID |
| SQLite のロック / database is locked | 書込は 1 プロセス・1 トランザクション。読む側は `reader.with_retry` で待って再試行 |
| 同時更新によるデータ消失 | 同時更新が存在しない構成（単一ライター） |
| 書込待ち・リトライ | 差し替えは `replace_retries` 回、失敗時は世代ファイル + `.current.json` |
| 読取中に別 PC が書く | 差し替え方式なので読む側は常に完成ファイルを見る。開いたままにしないこと |
| 共有フォルダ上の SQLite の妥当性 | 単一ライター + 読み取り専用なら実用可。WAL は設定で拒否 |
