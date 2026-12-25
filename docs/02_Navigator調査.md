# SymNavi（Interstage Navigator クライアント）の調査

> これは当時の記録です。文中の `app/…` は、今は `core/src/…` にあります（`04_Rust全面移行.md`）。

`C:\NAVICL\bin` 一式（利用者提供の bin.zip）を読んで分かったこと。製品のファイル（exe・dll・ヘルプ）はリポジトリに入れていない。

## 1. 正体

| 項目 | 内容 |
|---|---|
| 製品 | 富士通 Interstage Navigator クライアント V9.4.0（`navigator.rc`、`SymNavi.ver` は V7.0L10 の名残） |
| 種類 | クライアント／サーバ型の OLAP（集計・問い合わせ）ツール。RNE は「問い合わせファイル」 |
| SymNavi.exe | 情報活用クライアント本体。MFC 製、**ANSI（Shift-JIS）アプリ**。DDE は `DdeInitializeA` 系を使っている |
| 扱える文字 | Shift-JIS の範囲のみ（README 7）。ファイルのパスに環境依存文字があると開けない |
| サーバ | Navigator Server（`NlmFaNgyNavd`）。クライアントを 6 分おきに生存確認し、2 回応答が無いと切断扱い（README 4） |

## 2. DDE の正式な使い方（富士通の Excel / Word 連携ファイルのマクロ）

`SymNavi.xla`（Excel アドイン）と `SymNavi.dot`（Word テンプレート）のマクロが、メーカー自身の使い方の見本。

```
Shell "SymNavi.exe -d"
Channel = DDEInitiate("SymNavi", "Macro")
DDEExecute Channel, "[Open(""<RNE>"")]"
DDEExecute Channel, "[Save(""<保存先.xls>"", ""BIFF"")]"
Workbooks.Open <保存先.xls>          ← Save の直後にファイルを開いている = Save は完了してから返る前提
DDEExecute Channel, "[Close()]"
DDETerminate Channel
```

- 受け付ける命令は SymNavi.exe の文字列から `[open(…)]` `[open()]` `[new()]` `[save(…)]` `[copy()]` `[close()]`。
- `[Save("パス","形式")]` の形式は `XLSX` `HTML` `WJ2` `WK3` `BIFF5` `BIFF` `SYLK` `CSV` `STXT` `FTXT` `TXT`（「集計値をファイルに保存」の形式と同じ。TXT = タブ区切り、STXT = 桁揃え、FTXT = 罫線付き）。
- サービス名 `SymNavi`（`SYMNAVI`）、トピック `Macro`（ほかに `System`）。
- 旧 VBA・本ツールの命令の並びはこの見本どおりで正しい。
- 起動オプション（ヘルプ「Navigator起動コマンド」）: `SymNavi.exe [-u ユーザ名,パスワード,サーバ] [ファイル名]`。
  **接続できなくても、ファイルが開けなくても起動は続ける**（＝失敗は画面の小窓でしか分からない）。`-d` はヘルプに記載なし（アドインは `-d` だけで起動している）。

## 3. 実機で命令が断られた（NOTPROCESSED）理由の候補

SymNavi は起動 0.5〜1 秒で「Navigator クライアント」という題名の小窓（#32770）を出し、その間の命令をすべて NOTPROCESSED で断った（18-13）。ヘルプ・メッセージ資源から、起動時に出る小窓は次のどれか。

| 小窓 | 出る条件 | 対処 |
|---|---|---|
| **起動画面**（新規 / 開く / キャンセル、「次回の起動時にもこの画面を表示」） | オプション → 画面タブ →「起動画面 表示する」がオン（PC・Windows ユーザごとの設定） | ツールが自動で「キャンセル」を押す。恒久的には SymNavi でこのオプションをオフ |
| 広報メッセージ（概要 / 本文 / 閉じる / 次を受信） | 辞書の管理者から「強いメッセージ」が届いている | 一度読んで閉じれば次からは出ない。ツールは押さない（内容を読む必要があるため） |
| ログインできませんでした | ID / パスワード / サーバ名の誤り、同じ ID の接続が残っている | 設定の確認。強制終了した直後は約 1 分待つ（README 4） |
| 起動時のパラメタに誤りがあります | 起動オプションの書式 | 設定 → 参照先 → 詳細 の起動オプション |

