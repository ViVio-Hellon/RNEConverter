/* 本物の Edge で、ブラウザ版の「裏に回して休ませる」と「閉じる」を確かめる（Windows。配る exe をそのまま使う。約 9 分）。
 *   node tests/windows/edge.js <展開した zip のフォルダ>
 * 必要: playwright-core。Edge のポリシー SleepingTabsEnabled=1・SleepingTabsTimeout=30（windows.yml が試験の機械に書く）。
 * 休ませている間は画面に何もつながない（つなぐと Edge がタブを休ませない）。タブの切り替えと開け閉めは Edge の HTTP の口でする。 */
const { chromium } = require("playwright-core");
const { spawn, spawnSync } = require("child_process");
const fs = require("fs"), os = require("os"), path = require("path");
const ROOT = path.resolve(__dirname, "..", ".."), ZIP = path.resolve(process.argv[2]);
const TMP = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "rne_edge_")));
const EDGE = [process.env["ProgramFiles(x86)"], process.env.ProgramFiles].map((d) => path.join(d || "", "Microsoft/Edge/Application/msedge.exe")).find((f) => fs.existsSync(f));
let n = 0, ng = 0;
const check = (name, ok, d = "") => { n++; if (!ok) ng++; console.log(`${ok ? "OK  " : "NG  "}${name}${d ? "  " + d : ""}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (f, sec = 30) => { for (const t = Date.now(); Date.now() - t < sec * 1000; await sleep(250)) { const v = await f(); if (v) return v; } return null; };
const kids = [];
const GRACE = [115, 150]; // 120 秒 + 見回り 15 秒

/* ツールと Edge を 1 組ずつ起こす */
async function bench(name, port) {
  const root = path.join(TMP, name, "tool"), home = path.join(TMP, name, "home", "RNEConverter");
  fs.cpSync(ZIP, root, { recursive: true });
  for (const x of ["SIKAHIKINOW", "SIKALOTNOW", "SIKAODRNOW"]) { fs.mkdirSync(path.join(root, "rne"), { recursive: true }); fs.writeFileSync(path.join(root, "rne", x + ".RNE"), "x"); fs.copyFileSync(path.join(ROOT, "core/tests/fixtures/SAMPLE.tsv"), path.join(root, "rne", x + ".tsv")); }
  const share = path.join(TMP, name, "share"); fs.mkdirSync(share); fs.mkdirSync(path.join(home, "config"), { recursive: true });
  fs.writeFileSync(path.join(home, "config/settings.json"), JSON.stringify({ extract: { mode: "tsv_dir" }, output: { save_dir: share } }));
  const exe = path.join(root, "RNEConverter.exe"), env = { ...process.env, RNE_CONVERTER_HOME: home };
  const tool = spawn(exe, ["--browser", "--no-browser"], { env, stdio: "ignore" }); kids.push(tool);
  const status = () => { try { return JSON.parse(spawnSync(exe, ["--status"], { env, encoding: "utf8", timeout: 15000 }).stdout); } catch { return {}; } };
  const s = await until(() => { const v = status(); return v.state === "ready" && v; });
  const edge = spawn(EDGE, [`--remote-debugging-port=${port}`, `--user-data-dir=${path.join(TMP, name, "edge")}`, "--no-first-run", "--no-default-browser-check", s.url], { stdio: "ignore" }); kids.push(edge);
  const http = async (p, method = "GET") => { const r = await fetch(`http://127.0.0.1:${port}/json/${p}`, { method }); const x = await r.text(); try { return JSON.parse(x); } catch { return x; } };   // activate・close は文で答える
  const pages = async () => { try { return (await http("list")).filter((x) => x.type === "page"); } catch { return []; } };
  const first = await until(async () => (await pages()).find((x) => x.url === s.url));
  const log = () => { const d = path.join(home, "logs/rneconverter"); return fs.readdirSync(d).map((f) => fs.readFileSync(path.join(d, f), "utf8")).join("\n"); };
  const attach = async () => { const b = await chromium.connectOverCDP(`http://127.0.0.1:${port}`); return { b, pages: () => b.contexts().flatMap((c) => c.pages()).filter((p) => p.url() === s.url) }; };
  await until(() => log().includes("画面")); await sleep(3000);
  return { tool, edge, http, pages, first, log, attach, status, url: s.url, share, alive: () => tool.exitCode === null, gone: (sec) => until(() => tool.exitCode !== null, sec) };
}
async function exits(t, name, close) {
  const t0 = Date.now(); await close();
  await t.gone(GRACE[1] + 15);
  const sec = Math.round((Date.now() - t0) / 1000);
  check(name, !t.alive() && sec >= GRACE[0] && sec <= GRACE[1], t.alive() ? "終わらない" : `${sec} 秒`);
}

/* 裏に回して休ませる → 5 分たっても終わらない → 戻すと使える → 閉じると終わる */
async function rest() {
  const t = await bench("rest", 9341);
  const other = await t.http("new?about:blank", "PUT"); await t.http("activate/" + other.id);
  const t0 = Date.now();
  const slept = await until(() => t.log().includes("眠らせ"), 200);
  check("裏に回したタブを Edge が休ませた", slept, `${Math.round((Date.now() - t0) / 1000)} 秒後`);
  while (Date.now() - t0 < 330000 && t.alive()) await sleep(5000);
  check("休ませて 5 分半たっても終わらない", t.alive() && t.status().state === "ready");
  await t.http("activate/" + t.first.id); await sleep(3000);
  const a = await t.attach(), p = a.pages()[0];
  await p.waitForFunction(() => document.querySelector("#conn").textContent === "接続中", null, { timeout: 15000 });
  await p.click("#btn-run");
  check("戻すとそのまま使える（変換できる）", !!(await until(() => fs.readdirSync(t.share).filter((f) => f.endsWith(".sqlite3")).length === 3))
    && !!(await p.waitForFunction(() => !document.querySelector("#btn-run").disabled && document.querySelector("#conn").textContent === "接続中", null, { timeout: 15000 }).catch(() => null)));
  await a.b.close(); await sleep(1000);
  await exits(t, "画面を閉じると、決めた秒数で終わる", () => t.http("close/" + t.first.id));
}

/* 2 つ開いて 1 つだけ閉じる。残りは再読み込みと「戻る」をした画面 */
async function two() {
  const t = await bench("two", 9342);
  let a = await t.attach(); const keep = a.pages()[0];
  const second = await t.http("new?" + encodeURIComponent(t.url), "PUT"); await sleep(3000);
  await keep.reload(); await keep.waitForSelector("#items input");
  await keep.goto("about:blank"); await keep.goBack(); await keep.waitForSelector("#items input"); await sleep(2000);
  await t.http("close/" + second.id); const t0 = Date.now();
  await sleep(160000);
  check("2 つのうち 1 つだけ閉じても終わらない（残りは再読み込みと「戻る」をした画面）", t.alive());
  // 保存していない入力があれば、裏に回しても終わらない・止めない
  await keep.click("#tab-settings"); await keep.fill('[data-k="output.table_name"]', "未保存"); await sleep(1000);
  const other = await t.http("new?about:blank", "PUT"); await t.http("activate/" + other.id); await sleep(3000);
  check("未保存なら、裏にあっても使用中と答える", t.status().state === "busy", `${Math.round((Date.now() - t0) / 1000)} 秒`);
  await keep.bringToFront(); await keep.click("#btn-save"); await keep.waitForSelector("#toast:not([hidden])"); await sleep(1500); await a.b.close();
  // 最後は、窓の × で Edge ごと閉じる
  await exits(t, "Edge の窓を × で閉じても、決めた秒数で終わる", () => {
    spawnSync("powershell", ["-NoProfile", "-Command", `(Get-Process -Id ${t.edge.pid}).CloseMainWindow()`], { timeout: 30000 });
  });
}

(async () => {
  if (!EDGE) throw new Error("Edge が無い");
  const r = await Promise.allSettled([rest(), two()]);
  for (const x of r) if (x.status === "rejected") check("最後まで動く", false, x.reason.stack);
  for (const k of kids) if (k.exitCode === null) spawnSync("taskkill", ["/pid", String(k.pid), "/t", "/f"]);
  if (ng) for (const d of ["rest", "two"]) { const l = path.join(TMP, d, "home/RNEConverter/logs/rneconverter"); if (fs.existsSync(l)) for (const f of fs.readdirSync(l)) if (f.endsWith(".log")) console.log(`--- ${d}\n` + fs.readFileSync(path.join(l, f), "utf8").slice(-2500)); }
  console.log(`\n${n - ng}/${n} OK`); process.exit(ng ? 1 : 0);
})();
