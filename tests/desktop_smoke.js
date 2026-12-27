/* exe を本当に起動して確かめる（Node.js だけ使う）。
 *   node tests/desktop_smoke.js <RNEConverter.exe> [画面の写しを置くフォルダ（Linux のみ）]
 *   xvfb-run -a node tests/desktop_smoke.js target/debug/RNEConverter
 * 確かめること:
 *   1. 窓に画面が出て、画面の JS が処理につながる
 *   2. exe と、その子（WebView）の**どれもポートで待ち受けない**。Python のプロセスを起こさない
 *   3. 窓が動いている間、ブラウザ版は起動しない（逆も）
 *   4. --stop（stop.bat）で終わり、何も残さない
 *   5. --run / --ui（進捗の小窓）で実際に変換し、終了コードを返す
 *   6. Windows では Start.vbs・start.bat・stop.bat を通しても同じ
 *   7. 処理中は止めない。stop.bat はコンソールで訊いて Y の時だけ強制終了し、launcher_stop.bat は訊かない */
const { spawn, spawnSync } = require("child_process");
const fs = require("fs");
const os = require("os");
const path = require("path");
const WIN = process.platform === "win32";
const ROOT = path.resolve(__dirname, "..");
const SHOTS = process.argv[3];
const TMP = fs.mkdtempSync(path.join(os.tmpdir(), "rne_smoke_"));
let n = 0, ng = 0;
const check = (name, ok, detail = "") => { n++; if (!ok) ng++; console.log(`${ok ? "OK  " : "NG  "}${name}${detail ? "  " + detail : ""}`); return ok; };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (f, sec) => { for (const t = Date.now(); Date.now() - t < sec * 1000; await sleep(300)) { const v = f(); if (v) return v; } return null; };
const text = (p) => { try { return fs.readFileSync(p, "utf8"); } catch { return ""; } };

/* 配る時と同じ形のフォルダ（exe・起動用のファイル・config だけ） */
const APP = path.join(TMP, "RNEConverter の配布"), HOME = path.join(TMP, "home"), SHARE = path.join(TMP, "share");
for (const d of [APP, HOME, SHARE, path.join(APP, "rne"), path.join(HOME, "config")]) fs.mkdirSync(d, { recursive: true });
const EXE = path.join(APP, "RNEConverter" + (WIN ? ".exe" : ""));
fs.copyFileSync(process.argv[2], EXE);
for (const f of ["Start.vbs", "start.bat", "stop.bat", "launcher_check.bat", "launcher_stop.bat"]) fs.copyFileSync(path.join(ROOT, f), path.join(APP, f));
// Windows の Node.js の cpSync は、日本語を含むコピー先で写せないことがあるので 1 つずつ写す
fs.mkdirSync(path.join(APP, "config"));
for (const f of fs.readdirSync(path.join(ROOT, "config"))) fs.copyFileSync(path.join(ROOT, "config", f), path.join(APP, "config", f));
if (!fs.existsSync(path.join(APP, "config/settings.json"))) throw new Error("試験の準備ができていません（config を写せない）");
fs.copyFileSync(path.join(ROOT, "core/tests/fixtures/SAMPLE.tsv"), path.join(APP, "rne/A.tsv"));
fs.writeFileSync(path.join(APP, "rne/A.RNE"), "x");
fs.writeFileSync(path.join(HOME, "config/settings.json"), JSON.stringify({ extract: { mode: "tsv_dir" }, output: { save_dir: SHARE, replace_wait_sec: 0 }, server: { port: 8791, port_retry: 5, open_browser: false } }));
fs.writeFileSync(path.join(HOME, "config/rne_list.json"), JSON.stringify([{ enabled: true, rne: "A.RNE", output: "A" }]));
const env = { ...process.env, RNE_CONVERTER_HOME: HOME };
for (const k of Object.keys(env)) if (/^python/i.test(k)) delete env[k];
const run = (args) => spawnSync(EXE, args, { env, cwd: TMP, encoding: "utf8", timeout: 90000 });
const start = (args) => spawn(EXE, args, { env, cwd: TMP, stdio: "ignore" });
const logs = () => { let t = ""; (function walk(d) { for (const e of fs.existsSync(d) ? fs.readdirSync(d, { withFileTypes: true }) : []) { const p = path.join(d, e.name); if (e.isDirectory()) walk(p); else if (p.endsWith(".log")) t += text(p); } })(path.join(HOME, "logs")); return t; };
const connected = () => (logs().match(/画面がツールにつながりました/g) || []).length;