あわせて、SymNavi のオプション → 画面タブ →「確認メッセージ：アプリから利用時に抑止する」をオンにすると、DDE で使う時の確認メッセージが出なくなる（README 11）。

## 4. ツールの対応

- 断られたら起動待ち秒数まで送り直す（18-13）。送り直しの途中で SymNavi の**起動画面**が出ていたら「キャンセル」を 1 回だけ押す（データ・設定に影響しないボタン）。ほかの小窓は押さず、中身（ラベル・ボタンの文字）をログと画面に出す。
- SymNavi を閉じる時は、まず普通に閉じる（WM_CLOSE。旧 VBA が Word の Tasks で閉じていたのと同じ）。10 秒応答が無い時だけ強制終了する。強制終了するとサーバに接続が残り、次のログインがしばらくできないことがあるため。
- `SymNavi.exe` の名前での一括強制終了はやめた（利用者が自分で開いている SymNavi まで落とすため）。

## 5. 実機: パスワード登録後、保存（BIFF）で失敗（2026-10-02）

パスワードを登録し直すと、開く・問い合わせは通り、`[Save("…\work\SIKAHIKI.xls","BIFF")]` で SymNavi が小窓「集計値を「…」に保存できませんでした。」（OK のみ）を出した。理由は小窓に出ない。対応:
- 連携方式「直接」の既定の保存形式を **TXT（タブ区切りテキスト）** にした。xls も ACE（xls_to_tsv.vbs）も通らず、Shift-JIS のテキストを Python で TSV にする。表題・脚注（1 列だけの行）は読み飛ばす。CSV / BIFF も設定で選べる。
- 保存先は 8.3 形式の短いパスをやめ、普通のパスにした（旧 VBA も普通のパス）。
- SymNavi の「OK だけ」の小窓は、文言を記録して OK を押す。文言がエラーなら、その RNE をすぐ失敗（SYM-006）にして次へ進む（小窓が積み上がらない）。はい / いいえ の小窓と広報メッセージは押さない。

## 6. 実機: タブ区切りでも「保存できませんでした」（2026-10-02 17:52）

ログイン・開く・問い合わせ（「処理中」の小窓）までは通り、`[Save("…\work\SIKAHIKI.txt","TXT")]` でも同じ小窓が出た。形式ではなく、保存そのもの（保存先・タイミング・SymNavi 側の状態）が原因とみられる。
また、ツールが小窓の後も保存の命令を送り直し、1 回の待ちが最大 120 秒だったため、中断しても止まらないように見えた（不具合）。対応:
- 小窓（エラー）が出たら保存の命令を送り直さない。1 回の命令の待ちを 15 秒にし、あとはファイルと小窓を 1 秒ごとに見る（中断が効く）。
- 「処理中」の小窓が閉じてから 1 秒おいて保存を頼む。
- 保存できなければ、保存先・形式を変えて自動で試す: 作業フォルダ → RNE と同じフォルダ（旧 VBA はブックと同じフォルダに保存）→ 同じフォルダに Excel 97-2003。どれで通ったかを記録する。
- SymNavi を、インストール先（`C:\NAVICL\bin`）を作業フォルダにして起動する（bin の雛形・設定を相対で探す可能性があるため）。
- 切り分け: 手で SymNavi を開き［ファイル］→［集計値をファイルに保存］で保存できるか。手でもだめなら SymNavi 側（設定・権限・ライセンス）の問題。

## 7. 方針: 旧 VBA と同じ方式へ自動で切り替える（2026-10-02）

