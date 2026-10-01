"""ブラウザ試験の作業フォルダを作る。アプリ本体を写し、抽出方式を tsv_dir にして試験用の TSV を置く。

    python tests/browser/prepare.py <作業フォルダ>
"""
import json
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FIXTURE = ROOT / "tests" / "fixtures" / "SAMPLE.tsv"


def main() -> int:
    work = Path(sys.argv[1] if len(sys.argv) > 1 else Path.cwd() / "rne_webtest").resolve()
    if work.exists() and any(work.iterdir()):
        print(f"作業フォルダが空ではありません: {work}")
        return 2
    app = work / "app"
    shutil.copytree(ROOT, app, ignore=shutil.ignore_patterns(".git", "__pycache__", "tests"))
    for d in ("share", "local"):
        (work / d).mkdir(parents=True, exist_ok=True)
    (app / "rne").mkdir(exist_ok=True)
    for n in ("SIKAHIKINOW", "SIKALOTNOW", "SIKAODRNOW"):
        shutil.copy(FIXTURE, app / "rne" / f"{n}.tsv")
        (app / "rne" / f"{n}.RNE").write_text("x", encoding="utf-8")
    p = app / "config" / "settings.json"
    cfg = json.loads(p.read_text(encoding="utf-8"))
    cfg["extract"]["mode"] = "tsv_dir"
    cfg["output"]["save_dir"] = str(work / "share")
    cfg["output"]["replace_wait_sec"] = 0
    cfg.setdefault("server", {}).update({"port": 8761, "open_browser": False})
    p.write_text(json.dumps(cfg, ensure_ascii=False, indent=2), encoding="utf-8")
    print(work)
    return 0


if __name__ == "__main__":
    sys.exit(main())
