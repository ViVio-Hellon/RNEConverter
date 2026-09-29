"""手動テスト: 実行中に設定タブを操作しても送受信が壊れないことを確認する。

実行: xvfb-run -a python3 tests/manual/gui_tabs_check.py（Windows では python tests\\manual\\gui_tabs_check.py）
"""
import json, shutil, sys, tempfile, time, threading
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent.parent.parent))
from app.paths import AppPaths
from app.logsetup import setup_logging
from app import gui, config_store, main as app_main

tmp = Path(tempfile.mkdtemp())
root = tmp / 'app'; (root / 'config').mkdir(parents=True); (root / 'rne').mkdir()
share = tmp / 'share'; share.mkdir(); share2 = tmp / 'share2'; share2.mkdir()
for n in ('A', 'B', 'C'):
    shutil.copy(Path(__file__).resolve().parent.parent / 'fixtures' / 'SAMPLE.tsv', root / 'rne' / f'{n}.tsv'); (root / 'rne' / f'{n}.RNE').write_text('x')
cfg = json.loads((Path(__file__).resolve().parent.parent.parent / 'config' / 'settings.json').read_text(encoding='utf-8'))
cfg['output']['save_dir'] = str(share); cfg['extract']['mode'] = 'tsv_dir'; cfg['output']['replace_wait_sec'] = 0
(root / 'config' / 'settings.json').write_text(json.dumps(cfg, ensure_ascii=False), encoding='utf-8')
(root / 'config' / 'rne_list.json').write_text(json.dumps([{"enabled": True, "rne": f"{n}.RNE", "output": n, "key_columns": ["引当番号"]} for n in 'ABC'], ensure_ascii=False), encoding='utf-8')
paths = AppPaths('RNEConverterTabs', tmp / 'local').ensure()
setup_logging(paths.logs)

# 処理を遅くして「実行中」を作る（SQLite 生成に 1 秒の遅延）
_orig = app_main.build_database
def slow_build(*a, **k):
    time.sleep(1.0); return _orig(*a, **k)
app_main.build_database = slow_build

app = gui.App(root, paths); app.update()
nb = app.nametowidget(app.winfo_children()[0])  # Notebook
findings = []

def pump(sec):
    t0 = time.time()
    while time.time() - t0 < sec:
        app.update(); time.sleep(0.03)

progress_seen = []
orig_poll = app._poll
app.start_run(); pump(0.3)
assert app.running, "実行が始まっていない"
# 1) 実行中に設定タブへ切替、出力先を変更して保存
nb.select(app.tab_cfg); pump(0.2)
app.v['save_dir'].set(str(share2)); app.v['keep_versions'].set('9')
app.save_settings(); pump(0.2)
findings.append(("実行中に設定保存", app.v_cfg_msg.get(), config_store.load_raw_settings(root)['output']['save_dir'] == str(share2)))
# 2) 実行中に実行ボタン連打 / 再読込
before = app.bar['value']
app.start_run(); app.start_run(); app.reload_settings(); pump(0.2)
findings.append(("実行中の再実行ボタン(無視されるか)", app.running and app.btn_run.instate(["disabled"]) and __import__("threading").active_count() == 2))
# 3) 実行タブへ戻る。進捗が増えているか
nb.select(app.tab_run); pump(1.5)
findings.append(("進捗が進む", app.bar['value'] > before, round(before,1), round(app.bar['value'],1), app.v_current.get()))
# 4) 完了まで待つ
t0 = time.time()
while app.running and time.time() - t0 < 60: pump(0.1)
pump(0.5)
items = [app.items.item(i)['values'] for i in app.items.get_children()]
findings.append(("1回目の完了", app.v_stage.get(), items))
findings.append(("1回目は実行開始時の出力先(share)へ", sorted(p.name for p in share.glob('*.sqlite3')), sorted(p.name for p in share2.glob('*.sqlite3'))))
# 5) 2回目の実行は保存した新しい出力先(share2)へ
app.start_run()
t0 = time.time()
while app.running and time.time() - t0 < 60: pump(0.1)
pump(0.5)
findings.append(("2回目は新しい出力先(share2)へ", sorted(p.name for p in share2.glob('*.sqlite3')), app.v_summary.get().splitlines()[0]))
# 5b) 未保存の変更がある時、実行タブの再読込は確認を出し「いいえ」なら破棄しない
from tkinter import messagebox as _mb
app.v['table_name'].set('別名'); asked = []
_orig_ask = _mb.askyesno
_mb.askyesno = lambda *a, **k: (asked.append(1), False)[1]
app.reload_settings(confirm=True); pump(0.1)
_mb.askyesno = _orig_ask
findings.append(("未保存変更の確認", bool(asked), app.v['table_name'].get() == '別名'))
# 5c) 未保存の変更は実行に使われない（保存済みの設定で走る）
app.start_run()
t0 = time.time()
while app.running and time.time() - t0 < 60: pump(0.1)
import sqlite3 as _sq
c = _sq.connect(share2 / 'A.sqlite3'); tbls = [r[0] for r in c.execute("select name from sqlite_master where type='table'")]; c.close()
findings.append(("未保存の変更は実行に使われない", '仕掛' in tbls and '別名' not in tbls))
# 6) ログ欄の送受信: 行数と最後の行
last_lines = app.txt.get('end-3l', 'end').strip().splitlines()
findings.append(("ログ欄", int(app.txt.index('end-1c').split('.')[0]), last_lines[-1:] ))
# 7) キューに取り残しがないか
findings.append(("キュー残", app.q.qsize()))
app.destroy()
for f in findings: print(f)
print("TABS TEST DONE")