利用者から「Excel（旧 VBA）ではできるのに、なぜこちらは設定を変えさせるのか」。もっともなので、利用者に SymNavi の設定変更や手作業の切り分けを求めない方針にした。
- 直接（DDEML）で SymNavi が「保存できませんでした」を出したら、その RNE を **旧 VBA と同じ Excel 経由・Excel 97-2003 形式** で自動でやり直す。この実行の残りの RNE も最初から Excel 経由にする（小窓を何度も出させない）。
- 直接の方式での保存先・形式の総当たり（6 章）はやめ、1 回だけにした。
- Excel 経由でも SymNavi がエラーの小窓を出したら、ツールが記録して OK を押し、120 秒待たずにすぐ失敗にする。
- 6 章の「手で保存して切り分け」は依頼しない（「集計値をファイルに保存」は RNE を開いた後にしかメニューに出ない）。

## 8. 真因の見込み: Microsoft Store 版 Python の AppData 振り替え（2026-10-02 18:29）

旧 VBA と同じ Excel 経由・Excel 97-2003 形式でも、`…\AppData\Local\RNEConverter\work\SIKAHIKI.xls` への保存で同じ小窓が出た。一方、手での保存はできる（タブ区切り・Shift-JIS・1 行目が列名、5,164 行 × 4 列。ツールの読み込みで問題なく読めることを確認）。
方式でも形式でもなく **保存先** の問題。実行記録の Python が `…\WindowsApps\PythonSoftwareFoundation.Python.3.12_…\python.exe`（Microsoft Store 版）で、この Python は %LOCALAPPDATA% への書き込みを Python 専用の場所（`%LOCALAPPDATA%\Packages\<パッケージ名>\LocalCache\Local\…`）に振り替える。Python が作った work フォルダは SymNavi からは存在しないため、保存できなかったと考えられる。旧 VBA はブックと同じフォルダ（デスクトップ配下）に保存していた。
対応:
- SymNavi に保存させるフォルダを設定 `symnavi.save_dir` にし、既定を `{APP_ROOT}/work`（ツールのフォルダ）にした。読んだら消す。
- 実行前の確認: Store 版 Python なら、ログ・記録の実際の場所を表示。SymNavi の保存先が %LOCALAPPDATA% の中ならエラーにする。
- ログ・実行記録（%LOCALAPPDATA%\RNEConverter）もエクスプローラーでは振り替え先にある点に注意。

## 9. 実機: 抽出は 3 本とも成功、SQLite 生成の始めで失敗（2026-10-21）

データの場所を %USERPROFILE%\RNEConverter に移した版で、SymNavi の保存（タブ区切り）が 3 本とも通った（494 KB / 12 MB / 3.3 MB。SIKALOT は保存の命令が 15 秒で時間切れになったが、ファイルは 20 秒で届いた）。変換も通り、SQLite 生成の最初（1 塊目を書く前）で 3 本とも失敗した。メッセージは未入手。手で保存したファイル（4 列）では生成できるので、データ次第で起きるもの。生成の最初で必ず落ちる既知の原因 2 つを直した:
- 15 桁を超える数字だけの値（番号・コード）を整数にしていた → SQLite の整数（64 bit）に入らず OverflowError。15 桁を超える数字は TEXT にする。型指定で INTEGER にした列でも、入らない値は文字のまま入れる。
- 英字の大文字・小文字だけ違う列名（例 BOX番号 / Box番号）は SQLite では同じ名前 → duplicate column name。重なる列名は _2, _3 を付けて出力する（ログに残す）。完全に同じ列名も、止めずに同じ扱いにした。
- 書けなかった時は、何行目・どの列・どの値かをメッセージに出す。

## 10. 実機: SymNavi はタブ区切りを指定しても xls で保存した（2026-10-21）

