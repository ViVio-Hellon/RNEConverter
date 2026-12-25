/* 実行: cargo build のあと  node tests/browser/boot_probe.js
 * ツールが書く boot_state.js が待機画面に届かなくても、
 * 待機画面がツールのサーバー（/boot.js）に直接問い合わせて画面へ移ることを確かめる。 */
const { chromium } = require("playwright");
const fs = require("fs");
const path = require("path");

const { DIR, URL, env, launch: spawnTool, LOADING } = require("./lib").setup(8742);
const PORT = 8742;
const results = [];
const check = (name, ok, detail = "") => { results.push(ok); console.log((ok ? "OK  " : "NG  ") + name + (detail ? "  " + detail : "")); };

(async () => {
  const cfgPath = path.join(DIR, "app", "config", "settings.json");
  const cfg = JSON.parse(fs.readFileSync(cfgPath, "utf8"));
  cfg.server.port = PORT;
  fs.writeFileSync(cfgPath, JSON.stringify(cfg, null, 2));
  // 待機画面は「本来の場所」に置く。exe には別のデータの場所を渡す（= 届かない状態）
  const real = path.join(DIR, "real_localappdata", "RNEConverter", "runtime");
  fs.mkdirSync(real, { recursive: true });
  fs.copyFileSync(LOADING, path.join(real, "loading.html"));
  fs.writeFileSync(path.join(real, "boot_state.js"), "/* waiting */\n");
  const browser = await chromium.launch();
  const page = await browser.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await page.goto("file://" + path.join(real, "loading.html"));
    const server = spawnTool();
  try {
    const t0 = Date.now();
    await page.waitForURL(`http://127.0.0.1:${PORT}/`, { timeout: 30000 });
    check("boot_state.js が届かなくても画面に移る", true, `${((Date.now() - t0) / 1000).toFixed(1)} 秒`);
    await page.waitForSelector("#tab-run");
    check("移った先でツールの画面が開く", (await page.title()).includes("RNE"));
    check("待機画面の boot_state.js は書き換わっていない（再現の前提）",
      fs.readFileSync(path.join(real, "boot_state.js"), "utf8").includes("waiting"));
    check("画面のエラーが無い", errors.length === 0, errors.join(" | "));
  } catch (e) {
    check("試験の途中で例外", false, String(e));
  } finally {
    await browser.close();
    server.kill();
  }
  console.log(`\n${results.filter(Boolean).length}/${results.length} OK`);
  process.exit(results.every(Boolean) ? 0 : 1);
})();
