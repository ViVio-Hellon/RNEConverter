"""いまのランチャー（python-business-tools-launcher）の本物のプログラムで、登録・起動・停止を通す（Windows の Actions だけで使う）。

    python launcher_real.py <ランチャーのフォルダ> <展開した zip のフォルダ>

ツール本体は Python を使わない。ランチャーが Python なので、この試験だけ Python で動かす。
"""
import json
import os
import re
import sys
import tempfile
import time
import unittest
import urllib.request
from pathlib import Path

LAUNCHER, TOOL = (Path(a).resolve() for a in sys.argv[1:3])
sys.path[:0] = [str(LAUNCHER / "tests"), str(LAUNCHER)]
HOME = Path(tempfile.mkdtemp(prefix="rne_launcher_")) / "RNEConverter"
os.environ["RNE_CONVERTER_HOME"] = str(HOME)
(HOME / "config").mkdir(parents=True)
(HOME / "config" / "settings.json").write_text(json.dumps({"extract": {"mode": "tsv_dir"}, "server": {"open_browser": False}}), encoding="utf-8")

from test_app_manager import ManagerTestCase  # noqa: E402
from app_manager import State  # noqa: E402
from launcher import tool_registry  # noqa: E402
import process_manager  # noqa: E402


class RealTool(ManagerTestCase):
    def open_tool(self, name: str):
        """設定画面で起動ファイルを選んだのと同じ登録をして、ボタンを押す"""
        start = str(TOOL / name)
        found = tool_registry.probe_tool_folder(start)
        args, why = tool_registry.recommend_start_args(start)
        print(name, found, repr(args), why)
        self.assertEqual(found["app_id"], "RNEConverter")
        tool = tool_registry.Tool(app_id=found["app_id"], display_name=found["display_name"], start_command=start, start_args=args,
                                  port=found.get("port", 0), ui_mode=found.get("ui_mode", ""))
        self.assertEqual(tool.ui_problem(), "")
        tool_registry.save(tool)
        tool = tool_registry.get("RNEConverter")
        self.manager._select_blocking(tool)
        last = self.statuses[-1]
        print("  起動:", last.state, last.message, last.detail)
        self.assertEqual(last.state, State.RUNNING)
        self.assertIn("RNEConverter", self.manager.running)
        return tool

    def stop_tool(self, force: bool = False) -> bool:
        ok = self.manager._stop_blocking("RNEConverter", force=force)
        last = self.statuses[-1]
        print("  停止:", ok, last.state, last.message, last.detail.replace("\n", " / "))
        return ok

    def info(self) -> dict:
        return json.loads((HOME / "runtime" / "instance.json").read_text(encoding="utf-8"))

    def test_窓を起動して止める(self) -> None:
        tool = self.open_tool("RNEConverter.exe")
        pid = self.info()["pid"]
        self.assertEqual(self.info()["kind"], "desktop")
        self.manager._select_blocking(tool)  # もう一度押す
        self.assertEqual(self.info()["pid"], pid)
        self.assertTrue(process_manager.is_running(self.manager.running["RNEConverter"]))
        self.assertTrue(self.stop_tool())
        self.assertFalse(process_manager.is_pid_alive(pid))

    def test_ブラウザ版を起動し_未保存なら断られ_強制で止まる(self) -> None:
        self.open_tool("Start.vbs")
        info = self.info()
        self.assertEqual(info["kind"], "browser")
        page = urllib.request.urlopen(info["url"], timeout=10).read().decode("utf-8")
        token = re.search(r'app-token" content="([^"]+)', page)[1]

        def tell(dirty: str) -> None:
            head = {"X-App-Token": token, "X-Tab-Id": "t", "X-Dirty": dirty}
            urllib.request.urlopen(urllib.request.Request(info["url"] + "api/client", data=b"{}", headers=head), timeout=10).read()

        tell("1")
        time.sleep(1)
        self.assertFalse(self.stop_tool())
        self.assertTrue(self.statuses[-1].refused)
        self.assertIn("保存していない", self.statuses[-1].detail)
        self.assertTrue(process_manager.is_pid_alive(info["pid"]))
        self.assertTrue(self.stop_tool(force=True))
        self.assertFalse(process_manager.is_pid_alive(info["pid"]))
        # 何も無ければ、ふつうに止まる
        self.open_tool("Start.vbs")
        self.assertTrue(self.stop_tool())


if __name__ == "__main__":
    unittest.main(argv=sys.argv[:1], verbosity=2)
