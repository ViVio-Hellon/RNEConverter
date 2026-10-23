/* 実行: python tests/browser/prepare.py <作業フォルダ>  →  node tests/browser/history.js <作業フォルダ>
 * 必要: Node.js と playwright。ツール本体は標準ライブラリのみで、この試験だけが追加の道具を使う。 */
// 失敗を含む実行のあと、「履歴」タブで原因の手がかり（なぜなぜの材料）が見られ、シートをコピーできることを確かめる。
const { chromium } = require("playwright");
const { spawn } = require("child_process");
const fs = require("fs");
const path = require("path");

const DIR = process.argv[2] || path.join(require("os").tmpdir(), "rne_webtest");
const URL = "http://127.0.0.1:8761/";
const env = { ...process.env, LOCALAPPDATA: path.join(DIR, "local"), RNE_CONVERTER_HOME: path.join(DIR, "local", "RNEConverter"), PYTHONIOENCODING: "utf-8" };
const PY = process.env.PYTHON || (process.platform === "win32" ? "python" : "python3");
const results = [];
const check = (name, ok, detail = "") => { results.push({ name, ok: !!ok, detail }); console.log((ok ? "OK  " : "NG  ") + name + (detail ? "  " + detail : "")); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitHealth(ms = 15000) {
  const t0 = Date.now();
  while (Date.now() - t0 < ms) {
    try { const r = await fetch(URL + "api/health"); if (r.ok) return await r.json(); } catch (_) {}
    await sleep(200);
  }
  throw new Error("server did not start");
}

(async () => {
  // 1 本（SIKAODR）は TSV を消して失敗させる
  fs.unlinkSync(path.join(DIR, "app", "rne", "SIKAODRNOW.tsv"));
  const server = spawn(PY, [path.join(__dirname, "run_server.py"), path.join(DIR, "app")], { env, cwd: path.join(DIR, "app") });
  server.stdout.on("data", () => {}); server.stderr.on("data", () => {});
  let browser;
  try {
    await waitHealth();
    browser = await chromium.launch();
    const ctx = await browser.newContext({ viewport: { width: 1180, height: 900 }, locale: "ja-JP" });
    await ctx.grantPermissions(["clipboard-read", "clipboard-write"], { origin: "http://127.0.0.1:8761" });
    const page = await ctx.newPage();
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    page.on("console", (m) => { if (m.type() === "error") errors.push(m.text()); });
    page.on("dialog", (d) => d.accept());
    await page.goto(URL);
    await page.click("#tab-run");
    await page.click("#btn-run");
    await page.waitForFunction(() => !document.querySelector("#result").hidden, null, { timeout: 30000 });
    const result = await page.textContent("#result");
    check("失敗の案内に実行番号が出る", /実行番号 \d{8}-\d{6}/.test(result), result);
    await page.waitForSelector("#result-actions:not([hidden])");
    check("「履歴で原因を見る」ボタンが出る", /原因/.test(await page.textContent("#btn-open-run")));
    check("履歴タブに失敗の印が付く", await page.isVisible("#hist-dot"));

    await page.click("#btn-open-run");
    await page.waitForSelector(".why-title");
    const title = await page.textContent(".why-title");
    check("失敗した出力・内容・エラーコードが出る", /SIKAODR/.test(title) && /TSV-002/.test(title), title);
    await page.waitForSelector("#hist-list button", { timeout: 8000 });   // 一覧は詳細と別に読み込む
    const listText = await page.textContent("#hist-list");
    check("一覧に実行が出る（一部失敗・PC 名）", /一部失敗/.test(listText), listText.slice(0, 80));
    check("どの段階で失敗したかが帯で分かる", (await page.locator(".tl-seg.failed").count()) === 1);
    const facts = await page.textContent("#hist-body");
    check("事実（RNE の場所・段階の所要）が出る", /RNE: .*SIKAODRNOW\.RNE/.test(facts) && /段階 抽出（SymNavi）/.test(facts));
    check("原因の候補に確かめ方が付く", (await page.locator(".cand li").count()) >= 1 && /確かめ方/.test(facts));
    check("前回成功が無いことを明示する", /前回の成功が見つかりません/.test(facts));
    await page.screenshot({ path: path.join(DIR, "shot_history.png"), fullPage: true });

    await page.click("#hist-copy");
    await sleep(300);
    const clip = await page.evaluate(() => navigator.clipboard.readText());
    check("なぜなぜ分析シートをコピーできる", clip.includes("【なぜなぜ分析】") && clip.includes("なぜ1:") && clip.includes("TSV-002"), clip.split("\n")[0]);

    // 2 回目: TSV を戻して成功させる → 一覧に 2 件、「失敗だけ」で 1 件
    fs.copyFileSync(path.join(DIR, "app", "rne", "SIKAHIKINOW.tsv"), path.join(DIR, "app", "rne", "SIKAODRNOW.tsv"));
    await page.click("#tab-run");
    await page.click("#btn-run");
    await page.waitForFunction(() => document.querySelector("#stage").textContent === "完了", null, { timeout: 30000 });
    await page.click("#tab-history");
    await page.waitForFunction(() => document.querySelectorAll("#hist-list button").length === 2, null, { timeout: 8000 });
    check("成功した実行も履歴に残る", true);
    await page.check("#hist-failed");
    await page.waitForFunction(() => document.querySelectorAll("#hist-list button").length === 1, null, { timeout: 8000 });
    check("「失敗だけ」で絞れる", true);
    await page.uncheck("#hist-failed");

    // 設定: ログの保存先・保持日数
    await page.click("#tab-settings");
    const resolved = await page.textContent("#log-dir-resolved");
    check("設定にログの保存先（実際のフォルダ）が出る", resolved.includes(path.join(DIR, "local")), resolved);
    const newDir = path.join(DIR, "logshare");
    await page.fill("#f-log_dir", newDir);
    await page.fill("#f-log_keep", "30");
    await page.click("#btn-save");
    await page.waitForFunction(() => document.querySelector("#save-state").textContent === "変更はありません", null, { timeout: 8000 });
    await page.click("#tab-log");
    await page.waitForFunction((d) => document.querySelector("#log-file").textContent.includes(d), newDir, { timeout: 8000 });
    check("ログタブに今のログファイルの場所が出る", true, await page.textContent("#log-file"));
    const logText = await page.textContent("#log");
    check("設定の変更内容がログに残る", /log\.keep_days: 90 → 30/.test(logText));
    await sleep(500);
    const toolDir = path.join(newDir, "RNEConverter");
    const files = fs.existsSync(toolDir) ? fs.readdirSync(toolDir) : [];
    check("新しい保存先のツールのフォルダにログファイルができる", files.some((f) => /^rneconverter_.+_\d{8}\.log$/.test(f)), files.join(","));
    check("保存先の直下には置かない", !fs.readdirSync(newDir).some((f) => f.endsWith(".log")), fs.readdirSync(newDir).join(","));

    // 狭い画面でも横にはみ出さない
    await page.setViewportSize({ width: 390, height: 800 });
    await page.click("#tab-history");
    await page.waitForSelector(".hist-list button");
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    check("スマホ幅で横スクロールが出ない", overflow <= 1, String(overflow));
    await page.screenshot({ path: path.join(DIR, "shot_history_narrow.png"), fullPage: true });

    check("画面のエラーが無い", errors.length === 0, errors.join(" | "));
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
