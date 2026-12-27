//! ログ。後から追える・なぜなぜ分析に使える形で残す。
//!
//! 置き場所は設定（settings.json の log.dir = ログの出力パス）で決める。既定は `<データの場所>\logs`（その下の rneconverter に書く）。
//! 共有フォルダにすれば全 PC の記録を 1 か所で見られる（ファイル名に PC 名が入るので混ざらない）。
//!
//! ログの決まり（日報複合ツールに合わせる）:
//! - `<出力パス>\rneconverter\` を作ってその中に書く（出力パスの直下には置かない）。ファイル名は rneconverter_ で始め、PC 名を入れる。
//! - 出力パスが未設定・届かない時は、この端末の `<データの場所>\logs\rneconverter\` に同じ形で書く（ログが書けないことで止めない）。
//! - 前の場所・前の名前のログは、移さない・消さない・もう書かない。履歴（読む・探す）では前の場所の自分の分も読む。
//! - ほかのツールのファイル・フォルダは読まない・消さない。古いログを消すのは、このツールの、この端末の分だけ。
//!
//! ```text
//! <出力パス>\rneconverter\rneconverter_<PC名>_<YYYYMMDD>.log            … テキストログ。1 行ごとに [実行番号] が付く
//! <出力パス>\rneconverter\runs\<YYYYMM>\rneconverter_<実行番号>.json  … 実行記録（実行番号に日時と PC 名が入る）
//! <出力パス>\rneconverter\runs\rneconverter_index_<PC名>.jsonl         … 実行記録の一覧（1 実行 1 行）
//! <データの場所>\logs\rneconverter\rneconverter_crash_<PC名>.log       … exe ごと落ちた時の最後の手がかり
//! ```
//!
//! 書込は専用スレッドで行う。保存先（共有フォルダ）が応答しなくても、処理や画面は止まらない。
//! 書けない間はこの端末に書き、60 秒ごとに保存先へ戻れるか試す。切り替えた時は両方のファイルにその旨を書く。
//! ファイルは書くたびに開いて閉じる（開きっぱなしにしない。日付が変わると自然に新しいファイルになる）。

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, Once, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::{expand_path, int_of, log_folder};
use crate::config_store::{load_raw_settings, text_of};
use crate::error::Error;
use crate::paths::{norm, AppPaths, TOOL_ID};
use crate::pyfmt::{local, now, truthy};
use crate::sys::{host_name, user_name};
use crate::{buildinfo, runlog};

const LOG: &str = "rneconverter";
const DEFAULT_KEEP_DAYS: i64 = 90;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Warning,
    Error,
    Critical,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warning => "WARNING",
            Level::Error => "ERROR",
            Level::Critical => "CRITICAL",
        }
    }
}

/// ログ 1 行
pub struct Rec {
    pub created: f64,
    pub level: Level,
    pub src: String,
    pub msg: String,
    /// 失敗の詳細（開発担当向け）
    pub exc: Option<String>,
}

pub trait Sink: Send + Sync {
    fn emit(&self, r: &Rec);
}

// ---------------- 配る先 ----------------
#[derive(Default)]
struct Hub {
    sinks: Vec<(u64, Level, Arc<dyn Sink>)>,
}

static HUB: RwLock<Hub> = RwLock::new(Hub { sinks: Vec::new() });
static NEXT: AtomicU64 = AtomicU64::new(1);
/// 実行は同時に 1 本だけなので、プロセスで 1 つ持てばよい。実行中は、どのスレッドの行にも同じ番号が付く
static RUN_ID: RwLock<String> = RwLock::new(String::new());

pub fn add_sink(level: Level, s: Arc<dyn Sink>) -> u64 {
    install();
    let id = NEXT.fetch_add(1, SeqCst);
    HUB.write().unwrap().sinks.push((id, level, s));
    id
}

pub fn remove_sink(id: u64) {
    HUB.write().unwrap().sinks.retain(|s| s.0 != id);
}

pub fn emit(level: Level, src: &str, msg: String, exc: Option<String>) {
    let sinks: Vec<_> = HUB.read().unwrap().sinks.iter().filter(|s| level >= s.1).map(|s| s.2.clone()).collect();
    if sinks.is_empty() {
        return;
    }
    let r = Rec { created: now(), level, src: src.into(), msg, exc };
    sinks.iter().for_each(|s| s.emit(&r));
}

/// 失敗を、詳細（種類・場所・原因の連鎖）と一緒に残す
pub fn exception(src: &str, msg: &str, e: &Error) {
    emit(Level::Error, src, msg.into(), Some(e.detail()));
}

