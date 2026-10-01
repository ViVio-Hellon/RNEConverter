/* RNE Converter 画面。外部ライブラリなし。
 *
 * 複数タブの約束:
 *  - 実行状態はサーバーに 1 つ。どのタブも /api/status を見て同じ進捗を出す。
 *  - 実行中に別のタブで「実行」を押すと 409 が返り、今の実行の進捗を見せる。
 *  - 設定は revision 付きで保存する。別のタブが先に保存していたら 409 で止め、上書きしない。
 *  - 別のタブで保存された設定は、未保存の変更が無ければ自動で読み直す。あれば知らせる。
 *  - サーバーが再起動したら（instance が変わる）、未保存の変更が無ければページを読み直す。
 */
(function () {
  "use strict";
  const $ = (id) => document.getElementById(id);
  const meta = (n) => (document.querySelector(`meta[name="${n}"]`) || {}).content || "";
  const TOKEN = meta("app-token");
  const INSTANCE = meta("app-instance");
  const TAB_ID = Math.random().toString(36).slice(2, 10);

  const st = {
    form: null,          // サーバーから読んだ設定
    loadedJson: "",      // 読んだ時点のフォーム内容（未保存判定用）
    revision: "",
    logSeq: 0,
    lastJob: 0,
    running: false,
    connFails: 0,
    staleBanner: false,
    saving: false,
  };

  // ---------------- 通信 ----------------
  async function api(path, opts = {}) {
    const init = { method: opts.method || "GET", headers: { "X-App-Token": TOKEN, "X-Tab-Id": TAB_ID }, cache: "no-store" };
    if (opts.body !== undefined) {
      init.headers["Content-Type"] = "application/json";
      init.body = JSON.stringify(opts.body);
    }
    const res = await fetch(path, init);
    let data = {};
    try { data = await res.json(); } catch (_) { data = {}; }
    if (res.status === 403 && data.reload) {
      // ツールが再起動してトークンが変わった。未保存の変更が無ければ読み直して新しいサーバーにつなぐ
      if (!isDirty()) { location.reload(); return new Promise(() => {}); }
      showBanner("ツールが再起動されました。保存していない設定の変更があります。内容を控えてから再読み込みしてください。", "err",
        [["再読み込み", () => { window.onbeforeunload = null; st.form = null; location.reload(); }]]);
      const err = new Error("reload-required"); err.reloadRequired = true; throw err;
    }
    return { ok: res.ok, status: res.status, data };
  }

  // ---------------- 表示の小道具 ----------------
  let toastTimer = null;
  function toast(msg) {
    const t = $("toast"); t.textContent = msg; t.hidden = false;
    clearTimeout(toastTimer); toastTimer = setTimeout(() => { t.hidden = true; }, 3500);
  }
  function showBanner(text, kind, actions) {
    const b = $("banner"); $("banner-text").textContent = text;
    b.className = "banner" + (kind === "err" ? " err" : "");
    const box = $("banner-actions"); box.textContent = "";
    (actions || []).forEach(([label, fn]) => {
      const btn = document.createElement("button"); btn.type = "button"; btn.className = "btn btn-small"; btn.textContent = label;
      btn.addEventListener("click", fn); box.appendChild(btn);
    });
    b.hidden = false;
  }
  function hideBanner() { $("banner").hidden = true; }
  function el(tag, cls, text) { const e = document.createElement(tag); if (cls) e.className = cls; if (text !== undefined) e.textContent = text; return e; }
  function fmtSec(s) { if (s == null) return ""; const m = Math.floor(s / 60), r = s % 60; return `経過 ${String(m).padStart(2, "0")}:${String(r).padStart(2, "0")}`; }

  // ---------------- タブ ----------------
  function selectTab(name) {
    document.querySelectorAll(".tab").forEach((t) => t.setAttribute("aria-selected", String(t.dataset.tab === name)));
    document.querySelectorAll(".panel").forEach((p) => { p.hidden = p.dataset.panel !== name; });
    try { localStorage.setItem("rne-tab", name); } catch (_) { /* 使えなくてもよい */ }
    if (name === "run") loadChecks();
    if (name === "data") loadDataList();
  }
  document.querySelectorAll(".tab").forEach((t) => t.addEventListener("click", () => selectTab(t.dataset.tab)));

  // ---------------- 設定フォーム ----------------
  const getPath = (obj, k) => k.split(".").reduce((o, p) => (o == null ? undefined : o[p]), obj);
  function setPath(obj, k, v) { const ps = k.split("."); let o = obj; ps.slice(0, -1).forEach((p) => { o[p] = o[p] || {}; o = o[p]; }); o[ps[ps.length - 1]] = v; }

  function fillForm(form) {
    document.querySelectorAll("[data-k]").forEach((inp) => {
      const v = getPath(form, inp.dataset.k);
      if (inp.type === "checkbox") inp.checked = !!v; else inp.value = v == null ? "" : v;
    });
    $("f-cred-pass").value = "";
    $("f-cred-clear").checked = false;
    $("f-cred-pass").placeholder = form.credentials.has_password ? "登録済み（変更する時だけ入力）" : "未登録";
    $("cred-hint").textContent = `保存先: ${form.resolved.credentials_file}（この PC のユーザー領域。パスワードは画面に表示しません）`;
    $("rne-dir-resolved").textContent = `実際のフォルダ: ${form.resolved.rne_dir}`;
    renderRneRows(form.rne_list);
    checkRneFiles();
  }

  function renderRneRows(list) {
    const tb = $("rne-rows"); tb.textContent = "";
    (list || []).forEach((r) => tb.appendChild(rneRow(r)));
    if (!list || !list.length) tb.appendChild(rneRow({ enabled: true, rne: "", output: "", key_columns: [] }));
  }
  function rneRow(r) {
    const tr = el("tr");
    const c1 = el("td", "c-en"); const en = el("input"); en.type = "checkbox"; en.checked = r.enabled !== false; en.dataset.f = "enabled"; en.setAttribute("aria-label", "有効"); c1.appendChild(en);
    const c2 = el("td"); const cell = el("div", "rne-cell"); const wrap = el("div", "rne-file");
    const rne = el("input"); rne.type = "text"; rne.value = r.rne || ""; rne.dataset.f = "rne"; rne.placeholder = "例: SIKAHIKINOW.RNE または C:\\…\\SIKAHIKINOW.RNE"; rne.spellcheck = false;
    const pick = el("button", "btn btn-small", "選ぶ…"); pick.type = "button";
    const status = el("div", "rne-status"); status.dataset.f = "status";
    pick.addEventListener("click", () => {
      // いま入っているファイルのフォルダから開く（無ければ RNE フォルダ）
      const known = status.dataset.path || "";
      const start = known ? known.replace(/[\\/][^\\/]*$/, "") : currentRneDir();
      openPicker({ kind: "file", ext: ".rne", start, onChoose: (p) => {
        const dir = currentRneDir().replace(/[\\/]+$/, "");
        const inside = p.toLowerCase().startsWith(dir.toLowerCase() + "\\") || p.toLowerCase().startsWith(dir.toLowerCase() + "/");
        rne.value = inside && !p.slice(dir.length + 1).match(/[\\/]/) ? p.slice(dir.length + 1) : p;
        if (!out.value) out.value = rne.value.replace(/^.*[\\/]/, "").replace(/\.rne$/i, "").replace(/NOW$/i, "");
        markDirty(); checkRneFiles();
      } });
    });
    rne.addEventListener("input", () => scheduleRneCheck());
    wrap.append(rne, pick); cell.append(wrap, status); c2.appendChild(cell);
    const c3 = el("td"); const out = el("input"); out.type = "text"; out.value = r.output || ""; out.dataset.f = "output"; out.placeholder = "例: SIKAHIKI"; c3.appendChild(out);
    const c4 = el("td"); const keys = el("input"); keys.type = "text"; keys.value = (r.key_columns || []).join(","); keys.dataset.f = "key_columns"; c4.appendChild(keys);
    const c5 = el("td"); const del = el("button", "btn btn-small btn-ghost", "削除"); del.type = "button";
    del.addEventListener("click", () => { tr.remove(); markDirty(); }); c5.appendChild(del);
    tr._overrides = r.type_overrides || {};
    tr.append(c1, c2, c3, c4, c5);
    return tr;
  }
  function currentRneDir() { return (st.form && st.form.resolved.rne_dir) || $("f-rne_dir").value; }

  // 各行の RNE ファイルが実際にあるか（保存前の入力で確かめる）
  let rneTimer = null, rneSeq = 0;
  function scheduleRneCheck() { clearTimeout(rneTimer); rneTimer = setTimeout(checkRneFiles, 400); }
  async function checkRneFiles() {
    const trs = [...$("rne-rows").querySelectorAll("tr")];
    const rows = trs.map((tr) => tr.querySelector('[data-f="rne"]').value.trim());
    const seq = ++rneSeq;
    let r;
    try { r = await api("/api/rne/resolve", { method: "POST", body: { rne_dir: $("f-rne_dir").value, rows } }); } catch (e) { return; }
    if (seq !== rneSeq || !r.ok) return;
    if (st.form) st.form.resolved.rne_dir = r.data.rne_dir;
    $("rne-dir-resolved").textContent = `実際のフォルダ: ${r.data.rne_dir}`;
    r.data.items.forEach((it, i) => {
      const s = trs[i] && trs[i].querySelector('[data-f="status"]'); if (!s) return;
      s.className = "rne-status " + it.state; s.dataset.path = it.path || "";
      s.textContent = it.state === "ok" ? `✓ 見つかりました: ${it.path}`
        : it.state === "missing" ? `✕ 見つかりません: ${it.path}`
        : it.state === "timeout" ? `… 応答がありません（ネットワーク）: ${it.path}` : "RNE ファイルを指定してください";
    });
  }

  function collectForm() {
    const f = { output: {}, lock: {}, extract: {}, symnavi: {}, cscript: {}, credentials: {} };
    document.querySelectorAll("[data-k]").forEach((inp) => {
      let v = inp.type === "checkbox" ? inp.checked : inp.value;
      if (inp.type === "number") v = inp.value === "" ? "" : Number(inp.value);
      setPath(f, inp.dataset.k, v);
    });
    f.rne_list = [...$("rne-rows").querySelectorAll("tr")].map((tr) => ({
      enabled: tr.querySelector('[data-f="enabled"]').checked,
      rne: tr.querySelector('[data-f="rne"]').value.trim(),
      output: tr.querySelector('[data-f="output"]').value.trim(),
      key_columns: tr.querySelector('[data-f="key_columns"]').value.split(",").map((s) => s.trim()).filter(Boolean),
      type_overrides: tr._overrides || {},
    })).filter((r) => r.rne || r.output);
    const pw = $("f-cred-pass").value;
    if (pw) f.credentials.password = pw;
    if ($("f-cred-clear").checked) f.credentials.clear_password = true;
    return f;
  }
  const formJson = () => JSON.stringify(collectForm());
  const isDirty = () => st.form !== null && formJson() !== st.loadedJson;

  function markDirty() {
    const d = isDirty();
    $("dirty-dot").hidden = !d;
    const s = $("save-state"); s.textContent = d ? "保存していない変更があります" : "変更はありません"; s.classList.toggle("dirty", d);
  }
  $("settings-form").addEventListener("input", markDirty);
  $("settings-form").addEventListener("change", markDirty);

  async function loadSettings(quiet) {
    const r = await api("/api/settings");
    if (!r.ok) { toast(r.data.error || "設定を読めません"); return; }
    st.form = r.data; st.revision = r.data.revision;
    fillForm(r.data);
    st.loadedJson = formJson();
    st.staleBanner = false;
    markDirty();
    renderSummary();
    if (!quiet) toast("設定を読み込みました");
  }

  async function saveSettings() {
    if (st.saving) return;
    st.saving = true; $("btn-save").disabled = true;
    try {
      const body = collectForm(); body.revision = st.revision;
      const r = await api("/api/settings", { method: "POST", body });
      if (r.status === 409) {
        showBanner(r.data.error, "warn", [["最新を読み込む（この画面の変更は消えます）", async () => { hideBanner(); await loadSettings(); }]]);
        return;
      }
      if (!r.ok) { showBanner(r.data.error || "保存できませんでした", "err", [["閉じる", hideBanner]]); return; }
      st.revision = r.data.revision;
      await loadSettings(true);
      hideBanner();
      if (r.data.problems && r.data.problems.length) {
        showBanner("保存しました。ただし設定に確認が必要な点があります: " + r.data.problems.join(" / "), "warn", [["閉じる", hideBanner]]);
      } else {
        toast("保存しました");
      }
      loadChecks();
    } finally { st.saving = false; $("btn-save").disabled = false; }
  }
  $("btn-save").addEventListener("click", saveSettings);
  $("btn-discard").addEventListener("click", async () => {
    if (isDirty() && !window.confirm("保存していない変更を破棄して、保存済みの設定に戻しますか？")) return;
    await loadSettings();
  });
  $("btn-add-rne").addEventListener("click", () => { $("rne-rows").appendChild(rneRow({ enabled: true, rne: "", output: "", key_columns: [] })); markDirty(); checkRneFiles(); });
  $("f-rne_dir").addEventListener("input", scheduleRneCheck);
  window.addEventListener("beforeunload", (e) => { if (isDirty()) { e.preventDefault(); e.returnValue = ""; } });

  // ---------------- 実行タブ ----------------
  function renderSummary() {
    const f = st.form; if (!f) return;
    const dl = $("summary"); dl.textContent = "";
    const enabled = (f.rne_list || []).filter((r) => r.enabled !== false);
    [["出力先", f.resolved.save_dir || "（未設定）"], ["RNE フォルダ", f.resolved.rne_dir], ["抽出方式", f.extract.mode],
     ["出力", enabled.map((r) => r.output).join(" / ") || "（なし）"], ["CSV", f.output.also_write_csv ? `出す（${f.output.csv_encoding}）` : "出さない"],
     ["認証", f.credentials.id ? `ID ${f.credentials.id}${f.credentials.has_password ? "" : "（パスワード未登録）"}` : "未登録"]]
      .forEach(([k, v]) => { dl.append(el("dt", "", k), el("dd", "", v)); });
  }

  let checksBusy = false;
  async function loadChecks() {
    if (checksBusy) return; checksBusy = true;
    try {
      let r;
      try { r = await api("/api/check"); }
      catch (e) { if (!(e && e.reloadRequired)) { const ul = $("checks"); ul.textContent = ""; ul.appendChild(el("li", "muted", "ツールに接続できないため確認できません")); } return; }
      const ul = $("checks"); ul.textContent = "";
      if (!r.ok) { ul.appendChild(el("li", "muted", r.data.error || "確認できません")); return; }
      const label = { ok: "OK", warn: "注意", error: "要対応" };
      r.data.checks.forEach((c) => {
        const li = el("li"); li.append(el("span", "lv lv-" + c.level, label[c.level] || c.level), el("span", "it", c.item), el("span", "msg", c.message));
        ul.appendChild(li);
      });
      st.blocking = r.data.checks.some((c) => c.level === "error");
      updateRunButtons();
    } finally { checksBusy = false; }
  }
  $("btn-check").addEventListener("click", loadChecks);

  function updateRunButtons() {
    $("btn-run").disabled = st.running;
    $("btn-run").title = st.blocking ? "実行前の確認に「要対応」があります" : "";
    $("btn-cancel").disabled = !st.running;
  }

  $("btn-run").addEventListener("click", async () => {
    if (isDirty() && !window.confirm("設定タブに保存していない変更があります。保存済みの設定で実行しますか？")) return;
    $("btn-run").disabled = true;
    const r = await api("/api/run", { method: "POST", body: {} });
    if (r.status === 409) { toast("すでに実行中です。その進捗を表示します。"); }
    else if (r.status === 400) {
      showBanner(r.data.error, "err", [["設定を開く", () => { hideBanner(); selectTab("settings"); }], ["閉じる", hideBanner]]);
      if (r.data.checks) await loadChecks();
    } else if (!r.ok) { toast(r.data.error || "開始できませんでした"); }
    poll(true);
  });
  $("btn-cancel").addEventListener("click", async () => {
    if (!window.confirm("実行を中断しますか？（SymNavi と cscript を終了させます。配布済みのファイルは残ります）")) return;
    await api("/api/cancel", { method: "POST", body: {} });
    toast("中断を指示しました");
  });

  function renderStatus(s) {
    st.running = s.running;
    $("stage").textContent = s.cancelling ? "中断しています…" : s.stage;
    $("elapsed").textContent = s.started ? fmtSec(s.elapsed) : "";
    const ov = s.running || s.job_id ? s.overall : 0;
    $("overall-fill").style.width = ov + "%"; $("overall-pct").textContent = Math.round(ov) + "%";
    $("overall-bar").setAttribute("aria-valuenow", String(Math.round(ov)));
    $("current-fill").style.width = (s.current || 0) + "%";
    $("current-text").textContent = s.text || "　"; $("current-pct").textContent = s.running ? Math.round(s.current || 0) + "%" : "";
    const ob = $("overall-bar"); ob.classList.toggle("done", !s.running && s.result_ok === true); ob.classList.toggle("failed", !s.running && s.result_ok === false);
    const tb = $("items");
    if (s.items && s.items.length) {
      tb.textContent = "";
      const label = { waiting: "待機", running: "処理中", ok: "完了", error: "失敗" };
      s.items.forEach((it) => {
        const tr = el("tr"); const stc = el("td"); stc.appendChild(el("span", "st st-" + it.status, label[it.status] || it.status));
        tr.append(el("td", "", it.name), stc, el("td", "", it.detail)); tb.appendChild(tr);
      });
    }
    const res = $("result");
    if (!s.running && s.result) { res.hidden = false; res.textContent = s.result; res.classList.toggle("err", s.result_ok === false); }
    else res.hidden = true;
    const conn = $("conn");
    if (st.connFails === 0) { conn.className = "conn " + (s.running ? "conn-run" : "conn-ok"); conn.textContent = s.running ? "実行中" : "接続中"; }
    updateRunButtons();
    if (st.lastJob && s.job_id === st.lastJob && !s.running && st.wasRunning) {
      loadChecks();
      if (!$("panel-data").hidden) { loadDataList(); loadRows(); }
    }
    st.wasRunning = s.running; st.lastJob = s.job_id;
    renderLastRun(s.last_run);
  }

  function renderLastRun(lr) {
    const box = $("last-run");
    if (!lr) { box.textContent = "記録はまだありません"; box.className = "muted"; return; }
    box.className = ""; box.textContent = "";
    box.appendChild(el("div", "hint", `${lr.started} 〜 ${lr.finished}`));
    const ul = el("ul", "checks");
    (lr.results || []).forEach((r) => {
      const li = el("li"); const ok = r.status === "ok";
      li.append(el("span", "lv " + (ok ? "lv-ok" : "lv-error"), ok ? "完了" : "失敗"), el("span", "it", r.output),
        el("span", "msg", ok ? `${Number(r.rows).toLocaleString()} 行 → ${r.published}` : (r.error || "")));
      ul.appendChild(li);
    });
    (lr.errors || []).filter((e) => !(lr.results || []).some((r) => e.startsWith(r.output + ":"))).forEach((e) => {
      const li = el("li"); li.append(el("span", "lv lv-error", "失敗"), el("span", "it", ""), el("span", "msg", e)); ul.appendChild(li);
    });
    box.appendChild(ul);
  }

  // ---------------- データ確認（読むだけ） ----------------
  const ds = { name: "", q: "", sort: "", dir: "asc", offset: 0, limit: 200, total: 0, items: [] };
  async function loadDataList() {
    let r;
    try { r = await api("/api/data/list"); } catch (e) { return; }
    const ul = $("data-list"); ul.textContent = "";
    if (!r.ok) { ul.appendChild(el("li", "muted", r.data.error || "読めません")); return; }
    ds.items = r.data.items || [];
    if (!ds.items.length) ul.appendChild(el("li", "muted", "RNE 一覧に出力名がありません（設定 → RNE 一覧）"));
    ds.items.forEach((it) => {
      const li = el("li", it.exists ? "" : "miss"); const b = el("button"); b.type = "button";
      b.dataset.name = it.name; if (it.name === ds.name) b.setAttribute("aria-current", "true");
      b.append(el("span", "dn", it.name));
      b.append(el("span", "dm", it.exists ? `${it.rows != null ? Number(it.rows).toLocaleString() + " 行" : ""}　${it.generated_at ? "作成 " + it.generated_at.replace("T", " ") : ""}` : "まだ作られていません"));
      if (it.exists && it.where !== "配布先") b.append(el("span", "dm", "（" + it.where + "）"));
      if (it.error) b.append(el("span", "dm", it.error));
      b.addEventListener("click", () => { ds.name = it.name; ds.q = ""; $("data-q").value = ""; ds.sort = ""; ds.dir = "asc"; ds.offset = 0; loadDataList(); loadRows(); });
      li.appendChild(b); ul.appendChild(li);
    });
    if (!ds.name) { const first = ds.items.find((x) => x.exists); if (first) { ds.name = first.name; loadDataList(); loadRows(); } }
  }

  async function loadRows() {
    if (!ds.name) return;
    const params = new URLSearchParams({ name: ds.name, q: ds.q, sort: ds.sort, dir: ds.dir, offset: String(ds.offset), limit: String(ds.limit) });
    let r;
    try { r = await api("/api/data/rows?" + params); } catch (e) { return; }
    $("data-title").textContent = ds.name;
    const head = $("data-head"), body = $("data-rows");
    if (!r.ok) {
      head.textContent = ""; body.textContent = "";
      const tr = el("tr"); const td = el("td", "muted", r.data.error || "読めません"); tr.appendChild(td); body.appendChild(tr);
      $("data-count").textContent = ""; $("data-range").textContent = ""; $("data-source").textContent = "";
      $("data-prev").disabled = true; $("data-next").disabled = true; return;
    }
    const d = r.data; ds.total = d.total; ds.sort = d.sort; ds.dir = d.direction;
    $("data-source").textContent = `${d.where}: ${d.path}　表: ${d.table}`;
    $("data-count").textContent = `${Number(d.total).toLocaleString()} 件${d.query ? `（「${d.query}」で絞り込み）` : ""}`;
    const htr = el("tr");
    d.columns.forEach((c) => {
      const th = el("th"); const b = el("button"); b.type = "button"; b.dataset.col = c; b.textContent = c;
      b.title = "押すと並び替え";
      if (d.sort === c) {
        b.appendChild(el("span", "sortmark", d.direction === "asc" ? "▲" : "▼"));
        th.setAttribute("aria-sort", d.direction === "asc" ? "ascending" : "descending");
      }
      th.appendChild(b); htr.appendChild(th);
    });
    head.textContent = ""; head.appendChild(htr);
    body.textContent = "";
    const frag = document.createDocumentFragment();
    d.rows.forEach((row) => {
      const tr = el("tr");
      row.forEach((v) => { const td = el("td", typeof v === "number" ? "num" : "", String(v)); tr.appendChild(td); });
      frag.appendChild(tr);
    });
    if (!d.rows.length) { const tr = el("tr"); tr.appendChild(el("td", "muted", d.query ? "条件に合う行がありません" : "行がありません")); frag.appendChild(tr); }
    body.appendChild(frag);
    const from = d.total ? d.offset + 1 : 0, to = Math.min(d.offset + d.rows.length, d.total);
    $("data-range").textContent = `${from.toLocaleString()}–${to.toLocaleString()} / ${Number(d.total).toLocaleString()} 件`;
    $("data-prev").disabled = d.offset <= 0;
    $("data-next").disabled = d.offset + d.limit >= d.total;
  }

  $("data-head").addEventListener("click", (e) => {
    const b = e.target.closest("button[data-col]"); if (!b) return;
    const c = b.dataset.col;
    ds.dir = ds.sort === c && ds.dir === "asc" ? "desc" : "asc"; ds.sort = c; ds.offset = 0; loadRows();
  });
  $("data-form").addEventListener("submit", (e) => { e.preventDefault(); ds.q = $("data-q").value.trim(); ds.offset = 0; loadRows(); });
  $("data-clear").addEventListener("click", () => { $("data-q").value = ""; ds.q = ""; ds.sort = ""; ds.dir = "asc"; ds.offset = 0; loadRows(); });
  $("data-prev").addEventListener("click", () => { ds.offset = Math.max(0, ds.offset - ds.limit); loadRows(); });
  $("data-next").addEventListener("click", () => { ds.offset += ds.limit; loadRows(); });
  $("data-refresh").addEventListener("click", () => { loadDataList(); loadRows(); });

  // ---------------- ログ ----------------
  const LOG_MAX = 2000;
  const logLines = [];
  function appendLog(lines) {
    if (!lines || !lines.length) return;
    lines.forEach((l) => logLines.push(l.line));
    // 長時間開いたままでも重くならないように古い行を捨てる
    if (logLines.length > LOG_MAX) logLines.splice(0, logLines.length - LOG_MAX);
    const pre = $("log");
    pre.textContent = logLines.join("\n");
    if ($("log-follow").checked) pre.scrollTop = pre.scrollHeight;
  }

  // ---------------- 状態の取得（全タブ共通） ----------------
  let pollTimer = null;
  async function poll(immediate) {
    clearTimeout(pollTimer);
    let delay = 4000;
    try {
      if (st.connFails > 0) {
        const h = await fetch("/api/health", { cache: "no-store" }).then((x) => x.json());
        if (h.instance && h.instance !== INSTANCE) {
          if (!isDirty()) { location.reload(); return; }
          showBanner("ツールが再起動されました。保存していない設定の変更があります。内容を控えてから再読み込みしてください。", "err",
            [["再読み込み", () => { window.onbeforeunload = null; st.form = null; location.reload(); }]]);
          st.connFails = 0; pollTimer = setTimeout(poll, 10000); return;
        }
      }
      const r = await api(`/api/status?since=${st.logSeq}`);
      if (!r.ok) throw new Error(String(r.status));
      const s = r.data;
      if (st.connFails > 0) { hideBanner(); toast("サーバーに再接続しました"); }
      st.connFails = 0;
      if (s.instance !== INSTANCE) {
        // ツールが再起動した。トークンが変わるので読み直す
        if (!isDirty()) { location.reload(); return; }
        showBanner("ツールが再起動されました。保存していない設定の変更があります。内容を控えてから再読み込みしてください。", "err",
          [["再読み込み", () => { window.onbeforeunload = null; location.reload(); }]]);
        return;
      }
      if (s.log_seq < st.logSeq) st.logSeq = 0;
      appendLog(s.log); st.logSeq = s.log_seq;
      renderStatus(s);
      if (st.revision && s.settings_revision !== st.revision && !st.saving) {
        if (!isDirty()) { await loadSettings(true); toast("別のタブで保存された設定を読み込みました"); loadChecks(); }
        else if (!st.staleBanner) {
          st.staleBanner = true;
          showBanner("別のタブで設定が保存されました。この画面には保存していない変更があります。", "warn",
            [["最新を読み込む（この画面の変更は消えます）", async () => { hideBanner(); await loadSettings(); }], ["このまま編集する", hideBanner]]);
        }
      }
      delay = s.running ? 1000 : (document.hidden ? 15000 : 4000);
    } catch (e) {
      if (e && e.reloadRequired) { pollTimer = setTimeout(poll, 10000); return; }
      st.connFails += 1;
      const conn = $("conn"); conn.className = "conn conn-bad"; conn.textContent = "切断";
      showBanner("ツール（サーバー）に接続できません。終了したか、PC がスリープから戻った直後かもしれません。再接続を試みています…", "err",
        [["今すぐ再接続", () => poll(true)]]);
      delay = Math.min(30000, 2000 * st.connFails);
    }
    pollTimer = setTimeout(poll, immediate ? 300 : delay);
  }
  document.addEventListener("visibilitychange", () => { if (!document.hidden) poll(true); });

  // ---------------- フォルダ / ファイル選択 ----------------
  const picker = { kind: "dir", ext: "", onChoose: null, path: "" };
  function openPicker(opt) {
    picker.kind = opt.kind; picker.ext = opt.ext || ""; picker.onChoose = opt.onChoose;
    $("picker-title").textContent = opt.kind === "dir" ? "フォルダを選ぶ" : "ファイルを選ぶ";
    $("picker-choose").hidden = opt.kind !== "dir";
    $("picker-hint").textContent = opt.kind === "dir" ? (opt.ext ? `このフォルダ内の ${opt.ext} も表示します` : "") : `${opt.ext} のファイルをクリックして選びます`;
    $("picker").hidden = false;
    browse(opt.start || "");
  }
  async function browse(path) {
    const ul = $("picker-list"); ul.textContent = ""; ul.appendChild(el("li", "muted", "読み込み中…"));
    const r = await api(`/api/fs?path=${encodeURIComponent(path)}&ext=${encodeURIComponent(picker.ext)}`);
    ul.textContent = "";
    if (!r.ok) { ul.appendChild(el("li", "muted", r.data.error || "開けません")); $("picker-path").value = path; return; }
    picker.path = r.data.path; picker.parent = r.data.parent; $("picker-path").value = r.data.path;
    $("picker-up").disabled = r.data.parent === null || r.data.parent === undefined;
    const join = (a, b) => (!a ? b : a.replace(/[\\/]+$/, "") + (a.includes("\\") || /^[A-Z]:/i.test(a) ? "\\" : "/") + b);
    r.data.dirs.forEach((d) => { const li = el("li"); const b = el("button", "", "▸ " + d); b.type = "button"; b.addEventListener("click", () => browse(r.data.path ? join(r.data.path, d) : d)); li.appendChild(b); ul.appendChild(li); });
    r.data.files.forEach((f) => { const li = el("li", "file"); const b = el("button", "", f); b.type = "button";
      if (picker.kind === "file") b.addEventListener("click", () => { picker.onChoose(join(r.data.path, f)); closePicker(); });
      else b.disabled = true;
      li.appendChild(b); ul.appendChild(li); });
    if (!r.data.dirs.length && !r.data.files.length) ul.appendChild(el("li", "muted", "（中身がありません）"));
  }
  function closePicker() { $("picker").hidden = true; }
  $("picker-close").addEventListener("click", closePicker);
  $("picker-go").addEventListener("click", () => browse($("picker-path").value));
  $("picker-path").addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); browse($("picker-path").value); } });
  $("picker-up").addEventListener("click", () => browse(picker.parent || ""));
  $("picker-choose").addEventListener("click", () => { if (picker.path) { picker.onChoose(picker.path); closePicker(); } });
  document.querySelectorAll("[data-pick]").forEach((b) => b.addEventListener("click", () => {
    const inp = document.querySelector(`[data-k="${b.dataset.pick}"]`);
    let start = inp.value;
    if (start.includes("{APP_ROOT}") && st.form) start = b.dataset.pick === "extract.rne_dir" ? st.form.resolved.rne_dir : (b.dataset.pick === "extract.tsv_dir" ? st.form.resolved.tsv_dir : "");
    if (b.dataset.pickKind === "file") start = start.replace(/[\\/][^\\/]*$/, "");
    openPicker({ kind: b.dataset.pickKind, ext: b.dataset.pickExt || "", start, onChoose: (p) => { inp.value = p; markDirty(); if (b.dataset.pick === "extract.rne_dir") checkRneFiles(); } });
  }));

  // ---------------- 終了 ----------------
  $("btn-shutdown").addEventListener("click", async () => {
    if (isDirty() && !window.confirm("保存していない設定の変更があります。破棄して終了しますか？")) return;
    let r = await api("/api/shutdown", { method: "POST", body: {} });
    if (r.status === 409) {
      if (!window.confirm(r.data.error + "\n\n実行を中断して終了しますか？")) return;
      r = await api("/api/shutdown", { method: "POST", body: { force: true } });
    }
    if (r.ok) {
      clearTimeout(pollTimer); st.form = null;
      document.querySelector("main").textContent = "";
      showBanner("ツールを終了しました。このタブは閉じてかまいません。もう一度使う時は Start.vbs を実行してください。", "warn", []);
      $("conn").className = "conn conn-bad"; $("conn").textContent = "終了";
    }
  });

  window.addEventListener("unhandledrejection", (ev) => {
    const e = ev.reason;
    if (e && e.reloadRequired) { ev.preventDefault(); return; }
    if (e instanceof TypeError) { ev.preventDefault(); toast("ツールに接続できません。少し待ってからもう一度操作してください。"); }
  });

  // ---------------- 起動 ----------------
  $("ver").textContent = "v" + meta("app-version");
  let first = "run"; try { first = localStorage.getItem("rne-tab") || "run"; } catch (_) { /* なし */ }
  (async () => {
    await loadSettings(true);
    selectTab(first);
    if (st.form && (!st.form.credentials.id || !st.form.credentials.has_password) && st.form.extract.mode === "symnavi") {
      showBanner("SymNavi のログイン ID / パスワードが未登録です。「設定」タブの「認証」で登録してください。", "warn",
        [["設定を開く", () => { hideBanner(); selectTab("settings"); $("f-cred-id").focus(); }]]);
    }
    poll(true);
  })();
})();
