import json
import tempfile
import unittest
from pathlib import Path

from app import config_store
from app.config import load_settings


class ConfigStoreTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name) / "app"
        (self.root / "config").mkdir(parents=True)
        self.local = Path(self.tmp.name) / "local"
        (self.root / "config" / "settings.json").write_text(json.dumps({
            "app_id": "X", "output": {"save_dir": "/a", "table_name": "仕掛", "keep_versions": 3},
            "extract": {"mode": "tsv_dir", "rne_dir": "{APP_ROOT}/rne", "tsv_dir": "{APP_ROOT}/rne"},
            "symnavi": {"exe": "C:/x.exe"},
        }, ensure_ascii=False), encoding="utf-8")
        (self.root / "config" / "rne_list.json").write_text("[]", encoding="utf-8")

    def tearDown(self):
        self.tmp.cleanup()

    def test_partial_update_keeps_other_keys(self):
        config_store.save_settings(self.root, {"output": {"save_dir": "/b"}, "symnavi": {"server": "SRV"}})
        raw = config_store.load_raw_settings(self.root)
        self.assertEqual(raw["output"]["save_dir"], "/b")
        self.assertEqual(raw["output"]["keep_versions"], 3)       # 保持
        self.assertEqual(raw["symnavi"], {"exe": "C:/x.exe", "server": "SRV"})
        self.assertEqual(raw["app_id"], "X")
        self.assertFalse((self.root / "config" / "settings.json.tmp").exists())

    def test_rne_list_roundtrip_and_validation(self):
        config_store.save_rne_list(self.root, [
            {"enabled": True, "rne": " A.RNE ", "output": "A", "key_columns": ["k1", " ", "k2"]},
            {"enabled": False, "rne": "B.RNE", "output": "B"},
        ])
        lst = config_store.load_raw_rne_list(self.root)
        self.assertEqual(lst[0], {"enabled": True, "rne": "A.RNE", "output": "A", "key_columns": ["k1", "k2"], "type_overrides": {}})
        self.assertEqual(lst[1]["enabled"], False)
        s = load_settings(self.root, self.local)
        self.assertEqual([r.output for r in s.rne_list], ["A", "B"])
        self.assertTrue(s.extract.rne_dir.endswith("rne"))

    def test_credentials(self):
        p = config_store.save_credentials(self.local, "user", "pw")
        self.assertTrue(p.exists())
        self.assertEqual(config_store.load_credentials(self.local), {"id": "user", "pass": "pw"})
        config_store.save_rne_list(self.root, [{"rne": "A.RNE", "output": "A"}])
        s = load_settings(self.root, self.local)
        self.assertEqual(s.credentials["id"], "user")


if __name__ == "__main__":
    unittest.main()


class CredentialsMessageTest(unittest.TestCase):
    def test_missing_credentials_is_flagged_and_explains_fix(self):
        import json as _json
        from app.config import ConfigError
        with tempfile.TemporaryDirectory() as d:
            root = Path(d) / "app"; (root / "config").mkdir(parents=True)
            local = Path(d) / "local"
            (root / "config" / "settings.json").write_text(_json.dumps({"output": {"save_dir": "/x"}, "extract": {"mode": "symnavi"}}), encoding="utf-8")
            (root / "config" / "rne_list.json").write_text(_json.dumps([{"rne": "A.RNE", "output": "A"}]), encoding="utf-8")
            import os
            old = {k: os.environ.pop(k, None) for k in ("RNE_SYMNAVI_ID", "RNE_SYMNAVI_PASS")}
            try:
                with self.assertRaises(ConfigError) as cm:
                    load_settings(root, local)
                self.assertTrue(cm.exception.credentials_only)
                msg = str(cm.exception)
                self.assertIn("「設定」タブ", msg)
                self.assertIn(str(local / "config" / "credentials.json"), msg)
                # 保存すれば通る
                config_store.save_credentials(local, "u", "p")
                self.assertEqual(load_settings(root, local).credentials["id"], "u")
            finally:
                for k, v in old.items():
                    if v is not None:
                        os.environ[k] = v


class CredentialsCliTest(unittest.TestCase):
    """コンソール実行（--run 等）では ID/PASS を聞かず、画面での登録を案内して 2 で終わる。"""

    def test_cli_reports_and_exits_2(self):
        import json as _json
        import os
        from unittest import mock
        from app import main as app_main
        from app.paths import AppPaths
        with tempfile.TemporaryDirectory() as d:
            root = Path(d) / "app"; (root / "config").mkdir(parents=True)
            (root / "config" / "settings.json").write_text(_json.dumps({"app_id": "RNECliTest", "output": {"save_dir": "/x"}, "extract": {"mode": "symnavi"}}), encoding="utf-8")
            (root / "config" / "rne_list.json").write_text(_json.dumps([{"rne": "A.RNE", "output": "A"}]), encoding="utf-8")
            env = {k: v for k, v in os.environ.items() if k not in ("RNE_SYMNAVI_ID", "RNE_SYMNAVI_PASS")}
            env["LOCALAPPDATA"] = str(Path(d) / "local")
            env["RNE_CONVERTER_HOME"] = str(Path(d) / "local" / "RNECliTest")
            with mock.patch.dict(os.environ, env, clear=True), \
                 mock.patch.object(AppPaths, "app_root", staticmethod(lambda: root)), \
                 mock.patch("builtins.input", side_effect=AssertionError("聞いてはいけない")):
                self.assertEqual(app_main.main(["--check-config"]), 2)
            from tests.test_logging import reset_logging
            reset_logging()   # 消える一時フォルダへ書き続けないように
            from app import config_store
            config_store.set_user_dir(None)