9 章の修正後、SQLite 生成で「表を作れません（the query contains a null character）。列 3 個: ﾐﾏ爍ｱ…」。
「ﾐﾏ爍ｱ」は Excel 97-2003（OLE 複合ファイル）の先頭 8 バイト `D0 CF 11 E0 A1 B1 1A E1` を Shift-JIS として読んだもの。
`[Save("…\SIKAHIKI.txt","TXT")]` と頼んでも、SymNavi は中身を **Excel 97-2003 で保存していた**。それをテキストとして読んだため、列名が化け、NUL 文字が SQLite に渡った。
対応:
- 指定した形式・拡張子ではなく、**ファイルの先頭（中身）で読み方を決める**。xls なら xls として、テキストならテキストとして読む。
- xls（BIFF8）を **Python 標準ライブラリだけで読む**読み取り器を作った（`app/transform/xls_reader.py`。OLE 複合ファイル・共有文字列表・数値・日付の書式に対応）。ACE も Excel も使わない。xlrd と突き合わせて値の違い 0 件を確認。読めない xls の時だけ、Windows では予備として ACE（xls_to_tsv.vbs）で読む。
- 既定の保存形式を旧 VBA と同じ **BIFF（Excel 97-2003）** に戻した（SymNavi の実際の出力と合わせる）。
- テキストとして読む時、NUL 文字があれば「テキストではありません」と止める（化けた列のまま SQLite まで進めない）。

## 11. 実機の内訳と、クリップボードでの受け取り（2026-10-22）

4 本・1 回の起動で 51 秒。抽出の内訳（ツールのログ「抽出の内訳」）:

| RNE | 開く（問い合わせ） | 保存（SymNavi が xls を書く） | その他 | 合計 |
|---|---|---|---|---|
| SIKAHIKI（1,606 行 × 12 列、478 KB） | 1.6 秒 | 0.8 秒 | 起動 3.0 秒 | 5.9 秒 |
| SIKALOT_圧縮（15,310 行 × 46 列、12 MB） | 6.9 秒 | **23.0 秒** | 読込 1.4 秒 | 31.7 秒 |
| SIKAODR（5,699 行 × 30 列、3.3 MB） | 3.9 秒 | 5.1 秒 | | 9.6 秒 |
| LS4LOT（548 行 × 13 列、125 KB） | 2.7 秒 | 0.4 秒 | | 3.4 秒 |

ツール側の待ちは 1 本 1 秒未満になった。残りの大半は SymNavi が Excel 97-2003 のファイルを書く時間（SIKALOT で全体の 45%）。

- 保存の形式: 以前 `[Save("….txt", "TXT")]` と頼んでも中身は xls だった（大きさも BIFF と同じ）。形式の指定が効いていない。書き方（引数の間の空白）の違いの可能性があるので、「比べる」で `[Save("….csv","CSV")]` も試す。
- `[Copy()]`: 富士通の Excel アドイン（RN_PASTE）と Word 連携は、保存せずに `[Copy()]` → 貼り付けで表を受け取っている。SymNavi.exe はクリップボードに `Csv`・`Wk3`・`Biff5` などの形式を登録している。ヘルプ（アプリケーションにコピー）の注意: それまでのクリップボードの内容は置き換わる、Excel へは 65,536 行・256 列まで、1 セル 255 文字まで（Excel 貼り付け時の注意）。
- 対応: 設定 `symnavi.receive` を追加。
  - `file`（既定）: これまでどおり xls に保存させて読む。
  - `clipboard`: `[Copy()]` で受け取る（`Csv` 形式を優先、無ければ文字）。読む前後でクリップボードの通し番号と持ち主（SymNavi か）を確かめ、利用者のコピーと重なったら使わずファイルで受け取り直す。読み終えたら利用者が入れていた文字を戻す。失敗したらファイルで受け取る。
  - `compare`: 1 本ごとに クリップボード・CSV 保存・xls 保存 の 3 通りで受け取り、時間・行数・列数・値の違い（例 4 件）をログ「比べる」に出す。出力は xls の方。値の書式（日付・桁区切り・小数）が xls と同じかを実機で確かめてから `clipboard` に切り替える。

### 11-1. 「比べる」の結果（実機、2026-10-22 09:28）

