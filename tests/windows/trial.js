/* zip を展開して「試しに起動.bat」を開き、窓のボタンを本当に押して確かめる（Windows。配る exe をそのまま使う）。
 *   node tests/windows/trial.js <展開した zip のフォルダ>
 * 必要: playwright-core（窓の中の画面 WebView2 につなぐ。ブラウザは要らない）
 * この PC で本番を使っている形（設定・共有フォルダ・ツールのフォルダ）を作り、最後に、本番が 1 バイトも変わっていないことを見る。 */
const { chromium } = require("playwright-core");
const { DatabaseSync } = require("node:sqlite");
const { spawn, spawnSync } = require("child_process");
const crypto = require("crypto"), fs = require("fs"), os = require("os"), path = require("path");
const ROOT = path.resolve(__dirname, "..", "..");
const TMP = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "rne_trial_")));
let n = 0, ng = 0;
const check = (name, ok, d = "") => { n++; if (!ok) ng++; console.log(`${ok ? "OK  " : "NG  "}${name}${d ? "  " + d : ""}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (f, sec = 20) => { for (const t = Date.now(); Date.now() - t < sec * 1000; await sleep(200)) { const v = await f(); if (v) return v; } return null; };
const json = (f) => { try { return JSON.parse(fs.readFileSync(f, "utf8")); } catch { return null; } };
const put = (f, t) => { fs.mkdirSync(path.dirname(f), { recursive: true }); fs.writeFileSync(f, t); };
const tree = (d) => fs.readdirSync(d, { recursive: true, withFileTypes: true }).filter((e) => e.isFile()).map((e) => { const f = path.join(e.parentPath || e.path, e.name); return f + " " + crypto.createHash("sha1").update(fs.readFileSync(f)).digest("hex"); }).sort().join("\n");
const ps = (s) => spawnSync("powershell", ["-NoProfile", "-Command", "[Console]::OutputEncoding=[Text.Encoding]::UTF8;" + s], { encoding: "utf8", timeout: 60000 }).stdout.trim();
const alive = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };
const rows = (f, table = "仕掛") => { const db = new DatabaseSync(f, { readOnly: true }); try { return JSON.stringify(db.prepare(`SELECT * FROM "${table}"`).all()); } finally { db.close(); } };

/* zip を日本語と空白のあるフォルダに展開した形 */
const ZIP = path.join(TMP, "お試し 用"), BAT = path.join(ZIP, "試しに起動.bat");
for (const e of fs.readdirSync(process.argv[2], { recursive: true, withFileTypes: true })) if (e.isFile()) {
  const from = path.join(e.parentPath || e.path, e.name), to = path.join(ZIP, path.relative(process.argv[2], from));
  fs.mkdirSync(path.dirname(to), { recursive: true }); fs.copyFileSync(from, to);
}
const HOME = path.join(TMP, "home", "RNEConverter"), TRIAL = HOME + "_trial", SHARE = path.join(TMP, "本番の共有"), TOOL = path.join(TMP, "本番のツール");
const base = { ...process.env, RNE_CONVERTER_HOME: HOME };

/* 本番の形: 大きめの表 3 つ。SIKALOT は、変換中に × を押す間が取れるだけの大きさ */
const [head, ...body] = fs.readFileSync(path.join(ROOT, "core/tests/fixtures/SAMPLE.tsv"), "utf8").split(/\r?\n/).filter(Boolean);
const big = (len) => head + "\n" + Array.from({ length: len }, (_, i) => body[i % body.length]).join("\n") + "\n";
function makeReal() {
  for (const f of ["RNEConverter.exe", "stop.bat", "config/settings.json", "config/rne_list.json", "config/backup_list.json"]) { const to = path.join(TOOL, f); fs.mkdirSync(path.dirname(to), { recursive: true }); fs.copyFileSync(path.join(ZIP, f), to); }
  for (const x of ["SIKAHIKINOW", "SIKALOTNOW", "SIKAODRNOW"]) { put(path.join(TOOL, "rne", x + ".RNE"), "x"); put(path.join(TOOL, "rne", x + ".tsv"), big(x === "SIKALOTNOW" ? 400000 : 60000)); }
  fs.mkdirSync(SHARE);
  put(path.join(HOME, "config/settings.json"), JSON.stringify({ extract: { mode: "tsv_dir" }, output: { save_dir: SHARE }, server: { open_browser: false } }));
}
const realExe = path.join(TOOL, "RNEConverter.exe"), exe = path.join(ZIP, "RNEConverter.exe");
const run = (file, args) => spawnSync(file, args, { env: base, encoding: "utf8", timeout: 90000 });

/* 窓の中の画面につなぐ口。管理者で動く Actions では環境変数が効かないので、同じ値をポリシーにも書いておく（windows.yml） */
const port = 9333;
/* 「試しに起動.bat」をダブルクリックしたのと同じ。窓の中の画面を返す */
async function open(home = TRIAL) {
  await until(async () => { try { await fetch(`http://127.0.0.1:${port}/json/version`); return false; } catch { return true; } });   // 前の窓の分が片付くまで
  const env = { ...base, RNE_CONVERTER_HOME: home.replace(/_trial$/, ""), WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}` };
  const r = spawnSync("cmd.exe", ["/d", "/c", BAT, "nopause"], { env, cwd: TMP, encoding: "utf8", timeout: 30000 });
  const up = await until(async () => { try { return (await fetch(`http://127.0.0.1:${port}/json/version`)).ok; } catch { return false; } }, 60);
  if (!up) {
    const logs = path.join(home, "logs/rneconverter");
    throw new Error([`窓の中の画面につながらない bat=${r.status} ${r.stdout}`, ps("Get-CimInstance Win32_Process | Where-Object { $_.Name -match 'RNEConverter|msedgewebview2' } | ForEach-Object { $_.Name + ' ' + $_.CommandLine } | Select-Object -First 4"),
      ...(fs.existsSync(logs) ? fs.readdirSync(logs).map((f) => fs.readFileSync(path.join(logs, f), "utf8").slice(-1500)) : ["ログが無い"])].join("\n"));
  }
  const b = await chromium.connectOverCDP(`http://127.0.0.1:${port}`);
  const page = await until(() => b.contexts().flatMap((c) => c.pages()).find((p) => p.url().includes("app.localhost")));
  await page.waitForSelector("#items input", { timeout: 30000 });
  const answers = []; page.asked = [];
  page.answer = (...a) => answers.push(...a);
  page.on("dialog", async (d) => { page.asked.push(d.message()); try { await (answers.length && !answers.shift() ? d.dismiss() : d.accept()); } catch { /* 終わった */ } });
  return { page, pid: json(path.join(home, "runtime/instance.json")).pid, b };
}
const cross = (pid) => ps(`(Get-Process -Id ${pid}).CloseMainWindow()`);   // 窓の ×
const done = (p, sec = 90) => p.waitForFunction(() => !document.querySelector("#result").hidden && !document.querySelector("#btn-run").disabled, null, { timeout: sec * 1000 });
const made = () => fs.existsSync(path.join(TRIAL, "output")) ? fs.readdirSync(path.join(TRIAL, "output")).sort().join(",") : "";

(async () => {
  let w, real;
  try {
    // ---- 0. 欠けた zip・展開していない zip ----
    const lone = path.join(TMP, "lone"); fs.mkdirSync(lone); fs.copyFileSync(BAT, path.join(lone, "試しに起動.bat"));
    check("展開せずに開くと、理由を出して終わる", spawnSync("cmd.exe", ["/d", "/c", path.join(lone, "試しに起動.bat"), "nopause"], { timeout: 20000 }).status === 1);

    // ---- 1. この PC で初めて使う ----
    const NEW = path.join(TMP, "new", "RNEConverter_trial");
    w = await open(NEW);
    check("初めての PC では見本で動くと出る", (await w.page.textContent("#trial")).includes("見本"), await w.page.textContent("#trial"));
    await w.page.click("#btn-run"); await done(w.page);
    check("見本で 3 本できる", fs.readdirSync(path.join(NEW, "output")).filter((f) => f.endsWith(".sqlite3")).length === 3);
    check("本番の設定の場所は作らない", !fs.existsSync(path.join(TMP, "new", "RNEConverter")));
    await w.page.click("#btn-shutdown");
    check("「ツールを終了」で終わる", !!(await until(() => !alive(w.pid))));

    // ---- 2. 本番を使っている PC ----
    makeReal();
    let r = run(realExe, ["--run"]);
    check("本番の形を用意（3 本できている）", r.status === 0 && fs.readdirSync(SHARE).length === 3, `rc=${r.status}`);
    const conf = () => tree(path.join(HOME, "config")) + tree(TOOL) + tree(SHARE), before = conf(), all = tree(HOME);

    w = await open(); let p = w.page;
    check("本番の設定の写しで動くと出る", (await p.textContent("#trial")).includes("写し"), await p.textContent("#trial"));
    check("窓の題に「試し」と出る", ps(`(Get-Process -Id ${w.pid}).MainWindowTitle`).includes("試し"));
    await p.waitForFunction(() => document.querySelectorAll("#checks li:not(.muted)").length > 0);
    await p.locator("#items label", { hasText: "SIKAODR" }).click();
    await p.click("#btn-run"); await done(p);
    check("実行ボタンで、選んだ 2 本だけできる", made() === "SIKAHIKI.sqlite3,SIKALOT.sqlite3", made());
    check("できた中身が本番の結果と同じ", rows(path.join(TRIAL, "output/SIKALOT.sqlite3")) === rows(path.join(SHARE, "SIKALOT.sqlite3")));
    await p.click("#tab-data"); await p.locator("#data-list button").first().click();
    await p.waitForSelector("#panel-data table tbody tr", { timeout: 15000 });
    check("データ確認に表が出る", (await p.locator("#panel-data table tbody tr").count()) > 10);
    await p.click("#tab-history"); await p.waitForSelector("#hist-list button");
    check("履歴に出る", (await p.locator("#hist-list button").count()) >= 1);
    await p.click("#tab-log"); check("ログタブが開く", (await p.textContent("#panel-log")).length > 200);
    await p.click("#tab-settings");
    await p.fill('[data-k="output.save_dir"]', SHARE); await p.fill('[data-k="output.table_name"]', "試しの表");
    await p.click("#btn-save"); await p.waitForSelector("#toast:not([hidden])");
    check("保存ボタンで設定が残る", json(path.join(TRIAL, "config/settings.json")).output.table_name === "試しの表");
    await p.click("#tab-run"); await p.click("#btn-run"); await until(() => { try { rows(path.join(TRIAL, "output/SIKALOT.sqlite3"), "試しの表"); return true; } catch { return false; } }, 60); await done(p);
    check("保存先を本番に変えて実行しても、試しの場所にだけ書く", conf() === before && made() === "SIKAHIKI.sqlite3,SIKALOT.sqlite3");
    check("ここまで本番のデータの場所は 1 バイトも変わらない", tree(HOME) === all);

    // ---- 3. 二重起動 ----
    spawnSync("cmd.exe", ["/d", "/c", BAT, "nopause"], { env: base, timeout: 30000 }); await sleep(4000);
    const count = () => +ps(`@(Get-CimInstance Win32_Process -Filter "Name='RNEConverter.exe'").Count`);
    check("もう一度開いても窓は 1 つ", count() === 1 && alive(w.pid), `${count()}`);
    real = spawn(realExe, [], { env: base, stdio: "ignore" });
    check("本番の窓は、試しと一緒に開ける", !!(await until(() => run(realExe, ["--status"]).status === 0, 60)) && alive(w.pid) && real.exitCode === null);
    r = spawnSync("cmd.exe", ["/d", "/c", path.join(TOOL, "stop.bat")], { env: base, encoding: "utf8", timeout: 60000 });
    check("本番の stop.bat は本番だけを止める", r.status === 0 && !!(await until(() => real.exitCode !== null)) && alive(w.pid), `rc=${r.status}`);

    // ---- 4. 窓の × ----
    await p.click("#tab-settings"); await p.fill('[data-k="output.table_name"]', "保存しない");
    check("画面の確認は、答えを待つ本物の確認", await p.evaluate(() => /native code/.test(String(window.confirm))));
    p.answer(false); cross(w.pid);
    check("未保存で × を押すと訊く。やめれば閉じない", !!(await until(() => p.asked.some((m) => m.includes("保存していない")))) && (await sleep(2500), alive(w.pid)), p.asked.join(" / "));
    await p.fill('[data-k="output.table_name"]', "試しの表");
    await p.click("#tab-run"); p.asked.length = 0;
    await p.click("#btn-run"); await p.waitForFunction(() => document.querySelector("#btn-run").disabled);
    p.answer(false); cross(w.pid);
    check("変換中に × を押すと訊く。やめれば続く", !!(await until(() => p.asked.some((m) => m.includes("中断")))) && alive(w.pid), p.asked.join(" / "));
    await done(p);
    // 画面が答えない時は、exe が自分で訊く
    await p.evaluate(() => { window.__rneCloseRequested = undefined; });
    await p.click("#btn-run"); await p.waitForFunction(() => document.querySelector("#btn-run").disabled);
    cross(w.pid);
    /* exe が出す確かめの窓のボタンを、マウスで押す */
    const press = (name) => ps(`Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
      Add-Type -Name M -Namespace X -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y); [DllImport("user32.dll")] public static extern void mouse_event(uint f,uint x,uint y,uint d,System.UIntPtr e); [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();'
      [void][X.M]::SetProcessDPIAware()
      $A=[Windows.Automation.AutomationElement]; $T=[Windows.Automation.TreeScope]
      $mine=New-Object Windows.Automation.PropertyCondition($A::ProcessIdProperty,${w.pid})
      foreach($i in 1..20){
        foreach($win in $A::RootElement.FindAll($T::Children,$mine)){
          if($win.Current.ClassName -ne '#32770'){ continue }
          foreach($e in $win.FindAll($T::Descendants,[Windows.Automation.Condition]::TrueCondition)){
            if($e.Current.Name -eq '${name}'){
              Start-Sleep -Milliseconds 700; $r=$e.Current.BoundingRectangle
              [void][X.M]::SetCursorPos([int]($r.X+$r.Width/2),[int]($r.Y+$r.Height/2)); Start-Sleep -Milliseconds 100
              [X.M]::mouse_event(2,0,0,0,[UIntPtr]::Zero); [X.M]::mouse_event(4,0,0,0,[UIntPtr]::Zero); 'pressed'; exit } } }
        Start-Sleep -Milliseconds 300 }`);
    { // 診断（一時的）
      const r = spawnSync("powershell", ["-NoProfile", "-Command", `[Console]::OutputEncoding=[Text.Encoding]::UTF8
      Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes,System.Drawing,System.Windows.Forms
      Add-Type -Name M -Namespace X -MemberDefinition '[DllImport("user32.dll",CharSet=CharSet.Unicode)] public static extern System.IntPtr FindWindowW(string c,string n); [DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow(); [DllImport("user32.dll")] public static extern System.IntPtr WindowFromPoint(System.Drawing.Point p); [DllImport("user32.dll")] public static extern bool IsWindow(System.IntPtr h); [DllImport("user32.dll")] public static extern bool IsWindowEnabled(System.IntPtr h); [DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y); [DllImport("user32.dll")] public static extern void mouse_event(uint f,uint x,uint y,uint d,System.UIntPtr e); [DllImport("user32.dll",SetLastError=true)] public static extern System.IntPtr SendMessageTimeoutW(System.IntPtr h,uint m,System.IntPtr w,System.IntPtr l,uint f,uint t,out System.IntPtr r);' -ReferencedAssemblies System.Drawing
      function shot($n){ $b=[Windows.Forms.Screen]::PrimaryScreen.Bounds; $m=New-Object Drawing.Bitmap $b.Width,$b.Height; $g=[Drawing.Graphics]::FromImage($m); $g.CopyFromScreen(0,0,0,0,$m.Size); $q=New-Object Drawing.Bitmap $m,640,480; $o=New-Object IO.MemoryStream; $q.Save($o,[Drawing.Imaging.ImageFormat]::Jpeg); 'SHOT '+$n+' '+$b.Width+'x'+$b.Height; $t=[Convert]::ToBase64String($o.ToArray()); for($i=0;$i -lt $t.Length;$i+=800){ 'B64'+$n+' '+$t.Substring($i,[Math]::Min(800,$t.Length-$i)) } }
      $h=[IntPtr]::Zero; foreach($i in 1..40){ $h=[X.M]::FindWindowW('#32770','RNE Converter'); if($h -ne 0){break}; Start-Sleep -Milliseconds 200 }
      Start-Sleep 1; "dialog $h front $([X.M]::GetForegroundWindow()) enabled $([X.M]::IsWindowEnabled($h))"
      $w=[Windows.Automation.AutomationElement]::FromHandle($h)
      $e=$w.FindFirst('Descendants',(New-Object Windows.Automation.PropertyCondition([Windows.Automation.AutomationElement]::NameProperty,'中断して終了する')))
      $r=$e.Current.BoundingRectangle; "rect $r off $($e.Current.IsOffscreen) en $($e.Current.IsEnabled) h $($e.Current.NativeWindowHandle)"
      shot 1
      $x=[int]($r.X+$r.Width/2); $y=[int]($r.Y+$r.Height/2); "at $([X.M]::WindowFromPoint((New-Object Drawing.Point $x,$y)))"
      "cursor $([X.M]::SetCursorPos($x,$y))"; [X.M]::mouse_event(2,0,0,0,[UIntPtr]::Zero); [X.M]::mouse_event(4,0,0,0,[UIntPtr]::Zero); Start-Sleep 2; "click -> $([X.M]::IsWindow($h))"
      try{ $e.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke(); 'invoked' }catch{ "invoke err $_" }; Start-Sleep 2; "invoke -> $([X.M]::IsWindow($h))"
      $o=[IntPtr]::Zero; "tdm $([X.M]::SendMessageTimeoutW($h,1126,[IntPtr]1000,[IntPtr]::Zero,2,3000,[ref]$o)) $o"; Start-Sleep 2; "tdm -> $([X.M]::IsWindow($h))"
      shot 2`], { encoding: "utf8", timeout: 90000 });
      console.log(r.stdout, r.stderr.slice(0, 1500)); await sleep(4000); console.log("alive", alive(w.pid));
    }
    check("画面が答えない時も、変換中なら exe が訊く。「中断して終了する」で終わる", press("中断して終了する") === "pressed" && !!(await until(() => !alive(w.pid), 30)));
    check("中断しても作りかけが残らない", made() === "SIKAHIKI.sqlite3,SIKALOT.sqlite3" && rows(path.join(TRIAL, "output/SIKALOT.sqlite3"), "試しの表").length > 1000, made());
    if (alive(w.pid)) throw new Error("窓が終わっていない");

    // ---- 5. 開き直し ----
    w = await open(); p = w.page;
    await p.click("#tab-settings");
    check("開き直しても、設定と選択が残る", (await p.inputValue('[data-k="output.table_name"]')) === "試しの表" && !(await p.getByLabel("SIKAODR", { exact: true }).isChecked()));
    cross(w.pid);
    check("何も無ければ、× ですぐ終わる", !!(await until(() => !alive(w.pid))) && p.asked.length === 0);
    check("最後まで、本番の設定・ツール・共有フォルダは変わらない", conf() === before);
    check("プロセスが残らない", !!(await until(() => count() === 0)), `${count()}`);
  } catch (e) {
    check("最後まで動く", false, e.stack);
    const d = path.join(TRIAL, "logs/rneconverter");
    if (fs.existsSync(d)) for (const f of fs.readdirSync(d)) if (f.endsWith(".log")) console.log(f + "\n" + fs.readFileSync(path.join(d, f), "utf8").slice(-1800));
  } finally {
    for (const pid of [w && w.pid, real && real.pid]) if (pid && alive(pid)) try { process.kill(pid); } catch { /* 済み */ }
  }
  console.log(`\n${n - ng}/${n} OK`);
  process.exit(ng ? 1 : 0);
})();
