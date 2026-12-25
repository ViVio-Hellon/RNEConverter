/* ブラウザ試験の共通部分。作業フォルダを作り、抽出方式を tsv_dir にして試験用の TSV を置き、exe を起動する。
 * 必要: Node.js と playwright（この試験だけが使う。ツール本体は exe 1 つで動く）。
 * exe は `cargo build`（デバッグ版）のもの。環境変数 RNE_EXE で変えられる。
 * RNE_TEST_SLOW_MS（生成をわざと遅くして「実行中」を見る）は、デバッグ版だけが受け付ける。 */
const { spawn } = require("child_process");
const fs = require("fs");
const os = require("os");
const path = require("path");

const ROOT = path.resolve(__dirname, "..", "..");
const EXE = process.env.RNE_EXE || path.join(ROOT, "target", "debug", process.platform === "win32" ? "RNEConverter.exe" : "RNEConverter");

exports.setup = function (port) {
  const DIR = fs.mkdtempSync(path.join(process.env.RNE_TEST_DIR || os.tmpdir(), "rne_webtest_"));
  const app = path.join(DIR, "app");
  fs.cpSync(path.join(ROOT, "config"), path.join(app, "config"), { recursive: true });
  for (const d of ["share", "local", "app/rne"]) fs.mkdirSync(path.join(DIR, d), { recursive: true });
  for (const n of ["SIKAHIKINOW", "SIKALOTNOW", "SIKAODRNOW"]) {
    fs.copyFileSync(path.join(ROOT, "core", "tests", "fixtures", "SAMPLE.tsv"), path.join(app, "rne", `${n}.tsv`));
    fs.writeFileSync(path.join(app, "rne", `${n}.RNE`), "x");
  }
  const file = path.join(app, "config", "settings.json");
  const cfg = JSON.parse(fs.readFileSync(file, "utf8").replace(/^\uFEFF/, ""));
  cfg.extract.mode = "tsv_dir";
  Object.assign(cfg.output, { save_dir: path.join(DIR, "share"), replace_wait_sec: 0 });
  cfg.server = { ...cfg.server, port, open_browser: false };
  fs.writeFileSync(file, JSON.stringify(cfg, null, 2));
  const env = { ...process.env, RNE_CONVERTER_ROOT: app, RNE_CONVERTER_HOME: path.join(DIR, "local", "RNEConverter"), RNE_TEST_SLOW_MS: "2000" };
  const launch = (opt = {}) => {
    const p = spawn(EXE, ["--no-browser"], { env, cwd: app, ...opt });
    if (p.stdout) { p.stdout.on("data", () => {}); p.stderr.on("data", () => {}); }
    return p;
  };
  return { DIR, URL: `http://127.0.0.1:${port}/`, env, launch, LOADING: path.join(ROOT, "core", "assets", "web", "loading.html") };
};
