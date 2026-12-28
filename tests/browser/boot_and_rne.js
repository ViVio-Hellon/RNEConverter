/* 起動の待機画面と、RNE ファイルの指定を実際のブラウザで確かめる。
 * 実行: cargo build のあと  node tests/browser/boot_and_rne.js
 * exe が自分のポートで返す待機画面が出て、準備ができたらツールの画面になることを確かめる。 */
const { chromium } = require("playwright");
const fs = require("fs");
const path = require("path");

const { DIR, URL, env, launch: spawnTool } = require("./lib").setup(8765);
const LOCAL = path.join(DIR, "local");
const RT = path.join(LOCAL, "RNEConverter", "runtime");
const results = [];
const servers = [];
const check = (name, ok, detail = "") => { results.push({ name, ok: !!ok }); console.log((ok ? "OK  " : "NG  ") + name + (detail ? "  " + detail : "")); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function launch(opt) {
  const p = spawnTool(opt);
  p.exited = new Promise((res) => p.on("exit", (code) => res(code)));   // 起動直後から終了を待つ
  servers.push(p); return p;
}
const opened = () => { try { return fs.readFileSync(path.join(DIR, "opened.txt"), "utf8").trim().split("\n"); } catch (_) { return []; } };
const until = async (f, ms = 15000) => { for (const t = Date.now(); Date.now() - t < ms; await sleep(50)) { const v = f(); if (v) return v; } return null; };

(async () => {
  const browser = await chromium.launch();
  const ctx = await browser.newContext({ viewport: { width: 1180, height: 900 } });
  const errors = [];
  ctx.on("page", (p) => p.on("pageerror", (e) => errors.push(e.message)));

  // ---- 1. exe が空いた番号で待ち受け、ブラウザを 1 回だけ開く。準備が終わるまでは待機画面 ----
  const t0 = Date.now();
  launch({ args: ["--browser"], env: { ...env, RNE_TEST_BOOT_MS: "8000" } });   // 準備をわざと長くする（デバッグ版だけ）
  const first = await until(() => opened()[0]);
  check("exe がブラウザで開く場所は 127.0.0.1 の空いた番号の入口", /^http:\/\/127\.0\.0\.1:\d+\/$/.test(first || ""), String(first));
  const L = await ctx.newPage();
  await L.goto(first);
  const stage0 = await L.textContent("#stage");
  const h0 = await (await fetch(first + "api/health")).json();
  check("準備が終わるまでは待機画面が出る", (await L.title()).includes("起動しています") && h0.ready === false && h0.app_id === "RNEConverter", `${stage0} ${JSON.stringify(h0)}`);
  await L.waitForFunction(() => document.querySelector("#pct").textContent === "45%" && /経過 [1-9]/.test(document.querySelector("#elapsed").textContent), null, { timeout: 5000 });
  const now = await L.$$eval("#steps li", (els) => els.map((e) => e.className));
  check("段階と % と経過秒数が待機画面に出る", now[0] === "done" && now[1] === "now", now.join(","));
  await L.screenshot({ path: path.join(DIR, "shot_loading.png") });
  await L.waitForSelector("#tab-run", { timeout: 20000 });
  check("準備ができたら、同じ場所のままツールの画面になる", L.url() === first, `${Date.now() - t0} ms`);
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
  // 最初の一覧の応答をわざと遅らせる（遅い共有フォルダ）。後から届いても、選び直した場所の表示を上書きしないこと
  let slow = true;
  await L.route("**/api/fs?*", async (rt) => { if (slow) { slow = false; await sleep(600); } await rt.continue().catch(() => {}); });
  await L.click('#rne-rows tr:nth-child(1) .rne-file button');
  await L.fill("#picker-path", other); await L.click("#picker-go");
  await L.waitForSelector("#picker-list li.file button");
  await sleep(900);
  check("前の場所の一覧が遅れて届いても、選び直した場所のまま", (await L.inputValue("#picker-path")) === other && (await L.textContent("#picker-list")).includes("SIKAHIKI_TEST.RNE"));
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

  // ---- 4. 2 回目の起動: 動いている画面を開いて終わる ----
  const second = launch({ args: ["--browser"] });
  const code2 = await Promise.race([second.exited, sleep(10000).then(() => "running")]);
  check("2 回目の起動は、動いている画面を開いて終わる", code2 === 0 && opened().length === 2 && opened()[1] === first, `exit=${code2} ${opened().join(" ")}`);

  // ---- 5. 起動 1 回につき、開く画面は 1 つ。ランチャー管理下では開かない ----
  const third = launch({ args: ["--browser", "--launcher-protocol", "1"] });
  let out = ""; third.stdout.on("data", (d) => { out += d; });
  const code3 = await Promise.race([third.exited, sleep(10000).then(() => "running")]);
  await sleep(300);
  const ev = out.trim().split("\n").map((l) => JSON.parse(l));
  check("ランチャーからの 2 つ目は ready（reused）を 1 行だけ出し、ブラウザを開かない",
    code3 === 0 && ev.length === 1 && ev[0].event === "ready" && ev[0].reused === true && ev[0].url === first && opened().length === 2, out);

  check("JavaScript エラーなし", errors.length === 0, errors.join(" | "));
  await browser.close();
  servers.forEach((s) => { try { s.kill("SIGTERM"); } catch (_) {} });
  const ng = results.filter((r) => !r.ok);
  console.log(`\n${results.length - ng.length}/${results.length} OK`);
  process.exit(ng.length ? 1 : 0);
})().catch((e) => { console.error("FATAL", e); servers.forEach((s) => { try { s.kill("SIGTERM"); } catch (_) {} }); process.exit(2); });