function processes() {
  const out = new Map();
  if (WIN) {
    const r = spawnSync("powershell", ["-NoProfile", "-Command", "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId) $($_.ParentProcessId) $($_.Name)\" }"], { encoding: "utf8" });
    for (const l of r.stdout.split("\n")) { const m = l.trim().match(/^(\d+) (\d+) (.*)$/); if (m) out.set(+m[1], [+m[2], m[3]]); }
  } else for (const d of fs.readdirSync("/proc")) {
    const m = /^\d+$/.test(d) && text(`/proc/${d}/stat`).match(/\((.*)\) \S (\d+)/s);
    if (m) out.set(+d, [+m[2], m[1]]);
  }
  return out;
}
function tree(pid) {
  const all = processes(), found = new Map([[pid, (all.get(pid) || [0, ""])[1]]]);
  for (let more = true; more;) { more = false; for (const [p, [pp, name]] of all) if (found.has(pp) && !found.has(p)) { found.set(p, name); more = true; } }
  return found;
}
function listening() {
  if (WIN) return new Set(["TCP", "TCPv6"].flatMap((p) => spawnSync("netstat", ["-ano", "-p", p], { encoding: "utf8" }).stdout.split("\n")).map((l) => l.trim().split(/\s+/)).filter((f) => f.length >= 5 && /^\d+$/.test(f[4]) && /:0$/.test(f[2])).map((f) => +f[4]));
  const inodes = new Set(["tcp", "tcp6"].flatMap((f) => text("/proc/net/" + f).split("\n").slice(1)).map((l) => l.trim().split(/\s+/)).filter((f) => f[3] === "0A").map((f) => f[9]));
  const pids = new Set();
  for (const d of fs.readdirSync("/proc")) if (/^\d+$/.test(d)) try { for (const f of fs.readdirSync(`/proc/${d}/fd`)) { const m = fs.readlinkSync(`/proc/${d}/fd/${f}`).match(/^socket:\[(\d+)\]/); if (m && inodes.has(m[1])) pids.add(+d); } } catch { /* 途中で終わった */ }
  return pids;
}
const shot = (name) => { if (SHOTS && !WIN) { fs.mkdirSync(SHOTS, { recursive: true }); spawnSync("import", ["-window", "root", path.join(SHOTS, name + ".png")]); } };
const alive = (p) => p.exitCode === null && p.signalCode === null;
const info = () => JSON.parse(text(path.join(HOME, "runtime/instance.json")) || "{}");
const cscript = (f) => spawnSync("cscript.exe", ["//Nologo", f], { env, encoding: "utf8", timeout: 60000 });
const bat = (cmd) => spawnSync("cmd.exe", ["/d", "/c", `call ${cmd} < nul`], { env, cwd: APP, encoding: "utf8", timeout: 90000 });

/* 本物のコンソールの窓で bat を動かし、キーを打つ。映った文字と終了コード（rc=）を返す */
function press(cmd, keys) {
  const scr = path.join(TMP, "press.txt"); fs.rmSync(scr, { force: true });
  spawnSync("powershell", ["-NoProfile", "-Command", `$p = Start-Process powershell '-NoProfile -ExecutionPolicy Bypass -File "${path.join(ROOT, "tests/windows/console.ps1")}" "${cmd}" "${scr}" -Keys "${keys};;"' -PassThru; if (-not $p.WaitForExit(50000)) { $p.Kill() }`], { env, cwd: APP, encoding: "utf8", timeout: 80000 });
  return text(scr);
}