struct Facade;

impl log::Log for Facade {
    fn enabled(&self, m: &log::Metadata) -> bool {
        // このツールの行だけ（部品のログは混ぜない）
        m.target().starts_with("app.") || m.target().starts_with(LOG)
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            let level = match r.level() {
                log::Level::Error => Level::Error,
                log::Level::Warn => Level::Warning,
                log::Level::Info => Level::Info,
                _ => Level::Debug,
            };
            emit(level, r.target(), r.args().to_string(), None);
        }
    }
    fn flush(&self) {}
}

fn install() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = log::set_logger(&Facade);
        log::set_max_level(log::LevelFilter::Debug);
    });
}

pub fn set_run_id(id: &str) {
    *RUN_ID.write().unwrap() = id.into();
}

fn run_id() -> String {
    let id = RUN_ID.read().unwrap().clone();
    if id.is_empty() { "-".into() } else { id }
}

fn format_line(r: &Rec) -> String {
    let t = local(r.created);
    let mut s = format!("{},{:03} {:<7} [{}] {}: {}", t.format("%Y-%m-%d %H:%M:%S"), t.timestamp_subsec_millis(), r.level.name(), run_id(), r.src, r.msg);
    if let Some(e) = &r.exc {
        s.push('\n');
        s.push_str(e.trim_end());
    }
    s
}

// ---------------- 設定 ----------------
pub struct LogConfig {
    pub dir: PathBuf,
    pub configured: bool,
    pub keep_days: i64,
    pub debug: bool,
}

/// settings.json の log 節を読む（検証前の生の値。壊れていても既定で動く）
pub fn read_log_config(p: &AppPaths) -> LogConfig {
    let raw = load_raw_settings(p).ok().and_then(|mut o| o.remove("log")).unwrap_or(Value::Null);
    let d = text_of(raw.get("dir"));
    LogConfig {
        dir: if d.is_empty() { p.logs.clone() } else { log_folder(&expand_path(&d, p)).into() },
        configured: !d.is_empty(),
        keep_days: raw.get("keep_days").and_then(int_of).unwrap_or(DEFAULT_KEEP_DAYS).max(1),
        debug: truthy(raw.get("debug")),
    }
}

pub fn log_file_name(day: &str, host: &str) -> String {
    format!("{TOOL_ID}_{host}_{day}.log")
}

fn today() -> String {
    local(now()).format("%Y%m%d").to_string()
}

// ---------------- 書込スレッド ----------------
enum Msg {
    Line(String, String),
    Target(PathBuf),
    Noop,
}

struct WriterState {
    target: PathBuf,
    active: Option<PathBuf>,
    failed_at: Option<(Instant, f64)>,
    reason: String,
}

/// 日付ごとのファイルへ追記する。書けなければ fallback に書き、retry ごとに target へ戻る
pub struct FileWriter {
    tx: SyncSender<Msg>,
    fallback: PathBuf,
    host: String,
    retry: Duration,
    st: Mutex<WriterState>,
    enq: AtomicU64,
    done: AtomicU64,
    dropped: AtomicU64,
}

impl FileWriter {
    pub fn start(target: &Path, fallback: &Path, host: &str, retry: Duration) -> Arc<Self> {
        let (tx, rx) = sync_channel(100_000);
        let w = Arc::new(FileWriter {
            tx,
            fallback: fallback.into(),
            host: host.into(),
            retry,
            st: Mutex::new(WriterState { target: target.into(), active: None, failed_at: None, reason: String::new() }),
            enq: AtomicU64::new(0),
            done: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
        });
        let weak = Arc::downgrade(&w);
        std::thread::Builder::new().name("log-writer".into()).spawn(move || Self::run(rx, weak)).expect("thread");
        w
    }

    fn run(rx: Receiver<Msg>, w: std::sync::Weak<Self>) {
        while let Ok(first) = rx.recv() {
            let batch: Vec<Msg> = std::iter::once(first).chain(rx.try_iter().take(999)).collect();
            let Some(w) = w.upgrade() else { return };
            let n = batch.len() as u64;
            w.handle(batch);
            w.done.fetch_add(n, SeqCst);
        }
    }

    fn put(&self, m: Msg) {
        if self.tx.try_send(m).is_ok() {
            self.enq.fetch_add(1, SeqCst);
        } else {
            self.dropped.fetch_add(1, SeqCst);
        }
    }

    pub fn set_target(&self, target: &Path) {
        self.put(Msg::Target(target.into()));
    }

