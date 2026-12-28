/* 試す・配るためのフォルダを作る（GitHub Actions の成果物 RNEConverter-trial。中身がそのまま zip になる）。
 *   node package/make.js <RNEConverter.exe> <できたものを置くフォルダ>    作って確かめる
 *   node package/make.js --check <フォルダ>                               確かめるだけ
 * ファイルが欠けていたら、名前を出して失敗する。 */
const fs = require("fs"), path = require("path");
const ROOT = path.resolve(__dirname, "..");
/* [zip の中の名前, もとの場所（リポジトリから）] */
const FILES = [
  ["試しに起動.bat", "package/試しに起動.bat"],
  ["RNEConverter.exe", null],
  ...["Start.vbs", "start.bat", "stop.bat", "launcher_check.bat", "launcher_stop.bat",
    "config/settings.json", "config/rne_list.json", "config/backup_list.json", "config/credentials.example.json"].map((f) => [f, f]),
];

function check(dir) {
  const bad = [];
  for (const [name] of FILES) {
    const f = path.join(dir, name);
    if (!fs.existsSync(f) || fs.statSync(f).size === 0) { bad.push(`無い（または空）: ${name}`); continue; }
    const b = fs.readFileSync(f);
    if (name.endsWith(".exe") && b.toString("latin1", 0, 2) !== "MZ") bad.push(`exe ではない: ${name}`);
    if (name.endsWith(".json")) try { JSON.parse(b.toString("utf8")); } catch (e) { bad.push(`読めない: ${name} ${e.message}`); }
    if (/\.(bat|vbs)$/.test(name) && /[^\r]\n/.test(b.toString("latin1"))) bad.push(`改行が CRLF ではない: ${name}`);
  }
  const all = fs.readdirSync(dir, { recursive: true, withFileTypes: true }).filter((e) => e.isFile()).map((e) => path.relative(dir, path.join(e.parentPath || e.path, e.name)).split(path.sep).join("/"));
  for (const n of all) if (!FILES.some((f) => f[0] === n)) bad.push(`入れないはずのもの: ${n}`);
  if (bad.length) { console.error("zip の中身が足りません:\n  " + bad.join("\n  ")); process.exit(1); }
  console.log(`zip の中身 ${FILES.length} 個を確かめました`);
}

const [a, b] = process.argv.slice(2);
if (a === "--check") check(b);
else {
  for (const [name, from] of FILES) {
    const to = path.join(b, name);
    fs.mkdirSync(path.dirname(to), { recursive: true });
    fs.copyFileSync(from ? path.join(ROOT, from) : a, to);   // 無ければここで失敗する
  }
  check(b);
}
