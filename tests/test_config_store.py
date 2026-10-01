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


class CredentialsPromptTest(unittest.TestCase):
    """start.bat で未登録なら、その場で聞いて保存し、そのまま続行する。"""

    def _setup(self, d, app_id):
        import json as _json
        root = Path(d) / "app"; (root / "config").mkdir(parents=True)
        (root / "config" / "settings.json").write_text(_json.dumps({"app_id": app_id, "output": {"save_dir": "/x"}, "extract": {"mode": "symnavi"}}), encoding="utf-8")
        (root / "config" / "rne_list.json").write_text(_json.dumps([{"rne": "A.RNE", "output": "A"}]), encoding="utf-8")
        import os
        env = {k: v for k, v in os.environ.items() if k not in ("RNE_SYMNAVI_ID", "RNE_SYMNAVI_PASS")}
        env["LOCALAPPDATA"] = str(Path(d) / "local")
        return root, env

    def test_console_prompt_saves_and_continues(self):
        import os
        from unittest import mock
        from app import main as app_main
        from app.paths import AppPaths
        with tempfile.TemporaryDirectory() as d:
            root, env = self._setup(d, "RNEPromptTest")
            with mock.patch.dict(os.environ, env, clear=True), \
                 mock.patch.object(AppPaths, "app_root", staticmethod(lambda: root)), \
                 mock.patch.object(app_main, "_is_interactive", lambda: True), \
                 mock.patch("builtins.input", lambda prompt="": "user1"), \
                 mock.patch("getpass.getpass", lambda prompt="": "pw1"):
                rc = app_main.main(["--check-config"])
            self.assertEqual(rc, 0)
            self.assertEqual(config_store.load_credentials(Path(d) / "local" / "RNEPromptTest"), {"id": "user1", "pass": "pw1"})

    def test_cancelled_prompt_returns_2(self):
        import os
        from unittest import mock
        from app import main as app_main
        from app.paths import AppPaths
        with tempfile.TemporaryDirectory() as d:
            root, env = self._setup(d, "RNEPromptTest3")
            with mock.patch.dict(os.environ, env, clear=True), \
                 mock.patch.object(AppPaths, "app_root", staticmethod(lambda: root)), \
                 mock.patch.object(app_main, "_is_interactive", lambda: True), \
                 mock.patch("builtins.input", lambda prompt="": ""):
                self.assertEqual(app_main.main(["--check-config"]), 2)

    def test_non_interactive_reports_error(self):
        import os
        from unittest import mock
        from app import main as app_main
        from app.paths import AppPaths
        with tempfile.TemporaryDirectory() as d:
            root, env = self._setup(d, "RNEPromptTest2")
            with mock.patch.dict(os.environ, env, clear=True), \
                 mock.patch.object(AppPaths, "app_root", staticmethod(lambda: root)), \
                 mock.patch.object(app_main, "_is_interactive", lambda: False):
                self.assertEqual(app_main.main(["--check-config"]), 2)
