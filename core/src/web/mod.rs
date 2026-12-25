//! 画面からの要求への応答。ブラウザ版（127.0.0.1 のポート）も窓（ポートを使わない）も、同じ `handle` を呼ぶ。
//!
//! 【複数タブ】  実行状態はツールに 1 つ。どのタブも同じ進捗を見る。
//!              実行中にもう一度「実行」を押しても 409 で弾き、今の実行を見せる。
//!              設定は revision で守る。別のタブが先に保存していたら 409 にして上書きしない。
//! 【放置】      DB や共有フォルダの接続は持たない（実行のたびに開閉）。
//!              ブラウザ版は、画面をすべて閉じたら（画面が閉じる時に /api/bye で知らせる）、少し待って自動で終わる。
//!              画面が開いたまま問い合わせが来ない時（ブラウザが裏のタブを眠らせた等）は、
//!              idle_exit_minutes（既定 12 時間）待ってから終わる。PC のスリープ中は数えない
//!              （復帰した時点から数え直す。復帰した瞬間に終わって、画面がつながらなくなるのを防ぐ）。
//! 【安全】      Host ヘッダーを確かめ、API には起動ごとのトークンを要求する（他のサイトのページからこのツールを操作させない）。

pub mod checks;
pub mod settings_api;
pub mod state;
mod views;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU16, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::{self, Settings};
use crate::error::{Error, Kind, Result};
use crate::extract::{procs, winwatch};
use crate::job::{self, Job};
use crate::locking::local_lock;
use crate::logsetup::{self, Level};
use crate::paths::AppPaths;
use crate::progress::{ConsoleReporter, Reporter};
use crate::pyfmt::{dumps, iso_now, now, truthy};
use crate::runlog::RunRecorder;
use crate::{buildinfo, config_store};
use state::{JobState, LogBuffer, WebReporter};

const LOG: &str = "rneconverter.web";
pub const MAX_BODY: usize = 2_000_000;
/// 画面がすべて閉じられてから終わるまでの猶予（再読み込み・同じ画面の開き直しはこの間につながる）
const CLOSED_GRACE_SEC: f64 = 120.0;
/// 見張りの間隔。これより大きく時間が飛んだら（SLEEP_GAP_SEC）、PC がスリープしていたとみなす
pub const WATCH_SEC: u64 = 15;
const SLEEP_GAP_SEC: f64 = 90.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Browser,
    Desktop,
}

impl Mode {
    fn name(self) -> &'static str {
        if self == Mode::Browser { "browser" } else { "desktop" }
    }
}

/// 画面とのつながり（ブラウザ版の自動終了に使う）
struct Session {
    last_seen: f64,
    /// 開いている画面（タブ）→ 最後に問い合わせた時刻
    tabs: HashMap<String, f64>,
    /// 最後の画面が閉じられた時刻（/api/bye）
    closed_at: Option<f64>,
    last_tick: Option<f64>,
}

pub struct App {
    pub paths: AppPaths,
    pub mode: Mode,
    pub state: Arc<JobState>,
    pub logbuf: Arc<LogBuffer>,
    pub token: String,
    pub instance: String,
    pub started_at: String,
    pub build: String,
    /// ブラウザ版のポート
    pub port: AtomicU16,
    pub idle_exit_sec: f64,
    session: Mutex<Session>,
    sink: u64,
    thread: Mutex<Option<JoinHandle<()>>>,
    /// 受け付けを止める関数
    stopper: OnceLock<Box<dyn Fn() + Send + Sync>>,
    reason: Mutex<String>,
    first: Mutex<Vec<&'static str>>,
    #[cfg(test)]
    pub slow_ms: std::sync::atomic::AtomicU64,
}

impl Drop for App {
    fn drop(&mut self) {
        logsetup::remove_sink(self.sink);
    }
}

fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).expect("乱数を作れません");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl App {
    pub fn new(paths: AppPaths, mode: Mode, idle_exit_sec: f64, build: String) -> Arc<Self> {
        let logbuf = Arc::new(LogBuffer::default());
        Arc::new(App {
            sink: logsetup::add_sink(Level::Info, logbuf.clone()),
            paths,
            mode,
            state: Arc::default(),
            logbuf,
            token: random_hex(24),
            instance: format!("{}-{}-{}", std::process::id(), now() as i64, random_hex(3)),
            started_at: iso_now(),
            build,
            port: AtomicU16::new(0),
            idle_exit_sec,
            session: Mutex::new(Session { last_seen: now(), tabs: HashMap::new(), closed_at: None, last_tick: None }),
            thread: Mutex::new(None),
            stopper: OnceLock::new(),
            reason: Mutex::default(),
            first: Mutex::default(),
            #[cfg(test)]
            slow_ms: Default::default(),
        })
    }

    pub fn on_stop(&self, f: impl Fn() + Send + Sync + 'static) {
        let _ = self.stopper.set(Box::new(f));
    }

    pub fn url(&self) -> String {
        match self.mode {
            Mode::Browser => format!("http://127.0.0.1:{}/", self.port.load(SeqCst)),
            Mode::Desktop => "http://app.localhost/".into(),
        }
    }

    /// 受け付ける Host。ほかのサイトのページから操作させない（DNS リバインディング対策）
    fn host_ok(&self, req: &Request) -> bool {
        let h = req.header("host").to_lowercase();
        match self.mode {
            // exe の中の宛先（Windows の WebView2 は app.localhost、ほかは app://localhost）。ネットワークは通らない
            Mode::Desktop => h == "app.localhost" || h == "localhost",
            Mode::Browser => {
                let p = self.port.load(SeqCst);
                h == format!("127.0.0.1:{p}") || h == format!("localhost:{p}")
            }
        }
    }

    // ---------- 実行 ----------
    fn start_run(self: &Arc<Self>, only: Option<Vec<String>>, started_by: &str) -> (u16, Value) {
        let s = config::load(&self.paths);
        if let (Some(only), Ok(s)) = (&only, &s) {
            if only.is_empty() {
                return (400, json!({"error": "作るファイルが選ばれていません。1 つ以上チェックを付けてください。"}));
            }
            let unknown: Vec<&str> = only.iter().filter(|n| !s.rne_list.iter().any(|r| r.enabled && r.output == **n)).map(String::as_str).collect();
            if !unknown.is_empty() {
                return (400, json!({"error": format!("選んだファイルが今の設定にありません: {}。画面を読み直してください。", unknown.join(", "))}));
            }
        }
        let checks = checks::run_checks(&s);
        let s = match s {
            Ok(s) if !checks::has_blocking(&checks) => s,
            _ => return (400, json!({"error": "実行できません。下の確認結果を直してください。", "checks": checks})),
        };
        let Some(job_id) = self.state.try_start(started_by) else {
            return (409, json!({"error": "すでに実行中です（別のタブか、この画面から開始されています）。進捗を表示します。", "status": self.state.snapshot()}));
        };
        let me = self.clone();
        let started_by = started_by.to_string();
        let th = std::thread::Builder::new().name(format!("job-{job_id}")).spawn(move || {
            let rep = Arc::new(WebReporter { state: me.state.clone(), console: ConsoleReporter::default() });
            let rc = me.run_job(&s, only.unwrap_or_default(), rep, &started_by);
            me.state.finish(rc);
        });
        *self.thread.lock().unwrap() = Some(th.expect("スレッドを作れません"));
        (202, json!({"job_id": job_id, "checks": checks}))
    }

    fn run_job(&self, s: &Settings, only: Vec<String>, rep: Arc<WebReporter>, started_by: &str) -> i32 {
        let _lock = match local_lock(&self.paths.runtime, "app.lock") {
            Ok(l) => l,
            Err(e) => {
                rep.fail(&if e.kind == Kind::LockHeld { format!("{e}（start.bat など別の起動で実行中です）") } else { e.typed() });
                return if e.kind == Kind::LockHeld { 3 } else { 1 };
            }
        };
        #[cfg(test)]
        std::thread::sleep(Duration::from_millis(self.slow_ms.load(SeqCst)));
        let rec = RunRecorder::start("web", started_by, s, &self.paths.work);
        self.state.job.lock().unwrap().run_id = rec.run_id.clone();
        job::run(&Job { settings: s, paths: &self.paths, reporter: rep, only, mode: None, cancel: self.state.cancel.clone() }, rec)
    }

    fn cancel(&self) -> Value {
        if !self.state.running() {
            return json!({"cancelled": false, "message": "実行していません"});
        }
        self.state.cancel.store(true, SeqCst);
        let n = procs::kill_children();
        log::warn!(target: LOG, "画面から中断されました（終了させた子プロセス: {n}）");
        json!({"cancelled": true})
    }

    /// 実行中なら中断して、終わるのを待つ（exe を終える前に必ず呼ぶ。SymNavi などの子は残さない）
    pub fn stop_job(&self) {
        if self.state.running() {
            self.state.cancel.store(true, SeqCst);
        }
        procs::kill_children();
        let th = self.thread.lock().unwrap().take();
        if let Some(th) = th {
            let t0 = Instant::now();
            while !th.is_finished() && t0.elapsed() < Duration::from_secs(15) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    fn status(&self, since: u64) -> Value {
        let (last, lines) = self.logbuf.since(since);
        let mut v = self.state.snapshot();
        for (k, x) in [
            ("instance", json!(self.instance)), ("log_seq", json!(last)), ("log", json!(lines)),
            ("settings_revision", json!(settings_api::revision(&self.paths))), ("last_run", self.last_run()),
            ("server_time", json!(iso_now())), ("logging", logsetup::status()),
        ] {
            v[k] = x;
        }
        v
    }

    // ---------- 終了 ----------
    pub fn reason(&self) -> String {
        self.reason.lock().unwrap().clone()
    }

    pub fn request_shutdown(self: &Arc<Self>, reason: &str) {
        *self.reason.lock().unwrap() = reason.into();
        let me = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300)); // 応答を返し切ってから止める
            me.stop_job();
            if let Some(f) = me.stopper.get() {
                f();
            }
        });
    }

    /// 画面から問い合わせがあった（tab = 画面ごとの番号）
    fn seen(&self, tab: &str, t: f64) {
        let mut s = self.session.lock().unwrap();
        s.last_seen = t;
        if !tab.is_empty() {
            s.tabs.insert(tab.chars().take(40).collect(), t);
            s.closed_at = None;
        }
    }

    /// 画面が閉じられた（pagehide）。全部閉じたら、猶予のあとに終わる
    fn bye(&self, tab: &str, t: f64) {
        let mut s = self.session.lock().unwrap();
        s.tabs.remove(&tab.chars().take(40).collect::<String>());
        if s.tabs.is_empty() {
            s.closed_at = Some(t);
            if self.mode == Mode::Browser {
                log::info!(target: LOG, "画面がすべて閉じられました。{CLOSED_GRACE_SEC} 秒たっても開かれなければ終了します");
            }
        }
    }

    /// 終わる理由（終わらないなら None）。見張りから 1 回ずつ呼ぶ
    pub fn idle_check(&self, t: f64) -> Option<&'static str> {
        let mut s = self.session.lock().unwrap();
        if let Some(gap) = s.last_tick.map(|l| t - l).filter(|g| *g > SLEEP_GAP_SEC) {
            // PC のスリープ（または長い停止）から戻った。止まっていた間は数えない
            log::info!(target: LOG, "PC がスリープから戻ったとみられます（約 {} 分止まっていました）。画面からの問い合わせを待ち直します", (gap / 60.0) as i64);
            s.last_seen = t;
            s.closed_at = s.closed_at.map(|_| t);
        }
        s.last_tick = Some(t);
        if self.state.running() {
            s.last_seen = t;
            return None;
        }
        let quiet = t - s.last_seen;
        if s.tabs.is_empty() && s.closed_at.is_some_and(|c| t - c > CLOSED_GRACE_SEC) && quiet > CLOSED_GRACE_SEC {
            return Some("closed");
        }
        (self.idle_exit_sec > 0.0 && quiet > self.idle_exit_sec).then_some("idle")
    }

    /// ブラウザ版の見張り 1 回分。終わることにしたら true
    pub fn watch_once(self: &Arc<Self>, t: f64) -> bool {
        let Some(why) = self.idle_check(t) else { return false };
        if why == "closed" {
            log::info!(target: LOG, "画面がすべて閉じられたため終了します");
        } else {
            log::info!(target: LOG, "画面からの問い合わせが {} 分なかったため終了します（画面が開いたまま応答しない）", (self.idle_exit_sec / 60.0) as i64);
        }
        self.request_shutdown(why);
        true
    }
}

