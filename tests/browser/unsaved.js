/* 実行: cargo build のあと  node tests/browser/unsaved.js
 * 画面の「保存していない変更」・変換中が、--status / --stop に本当に伝わること（連携契約 v1 §5・§6）。 */
const { chromium } = require("playwright");
const fs = require("fs");
const path = require("path");
const { DIR, URL, env, launch: spawnTool, EXE } = require("./lib").setup(8767);
const { spawn } = require("child_process");
const results = [];
const check = (name, ok, detail = "") => { results.push(!!ok); console.log((ok ? "OK  " : "NG  ") + name + (detail ? "  " + detail : "")); };
const until = async (f, ms = 8000) => { for (const t = Date.now(); Date.now() - t < ms; await new Promise((r) => setTimeout(r, 100))) if (await f()) return true; return false; };
const run = (...args) => new Promise((ok) => { const p = spawn(EXE, args, { env }); let out = ""; p.stdout.on("data", (d) => { out += d; }); p.on("exit", (rc) => ok({ rc, out: out.trim() })); });
const state = async () => JSON.parse((await run("--status")).out).state;
const share = () => fs.readdirSync(path.join(DIR, "share")).filter((n) => !n.startsWith(".rneconverter_write_test")).sort();

(async () => {
  const server = spawnTool(); let browser, r;
  try {
    check("準備ができると --status は ready", await until(async () => (await state()) === "ready", 15000));
    browser = await chromium.launch();
    const p = await (await browser.newContext()).newPage();
    p.on("dialog", (d) => d.accept());
    await p.goto(URL); await p.waitForSelector("#items input");
    await p.click("#tab-settings");
    check("画面を開いただけなら、未保存と数えない", (await state()) === "ready");
    const box = p.locator('[data-k="output.table_name"]');
    const was = await box.inputValue();
    await box.fill(was + "X");
    check("設定を変えると busy", await until(async () => (await state()) === "busy"));
    r = await run("--stop");
    check("未保存なら --stop は 3 と理由の 1 行", r.rc === 3 && r.out.includes("保存していない") && !r.out.includes("\n"), `${r.rc} ${r.out}`);
    await box.fill(was);
    check("元に戻すと ready", await until(async () => (await state()) === "ready"));
    await box.fill(was + "X"); await until(async () => (await state()) === "busy");
    await p.click("#btn-save"); await p.waitForSelector("#toast:not([hidden])");
    check("保存すると ready", await until(async () => (await state()) === "ready"));

    // 変換を 1 回終わらせてから、もう 1 回の途中で止める（生成は 2 秒ずつかかる）
    await p.click("#tab-run"); await p.click("#btn-run");
    await until(async () => share().length === 3 && (await state()) === "ready", 20000);
    const before = new Map(share().map((n) => [n, fs.readFileSync(path.join(DIR, "share", n))]));
    check("変換できている", before.size === 3, [...before.keys()].join(","));
    await p.click("#btn-run");
    check("変換中は busy", await until(async () => (await state()) === "busy"));
    r = await run("--stop");
    check("変換中の --stop は 3 で、変換は続く", r.rc === 3 && r.out.includes("変換を実行中") && (await state()) === "busy" && server.exitCode === null, `${r.rc} ${r.out}`);
    r = await run("--stop", "--force");
    check("--stop --force は中断して 0", r.rc === 0 && await until(() => server.exitCode !== null), `${r.rc} ${r.out}`);
    const after = share();
    const same = after.length === 3 && after.every((n) => { const b = fs.readFileSync(path.join(DIR, "share", n)); return b.equals(before.get(n)) || (b.length === before.get(n).length && b.subarray(0, 15).toString() === "SQLite format 3"); });
    check("作りかけが完成品として残らない（一時ファイルも残らない）", same, after.join(","));
    check("止めたあとは stopped", (await state()) === "stopped");

    // 画面の無い実行
    const alone = spawn(EXE, ["--run"], { env, stdio: "ignore" });
    check("すぐ実行の間は --status の文に出る", await until(async () => (await run("--status", "--text")).out.includes("すぐ実行が動いています")));
    r = await run("--stop");
    check("すぐ実行の間の --stop は 3", r.rc === 3 && r.out.includes("すぐ実行が動いています") && alone.exitCode === null, `${r.rc} ${r.out}`);
    r = await run("--stop", "--force");
    check("すぐ実行も --force なら中断して止まる", r.rc === 0 && await until(() => alone.exitCode !== null) && share().length === 3, `${r.rc} ${r.out} ${share()}`);
  } finally { if (browser) await browser.close(); server.kill(); }
  console.log(`\n${results.filter(Boolean).length}/${results.length} OK`);
  process.exit(results.every(Boolean) ? 0 : 1);
})().catch((e) => { console.error(e); process.exit(1); });
