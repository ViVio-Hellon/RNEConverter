/* 実行: cargo build のあと  node tests/browser/pick.js [画像の保存先] */
// 実行タブのチェックで選んだファイルだけが作られ、選択が読み直しのあとも残ることを確かめる。
const { chromium } = require("playwright");
const fs = require("fs");
const path = require("path");
const { DIR, URL, env, launch: spawnTool } = require("./lib").setup(8763);
const results = [];
const check = (name, ok, detail = "") => { results.push(!!ok); console.log((ok ? "OK  " : "NG  ") + name + (detail ? "  " + detail : "")); };
const share = () => fs.readdirSync(path.join(DIR, "share")).filter((n) => !n.startsWith(".rneconverter_write_test")).sort().join(",");

(async () => {
  const server = spawnTool();
  let browser;
  try {
    for (let i = 0; i < 75; i++) { try { if ((await fetch(URL + "api/health")).ok) break; } catch (_) {} await new Promise((r) => setTimeout(r, 200)); }
    browser = await chromium.launch();
    const p = await browser.newPage({ viewport: { width: 1180, height: 900 }, deviceScaleFactor: 2, locale: "ja-JP" });
    const errors = []; p.on("pageerror", (e) => errors.push(e.message));
    await p.goto(URL);
    await p.waitForSelector("#items input");
    const box = (n) => p.getByLabel(n, { exact: true });
    const run = p.locator("#btn-run");
    const done = () => p.waitForFunction(() => !document.querySelector("#result").hidden && !document.querySelector("#pick-all").disabled, null, { timeout: 20000 });
    check("実行前から一覧が出て、最初は全部選ばれている", await p.locator("#items input:checked").count() === 3 && await run.textContent() === "実行");
    await p.uncheck("#pick-all");
    check("全部外すと実行できない", await run.isDisabled() && await p.locator("#items input:checked").count() === 0);
    await p.check("#pick-all");
    await p.locator("#items label", { hasText: "SIKALOT" }).click();   // 名前を押しても切り替わる
    await box("SIKAODR").focus(); await p.keyboard.press("Space");
    check("外した本数がボタンに出る", await run.textContent() === "実行（3 本中 1 本）", await run.textContent());
    check("キー操作のあとも選択位置が残る", await p.evaluate(() => document.activeElement.dataset.pickName) === "SIKAODR");
    await p.reload(); await p.waitForSelector("#items input");
    check("読み直しても選択が残る", await box("SIKAHIKI").isChecked() && !await box("SIKALOT").isChecked() && !await box("SIKAODR").isChecked());
    await run.click();
    await p.waitForFunction(() => document.querySelector("#pick-all").disabled, null, { timeout: 8000 });
    check("実行中はチェックを変えられない", await box("SIKALOT").isDisabled());
    await done();
    check("選んだファイルだけ作られる", share() === "SIKAHIKI.sqlite3", share());
    if (process.argv[2]) await p.locator(".run-card").screenshot({ path: process.argv[2] });
    await p.check("#pick-all"); await run.click();
    await p.waitForFunction(() => document.querySelector("#pick-all").disabled, null, { timeout: 8000 });
    await done();
    check("全部選ぶと全部作られる", share() === "SIKAHIKI.sqlite3,SIKALOT.sqlite3,SIKAODR.sqlite3", share());
    check("画面の JavaScript エラーなし", !errors.length, errors.join(" / "));
  } finally { if (browser) await browser.close(); server.kill(); }
  console.log(`\n${results.filter(Boolean).length}/${results.length} OK`);
  process.exit(results.every(Boolean) ? 0 : 1);
})().catch((e) => { console.error(e); process.exit(1); });
