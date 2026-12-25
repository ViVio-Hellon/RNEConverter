# RNEConverter 現行VBA解析

> これは当時の記録です。文中の Python 版は、その後 Rust の exe に全面移行しました（`04_Rust全面移行.md`）。

- 解析日: 2026-09-27（2026-09-28 実データ解析を追加）
- 対象: VBA エクスポート `Private_Sub_Workbook_Open.txt`（1,398 行・63 プロシージャ・7 モジュール相当）、RNE 定義ファイル 1 本（Shift-JIS）、出力 accdb 3 本（SIKAHIKINOW / SIKALOTNOW / SIKAODRNOW）、汎用 Web アプリ作成基盤仕様書
- 位置づけ: 実装前の棚卸し。移行方針の決定に必要な論点と確認事項をまとめる。

> 提供された txt はモジュールを連結したエクスポートで、モジュール名・シート名・フォーム定義は含まれていない。モジュール境界は `Option Explicit` の位置から復元し、名前は役割から仮に付けた。Sh1 / Ms1 / Ms2 のレイアウトはコードの参照セルから逆算した推定。

## 1. このVBAは何をしているシステムか

ホストDB（サーバー `NlmFaNgyNavd`）の仕掛データを、ホスト照会ツール SymNavi（SymfoNavi）を DDE で遠隔操作して抜き出し、共有フォルダ上の Access ファイル（仕掛.accdb）を毎回まるごと作り直す無人バッチ。画面操作はなく、ブックを開くこと自体がトリガー。

1. 起動判定: ブックを開いた時、前回実行から 1 時間超なら 10 秒後に自動実行を予約（`Workbook_Open` → `Application.OnTime`）。
2. バックアップ: マスタシート Ms1 に登録されたファイルを、90KB 以上のものだけ指定フォルダへ上書きコピー。
3. RNE 変換: マスタシート Ms2 の行ごとに、SymNavi.exe を起動 → DDE で RNE を開かせ → BIFF 形式の .xls に保存させ → Excel で開いて配列化 → ADOX/ADO で仕掛.accdb を削除して作り直し全行投入（または Excel ブックとして保存）。
4. 終了: 実行日時をシートに書き、自分を保存して Excel を終了。

| 項目 | 内容 |
|---|---|
| 種別 | 無人 ETL バッチ（UF1 で進捗表示のみ） |
| トリガー | Workbook_Open + OnTime（1 時間ガード、10 秒遅延） |
| データ源 | ホストDB `NlmFaNgyNavd`、ビュー `NLM.VIEW_HK1_JYOYO / JYUCYU / BASE`（SymNavi 経由） |
| 出力 | 仕掛.accdb のテーブル「仕掛」（全列テキスト、毎回ファイルごと再作成） |
| 出力先（コメント例） | `\\nlmsrvngy03\Read\【New】仕掛\台帳` |
| 外部依存 | SymNavi.exe（DDE）、ACE OLEDB 12.0、ADOX、Word.Application、WSH、FSO |
| 提供コード | 63 プロシージャ。主フローで使うのは 15 本。42 本は同梱の共通ライブラリで未使用 |
| 未提供 | シート Sh1/Ms1/Ms2、フォーム UF1/UFProg/TF、クラス StringBuilder、関数 5 本 |

## 2. 構成（現行）

```
タスクスケジューラ/利用者 ──開く──▶ Excel RNEConverter.xlsm (Sh1/Ms1/Ms2, VBA)
                                        │
        ┌── Shell + DDE [Open][Save][Close] ──▶ SymNavi.exe (C:\NAVICL\bin) ◀──▶ ホストDB NlmFaNgyNavd
        │                                             │ [Save(...,"BIFF")]
        │   ◀── Workbooks.Open → Page1 配列化 → Kill ── TempYYMMDD.xls
        │
        ├── ADOX/ADO (ACE 12.0) 削除→作成→AddNew ──▶ 仕掛.accdb (\\nlmsrvngy03\...\台帳) ──参照──▶ 参照側ツール（コード外）
        │
        └── FileCopy (90KB 以上・上書き) ──▶ バックアップ先フォルダ (Ms1!E)
```

移行で形を変えるのは 2 点。SymNavi との DDE 連携は Python 標準ライブラリでは直接扱えない。仕掛.accdb は SQLite に置き換わる対象で、参照側ツールが誰かで配置方式が決まる。

## 3. モジュール構成

| # | 仮の名称 | 行範囲 | 内容 | 主フローでの使用 |
|---|---|---|---|---|
| M0 | ThisWorkbook | 1–10 | Workbook_Open。1 時間ガードと OnTime 予約 | 使用 |
| M1 | シート・範囲ユーティリティ | 13–149 | 最終行/列、シート存在確認、配列化、罫線など 13 本 | UR / UC / EmptyRangeJudge |
| M2 | 汎用ユーティリティ（Option Private Module） | 151–420 | MsgBox 定数 Enum、Win32 API 宣言、進捗バー、フィルタ、WMI、バックアップ等 | BuckUpFile |
| M3 | ファイル操作 | 421–572 | FSO パス確認、CSV 出力、ファイル列挙、ブック開閉、会計半期ファイル名 13 本 | PathCheck / GetFileSystemType |
| M4 | ADO/Access アクセス層（Option Private Module） | 573–1166 | ACE 接続文字列、ADO 定数、読取（ページング）、登録/更新/削除、ADOX DB 作成、一括投入 12 本 | ExpAccdb / fldAccdb / AddAccdb / tgtFileDelete |
| M5 | SymNavi 連携 | 1167–1281 | `データ作成` 1 本 | 使用（中核） |
| M6 | 起動制御・メイン | 1283–1398 | `起動開始`、予約解除、パス置換、進捗表示 7 本 | 使用 |

- クラスモジュール: `StringBuilder`（adoSQL 内で使用。定義未提供。主フロー外）
- UserForm: `UF1`（L1）、`UFProg`（未使用）、`TF`（SB1 / ListView1 / PAGE / Cnt。adoRead の引数。accdb 閲覧画面の名残）
- シートモジュール: イベントコードなし。`Sh1` `Ms1` `Ms2` は CodeName 参照
- 他ブック依存: 主フローにはなし。`他ブックマクロ起動終了` は定義のみ

## 4. プロシージャ一覧

凡例: 主 = 主フローで実行、補 = 他プロシージャから参照、未 = どこからも呼ばれない

| M | プロシージャ | 種別 | 可視性 | 役割 | 使用 |
|---|---|---|---|---|---|
| M0 | Workbook_Open | Sub | Private | Sh1!C2 との差が 1 時間超なら C2 に「現在+10 秒」を書き OnTime で 起動開始 を予約 | 主 |
| M1 | EmptyRangeJudge | Sub | Public | 範囲が空なら MsgBox 後 `End` | 主 |
| M1 | UR | Function | Public | 最終行 | 主 |
| M1 | UC | Function | Public | 最終列 | 主 |
| M1 | UseWs | Function | Public | シート全体を配列に | 補 |
| M1 | GetDimension | Function | Public | 配列の次元数 | 未 |
| M1 | ShCK | Function | Private | シート既定値（IsMissing が機能しない） | 未 |
| M1 | WsCheck | Function | Public | シート存在確認 | 未 |
| M1 | WsFuzzyCK | Function | Public | 部分一致でシート名 | 未 |
| M1 | RefleshWs | Function | Public | シートをクリア/追加 | 未 |
| M1 | WsDel | Sub | Public | シート削除 | 未 |
| M1 | CellColorChange | Sub | Public | セル背景色 | 未 |
| M1 | ReRange | Function | Public | 範囲のオフセット・縮小 | 未 |
| M1 | GetLineRange | Function | Public | 1 行分の範囲 | 未 |
| M2 | InfoType (Enum) | Enum | Public | MsgBox 定数の再定義 | 未 |
| M2 | GetCursorPos / POINTAPI | API 宣言 | Private | マウス座標 | 未 |
| M2 | NetWorkID | Function | Public | ログオン名 | 未 |
| M2 | NowTime | Function | Public | 分単位の現在時刻 | 未 |
| M2 | PupUpMsg | Sub | Public | 自動で閉じるポップアップ | 未 |
| M2 | IsArrayEx | Function | Public | 配列判定 | 未 |
| M2 | StatusBar | Sub | Public | UFProg 進捗バー | 未 |
| M2 | ConvStr | Function | Public | 「;」連結 | 未 |
| M2 | CloseForm | Sub | Public | 全 UserForm を Unload | 未 |
| M2 | RemoveFilter | Sub | Public | オートフィルタ解除 | 未 |
| M2 | ResetAutoFilter | Sub | Public | オートフィルタ再設定 | 未 |
| M2 | DrawLine | Sub | Public | 罫線 | 未 |
| M2 | LineProperty | Sub | Public | 罫線書式 | 未 |
| M2 | FormatProperty | Sub | Public | セル書式 | 未 |
| M2 | Isx64 | Function | Public | OS 64bit 判定（WMI） | 未 |
| M2 | IsROF | Function | Public | フォルダ書込可否 | 未 |
| M2 | trimNBSP | Function | Public | NBSP 除去 | 未 |
| M2 | BuckUpFile | Sub | Public | 90,000 バイト以上なら上書きコピー | 主 |
| M3 | PathCheck | Function | Public | 存在確認（FSO） | 主 |
| M3 | GetFileSystemType | Function | Public | 1:ファイル 2:フォルダ 3:なし | 主 |
| M3 | GetFileName | Function | Public | パスからファイル名 | 補 |
| M3 | GetFileInfo | Function | Public | 更新日時 | 未 |
| M3 | ExpCSV | Sub | Public | CSV/TSV 出力 | 未 |
| M3 | ParentDirPath | Function | Public | 親フォルダ | 未 |
| M3 | FileNameIndex | Function | Public | ファイル名一覧 | 未 |
| M3 | FileCopyFunc | Sub | Public | 確認付きコピー | 未 |
| M3 | OwnBuckUp | Sub | Public | 自ブックのコピー | 未 |
| M3 | CreateFileName | Function | Public | 会計半期ファイル名 | 未 |
| M3 | IsBookOpen | Function | Public | ブックが開いているか | 補 |
| M3 | xlsFileOpenWb | Function | Public | 読取専用で開く | 未 |
| M3 | xlsFileClose | Sub | Public | ブックを閉じる | 未 |
| M4 | adoRead | Function | Public | accdb をページ単位で ListView 表示 | 未 |
| M4 | adoSQL | Sub | Public | 先頭列キーで ADDNEW/UPDATE/DELETE | 未 |
| M4 | adoExe | Sub | Public | 任意 SQL 実行 | 補 |
| M4 | TxtToAccdb | Sub | Public | テキスト→accdb（未提供関数依存） | 未 |
| M4 | XlsToAccdb | Sub | Public | Excel→accdb（未提供関数依存） | 未 |
| M4 | OpenXlsWs | Function | Private | 指定ブックのシートを配列化 | 補 |
| M4 | fldAccdb | Sub | Public | ADOX で DB 新規作成、全列 adVarWChar のテーブル作成 | 主 |
| M4 | AddAccdb | Sub | Public | 2 行目以降を AddNew（1 トランザクション、全値 CStr） | 主 |
| M4 | getFldColArr | Function | Public | 列名一覧 | 未 |
| M4 | ExpAccdb | Sub | Public | 削除 → fldAccdb → AddAccdb | 主 |
| M4 | tgtTableDelete | Sub | Public | DELETE * FROM | 未 |
| M4 | tgtFileDelete | Sub | Public | あれば削除 | 主 |
| M5 | データ作成 | Sub | Public | SymNavi 起動 → DDE → Temp.xls → 配列 → 終了 → accdb/Excel 出力 | 主 |
| M6 | 起動予約解除 | Sub | Public | OnTime 取消（手動） | 手動 |
| M6 | myDateAdd | Function | Public | ワークシート関数 | 未 |
| M6 | accesspathcheck | Function | Private | "ThisWorkbook.Path" を実パスに置換 | 主 |
| M6 | 起動開始 | Sub | Public | メイン | 主 |
| M6 | CautionJPG | Function | Public | 画像を開く | 未 |
| M6 | 他ブックマクロ起動終了 | Sub | Private | 他ブックのマクロ実行 | 未 |
| M6 | UFDisplay | Sub | Public | UF1.L1 更新 | 主 |

