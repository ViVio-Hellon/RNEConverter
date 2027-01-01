//! 画面からの要求への応答。ブラウザ版（127.0.0.1 のポート）も窓（ポートを使わない）も、同じ `handle` を呼ぶ。
//!
//! 【複数タブ】  実行状態はツールに 1 つ。どのタブも同じ進捗を見る。
//!              実行中にもう一度「実行」を押しても 409 で弾き、今の実行を見せる。
//!              設定は revision で守る。別のタブが先に保存していたら 409 にして上書きしない。
//! 【放置】      DB や共有フォルダの接続は持たない（実行のたびに開閉）。
//!              変換中・保存していない変更がある間は、どの条件でも自分からは終わらない。
//!              ブラウザ版は、画面をすべて閉じたら（画面が閉じる時に /api/bye で知らせる）、少し待って自動で終わる。
//!              画面が開いたまま問い合わせが来ない時（ブラウザが裏のタブを眠らせた等）は、
//!              idle_exit_minutes（既定 12 時間）待ってから終わる。PC のスリープ中は数えない
//!              （復帰した時点から数え直す。復帰した瞬間に終わって、画面がつながらなくなるのを防ぐ）。
//! 【安全】      Host ヘッダーを確かめ、API には起動ごとのトークンを要求する（他のサイトのページからこのツールを操作させない）。

pub mod checks;
pub mod settings_api;
pub mod state;
mod views;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::{self, Settings};
use crate::error::{Error, Kind, Result};
use crate::control;
use crate::extract::{procs, winwatch};
use crate::instance;
use crate::job::{self, Job};
use crate::locking::{clear_share_of, local_lock};
use crate::logsetup::{self, Level};
use crate::paths::AppPaths;
use crate::progress::{ConsoleReporter, Reporter};
use crate::pyfmt::{dumps, iso_now, now, truthy};
use crate::runlog::RunRecorder;
use crate::{buildinfo, config_store, trial};
use state::{JobState, LogBuffer, WebReporter};

const LOG: &str = "rneconverter.web";
pub const MAX_BODY: usize = 2_000_000;
/// 画面がすべて閉じられてから終わるまでの猶予（再読み込み・同じ画面の開き直しはこの間につながる）
const CLOSED_GRACE_SEC: f64 = 120.0;
/// 見張りの間隔。これより大きく時間が飛んだら（SLEEP_GAP_SEC）、PC がスリープしていたとみなす
pub const WATCH_SEC: u64 = 15;
const SLEEP_GAP_SEC: f64 = 90.0;
/// これだけ画面から何も来なければ「画面が答えない」とみなす（裏のタブの問い合わせは 1 分ごとまで落とされる）
const SILENT_SEC: f64 = 180.0;
/// 停止を頼まれた時、画面の答えを待つ長さ（起動した直後・最小化から戻した直後）。頼む側の待ち（`Limits::reply`）より短く
const ANSWER_WAIT: Duration = Duration::from_secs(5);
/// 閉じた画面の番号を覚えておく数
const CLOSED_KEEP: usize = 500;
/// 停止の頼みと状態の見回り
const CONTROL_MS: u64 = 300;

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
    /// 開いている画面（タブ）
    tabs: HashMap<String, Tab>,
    /// 閉じた画面の番号。あとから届いた知らせ（裏に回った・問い合わせの残り）で、開いていると数え直さない。
    /// 再読み込みや「戻る」で本当に戻ってきた画面は、新しい番号を名乗る
    closed: VecDeque<String>,
    /// 最後の画面が閉じられた時刻（/api/bye）
    closed_at: Option<f64>,
    last_tick: Option<f64>,
    /// 窓を最小化した時刻（最小化は画面には伝わらないので、exe が見張る）。そのあとで画面が答えていれば、その時の状態を信じてよい
    minimized_at: Option<f64>,
}

