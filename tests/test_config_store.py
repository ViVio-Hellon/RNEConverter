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