## 5. 外部依存と未提供要素

| 依存先 | 使い方 | 使用箇所 | Python 移行での扱い |
|---|---|---|---|
| `C:\NAVICL\bin\SymNavi.exe` | Shell 起動、引数 `-d -u"ID","PASS","NlmFaNgyNavd"` | データ作成 | subprocess で起動可。DDE が課題 |
| DDE "SymNavi"/"Macro" | `[Open]` `[Save "BIFF"]` `[Close]`。成否判定なし | データ作成 | 標準ライブラリ不可。VBScript も不可。Excel COM 経由か CLI 代替の調査 |
| ホストDB `NlmFaNgyNavd` | SymNavi が RNE に従い照会 | RNE | 変更なし |
| Microsoft.ACE.OLEDB.12.0（ADODB/ADOX） | accdb 作成・投入 | M4 | SQLite 出力なら不要。xls 読取に転用可 |
| Word.Application | Tasks から "Navigator クライアント" を Close | データ作成 | taskkill / PID で置換 |
| Excel 本体 | BIFF 読込、新規ブック保存、DDE クライアント | データ作成 | xls 読取の代替が必要 |
| WScript.Shell / Network / WMI | Popup、ユーザー名、OS ビット数 | M2（未使用） | 不要 |
| Scripting.FileSystemObject | 存在確認・削除 | M3, M4 | os / pathlib / shutil |

未提供（受領または確認が必要）:

- シート: `Sh1`（C2 最終実行日時、C9 ID、C10 PASS）、`Ms1`（バックアップマスタ A〜E。TxtToAccdb は 1〜5 行目を別用途で読む）、`Ms2`（RNE マスタ A〜F）
- フォーム・クラス: `UF1`、`UFProg`、`TF`、`StringBuilder`
- 定義のない関数: `GetOneDimData`、`ConvDataExt`、`xlsFileOpen`、`CreateField`、`CreateList`（いずれも主フロー外。実ブックには別モジュールがあるはず）
- 入出力ファイル: RNE（xlsm と同一フォルダ限定）、TempYYMMDD.xls、出力 accdb/Excel、バックアップ元・先

## 6. 入力データ

### Sh1

| セル | 内容 | 備考 |
|---|---|---|
| C2 | 最終実行日時 | Workbook_Open で予約時刻に書換 → 完了時に完了時刻。失敗時は予約時刻のまま |
| C9 | SymNavi ログイン ID | 平文 |
| C10 | SymNavi パスワード | 平文 |

### Ms1（バックアップマスタ）

| 列 | 内容 | 使われ方 |
|---|---|---|
| A | 未使用（最終行判定の基準列） | `UR(Ms1, 1)` |
| B | 有効フラグ | `"有効"` 完全一致 |
| C | 元フォルダ | "ThisWorkbook.Path" を実パスに置換 |
| D | ファイル名 | |
| E | コピー先フォルダ | 同上の置換あり |

### Ms2（RNE マスタ）

| 列 | 内容 | 使われ方 |
|---|---|---|
| A | 未使用（最終行判定の基準列） | `UR(Ms2, 1)` |
| B | 有効フラグ | `"有効"` 完全一致 |
| C | RNE ファイル名 | 置換後さらに xlsm フォルダが前置される（ファイル名のみ指定可） |
| D | 作成ファイル名（拡張子なし） | |
| E | 出力形式 = 拡張子 | `accdb` なら Access、他は Excel ブック |
| F | 保存先フォルダ（UNC） | 到達不能ならスキップ |

### RNE ファイル

- 接続先: `NlmFaNgyNavd`。保存者: 橋本 和彦。保存日時: 2024-09-10 10:01 JST（epoch 1725930119）。版 5.00
- 管理ポイント（キー）: ﾛｯﾄ番号（`NLM.VIEW_HK1_BASE` / `JVRX0H.ﾛｯﾄ番号`）
- 抽出条件セクション（LCT/LWT）は空 → 全件抽出と推定

| # | 項目名 | 取得元ビュー | 実体 | 型コード | 桁 | 備考 |
|---|---|---|---|---|---|---|
| 1 | 検査番号 | NLM.VIEW_HK1_JYOYO | JVRX0H | 259（文字） | 10 | |
| 2 | 引当番号 | NLM.VIEW_HK1_JYOYO | JVRX0H | 259 | 10 | |
| 3 | 受注番号 | NLM.VIEW_HK1_JYOYO | JVRX0H | 259 | 10 | |
| 4 | 出荷日 | NLM.VIEW_HK1_JYOYO | JVRX0H | 259 | 19 | 日時文字列と推定 |
| 5 | 受注_納入先ｺｰﾄﾞ | NLM.VIEW_HK1_JYUCYU | JVRX0J | 259 | 8 | |
| 6 | 受注_取引先ｺｰﾄﾞ | NLM.VIEW_HK1_JYUCYU | JVRX0J | 259 | 8 | |
| 7 | 受注_納入先名称 | NLM.VIEW_HK1_JYUCYU | JVRX0J | 259 | 30 | |
| 8 | 受注_取引先名称 | NLM.VIEW_HK1_JYUCYU | JVRX0J | 259 | 30 | |
| 9 | 引当数量 | NLM.VIEW_HK1_JYOYO | JVRX0H | 257（数値） | 14 (小数 1) | 唯一の小数値 |
| 10 | 引当調整NO | NLM.VIEW_HK1_JYOYO | JVRX0H | 257 | 10 | 先頭ゼロに注意 |
| 11 | 引当ﾌｧｲﾙ登録年月日時分秒 | NLM.VIEW_HK1_JYOYO | JVRX0H | 259 | 19 | 日時文字列と推定 |
| 12 | ﾛｯﾄ番号 | NLM.VIEW_HK1_BASE | JVRX0H | 管理ポイント | 30 | 表示列としても定義 |

実際の列順は SymNavi が書き出す Page1 シートの 1 行目で決まり、VBA はそれをそのまま列名にする。

## 6-2. 実データ解析（出力 accdb 3 本）

受領した SIKAHIKINOW / SIKALOTNOW / SIKAODRNOW は、Ms2 の 3 行（RNE 3 本）がそれぞれ出力した仕掛.accdb。いずれも ACE12 形式、テーブル「仕掛」1 つ、全列 短いテキスト(255)、空値は NULL ではなく空文字。VBA の fldAccdb / AddAccdb が作る形と一致する。

| ファイル | 意味 | 行数 | 列数 | 一意キー | 備考 |
|---|---|---|---|---|---|
| SIKAHIKINOW.accdb | 引当（提供 RNE と同じ 12 列） | 1,492 | 12 | 引当番号 | 出荷日は 862 行が空。登録日時 1987〜88 年の行が 25 件 |
| SIKALOTNOW.accdb | ロット（仕掛カード） | 1,928 | 134 | ﾛｯﾄ番号 + BOX番号 | ﾛｯﾄ番号だけでは重複（544 ロットが 2〜3 行）。差は BOX設計_設備名 / BOX番号 / 横割数 / 縦割数 のみ |
| SIKAODRNOW.accdb | オーダー（受注） | 5,956 | 30 | 受注番号 | 営業納期 2023-07〜2027-03。ロットに紐づくのは 921 件 |

