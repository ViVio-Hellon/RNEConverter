/* 起動の待機画面と、RNE ファイルの指定を実際のブラウザで確かめる。
 * 実行: python tests/browser/prepare.py <作業フォルダ>  →  node tests/browser/boot_and_rne.js <作業フォルダ>
 * Start.vbs と同じく、loading.html を <データの場所>\runtime\ に写して先に開き、あとから Python を起動する。 */
const { chromium } = require("playwright");
const { spawn } = require("child_process");
const fs = require("fs");
const path = require("path");

const DIR = process.argv[2] || path.join(require("os").tmpdir(), "rne_webtest");
const PY = process.env.PYTHON || (process.platform === "win32" ? "python" : "python3");
const LOCAL = path.join(DIR, "local");
const RT = path.join(LOCAL, "RNEConverter", "runtime");
const env = { ...process.env, LOCALAPPDATA: LOCAL, RNE_CONVERTER_HOME: path.join(LOCAL, "RNEConverter") };
const results = [];
const servers = [];
const check = (name, ok, detail = "") => { results.push({ name, ok: !!ok }); console.log((ok ? "OK  " : "NG  ") + name + (detail ? "  " + detail : "")); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function launch() {
  const p = spawn(PY, [path.join(__dirname, "run_server.py"), path.join(DIR, "app")], { env, cwd: path.join(DIR, "app") });
  p.stdout.on("data", () => {}); p.stderr.on("data", () => {});
  p.exited = new Promise((res) => p.on("exit", (code) => res(code)));   // 起動直後から終了を待つ
  servers.push(p); return p;
}
function prepareLoading() {   // Start.vbs がすること
  fs.mkdirSync(RT, { recursive: true });
  try { fs.unlinkSync(path.join(RT, "boot_state.js")); } catch (_) {}
  fs.copyFileSync(path.join(DIR, "app", "app", "web", "static", "loading.html"), path.join(RT, "loading.html"));
  return "file://" + path.join(RT, "loading.html").replace(/\\/g, "/");
}

(async () => {
  const browser = await chromium.launch();
  const ctx = await browser.newContext({ viewport: { width: 1180, height: 900 } });
  const errors = [];
  ctx.on("page", (p) => p.on("pageerror", (e) => errors.push(e.message)));

  // ---- 1. 待機画面はサーバーより先に出る ----
  const loadingUrl = prepareLoading();
  const L = await ctx.newPage();
  L.on("pageerror", (e) => errors.push(e.message));
  await L.goto(loadingUrl);
  await sleep(1300);
  const stage0 = await L.textContent("#stage");
  const el0 = await L.textContent("#elapsed");
  check("Python より先に待機画面が出て、経過秒数が進む", stage0.includes("Python を起動") && /経過 [1-9]/.test(el0), `${stage0} / ${el0}`);
  // Python が書く進み具合（boot_state.js）を表示できるか: 途中の段階を置いてみる
  fs.writeFileSync(path.join(RT, "boot_state.js"),
    'window.__rneBootState && window.__rneBootState(' + JSON.stringify({ stage: "設定を確認しています", pct: 45, url: "", error: "", time: Date.now() / 1000 }) + ');', "utf8");
  await L.waitForFunction(() => document.querySelector("#stage").textContent === "設定を確認しています", null, { timeout: 3000 });
  const pct = await L.textContent("#pct");
  const now = await L.$$eval("#steps li", (els) => els.map((e) => e.className));
  check("Python が書いた段階と % が待機画面に出る", pct === "45%" && now[2] === "now" && now[0] === "done", `${pct} ${now.join(",")}`);
  await sleep(600);   // バーが伸びきってから撮る
  await L.screenshot({ path: path.join(DIR, "shot_loading.png") });
  fs.unlinkSync(path.join(RT, "boot_state.js"));

  // ---- 2. Python を起動 → 段階が進み、準備できたら画面へ移る ----
  const t0 = Date.now();
  launch();
  await L.waitForURL(/^http:\/\/127\.0\.0\.1/, { timeout: 20000 });
  check("Python の準備ができたら、待機画面から自動で画面（http://127.0.0.1:…/）に移る", true, `${Date.now() - t0} ms`);
  await L.waitForSelector("#tab-run");

  // ---- 3. RNE ごとのファイル指定と、見つかったかの表示 ----
  await L.click("#tab-settings");
  await L.waitForFunction(() => document.querySelectorAll('#rne-rows .rne-status.ok').length === 3, null, { timeout: 8000 });
  const st0 = await L.$$eval("#rne-rows .rne-status", (els) => els.map((e) => e.textContent));
  check("各行に「見つかりました」と実際の場所が出る", st0.every((t) => t.startsWith("✓ 見つかりました")), st0[0]);
  await L.fill('#rne-rows tr:nth-child(1) [data-f="rne"]', "NAI.RNE");
  await L.waitForFunction(() => document.querySelector('#rne-rows tr:nth-child(1) .rne-status').classList.contains("missing"), null, { timeout: 5000 });
  check("無いファイル名を入れると、保存前に「見つかりません」と出る", (await L.textContent('#rne-rows tr:nth-child(1) .rne-status')).startsWith("✕ 見つかりません"));
  // 別のフォルダの RNE を「選ぶ…」で指定 → フルパスで入る
  const other = path.join(DIR, "other_rne");
  fs.mkdirSync(other, { recursive: true });
  fs.writeFileSync(path.join(other, "SIKAHIKI_TEST.RNE"), "x");
  await L.click('#rne-rows tr:nth-child(1) .rne-file button');
  await L.fill("#picker-path", other); await L.click("#picker-go");
  await L.waitForSelector("#picker-list li.file button");
  await L.click("#picker-list li.file button");
  const val = await L.inputValue('#rne-rows tr:nth-child(1) [data-f="rne"]');
  check("別フォルダのファイルを選ぶとフルパスで入る", val === path.join(other, "SIKAHIKI_TEST.RNE"), val);
  await L.waitForFunction(() => document.querySelector('#rne-rows tr:nth-child(1) .rne-status').classList.contains("ok"), null, { timeout: 5000 });
  check("選んだファイルは「見つかりました」になる", true);
  await L.click("#btn-save");
  await L.waitForSelector("#toast:not([hidden])");
  // 画面で保存した RNE 一覧はデータの場所に入る（ツールのフォルダの config は既定値のまま）
  const saved = JSON.parse(fs.readFileSync(path.join(LOCAL, "RNEConverter", "config", "rne_list.json"), "utf8"));
  check("保存すると RNE 一覧にフルパスで残る", saved[0].rne === val, saved[0].rne);
  await L.screenshot({ path: path.join(DIR, "shot_rne_rows.png"), fullPage: true });

  // ---- 4. 2 回目の起動: 待機画面からすぐ既存の画面へ ----
  const loading2 = prepareLoading();
  const L2 = await ctx.newPage();
  await L2.goto(loading2);
  const t1 = Date.now();
  const second = launch();
  await L2.waitForURL(/^http:\/\/127\.0\.0\.1/, { timeout: 15000 });
  const code2 = await Promise.race([second.exited, sleep(10000).then(() => "running")]);
  check("2 回目の起動は、待機画面から既存の画面へ移り、新しいサーバーは残らない", code2 === 0, `${Date.now() - t1} ms, exit=${code2}`);

  check("JavaScript エラーなし", errors.length === 0, errors.join(" | "));
  await browser.close();
  servers.forEach((s) => { try { s.kill("SIGTERM"); } catch (_) {} });
  const ng = results.filter((r) => !r.ok);
  console.log(`\n${results.length - ng.length}/${results.length} OK`);
  process.exit(ng.length ? 1 : 0);
})().catch((e) => { console.error("FATAL", e); servers.forEach((s) => { try { s.kill("SIGTERM"); } catch (_) {} }); process.exit(2); });
