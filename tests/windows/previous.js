/* 前の版（1.0.0）と今の版を、同じデータの場所で行き来させる。結果が同じこと・前の版に戻せることを確かめる。
 *   node tests/windows/previous.js <前の版の exe> <今の exe>        Node.js 22.13 以上 */
const { DatabaseSync } = require("node:sqlite");
const { spawn, spawnSync } = require("child_process");
const fs = require("fs"), os = require("os"), path = require("path");
const ROOT = path.resolve(__dirname, "..", ".."), DIR = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "rne_prev_")));
const APP = path.join(DIR, "app"), H = path.join(DIR, "home"), OUT = path.join(DIR, "out");
const ext = process.platform === "win32" ? ".exe" : "";
let n = 0, ng = 0;
const check = (a, ok, d = "") => { n++; if (!ok) ng++; console.log((ok ? "OK  " : "NG  ") + a + "  " + d); };
const put = (f, t) => { fs.mkdirSync(path.dirname(f), { recursive: true }); fs.writeFileSync(f, t); };
/* 設定と RNE は同じ。exe だけを入れ替えた 2 つのツールのフォルダ */
const S = JSON.parse(fs.readFileSync(path.join(ROOT, "config/settings.json"), "utf8"));
Object.assign(S.output, { save_dir: OUT, also_write_csv: true, also_write_parquet: true, replace_wait_sec: 0 }); S.extract.mode = "tsv_dir"; S.server.open_browser = false;
const sample = fs.readFileSync(path.join(ROOT, "core/tests/fixtures/SAMPLE.tsv"), "utf8"), [head, ...body] = sample.split(/\r?\n/).filter(Boolean);
const EXES = ["old", "new"].map((k, i) => {
  const d = path.join(APP, k); put(path.join(d, "config/settings.json"), JSON.stringify(S, null, 2));
  for (const f of ["rne_list.json", "backup_list.json"]) fs.copyFileSync(path.join(ROOT, "config", f), path.join(d, "config", f));
  put(path.join(d, "rne/SIKAHIKINOW.tsv"), sample);
  put(path.join(d, "rne/SIKALOTNOW.tsv"), head + "\n" + Array.from({ length: 80000 }, (_, j) => body[j % body.length]).join("\n") + "\n");
  put(path.join(d, "rne/SIKAODRNOW.tsv"), ["番号\t数\t日付\t小数\t混ざり\t空", "001\t10\t2026/12/27\t1.50\t1\t", "002\t-3\t2026/01/05\t0.25\tA\t", "①\t999999999999\t\t1E5\t007\t", "髙\t0\t2026/2/30\t-0.0\t 1 \t"].join("\r\n") + "\r\n");
  for (const x of ["SIKAHIKINOW", "SIKALOTNOW", "SIKAODRNOW"]) put(path.join(d, `rne/${x}.RNE`), "x");
  const to = path.join(d, "RNEConverter" + ext); fs.copyFileSync(process.argv[2 + i], to); fs.chmodSync(to, 0o755); return to;
});
fs.mkdirSync(OUT);
const [OLD, NEW] = EXES, env = { ...process.env, RNE_CONVERTER_HOME: H };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (f, ms = 30000) => { for (const t = Date.now(); Date.now() - t < ms; await sleep(100)) { const v = await f(); if (v) return v; } return null; };
const run = (exe, ...a) => { const r = spawnSync(exe, a, { env, encoding: "utf8", timeout: 60000 }); return { rc: r.status, out: (r.stdout || "").trim() }; };
const health = async () => { try { const s = JSON.parse(fs.readFileSync(path.join(H, "runtime/server.json"))); return { ...(await (await fetch(s.url + "api/health")).json()), url: s.url }; } catch { return null; } };
const kids = [];
const up = async (exe) => { const p = spawn(exe, ["--web", "--no-browser"], { env, stdio: "ignore" }); kids.push(p); return [p, await until(async () => { const h = await health(); return h && h.ready && h.pid === p.pid && h; })]; };
const dead = (p) => until(() => p.exitCode !== null);
const page = async (h) => { const t = (await (await fetch(h.url)).text()).match(/app-token" content="([^"]+)/)[1]; return (m, q, b) => fetch(h.url + q, { method: m, headers: { "X-App-Token": t, "X-Tab-Id": "x" }, body: b && JSON.stringify(b) }).then(async (r) => [r.status, await r.json()]); };
const idle = (api) => until(async () => !(await api("GET", "api/status?since=0"))[1].running, 60000);
/* 中身だけを取り出す。毎回変わるもの（作った時刻・版）の入る _meta 表と、Parquet の末尾の情報は除く */
function contents() {
  const o = {};
  for (const f of fs.readdirSync(OUT).sort()) {
    const b = fs.readFileSync(path.join(OUT, f));
    if (f.endsWith(".sqlite3")) {
      const db = new DatabaseSync(path.join(OUT, f), { readOnly: true });
      const objs = db.prepare("SELECT type, name, sql FROM sqlite_master ORDER BY name").all();
      const t = objs.filter((x) => x.type === "table" && x.name !== "_meta");
      const meta = db.prepare("SELECT key, value FROM _meta ORDER BY key").all().filter((m) => ["table", "row_count", "columns", "column_types", "key_columns"].includes(m.key));
      const data = t.map((x) => { const cols = db.prepare(`PRAGMA table_info("${x.name}")`).all().map((c) => c.name); const st = db.prepare(`SELECT ${cols.map((c) => `typeof("${c}"), "${c}"`).join(", ")} FROM "${x.name}"`); st.setReturnArrays?.(true); st.setReadBigInts(true); return st.all(); });
      o[f] = JSON.stringify([objs, meta, data], (_, v) => typeof v === "bigint" ? v + "n" : v); db.close();
    } else if (f.endsWith(".parquet")) o[f] = b.subarray(0, b.length - 8 - b.readUInt32LE(b.length - 8)).toString("base64");
    else o[f] = b.toString("base64");
  }
  return o;
}
(async () => {
  let r = run(OLD, "--run"); const a = contents();
  check("前の版で変換", r.rc === 0 && Object.keys(a).length === 9, `rc=${r.rc} ${Object.keys(a)}`);
  for (const f of fs.readdirSync(OUT)) fs.unlinkSync(path.join(OUT, f));
  r = run(NEW, "--run"); const b = contents();
  check("今の版で変換", r.rc === 0 && Object.keys(b).join() === Object.keys(a).join(), `rc=${r.rc}`);
  for (const f of Object.keys(a)) check(`同じ中身: ${f}`, a[f] === b[f] && a[f].length > 50, `${a[f].length}`);

  let [o, ho] = await up(OLD), api = await page(ho);
  check("前の版の画面が動く", ho.version === "1.0.0", ho.url);
  const form = async (name) => { const f = (await api("GET", "api/settings"))[1]; if (name) { f.output.table_name = name; await api("POST", "api/settings", f); } return f.output.table_name; };
  await form("前の版で変更");
  r = run(NEW, "--status", "--text"); check("今の --status が前の版を見つける", r.rc === 0 && r.out.includes(ho.url), r.out);
  r = run(NEW, "--browser", "--launcher-protocol", "1"); check("ランチャーからは、動いている前の版を返す", r.rc === 0 && r.out.includes('"reused":true') && r.out.includes(ho.url), r.out);
  await api("POST", "api/run", {});
  r = run(NEW, "--stop"); check("前の版が変換中なら 3", r.rc === 3 && o.exitCode === null, r.out);
  await idle(api);
  check("前の版の変換は最後まで終わる", (await api("GET", "api/status?since=0"))[1].rc === 0);
  let [w, hw] = await up(NEW); check("今の版を起動すると入れ替わる", hw && (await dead(o)) && hw.version !== "1.0.0", hw && hw.version);
  api = await page(hw);
  check("前の版の設定が続けて使える", (await form()) === "前の版で変更");
  const runs = (await api("GET", "api/runs"))[1]; check("前の版の履歴が見える", JSON.stringify(runs).includes("1.0.0"));
  await form("今の版で変更"); await api("POST", "api/picks", { unpicked: ["SIKALOT"] });
  r = run(OLD, "--stop"); check("前の版の --stop で今の版が止まる", r.rc === 0 && !!(await until(() => w.exitCode !== null)), `rc=${r.rc}`);
  [o, ho] = await up(OLD); api = await page(ho);
  check("前の版に戻しても、設定が残っている", ho.version === "1.0.0" && (await form()) === "今の版で変更");
  check("前の版に戻しても、履歴が見える", (await api("GET", "api/runs"))[0] === 200);
  await api("POST", "api/run", {}); await idle(api);
  check("前の版に戻して変換できる", (await api("GET", "api/status?since=0"))[1].rc === 0);
  r = run(NEW, "--stop"); check("今の --stop で前の版が止まる", r.rc === 0 && !!(await until(() => o.exitCode !== null)), r.out);
  check("止まったあとは 1", run(NEW, "--status").rc === 1);
})().catch((e) => check("最後まで動く", false, e.stack)).finally(() => {
  for (const p of kids) if (p.exitCode === null) p.kill();
  console.log(`\n${n - ng}/${n} OK`); process.exit(ng ? 1 : 0);
});