関係（参照元の行のうち参照先に存在する行数）:

- 引当.ﾛｯﾄ番号 → ロット: 663 / 1,492
- 引当.受注番号 → オーダー: 1,276 / 1,492
- ロット.ｵｰﾀﾞｰ番号 → オーダー.受注番号: 1,676 / 1,928

SQLite では 1 ファイルに 3 テーブルとしてまとめると結合が SQL で書ける。

### 値の形

心配が消えた点:

- 日時は全て ISO 形式 `YYYY-MM-DD HH:MM:SS`（19 桁）。ロケール書式に化けていない。
- 先頭ゼロは保持（受注番号 `04082921`、検査番号 `0000000000`、加工 `00`）。
- 数値は `0.99`、`123.99545` のような素直な文字列。
- 合計 9,376 行。xls の 65,536 行制限には余裕。

決める点:

- 空値: NULL に統一するか空文字のままか（参照側の判定方法による）。
- 過去データ: 引当 1987〜88 年、ロット納期 2008 年の行。現行はそのまま出している。
- ロットの重複: ﾛｯﾄ番号で 2〜3 行返る。並び順を保つ必要があるか。
- 使われていない列: 仕掛区分は全行 `1`。ｺﾝﾏ5本分割_切断巾5〜8、切断条数5〜6、BOX実績_設備名 は全行空。列は残す。
- 記号入り数値: 指示_ﾗﾃﾗﾙﾎﾞｰ に `1.5/1M` → TEXT。

### 列型の推定

| ファイル | TEXT日時 | INTEGER | REAL | TEXT(先頭0) | TEXT | 全行空 |
|---|---|---|---|---|---|---|
| 引当（12） | 2 | 2 | 0 | 4 | 4 | 0 |
| オーダー（30） | 1 | 9 | 5 | 1 | 14 | 0 |
| ロット（134） | 5 | 49 | 27 | 10 | 36 | 7 |

引当テーブル 12 列の型（案）:

