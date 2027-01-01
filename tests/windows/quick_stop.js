/* 窓の版を、起動した直後・最小化から戻した直後に止める（Windows。配る exe をそのまま使う。約 12 分。画面が答えない状態を 3 回作る）。
 *   node tests/windows/quick_stop.js <展開した zip のフォルダ>
 * 必要: playwright-core（未保存の入力をする時だけ、窓の中の画面につなぐ。つなぎ方は trial.js と同じ） */
const { chromium } = require("playwright-core");
const { spawn, spawnSync } = require("child_process");
const fs = require("fs"), os = require("os"), path = require("path");
const ZIP = path.resolve(process.argv[2]), TMP = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "rne_quick_")));
const exe = path.join(ZIP, "RNEConverter.exe"), HOME = path.join(TMP, "RNEConverter"), env = { ...process.env, RNE_CONVERTER_HOME: HOME };
let n = 0, ng = 0;
const check = (name, ok, d = "") => { n++; if (!ok) ng++; console.log(`${ok ? "OK  " : "NG  "}${name}${d ? "  " + d : ""}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (f, sec = 30) => { for (const t = Date.now(); Date.now() - t < sec * 1000; await sleep(50)) { const v = await f(); if (v) return v; } return null; };
const info = () => { try { return JSON.parse(fs.readFileSync(path.join(HOME, "runtime/instance.json"), "utf8")); } catch { return {}; } };
const stop = (...a) => { const t = Date.now(), r = spawnSync(exe, ["--stop", ...a], { env, encoding: "utf8", timeout: 60000 }); return { rc: r.status, sec: (Date.now() - t) / 1000, out: r.stdout.trim() }; };
const show = (pid, cmd) => spawnSync("powershell", ["-NoProfile", "-Command", `Add-Type -Name W -Namespace X -MemberDefinition '[DllImport("user32.dll")] public static extern bool ShowWindow(System.IntPtr h,int c); [DllImport("user32.dll")] public static extern bool IsIconic(System.IntPtr h);'; $h=(Get-Process -Id ${pid}).MainWindowHandle; [void][X.W]::ShowWindow($h,${cmd}); Start-Sleep -Milliseconds 50; [X.W]::IsIconic($h)`], { encoding: "utf8", timeout: 30000 }).stdout.trim();
/* 窓の中の画面（WebView2 の renderer）を止める・動かす。止めた数を返す */
const freeze = (on, then = "") => spawnSync("powershell", ["-NoProfile", "-Command", `[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -Name N -Namespace X -MemberDefinition '[DllImport("ntdll.dll")] public static extern int ${on ? "NtSuspendProcess" : "NtResumeProcess"}(System.IntPtr h);'; $n=0; $all=@(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -match '--type=renderer' -and $_.CommandLine -match 'rneconverter' } | ForEach-Object { (Get-Process -Id $_.ProcessId).Handle }); foreach($h in $all){ if([X.N]::${on ? "NtSuspendProcess" : "NtResumeProcess"}($h) -eq 0){ $n++ } }; ${then || "$n"}`], { env, encoding: "utf8", timeout: 60000 }).stdout.trim();
let p;
const open = async (ready = true) => { if (p && p.exitCode === null) { stop("--force"); await until(() => p.exitCode !== null, 10); } p = spawn(exe, [], { env, stdio: "ignore" }); await until(() => info().pid === p.pid && (!ready || info().state === "ready")); };
const ended = async (r) => r.rc === 0 && !!(await until(() => p.exitCode !== null, 5));   // 終わった知らせは少し遅れて届く
const text = (r) => `rc=${r.rc} ${r.sec.toFixed(1)} 秒 ${r.out}`;

(async () => {
  try {
    let r;
    for (const wait of [0, 300, 1000]) {
      await open(false); await sleep(wait); const was = info().state; r = stop();
      check(`起動して ${wait} ミリ秒で止める`, await ended(r), `${was} ${text(r)}`);
    }
    await open(); await sleep(3000);
    check("最小化した", show(p.pid, 6) === "True");
    // 画面が休まされて 3 分以上答えない状態を作る（窓の中の画面のプロセスを止めておく）
    await sleep(2000); const held = freeze(true); await sleep(200000);
    const back = show(p.pid, 9), t = Date.now();
    // 画面が動き出すのと同時に止める
    const out = freeze(false, `$o = & '${exe}' --stop | Out-String; "$LASTEXITCODE $o"`); r = { rc: +out.split(" ")[0], sec: (Date.now() - t) / 1000, out: out.slice(2).trim() };
    check("最小化して 3 分以上答えなかった画面を、戻した直後に止められる", +held > 0 && back === "False" && await ended(r), text(r));
    await open(); await sleep(3000); show(p.pid, 6); await sleep(2000); freeze(true); await sleep(200000); r = stop();
    check("最小化したまま答えなくても、未保存が無いと分かっているので止まる", await ended(r) && r.sec < 12, text(r));
    await open(); await sleep(3000); freeze(true); await sleep(200000); r = stop();
    check("表に出ているのに答えなければ、10 秒以内に断る", r.rc === 3 && r.sec < 10 && p.exitCode === null && r.out.includes("分かりません"), text(r));
    freeze(false); r = stop(); check("答えるようになれば、すぐ止まる", await ended(r), text(r));
    await open(); await sleep(3000); show(p.pid, 6); await sleep(5000); r = stop();
    check("最小化したままでも止まる", await ended(r), text(r));
    // 未保存なら、どの場合も断る
    await open();
    const b = await until(() => chromium.connectOverCDP("http://127.0.0.1:9333").catch(() => null));
    const page = await until(() => b.contexts().flatMap((c) => c.pages()).find((x) => x.url().includes("app.localhost")));
    await page.click("#tab-settings"); await page.fill('[data-k="output.table_name"]', "未保存"); await sleep(1000); await b.close();
    show(p.pid, 6); await sleep(3000); r = stop();
    check("未保存なら、最小化していても断る", r.rc === 3 && p.exitCode === null && r.out.includes("保存していない"), text(r));
    show(p.pid, 9); r = stop();
    check("未保存なら、戻した直後でも断る", r.rc === 3 && p.exitCode === null, text(r));
    r = stop("--force"); check("強制なら止まる", await ended(r), text(r));
    // 版の番号は 1 か所から
    const v = spawnSync(exe, ["--version"], { env, encoding: "utf8" }).stdout.split(" ")[1];
    const f = spawnSync("powershell", ["-NoProfile", "-Command", `$i=(Get-Item '${exe}').VersionInfo; $i.FileVersion+' '+$i.ProductVersion`], { encoding: "utf8" }).stdout.trim();
    const cargo = fs.readFileSync(path.resolve(__dirname, "../../Cargo.toml"), "utf8").match(/^version = "(.+)"/m)[1];
    check("版の番号が、Cargo.toml・--version・exe のプロパティで同じ", v === cargo && f.split(" ").every((x) => x === cargo), `${cargo} / ${v} / ${f}`);
  } catch (e) { check("最後まで動く", false, e.stack); }
  if (p && p.exitCode === null) p.kill();
  if (ng) { const d = path.join(HOME, "logs/rneconverter"); if (fs.existsSync(d)) for (const f of fs.readdirSync(d)) if (f.endsWith(".log")) console.log(fs.readFileSync(path.join(d, f), "utf8").slice(-3000)); }
  console.log(`\n${n - ng}/${n} OK`); process.exit(ng ? 1 : 0);
})();
