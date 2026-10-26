/* 実行: python tests/browser/prepare.py <作業フォルダ>  →  node tests/browser/reconnect.js <作業フォルダ>
 * 必要: Node.js と playwright。ツール本体は標準ライブラリのみで、この試験だけが追加の道具を使う。 */
// ツール（サーバー）が終わった後（スリープ明けの自動終了・PC の再起動など）:
// 画面が「Start.vbs で起動し直して」と案内し、起動し直したら自動でつながることを確かめる。
// あわせて、画面を閉じた時にツールへ知らせる（/api/bye）ことを確かめる。
const { chromium } = require("playwright");
const { spawn } = require("child_process");
const path = require("path");

const DIR = process.argv[2] || path.join(require("os").tmpdir(), "rne_webtest");
const URL = "http://127.0.0.1:8761/";
const env = { ...process.env, LOCALAPPDATA: path.join(DIR, "local"), RNE_CONVERTER_HOME: path.join(DIR, "local", "RNEConverter"), PYTHONIOENCODING: "utf-8" };
const PY = process.env.PYTHON || (process.platform === "win32" ? "python" : "python3");
const results = [];
const check = (name, ok, detail = "") => { results.push({ name, ok: !!ok, detail }); console.log((ok ? "OK  " : "NG  ") + name + (detail ? "  " + detail : "")); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function startServer() {
  const p = spawn(PY, [path.join(__dirname, "run_server.py"), path.join(DIR, "app")], { env, cwd: path.join(DIR, "app") });
  p.out = "";
  p.stdout.on("data", (d) => { p.out += d.toString(); });
  p.stderr.on("data", (d) => { p.out += d.toString(); });
  return p;
}
async function waitHealth(ms = 15000) {
  const t0 = Date.now();
  while (Date.now() - t0 < ms) {
    try { const r = await fetch(URL + "api/health"); if (r.ok) return await r.json(); } catch (_) {}
    await sleep(200);
  }
  throw new Error("server did not start");
}
async function waitExit(p, ms = 10000) {
  const t0 = Date.now();
  while (p.exitCode === null && p.signalCode === null && Date.now() - t0 < ms) await sleep(100);
}

(async () => {
  let server = startServer();
  let browser;
  try {
    const h1 = await waitHealth();
    browser = await chromium.launch();
    const ctx = await browser.newContext({ viewport: { width: 1100, height: 800 }, locale: "ja-JP" });
    const page = await ctx.newPage();
    await page.goto(URL);
    await page.waitForSelector("#conn");

    // 1) ツールが終わる → しばらくして「Start.vbs で起動し直して」と出る
    server.kill();
    await waitExit(server);
    await page.waitForFunction(() => /Start\.vbs/.test(document.body.innerText), null, { timeout: 40000 });
    const banner = await page.evaluate(() => document.body.innerText.match(/ツールが終了しています[^\n]*/)?.[0] || "");
    check("ツールが終わったら、起動し直すよう案内する", /Start\.vbs をもう一度/.test(banner), banner.slice(0, 80));
    await page.screenshot({ path: path.join(DIR, "shot_server_gone.png") });

    // 2) 起動し直す → 画面が自動でつながる（新しいツールの画面に読み直す）
    server = startServer();
    const h2 = await waitHealth();
    check("起動し直したツールは別の起動", h2.instance !== h1.instance);
    await page.click("text=今すぐ再接続").catch(() => {});
    await page.waitForFunction((inst) => document.querySelector('meta[name="app-instance"]')?.content === inst, h2.instance, { timeout: 40000 });
    check("起動し直すと、画面が自動でつながる", true);
    await page.waitForFunction(() => !/ツールが終了しています/.test(document.body.innerText), null, { timeout: 10000 });
    check("案内が消える", true);

    // 3) 画面を閉じる → ツールに知らせる
    await page.close();
    await sleep(1500);
    check("画面を閉じたことがツールに届く", /画面がすべて閉じられました/.test(server.out), "");
  } catch (e) {
    check("試験の途中で例外", false, String(e && e.stack || e));
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  const ng = results.filter((r) => !r.ok);
  console.log(`\n${results.length - ng.length}/${results.length} OK`);
  process.exit(ng.length ? 1 : 0);
})();