| 列 | 例 | 空 | SQLite 型 | 理由 |
|---|---|---|---|---|
| ﾛｯﾄ番号 | L9061G0 | 0 | TEXT | 英数 7 桁 |
| 引当番号 | 80407141 | 0 | TEXT（主キー） | 8 桁、一意、先頭ゼロあり |
| 検査番号 | N630661 | 0 | TEXT | 英数 7 桁 |
| 受注番号 | 04082921 | 0 | TEXT | 先頭ゼロ 388 件 |
| 出荷日 | 2026-09-30 00:00:00 | 862 | TEXT（ISO） | 時刻は常に 00:00:00 |
| 受注_納入先ｺｰﾄﾞ / 受注_取引先ｺｰﾄﾞ | 02321000 | 0 | TEXT | 8 桁、先頭ゼロあり |
| 受注_納入先名称 / 受注_取引先名称 | ﾊｸﾄﾞｳ(ｶ | 88 / 0 | TEXT | 半角カナ 30 桁以内 |
| 引当数量 | 2 | 0 | INTEGER | 実値は整数のみ |
| 引当調整NO | 351 | 0 | INTEGER | |
| 引当ﾌｧｲﾙ登録年月日時分秒 | 2026-09-23 17:54:45 | 0 | TEXT（ISO） | 最新値がスナップショットの鮮度 |

## 7. 処理フロー

1. **Workbook_Open**: `DateDiff("h", Sh1!C2, Now) > 1` なら C2 に「現在+10 秒」を書き、`起動開始` を OnTime 予約。1 時間以内なら何もしない。`起動予約解除` で手動取消可。
2. **起動開始**: DisplayAlerts=False、Visible=False。自分以外の全ブックを保存せずに閉じる。UF1 をモードレス表示。
3. **バックアップループ（Ms1）**: B="有効" の行のみ。元フォルダ存在かつ 90,000 バイト以上なら FileCopy 上書き。コピー失敗は無視。元ファイルが無いと FileLen で例外 → 全体停止。
4. **RNE ループ（Ms2）→ データ作成**:
   - RNE パス = xlsm フォルダ + C 列。存在しなければ無通知でスキップ。
   - Shell で SymNavi を最小化起動。待機なしで `DDEInitiate("SymNavi","Macro")`。
   - `[Open(RNE)]` → `[Save(TempYYMMDD.xls,"BIFF")]` → `[Close()]` → DDETerminate。成否判定なし。
   - Temp.xls を開き Page1 を配列 Symfo に格納 → 閉じて Kill。
   - Word.Application.Tasks から "Navigator クライアント" を Close → Word Quit。
   - 出力ファイルが既にあれば Kill。
   - 保存先到達可: E="accdb" → `ExpAccdb(Symfo, "仕掛", 名前.accdb, 保存先)`。それ以外 → 新規ブックに貼付して保存。到達不可 → Debug.Print のみ。
5. **ExpAccdb**: tgtFileDelete → fldAccdb（ADOX で新規 DB、全列テキストのテーブル「仕掛」）→ AddAccdb（AddNew で全行、1 トランザクション）。
6. **終了**: Sh1!C2 = 完了時刻。UF1 閉じ、ThisWorkbook.Save、Excel 再表示、Application.Quit。
7. **エラー時（MyError）**: UF1 閉じ、Excel 表示、MsgBox（処理数 i。RNE ループでは k が正）。Quit も Save もされない。C2 は予約時刻のまま。

## 8. 判定ロジック

| 判定 | 条件 | 真 | 偽 | 場所 |
|---|---|---|---|---|
| 自動起動 | `DateDiff("h", Sh1!C2, Now) > 1` | 10 秒後に予約 | 何もしない | Workbook_Open |
| 処理対象行 | B 列 = "有効" | 処理 | スキップ | 起動開始 |
| RNE 存在 | PathCheck(xlsm フォルダ\RNE) | 続行 | 無通知スキップ | データ作成 |
| 出力形式 | E 列 = "accdb" | Access | Excel ブック | データ作成 |
| 保存先到達 | PathCheck(SavePath) | 出力 | Debug.Print のみ | データ作成 |
| 既存出力 | PathCheck(SaveFilePath) | Kill | そのまま | データ作成 |
| バックアップ | 元フォルダ存在 かつ FileLen ≥ 90000 | コピー | スキップ | BuckUpFile |
| 空シート | CountA = 0 | MsgBox → End | 続行 | EmptyRangeJudge |
| 予約解除 | StatusBar <> False | OnTime 取消 | 何もしない | 起動予約解除 |
| DB 既存 | Err = -2147217897 | メッセージのみ | 汎用エラー + Rollback | fldAccdb |

業務的な判定（数量・日付・区分による分岐）は存在しない。データの意味づけは RNE（ホスト側ビュー）と参照側ツールにある。

## 9. 出力・印刷・帳票

| 出力 | 場所 | 形式 | 更新方式 |
|---|---|---|---|
| 仕掛.accdb テーブル「仕掛」 | Ms2!F | 列 = Page1 の 1 行目、全列 短いテキスト、値は CStr | ファイル削除 → 新規作成 → 全件投入 |
| Excel ブック | 同上 | 新規ブックに配列を貼付 | 既存を Kill してから保存 |
| バックアップ | Ms1!E | 同名 | 上書き |
| 実行記録 | Sh1!C2 | `YYYY/MM/DD hh:mm:ss` | 上書き・ブック保存 |
| ログ | なし | Debug.Print と MsgBox | — |

印刷・ラベル・帳票は存在しない。DrawLine / FormatProperty / ExpCSV は未使用。

型の注意: ホスト → SymNavi → BIFF → Excel セル → CStr → Access テキストと 2 回解釈される。日時文字列がロケール書式に変わる、数値の先頭ゼロが落ちる可能性がある。

## 10. エラー処理

| プロシージャ | ハンドラ | 挙動 | 問題 |
|---|---|---|---|
| Workbook_Open | なし | C2 が日付でなければ CDate で実行時エラー | 初回・空欄で自動起動しない |
| 起動開始 | On Error GoTo MyError | UF1 閉じ、Excel 表示、MsgBox。Quit/Save/C2 更新なし | 無人 PC で停止。DisplayAlerts=False のまま |
| データ作成 | なし | DDE 失敗、Temp.xls 不在、Kill 失敗が起動開始へ伝播 | SymNavi・Word・Temp.xls 残留。以降の行が処理されない |
| EmptyRangeJudge | なし | End で全停止 | Excel 非表示のまま残る |
| BuckUpFile | Resume Next（FileCopy のみ） | コピー失敗は無視 | FileLen はハンドラ外 |
| fldAccdb | GoTo Catch | DB 既存 → メッセージ。他 → MsgBox + Rollback | BeginTrans なしのローカル接続に Rollback → 二次エラー |
| AddAccdb | Catch → Rollback | 投入失敗をロールバック | 空の DB ファイルが残る |
| adoRead | Catch（Open 後） | 3001/3265/3021 → 0 件 | Open 失敗未処理。Exit Function 経路で接続を閉じない |
| adoSQL / adoExe | Catch → Rollback | 標準的 | SQL 文字列連結 |
| tgtFileDelete | なし | 使用中ファイル削除失敗（Err 70）が伝播 | 参照側が開いていると全体停止 |

共通して「失敗が記録されない」「前回の出力が残るため参照側は古いデータを読み続ける」構造。

## 11. 設定値・マスタ値・ハードコード

| 分類 | 値 | 場所 | 意味 |
|---|---|---|---|
| 起動ガード | 1 時間 | Workbook_Open | 最短実行間隔 |
| 起動遅延 | 10 秒 | Workbook_Open | 予約解除の猶予 |
| 最終実行日時 | Sh1!C2 | Workbook_Open / 起動開始 | 状態をブックに保存 |
| 認証情報 | Sh1!C9 / C10 | データ作成 | 平文。コメントに固定値の痕跡 |
| SymNavi | `C:\NAVICL\bin\SymNavi.exe`、`-d -u"ID","PASS","SRV"` | データ作成 | |
| サーバー名 | `NlmFaNgyNavd` | データ作成 / RNE | |
| DDE | "SymNavi" / "Macro" / [Open] [Save "BIFF"] [Close] | データ作成 | BIFF 固定 → 65,536 行制限 |
| 一時ファイル | xlsm フォルダ\TempYYMMDD.xls | データ作成 | 同日・複数 PC で同名 |
| 抽出シート | Page1 | データ作成 | |
| SymNavi 終了 | Word.Application.Tasks / "Navigator クライアント" | データ作成 | Word 必須 |
| 出力テーブル | 仕掛 | データ作成 | |
| 出力先例 | `\\nlmsrvngy03\Read\【New】仕掛\台帳` | コメント | |
| プロバイダ | Microsoft.ACE.OLEDB.12.0 | M4 | ビット数一致 |
| 列型 | adVarWChar（全列） | fldAccdb | |
| 有効フラグ | "有効" | 起動開始 | |
| 出力形式判定 | "accdb" | データ作成 | |
| バックアップ閾値 | 90,000 バイト | BuckUpFile | |
| パス置換 | "ThisWorkbook.Path" | accesspathcheck | |
| ADO エラー | 3001 / 3265 / 3021 / -2147217897 | adoRead / fldAccdb | |
| 会計半期 | 4〜9 月 → YY04-YY09、10〜3 月 → YY10-(YY+1)03 | CreateFileName（未使用） | |

## 12. 現行コードの問題点・リスク

| 重要度 | 問題 | 影響 | 移行での扱い |
|---|---|---|---|
| 高 | 出力 accdb を毎回削除して再作成 | 参照側が開いていると削除失敗で全体停止。古いファイルが残る | 一時ファイル生成 → 差し替え、または同一 DB 内トランザクション入替 |
| 高 | 失敗時 MsgBox で停止し Quit しない。C2 は予約時刻に書換済み | Excel 残留。失敗後 1 時間は再実行されない。記録なし | ログ + 終了コード + 多重起動防止 |
| 高 | ID/PASS をシートに平文保存。コメントに固定値 | 漏洩。リポジトリ履歴に残る | 設定外出し。ソース同梱時はコメント削除 |
| 高 | 他の全ブックを保存せずに閉じる | 作業中データ消失 | Python 化で解消 |
| 高 | DDE 成否判定なし。Shell 直後に待機なし | 空の xls を取り込む可能性 | 起動待ち + 出力検証 |
| 中 | SymNavi 終了に Word を使う | Word 必須 | PID / taskkill |
| 中 | 全列テキスト、Excel 経由の型変換 | 日付書式、先頭ゼロ | 型を決めて境界で正規化 |
| 中 | BIFF 固定 | 65,536 行制限 | 規模確認 |
| 中 | Temp 名が日付のみ、xlsm と同一フォルダ | 衝突、読取専用で失敗 | %LOCALAPPDATA%\work に一意名 |
| 中 | Ms2!C にさらに xlsm フォルダを前置 | フルパス指定不可 | 設定で可に |
| 中 | モジュール変数 adoCn 等の共有、fldAccdb の同名ローカル | 再入不可、二次エラー | スコープ内で開閉 |
| 中 | EmptyRangeJudge の End | Excel 非表示のまま停止 | 例外に |
| 中 | AddAccdb 失敗時にファイルが残る | 空の accdb 公開 | 差し替え方式で解消 |
| 低 | エラーメッセージの処理数が i 固定 | 調査が混乱 | ログで解消 |
| 低 | IsMissing を非 Variant に使用 | 常に False（未使用） | 対象外 |
| 低 | adoSQL の SQL 連結 | ' で失敗 | 未使用 |
| 低 | 未使用コード 42 本 | 読解コスト | 対象外 |
| 低 | Excel/ACE/MSCOMCTL のビット数 | TF が動かない可能性 | Python 化で解消 |

## 13. Access → SQLite で確認すべきこと

| 観点 | 現行（Access + ADO/ACE） | SQLite | 対応 |
|---|---|---|---|
| DB 作成 | ADOX（毎回） | `sqlite3.connect` + CREATE TABLE | スキーマを SQL で明示 |
| 接続 | ACE プロバイダ、ビット数依存 | Python 標準 sqlite3。cscript 不要 | 変換 PC は Python 直結 |
| 列型 | 全列 adVarWChar | 動的型付け。DATE 型なし | 引当数量 → REAL、日時 → TEXT(ISO 8601)、番号 → TEXT |
| 識別子 | `[列名]` | `"列名"` | 参照側 SQL 書換 |
| SQL 方言 | DELETE * FROM、TOP、IIf、Now()、&、* ?、Yes/No | DELETE FROM、LIMIT、CASE/iif()、datetime('now','localtime')、\|\|、% _、0/1 | 参照側クエリの棚卸し |
| ページング | PageSize / AbsolutePage / Filter | LIMIT OFFSET / WHERE | |
| トランザクション | BeginTrans / CommitTrans | BEGIN IMMEDIATE … COMMIT。Python は暗黙 BEGIN | 短く 1 トランザクション、executemany |
| 排他 | レコード/ページ単位、laccdb、複数ユーザー編集前提 | DB ファイル単位、ライター 1 つ | 14 章 |
| 文字コード | Unicode | UTF-8 | CP932 を境界で decode |
| Access 特有 | ADOX、GetString、Filter、AbsolutePage、adLockPessimistic、laccdb、リンクテーブル/保存クエリ | なし | 参照側に Access UI があれば移行範囲 |
| 全置換え | 削除 → 作成 → 投入 | (a) 一時ファイル → 差し替え、(b) BEGIN; DELETE; INSERT; COMMIT | (b) は読み手が中途半端な状態を見ない。(a) は開かれていると差し替え失敗 |

### 長時間放置

現行: バッチのため接続は関数内で開閉、Excel ごと終了する。例外は adoRead（未使用）で、Exit Function 経路で接続をモジュール変数に保持し続ける。失敗時は Excel・SymNavi・Word・Temp.xls が残留する。

移行後の方針:

- 接続を保持しない。処理ごとに connect → close。常駐サーバーが DB を開きっぱなしにすると差し替えとバックアップができない。
- 古いデータを持たない。起動時に読んだマスタや一覧をメモリに持ち続けず、都度読むか生成時刻（meta テーブル）で失効。画面に生成時刻を表示。
- セッション切れ・ブラウザ放置: ステートレス設計。二重送信はトークンで防ぐ。ブラウザは定期的に応答確認（基盤 2.9）。
- メモリ・ハンドル・ロック: 長いトランザクションを持たない。cscript 子プロセスは timeout で回収。残留プロセス確認。一時ファイルは %LOCALAPPDATA% に置き起動時に掃除。
- 日付変更・マスタ更新: 日付をファイル名に使わない。マスタは更新時刻で再読込。生成時刻と参照時間帯を決め、生成中に読まれない差し替え方式を選ぶ。

## 14. 複数 PC・共有フォルダ運用

SQLite のロック:

- DB ファイル単位。読み手は複数可、書き手は 1 つ。書込中は読み手も待つ（rollback-journal）。
- 待ち時間は busy_timeout（Python `connect(timeout=)` 既定 5 秒）。超過で `database is locked`。
- ロックが効いていれば同時更新でデータは消えない。消えるのはアプリの read-modify-write（lost update）。BEGIN IMMEDIATE か version 列の楽観ロックで防ぐ。
- WAL は同一ホストの共有メモリ前提。ネットワーク共有では不可。
- SMB 上ではファイルロックが正しく機能しない場合があり、SQLite 公式は破損原因として挙げている。複数 PC から共有上の 1 ファイルに書く構成は避ける。

配置 3 案:

- 案X: ラインPC が共有フォルダの SQLite に直接書く → 非推奨
- 案A: 変換 PC だけが書き、tmp → rename で完成版を差し替え。ラインPC は `mode=ro&immutable=1` で開いてすぐ閉じる → 現行と同じ用途に推奨
- 案B: サーバーPC の Python（http.server + sqlite3）が単独で書き、ラインPC はブラウザ → ラインからの入力が必要になった時

| 確認項目 | 実際 | 対策 |
|---|---|---|
| database is locked | 書込中または長い読取中に timeout 超過 | timeout 10〜30 秒 + 指数バックオフ再試行。トランザクションを短く |
| 同時更新の消失 | ロックが効けば起きない。read-modify-write で起きる | BEGIN IMMEDIATE / 楽観ロック |
| トランザクション | DML で暗黙 BEGIN、commit まで保持 | `with conn:` で囲む。executemany |
| 書込待ち・リトライ | 順番保証なし | 回数と待ち時間を設定値に。諦めたらログと画面 |
| 読取中の書込 | 読み手が長いと書き手がタイムアウト | 読取も短く。全件読むなら案A |
| 共有フォルダの妥当性 | 読取専用・単一ライターなら実用可。複数ライターは非推奨 | 案A。差し替え失敗に備え再試行と世代名 |
| Access のままが良い場合 | ACE は共有上の複数ユーザー編集前提 | ラインが直接書く要件が残るならその部分は Access（VBScript 経由）を残す |

推奨: 案A。移行期間は accdb と sqlite3 を両方出力。ラインからの入力が要件に入った時点で案B。

## 15. Python 移行の技術制約

| 現行機能 | 標準ライブラリ | 方式 | 要検討 |
|---|---|---|---|
| SymNavi 起動 | 可 | subprocess.Popen（PID 保持） | |
| DDE | 不可 | (1) VBScript → Excel.Application → DDEInitiate/DDEExecute（Excel 必要）(2) SymNavi の CLI/バッチ機能を調査 | 最大の技術リスク。先に PoC |
| BIFF 読取 | 不可 | (1) VBScript → ADODB + ACE "Excel 8.0;HDR=Yes;IMEX=1" → TSV (2) Excel COM で CSV SaveAs (3) SymNavi が CSV 保存可なら Excel 不要 | IMEX=1 で全列文字列 |
| SymNavi 終了 | 可 | PID terminate / taskkill | Word 不要 |
| accdb 作成・投入 | 可（SQLite） | sqlite3 + executemany。Access 併存時のみ VBScript → ADODB/ADOX | 二重出力 |
| Excel 出力 | 条件付き | CSV なら可。xlsx は Excel COM | 利用者確認 |
| バックアップ | 可 | os.path.getsize + shutil.copy2 | |
| 1 時間ガード | 可 | タスクスケジューラ + ロックファイル | Workbook_Open 廃止 |
| 進捗表示 | 可 | tkinter または loading.html + 状態 API | 監視レベル |
| 実行記録 | 可 | %LOCALAPPDATA%\<AppId>\runtime + logging | |
| ID/PASS | 条件付き | ACL を絞った config。必要なら ctypes で DPAPI | 運用方針 |
| 文字コード | 可 | CP932 想定。VBScript とはファイル経由（ADODB.Stream UTF-8） | |
| UNC 書込 | 可 | pathlib。到達不能はログ + 終了コード | |

```
Python (標準ライブラリ)
  ├─ subprocess ── cscript.exe ── VBScript ── Excel.Application (COM)
  │                                             ├─ DDEInitiate/DDEExecute → SymNavi.exe → ホストDB
  │                                             └─ （または ADODB + ACE "Excel 8.0"）→ Temp.xls → TSV
  ├─ csv ────────── TSV を読み、型を正規化
  ├─ sqlite3 ────── work/仕掛.tmp.sqlite3 に生成 → 完成後 共有フォルダへ差し替え
  ├─ shutil ─────── バックアップ（90KB 以上）
  ├─ logging ────── %LOCALAPPDATA%\RNEConverter\logs
  └─ tkinter / http.server ── 進捗表示
```

## 16. 確認事項（回答状況）

### 回答済み

| 項目 | 回答 | 反映 |
|---|---|---|
| 起動方法 | 手動 | スケジューラ連携不要。Python 版は起動ファイル実行で即実行。多重起動防止のみ残す |
| SymNavi のコマンドライン機能 | わからない | PoC で確認（`SymNavi.exe /?`、C:\NAVICL 配下のマニュアル）。無ければ VBScript + Excel COM の DDE |
| SQLite の配置 | 案A | 変換 PC だけが書き、完成ファイルを共有フォルダに置く。読み手は読み取り専用 |
| 未提供モジュール | すべて出している | フォームはコードなし、5 関数は存在しない参照（呼ばれないためコンパイルオンデマンドで動いている）。移行対象外 |
| 実データ | accdb 3 本受領 | 6-2 章に反映 |

### 言い直した質問

この 3 つの accdb ファイルは、作られた後に「誰が」「何で」開くか。
(a) 自身が別の Excel マクロで読む / (b) ライン担当者が Access で開く / (c) 別ツールが自動で読む / (d) 今は誰も読んでいない。
理由: 読む側が VBA なら SQLite 化と同時にその VBA も直す必要がある（ACE では SQLite を読めない）。移行期間に accdb も出し続けるかを決めるため。

### 未回答

1. 空値を NULL にするか空文字のままか。
2. 古い行（1987〜88 年、2008 年）をそのまま出すか。
3. ID / PASS の管理方針。コメントの固定値は削除してよいか。
4. Ms1 のバックアップ処理を移行対象に含めるか。Ms1 の実データ。
5. Ms2 に accdb 以外（Excel 出力）の行があるか。
6. 共有フォルダ書込失敗時の通知・再試行。

## 17. 次のステップ（実装前）

1. 言い直した質問と未回答 6 件の回答を受ける。
2. SymNavi 抽出の PoC（コマンドライン出力の有無、無ければ VBScript + Excel COM の DDE）。
3. accdb 3 本の列プロファイルから SQLite の CREATE TABLE（3 テーブル + meta）を生成し、accdb → sqlite3 変換で同じ行数・値になることを確認。
4. 監視レベル（レベル 1〜2）とフォルダ構成を決め、空の状態で起動・停止・ログを確認。
5. app/ 配下に「抽出」「変換」「出力」「配布」を分けて実装。

## 18. Python 実装（sqlite3 出力）

リポジトリ直下に Python 版を実装した（使い方は README.md）。

- SymNavi の DDE と BIFF 読取だけ VBScript（`app/extract/vbs/`）。SQLite 生成・配布・ロック・ログは Python 標準ライブラリ。
- 列型は実値から推定（ISO 日時 TEXT / 先頭ゼロ TEXT / INTEGER / REAL）。`_meta` に生成時刻・行数・型を記録。
- 生成はローカル work に 1 トランザクション、共有フォルダへは tmp コピー → `os.replace` で差し替え。失敗時は世代ファイル + `.current.json`。
- 単一ライター（案A）。多重起動防止はローカルロック + 共有ロック。WAL は設定検証で拒否。
- 検証: 単体テスト 10 件成功。実データ 3 本（引当 1,492 / ロット 1,928 / オーダー 5,956 行）を TSV 経由で sqlite3 に変換し、値の不一致 0。引当と受注の結合 1,276 行。
- 未検証: SymNavi の DDE と ACE による xls 読取（Windows でのみ確認可能）。

次のステップ: Windows で `start.bat --only SIKAHIKINOW` の PoC、`tools/accdb_to_sqlite.py --accdb` で現行 accdb との突き合わせ。

### 18-2. 追加回答と設定タブ（2026-09-28）

- 参照側は「いろいろなツール」→ Python は sqlite3 直読み。Excel/VBA/Access は ACE で SQLite を読めないため、SQLite ODBC ドライバか、CSV 併出力（設定タブ、既定 cp932）で対応。
- 空値は空文字（既定のまま）。RNE 名は仮名で OK。
- ツールに「実行」「設定」タブを追加（`app/gui.py`、`Start.vbs` は `--gui` で起動）。設定タブは出力先・参照先・RNE 一覧・認証を編集し、`config/*.json` と `%LOCALAPPDATA%` の credentials.json に保存する（`app/config_store.py`、テスト付き）。
- 検証: 単体テスト 13 件成功。仮想ディスプレイ上で GUI の設定保存と実行（sqlite3 + csv の配布）を確認。

### 18-3. python-web-tools との整合（2026-09-28）

梱包資材総合ツール（ViVio-Hellon/python-web-tools）は仕掛台帳を sqlite3 のまま読む。`config.LOT_DB_FILES` = SIKALOT / SIKAHIKI / SIKAODR（.sqlite3、NOW なし）、テーブル「仕掛」、列名は RNE の半角カナのまま、型は向こうで変換、UTF-8、WAL 不可、読むときは手元に写してすぐ閉じる。本ツールの出力名の既定値を SIKALOT / SIKAHIKI / SIKAODR に変更。仕掛ロットは 2026-09-24 以降の RNE（BOX最終実績_* 列あり）が前提で、受領した accdb は旧形式。CSV 併出力は既定で有効にした（Excel/VBA 向け。梱包資材総合ツールは使わない）。

### 18-4. 進捗表示（2026-09-28）

実行タブに全体バー・現在処理バー・経過時間・RNE ごとの状態一覧（待機/処理中/完了/失敗、行数、秒）を追加。段階ごとの割当は 抽出 0〜45% / 変換 45〜55% / SQLite 生成 55〜85% / 配布 85〜100%。抽出中は cscript の標準出力を逐次読み（接続・保存待ち・500 行ごとの読込）、SQLite 書込は 500 行ごとに報告する。テスト 16 件成功。

### 18-5. 長時間放置・2重起動・複数起動の点検（2026-09-28）

点検で見つけて直した点:

- 共有フォルダ（UNC）を読み取り専用 URI で開くと `file://サーバ名` が authority と解釈されて開けない（python-web-tools が現場で踏んだ不具合と同じ）。`app/store/uri.py` で `file:////サーバ/共有/...` 形式にした。
- 画面を開いたまま日付が変わるとログが前日のファイルに書かれ続けた → TimedRotatingFileHandler（midnight、14 日保持）。
- 画面を開いたまま設定を変えても実行に反映されなかった → 実行ボタンで設定・認証を読み直す。
- ログ欄が無限に伸びた → 2,000 行で切り詰め。
- 窓を 2 つ開けた → `gui.lock` で 2 つ目は案内して終了。実行の重複は従来どおり `app.lock`。
- 実行中に窓を閉じると SymNavi / cscript が残った → 子プロセスを登録して中断時と終了時に kill。中断は次の RNE に進む前に止まり、last_run.json に記録。

問題なしと確認した点: 実行ごとに接続を開閉し保持しない、共有ロックは処理後に必ず解放、残骸ロックは PID / 経過時間で回収、ブラウザは使わないので該当なし。テスト 22 件成功。

### 18-6. タブを複数開いた状態での送受信テスト（2026-09-29）

実行中に設定タブを操作する状況を仮想ディスプレイで再テスト（tests/manual/gui_tabs_check.py）。結果: 実行中の設定保存は JSON に反映され進捗は止まらない、実行ボタン連打は無視され処理スレッドは 1 本、実行中の処理は開始時の出力先へ完了、次の実行から新しい出力先が使われる、キューの取り残し 0。改善 1 件: 「設定を再読込」が未保存の入力を黙って破棄していたため確認を出すようにし、未保存の変更は実行に使われない（保存済み設定で走る）ことを明確にした。

### 18-7. ブラウザの画面へ移行（2026-10-01）

利用者の指摘（設定はブラウザの画面で入れたい）を受け、基盤仕様書に沿ってブラウザ画面を標準にした（`app/web/`、標準ライブラリの http.server のみ）。Start.vbs → サーバー起動 → 応答確認 → ブラウザで画面。多重起動時は既存の画面を開く。実行状態はサーバーに 1 つで全タブ共有、設定は revision で競合を検出、トークンと Host で他サイトからの操作を拒否、無操作 30 分で自動終了、stop.bat で正常終了。コンソールで ID を聞く動作は撤去した。

検証: 単体テスト 36 件（API を 2 クライアントで叩く 12 件を含む）、実ブラウザ（Chromium）で 2 タブを開いた操作試験 21 項目すべて成功。試験で見つけて直した点: 再起動後に開きっぱなしのタブがトークン切れを「接続できない」と扱い続けた（自動で読み直すよう修正）、サーバー停止中のタブ切替で取得失敗が未処理だった、ボタンの折り返し。

### 18-8. データ確認タブ（2026-10-01）

作った sqlite3 の中身を画面で見られるようにした（読むだけ）。出力名は RNE 一覧のものに限り、任意のファイルは開かない。絞り込みはどの列でも、並び替えは見出しクリックで、文字で入った数値も数値の大きさで比べ、空欄は昇順・降順とも最後（`app/store/browse.py`）。配布先に届かない時はこの PC の控えを読む。単体テスト 42 件、ブラウザ試験 25 項目すべて成功。実データ（SIKALOT 1,928 行 134 列）で並べ替え約 1 秒。

### 18-9. 起動の速さ・起動中の進み具合・RNE ファイルの個別指定（2026-10-01）

- 起動が遅い原因の筆頭: 起動確認（127.0.0.1 への応答確認）が Windows のプロキシ設定に従い、社内プロキシへ送られて失敗し続けていた（最大約 30 秒待ってからブラウザが開く）。プロキシを通さない確認に変更。
- 起動中の表示: Start.vbs が Python より先に待機画面（`%LOCALAPPDATA%\RNEConverter\runtime\loading.html`）を開く。Python は段階ごとに `boot_state.js` を書き、待機画面が段階・%・経過秒数を表示、準備ができたら画面へ移る。2 回目の起動も待機画面から既存の画面へ移る。
- 実行前の確認で共有フォルダが遅い時は 5 秒で打ち切り「応答がありません」と出す（画面を開くたびに待たされない）。
- RNE 一覧で RNE ごとにファイルを指定（名前だけ＝RNE フォルダの中、フルパス可）。各行に実際の場所と有無を保存前に表示。
- 検証: 単体テスト 50 件、ブラウザ試験 2 本（2 タブ 25 項目、起動と RNE 指定 10 項目）すべて成功。手元では起動から画面表示まで約 0.5〜0.9 秒。

### 18-10. 実機で「SymNavi の保存待ち」で止まった件（2026-10-01）

実機ログ: DDE 接続 1 秒、Open と Save の命令は成功、その後 xls が作られず 300 秒の待ちに入った。旧 VBA は Save の直後に「ActiveWorkbook が自分でなければ SaveAs」しており、SymNavi が結果を Excel のブックとして渡すことがあると読める。対応:
- 待ちの間、毎秒「ファイル」「ツールの Excel のブック」「開いている Excel の未保存 Page1 ブック」を確かめ、見つけ次第受け取る（以前は 300 秒待った後にツールの Excel だけ確認）。[Close()] は受け取ってから送る。
- 保存先を短いパス（8.3 形式のフォルダ＋<出力名>.xls）に。SymNavi の起動を旧 VBA と同じ「最小化・フォーカスあり」に。
- 進み具合を日本語で（経過秒数 / 上限）、時間切れ・接続失敗・RNE を開けない時は確かめる点を含む理由を出す。
- 実機（Windows + SymNavi）での確認が必要。

### 18-11. 実機で SymNavi が結果を返さなかった件の記録（2026-10-02）

実行記録（SIKAHIKI、中断まで 59 秒）: SymNavi.exe は起動していた（中断で終了させるまで動作）。DDE 接続は起動から 1 秒、`[Open]` と `[Save]` は同じ瞬間に返り、その後 50 秒間 xls もブックも現れなかった。旧 VBA では保存に 15〜30 秒かかっていたので、命令が受け流された疑いが強い。EXCEL.EXE は 1 → 2 に増えた（中断で cscript を止めた結果、ツールの見えない Excel が残った不具合）。対応:
- SymNavi の画面が出るまで（最大 15 秒）待ってから命令を送る。出なかった場合は以降の RNE では待たない。
- 実行中、SymNavi.exe と同じフォルダの exe と EXCEL.EXE の画面の出入り（題名・クラス・最小化）をログに書く。小窓（#32770）が出たら進捗の欄に題名を出す。
- symnavi_dde.vbs が自分の Excel の hwnd を出力し、Python が PID を控えて、中断・時間切れ・終了時に必ず終了させる。
- 実行記録に「画面のある Excel の数」を加え、EXCEL.EXE の数との差（見えない Excel）を事実として出す。
- 分析: 開く・保存の指示が接続から 2 秒未満で返り、結果も無い時に「受け流された疑い」を事実に出す。中断（CAN-001）が抽出中なら SYM-004 の候補も出す。
- ログの SymNavi 起動行から ID も伏せる（パスワードに加えて）。

### 18-12. SymNavi との DDE から Excel を外した（2026-10-02）

「Excel は要らないのでは」という指摘を受けて見直した。旧 VBA が Excel を使っていたのは、DDE の送り手（クライアント）が Excel だったからで、データの受け渡しには使っていない。Python 標準ライブラリの ctypes から Windows の DDEML（user32.dll の DdeInitialize / DdeConnect / DdeClientTransaction）を直接呼べるので、Excel も symnavi_dde.vbs も不要になる（解析の初版で「標準ライブラリ不可」としたのは誤り）。
- 既定は `symnavi.dde_client = "python"`（直接）。`"excel"` で旧方式に戻せる（比較・切り分け用）。
- 命令ごとに結果が分かる: 受け付け（DDE_FACK）/ 忙しい（DMLERR_BUSY → 1 秒おきに送り直し）/ 処理しなかった（DMLERR_NOTPROCESSED → SYM-004 として即終了）/ 時間切れ。旧 VBA のコメントにあった「成功したか判断できない」問題が解ける。
- 保存の命令は SymNavi が返答するまで（保存完了待ち秒数まで）待つ。待つ間はこのスレッドのメッセージを流す（DDE の一斉呼びかけを止めないため）。
- 文字コードは ANSI（日本語 Windows では cp932）で送る。SymNavi のような古いアプリと同じ。
- xls の読み取りは従来どおり ACE（xls_to_tsv.vbs、ADODB）。Excel 本体は起動しない。
- 未検証: 実機の SymNavi が DDEML 直接の命令にどう返答するか。

### 18-13. 実機: SymNavi は起動直後の命令を NOTPROCESSED で断っていた（2026-10-02）

連携方式「直接」で実行した記録（3 本とも SYM-003）: SymNavi の起動 0.5〜1 秒で小窓「Navigator クライアント」（#32770）が出て、その 2 秒後に接続・開く命令を送ると、即座に NOTPROCESSED が返った。3 本とも同じなので RNE ではなく SymNavi の状態の問題。Excel 経由でも同じ断りが起きていたが、Excel はそれを伝えないので「受け付けたのに結果が来ない」ように見えていたと考えられる（18-11 の記録と合う）。対応:
- 開く・保存の命令が BUSY / NOTPROCESSED で断られたら、起動待ち秒数まで 1 秒おきに送り直す（何回目・何秒後に通ったかをログへ）。待つ間は「SymNavi の準備ができるのを待っています」と表示。
- 小窓の中の文字（ラベル・ボタン。入力欄は読まない）をログに残す。ID / パスワードと同じ文字列は伏せる。
- 実行記録のログ行に出力名を付け、別の RNE の行が事実に混ざらないようにした。
- 実行前の確認に「見えない Excel が残っている」を出し、画面から終了できるようにした（実行中は不可）。

### 18-14. 起動の待機画面が「Python を起動しています」で止まる（2026-10-21）

実機で待機画面が 3%（Python を起動しています）のまま進まず、一方でサーバーは起動していた（ログ「画面を開始しました」）。原因は Microsoft Store 版 Python の AppData 振り替え（docs/02 8 章）。Start.vbs が boot_state.js を消してから Python を起動し、Python が新しく作った boot_state.js は Python 専用の場所に振り替えられ、ブラウザの待機画面から見えなかった（既にあるファイルの書き換えは本来の場所に入る）。対応:
- Start.vbs は boot_state.js を消さずに作っておき、Python はそれを**その場で書き換える**（一時ファイル＋差し替えをやめた）。
- 待機画面は 1 秒ごとにツールのサーバー（`http://127.0.0.1:8741〜8750/boot.js`）に直接問い合わせ、応答があればすぐ画面へ移る。ファイルが届かなくても画面に進む。90 秒を過ぎても問い合わせは続ける（5 分まで）。
- あわせて、配布先の共有フォルダに届かない時に「データ確認」が 500 になっていた（`is_file()` が False でなく WinError 59 を出す）のを直した。届かない時は控えを読む／「応答がありません」と出す。実行前の確認も同様。

### 18-15. Start.vbs と start.bat で起動の見え方が違った件（2026-10-21）

利用者から「Start.vbs はロードで止まったまま、start.bat は起動した。Start.vbs の後に start.bat をやったから起動したように見えただけか」。その通り:
- Start.vbs は待機画面が起動を見届けて画面に移る方式で、Store 版 Python では見届けられずに止まっていた（18-14）。裏では Python（画面のサーバー）は起動していた。
- start.bat は Python が自分でブラウザを開く方式。2 回目の起動として、Start.vbs が起動した画面をそのまま開いただけだった（ログの「画面を開始しました」は 1 回だけ）。
あわせて見つけた落とし穴: フォルダを新しい版に入れ替えても、古い版の画面が残っていると 2 回目の起動はその古い画面を開くだけで、**古いコードで試すことになる**（版番号 0.2.0 は変わらないので区別もできなかった）。対応:
- app フォルダの中身から指紋（build、8 桁）を作り、画面右上・ログ・実行記録・履歴に出す。
- 2 回目の起動で、動いている画面の build が違えば、古い画面に終了を頼んで新しい版で起動し直す（実行中は入れ替えず、その旨をログに残す）。

### 18-16. 設定が毎回消える・実行記録が見つからない・何が要るか分からない（2026-10-21）

利用者から「実行記録が見つかりません」「参照と出力に何が必要か分からない」「毎回（設定が）消える」。
- 設定が消える: 画面で保存した設定をツールのフォルダの `config/` に書いていたため、新しい版の zip で入れ替えるたびに既定に戻っていた。
- 記録が見つからない: 記録を `%LOCALAPPDATA%` に置いていた。Store 版 Python の振り替えで、見える・見えないが起動のしかた（Store 版か、別の Python か）や版の更新で変わりうる。一覧（index）には残っていても本体のファイルが見えないことがあった。
対応:
- データの場所を `%USERPROFILE%\RNEConverter`（`RNE_CONVERTER_HOME` で変更可）にした。AppData にもツールのフォルダにも置かない。Start.vbs・待機画面も同じ場所を使う。以前の `%LOCALAPPDATA%\RNEConverter` の認証・ログ・記録・控えは初回に写す。
- 設定は「ツールの config = 既定値」「データの場所の config/settings.json = 変えた項目だけ」「rne_list.json = 画面で保存した一覧」に分けた。入れ替えても消えず、変えていない項目には新しい版の既定値が効く。
- 履歴: 一覧に残っていて本体が無い記録は、要約だけを表示する（エラーにしない）。
- 実行タブ「入力と出力」・設定タブ「必要なもの」: RNE ファイルのフォルダ、SymNavi.exe、ログイン、出力先（書けるか）と、RNE ごとに「使う RNE ファイル（有無）→ 作られるファイル」を一覧する。

### 18-17. 生成を並べて走らせる（2026-10-21）

利用者から「SymNavi の作業は直列でいいが、生成は並列でいいのでは」。対応:
- SymNavi からの取り出し（`extract_rne`）は 1 本ずつ（DDE の相手は PC に 1 つ、同じ ID の同時ログインも避ける）。
- 取り出し済みの RNE の変換・SQLite 生成・配布（`build_rne`）は、別のスレッド（最大 2）で次の取り出しと並べて進める。設定 `output.parallel_build`（既定 true）。
- 配布（共有フォルダのロック）だけはプロセス内でも 1 本ずつ（同じプロセスの生成どうしが共有ロックを取り合って「別の PC が配布中」にならないように）。
- 全体 % は RNE ごとの進み具合の平均にし、並べても逆戻りしない。中断は生成の前・配布の前で止める。
- 実行記録のログ行は、スレッドごとに「どの RNE の行か」を付ける（並べた生成の行が別の RNE の行に混ざらない）。
- Python は計算を同時に 1 つしかしないので、生成どうしは速くならない。速くなるのは「SymNavi を待っている間に、前の RNE の生成を済ませる」分。

### 18-18. SymNavi の結果は中身で読み方を決める。xls は Python で読む（2026-10-21）

実機で SQLite 生成が「the query contains a null character」、列名「ﾐﾏ爍ｱ」で失敗。SymNavi はタブ区切り（TXT）を指定しても Excel 97-2003 で保存していた（「ﾐﾏ爍ｱ」は xls の先頭 8 バイト）。詳細は `docs/02_Navigator調査.md` 10 章。対応:
- 保存結果の先頭を見て、xls なら xls、テキストならテキストとして読む（指定・拡張子は信じない）。
- xls（BIFF8）を Python 標準ライブラリだけで読む（`app/transform/xls_reader.py`）。ACE・Excel・追加ライブラリは不要。Windows で読めない xls の時だけ ACE（xls_to_tsv.vbs）を予備に使う。
- 既定の保存形式を旧 VBA と同じ BIFF に戻した。

### 18-19. 出力するファイルを選ぶ（2026-10-21）

実機で 3 本とも配布まで成功。利用者から「.sqlite3 だけでいい。.csv・.current.json は要らない。出力ファイルを選べるように」。対応:
- 設定 →「出力するファイル」に `.sqlite3`（`output.write_sqlite`、既定オン）・`.csv`（`output.also_write_csv`、既定オフ）・`.current.json`（`output.write_pointer`、既定オフ）を並べた。SQLite か CSV のどちらかは必須。
- `.current.json` を書かない設定の時は、前に書いた `.current.json`（このツールの形式のもの）を次の配布で消す。古い世代ファイルを指したまま残ると、読む側が古いデータを見るため。前に置いた `.csv` は消さない（利用者が手で消す）。
- 差し替えできず世代ファイル（`<出力名>.<時刻>.sqlite3`）にした時、`.current.json` を書かない設定なら「読む側は古いファイルを見たまま」とログに残す。
- 「キー列」は SQLite の索引を作る列（任意）。空でも出力の中身は同じ。画面に説明を足した。

### 18-20. SymNavi を 1 回だけ起動して、すべての RNE を続けて処理する（2026-10-21）

これまでは RNE ごとに SymNavi を起動・ログインし、終わったら閉じていた（1 本あたり起動待ち・ログイン・閉じる待ちで 10〜15 秒）。対応:
- 1 回の実行の最初の RNE で SymNavi を起動し、DDE の会話もそのまま持ち続ける。2 本目からは `[Open]` → `[Save]` → `[Close()]` だけを送る。`[Close()]` は開いた RNE（文書）を閉じる命令で、SymNavi 本体は閉じない（旧 VBA も本体は Word の Tasks で別に閉じていた。実機でも `[Close()]` の後に同じ SymNavi へ Excel 経由で接続できている）。
- 取り出しが全部終わったら、生成の終わりを待たずに SymNavi を閉じる（`run_job` の最後で `close_session()`）。
- 続けて使ってよいのは、SymNavi 自体が応答している失敗の後だけ（RNE が無い・保存できない小窓・結果の読み取り失敗）。時間切れ・接続できない・SymNavi の終了の後は閉じ、次の RNE で起動し直す。
- 続けて使った SymNavi が開く命令を受け付けない時（前の RNE の小窓が残っている等）は、15 秒で見切って起動し直し、その RNE をやり直す。その実行の残りは 1 本ごとに起動する。
- 設定 `symnavi.reuse_session`（既定オン。設定 → 参照先 → 詳細）でオフにすると、従来どおり RNE ごとに起動する。
- なぜなぜの事実に「起動済みの SymNavi を続けて使った（n 本目）」を出す。

### 18-21. SymNavi の画面を最小化に戻す・ツール側の待ちを短くする（2026-10-21）

実機で 4 本とも成功（抽出 11 / 30 / 12 / 6 秒、変換・生成・配布はどれも 1 秒以下）。利用者から「SymNavi が今回は前面に出ていた」「もう少し速く」。

画面が前に出た理由: SymNavi（MFC 製）は「最小化で起動」の指定を最初の画面表示にしか使わない。続けて RNE を開くと、そのたびに画面を元の大きさに戻して前に出す。RNE ごとに起動していた時は毎回最小化で起動していたので見えなかった。対応:
- RNE を開いた直後と、「処理中」の小窓が閉じた後に、SymNavi の本体の画面を前を奪わずに最小化に戻す（SW_SHOWMINNOACTIVE）。
- Windows は画面を最小化すると、その画面の小窓も隠す。見張りは「持ち主が最小化されているため隠れている小窓」も見つけるようにした（「処理中」・エラーの小窓を見落とさない）。

速さ: 抽出の大半は SymNavi とサーバの問い合わせの時間で、ツールからは短くできない。ツール側の固定の待ちを短くした（1 本あたり約 2〜3 秒）:
- 保存の確認: 1 秒ごと・同じ大きさ 2 回（最短 2 秒）→ 0.25 秒ごと。保存の命令が受け付けられた時は 0.25 秒、そうでなければ 0.75 秒大きさが変わらず、かつ SymNavi がファイルを閉じていれば（Windows では共有なしで開けるか）書き終わりとみなす。xls を読めなかった時は 1 秒おいて 1 度だけ読み直す。
- 「処理中」の小窓が閉じた後の待ち 1 秒 → 0.3 秒。見る間隔 0.5 → 0.25 秒。
- 起動して画面が出てからの待ち 2 秒 → 0.5 秒。断られた命令の送り直し間隔 1 → 0.5 秒。
- 抽出の内訳（起動・画面待ち / 接続・ログイン / 開く / 問い合わせ / 保存の指示 / 保存の確認 / 読込）をログとなぜなぜの事実に出す。次に速くする所を実機の数字で決めるため。

### 18-22. SymNavi の結果をクリップボードで受け取る（試験）と「比べる」（2026-10-22）

実機の内訳で、残りの時間の大半は SymNavi が xls を書く時間と分かった（SIKALOT 23 秒）。富士通のマクロも使う `[Copy()]` で受け取る方式と、3 通りで取り比べる「比べる」を足した。詳細は `docs/02_Navigator調査.md` 11 章。既定はこれまでどおりファイル（xls）。
あわせて、生成を並べた時にまれに落ちる試験（中断の記録）を、並べずに確かめるようにした（2 本目の生成が先に中断を起こすことがあった）。

実機で比べた結果（`docs/02_Navigator調査.md` 11-1）、クリップボードはファイルより遅く値の書式も違ったため、既定のファイル（xls）を続ける。画面の説明もそのように直した。

### 18-23. ログの保存先にツールのフォルダを作り、ファイル名にツール名を入れる（2026-10-23）

利用者から「ログの保存先にはいろいろなツールが書いていて、どのツールのものか分からない。ファイル名にツール名を入れる・ツール名のフォルダを作ってその中に書く、の両方を」。対応:
- 設定した保存先の下に `RNEConverter` フォルダを作って書く（`config.log_folder`）。保存先がデータの場所の中（既定 `{DATA}/logs`）か、すでに `RNEConverter` という名前ならフォルダを足さない。設定画面の「実際のフォルダ」に足した後の場所を出す。
- 実行記録の名前にもツール名を入れた: `runs\<YYYYMM>\rneconverter_<実行番号>.json`、`runs\rneconverter_index_<PC名>.jsonl`（テキストログは前から `rneconverter_<PC名>_<日付>.log`）。
- 以前の置き方（保存先の直下の runs・ツール名の無い名前）は、履歴タブで引き続き読み、保持日数を過ぎたら消す。移動はしない（ほかの PC が古い版で書いている間も、両方が見える）。

### 18-24. ログの置き場所と名前を「ログの決まり」（日報複合ツールに合わせる）にそろえる（2026-10-24）

利用者から全ツール共通の決まりが示された（出力パス\<ツールID>\、ツールID は半角英小文字、ファイル名は <ツールID>_ で始め PC 名を入れる、届かない時は端末の logs\<ツールID>\、前の場所のログは移さない・消さない・もう書かない（読むだけ）、ほかのツールのファイルは読まない・消さない）。18-23 との違いを直した:
- フォルダ名を `RNEConverter` → ツールID `rneconverter`（半角英小文字）。データの場所の中でも例外を作らず、常に `<出力パス>\rneconverter\`。
- この端末のログも `<データの場所>\logs\rneconverter\`（`AppPaths.logs`）。落ちた時の手がかりも `rneconverter_crash_<PC名>.log`（前は `crash.log`）。
- 18-23 で入れた「前の場所の古いログも保持日数で消す」をやめた。片付けは今の場所の、この端末の分だけ。前の場所（出力パス・logs の直下の runs、`RNEConverter` フォルダ）は履歴で読むだけ。
- 一覧にあった `記録_<PC名>_<日付>.jsonl`・`出来事_<日付>_<PC名>.jsonl` は、このツールが書いたものではない（このツールは書いていない）。

### 18-25. スリープから戻った後、画面がツールにつながらない（2026-10-26）

利用者から「『ツール（サーバー）に接続できません…再接続を試みています』のまま、スリープ解除後に再接続できない」。
原因: ツール（サーバー）は「画面から 30 分問い合わせが無ければ自動で終わる」作りだった。スリープ中も時計は進むので、
復帰した瞬間に 30 分を過ぎたと判断して終わっていた。また、ブラウザが裏のタブを眠らせる（Edge のスリープタブ等）と問い合わせが止まり、
30 分で終わっていた。終わったツールは画面からは起動できないので、画面は再接続を試み続けるだけだった。対応:
- サーバー: 見張り（15 秒ごと）の間に 90 秒を超えて時間が飛んだら、スリープから戻ったとみなし、そこから数え直す（ログに残す）。
- サーバー: 画面が閉じる時（pagehide）に `navigator.sendBeacon('/api/bye')` で知らせる。全部閉じたら 2 分待って終わる（再読み込みはこの間につながる）。
  画面が開いたまま問い合わせが来ない時（眠らせたタブ）は、`server.idle_exit_minutes`（既定 30 → **720 分 = 12 時間**）待ってから終わる。実行中は終わらない。
- 画面: 戻った時（focus / resume / pageshow / online）にすぐ問い合わせる。しばらく試してもツールが応答しない時は、
  「ツールが終了しています。Start.vbs をもう一度ダブルクリックしてください。起動すれば、この画面は自動でつながります」と出す。起動し直したら自動で読み直す。
- 画面の試験 `tests/browser/reconnect.js` を追加（ツールが終わる → 案内 → 起動し直す → 自動でつながる → 画面を閉じたらツールに届く）。

### 18-26. 拡張 API（SymNaviA.dll）で測る「拡張 API と比べる」（試験、2026-10-28）

利用者から「拡張 API なら相当速くなるはず」。10/22 の「比べる」を見直すと、クリップボードで全データを受け取った後の 2 回目・3 回目の保存（CSV 指定・xls）もそれぞれ約 19 秒かかっていた。時間は「サーバからの受け取り」ではなく、保存のたびに SymNavi の中でかかっている（書式づくり・書き出し、または取り直し）。1 行ずつ値を取る API ならこれを通らずに済む可能性があるので、実機で測る仕組みを作った（`docs/02_Navigator調査.md` 12-2・12-6 章）。
- 受け取り方に「拡張 API と比べる」（`symnavi.receive = api_compare`）を追加。実行の最初に、SymNavi の画面を起動する前に、全 RNE を拡張 API で実行して各段階（ログイン・開く・実行・取り込み・読み出し）の時間を測る。その後は今の方式で取り出し、RNE ごとに「API と比べる」の行（時間・行数・列数・値の違い）をログと履歴に残す。出力は今の方式のまま。測れなくても実行は止めない。
- 仲介役は Windows 標準の 32 bit PowerShell（`SysWOW64\WindowsPowerShell\v1.0\powershell.exe`）。`app/extract/ps/navi_api.ps1` が Add-Type（P/Invoke）で `C:\NAVICL\Rtl\SymNaviA.dll` を呼ぶ。実行ポリシーで止まらないよう、短い起動文（-EncodedCommand）で本体を読み込んで実行する。パスワードはコマンドの引数ではなく子プロセスの環境変数で渡す。何も出力せずに止まっても 900 秒で止める。

### 18-27. 取り出しを拡張 API にする（2026-10-28）

実機の 3 回の測定（`docs/02_Navigator調査.md` 12-7〜12-9）で、拡張 API は 4 本 15.6 秒（画面の方式 49 秒）、値・行数・列数・列名とも画面の方式と同じと確かめた。受け取り方「拡張 API」を既定にした。
- 流れ: 実行の最初に 32 bit PowerShell で 1 回ログインし（`NaviOpenSession` → `NaviConnectResourceNoAuth` → `NaviConnectOracle`）、RNE ごとに 開く → 実行 → 取り込み → 全行読み出し → 列名。Python が列名付き・数の書き方をそろえた TSV にし、以降（型・SQLite・配布）は今までと同じ。
- 守り: 列名の数・行数が合わない、または失敗した RNE だけ、SymNavi の画面（DDE）で取り出す（画面はその時まで起動しない）。拡張 API 自体が使えない（PowerShell・DLL が無い、ログインできない）時は全 RNE を画面で取り出す。
- 「拡張 API と比べる」は確かめ用に残す（RNE を変えた時など）。

### 18-28. 「起動中ですが、画面に接続できません」から抜け出せない（2026-11-03）

利用者から「起動できない。stop.bat も効いているか分からない」。2 回目の起動のログは「起動中の画面に接続できません（すでに終了している可能性）」。
原因の見込み: 画面のサーバーは起動時に `runtime\web.lock` に PID を書き、次の起動はその PID が生きていれば「起動中」とみなしていた。18-25 で、開いたままの画面では 12 時間まで終わらないようにしたため、サーバーが動いたまま PC の終了・再起動になり、ロックが残りやすくなった。Windows は PID を使い回すので、再起動後に別のプログラムが同じ番号になると、いつまでも「起動中」と判断し、接続できずに止まる。stop.bat も「接続できない」で終わり、ロックを片付けなかった。対応:
- ロックにプロセスの起動時刻も書く（`started`）。次の起動は PID と起動時刻の両方が合う時だけ「起動中」とみなす。起動時刻の無い前の版のロックは、ロックを書いた時刻より後に起動したプロセスなら使い回しとみなす（別のプログラムを終わらせない）。
- 2 回目の起動で、ロックの持ち主が本当に前回のこのツールなのに 5 秒応答しない時は、終わらせてロックと接続先の記録を片付け、起動し直す（`_end_unresponsive`）。
- stop.bat も、応答しない時は同じように片付ける（応答しない前回の画面は終わらせ、持ち主がいなければ記録だけ消す）。