| RNE | ファイル（xls） | クリップボード（Csv） | CSV で保存 |
|---|---|---|---|
| SIKAHIKI（1,631 × 12） | 0.8 秒 | 0.4 秒・値のちがい 1,631 | 0.7 秒・中身は xls |
| SIKALOT_圧縮（15,298 × 46） | **19.0 秒** | 32.9 秒・値のちがい 174,939 | 19.8 秒・中身は xls |
| SIKAODR（5,699 × 30） | **4.9 秒** | 8.3 秒・値のちがい 31,796 | 5.0 秒・中身は xls |
| LS4LOT（548 × 13） | 0.4 秒 | 0.3 秒・値のちがい 2,338 | 0.4 秒・中身は xls |

- クリップボードは、大きい表ほどファイルより遅い（`[Copy()]` の返事に 16 秒、クリップボードに載るまでさらに 17 秒）。値は表示用の書式（`35` → `35.000`、`1220` → `1220.00`、`0` → `0.0`）で、xls（＝旧 VBA の accdb と同じ値）と違う。→ **使わない**。
- `[Save("….csv","CSV")]`（空白なし）でも中身は xls。**保存の形式の指定は効かない**（書き方の問題ではない）。SymNavi の保存は常に Excel 97-2003。
- 結論: 受け取りは今の「ファイル（xls）」が最も速く、値も正しい。残りの時間は SymNavi の問い合わせ（開く）と xls の書き出しで、ツールからは短くできない。既定は file のまま。

## 12. 画面（DDE）を使わずに取り出す仕組み（2026-10-28、利用者提供の NAVICL.zip）

`C:\NAVICL` 一式（bin と Rtl）を読み直した。製品のファイルはリポジトリに入れていない。外から問い合わせを動かせる仕組みが 2 つある。

### 12-1. スクリプトバッチ `bin\rn_script.exe`（Navigator Script Executable）

画面を出さずにスクリプト（問い合わせファイルを並べたもの）を実行するコンソールのプログラム。使い方（`KVR43.MSG` より）:

```
rn_script [a|o|s] [-b|-c <番号>] [-u <user>/<pass>[/<server>]] <スクリプトファイル> <ログフォルダ>
  a = 全ブロック、o = 指定のブロック（定義ファイル）だけ、s = 指定から後
  ログ: <ログフォルダ>\rn_script_<…>.log、エラーは KVR43xxxE（例 KVR43123E ログオンできませんでした、KVR43072E 結果件数が０件）
```

スクリプトファイル（`.rnsc`、XML）の形は `ScriptLibrary_9400.dll` の読み込み処理から次のとおり（要素か属性かは関数の型、値は比較している文字列から）:

```xml
<NaviScript version="1.0">                       <!-- version は読むだけ（比べない） -->
  <operation_block block_index="1">
    <BI_content content_index="1" content_type="RNE" exec_ignore="OFF" exec_error="CONTINUE" exec_empty="OFF">
      <src_filename>C:\…\【生産】引当仕掛.RNE</src_filename>
      <batch_exec result_output="ON" output_type="XLS">
        <out_filename>C:\…\work\SIKAHIKI.xls</out_filename>
      </batch_exec>
    </BI_content>
    <!-- RNE ごとに BI_content を並べる（1 回のログインで全部） -->
  </operation_block>
</NaviScript>
```

- `content_type`: `RNE`（問い合わせファイル）/ `RNEC`（データ登録）/ `RNET`（テーブル出力）/ `RNEA`（イベントアナライザ）/ `RNEM` / `RNEV`。
- `output_type`: `CSV` `TXT` `XLS` `XML` `FTXT` `HTML` `SYLK` `WK3`。入切は `ON` / `OFF`。`exec_error` は `CONTINUE` / `STOP`。
- ヘルプ（スクリプティング機能・［結果出力］タブ）: 問い合わせごとに「問い合わせ結果をファイルへ保存する」（ファイル名・種類）を指定できる。画面のスクリプト機能と同じ定義を、コマンドで実行するもの。
- 利点: SymNavi の画面・DDE・小窓の扱いが要らない。exe なので Python の subprocess から呼べる（32 / 64 bit の問題が無い）。1 回のログインで全 RNE を実行できる。
- 未確認（実機で試す必要）: 一般利用者で実行できるか（KVR43146E「エキスパートユーザではありません」の対象か）、画面が本当に出ないか、出力の値（`XLS` なら今と同じ値の見込み、`CSV`/`TXT` は表示用の書式の可能性）、速さ。

