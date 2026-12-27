/* ブラウザ試験を全部流す: cargo build のあと  node tests/browser/run_all.js
 * どれも自分の作業フォルダと番号（--port。試験用）を使うので、同時に流せる。 */
const { spawn } = require("child_process");
const path = require("path");
const run = (n) => new Promise((ok) => {
  const p = spawn(process.execPath, [path.join(__dirname, n + ".js")]);
  let out = "";
  p.stdout.on("data", (d) => { out += d; }); p.stderr.on("data", (d) => { out += d; });
  p.on("exit", (code) => { console.log(`=== ${n}: ${code === 0 ? "OK" : "NG"}\n${code === 0 ? out.trim().split("\n").pop() : out}`); ok(code === 0); });
});
(async () => {
  const r = await Promise.all(["boot_and_rne", "two_tabs", "history", "pick", "picks_move", "unsaved", "reconnect"].map(run));
  process.exit(r.every(Boolean) ? 0 : 1);
})();