#[derive(Clone, Copy, Default)]
struct Tab {
    /// 最後に問い合わせた時刻
    seen: f64,
    /// 保存していない変更がある（画面を開いてから利用者が変えたもの）
    dirty: bool,
    /// 裏に回っている・ブラウザが眠らせた。利用者が触れないので、知らせが来なくても最後の状態を信じてよい
    away: bool,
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
    /// 業務画面を開ける
    ready: AtomicBool,
    /// 準備の段階（待機画面に出す）
    boot: Mutex<(String, i64)>,
    /// 終わることに決めた（もう実行を始めない）
    stopping: AtomicBool,
    /// 「止めてよいか」の判断と、実行の開始が入れ違わないように
    gate: Mutex<()>,
    test_busy: bool,
    session: Mutex<Session>,
    sink: u64,
    thread: Mutex<Option<JoinHandle<()>>>,
    /// 受け付けを止める関数
    stopper: OnceLock<Box<dyn Fn() + Send + Sync>>,
    /// 窓の画面に、いますぐ問い合わせるよう頼む関数
    poker: OnceLock<Box<dyn Fn() + Send + Sync>>,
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
            ready: AtomicBool::new(false),
            boot: Mutex::new(("ツールを起動しています".into(), 25)),
            stopping: AtomicBool::new(false),
            gate: Mutex::default(),
            test_busy: control::test_busy(),
            session: Mutex::new(Session { last_seen: now(), tabs: HashMap::new(), closed: VecDeque::new(), closed_at: None, last_tick: None, minimized_at: None }),
            thread: Mutex::new(None),
            stopper: OnceLock::new(),
            poker: OnceLock::new(),
            reason: Mutex::default(),
            first: Mutex::default(),
            #[cfg(test)]
            slow_ms: Default::default(),
        })
    }

    pub fn on_stop(&self, f: impl Fn() + Send + Sync + 'static) {
        let _ = self.stopper.set(Box::new(f));
    }

    pub fn on_poke(&self, f: impl Fn() + Send + Sync + 'static) {
        let _ = self.poker.set(Box::new(f));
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
        if trial::real_is_running(&self.paths) {
            return (409, json!({"error": "本番の RNE Converter が変換中です。終わってから試してください。", "status": self.state.snapshot()}));
        }
        let checks = checks::run_checks(&s);
        let s = match s {
            Ok(s) if !checks::has_blocking(&checks) => s,
            _ => return (400, json!({"error": "実行できません。下の確認結果を直してください。", "checks": checks})),
        };
        let gate = self.gate.lock().unwrap_or_else(|x| x.into_inner());
        if self.stopping.load(SeqCst) {
            return (409, json!({"error": "ツールを終了しているため、実行を始められません。", "status": self.state.snapshot()}));
        }
        let started = self.state.try_start(started_by);
        drop(gate);
        let Some(job_id) = started else {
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
            if !th.is_finished() {
                // 待ち切れずに exe を終える。配布の途中なら、書きかけの一時ファイルと配布中の印を残さない
                if let Ok(s) = config::load(&self.paths) {
                    clear_share_of(s.output.save_dir.as_ref(), std::process::id());
                }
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
        self.stopping.store(true, SeqCst);
        let me = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300)); // 応答を返し切ってから止める
            me.stop_job();
            if let Some(f) = me.stopper.get() {
                f();
            }
        });
    }

    // ---------- 止めてよいか（連携契約 v1 §5・§6） ----------
    /// 処理中・未保存のわけ。空なら、どちらでもない
    fn busy_why(&self) -> &'static str {
        if self.test_busy {
            "処理中です（契約確認の試験）"
        } else if self.state.running() {
            "変換を実行中です"
        } else if self.session.lock().unwrap().tabs.values().any(|t| t.dirty) {
            "保存していない設定の変更があります"
        } else {
            ""
        }
    }

    /// 画面が答えず、保存していない変更があるか分からない。
    /// 裏の画面・最小化した窓は触れないので、最後の知らせを信じる。窓の画面がまだ 1 度もつながっていなければ、入力のしようが無い
    fn unsure(&self, t: f64) -> bool {
        let s = self.session.lock().unwrap();
        s.tabs.values().any(|x| t - x.seen > SILENT_SEC && !x.away && !s.minimized_at.is_some_and(|m| x.seen >= m))
    }

    /// 画面の答えを待ってみる方がよい（起動した直後・長く答えていない）
    fn unheard(&self, t: f64) -> bool {
        let s = self.session.lock().unwrap();
        (self.mode == Mode::Desktop && s.tabs.is_empty()) || s.tabs.values().any(|x| t - x.seen > SILENT_SEC)
    }

    /// 窓を最小化した・戻した。画面のいまの状態を訊いておく
    pub fn minimized(&self, on: bool) {
        {
            let mut s = self.session.lock().unwrap();
            if s.minimized_at.is_some() == on {
                return;
            }
            s.minimized_at = on.then(now);
        }
        if let Some(f) = self.poker.get() {
            f();
        }
    }

    /// 停止を決める前に、画面の答えを少し待つ
    fn wait_answer(&self, limit: Duration) {
        let t0 = Instant::now();
        while self.busy_why().is_empty() && self.unheard(now()) && t0.elapsed() < limit {
            if let Some(f) = self.poker.get() {
                f();
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// 止めてよくないわけ（日本語の 1 行）。止めてよければ None
    fn stop_blocker(&self, t: f64) -> Option<String> {
        match self.busy_why() {
            "" if self.unsure(t) => Some("画面が答えないため、保存していない変更があるか分かりません。画面を確かめてください。".into()),
            "" => None,
            w if w.starts_with("保存") => Some(format!("{w}。画面で保存するか、元に戻してから止めてください。")),
            w => Some(format!("{w}。終わってから止めてください。")),
        }
    }

    /// 終わる。force でなければ、処理中・未保存・分からない ときは止めずに、わけを返す
    fn try_quit(self: &Arc<Self>, force: bool, reason: &str) -> std::result::Result<(), String> {
        let _gate = self.gate.lock().unwrap_or_else(|x| x.into_inner());
        if let Some(why) = self.stop_blocker(now()).filter(|_| !force) {
            return Err(why);
        }
        self.request_shutdown(reason);
        Ok(())
    }

    pub fn boot(&self, stage: &str, pct: i64) {
        *self.boot.lock().unwrap() = (stage.into(), pct);
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(SeqCst)
    }

    /// 業務画面を開けるようになった。ランチャー管理下なら知らせる（1 回だけ）
    pub fn mark_ready(&self) {
        if self.ready.swap(true, SeqCst) {
            return;
        }
        // --status がすぐ「使える」と答えられるように、書けるまで少し粘る（ちょうど読まれていると置き換えに失敗する）
        for _ in 0..20 {
            if self.publish_state(&mut None) {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        let extra = if self.mode == Mode::Browser { json!({"url": self.url(), "reused": false}) } else { json!({"reused": false}) };
        control::emit("ready", &self.paths.app_id, self.mode.name(), std::process::id(), extra);
    }

    /// いまの状態を instance.json に書く（変わった時だけ）。書けなかったら false
    fn publish_state(&self, last: &mut Option<(&'static str, &'static str)>) -> bool {
        static ONE: Mutex<()> = Mutex::new(()); // 古い状態で上書きしないように、判断から書き終わりまでを 1 つずつ
        let _one = ONE.lock().unwrap_or_else(|x| x.into_inner());
        let why = self.busy_why();
        let state = if !self.is_ready() { "starting" } else if why.is_empty() { "ready" } else { "busy" };
        let url = if self.mode == Mode::Browser { self.url() } else { String::new() };
        if *last == Some((state, why)) || !instance::is_mine(&self.paths.runtime) {
            return true;
        }
        let ok = instance::write_info(&self.paths.runtime, self.mode.name(), state, &url, why);
        if ok {
            *last = Some((state, why));
        }
        ok
    }

    /// 停止の頼み（--stop）を受け、状態を書く。終わるまで見回る
    pub fn watch_control(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::spawn(move || {
            let (mut last, mut tick) = (None, now());
            while !me.stopping.load(SeqCst) {
                let t = now();
                if t - tick > 10.0 {
                    // PC のスリープから戻った。眠っていた間は「答えない」に数えない
                    me.session.lock().unwrap().tabs.values_mut().for_each(|x| x.seen = t);
                }
                tick = t;
                me.publish_state(&mut last);
                me.answer_stop();
                std::thread::sleep(Duration::from_millis(CONTROL_MS));
            }
        });
    }

    fn answer_stop(self: &Arc<Self>) {
        let Some(r) = instance::take_stop_request(&self.paths.runtime) else { return };
        if !r.force {
            self.wait_answer(ANSWER_WAIT);
        }
        let (code, m) = match self.try_quit(r.force, "stop.bat") {
            Ok(()) => (0, "終了します。".to_string()),
            Err(why) => (3, why),
        };
        log::info!(target: LOG, "終了を頼まれました（{}）: {m}", if r.force { "強制" } else { "処理中・未保存なら止めない" });
        if !r.id.is_empty() {
            control::reply(&self.paths.runtime, &r.id, code, &m);
        }
    }

    /// 画面から問い合わせがあった（tab = 画面ごとの番号。dirty = 保存していない変更があるか。言わなければ前のまま。away = 裏に回っている）。
    /// 閉じた画面からの遅れた知らせは数えない
    fn seen(&self, tab: &str, t: f64, dirty: Option<bool>, away: bool) {
        let tab: String = tab.chars().take(40).collect();
        let mut s = self.session.lock().unwrap();
        if s.closed.contains(&tab) {
            return;
        }
        s.last_seen = t;
        if !tab.is_empty() {
            let x = s.tabs.entry(tab).or_default();
            *x = Tab { seen: t, dirty: dirty.unwrap_or(x.dirty), away };
            s.closed_at = None;
        }
    }

    /// 画面が閉じられた（pagehide）。全部閉じたら、猶予のあとに終わる
    fn bye(&self, tab: &str, t: f64) {
        let tab: String = tab.chars().take(40).collect();
        let mut s = self.session.lock().unwrap();
        if s.closed.contains(&tab) {
            return;
        }
        s.tabs.remove(&tab);
        s.closed.push_back(tab);
        if s.closed.len() > CLOSED_KEEP {
            s.closed.pop_front();
        }
        if s.tabs.is_empty() && self.mode == Mode::Browser {
            s.closed_at = Some(t);
            log::info!(target: LOG, "画面がすべて閉じられました。{CLOSED_GRACE_SEC} 秒たっても開かれなければ終了します");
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
        if self.test_busy || self.state.running() || s.tabs.values().any(|x| x.dirty) {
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
        // 判断したあとに実行が始まっていたら終わらない
        let _gate = self.gate.lock().unwrap_or_else(|x| x.into_inner());
        if !self.busy_why().is_empty() {
            return false;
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
        _ if waiting(app) && req.path.starts_with("/api/") && req.path != "/api/health" => error(503, "ツールの準備中です。少し待ってください。"),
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
        if req.path == "/api/status" {
            app.mark_ready();
        }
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
    let dirty = match req.header("x-dirty") {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    };
    app.seen(req.header("x-tab-id"), now(), dirty, req.header("x-hidden") == "1");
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
        "/api/health" if app.host_ok(req) => {
            let (stage, pct) = app.boot.lock().unwrap().clone();
            reply(200, &json!({
                "app_id": app.paths.app_id, "version": buildinfo::VERSION, "build": app.build, "pid": std::process::id(), "ready": app.is_ready(),
                "instance": app.instance, "started": app.started_at, "running": app.state.running(), "mode": app.mode.name(),
                "busy": !app.busy_why().is_empty(), "stage": stage, "pct": pct,
            }))
        }
        "/api/health" => text(403, "forbidden host"),
        // 準備が終わるまでは待機画面だけを返す（トークンは渡さない）。画面は /api/health を見て、準備ができたら読み直す
        "/" | "/index.html" if waiting(app) && app.host_ok(req) => Response::new(200, include_str!("../../assets/web/loading.html"), "text/html; charset=utf-8"),
        p if p.starts_with("/api/") => guard(app, req, true).unwrap_or_else(|| api_get(app, req).unwrap_or_else(|e| failed(req, &e))),
        _ => guard(app, req, false).unwrap_or_else(|| page(app, &req.path)),
    }
}

/// ブラウザ版の準備中（窓は、画面がつながった時が「準備ができた」）
fn waiting(app: &App) -> bool {
    app.mode == Mode::Browser && !app.is_ready()
}

fn api_get(app: &Arc<App>, req: &Request) -> Result<Response> {
    let q = Query::parse(&req.query);
    let (code, v) = match req.path.as_str() {
        "/api/status" => (200, app.status(q.get("since", "0").parse().unwrap_or(0))),
        "/api/settings" => (200, settings_api::load_form(&app.paths)?),
        "/api/picks" => {
            let saved = config_store::load_picks(&app.paths);
            // 前の版で使っていたのに、選択がまだ移っていない（ブラウザ版は前のポートの記憶を読めない）
            let used = !trial::is_trial(&app.paths) && (app.paths.runtime.join("last_run.json").exists() || config_store::user_settings_path(&app.paths).exists());
            (200, json!({"unpicked": saved, "used_before": used}))
        }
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
            if app.mode == Mode::Desktop {
                // 窓の画面は 1 つ。読み直したら前の画面はもう無い
                let old: Vec<String> = app.session.lock().unwrap().tabs.keys().cloned().collect();
                old.iter().for_each(|tab| app.bye(tab, now()));
            }
            let html = INDEX
                .replace("{{TOKEN}}", &app.token)
                .replace("{{INSTANCE}}", &app.instance)
                .replace("{{MODE}}", app.mode.name())
                .replace("{{TRIAL}}", &match trial::banner(&app.paths) {
                    m if m.is_empty() => m,
                    m => format!(r#"<div class="trial" id="trial" role="note">{m}</div>"#),
                })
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
        let tab = data["tab"].as_str().unwrap_or("");
        if data["asleep"] == true {
            log::info!(target: LOG, "ブラウザが裏の画面を眠らせました。戻ってくるまで待ちます");
            app.seen(tab, now(), Some(data["dirty"] == true), true);
        } else {
            app.bye(tab, now());
        }
        return reply(200, &json!({"ok": true}));
    }
    api_post(app, req, &data).unwrap_or_else(|e| failed(req, &e))
}

fn api_post(app: &Arc<App>, req: &Request, data: &Value) -> Result<Response> {
    Ok(match req.path.as_str() {
        "/api/settings" => save_settings(app, data)?,
        "/api/picks" => {
            let names = data["unpicked"].as_array().and_then(|a| a.iter().map(|n| n.as_str().map(str::to_string)).collect::<Option<Vec<_>>>());
            let Some(names) = names else { return Ok(error(400, "作るファイルの指定が不正です")) };
            config_store::save_picks(&app.paths, &names)?;
            reply(200, &json!({"ok": true}))
        }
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
        // 画面が、保存していない変更の有無を知らせる（中身は見出しの x-dirty。`guard` が受け取っている）
        "/api/client" => reply(200, &json!({"ok": true})),
        // 新しい版への入れ替え。処理中・未保存なら終わらない
        "/api/shutdown" if data["if_idle"] == true => match app.try_quit(false, "新しい版への入れ替え") {
            Ok(()) => reply(200, &json!({"stopping": true})),
            Err(why) => error(409, why),
        },
        "/api/shutdown" if app.state.running() && !truthy(data.get("force")) => reply(409, &json!({
            "error": "実行中です。中断して終了する場合は、もう一度「終了」を押してください。", "message": "実行中です。中断して終了しますか？",
        })),
        "/api/shutdown" => {
            let _gate = app.gate.lock().unwrap_or_else(|x| x.into_inner());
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

/// settings.json の server 節（ブラウザ版だけが使う）。
/// port・port_retry は使わない（ポートは毎回 OS が選ぶ。設定に残してあるのは、Python 版のランチャーが登録の時に読むため）
pub struct ServerCfg {
    pub idle_exit_minutes: i64,
    pub open_browser: bool,
}

pub fn server_config(p: &AppPaths) -> ServerCfg {
    let sv = config_store::load_raw_settings(p).ok().and_then(|mut o| o.remove("server")).unwrap_or(Value::Null);
    let i = |k: &str, d: i64| sv.get(k).and_then(config::int_of).unwrap_or(d);
    ServerCfg {
        idle_exit_minutes: i("idle_exit_minutes", 720),
        open_browser: sv.get("open_browser").is_none_or(|v| truthy(Some(v))),
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
