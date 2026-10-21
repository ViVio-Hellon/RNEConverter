/* 実行: python tests/browser/prepare.py <作業フォルダ>  →  node tests/browser/two_tabs.js <作業フォルダ>
 * 必要: Node.js と playwright（npm i -g playwright）。ツール本体は標準ライブラリのみで、この試験だけが追加の道具を使う。 */
// 2 つのタブで同じ画面を開き、実行・設定保存・競合・終了・再起動を確かめる。
const { chromium } = require("playwright");
const { spawn } = require("child_process");
const fs = require("fs");
const path = require("path");

// 作業フォルダは prepare.py が作る（引数 1 つ目）
const DIR = process.argv[2] || path.join(require("os").tmpdir(), "rne_webtest");
const URL = "http://127.0.0.1:8761/";
const env = { ...process.env, LOCALAPPDATA: path.join(DIR, "local"), RNE_CONVERTER_HOME: path.join(DIR, "local", "RNEConverter"), PYTHONIOENCODING: "utf-8" };
const PY = process.env.PYTHON || (process.platform === "win32" ? "python" : "python3");
const results = [];
let server = null;
const check = (name, ok, detail = "") => { results.push({ name, ok: !!ok, detail }); console.log((ok ? "OK  " : "NG  ") + name + (detail ? "  " + detail : "")); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function startServer() {
  const p = spawn(PY, [path.join(__dirname, "run_server.py"), path.join(DIR, "app")], { env, cwd: path.join(DIR, "app") });
  p.stdout.on("data", () => {}); p.stderr.on("data", () => {});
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

(async () => {
  server = startServer();
  const h1 = await waitHealth();
  check("サーバー起動（health の app_id）", h1.app_id === "RNEConverter", h1.instance);

  const browser = await chromium.launch();
  const ctx = await browser.newContext({ viewport: { width: 1180, height: 900 }, locale: "ja-JP" });
  const A = await ctx.newPage(); const B = await ctx.newPage();
  const errors = [];
  for (const [n, p] of [["A", A], ["B", B]]) {
    p.on("pageerror", (e) => errors.push(`${n}: ${e.message}`));
    p.on("console", (m) => { const x = m.text(); if (m.type() === "error" && !/409|ERR_CONNECTION_REFUSED/.test(x)) errors.push(`${n} console: ${x}`); });
    p.on("dialog", (d) => d.accept());
  }
  await A.goto(URL); await B.goto(URL);
  await A.click("#tab-run"); await B.click("#tab-run");
  await A.waitForSelector("#checks li .lv");
  const checksText = await A.textContent("#checks");
  check("実行前の確認が表示される（3 本の TSV が OK）", (checksText.match(/TSV:/g) || []).length === 3, checksText.slice(0, 80));
  await A.screenshot({ path: path.join(DIR, "shot_run_idle.png"), fullPage: true });

  // ---- タブ A で実行、タブ B で進捗を見る ----
  await A.click("#btn-run");
  await B.waitForFunction(() => document.querySelector("#btn-run").disabled === true, null, { timeout: 8000 });
  check("タブ B でも実行中になり、実行ボタンが無効になる", true);
  await B.waitForFunction(() => document.querySelectorAll("#items tr .st").length === 3, null, { timeout: 8000 });
  const stageB = await B.textContent("#stage");
  check("タブ B に RNE 3 本の状態一覧と段階が出る", stageB && stageB !== "待機中", stageB);
  // タブ B から無理に実行 → サーバーが 409 で弾く（API 直叩きで確認）
  const r409 = await B.evaluate(async () => {
    const t = document.querySelector('meta[name="app-token"]').content;
    const r = await fetch("/api/run", { method: "POST", headers: { "X-App-Token": t, "Content-Type": "application/json" }, body: "{}" });
    return r.status;
  });
  check("実行中に別タブから実行を送ると 409（2 本目は始まらない）", r409 === 409, String(r409));
  await sleep(1500);
  const ovA = await A.textContent("#overall-pct"); const ovB = await B.textContent("#overall-pct");
  check("両方のタブで全体 % が進む", parseInt(ovA) > 0 && parseInt(ovB) > 0, `A=${ovA} B=${ovB}`);
  await B.screenshot({ path: path.join(DIR, "shot_run_tabB_running.png"), fullPage: true });

  // ---- 実行中にタブ B で設定を保存 → タブ A（未編集）は自動で読み直す ----
  await B.click("#tab-settings");
  await B.fill("#f-table_name", "仕掛2");
  await B.click("#btn-save");
  await B.waitForSelector("#toast:not([hidden])");
  check("実行中でも設定を保存できる（タブ B）", (await B.textContent("#toast")).includes("保存"), await B.textContent("#toast"));
  await A.click("#tab-settings");
  await A.waitForFunction(() => document.querySelector("#f-table_name").value === "仕掛2", null, { timeout: 8000 });
  check("タブ A（未編集）は別タブの保存を自動で読み込む", true);

  // ---- 競合: A が編集中に B が保存 → A に知らせ、A の保存は 409 ----
  await A.fill("#f-sheet", "Page9");
  const dirtyA = await A.isVisible("#dirty-dot");
  check("タブ A の未保存の変更が印で分かる", dirtyA);
  await B.fill("#f-keep_versions", "5");
  await B.click("#btn-save");
  await A.waitForSelector("#banner:not([hidden])", { timeout: 8000 });
  const bannerA = await A.textContent("#banner-text");
  check("タブ A に「別のタブで保存された」と出る（勝手に上書きしない）", bannerA.includes("別のタブ"), bannerA);
  check("タブ A の入力は残っている", (await A.inputValue("#f-sheet")) === "Page9");
  await A.click("#btn-save");
  await A.waitForFunction(() => document.querySelector("#banner-text").textContent.includes("最新を読み込んで"), null, { timeout: 5000 });
  check("タブ A が古いまま保存すると拒否される（タブ B の変更を消さない）", true, await A.textContent("#banner-text"));
  // 画面で変えた設定はデータの場所（RNE_CONVERTER_HOME/config）に、既定値との差分だけ保存される
  const defaults = JSON.parse(fs.readFileSync(path.join(DIR, "app/config/settings.json"), "utf8"));
  const userPath = path.join(DIR, "local", "RNEConverter", "config", "settings.json");
  const user = fs.existsSync(userPath) ? JSON.parse(fs.readFileSync(userPath, "utf8")) : {};
  const saved = { ...defaults, symnavi: { ...defaults.symnavi, ...(user.symnavi || {}) }, output: { ...defaults.output, ...(user.output || {}) } };
  check("ファイル上はタブ B の保存内容のまま", saved.output.keep_versions === 5 && saved.symnavi.sheet_name !== "Page9",
    `keep_versions=${saved.output.keep_versions} sheet=${saved.symnavi.sheet_name}`);
  await A.screenshot({ path: path.join(DIR, "shot_settings_conflict.png"), fullPage: true });
  await A.click("#banner-actions button"); // 最新を読み込む
  await A.waitForFunction(() => document.querySelector("#dirty-dot").hidden === true, null, { timeout: 5000 });

  // ---- 実行の完了を両タブで確認 ----
  await A.click("#tab-run"); await B.click("#tab-run");
  await A.waitForFunction(() => !document.querySelector("#result").hidden, null, { timeout: 60000 });
  await B.waitForFunction(() => !document.querySelector("#result").hidden, null, { timeout: 10000 });
  const resA = await A.textContent("#result"); const resB = await B.textContent("#result");
  check("両タブに同じ完了メッセージ", resA === resB && resA.includes("配布しました"), resA.slice(0, 90));
  const files = fs.readdirSync(path.join(DIR, "share")).sort();
  check("配布先に sqlite3 と csv が 3 本ずつ", ["SIKAHIKI", "SIKALOT", "SIKAODR"].every((n) => files.includes(n + ".sqlite3") && files.includes(n + ".csv")), files.join(","));
  await A.screenshot({ path: path.join(DIR, "shot_run_done.png"), fullPage: true });
  await B.click("#tab-log");
  const logB = await B.textContent("#log");
  check("ログタブに配布完了の記録", logB.includes("配布完了"));

  // ---- フォルダ選択 ----
  await A.click("#tab-settings");
  await A.click('[data-pick="extract.rne_dir"]');
  await A.waitForSelector("#picker-list li.file");
  const pickerFiles = await A.$$eval("#picker-list li.file", (els) => els.map((e) => e.textContent));
  check("フォルダ選択で RNE ファイルが見える", pickerFiles.length === 3, pickerFiles.join(","));
  await A.screenshot({ path: path.join(DIR, "shot_picker.png") });
  await A.click("#picker-close");

  // ---- データ確認: 作ったファイルを開き、見出しで並び替える ----
  await A.click("#tab-data");
  await A.waitForSelector("#data-list button[data-name]");
  const dataNames = await A.$$eval("#data-list button[data-name]", (els) => els.map((e) => e.dataset.name));
  check("データ確認に作ったファイルが並ぶ", dataNames.join(",") === "SIKAHIKI,SIKALOT,SIKAODR", dataNames.join(","));
  await A.click('#data-list button[data-name="SIKAHIKI"]');
  await A.waitForSelector('#data-head button[data-col="引当数量"]');
  const colIdx = await A.$$eval("#data-head button[data-col]", (els) => els.findIndex((e) => e.dataset.col === "引当数量"));
  const colVals = () => A.$$eval("#data-rows tr", (trs, i) => trs.map((tr) => tr.children[i] && tr.children[i].textContent), colIdx);
  await A.click('#data-head button[data-col="引当数量"]');
  await A.waitForFunction(() => (document.querySelector('#data-head th[aria-sort]') || {}).getAttribute && document.querySelector('#data-head th[aria-sort]').getAttribute("aria-sort") === "ascending");
  const asc = await colVals();
  await A.click('#data-head button[data-col="引当数量"]');
  await A.waitForFunction(() => document.querySelector('#data-head th[aria-sort]').getAttribute("aria-sort") === "descending");
  const desc = await colVals();
  const nums = (a) => a.map(Number);
  const sortedAsc = [...nums(asc)].sort((x, y) => x - y);
  check("見出しを押すと数値の小さい順、もう一度で大きい順", JSON.stringify(nums(asc)) === JSON.stringify(sortedAsc) && JSON.stringify(nums(desc)) === JSON.stringify([...sortedAsc].reverse()), `asc=${asc} desc=${desc}`);
  check("並び替え中の列に ▲▼ が付く", (await A.textContent('#data-head th[aria-sort]')).includes("▼"));
  await A.fill("#data-q", "1.5/1M"); await A.click("#data-form button[type=submit]");
  await A.waitForFunction(() => document.querySelector("#data-count").textContent.includes("絞り込み"));
  check("どの列でも絞り込める", (await A.textContent("#data-count")).startsWith("1 件"), await A.textContent("#data-count"));
  await A.screenshot({ path: path.join(DIR, "shot_data.png"), fullPage: true });

  // ---- 2 回目の起動（多重起動）: 新しいサーバーは立たない ----
  const second = spawn(PY, [path.join(__dirname, "run_server.py"), path.join(DIR, "app")], { env, cwd: path.join(DIR, "app") });
  const code2 = await new Promise((res) => second.on("exit", res));
  const h2 = await (await fetch(URL + "api/health")).json();
  check("2 回目の起動はすぐ終わり、元のサーバーがそのまま", code2 === 0 && h2.instance === h1.instance, `exit=${code2}`);

  // ---- タブ A から終了 → タブ B は切断を表示 ----
  await A.click("#btn-shutdown");
  await A.waitForFunction(() => document.querySelector("#conn").textContent === "終了", null, { timeout: 8000 });
  await new Promise((res) => { server.on("exit", res); setTimeout(res, 15000); });
  await B.click("#tab-run");
  await B.waitForFunction(() => document.querySelector("#conn").textContent === "切断", null, { timeout: 20000 });
  check("終了後、もう一方のタブは「切断」と再接続の案内を出す", (await B.textContent("#banner-text")).includes("接続できません"));
  await B.screenshot({ path: path.join(DIR, "shot_disconnected.png") });

  // ---- 再起動 → タブ B（未編集）は自動で読み直して使える状態に戻る ----
  server = startServer();
  const h3 = await waitHealth();
  await B.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await B.waitForFunction((inst) => document.querySelector('meta[name="app-instance"]').content === inst, h3.instance, { timeout: 40000 });
  await B.waitForSelector("#checks li .lv", { timeout: 10000 });
  check("再起動後、開きっぱなしのタブ B が自動で新しいサーバーにつながる", true, h3.instance);

  check("画面の JavaScript エラーなし", errors.length === 0, errors.join(" | "));
  await browser.close();
  server.kill("SIGTERM");
  const ng = results.filter((r) => !r.ok);
  console.log(`\n${results.length - ng.length}/${results.length} OK`);
  fs.writeFileSync(path.join(DIR, "two_tabs_result.json"), JSON.stringify(results, null, 1));
  process.exit(ng.length ? 1 : 0);
})().catch((e) => { console.error("FATAL", e); if (server) server.kill("SIGTERM"); process.exit(2); });