// ---------- 要求と応答 ----------

/// 画面からの要求 1 件。headers の名前は小文字
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|h| h.0 == name).map_or("", |h| &h.1)
    }
}

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub headers: Vec<(&'static str, String)>,
}

impl Response {
    fn new(status: u16, body: impl Into<Vec<u8>>, ctype: &str) -> Self {
        let headers = vec![
            ("Content-Type", ctype.into()),
            ("Cache-Control", "no-store".into()),
            ("X-Content-Type-Options", "nosniff".into()),
            ("Referrer-Policy", "no-referrer".into()),
        ];
        Response { status, body: body.into(), headers }
    }
}

fn text(code: u16, msg: &str) -> Response {
    Response::new(code, msg, "text/plain; charset=utf-8")
}

pub fn reply(code: u16, v: &Value) -> Response {
    Response::new(code, dumps(v), "application/json; charset=utf-8")
}

fn error(code: u16, m: impl Into<String>) -> Response {
    reply(code, &json!({"error": m.into()}))
}

/// `a=1&b=%E3%81%82` を読む。空の値は「無い」とみなす
pub struct Query(Vec<(String, String)>);

impl Query {
    pub fn parse(q: &str) -> Self {
        let part = |s: &str| {
            let b = s.as_bytes();
            let mut out = Vec::with_capacity(b.len());
            let mut i = 0;
            while i < b.len() {
                let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
                out.push(hex.unwrap_or(if b[i] == b'+' { b' ' } else { b[i] }));
                i += if hex.is_some() { 3 } else { 1 };
            }
            String::from_utf8_lossy(&out).into_owned()
        };
        Query(q.split('&').filter_map(|p| p.split_once('=')).filter(|p| !p.1.is_empty()).map(|(k, v)| (part(k), part(v))).collect())
    }
    pub fn get(&self, k: &str, d: &str) -> String {
        self.0.iter().find(|p| p.0 == k).map_or(d, |p| &p.1).into()
    }
}