### 12-2. 拡張 API `Rtl\SymNaviA.dll`（Navigator Extended API）

C 言語・Visual Basic（Declare）向けの関数 53 個。`__stdcall`、多くは第 2 引数が `int* 結果`（0 = 成功）、文字の結果は BSTR で返す（VB 向け）。主な流れ:

| 関数 | 引数（逆アセンブルから） | 中で呼ぶもの |
|---|---|---|
| `NaviOpenSession` | (int* 結果, 文字列, 文字列, 文字列) | `CSymNaviSession::Open(1, 2, 3, "")`（ID・パスワード・サーバの見込み） |
| `NaviOpenCatalog` | (int* 結果, RNE のパス) → 文書の番号 | `CSymNaviDoc::LoadDocument` |
| `NaviExecuteCatalog` | (文書, int* 結果, int*, int, ?) | `CSymNaviDoc::Execute(int*, int)` |
| `NaviGetRecordNumber` / `NaviGetFieldNumber` | (文書, int* 結果, int* 件数) | 行数・列数 |
| `NaviGetRecordData` | (文書, int* 結果, 行, ?, BSTR* 値) | `GetRecordData(int, int)` |
| `NaviSaveData` | （未解析） | `CSymNaviDoc::SaveData(path, 9 個の数値)`＝SymNavi.exe の［保存］と同じ関数 |
| `NaviCloseCatalog` / `NaviCloseSession` / `NaviGetErrorCode` / `NaviGetErrorMessage` | | |

- 32 bit の DLL（i386）。64 bit の Python（Microsoft Store 版）からは読み込めない。使うなら 32 bit のプロセス（Windows 標準の 32 bit PowerShell の Add-Type など）を間に挟む必要がある。bin の DLL（KVR_A_9400.dll ほか）にも依存する。
- 説明書（API リファレンス）は一式の中に無い。引数の意味の一部は推測。

### 12-3. ほかの部品（使えない）

`SymNaviT.ocx`（ツール）・`SymNaviV.ocx`（管理ポイント設定）・`SymnaviW.ocx` / `SymnaviC.exe`（ファイルからの取り込み）・`kvrwbcpapi_9400.dll`（管理ポイント登録 `NaviCPImport`）は、設定・取り込み・管理用で、問い合わせ結果の取り出しには使えない。

### 12-4. 速さの見込み（2026-10-28 に見直し）

最初は「時間の大半はサーバからの受け取り」と書いたが、誤り。10/22 の「比べる」では、SIKALOT を クリップボード（32.9 秒）→ CSV 指定の保存（19.8 秒）→ xls の保存（19.0 秒）の順に 3 回受け取っている。クリップボードの時点で全データは SymNavi に届いているのに、2 回目・3 回目の保存もそれぞれ約 19 秒かかった。時間は**保存のたびに SymNavi の中でかかっている**（書式づくり・書き出し、または保存のたびの取り直し）。
- スクリプトバッチは結果を「保存」で出すので、同じ処理を通り、速さはあまり変わらない見込み。
- 拡張 API の 1 行ずつの取得（`NaviGetRecordData`）は保存の処理を通らないので、大きく速くなる可能性がある。保存のたびの取り直しが原因なら、その分は API でもかかる。実機で測って決める（12-6）。

### 12-5. 次の一歩（提案）

スクリプトバッチ（12-1）を、取り出し方式の選択肢として足す（既定は今の DDE のまま）。ツールが `.rnsc` を作り、`rn_script.exe a -u … <rnsc> <ログフォルダ>` を実行し、RNE ごとの xls を今の読み取りで読む。失敗したら今の方式でやり直す。実機で 1 回動かし、画面が出ないこと・値が今と同じこと・時間を記録してから既定にするか決める。

