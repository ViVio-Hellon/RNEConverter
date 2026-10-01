"""ブラウザ画面（基盤仕様書のレベル2: 長時間処理アプリ）。

標準ライブラリの http.server だけで動く。127.0.0.1 にだけ待ち受ける。

    server.py        Webサーバー・API・多重起動の判定・自動終了
    state.py         実行中の状態（全タブで共有）とログの保持
    settings_api.py  画面の設定フォーム ⇔ config/*.json
    checks.py        実行前の確認（RNE があるか、配布先に届くか…）
    static/          画面（HTML / CSS / JS）
"""
