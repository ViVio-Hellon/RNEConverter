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
  // デスクトップ版（RNEConverter.exe の窓）か、ブラウザ版（Start.vbs）か
  const DESKTOP = meta("app-mode") === "desktop";
  const INSTANCE = meta("app-instance");
  // この画面の番号。閉じた画面の番号はツールが二度と数えないので、「戻る」で戻ってきた時は新しくする（pageshow）
  let tabId = "";
  function newTabId() {
    tabId = Math.random().toString(36).slice(2, 10);
    try { sessionStorage.setItem("rne-tab-id", tabId); } catch (_) { /* 覚えられなくてもよい */ }
  }
  let lostTab = "";   // ブラウザが裏で捨てた、この画面の前の番号（捨てる時は知らせが出ない）
  try { if (document.wasDiscarded) lostTab = sessionStorage.getItem("rne-tab-id") || ""; } catch (_) { /* なし */ }
  newTabId();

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
    const init = { method: opts.method || "GET", headers: { "X-App-Token": TOKEN, "X-Tab-Id": tabId, "X-Dirty": isDirty() ? "1" : "0", "X-Hidden": document.hidden ? "1" : "0" }, cache: "no-store" };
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
    if (name === "run") { loadChecks(); loadReq(); }
    if (name === "settings") { loadReq(); document.querySelectorAll(".rne-input").forEach(fitHeight); }
    if (name === "data") loadDataList();
    if (name === "history") loadRuns();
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
    renderPassState();
    $("cred-hint").textContent = `保存先: ${form.resolved.credentials_file}（この PC のユーザー領域。パスワードは画面に表示しません）`;
    $("rne-dir-resolved").textContent = `実際のフォルダ: ${form.resolved.rne_dir}`;
    $("log-dir-resolved").textContent = `実際のフォルダ: ${form.resolved.log_dir}`;
    renderRneRows(form.rne_list);
    checkRneFiles();
  }

  // パスワードは画面に返さない。登録済みかどうかを ●●●● と印で分かるようにする
  function renderPassState() {
    const f = st.form; if (!f) return;
    const typed = $("f-cred-pass").value, clear = $("f-cred-clear").checked, has = f.credentials.has_password;
    const s = $("cred-pass-state"), inp = $("f-cred-pass");
    inp.placeholder = has ? "●●●●●●●●（登録済み。変える時だけ入力）" : "未登録です。入力してください";
    inp.classList.toggle("pass-registered", has && !typed && !clear);
    if (clear) { s.textContent = "保存すると消えます"; s.className = "pass-state warn"; }
    else if (typed) { s.textContent = has ? "新しいパスワードに変わります（保存で確定）" : "保存すると登録されます"; s.className = "pass-state warn"; }
    else if (has) { s.textContent = "✓ 登録済み ●●●●●●●●"; s.className = "pass-state ok"; }
    else { s.textContent = "✕ 未登録"; s.className = "pass-state ng"; }
  }
  $("f-cred-pass").addEventListener("input", renderPassState);
  $("f-cred-clear").addEventListener("change", renderPassState);

  function renderRneRows(list) {
    const tb = $("rne-rows"); tb.textContent = "";
    (list || []).forEach((r) => tb.appendChild(rneRow(r)));
    if (!list || !list.length) tb.appendChild(rneRow({ enabled: true, rne: "", output: "", key_columns: [] }));
  }
  function rneRow(r) {
    const tr = el("tr");
    const c1 = el("td", "c-en"); const en = el("input"); en.type = "checkbox"; en.checked = r.enabled !== false; en.dataset.f = "enabled"; en.setAttribute("aria-label", "有効"); c1.appendChild(en);
    const c2 = el("td"); const cell = el("div", "rne-cell"); const wrap = el("div", "rne-file");
    // 長いパスも全部見えるように、折り返して高さが伸びる入力欄にする（改行は入れさせない）
    const rne = el("textarea", "rne-input"); rne.rows = 1; rne.value = r.rne || ""; rne.dataset.f = "rne";
    rne.placeholder = "例: SIKAHIKINOW.RNE または C:\\…\\SIKAHIKINOW.RNE"; rne.spellcheck = false; rne.wrap = "soft";
    rne.addEventListener("keydown", (e) => { if (e.key === "Enter") e.preventDefault(); });
    rne.addEventListener("input", () => { if (/[\r\n]/.test(rne.value)) rne.value = rne.value.replace(/[\r\n]+/g, ""); fitHeight(rne); });
    const pick = el("button", "btn btn-small", "選ぶ…"); pick.type = "button";
    const status = el("div", "rne-status"); status.dataset.f = "status";
    pick.addEventListener("click", () => {
      // いま入っているファイルのフォルダから開く（無ければ RNE フォルダ）
      const known = status.dataset.path || "";
      const start = known ? known.replace(/[\\/][^\\/]*$/, "") : currentRneDir();
      openPicker({ kind: "file", ext: ".rne", start, onChoose: (p) => {
        const dir = currentRneDir().replace(/[\\/]+$/, "");
        const inside = p.toLowerCase().startsWith(dir.toLowerCase() + "\\") || p.toLowerCase().startsWith(dir.toLowerCase() + "/");
        rne.value = inside && !p.slice(dir.length + 1).match(/[\\/]/) ? p.slice(dir.length + 1) : p; fitHeight(rne);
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
    requestAnimationFrame(() => fitHeight(rne));
    return tr;
  }
  function fitHeight(ta) {
    if (!ta.offsetParent) return;   // 隠れているタブでは測れない（設定タブを開いた時に測り直す）
    ta.style.height = "auto"; ta.style.height = ta.scrollHeight + 2 + "px";
  }
  window.addEventListener("resize", () => document.querySelectorAll(".rne-input").forEach(fitHeight));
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

  let toldDirty = false;
  function markDirty() {
    const d = isDirty();
    // 保存していない変更の有無をツールに知らせる（stop.bat やランチャーが、黙って閉じないように）
    if (d !== toldDirty) { toldDirty = d; api("/api/client", { method: "POST", body: {} }).catch(() => { /* 次の問い合わせで伝わる */ }); }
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
      loadChecks(); loadReq();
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

  // ---------------- 入力と出力（必要なもの） ----------------
  const REQ_STATE = { ok: ["OK", "lv-ok"], missing: ["ありません", "lv-error"], timeout: ["応答なし", "lv-warn"], readonly: ["書けません", "lv-error"] };
  function badge(state, missingText) {
    const [t, c] = REQ_STATE[state] || [state, "lv-warn"];
    return el("span", "lv " + c, state === "missing" && missingText ? missingText : t);
  }
  function renderReq(box, d, compact) {
    box.textContent = "";
    box.appendChild(el("p", "req-head " + (d.ready ? "ok" : "ng"),
      d.ready ? "✓ 実行に必要なものはそろっています" : "✕ そろっていないものがあります（赤い印の行を設定してください）"));
    const t = el("table", "req-table"); const tb = el("tbody");
    d.items.forEach((it) => {
      const tr = el("tr"); const b = el("td"); b.appendChild(badge(it.state, it.key === "cred" ? "未登録" : ""));
      tr.append(el("th", "", it.label), el("td", "mono", it.value), b, el("td", "hint", it.where ? `設定 → ${it.where}` : ""));
      tb.appendChild(tr);
    });
    t.appendChild(tb); box.appendChild(t);
    box.appendChild(el("h3", "req-sub", "RNE ごとの入力と出力"));
    const wrap = el("div", "table-wrap"); const io = el("table", "req-table req-io");
    const hd = el("thead"); const hr = el("tr"); ["出力名", "使う RNE ファイル", "", "作られるファイル（出力先）"].forEach((h) => hr.appendChild(el("th", "", h))); hd.appendChild(hr); io.appendChild(hd);
    const body = el("tbody");
    (d.outputs || []).forEach((o) => {
      const tr = el("tr", o.enabled ? "" : "off");
      const n = el("td", "mono", o.output || "（名前なし）"); if (!o.enabled) n.appendChild(el("span", "lv lv-warn", "無効"));
      const b = el("td"); b.appendChild(badge(o.rne_state, o.rne ? "見つかりません" : "未指定"));
      const files = el("td", "mono"); (o.files.length ? o.files : ["（出力先が未設定）"]).forEach((f) => files.appendChild(el("div", "", f)));
      tr.append(n, el("td", "mono", o.rne_path || "（RNE ファイルが未指定）"), b, files);
      body.appendChild(tr);
    });
    if (!(d.outputs || []).length) { const tr = el("tr"); tr.appendChild(el("td", "muted", "RNE 一覧が空です（設定 → RNE 一覧で追加）")); body.appendChild(tr); }
    io.appendChild(body); wrap.appendChild(io); box.appendChild(wrap);
  }
  let reqBusy = false;
  async function loadReq() {
    if (reqBusy) return; reqBusy = true;
    try {
      let r; try { r = await api("/api/requirements"); } catch (e) { return; }
      if (!r.ok) return;
      renderReq($("req-run"), r.data, true);
      renderReq($("req-settings"), r.data, false);
      $("req-where").textContent = `設定の保存場所: ${r.data.user_settings}（ツールのフォルダを新しい版に入れ替えても消えません）　データの場所: ${r.data.data_dir}`;
    } finally { reqBusy = false; }
  }
  $("btn-req-refresh").addEventListener("click", loadReq);
  $("btn-req-edit").addEventListener("click", () => selectTab("settings"));

  // ---------------- 実行タブ ----------------
  // 作るファイルの選択。覚えるのは「外した名前」だけ（あとで足した RNE は、はじめから選ばれた状態になる）
  const PICK_KEY = "rne-unpicked";
  let unpicked = new Set();
  // 保存先はツール側（設定と同じフォルダ）。ブラウザ版はポートが毎回変わり、ブラウザの記憶は残らないため。
  // ブラウザの記憶にも書くのは、前の版の exe に戻したときのため（読むのは移し替えの 1 回だけ）
  function savePick() {
    $("pick-notice").hidden = true;
    const names = [...unpicked];
    try { localStorage.setItem(PICK_KEY, JSON.stringify(names)); } catch (_) { /* なくてもよい */ }
    return api("/api/picks", { method: "POST", body: { unpicked: names } })
      .then((r) => { if (!r.ok) toast(r.data.error || "選択を保存できませんでした"); }, () => toast("選択を保存できませんでした"));
  }
  async function loadPicks() {
    const r = await api("/api/picks");
    if (!r.ok) return;
    if (r.data.unpicked) { unpicked = new Set(r.data.unpicked); return; }
    let old = null;
    try { old = JSON.parse(localStorage.getItem(PICK_KEY)); } catch (_) { /* 読めなければ無いのと同じ */ }
    if (Array.isArray(old)) { unpicked = new Set(old); await savePick(); }   // 前の版の記憶を移す（1 回だけ）
    else $("pick-notice").hidden = DESKTOP || !r.data.used_before;
  }
  $("btn-pick-ok").addEventListener("click", savePick);
  function targets() { return ((st.form && st.form.rne_list) || []).filter((r) => r.enabled !== false && r.output); }   // 保存済みの設定で有効なもの
  function picked() { return targets().map((r) => r.output).filter((n) => !unpicked.has(n)); }

  function renderItems() {
    if (!st.form) return;
    const list = targets(); const done = new Map((st.items || []).map((it) => [it.name, it]));
    const rows = list.map((r) => ({ name: r.output, rne: r.rne || "", it: done.get(r.output), pick: true }))
      .concat((st.items || []).filter((it) => !list.some((r) => r.output === it.name)).map((it) => ({ name: it.name, rne: "", it, pick: false })));
    const tb = $("items");
    const key = JSON.stringify([rows, [...unpicked], st.running]);
    if (tb.dataset.key !== key) {   // 毎秒の描き直しで、押そうとしたチェックが消えないように
      tb.dataset.key = key;
      const focused = document.activeElement && tb.contains(document.activeElement) ? document.activeElement.dataset.pickName : null;
      const label = { waiting: "待機", running: "処理中", ok: "完了", error: "失敗" };
      tb.textContent = "";
      if (!rows.length) { const tr = el("tr"); const td = el("td", "muted", "有効な RNE がありません（設定 → RNE 一覧で追加）"); td.colSpan = 4; tr.appendChild(td); tb.appendChild(tr); }
      rows.forEach((r, i) => {
        const on = r.pick && !unpicked.has(r.name);
        const tr = el("tr", r.pick && !on && !r.it ? "off" : "");
        const c = el("td", "c-pick"); const n = el("td", "c-name");
        if (r.pick) {
          const cb = el("input"); cb.type = "checkbox"; cb.id = "pick-" + i; cb.checked = on; cb.disabled = st.running; cb.dataset.pickName = r.name;
          cb.addEventListener("change", () => { if (cb.checked) unpicked.delete(r.name); else unpicked.add(r.name); savePick(); renderItems(); });
          const lb = el("label", "", r.name); lb.htmlFor = cb.id; c.appendChild(cb); n.appendChild(lb);
        } else n.textContent = r.name;
        const s = el("td");
        if (r.it) s.appendChild(el("span", "st st-" + r.it.status, label[r.it.status] || r.it.status));
        else s.textContent = st.running || !on ? "作らない" : "—";
        tr.append(c, n, s, el("td", r.it ? "" : "muted", r.it ? r.it.detail : r.rne)); tb.appendChild(tr);
        if (focused === r.name && r.pick) $("pick-" + i).focus();
      });
    }
    const n = picked().length; const all = $("pick-all");
    all.checked = n > 0 && n === list.length; all.indeterminate = n > 0 && n < list.length; all.disabled = st.running || !list.length;
    updateRunButtons();
  }
  $("pick-all").addEventListener("change", () => {
    const on = $("pick-all").checked;
    targets().forEach((r) => { if (on) unpicked.delete(r.output); else unpicked.add(r.output); });
    savePick(); renderItems();
  });
  function renderSummary() { renderItems(); }   // 設定を読み直した時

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
        const li = el("li"); const msg = el("span", "msg", c.message);
        if (c.action === "close_hidden_excel") {
          const b = el("button", "btn btn-small", "見えない Excel を終了"); b.type = "button"; b.style.marginLeft = "8px";
          b.addEventListener("click", async () => {
            if (!window.confirm("画面の無い Excel を終了させます。\n他のツールが裏で Excel を使っていないことを確かめてから押してください。")) return;
            b.disabled = true;
            const r = await api("/api/excel/close-hidden", { method: "POST", body: {} });
            toast(r.ok ? `見えない Excel を ${r.data.closed} 個終了しました${r.data.failed ? `（${r.data.failed} 個は終了できませんでした）` : ""}` : (r.data.error || "終了できませんでした"));
            loadChecks();
          });
          msg.appendChild(b);
        }
        li.append(el("span", "lv lv-" + c.level, label[c.level] || c.level), el("span", "it", c.item), msg);
        ul.appendChild(li);
      });
      st.blocking = r.data.checks.some((c) => c.level === "error");
      updateRunButtons();
    } finally { checksBusy = false; }
  }
  $("btn-check").addEventListener("click", loadChecks);

  function updateRunButtons() {
    const n = picked().length; const total = targets().length; const none = total > 0 && n === 0;
    $("btn-run").disabled = st.running || none;
    $("btn-run").textContent = n && n < total ? `実行（${total} 本中 ${n} 本）` : "実行";
    $("btn-run").title = none ? "作るファイルにチェックを付けてください" : st.blocking ? "実行前の確認に「要対応」があります" : "";
    $("btn-cancel").disabled = !st.running;
  }

  $("btn-run").addEventListener("click", async () => {
    if (isDirty() && !window.confirm("設定タブに保存していない変更があります。保存済みの設定で実行しますか？")) return;
    const names = picked(); const some = names.length < targets().length;
    $("btn-run").disabled = true;
    const r = await api("/api/run", { method: "POST", body: some ? { only: names } : {} });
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
    st.items = s.items || [];
    renderItems();
    const res = $("result");
    if (!s.running && s.result) { res.hidden = false; res.textContent = s.result; res.classList.toggle("err", s.result_ok === false); }
    else res.hidden = true;
    const ra = $("result-actions");
    ra.hidden = !(s.run_id && !s.running && s.result);
    $("result-runid").textContent = s.run_id ? `実行番号 ${s.run_id}` : "";
    $("btn-open-run").dataset.run = s.run_id || "";
    $("btn-open-run").textContent = s.result_ok === false ? "履歴で原因を見る（なぜなぜ）" : "履歴で記録を見る";
    renderLogFile(s.logging);
    const conn = $("conn");
    if (st.connFails === 0) { conn.className = "conn " + (s.running ? "conn-run" : "conn-ok"); conn.textContent = s.running ? "実行中" : "接続中"; }
    updateRunButtons();
    if (st.lastJob && s.job_id === st.lastJob && !s.running && st.wasRunning) {
      loadChecks();
      if (!$("panel-data").hidden) { loadDataList(); loadRows(); }
      if (!$("panel-history").hidden) { hs.id = ""; loadRuns(); }
      loadReq();
    }
    st.wasRunning = s.running; st.lastJob = s.job_id;
    renderLastRun(s.last_run);
  }

  function renderLastRun(lr) {
    const box = $("last-run");
    $("hist-dot").hidden = !(lr && lr.errors && lr.errors.length);
    const key = lr ? JSON.stringify(lr) : "";
    if (box.dataset.key === key) return;   // 毎秒の描き直しでボタンが押せなくならないように
    box.dataset.key = key;
    if (!lr) { box.textContent = "記録はまだありません"; box.className = "muted"; return; }
    box.className = ""; box.textContent = "";
    const head = el("div", "last-head");
    head.appendChild(el("span", "hint", `${lr.started} 〜 ${lr.finished}${lr.run_id ? "　実行番号 " + lr.run_id : ""}`));
    if (lr.run_id) {
      const b = el("button", "btn btn-small", lr.errors && lr.errors.length ? "履歴で原因を見る" : "履歴で見る"); b.type = "button";
      b.addEventListener("click", () => openRun(lr.run_id)); head.appendChild(b);
    }
    box.appendChild(head);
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
      if (it.note) b.append(el("span", "dm", it.note));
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

  // ---------------- 履歴（後追い・なぜなぜ） ----------------
  const hs = { id: "", sheet: "" };
  const RESULT = { ok: ["完了", "lv-ok"], partial: ["一部失敗", "lv-warn"], error: ["失敗", "lv-error"], cancelled: ["中断", "lv-warn"], running: ["実行中", "lv-warn"] };
  const fmtTime = (iso) => (iso || "").replace("T", " ");

  async function loadRuns() {
    const params = new URLSearchParams({ failed: $("hist-failed").checked ? "1" : "", host: $("hist-host").value, limit: "300" });
    let r;
    try { r = await api("/api/runs?" + params); } catch (e) { return; }
    const ul = $("hist-list"); ul.textContent = "";
    if (!r.ok) { ul.appendChild(el("li", "muted", r.data.error || "読めません")); return; }
    const d = r.data;
    const sel = $("hist-host"), cur = sel.value;
    sel.textContent = ""; sel.appendChild(new Option("すべての PC", ""));
    d.hosts.forEach((h) => sel.appendChild(new Option(h === d.this_host ? `${h}（この PC）` : h, h)));
    sel.value = d.hosts.includes(cur) ? cur : "";
    $("hist-where").textContent = `記録の場所: ${d.dir}${d.local !== d.dir ? `（届かなかった時の分: ${d.local}）` : ""}　${d.total} 件` +
      (d.notes && d.notes.length ? `　※ ${d.notes.join(" / ")}` : "");
    if (!d.runs.length) ul.appendChild(el("li", "muted", $("hist-failed").checked ? "失敗した実行はありません" : "記録はまだありません（実行すると残ります）"));
    d.runs.forEach((run) => {
      const li = el("li"); const b = el("button"); b.type = "button"; b.dataset.run = run.run_id;
      if (run.run_id === hs.id) b.setAttribute("aria-current", "true");
      const [lbl, cls] = RESULT[run.result] || [run.result, "lv-warn"];
      const top = el("span", "hr-top"); top.append(el("span", "lv " + cls, lbl), el("span", "hr-time", fmtTime(run.started).slice(5, 16)), el("span", "hr-host", run.host || ""));
      b.appendChild(top);
      const bad = (run.items || []).filter((i) => i.status !== "ok");
      const line = bad.length ? bad.map((i) => `${i.output}${i.code ? " " + i.code : ""}`).join("、") : (run.items || []).map((i) => i.output).join("、");
      b.appendChild(el("span", "hr-sub", line || (run.errors || [])[0] || ""));
      b.addEventListener("click", () => loadRunDetail(run.run_id));
      li.appendChild(b); ul.appendChild(li);
    });
    if (!hs.id && d.runs.length) loadRunDetail(d.runs[0].run_id);
  }
  $("hist-refresh").addEventListener("click", loadRuns);
  $("hist-failed").addEventListener("change", loadRuns);
  $("hist-host").addEventListener("change", loadRuns);

  function openRun(id) { if (!id) return; hs.id = ""; selectTab("history"); loadRunDetail(id); }
  $("btn-open-run").addEventListener("click", (e) => openRun(e.currentTarget.dataset.run));

  function kvList(pairs) {
    const dl = el("dl", "kv"); pairs.forEach(([k, v]) => { if (v === undefined || v === null || v === "") return; dl.append(el("dt", "", k), el("dd", "", String(v))); }); return dl;
  }
  function section(title, nodes, cls) { const d = el("div", "hd-sec" + (cls ? " " + cls : "")); d.appendChild(el("h3", "", title)); nodes.forEach((n) => n && d.appendChild(n)); return d; }
  function bullet(list, empty) { const ul = el("ul", "hd-list"); (list && list.length ? list : [empty]).forEach((t) => ul.appendChild(el("li", list && list.length ? "" : "muted", t))); return ul; }
  function fold(summary, node, open) { const d = el("details", "hd-fold"); if (open) d.open = true; d.appendChild(el("summary", "", summary)); d.appendChild(node); return d; }
  function preText(text) { return el("pre", "log hd-pre", text); }

  const SHORT = { prepare: "準備", extract: "抽出", convert: "変換", build: "生成", publish: "配布" };
  function timeline(item, phases) {
    const total = (item.phases || []).reduce((a, p) => a + (p.seconds || 0), 0) || 1;
    const box = el("div", "tl");
    (item.phases || []).forEach((p) => {
      const seg = el("div", "tl-seg" + (p.failed ? " failed" : ""));
      seg.style.flexGrow = String(Math.max(0.04, (p.seconds || 0) / total));
      seg.title = `${phases[p.name] || p.name}: ${p.seconds == null ? "?" : p.seconds.toFixed(1)} 秒　${p.last_text || ""}`;
      seg.appendChild(el("span", "", `${SHORT[p.name] || p.name}${p.seconds == null ? "" : " " + Math.round(p.seconds) + "s"}`));
      box.appendChild(seg);
    });
    return box;
  }

  async function loadRunDetail(id) {
    hs.id = id;
    document.querySelectorAll("#hist-list button").forEach((b) => b.toggleAttribute("aria-current", b.dataset.run === id));
    const body = $("hist-body"); body.textContent = ""; body.appendChild(el("p", "muted", "読み込み中…"));
    let r;
    try { r = await api("/api/runs/detail?id=" + encodeURIComponent(id)); } catch (e) { return; }
    if (hs.id !== id) return;
    body.textContent = "";
    if (!r.ok) { body.appendChild(el("p", "muted", r.data.error || "読めません")); $("hist-copy").hidden = true; return; }
    const rec = r.data.record, an = r.data.analysis, phases = r.data.phases || {};
    hs.sheet = r.data.sheet; $("hist-copy").hidden = false; $("hist-sheet").hidden = true;
    const [lbl] = RESULT[rec.result] || [rec.result];
    $("hist-title").textContent = `${fmtTime(rec.started)}　${lbl}`;
    if (rec.summary_only) body.appendChild(el("p", "why-note", rec.summary_only));
    body.appendChild(kvList([["実行番号", rec.run_id], ["日時", `${fmtTime(rec.started)} 〜 ${fmtTime(rec.finished)}（${rec.seconds} 秒）`],
      ["PC / 利用者", `${rec.host} / ${rec.user}`], ["ツールの版", `${rec.version}${rec.build ? `（${rec.build}）` : ""}`], ["起動元", rec.trigger], ["結果", `${lbl}（rc=${rec.rc}）`]]));

    // 出力ごとの結果と段階
    const tbl = el("table", "items"); const th = el("thead"); const htr = el("tr");
    ["出力名", "状態", "行数", "所要", "段階（どこで止まったか）"].forEach((h) => htr.appendChild(el("th", "", h))); th.appendChild(htr); tbl.appendChild(th);
    const tb = el("tbody");
    (rec.items || []).forEach((it) => {
      const tr = el("tr"); const stc = el("td");
      const map = { ok: ["完了", "ok"], error: ["失敗", "error"], cancelled: ["中断", "error"], running: ["途中", "running"] };
      const [l2, c2] = map[it.status] || [it.status, "waiting"];
      stc.appendChild(el("span", "st st-" + c2, l2 + (it.error && it.error.code ? " " + it.error.code : "")));
      const tlc = el("td", "tl-cell"); tlc.appendChild(timeline(it, phases));
      tr.append(el("td", "", it.output), stc, el("td", "", it.rows != null ? Number(it.rows).toLocaleString() : ""), el("td", "", it.seconds != null ? it.seconds + " 秒" : ""), tlc);
      tb.appendChild(tr);
    });
    if (!(rec.items || []).length) { const tr = el("tr"); tr.appendChild(el("td", "muted", "RNE の処理に入る前に終わっています")); tb.appendChild(tr); }
    tbl.appendChild(tb); const tw = el("div", "table-wrap"); tw.appendChild(tbl); body.appendChild(section("結果", [tw]));

    // 失敗ごとのなぜなぜ材料
    (an.items || []).forEach((a) => {
      const box = el("div", "why card-sub");
      box.appendChild(el("h3", "why-title", `${a.output || ""} — ${a.title}（${a.code}）`));
      box.appendChild(kvList([["発生箇所", a.phase_label], ["メッセージ", a.message]]));
      if (a.common) box.appendChild(el("p", "why-note", a.common));
      const rc = a.recurrence || {};
      if (rc.count > 1) box.appendChild(el("p", "why-note", `再発: 直近 ${rc.days} 日で同じ失敗が ${rc.count} 回（今回を含む。初回 ${fmtTime(rc.first)}、PC: ${(rc.hosts || []).join(", ")}）。同じ期間の成功 ${rc.ok_count} 回`));
      box.appendChild(section("事実（記録から）", [bullet(a.facts, "（記録なし）")]));
      if (a.last_ok) box.appendChild(section(`前回成功（${fmtTime(a.last_ok.started)}、${a.last_ok.host}）からの変化`, [bullet(a.changes, "記録上の変化はありません（設定・版・PC・RNE ファイル・プロセス数・所要時間）")]));
      else box.appendChild(section("前回成功からの変化", [el("p", "muted", "記録の範囲に前回の成功が見つかりません")]));
      const cl = el("ul", "cand");
      (a.candidates || []).forEach((c, i) => {
        const li = el("li"); const lab = el("label"); const cb = el("input"); cb.type = "checkbox"; cb.id = `cand-${a.output}-${i}`;
        lab.htmlFor = cb.id; lab.append(cb, el("span", "cand-cause", c.cause)); li.append(lab, el("div", "cand-check", "確かめ方: " + c.check)); cl.appendChild(li);
      });
      box.appendChild(section("なぜ？の候補（事実で 1 つずつ確かめて消す）", [cl, el("p", "hint", "チェックは見るだけの目印で、保存はしません。分析はコピーしたシートに書いてください。")]));
      if (a.tail && a.tail.length) box.appendChild(fold(`失敗までのログ（直前 ${a.tail.length} 行）`, preText(a.tail.join("\n"))));
      if (a.traceback) box.appendChild(fold("詳細（開発担当向け: 例外の連鎖とトレースバック）", preText((a.chain || []).map((c) => `${c.type}: ${c.message}`).join("\n  ← ") + "\n\n" + a.traceback)));
      body.appendChild(box);
    });
    if (!(an.items || []).length) body.appendChild(el("p", "result", "この実行に失敗はありません。"));

    // 環境と設定の控え、全ログ
    const env = rec.environment || {};
    const pp = (o) => o ? Object.entries(o).map(([k, v]) => `${k}=${v}`).join(", ") : "";
    body.appendChild(fold("環境（PC・実行ファイル・残っていたプロセス）", kvList([["OS", env.os],
      env.app_exe ? ["実行ファイル", `${env.app_exe}（${env.app}、${env.app_bits}bit）`] : ["Python", `${env.python || ""}（${env.python_bits || "?"}bit）`],   // Python 版の時の記録
      ["作業フォルダの空き", env.work_free_mb != null ? Number(env.work_free_mb).toLocaleString() + " MB" : ""], ["実行前のプロセス数", pp(env.processes_before)], ["実行後のプロセス数", pp(env.processes_after)]])));
    const st = rec.settings || {};
    body.appendChild(fold("この時の設定（控え。パスワードは残していません）", kvList(Object.entries(st).filter(([k]) => k !== "rne_list").map(([k, v]) => [k, v])
      .concat((st.rne_list || []).map((x) => [`RNE ${x.output}`, `${x.rne}${x.enabled ? "" : "（無効）"}`])))));
    const evs = rec.events || [];
    body.appendChild(fold(`この実行のログ（${evs.length} 行${rec.events_dropped ? `、途中 ${rec.events_dropped} 行省略` : ""}）`,
      preText(evs.map((e) => `+${Number(e.t).toFixed(1)}s ${e.lv.padEnd(7)} ${e.msg}${e.exc ? "\n" + e.exc : ""}`).join("\n"))));
    body.appendChild(fold("なぜなぜ分析シート（コピーされる内容）", preText(hs.sheet)));
  }

  $("hist-copy").addEventListener("click", async () => {
    if (!hs.sheet) return;
    try { await navigator.clipboard.writeText(hs.sheet); toast("なぜなぜ分析シートをコピーしました。Excel やメールに貼り付けてください"); return; } catch (_) { /* 下で手動コピー */ }
    const ta = $("hist-sheet"); ta.hidden = false; ta.value = hs.sheet; ta.focus(); ta.select();
    let ok = false; try { ok = document.execCommand("copy"); } catch (_) { ok = false; }
    toast(ok ? "なぜなぜ分析シートをコピーしました" : "自動でコピーできません。選択された文章を Ctrl+C でコピーしてください");
  });

  // ---------------- ログ ----------------
  $("log-open").addEventListener("click", async () => {
    const r = await api("/api/logs/open", { method: "POST", body: {} });
    if (!r.ok || !r.data.opened) toast(`フォルダを開けません: ${(r.data && (r.data.dir || r.data.error)) || ""}`);
  });
  function renderLogFile(lg) {
    if (!lg) return;
    let t = `ログファイル: ${lg.file}（保持 ${lg.keep_days} 日。行頭の [実行番号] で 1 回分を検索できます）`;
    if (lg.fallback) t = `ログの保存先 ${lg.target} に書けないため、この PC の ${lg.active} に書いています（${lg.reason}）。届くようになったら戻ります。　` + t;
    const p = $("log-file"); if (p.textContent !== t) p.textContent = t;
    p.classList.toggle("warn-text", !!lg.fallback);
  }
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
        let h;
        try {
          h = await fetch("/api/health", { cache: "no-store" }).then((x) => x.json());
        } catch (e) { e.serverGone = true; throw e; }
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
      if (e && e.serverGone && st.connFails >= 4) {
        // しばらく試してもツールが応答しない = ツールが終わっている。画面からは起動できないので、起動のしかたを出す
        if (DESKTOP) {
          showBanner("ツールの処理が止まりました。この窓を閉じて、RNEConverter.exe をもう一度開いてください。", "err",
            [["今すぐ再接続", () => poll(true)]]);
        } else {
          showBanner("ツールが終了しています（PC の再起動・長いスリープ・画面を閉じた後など）。Start.vbs をもう一度ダブルクリックして起動してください。"
            + "新しい画面が開くので、この画面は閉じてください"
            + (isDirty() ? "（保存していない変更は移りません。内容を控えてください）。" : "。"), "err",
            [["今すぐ再接続", () => poll(true)]]);
        }
      } else {
        showBanner("ツール（サーバー）に接続できません。PC がスリープから戻った直後かもしれません。再接続を試みています…", "err",
          [["今すぐ再接続", () => poll(true)]]);
      }
      delay = Math.min(30000, 2000 * st.connFails);
    }
    pollTimer = setTimeout(poll, immediate ? 300 : delay);
  }
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) poll(true);
    else api("/api/client", { method: "POST", body: {} }).catch(() => { /* 次の問い合わせで伝わる */ });   // 裏に回ったことを知らせる
  });
  // スリープ・眠らせたタブから戻った時はすぐ問い合わせる（タイマーは止まっていたり遅れたりする）
  window.addEventListener("focus", () => poll(true));
  window.addEventListener("online", () => poll(true));
  document.addEventListener("resume", () => poll(true));
  window.addEventListener("pageshow", (ev) => { if (ev.persisted) { newTabId(); poll(true); } });
  // 画面を閉じた（または別のページへ移った）ことをツールに知らせる。全部閉じたら、ツールは少し待って終わる
  function sayBye(tab) {
    if (DESKTOP) return;   // デスクトップ版は窓を閉じたら終わる（知らせは要らない）
    try {
      navigator.sendBeacon("/api/bye", new Blob([JSON.stringify({ token: TOKEN, tab })], { type: "application/json" }));
    } catch (_) { /* 知らせられなくても、ツールは長く待ってから終わる */ }
  }
  window.addEventListener("pagehide", () => sayBye(tabId));
  if (lostTab) sayBye(lostTab);

  // ブラウザがこの画面を眠らせる（長く裏にあるタブ）。眠っている間は知らせられないので、いまの状態を伝えておく
  document.addEventListener("freeze", () => {
    try {
      navigator.sendBeacon("/api/bye", new Blob([JSON.stringify({ token: TOKEN, tab: tabId, asleep: true, dirty: isDirty() })], { type: "application/json" }));
    } catch (_) { /* 伝わらなければ、ツールは「分からない」として扱う */ }
  });

  // ---------------- フォルダ / ファイル選択 ----------------
  const picker = { kind: "dir", ext: "", onChoose: null, path: "", seq: 0 };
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
    // 続けて別の場所を開いた時は、後から届いた前の応答で上書きしない。待つ間に打ち込まれた場所も消さない
    const seq = ++picker.seq, typed = $("picker-path").value;
    const r = await api(`/api/fs?path=${encodeURIComponent(path)}&ext=${encodeURIComponent(picker.ext)}`);
    if (seq !== picker.seq) return;
    ul.textContent = "";
    const show = (v) => { if ($("picker-path").value === typed) $("picker-path").value = v; };
    if (!r.ok) { ul.appendChild(el("li", "muted", r.data.error || "開けません")); show(path); return; }
    picker.path = r.data.path; picker.parent = r.data.parent; show(r.data.path);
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
    const resolvedKey = { "extract.rne_dir": "rne_dir", "extract.tsv_dir": "tsv_dir", "output.save_dir": "save_dir", "log.dir": "log_dir", "symnavi.save_dir": "symnavi_save_dir" }[b.dataset.pick];
    if (start.includes("{") && st.form) start = (resolvedKey && st.form.resolved[resolvedKey]) || "";
    if (b.dataset.pickKind === "file") start = start.replace(/[\\/][^\\/]*$/, "");
    openPicker({ kind: b.dataset.pickKind, ext: b.dataset.pickExt || "", start, onChoose: (p) => { inp.value = p; markDirty(); if (b.dataset.pick === "extract.rne_dir") checkRneFiles(); } });
  }));

  // ---------------- 終了 ----------------
  // 画面の「終了」と、デスクトップ版の窓の ×（exe が呼ぶ）は、同じ確認を通る
  async function shutdownFlow() {
    if (isDirty() && !window.confirm("保存していない設定の変更があります。破棄して終了しますか？")) return;
    let r = await api("/api/shutdown", { method: "POST", body: {} });
    if (r.status === 409) {
      if (!window.confirm(r.data.error + "\n\n実行を中断して終了しますか？")) return;
      r = await api("/api/shutdown", { method: "POST", body: { force: true } });
    }
    if (r.ok) {
      clearTimeout(pollTimer); st.form = null; window.onbeforeunload = null;
      document.querySelector("main").textContent = "";
      showBanner(DESKTOP ? "ツールを終了しています…（窓は自動で閉じます）"
        : "ツールを終了しました。このタブは閉じてかまいません。もう一度使う時は Start.vbs を実行してください。", "warn", []);
      $("conn").className = "conn conn-bad"; $("conn").textContent = "終了";
    }
  }
  $("btn-shutdown").addEventListener("click", shutdownFlow);
  if (DESKTOP) {
    window.__rnePoll = () => poll(true);   // 停止を決める前に、exe が画面のいまの状態を訊く
    // 窓の × が押された（exe から呼ばれる）。受け取ったことを先に返し、画面で確認する
    window.__rneCloseRequested = () => {
      // 返事が届いてから訊く（確認の窓を出すと画面が止まり、返事が届かないことがある）。届かなければ exe が自分で確かめる
      window.__TAURI__.core.invoke("close_ack").then(shutdownFlow, () => {});
    };
  }

  window.addEventListener("unhandledrejection", (ev) => {
    const e = ev.reason;
    if (e && e.reloadRequired) { ev.preventDefault(); return; }
    if (e instanceof TypeError) { ev.preventDefault(); toast("ツールに接続できません。少し待ってからもう一度操作してください。"); }
  });

  // ---------------- 起動 ----------------
  $("ver").textContent = "v" + meta("app-version");
  let first = "run"; try { first = localStorage.getItem("rne-tab") || "run"; } catch (_) { /* なし */ }
  (async () => {
    await loadPicks();
    await loadSettings(true);
    selectTab(first);
    if (st.form && (!st.form.credentials.id || !st.form.credentials.has_password) && st.form.extract.mode === "symnavi") {
      showBanner("SymNavi のログイン ID / パスワードが未登録です。「設定」タブの「認証」で登録してください。", "warn",
        [["設定を開く", () => { hideBanner(); selectTab("settings"); $("f-cred-id").focus(); }]]);
    }
    poll(true);
  })();
})();