/// 長さと中身を、かかる時間で推し量れないように比べる
fn same_secret(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |x, (p, q)| x | (p ^ q)) == 0
}

/// 要求 1 件に答える
pub fn handle(app: &Arc<App>, req: &Request) -> Response {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match req.method.as_str() {
        "GET" => get(app, req),
        "POST" => post(app, req),
        _ => text(405, "method not allowed"),
    }));
    let r = r.unwrap_or_else(|_| error(500, "予期しないエラー: 内部エラー（ログに詳細）"));
    // 最初の 1 回だけログに残す（窓に画面が出た・画面の JS がつながった ことの記録）
    if app.mode == Mode::Desktop && r.status == 200 {
        let what = match req.path.as_str() {
            "/" => "窓に画面を表示しました",
            "/api/status" => "画面がツールにつながりました（状態の問い合わせ）",
            _ => return r,
        };
        let mut f = app.first.lock().unwrap();
        if !f.contains(&what) {
            f.push(what);
            log::info!(target: LOG, "{what}");
        }
    }
    r
}

/// 守り（Host・トークン）。通さない時はその応答を返す
fn guard(app: &App, req: &Request, api: bool) -> Option<Response> {
    if !app.host_ok(req) {
        return Some(text(403, "forbidden host"));
    }
    if api && !same_secret(req.header("x-app-token"), &app.token) {
        return Some(reply(403, &json!({"error": "画面の有効期限が切れました。ページを再読み込みしてください。", "reload": true})));
    }
    app.seen(req.header("x-tab-id"), now());
    None
}

fn failed(req: &Request, e: &Error) -> Response {
    if e.kind == Kind::Value {
        return error(400, e.to_string());
    }
    if req.method == "POST" && e.is_os() {
        logsetup::exception(LOG, &format!("ファイルを保存できません: POST {}", req.path), e);
        return error(500, format!("ファイルを保存できません: {e}"));
    }
    logsetup::exception(LOG, &format!("画面からの要求で予期しないエラー: {} {}", req.method, req.path), e);
    error(500, format!("予期しないエラー: {}（ログに詳細）", e.typed()))
}