    /// 書き終わるまで待つ（終了時・試験用）
    pub fn flush_wait(&self, timeout: Duration) -> bool {
        self.put(Msg::Noop);
        let (want, t0) = (self.enq.load(SeqCst), Instant::now());
        while self.done.load(SeqCst) < want {
            if t0.elapsed() > timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    pub fn target(&self) -> PathBuf {
        self.st.lock().unwrap().target.clone()
    }

    pub fn status(&self) -> Value {
        let s = self.st.lock().unwrap();
        let active = s.active.as_ref().unwrap_or(&s.target);
        json!({"target": s.target.display().to_string(), "active": active.display().to_string(),
               "fallback": s.failed_at.is_some(), "reason": s.reason, "dropped": self.dropped.load(SeqCst),
               "file": active.join(log_file_name(&today(), &self.host)).display().to_string()})
    }

    fn handle(&self, batch: Vec<Msg>) {
        let mut lines: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for m in batch {
            match m {
                Msg::Line(day, line) => lines.entry(day).or_default().push(line),
                Msg::Target(t) => {
                    self.write_all(std::mem::take(&mut lines));
                    let old = {
                        let mut s = self.st.lock().unwrap();
                        if s.target == t {
                            continue;
                        }
                        s.failed_at = None;
                        s.reason.clear();
                        std::mem::replace(&mut s.target, t.clone())
                    };
                    self.write(&today(), vec![note(&format!("ログの保存先を変更しました: {} → {}", old.display(), t.display()))]);
                }
                Msg::Noop => {}
            }
        }
        self.write_all(lines);
    }

    fn append(&self, folder: &Path, day: &str, lines: &[String]) -> std::io::Result<()> {
        std::fs::create_dir_all(folder)?;
        let mut f = std::fs::OpenOptions::new().append(true).create(true).open(folder.join(log_file_name(day, &self.host)))?;
        f.write_all((lines.join("\n") + "\n").as_bytes())
    }

    fn write_all(&self, lines: BTreeMap<String, Vec<String>>) {
        for (day, ls) in lines {
            self.write(&day, ls);
        }
    }

    /// ファイルに書く間は st を握らない（共有フォルダが応答しなくても、画面の status() を待たせない）
    fn write(&self, day: &str, mut ls: Vec<String>) {
        let (target, failed) = {
            let s = self.st.lock().unwrap();
            (s.target.clone(), s.failed_at)
        };
        let same = norm(&target) == norm(&self.fallback);
        let here = self.fallback.display();
        if same || failed.is_none_or(|(t, _)| t.elapsed() >= self.retry) {
            let back = failed.filter(|_| !same);
            if let Some((_, at)) = back {
                ls.insert(0, note(&format!("ログの保存先に戻りました。{} からの間の行は この PC の {here} にあります", local(at).format("%H:%M:%S"))));
            }
            match self.append(&target, day, &ls) {
                Ok(()) => {
                    if back.is_some() {
                        let _ = self.append(&self.fallback, day, &[note(&format!("ログの保存先 {} に戻りました", target.display()))]);
                    }
                    let mut s = self.st.lock().unwrap();
                    s.failed_at = None;
                    s.reason.clear();
                    s.active = Some(target);
                    return;
                }
                Err(e) if same => return stderr(&ls, &e),
                Err(e) => {
                    if back.is_some() {
                        ls.remove(0); // まだ戻れていない
                    }
                    if failed.is_none() {
                        ls.insert(0, note(&format!("ログの保存先 {} に書けません（{e}）。この PC の {here} に書き、{} 秒ごとに戻れるか試します", target.display(), self.retry.as_secs())));
                    }
                    let mut s = self.st.lock().unwrap();
                    s.failed_at = Some((Instant::now(), failed.map(|f| f.1).unwrap_or_else(now)));
                    s.reason = e.to_string();
                }
            }
        }
        match self.append(&self.fallback, day, &ls) {
            Ok(()) => self.st.lock().unwrap().active = Some(self.fallback.clone()),
            Err(e) => stderr(&ls, &e),
        }
    }
}

impl Sink for FileWriter {
    fn emit(&self, r: &Rec) {
        self.put(Msg::Line(local(r.created).format("%Y%m%d").to_string(), format_line(r)));
    }
}

fn note(text: &str) -> String {
    format!("{},000 WARNING [{}] {LOG}.log: {text}", local(now()).format("%Y-%m-%d %H:%M:%S"), run_id())
}

fn stderr(ls: &[String], e: &std::io::Error) {
    let _ = writeln!(std::io::stderr(), "[log] 書けません: {e}\n{}", ls[ls.len().saturating_sub(5)..].join("\n"));
}

/// コンソール（start.bat から起動した時など）
struct Console;
impl Sink for Console {
    fn emit(&self, r: &Rec) {
        // ランチャー管理下の標準出力は通知だけに使う
        if crate::control::launcher() {
            crate::control::err_line(&format_line(r));
        } else {
            crate::control::out_line(&format_line(r));
        }
    }
}

// ---------------- 初期化 ----------------
struct State {
    writer: Arc<FileWriter>,
    sink: u64,
    console: Option<u64>,
    keep_days: i64,
    local: PathBuf,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn writer() -> Option<Arc<FileWriter>> {
    STATE.lock().unwrap().as_ref().map(|s| s.writer.clone())
}

pub fn status() -> Value {
    let (keep, local) = STATE.lock().unwrap().as_ref().map(|s| (s.keep_days, s.local.display().to_string())).unwrap_or((DEFAULT_KEEP_DAYS, String::new()));
    let mut v = writer()
        .map(|w| w.status())
        .unwrap_or_else(|| json!({"target": "", "active": "", "fallback": false, "reason": "", "dropped": 0, "file": ""}));
    v["keep_days"] = json!(keep);
    v["local"] = json!(local);
    v["host"] = json!(host_name());
    v
}

/// 設定（保存先・保持日数・詳細）に従ってログを始める
pub fn setup(p: &AppPaths, console: bool) -> std::io::Result<()> {
    let cfg = read_log_config(p);
    std::fs::create_dir_all(&p.logs)?;
    let writer = FileWriter::start(&cfg.dir, &p.logs, &host_name(), Duration::from_secs(60));
    let level = if cfg.debug { Level::Debug } else { Level::Info };
    let sink = add_sink(level, writer.clone());
    let console = console.then(|| add_sink(Level::Info, Arc::new(Console)));
    let old = STATE.lock().unwrap().replace(State { writer, sink, console, keep_days: cfg.keep_days, local: p.logs.clone() });
    if let Some(o) = old {
        remove_sink(o.sink);
        o.console.into_iter().for_each(remove_sink);
        o.writer.flush_wait(Duration::from_secs(3));
    }
    install_crash_hooks(&p.logs);
    let exe = std::env::current_exe().unwrap_or_default();
    log::info!(target: LOG, "=== start pid={} 版={}（{}） exe={} pc={} user={}", std::process::id(), buildinfo::VERSION, buildinfo::current(), exe.display(), host_name(), user_name());
    log::info!(target: LOG, "app_root={} cwd={} log_dir={} keep_days={} debug={}", p.root.display(), std::env::current_dir().unwrap_or_default().display(), cfg.dir.display(), cfg.keep_days, if cfg.debug { "True" } else { "False" });
    // 古いログを消すのは、このツールの、この端末のものだけ。前の場所・前の名前のログは消さない（読むだけ）
    let folders = vec![cfg.dir, p.logs.clone()];
    std::thread::spawn(move || cleanup_old(&folders, cfg.keep_days, &host_name()));
    Ok(())
}

/// 設定タブで保存された log 節を、起動したまま反映する
pub fn apply_settings(p: &AppPaths) {
    let cfg = read_log_config(p);
    let Some(w) = writer() else { return };
    let old = w.target();
    if old != cfg.dir {
        log::info!(target: LOG, "ログの保存先を変更します: {} → {}", old.display(), cfg.dir.display());
        w.set_target(&cfg.dir);
    }
    let level = if cfg.debug { Level::Debug } else { Level::Info };
    if let Some(s) = STATE.lock().unwrap().as_mut() {
        s.keep_days = cfg.keep_days;
        HUB.write().unwrap().sinks.iter_mut().filter(|x| x.0 == s.sink).for_each(|x| x.1 = level);
    }
}

pub fn flush() {
    if let Some(w) = writer() {
        w.flush_wait(Duration::from_secs(3));
    }
}

/// panic と、exe ごと落ちた場合の手がかりを残す
fn install_crash_hooks(log_dir: &Path) {
    static CRASH: OnceLock<PathBuf> = OnceLock::new();
    let path = log_dir.join(format!("{TOOL_ID}_crash_{}.log", host_name()));
    if CRASH.set(path.clone()).is_err() {
        return;
    }
    let append = |text: String| {
        if let Some(mut f) = CRASH.get().and_then(|p| std::fs::OpenOptions::new().append(true).create(true).open(p).ok()) {
            let _ = f.write_all(text.as_bytes());
        }
    };
    append(format!("--- {} pid={} 起動（この下に何か出ていれば強制終了の跡）\n", local(now()).format("%Y-%m-%d %H:%M:%S"), std::process::id()));
    std::panic::set_hook(Box::new(move |info| {
        let th = std::thread::current();
        let bt = std::backtrace::Backtrace::force_capture();
        let text = format!("{info}\n{bt}");
        append(format!("panic（{}）: {text}\n", th.name().unwrap_or("?")));
        emit(Level::Critical, LOG, format!("スレッド {} で拾われなかった例外", th.name().unwrap_or("?")), Some(text));
    }));
    #[cfg(windows)]
    os::catch_fatal(append);
}

#[cfg(windows)]
mod os {
    use windows_sys::Win32::System::Diagnostics::Debug::{SetUnhandledExceptionFilter, EXCEPTION_POINTERS};
    static WRITE: std::sync::OnceLock<fn(String)> = std::sync::OnceLock::new();

    unsafe extern "system" fn on_fatal(p: *const EXCEPTION_POINTERS) -> i32 {
        if let (Some(w), false) = (WRITE.get(), p.is_null()) {
            let r = unsafe { &*(*p).ExceptionRecord };
            w(format!("Windows の例外で終了: 0x{:08X} 場所 {:p}\n", r.ExceptionCode as u32, r.ExceptionAddress));
        }
        0 // EXCEPTION_CONTINUE_SEARCH
    }
    pub fn catch_fatal(write: fn(String)) {
        let _ = WRITE.set(write);
        unsafe { SetUnhandledExceptionFilter(Some(on_fatal)) };
    }
}

// ---------------- 古いログの削除 ----------------
/// 保持日数を過ぎた**この PC の**ログと実行記録を消す（他の PC の分には触らない）
pub fn cleanup_old(folders: &[PathBuf], keep_days: i64, host: &str) -> usize {
    let limit = now() - keep_days as f64 * 86400.0;
    let day = local(limit).format("%Y%m%d").to_string();
    let head = format!("{TOOL_ID}_{host}_");
    let (mut n, mut seen) = (0, Vec::new());
    for folder in folders {
        let key = norm(folder);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let date = name.strip_prefix(&head).and_then(|r| r.strip_suffix(".log")).filter(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()));
            if date.is_some_and(|d| d <= day.as_str()) && std::fs::remove_file(e.path()).is_ok() {
                n += 1;
            }
        }
        n += runlog::prune_runs(folder, limit, host);
    }
    n
}


#[cfg(test)]
mod tests {
    use super::*;

