"""Python 側の起動開始点（基盤仕様書 2.5）。

アプリ本体を読み込む前に実行環境を整える:
- Python のバージョン確認
- pycache をユーザー別ローカル領域に置く（共有配置でもアプリ本体側を汚さない）
- sys.path にアプリ本体を追加
失敗した時は、確認すべきログの場所を表示して終了コードを返す。
"""
import os
import sys
from pathlib import Path

MIN_PY = (3, 8)


def main() -> int:
    if sys.version_info < MIN_PY:
        msg = f"Python {MIN_PY[0]}.{MIN_PY[1]} 以上が必要です（現在 {sys.version.split()[0]}）"
        if "--bridge" in sys.argv[1:]:   # デスクトップ版: 理由を窓に出してもらう（やりとりの形で 1 行）
            import json
            sys.stdout.write(json.dumps({"event": "fatal", "message": msg, "hint": "", "log_dir": ""}, ensure_ascii=False) + "\n")
        else:
            print(msg)
        return 2
    root = Path(__file__).resolve().parent
    local = os.environ.get("LOCALAPPDATA")
    if local:
        sys.pycache_prefix = str(Path(local) / "RNEConverter" / "pycache")
    sys.path.insert(0, str(root))
    bridge = "--bridge" in sys.argv[1:]
    writer = None
    if bridge:
        # デスクトップ版: 標準出力は exe とのやりとりに使う。**何よりも先に**守る（app/bridge_io.py）
        from app import bridge_io
        writer = bridge_io.FrameWriter(bridge_io.protect_stdout())
    else:
        from app import bootstate  # 軽い（標準ライブラリだけ）。待機画面に段階を知らせる
        bootstate.write("アプリを読み込んでいます", 25)
    try:
        from app.main import main as app_main
    except Exception as e:  # noqa: BLE001
        msg = f"アプリの読込に失敗しました: {type(e).__name__}: {e}"
        print(msg)
        if writer is not None:
            writer.event("fatal", message=msg, hint="ツールのフォルダが壊れていないか確かめてください。", log_dir="")
        else:
            bootstate.write("起動できませんでした", 25, error=msg)
        return 2
    return app_main()


if __name__ == "__main__":
    sys.exit(main())