fn get(app: &Arc<App>, req: &Request) -> Response {
    match req.path.as_str() {
        // 待機画面（file:// のページ）が <script> で読む。起動していることと画面の URL だけを返す（トークンは返さない）
        "/boot.js" if app.host_ok(req) => {
            let info = json!({"rne": true, "app_id": app.paths.app_id, "url": app.url(), "instance": app.instance, "version": buildinfo::VERSION});
            Response::new(200, format!("window.__rneBootProbe && window.__rneBootProbe({});\n", dumps(&info)), "text/javascript; charset=utf-8")
        }
        "/api/health" if app.host_ok(req) => reply(200, &json!({
            "app_id": app.paths.app_id, "version": buildinfo::VERSION, "build": app.build, "pid": std::process::id(), "ready": true,
            "instance": app.instance, "started": app.started_at, "running": app.state.running(), "mode": app.mode.name(),
        })),
        "/boot.js" | "/api/health" => text(403, "forbidden host"),
        p if p.starts_with("/api/") => guard(app, req, true).unwrap_or_else(|| api_get(app, req).unwrap_or_else(|e| failed(req, &e))),
        _ => guard(app, req, false).unwrap_or_else(|| page(app, &req.path)),
    }
}

fn api_get(app: &Arc<App>, req: &Request) -> Result<Response> {
    let q = Query::parse(&req.query);
    let (code, v) = match req.path.as_str() {
        "/api/status" => (200, app.status(q.get("since", "0").parse().unwrap_or(0))),
        "/api/settings" => (200, settings_api::load_form(&app.paths)?),
        "/api/check" => (200, json!({"checks": checks::run_checks(&config::load(&app.paths))})),
        "/api/requirements" => (200, app.requirements()?),
        "/api/runs" => (200, app.runs(&q)),
        "/api/runs/detail" => app.run_detail(&q.get("id", ""))?,
        "/api/data/list" => (200, app.data_list()?),
        "/api/data/rows" => app.data_rows(&q.get("name", ""), &q)?,
        "/api/fs" => {
            let exts: Vec<String> = q.get("ext", ".rne").split(',').filter(|e| !e.is_empty()).map(str::to_lowercase).collect();
            (200, settings_api::list_dir(&q.get("path", ""), &exts)?)
        }
        _ => (404, json!({"error": "not found"})),
    };
    Ok(reply(code, &v))
}

const INDEX: &str = include_str!("../../assets/web/index.html");

/// 画面のファイル（exe の中に入っている）
fn page(app: &App, path: &str) -> Response {
    let (body, ctype) = match path {
        "/" | "/index.html" => {
            let html = INDEX
                .replace("{{TOKEN}}", &app.token)
                .replace("{{INSTANCE}}", &app.instance)
                .replace("{{MODE}}", app.mode.name())
                .replace("{{VERSION}}", &format!("{} ({})", buildinfo::VERSION, app.build));
            (html, "text/html; charset=utf-8")
        }
        "/app.js" => (include_str!("../../assets/web/app.js").into(), "text/javascript; charset=utf-8"),
        "/app.css" => (include_str!("../../assets/web/app.css").into(), "text/css; charset=utf-8"),
        _ => return text(404, "not found"),
    };
    // 窓では、exe とのやりとり（Tauri の ipc）だけを足す。ネットワークは通らない
    let ipc = if app.mode == Mode::Desktop { " ipc: http://ipc.localhost" } else { "" };
    let mut r = Response::new(200, body, ctype);
    r.headers.push((
        "Content-Security-Policy",
        format!("default-src 'self'; style-src 'self'; script-src 'self'; img-src 'self' data:; connect-src 'self'{ipc}; frame-ancestors 'none'"),
    ));
    r
}

fn json_body(req: &Request) -> std::result::Result<Value, Response> {
    if req.body.len() > MAX_BODY {
        return Err(error(400, "送信内容が大きすぎます"));
    }
    if req.body.is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_slice::<Value>(&req.body) {
        Err(_) => Err(error(400, "送信内容が JSON ではありません")),
        Ok(v) if !v.is_object() => Err(error(400, "送信内容の形が不正です")),
        Ok(v) => Ok(v),
    }
}

fn post(app: &Arc<App>, req: &Request) -> Response {
    let bye = req.path == "/api/bye";
    if bye && !app.host_ok(req) {
        return text(403, "forbidden host");
    }
    if let Some(denied) = (!bye).then(|| guard(app, req, true)).flatten() {
        return denied;
    }
    let data = match json_body(req) {
        Ok(d) => d,
        Err(r) => return r,
    };
    if bye {
        // 画面が閉じる時の知らせ（navigator.sendBeacon はヘッダーを付けられないので、トークンは本文で受ける）
        if !same_secret(data["token"].as_str().unwrap_or(""), &app.token) {
            return error(403, "token");
        }
        app.bye(data["tab"].as_str().unwrap_or(""), now());
        return reply(200, &json!({"ok": true}));
    }
    api_post(app, req, &data).unwrap_or_else(|e| failed(req, &e))
}