    fn rec(msg: &str) -> Rec {
        Rec { created: now(), level: Level::Info, src: "app.x".into(), msg: msg.into(), exc: None }
    }

    #[test]
    fn 届かない間はこのpcに書き_戻れば戻る() {
        let d = std::env::temp_dir().join(format!("rne_log_{}", std::process::id()));
        let (share, here) = (d.join("share"), d.join("local"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(&share, "フォルダではない").unwrap(); // 作れない場所
        let w = FileWriter::start(&share, &here, "PC1", Duration::ZERO);
        let read = |f: &Path| std::fs::read_to_string(f.join(log_file_name(&today(), "PC1"))).unwrap_or_default();
        w.emit(&rec("一行目"));
        assert!(w.flush_wait(Duration::from_secs(5)));
        assert_eq!(w.status()["fallback"], true);
        assert!(read(&here).contains("書けません") && read(&here).contains("一行目"));
        std::fs::remove_file(&share).unwrap();
        w.emit(&rec("二行目"));
        w.flush_wait(Duration::from_secs(5));
        assert_eq!(w.status()["fallback"], false);
        assert!(read(&share).contains("戻りました") && read(&share).contains("二行目"));
        assert!(read(&here).contains("に戻りました") && !read(&here).contains("二行目"));
        let other = d.join("other");
        w.set_target(&other);
        w.emit(&rec("三行目"));
        w.flush_wait(Duration::from_secs(5));
        assert!(read(&other).contains("変更しました") && read(&other).contains("三行目"));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn 古いログはこのpcの分だけ消す() {
        let d = std::env::temp_dir().join(format!("rne_logc_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for f in ["rneconverter_PC1_20200101.log", "rneconverter_PC2_20200101.log", "rneconverter_crash_PC1.log", "other_PC1_20200101.log"] {
            std::fs::write(d.join(f), "x").unwrap();
        }
        std::fs::write(d.join(log_file_name(&today(), "PC1")), "x").unwrap();
        assert_eq!(cleanup_old(&[d.clone(), d.clone()], 90, "PC1"), 1);
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 4);
        std::fs::remove_dir_all(d).unwrap();
    }
}