(async () => {
  if (WIN) {   // PE の見出しの Subsystem: 2 = 窓、3 = コンソール（開くと黒い画面が一緒に出る）
    const b = fs.readFileSync(EXE), kind = b.readUInt16LE(b.readUInt32LE(60) + 24 + 68);
    check("ダブルクリックしても黒い画面が出ない種類の exe", kind === 2, `subsystem=${kind}`);
  }

  // ---- 変換（コンソール・進捗の小窓） ----
  let r = run(["--run"]);
  check("--run で変換でき、rc=0", r.status === 0 && fs.existsSync(path.join(SHARE, "A.sqlite3")), `rc=${r.status}`);
  check("--run の様子がコンソールに出る", (r.stdout + r.stderr).includes("A 4行"), (r.stdout + r.stderr).slice(-300));
  fs.rmSync(path.join(SHARE, "A.sqlite3"), { force: true });
  const ui = start(["--ui", "--only", "A"]);
  await sleep(1200); shot("progress");
  check("--ui（進捗の小窓）で変換でき、rc=0 で終わる", !!(await until(() => !alive(ui), 40)) && ui.exitCode === 0 && fs.existsSync(path.join(SHARE, "A.sqlite3")), `rc=${ui.exitCode}`);
  if (alive(ui)) ui.kill();
  r = run(["--only", "NAI"]);
  check("対象が無ければ rc=1", r.status === 1, `rc=${r.status}`);

  const SETTINGS = path.join(HOME, "config/settings.json"), saved = text(SETTINGS);
  fs.writeFileSync(SETTINGS, saved.replace("tsv_dir", "symnavi"));
  r = run(["--run"]);
  fs.writeFileSync(SETTINGS, saved);
  check("SymNavi の認証が未登録なら、設定タブでの登録を案内して rc=2", r.status === 2 && (r.stdout + r.stderr).includes("「設定」タブ"), `rc=${r.status}`);
  r = run(["--nai"]);
  check("知らない引数は rc=2", r.status === 2, `rc=${r.status}`);

  // ---- 窓 ----
  const w = start([]);
  let web = null, w2 = null;
  try {
    if (check("窓に画面が出て、処理につながる", !!(await until(() => connected() >= 1, 60)), alive(w) ? "" : `終わった rc=${w.exitCode}`)) { await sleep(1500); shot("window"); }
    check("錠を握っているのは窓の版", info().kind === "desktop" && info().pid === w.pid, JSON.stringify(info()));
    const mine = tree(w.pid), ls = listening();
    const port = [...mine.keys()].filter((p) => ls.has(p));
    check("どのプロセスもポートで待ち受けていない", port.length === 0 && mine.size > 1, `${mine.size} プロセス: ${[...new Set(mine.values())].join(", ")}`);
    check("Python のプロセスを起こしていない", ![...mine.values()].some((x) => /python/i.test(x)));
    r = run(["--no-browser"]);
    check("窓が動いている間、ブラウザ版は起動しない（rc=5）", r.status === 5 && (r.stdout + r.stderr).includes("デスクトップ版"), `rc=${r.status}`);
    r = WIN ? bat("stop.bat") : run(["--stop"]);
    const gone = await until(() => !alive(w), 30);
    let left = [];
    await until(() => (left = [...mine.keys()].filter((p) => processes().has(p))).length === 0, 20); // WebView は少し遅れて終わる
    check("stop で窓が終わり、何も残らない", !!gone && w.exitCode === 0 && left.length === 0 && r.status === 0, `窓の rc=${w.exitCode} 残り=${left.length} stop の rc=${r.status} ${r.stdout.trim()}`);

    // ---- ブラウザ版が先 ----
    if (WIN) {
      const c = cscript(path.join(APP, "Start.vbs"));
      check("Start.vbs が exe を起動する", c.status === 0, c.stdout + c.stderr);
    } else web = start(["--no-browser"]);
    const srv = await until(() => fs.existsSync(path.join(HOME, "runtime/server.json")) && JSON.parse(text(path.join(HOME, "runtime/server.json")) || "{}"), 40);
    const url = (srv && srv.url) || "http://127.0.0.1:1/";
    let health = {};
    for (let i = 0; i < 60 && !health.ready; i++) { health = await fetch(new URL("api/health", url)).then((x) => x.json()).catch((e) => ({ error: String(e) })); await sleep(250); }
    check("ブラウザ版が起動して応答する", health.ready === true && health.mode === "browser", JSON.stringify(health));
    check("設定に残っているポート番号（8791）は使わない", ![8791, 8792, 8793, 8794, 8795].includes(+new URL(url).port), url);
    if (WIN) { r = bat("launcher_check.bat"); check("launcher_check.bat は 0 と、画面の場所の入った 1 行", r.status === 0 && r.stdout.trim() === `ブラウザ版が使えます(${url})`, `rc=${r.status} ${r.stdout}`); }
    check("待ち受けはこの PC の中だけ（127.0.0.1）", new URL(url).hostname === "127.0.0.1");
    w2 = start([]);
    await sleep(6000); shot("blocked");
    check("ブラウザ版が動いている間、窓は処理を始めず理由の画面だけ出す", alive(w2) && info().kind === "browser" && connected() === 1, `${JSON.stringify(info())} つながった回数=${connected()}`);
    w2.kill();
    if (WIN) { r = bat("start.bat --no-browser"); check("start.bat で 2 つ目を起動しても、動いている画面を使って終わる", r.stdout.includes("exit code: 0"), r.stdout.slice(-300)); }
    r = run(["--stop"]);
    check("--stop でブラウザ版が終わる", r.status === 0 && !!(await until(() => !processes().has(health.pid), 30)), `rc=${r.status}`);

    // ---- 処理中（契約確認の試験の印）は止めない ----
    const busy = async () => {
      const p = spawn(EXE, ["--browser", "--launcher-protocol", "1"], { env: { ...env, LAUNCHER_CONTRACT_TEST_BUSY: "1" }, cwd: TMP, stdio: "ignore" });
      await until(() => run(["--status"]).stdout.includes('"busy"'), 30);
      return p;
    };
    web = await busy();
    r = WIN ? bat("stop.bat") : run(["--stop", "--ask"]);
    check("キーを押せない時の stop.bat は、訊かずに 3 を返す", r.status === 3 && r.stdout.includes("処理中") && !r.stdout.includes("Y/N") && alive(web), `rc=${r.status} ${r.stdout.trim()}`);
    if (WIN) {
      r = bat("launcher_stop.bat");
      check("launcher_stop.bat は訊かずに 3 と理由の 1 行", r.status === 3 && r.stdout.trim().split("\n").length === 1 && alive(web), `rc=${r.status} ${r.stdout.trim()}`);
      let scr = press("stop.bat", "n");
      check("stop.bat で N なら止めず 3", scr.includes("(Y/N)") && scr.includes("rc=3") && alive(web), scr);
      scr = press("stop.bat", "");
      check("stop.bat で Enter だけなら止めず 3（既定は N）", scr.includes("(Y/N)") && scr.includes("rc=3") && alive(web), scr);
      scr = press("stop.bat", "y");
      check("stop.bat で Y なら強制終了して 0", scr.includes("(Y/N)") && scr.includes("rc=0") && !!(await until(() => !alive(web), 20)), scr);
      web = await busy();
      r = bat("launcher_stop.bat --force");
    } else r = run(["--stop", "--force"]);
    check("--force なら止めて 0", r.status === 0 && !!(await until(() => !alive(web), 20)), `rc=${r.status} ${r.stdout.trim()}`);

    if (WIN) {
      const shows = (t) => t.includes("exit code: 0") && t.includes("設定");
      r = bat("start.bat --check-config");
      check("start.bat の出力をほかのプログラムが受け取れ、終了コードが伝わる", shows(r.stdout), r.stdout.slice(-400));
      const f = path.join(APP, "out.txt"), scr = path.join(TMP, "screen.txt");
      r = bat("start.bat --check-config > out.txt 2>&1");   // 引用符は node が書き換えるので使わない
      check("start.bat … > ファイル で書き出せる", shows(text(f)), `${text(f).slice(-400)} ${r.stderr}`);
      // 新しい黒い画面を本当に開いて、映った文字を読む
      spawnSync("powershell", ["-NoProfile", "-Command", `$p = Start-Process powershell '-NoProfile -ExecutionPolicy Bypass -File "${path.join(ROOT, "tests/windows/console.ps1")}" "start.bat --check-config" "${scr}"' -PassThru; if (-not $p.WaitForExit(50000)) { $p.Kill() }`], { env, cwd: APP, encoding: "utf8", timeout: 80000 });
      check("start.bat の様子が黒い画面に出る", text(scr).includes("exit code: 0") && text(scr).split("\n").filter((l) => l.trim()).length >= 3, text(scr).slice(-400));
    }
  } finally {
    for (const p of [w, web, w2]) if (p && alive(p)) p.kill();
  }
  console.log(`\n${n - ng}/${n} OK`);
  if (ng) console.log(logs().split("\n").slice(-60).join("\n"));
  process.exit(ng ? 1 : 0);
})();