fn api_post(app: &Arc<App>, req: &Request, data: &Value) -> Result<Response> {
    Ok(match req.path.as_str() {
        "/api/settings" => save_settings(app, data)?,
        "/api/rne/resolve" => reply(200, &app.resolve_rne(data)),
        "/api/run" => {
            // 無ければ全部。空の一覧を「全部」と取り違えない
            let only = match data.get("only") {
                None | Some(Value::Null) => None,
                Some(v) => match v.as_array().and_then(|a| a.iter().map(|n| n.as_str().map(str::to_string)).collect::<Option<Vec<_>>>()) {
                    Some(v) => Some(v),
                    None => return Ok(error(400, "作るファイルの指定が不正です")),
                },
            };
            let (code, v) = app.start_run(only, req.header("x-tab-id"));
            reply(code, &v)
        }
        "/api/excel/close-hidden" if app.state.running() => error(409, "実行中は終了させられません（実行で使っている Excel かもしれないため）"),
        "/api/excel/close-hidden" => reply(200, &winwatch::close_hidden_excel()),
        "/api/logs/open" => {
            let st = logsetup::status();
            let dir = st["active"].as_str().filter(|d| !d.is_empty()).map_or(app.paths.logs.clone(), Into::into);
            reply(200, &json!({"dir": dir, "opened": crate::sys::open_path(&dir.to_string_lossy())}))
        }
        "/api/cancel" => reply(200, &app.cancel()),
        "/api/shutdown" if app.state.running() && !truthy(data.get("force")) => reply(409, &json!({
            "error": "実行中です。中断して終了する場合は、もう一度「終了」を押してください。", "message": "実行中です。中断して終了しますか？",
        })),
        "/api/shutdown" => {
            app.request_shutdown("user");
            reply(200, &json!({"stopping": true}))
        }
        _ => error(404, "not found"),
    })
}

fn save_settings(app: &App, data: &Value) -> Result<Response> {
    // 2 つのタブが同時に保存しても、どちらか一方だけが通るように
    static SAVING: Mutex<()> = Mutex::new(());
    let _one = SAVING.lock().unwrap_or_else(|x| x.into_inner());
    let current = settings_api::revision(&app.paths);
    if data["revision"] != current.as_str() {
        return Ok(reply(409, &json!({
            "error": "別のタブ（または別の操作）で設定が保存されています。最新を読み込んでから、もう一度変更してください。", "revision": current,
        })));
    }
    let (rev, changes) = settings_api::save_form(&app.paths, data)?;
    let problems: Vec<String> = config::load(&app.paths).err().map(|e| e.to_string().lines().map(str::to_string).collect()).unwrap_or_default();
    if changes.is_empty() {
        log::info!(target: LOG, "設定を保存しました（画面から、変更なし）");
    } else {
        log::info!(target: LOG, "設定を保存しました（画面から、{} 件の変更）:\n  {}", changes.len(), changes.join("\n  "));
    }
    logsetup::apply_settings(&app.paths);
    Ok(reply(200, &json!({"revision": rev, "problems": problems})))
}

/// settings.json の server 節（ブラウザ版だけが使う）
pub struct ServerCfg {
    pub port: u16,
    pub port_retry: u16,
    pub idle_exit_minutes: i64,
    pub open_browser: bool,
}

pub fn server_config(p: &AppPaths) -> ServerCfg {
    let sv = config_store::load_raw_settings(p).ok().and_then(|mut o| o.remove("server")).unwrap_or(Value::Null);
    let i = |k: &str, d: i64| sv.get(k).and_then(config::int_of).unwrap_or(d);
    ServerCfg {
        port: i("port", 8741).clamp(0, 65535) as u16,
        port_retry: i("port_retry", 5).clamp(1, 1000) as u16,
        idle_exit_minutes: i("idle_exit_minutes", 720),
        open_browser: sv.get("open_browser").is_none_or(|v| truthy(Some(v))),
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
