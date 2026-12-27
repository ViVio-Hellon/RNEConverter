/* 実行: cargo build のあと  node tests/browser/picks_move.js
 * 前の版ではブラウザが覚えていた「作るファイル」の選択が、設定と同じ場所へ移ること。
 * 移せない時（ポートが変わったブラウザ版）は、最初の 1 回だけ選び直すよう知らせること。 */
const { chromium } = require("playwright");
const fs = require("fs");
const path = require("path");
const { DIR, URL, env, launch: spawnTool } = require("./lib").setup(8766);
const HOME = env.RNE_CONVERTER_HOME, FILE = path.join(HOME, "config", "picks.json");
const results = [];
const check = (name, ok, detail = "") => { results.push(!!ok); console.log((ok ? "OK  " : "NG  ") + name + (detail ? "  " + detail : "")); };
const saved = () => { try { return JSON.parse(fs.readFileSync(FILE, "utf8")).unpicked.join(","); } catch (_) { return null; } };
const until = async (f, ms = 8000) => { for (const t = Date.now(); Date.now() - t < ms; await new Promise((r) => setTimeout(r, 50))) if (await f()) return true; return false; };
const ready = () => until(async () => { try { return (await (await fetch(URL + "api/health")).json()).ready; } catch (_) { return false; } }, 15000);

(async () => {
  let server = spawnTool(), browser;
  try {
    await ready();
    browser = await chromium.launch();
    const open = async (ctx) => { const p = await ctx.newPage(); await p.goto(URL); await p.waitForSelector("#items input"); return p; };
    const context = () => browser.newContext({ viewport: { width: 1180, height: 900 }, deviceScaleFactor: 2, locale: "ja-JP" });
    let ctx = await context(), p = await open(ctx);
    check("はじめて使う PC では知らせない", await p.locator("#pick-notice").isHidden() && saved() === null);
    await ctx.close();

    // 前の版で使っていた PC（実行の記録がある）で、ブラウザの記憶が読めない
    fs.writeFileSync(path.join(HOME, "runtime", "last_run.json"), "{}");
    ctx = await context(); p = await open(ctx);
    check("引き継げなかった最初の 1 回は、選び直すよう知らせる", await p.locator("#pick-notice").isVisible(), (await p.textContent("#pick-notice span")).slice(0, 40));
    if (process.argv[2]) await p.locator(".run-card").screenshot({ path: process.argv[2] });
    await p.locator("#items label", { hasText: "SIKALOT" }).click();
    check("選び直すと保存され、案内が消える", await until(() => saved() === "SIKALOT") && await p.locator("#pick-notice").isHidden(), saved());
    await ctx.close();
    ctx = await context(); p = await open(ctx);   // 別のブラウザ（記憶なし）= ポートが変わった次の起動と同じ
    check("次からは知らせず、選択が残っている", await p.locator("#pick-notice").isHidden() && !await p.getByLabel("SIKALOT", { exact: true }).isChecked());
    await ctx.close();

    // 記憶が読める時（窓の版）は、知らせずに移す
    fs.unlinkSync(FILE);
    ctx = await context();
    await ctx.addInitScript(() => localStorage.setItem("rne-unpicked", '["SIKAHIKI"]'));
    p = await open(ctx);
    check("前の版の記憶があれば、そのまま移る", await until(() => saved() === "SIKAHIKI") && await p.locator("#pick-notice").isHidden() && !await p.getByLabel("SIKAHIKI", { exact: true }).isChecked(), saved());
    fs.writeFileSync(FILE, '{"unpicked": ["SIKAODR"]}');
    await p.reload(); await p.waitForSelector("#items input");
    check("移したあとは、ツール側の保存を正とする", await p.getByLabel("SIKAHIKI", { exact: true }).isChecked() && !await p.getByLabel("SIKAODR", { exact: true }).isChecked());
    await p.locator("#items label", { hasText: "SIKAODR" }).click();
    check("前の版に戻しても困らないよう、ブラウザの記憶にも書く", await until(() => p.evaluate(() => localStorage.getItem("rne-unpicked") === "[]")));

    // 案内を「このままでよい」で閉じる
    fs.unlinkSync(FILE); await ctx.close();
    ctx = await context(); p = await open(ctx);
    await p.click("#btn-pick-ok");
    check("「このままでよい」でも 1 回きりになる", await until(() => saved() === "") && await p.locator("#pick-notice").isHidden());
  } finally { if (browser) await browser.close(); server.kill(); }
  console.log(`\n${results.filter(Boolean).length}/${results.length} OK`);
  process.exit(results.every(Boolean) ? 0 : 1);
})().catch((e) => { console.error(e); process.exit(1); });
