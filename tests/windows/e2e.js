/* Windows での通し試験: 偽の SymNavi（DDE に答える exe）と偽の SymNaviA.dll（32bit）を相手に、
 * 本物の RNEConverter.exe --run を動かす。窓の見張り・クリップボード・DDE・32bit PowerShell は本物の Windows の物を使う。
 *
 *   cargo build --release
 *   cargo build --release --manifest-path tests/windows/Cargo.toml -p fake-symnavi
 *   cargo build --release --manifest-path tests/windows/Cargo.toml -p fake-api --target i686-pc-windows-msvc
 *   node tests/windows/e2e.js <RNEConverter.exe> <SymNavi.exe> <SymNaviA.dll>
 *
 * 環境変数 RNE_WINE=wine なら Linux の wine で動かす（拡張 API は 32bit PowerShell が要るので飛ばす）。 */
const { spawnSync, execFileSync } = require("child_process");
const fs = require("fs");
const os = require("os");
const path = require("path");
const zlib = require("zlib");

const [EXE, NAVI, DLL] = process.argv.slice(2).map((p) => path.resolve(p));
const WINE = process.env.RNE_WINE;
const ROOT = path.resolve(__dirname, "..", "..");
const DIR = fs.mkdtempSync(path.join(os.tmpdir(), "rne_e2e_"));
const win = (p) => (WINE ? "Z:" + p.replace(/\//g, "\\") : p);
let ng = 0, n = 0;
const check = (name, ok, detail = "") => { n++; if (!ok) ng++; console.log(`${ok ? "OK  " : "NG  "}${name}${ok ? "" : "  " + detail}`); };

// ---- 答えの元（本物と同じ形の xls と、その中身） ----
const sjis = new Map();
{
  const dec = new TextDecoder("shift_jis");
  for (let i = 0; i < 256; i++) { const c = dec.decode(Uint8Array.of(i)); if (c.length === 1 && c !== "\ufffd") sjis.set(c, [i]); }
  for (let a = 0x81; a <= 0xfc; a++) for (let b = 0x40; b <= 0xfc; b++) {
    const c = dec.decode(Uint8Array.of(a, b));
    if (c.length === 1 && c !== "\ufffd" && !sjis.has(c)) sjis.set(c, [a, b]);
  }
}
const toSjis = (t) => Buffer.from([...t].flatMap((c) => sjis.get(c) || (() => { throw new Error("Shift-JIS に無い字: " + c); })()));
const golden = JSON.parse(zlib.gunzipSync(fs.readFileSync(path.join(ROOT, "core/tests/golden/xls.json.gz"))));
const page1 = golden.find((x) => x.name === "symnavi_page1.xls");
const put = (f, data) => { fs.mkdirSync(path.dirname(path.join(DIR, f)), { recursive: true }); fs.writeFileSync(path.join(DIR, f), data); return path.join(DIR, f); };
const xls = put("answer/page1.xls", Buffer.from(page1.xls, "hex"));
const rows = page1.tsv.split("\n").filter((l) => l).map((l) => l.split("\t"));
const csv = put("answer/page1.csv", toSjis(rows.map((r) => r.map((c) => `"${c.replace(/"/g, '""')}"`).join(",")).join("\r\n") + "\r\n"));
const apiTsv = put("answer/page1_sjis.tsv", toSjis(page1.tsv));

put("NAVICL/bin/SymNavi.exe", fs.readFileSync(NAVI));
if (DLL && fs.existsSync(DLL)) put("NAVICL/Rtl/SymNaviA.dll", fs.readFileSync(DLL));
for (const r of ["AAA", "BBB", "AAA_SAVEERR", "AAA_APIERR"]) { put(`rne/${r}.RNE`, "x"); put(`rne/${r}.tsv`, page1.tsv); }
const [ID, PASS] = ["navi-user-1", "navi-pass-9"];

const sleep = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
const ps = (cmd) => execFileSync("powershell", ["-NoProfile", "-Command", cmd], { encoding: "utf8" }).trim();
const leftover = () => (WINE ? "" : spawnSync("tasklist", ["/fi", "imagename eq SymNavi.exe", "/nh"], { encoding: "utf8" }).stdout).includes("SymNavi.exe");

// wine は環境変数が多いと落ちることがあるので、要る分だけ渡す
const ENV = WINE ? Object.fromEntries(["PATH", "HOME", "DISPLAY", "WINEPREFIX", "XAUTHORITY"].map((k) => [k, process.env[k] || ""])) : process.env;
let no = 0;
function run(title, { receive = "file", rne = ["AAA", "BBB"], args = ["--run"], pass = PASS, symnavi = {} }) {
  const home = path.join(DIR, `home${++no}`), app = path.join(DIR, `app${no}`), share = path.join(DIR, `share${no}`);
  fs.mkdirSync(share, { recursive: true });
  put(`app${no}/config/settings.json`, JSON.stringify({
    app_id: "RNEConverter",
    symnavi: { exe: win(path.join(DIR, "NAVICL/bin/SymNavi.exe")), args: "-d -u", server: "SRV1", receive, startup_wait_sec: 20, dde_timeout_sec: 30, excel_fallback: false, ...symnavi },
    extract: { mode: "symnavi", rne_dir: win(path.join(DIR, "rne")), tsv_dir: win(path.join(DIR, "rne")) },
    output: { save_dir: win(share), replace_wait_sec: 0, also_write_csv: true, also_write_parquet: true },
  }));
  put(`app${no}/config/rne_list.json`, JSON.stringify(rne.map((r) => ({ enabled: true, rne: r + ".RNE", output: r, key_columns: ["ﾛｯﾄ番号"] }))));
  put(`home${no}/config/credentials.json`, JSON.stringify({ id: ID, pass }));
  const log = path.join(DIR, `fake${no}.log`);
  const env = { ...ENV, RNE_CONVERTER_ROOT: win(app), RNE_CONVERTER_HOME: win(home), WINEDEBUG: "-all",
    FAKE_XLS: win(xls), FAKE_CSV: win(csv), FAKE_API_TSV: win(apiTsv), FAKE_LOG: win(log), FAKE_ID: ID, FAKE_PASS: PASS, FAKE_ARGS: `-d -u${ID},${PASS},SRV1` };
  const t0 = Date.now();
  const r = spawnSync(WINE || EXE, WINE ? [EXE, ...args] : args, { env, encoding: "utf8", timeout: 120000 });
  const out = (r.stdout || "") + (r.stderr || "");
  let files = "";
  (function walk(d) { for (const f of fs.readdirSync(d, { withFileTypes: true })) { const p = path.join(d, f.name); if (f.isDirectory()) walk(p); else if (/logs/.test(p)) files += fs.readFileSync(p, "utf8"); } })(home);
  const read = (f) => (fs.existsSync(path.join(share, f)) ? fs.readFileSync(path.join(share, f)) : null);
  const fake = fs.existsSync(log) ? fs.readFileSync(log, "utf8") : "";
  const last = fs.existsSync(path.join(home, "runtime/last_run.json")) ? JSON.parse(fs.readFileSync(path.join(home, "runtime/last_run.json"))) : {};
  console.log(`--- ${title}（${((Date.now() - t0) / 1000).toFixed(1)} 秒、rc=${r.status}）`);
  check("ID とパスワードがログ・記録・画面に出ていない", files.length > 500 && !(files + out).includes(ID) && !(files + out).includes(PASS));
  check("SymNavi が残っていない", !leftover());
  return { rc: r.status, out, logs: files, read, fake, last, starts: (fake.match(/^start args/gm) || []).length };
}

// ---- 正解: 取り出しを使わず、同じ表の TSV から作る ----
const base = run("正解（tsv_dir）", { args: ["--run", "--extract-mode", "tsv_dir"] });
check("正解ができた", base.rc === 0 && base.read("AAA.csv") && base.read("AAA.csv").length > 10000, base.out.slice(-1500));
const same = (r, name) => {
  const a = r.read(name + ".csv");
  check(`${name}: CSV が正解とバイト単位で同じ・SQLite と Parquet もある`, !!a && a.equals(base.read("AAA.csv")) && !!r.read(name + ".sqlite3") && !!r.read(name + ".parquet"), r.logs.split("\n").slice(-60).join("\n"));
};
const good = (r) => { check("rc=0", r.rc === 0, "rc=" + r.rc + "\n" + r.logs.split("\n").slice(-60).join("\n") + "\n" + r.fake); same(r, "AAA"); same(r, "BBB"); };
const screen = (r) => {
  check("SymNavi の起動は 1 回・引数が旧 VBA と同じ形", r.starts === 1 && r.fake.includes("start args_ok=true"), r.fake);
  check("起動画面はキャンセルで閉じた", r.fake.includes("start screen button=2"), r.fake);
  check("普通に閉じた（強制終了していない）", r.fake.includes("window close") && r.fake.trim().endsWith("exit"), r.fake);
};

let r = run("ファイルで受け取る", { receive: "file" });
good(r); screen(r);
check("保存の命令を 1 本 1 回だけ送った", (r.fake.match(/\[Save\(/g) || []).length === 2 && !r.fake.includes("[Copy"), r.fake);

const keep = "利用者がコピーしていた文字";
if (!WINE) ps(`Set-Clipboard -Value '${keep}'`);
r = run("クリップボードで受け取る", { receive: "clipboard" });
good(r); screen(r);
check("保存は頼んでいない", r.fake.includes("[Copy()]") && !r.fake.includes("[Save("), r.fake);
if (!WINE) { const now = ps("[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-Clipboard -Raw"); check("利用者のクリップボードの文字を戻した", now === keep, now); }

r = run("比べる", { receive: "compare" });
good(r); screen(r);
check("クリップボードとファイルの比べた結果をログに残した", /受け取り方の比較|比べる/.test(r.logs) && r.fake.includes("[Copy()]") && r.fake.includes("[Save("));

r = run("保存できない RNE があっても次へ進む", { rne: ["AAA_SAVEERR", "BBB"] });
check("rc=1・SYM-006・小窓の文言が残る", r.rc === 1 && r.logs.includes("SYM-006") && r.logs.includes("に保存できませんでした"), r.logs.split("\n").slice(-40).join("\n"));
same(r, "BBB");
check("同じ SymNavi を使い続けた", r.starts === 1, r.fake);

if (!WINE) {
  r = run("拡張 API", { receive: "api" });
  good(r);
  check("SymNavi の画面は使っていない", r.starts === 0, r.fake);
  r = run("拡張 API と比べる", { receive: "api_compare" });
  good(r); screen(r);
  check("比べた結果をログに残した（違い 0 個）", /API と比べる AAA.*数の書式をそろえると 0 個/.test(r.logs), r.logs.split("\n").filter((l) => l.includes("API")).join("\n"));
  r = run("拡張 API でだめな RNE だけ画面で取り出す", { receive: "api", rne: ["AAA_APIERR", "BBB"] });
  check("rc=0", r.rc === 0, r.logs.split("\n").slice(-60).join("\n"));
  same(r, "AAA_APIERR"); same(r, "BBB");
  check("画面で開いたのはその RNE だけ", r.starts === 1 && r.fake.includes("AAA_APIERR.RNE") && !r.fake.includes("BBB.RNE"), r.fake);
  r = run("拡張 API にログインできなければ全部画面で取り出す", { receive: "api", pass: PASS + "x" });
  check("rc=0", r.rc === 0, r.logs.split("\n").slice(-60).join("\n"));
  same(r, "AAA"); same(r, "BBB");
  check("理由がログに残る", r.logs.includes("login failed"));

  // cscript（accdb の移行・予備の方式）: ACE の無い PC では、理由を出して失敗する
  const x = spawnSync(EXE, ["--to-sqlite", "--accdb", put("answer/x.accdb", "x"), "--out", path.join(DIR, "x.sqlite3")], { encoding: "utf8", timeout: 60000, env: { ...process.env, RNE_CONVERTER_HOME: path.join(DIR, "hx") } });
  check("cscript を呼び、VBScript の失敗を伝える", x.status !== 0 && /accdb_to_tsv\.vbs|rc=\d/.test(x.stdout + x.stderr) && !fs.existsSync(path.join(DIR, "x.sqlite3")), `rc=${x.status} ${x.stdout}${x.stderr}`);
}
console.log(`\n${n - ng}/${n} OK`);
process.exitCode = ng ? 1 : 0;