### 12-6. 拡張 API の呼び方（追加の解析）と測定

- `NaviOpenSession(int* 結果, ユーザ, パスワード, サーバ)`: KVR_D の `CSymNaviSession::Open` のトレース文 `"(%s,xxxx,%s,%s)"` から、2 番目がパスワード（伏せ字にしている）。
- `NaviExecuteCatalog(文書, int* 結果, int* 状態, int, 未使用)`: SymNavi.exe は `Execute(&状態, 1)` で呼んでいる。
- `NaviDownLoadData(文書, int* 結果, int 件数, int* 取得件数)`: SymNavi.exe は `DownLoadData(65535 − 取得済み)` で呼んでいる（65,535 行まで）。
- `NaviGetRecordData(文書, int* 結果, 行, 未使用, BSTR* 値)`: 1 行分を文字で返す（中で `GetRecordData(行, 0x20)`）。区切り（タブか空白か）と、行が 0 始まりか 1 始まりかは、測定で確かめる（1 行目を見本として記録する）。BSTR の中身は Shift-JIS のバイト（`SysAllocStringByteLen`）。
- `NaviSaveData(文書, int* 結果, パス, 形式などのビット, 数値)`: 下位 4 bit が形式（0〜5, 7〜9, 15）、0xF0・0xF00・0x3000・0xC000 にも選択肢。`CSymNaviDoc::SaveData` に渡す。
- `NaviConnectResourceNoAuth(int* 結果)`、`NaviCloseCatalog(文書)`、`NaviCloseSession()`、`NaviGetErrorCode(int*)`、`NaviGetErrorMessage(int* 結果, BSTR*)`。
- 測定: 受け取り方「拡張 API と比べる」。32 bit PowerShell で上の順に呼び、各段階の秒数・件数・1 行目の見本・エラー（コードと文言）を記録し、今の方式の結果と比べる（`app/extract/naviapi.py`、`app/extract/ps/navi_api.ps1`）。

### 12-7. 実機での 1 回目の測定（2026-10-28 16:02）

- 32 bit PowerShell 5.1（FullLanguage）で SymNaviA.dll を読み込めた。`NaviOpenSession` のログインは 1.1 秒で成功。
- `NaviOpenCatalog` が 4 本とも失敗: 1 本目 `KVR70604 ORACLEへの接続が完了していません`、2 本目以降 `KVR70611 … ORA-01017: ユーザー名/パスワードが無効です`。RNE は Navigator サーバの先の Oracle（基幹 DB）を読むので、ログインとは別に**データベース（リソース）への接続**が要る。
- SymNavi.exe の流れ（取り込み関数の呼び順から）: `Logon` → `SetLoggedInfo` → `GetBaseDBMS` → `ConnectResourceNoAuth`（サーバに登録された接続情報で接続）。つながらない時は `GetUserIDMode` → `GetBaseUserID` → `GetPassword` → `ConnectOracle(基幹DBのユーザ, パスワード)`、だめなら `ConnectOracle(GetUID, GetPassword)`（ログイン ID とパスワード）。トレース文: `ConnectResource "(%s,%d,%s,xxxx,%s)"`、`ConnectOracle "(%s,xxxx)"`。
- 対応: 測定スクリプトもログインの直後に `NaviConnectResourceNoAuth(int* 結果)` を呼ぶ。それでも RNE を開けなければ `NaviConnectOracle(int* 結果, ID, パスワード)` を 1 回試して開き直す。どれで通ったかを記録する。PowerShell の進み具合の記録（`#< CLIXML`）はログに出さない。

### 12-8. 実機での 2 回目の測定: 拡張 API は約 4 倍速い（2026-10-28 16:18）

`NaviConnectResourceNoAuth` は rc=0 だったが、1 本目を開くと `KVR70604`（13.3 秒待たされた）。`NaviConnectOracle(ID, パスワード)` で接続し直すと、開けるようになった。以降は 4 本とも成功。

