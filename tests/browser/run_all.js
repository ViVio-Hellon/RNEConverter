/* ブラウザ試験を全部流す: cargo build のあと  node tests/browser/run_all.js
 * boot_* は待機画面が同じ範囲のポートを見に行くので、重ならないように続けて流す。 */
const { spawn } = require("child_process");
const path = require("path");
const run = (n) => new Promise((ok) => {
  const p = spawn(process.execPath, [path.join(__dirname, n + ".js")]);
  let out = "";
  p.stdout.on("data", (d) => { out += d; }); p.stderr.on("data", (d) => { out += d; });
  p.on("exit", (code) => { console.log(`=== ${n}: ${code === 0 ? "OK" : "NG"}\n${code === 0 ? out.trim().split("\n").pop() : out}`); ok(code === 0); });
});
(async () => {
  const boots = async () => (await run("boot_and_rne")) && (await run("boot_probe"));
  const r = await Promise.all([run("two_tabs"), run("history"), run("pick"), run("reconnect"), boots()]);
  process.exit(r.every(Boolean) ? 0 : 1);
})();
