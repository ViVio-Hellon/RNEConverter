"""手動テスト: 設定タブの保存 → JSON 反映、実行タブの実行 → 配布、窓の 2 重起動ロック。

実行: xvfb-run -a python3 tests/manual/gui_smoke_check.py
"""
import json, shutil, sys, tempfile, time
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent.parent.parent))
from app.paths import AppPaths
from app.logsetup import setup_logging
from app import gui, config_store

tmp = Path(tempfile.mkdtemp())
root = tmp / 'app'; (root / 'config').mkdir(parents=True); (root / 'rne').mkdir()
share = tmp / 'share'; share.mkdir()
shutil.copy(Path(__file__).resolve().parent.parent / 'fixtures' / 'SAMPLE.tsv', root / 'rne' / 'SAMPLE.tsv')
(root / 'rne' / 'SAMPLE.RNE').write_text('x')
cfg = json.loads((Path(__file__).resolve().parent.parent.parent / 'config' / 'settings.json').read_text(encoding='utf-8'))
cfg['output']['save_dir'] = str(share); cfg['extract']['mode'] = 'tsv_dir'; cfg['output']['replace_wait_sec'] = 0
(root / 'config' / 'settings.json').write_text(json.dumps(cfg, ensure_ascii=False), encoding='utf-8')
(root / 'config' / 'rne_list.json').write_text(json.dumps([{"enabled": True, "rne": "SAMPLE.RNE", "output": "SAMPLE", "key_columns": ["引当番号"]}], ensure_ascii=False), encoding='utf-8')
paths = AppPaths('RNEConverterSmoke', tmp / 'local').ensure()
setup_logging(paths.logs)

app = gui.App(root, paths)
app.update()
assert app.settings is not None, app.v_summary.get()
# 設定タブ: 出力先を変更して保存 → JSON に反映
new_share = tmp / 'share2'; new_share.mkdir()
app.v['save_dir'].set(str(new_share)); app.v['keep_versions'].set('5'); app.v['cred_id'].set('u1'); app.v['cred_pass'].set('p1'); app.v['also_write_csv'].set(True)
app.rne_entries.append({"enabled": False, "rne": "B.RNE", "output": "B", "key_columns": []})
app.save_settings(); app.update()
raw = config_store.load_raw_settings(root)
assert raw['output']['save_dir'] == str(new_share) and raw['output']['keep_versions'] == 5, raw['output']
assert raw['symnavi']['server'] == 'NlmFaNgyNavd'
assert len(config_store.load_raw_rne_list(root)) == 2
assert config_store.load_credentials(paths.base) == {'id': 'u1', 'pass': 'p1'}
print('settings tab: save OK ->', app.v_cfg_msg.get())
# 実行タブ: 実行して完了を待つ
app.start_run()
t0 = time.time()
while app.running and time.time() - t0 < 30:
    app.update(); time.sleep(0.05)
for _ in range(10): app.update(); time.sleep(0.05)
assert (new_share / 'SAMPLE.sqlite3').exists() and (new_share / 'SAMPLE.csv').exists(), list(new_share.iterdir())
print('run tab: stage =', app.v_stage.get()); print('bars', app.bar['value'], app.bar2['value'], 'current:', app.v_current.get()); print('items', [app.items.item(i)['values'] for i in app.items.get_children()])
print('log tail:', app.txt.get('end-4l', 'end').strip().splitlines()[-2:])
# スクリーンショット（可能なら）
import subprocess
app.update()
for cmd in (['import', '-window', 'root', '/tmp/gui_run.png'], ['xwd', '-root', '-out', '/tmp/gui_run.xwd']):
    try:
        subprocess.run(cmd, check=True, timeout=20); print('screenshot:', cmd[0]); break
    except Exception as e:
        print('no screenshot via', cmd[0], e)
app.destroy()
print('GUI SMOKE OK')

# ---- 2重起動: run_gui のロックが効くか（別スレッドで App を開かず、ロックだけ確認） ----
from app.locking import LocalLock, LockHeld
with LocalLock(paths.runtime, name="gui.lock"):
    try:
        with LocalLock(paths.runtime, name="gui.lock"):
            print("SECOND GUI LOCK: unexpectedly acquired")
    except LockHeld as e:
        print("second gui blocked:", str(e)[:40])
print("DOUBLE LAUNCH OK")