| RNE | 行 × 列 | 今の方式（画面＋DDE） | 拡張 API（開く / 実行 / 取り込み / 読み出し） |
|---|---|---|---|
| SIKAHIKI | 1,689 × 12 | 6.1 秒 | 0.9 秒（0.24 / 0.38 / 0.09 / 0.14、初回の接続待ちを除く） |
| SIKALOT_圧縮 | 14,860 × 46 | 27.1 秒 | **5.7 秒**（0.26 / 2.15 / 2.38 / 0.91） |
| SIKAODR | 5,557 × 30 | 9.7 秒 | 2.7 秒（0.31 / 1.60 / 0.49 / 0.33） |
| LS4LOT | 526 × 13 | 3.5 秒 | 1.7 秒（0.22 / 0.92 / 0.53 / 0.02） |

- 行数・列数は 4 本とも一致。行はタブ区切り、0 番目から。`DownLoadData` は 1 回で全件（2 回目は rc=2・KVR70604 で 0 件）。
- 値の違いは、見えた例がすべて数の表示用の書式（`35`→`35.000`、`1220`→`1220.00`、`0`→`0.0`、`8.04`→`8.04000`）。末尾の 0 をそろえて比べ直す。
- API の行には列名が無い。`NaviGetControlPointNumber(文書, 結果, 種類, 件数)`・`NaviGetControlPoint2(文書, 結果, 種類, 番号)`・`NaviGetNameCP(管理ポイント, 結果, 番号, BSTR*)`、データ項目は `NaviGetDataItemNumber`・`NaviGetDataItem2`・`NaviGetNameDI(データ項目, 結果, BSTR*)`。「種類」の意味は不明なので、次の測定で 0〜7 を試して名前を記録する。
- 次の測定から: ログイン直後に `NaviConnectOracle` も呼ぶ（初回の 13 秒をなくす）。取り込みは要求より少なく返ったら打ち切る。

### 12-9. 実機での 3 回目の測定: 値・列名ともそろい、本番の取り出し方式にした（2026-10-28 16:25）

- ログイン直後の `NaviConnectOracle` で、1 本目の接続待ちが無くなった。拡張 API の取り出し 4 本で **15.6 秒**（画面の方式は同じ 4 本で 49 秒）。
- 値: 4 本とも、数の書式（末尾の 0・桁区切り）をそろえると違い 0 個。
- 列名: 管理ポイントの種類 1 の名前 → データ項目の種類 4 の名前、の順が、行の列の順と一致（SIKAHIKI 1+11=12、SIKALOT 27+19=46、SIKAODR 19+11=30、LS4LOT 7+6=13）。種類 3 のデータ項目は列ではない（LS4LOT: ｵｰﾀﾞｰ板丈・当工程設計_設備名、SIKALOT: BOX設計_設備名）。`NaviGetNameCP` の 2 番目（name1）は空。
- 対応: 受け取り方「拡張 API」（`symnavi.receive = api`、既定）。実行の最初に全 RNE を拡張 API で取り出し、列名を付け、数を xls と同じ書き方（`35.000`→`35`、`1,234.50`→`1234.5`。先頭が 0 の番号は変えない）にした TSV を作る。列名の数・行数が合わない RNE、失敗した RNE だけ、SymNavi の画面（DDE）で取り出す。画面は、要る時まで起動しない。

### 12-10. 本番の取り出しを拡張 API で実行（2026-10-28 16:51）

受け取り方「拡張 API」で 4 本（SIKAHIKI 1,689・SIKALOT_圧縮 14,865・SIKAODR 5,557・LS4LOT 526 行）を取り出し・配布。**実行全体 17.1 秒**（画面の方式は 49〜65 秒）。SymNavi の画面は 1 度も起動せず、画面の方式に戻った RNE は無かった。内訳: 拡張 API 14.9 秒（ログイン 1.1・Oracle 接続 0.7・4 本の取り出し 11.9）、変換・SQLite 生成・配布は 4 本並べて約 2 秒。
