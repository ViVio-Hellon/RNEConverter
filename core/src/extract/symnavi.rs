//! SymNavi 連携。旧 VBA の データ作成() の前半に相当する:
//!   SymNavi.exe を起動 → DDE [Open][Save BIFF][Close] → xls → TSV
//!
//! SymNavi プロセスの起動と終了はツールが握る（PID で終了。旧 VBA の Word.Tasks による強制 Close は不要）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::clipboard::{Clipboard, RealClipboard};
use super::dde::{self, Dde};
use super::naviapi;
use super::procs::{self, Process};
use super::winwatch::{mask_text, Desktop, RealDesktop, Win, WindowWatcher};
use super::{Extractor, Progress, LOG};
use crate::config::{Cscript, Settings, SymNavi};
use crate::config_store::Credentials;
use crate::error::{Error, Kind, OnPath, Result};
use crate::pyfmt::{commau, py_str, stamp_now, truthy};
use crate::transform::text::{text_to_tsv, Enc};
use crate::transform::tsv_reader::read_tsv;
use crate::transform::xls_reader;
use crate::{sys, winapi};

/// この秒数を過ぎても SymNavi の結果が届かなければ、画面で確認を促す（旧 VBA では 15〜30 秒ほど）
const SLOW_HINT_SEC: i64 = 35;
/// 画面が出るまでの待ちの上限。出ない作りの SymNavi だった場合に毎回長く待たないよう短めにし、
/// 一度「出なかった」ら以降の RNE では待たない
const WINDOW_WAIT_MAX_SEC: i64 = 15;
/// 続けて使っている SymNavi に「開く」を送り直す上限。起動直後ではないので長くは待たない
const REUSE_OPEN_WAIT_SEC: i64 = 15;
/// 保存の命令 1 回の待ち。長く待つと、SymNavi が小窓を出している間ずっと止まって見える（中断も効かない）
const SAVE_ACK_SEC: u32 = 15;
/// 普通に閉じるのを待つ秒数。強制終了すると Navigator サーバ側に接続が残り、
/// しばらく（ヘルプでは約 1 分）次のログインができないことがある
const GRACEFUL_CLOSE_SEC: u64 = 10;
const API_TIMEOUT_SEC: u64 = 900;
/// この失敗の後は、同じ SymNavi を次の RNE にも使ってよい（SymNavi 自体は応答している）
const KEEP_SESSION_CODES: [&str; 4] = ["RNE-001", "SYM-006", "XLS-001", "TSV-001"];
/// エラーとみなす文言（OK だけの小窓でこれを含むもの）
const ERROR_WORDS: [&str; 6] = ["できません", "失敗", "エラー", "ありません", "不正", "誤り"];
const BUSY_TITLE: &str = "処理中";

/// 待ちの長さ（秒）。試験では短くする
pub struct Timing {
    /// 画面を見られない時に、起動後に待つ
    pub no_window: f64,
    /// 画面が出た後に待つ
    pub after_window: f64,
    /// 「処理中」が消えた後に待つ（断られても保存の命令は送り直す）
    pub after_busy: f64,
    /// 保存の確認: ファイルを見る間隔と、大きさが変わらなければ書き終わりとみなす秒数
    /// （保存の命令が受け付けられた＝SymNavi が書き終えて返事をした時は、間隔 1 回分だけ確かめる）
    pub file_poll: f64,
    pub stable: f64,
    /// 保存の命令が断られた後、念のためファイルを待つ
    pub not_accepted: f64,
    /// xls を読めなかった時に、読み直すまで
    pub reread: f64,
}

impl Default for Timing {
    fn default() -> Self {
        Timing { no_window: 1.0, after_window: 0.5, after_busy: 0.3, file_poll: 0.25, stable: 0.75, not_accepted: 3.0, reread: 1.0 }
    }
}

type OnLine<'a> = &'a mut dyn FnMut(&str) -> Result<()>;
type Launch = Box<dyn FnMut(&SymNavi, &Credentials) -> Result<Option<Arc<dyn Process>>>>;
type RunProbe = Box<dyn FnMut(&naviapi::Probe) -> Result<Value>>;

/// cscript.exe で VBScript を実行する窓口
pub trait Vbs {
    fn run(&self, script: &str, args: &[String], on_line: OnLine) -> Result<()>;
}

/// 外の世界（Windows・SymNavi）との窓口。試験では偽物に差し替える
pub struct Parts {
    pub desktop: Arc<dyn Desktop>,
    pub clipboard: Box<dyn Clipboard>,
    pub dde: Box<dyn FnMut() -> Result<Box<dyn Dde>>>,
    pub launch: Launch,
    pub vbs: Box<dyn Vbs>,
    pub probe: RunProbe,
    pub timing: Timing,
}

impl Parts {
    fn real(cscript: &Cscript, scripts: &Path) -> Self {
        Parts {
            desktop: Arc::new(RealDesktop),
            clipboard: Box::new(RealClipboard),
            dde: Box::new(dde::open),
            launch: Box::new(|c, cred| launch(c, cred).map(Some)),
            vbs: Box::new(VbsRunner { cfg: cscript.clone(), scripts: scripts.into() }),
            probe: Box::new(naviapi::run_probe),
            timing: Timing::default(),
        }
    }
}

pub struct VbsRunner {
    pub cfg: Cscript,
    pub scripts: PathBuf,
}

impl Vbs for VbsRunner {
    fn run(&self, name: &str, args: &[String], on_line: OnLine) -> Result<()> {
        if !cfg!(windows) {
            return Err(Error::extract("VBScript の実行は Windows でのみ可能です（検証には extract.mode=tsv_dir を使ってください）", "ENV-002"));
        }
        let cscript = if self.cfg.path.is_empty() { "cscript.exe" } else { &self.cfg.path };
        let script = procs::script(&self.scripts, name)?;
        log::info!(target: LOG, "cscript: {cscript} //Nologo {} {}", script.display(), args.join(" "));
        let mut cmd = sys::command(cscript);
        cmd.arg("//Nologo").arg(&script).args(args);
        let stem = name.trim_end_matches(".vbs");
        let limit = Duration::from_secs(self.cfg.timeout_sec.max(1) as u64);
        let out = procs::run_lines(cmd, limit, &mut |line| {
            log::info!(target: LOG, "  [{stem}] {line}");
            on_line(line)
        })
        .map_err(|e| match e.kind {
            Kind::NotFound => Error::extract(format!("cscript が見つかりません: {cscript}"), "ENV-002").caused_by(e),
            _ => e,
        })?;
        if out.timed_out {
            return Err(Error::extract(format!("VBScript がタイムアウトしました ({}s): {name}", self.cfg.timeout_sec), "SYM-005"));
        }
        if out.rc != 0 {
            let code = if stem == "xls_to_tsv" { "XLS-001" } else if out.rc == 3 { "RNE-001" } else { "SYM-099" };
            return Err(Error::extract(format!("VBScript が失敗しました ({name} rc={}): {}", out.rc, last(out.lines.join("\n").trim(), 500)), code));
        }
        Ok(())
    }
}

fn last(s: &str, n: usize) -> String {
    s.chars().skip(s.chars().count().saturating_sub(n)).collect()
}

/// SymNavi に渡す引数。旧 VBA: "-d -u" & """ID"",""PASS"",""SRV""" → -u の直後に引用符付きの 3 値
fn login_args(c: &SymNavi, id: &str, pass: &str) -> String {
    format!("{}\"{id}\",\"{pass}\",\"{}\"", c.args, c.server)
}

fn launch(c: &SymNavi, cred: &Credentials) -> Result<Arc<dyn Process>> {
    let exe = Path::new(&c.exe);
    if !exe.exists() {
        return Err(Error::extract(format!("SymNavi が見つかりません: {}", c.exe), "SYM-001"));
    }
    log::info!(target: LOG, "SymNavi 起動: \"{}\" {}", c.exe, login_args(c, "<ID>", "****"));
    // 作業フォルダは SymNavi のインストール先（bin）にする。SymNavi は bin の雛形・設定（RNE.XLS、Rne.ini など）を
    // 使うことがあり、ツールのフォルダから起動すると見つけられない可能性があるため
    let cwd = exe.parent().filter(|d| d.is_dir());
    log::info!(target: LOG, "SymNavi の作業フォルダ: {}", cwd.map(|d| d.display().to_string()).unwrap_or_default());
    procs::launch(exe, &login_args(c, &cred.id, &cred.pass), cwd)
}

/// 今の RNE の小窓の記録。見張りのスレッドと処理側の両方から使う
#[derive(Default)]
struct Dialog {
    text: String,
    error: String,
}

#[derive(Default)]
pub struct Shared {
    dialog: Mutex<Dialog>,
    report: Mutex<Option<Progress>>,
}

impl Shared {
    fn reset(&self, report: Option<Progress>) {
        *self.report.lock().unwrap() = report;
        self.clear();
    }
    fn clear(&self) {
        *self.dialog.lock().unwrap() = Dialog::default();
    }
    fn error(&self) -> String {
        self.dialog.lock().unwrap().error.clone()
    }
    fn has_error(&self) -> bool {
        !self.dialog.lock().unwrap().error.is_empty()
    }
    fn text(&self) -> String {
        self.dialog.lock().unwrap().text.clone()
    }
    fn say(&self, text: String) {
        self.dialog.lock().unwrap().text = text.clone();
        let r = self.report.lock().unwrap().clone();
        if let Some(r) = r {
            r(None, &text);
        }
    }
    fn wait_text(&self, sec: i64, limit: i64, what: &str) -> String {
        let mut t = format!("{what}（{sec} 秒 / 上限 {limit} 秒）");
        if sec >= SLOW_HINT_SEC {
            // 旧 VBA では SIKALOT でも 15〜30 秒ほど。それを過ぎたら、止まっている可能性を知らせる
            t += "。通常より時間がかかっています。タスクバーの SymNavi に確認画面が出ていないか見てください";
        }
        let d = self.text();
        if !d.is_empty() {
            t += &format!("。{d}");
        }
        t
    }
}

/// SymNavi / Excel の小窓が出た時。
///
/// - SymNavi の起動画面 → キャンセル（dismiss_start_screen）
/// - SymNavi の「OK」だけの小窓 → 文言を記録して OK を押す。エラーの文言ならその RNE を失敗にする
///   （押さないと SymNavi は次の命令を受け付けず、画面に小窓が積み上がる）
/// - それ以外（はい / いいえ、広報メッセージ、Excel の小窓）は押さずに知らせる
fn on_dialog(w: &Win, watcher: &WindowWatcher, shared: &Shared) {
    let sym = watcher.is_symnavi(w);
    if sym {
        if watcher.dismiss_start_screen() {
            return;
        }
        let ok = |b: &String| b.replace('Ｏ', "O").replace('Ｋ', "K").trim().eq_ignore_ascii_case("OK");
        if !w.buttons.is_empty() && w.buttons.iter().all(ok) {
            let joined = mask_text(&w.labels.join(" "), &watcher.mask);
            let msg = if joined.is_empty() { "（文言なし）".into() } else { joined };
            if watcher.desktop.click(w.hwnd, &w.buttons[0]) {
                log::warn!(target: LOG, "SymNavi の小窓を記録して OK を押しました:「{msg}」");
            }
            if ERROR_WORDS.iter().any(|k| msg.contains(k)) {
                shared.dialog.lock().unwrap().error = msg.clone();
                shared.say(format!("SymNavi のエラー:「{msg}」"));
            }
            return;
        }
    }
    let inside: String = w.labels.iter().chain(&w.buttons).cloned().collect::<Vec<_>>().join(" / ").chars().take(200).collect();
    let inside = if inside.is_empty() { inside } else { format!("（{inside}）") };
    let title = if w.title.is_empty() { "題名なし" } else { &w.title };
    let who = if sym { "SymNavi" } else { "Excel" };
    let text = format!("{who} に小窓「{title}」{inside}が出ています。タスクバーから開いて内容を確認してください");
    shared.say(mask_text(&text, &watcher.mask));
}

/// 1 回の実行の間、続けて使う SymNavi（プロセス・小窓の見張り・DDE の会話）
struct Session {
    /// None は試験（起動を差し替え）の時
    proc: Option<Arc<dyn Process>>,
    watcher: Arc<WindowWatcher>,
    /// 直接（DDEML）の会話。Excel 経由では使わない
    api: Option<Box<dyn Dde>>,
    /// この SymNavi で処理した RNE の数
    uses: usize,
    started: Instant,
    shared: Arc<Shared>,
}

impl Session {
    fn dead(&self) -> bool {
        self.proc.as_ref().is_some_and(|p| p.poll().is_some())
    }
}

fn rc_text(p: &Option<Arc<dyn Process>>) -> String {
    p.as_ref().and_then(|p| p.poll()).map(|c| c.to_string()).unwrap_or_else(|| "?".into())
}

/// SymNavi から受け取ったファイル
#[derive(Clone)]
struct Got {
    path: PathBuf,
    /// "BIFF" / "TXT" / "CSV"
    fmt: String,
    enc: Enc,
}

/// 受け取り方ごとの結果と秒
type Tried = (std::result::Result<Got, String>, f64);

/// 「比べる」の時の記録
#[derive(Default)]
struct Compare {
    clipboard: Option<Tried>,
    csv: Option<Tried>,
    file_sec: f64,
}

/// 1 本分の道具
struct Ctx<'a> {
    rne: &'a Path,
    report: &'a Progress,
    shared: &'a Shared,
    proc: Option<Arc<dyn Process>>,
    watcher: &'a WindowWatcher,
    limit: i64,
}

impl Ctx<'_> {
    fn dead(&self) -> bool {
        self.proc.as_ref().is_some_and(|p| p.poll().is_some())
    }
}

fn line(s: String) {
    log::info!(target: LOG, "  [dde] {s}");
}

fn nap(sec: f64) {
    std::thread::sleep(Duration::from_secs_f64(sec));
}

fn remove(p: &Path) {
    let _ = std::fs::remove_file(p);
}

fn ratio(sec: f64, limit: i64) -> f64 {
    (sec / limit.max(1) as f64).min(1.0)
}

fn clip_err(m: impl Into<String>) -> Error {
    Error::extract(m, "CLP-001")
}

pub struct SymNaviExtractor {
    cfg: SymNavi,
    cred: Credentials,
    scripts: PathBuf,
    parts: Parts,
    /// この実行の途中で Excel 経由に切り替えたら true（以降の RNE も Excel 経由）
    use_excel: bool,
    /// 画面が出ない作りの SymNavi だった
    no_window: bool,
    sess: Option<Session>,
    /// 続けて使った SymNavi が命令を受け付けなかったら true（以降は RNE ごとに起動）
    reuse_broken: bool,
    marks: Vec<(String, Instant)>,
    compare: Compare,
    /// 「拡張 API と比べる」の時: 出力名 → API の測定結果
    api_jobs: HashMap<String, Value>,
    /// 「拡張 API」の時: 出力名 → (TSV, 行, 列, 結果)
    api_tsv: HashMap<String, (PathBuf, usize, usize, Value)>,
    /// 「拡張 API」で取り出せなかった出力名 → 理由（今の方式で取り出す）
    api_failed: HashMap<String, String>,
    /// 試験用: 起動した SymNavi の小窓の記録を外から触る
    #[cfg(test)]
    on_session: Option<Arc<Mutex<Option<Arc<Shared>>>>>,
}

impl SymNaviExtractor {
    pub fn new(s: &Settings, scripts: &Path) -> Self {
        Self::with_parts(s, scripts, Parts::real(&s.cscript, scripts))
    }

    pub fn with_parts(s: &Settings, scripts: &Path, parts: Parts) -> Self {
        SymNaviExtractor {
            cfg: s.symnavi.clone(),
            cred: s.credentials.clone(),
            scripts: scripts.into(),
            parts,
            use_excel: false,
            no_window: false,
            sess: None,
            reuse_broken: false,
            marks: Vec::new(),
            compare: Compare::default(),
            api_jobs: HashMap::new(),
            api_tsv: HashMap::new(),
            api_failed: HashMap::new(),
            #[cfg(test)]
            on_session: None,
        }
    }

    /// 抽出の内訳（どこに何秒かかったか）を記録する。最後にまとめてログに出す
    fn mark(&mut self, label: &str) {
        self.marks.push((label.into(), Instant::now()));
    }

    fn total(&self) -> f64 {
        match (self.marks.first(), self.marks.last()) {
            (Some(a), Some(b)) => (b.1 - a.1).as_secs_f64(),
            _ => 0.0,
        }
    }

    // ---------- 起動と終了 ----------

    fn stop(&self, proc: Option<Arc<dyn Process>>) {
        let Some(p) = proc else { return };
        if p.poll().is_none() {
            let sent = self.parts.desktop.close(p.pid()) > 0;
            let grace = if sent { Duration::from_secs(GRACEFUL_CLOSE_SEC) } else { Duration::from_millis(100) };
            let how = if p.wait(grace).is_some() {
                "普通に閉じました".to_string()
            } else {
                p.kill();
                p.wait(Duration::from_secs(10));
                if sent {
                    format!("閉じる指示に {GRACEFUL_CLOSE_SEC} 秒応答がないため強制終了しました")
                } else {
                    "強制終了しました".into()
                }
            };
            log::info!(target: LOG, "SymNavi: {how}");
        }
        procs::unregister(&p);
        log::info!(target: LOG, "SymNavi 終了 rc={}", rc_text(&Some(p)));
        // 名前（SymNavi.exe）での一括強制終了はしない。利用者が自分で開いている SymNavi まで落とし、
        // サーバ側に接続を残すため。残っている数は実行記録（実行後のプロセス数）で分かる
    }

    /// SymNavi の画面が出る（起動・ログインが進む）まで命令を待つ。旧 VBA より早く命令を送って
    /// 受け流されるのを避けるため。Windows 以外・画面が出ない作りなら 1 秒だけ待つ
    fn wait_window(&mut self, proc: &Option<Arc<dyn Process>>, watcher: &WindowWatcher, report: &Progress) {
        let p = match proc {
            Some(p) if self.parts.desktop.available() && !self.no_window => p,
            _ => return nap(self.parts.timing.no_window),
        };
        let limit = self.cfg.startup_wait_sec.min(WINDOW_WAIT_MAX_SEC);
        let t0 = Instant::now();
        let found = watcher.wait_symnavi(Duration::from_secs(limit.max(0) as u64), &|| p.poll().is_some(), &|s| {
            report(Some(0.02 + 0.03 * ratio(s, limit)), &format!("SymNavi の画面が出るのを待っています（{} 秒 / {limit} 秒）", s as i64))
        });
        let sec = t0.elapsed().as_secs_f64();
        if found {
            // 起動直後の命令は SymNavi が断る（NOTPROCESSED）が、その時は送り直すので長くは待たない
            log::info!(target: LOG, "SymNavi の画面が出ました（{sec:.1} 秒）。0.5 秒おいてから命令を送ります");
            nap(self.parts.timing.after_window);
        } else if p.poll().is_some() {
            log::warn!(target: LOG, "SymNavi が {sec:.1} 秒で終了しました（rc={}）。このまま接続を試みます", rc_text(proc));
        } else {
            self.no_window = true;
            log::warn!(target: LOG, "SymNavi の画面が {limit} 秒出ませんでした。このまま命令を送ります（以降の RNE では待ちません）");
        }
    }

    /// 起動済みの SymNavi があればそれを、無ければ起動して返す
    fn session(&mut self, report: &Progress) -> Result<Session> {
        if let Some(s) = self.sess.take() {
            if !s.dead() {
                log::info!(target: LOG, "起動済みの SymNavi を続けて使います（{} 本目。起動・ログインを省略）", s.uses + 1);
                report(Some(0.1), "起動済みの SymNavi を続けて使います（起動・ログインを省略）");
                s.shared.reset(Some(report.clone()));
                return Ok(s);
            }
            log::warn!(target: LOG, "続けて使う予定の SymNavi が終了していました（rc={}）。起動し直します", rc_text(&s.proc));
            self.close(s);
        }
        let shared = Arc::new(Shared::default());
        shared.reset(Some(report.clone()));
        #[cfg(test)]
        if let Some(s) = &self.on_session {
            *s.lock().unwrap() = Some(shared.clone());
        }
        let for_dialog = shared.clone();
        let mask = vec![self.cred.id.clone(), self.cred.pass.clone()];
        let watcher = WindowWatcher::new(&self.cfg.exe, self.parts.desktop.clone(), mask, Box::new(move |w, me| on_dialog(w, me, &for_dialog)));
        report(Some(0.02), "SymNavi を起動しています");
        if self.parts.desktop.available() {
            watcher.poll(); // 起動前の Excel の画面も記録しておく（残った Excel・開いているブック）
        }
        let mut sess = Session { proc: None, watcher, api: None, uses: 0, started: Instant::now(), shared };
        match (self.parts.launch)(&self.cfg, &self.cred) {
            Ok(p) => sess.proc = p,
            Err(e) => {
                self.close(sess);
                return Err(e);
            }
        }
        self.wait_window(&sess.proc, &sess.watcher, report);
        sess.watcher.start();
        self.mark("起動・画面待ち");
        Ok(sess)
    }

    /// DDE の会話を切り、SymNavi を普通に閉じる
    fn close(&self, mut s: Session) {
        s.api = None;
        s.watcher.stop();
        self.stop(s.proc.take());
        if s.uses > 1 {
            log::info!(target: LOG, "SymNavi を閉じました（{} 本を 1 回の起動で処理、{:.0} 秒）", s.uses, s.started.elapsed().as_secs_f64());
        }
    }

    /// SymNavi の画面を最小化に戻す。SymNavi（MFC）は 2 本目以降の RNE を開くたびに画面を元の大きさに戻して
    /// 前に出す（最小化で起動する指定は最初の 1 回しか効かない）。小窓は最小化中も見張りで見える
    fn keep_minimized(&self, proc: &Option<Arc<dyn Process>>) {
        let d = &self.parts.desktop;
        if d.available() && proc.as_ref().is_some_and(|p| d.minimize(p.pid()) > 0) {
            log::info!(target: LOG, "SymNavi の画面が前に出たため、最小化に戻しました");
        }
    }

    // ---------- 直接（DDEML） ----------

    /// Windows の DDE（DDEML）を直接使う。Excel は使わない。命令ごとに処理されたかが分かる。
    /// DDE の会話はその SymNavi と続けて使う（2 本目からは接続を省き、終わっても会話は切らない）
    fn dde_direct(&mut self, sess: &mut Session, c: &Ctx, xls: &Path, fmt: &str) -> Result<Got> {
        let reused = sess.api.is_some();
        let mut api = match sess.api.take() {
            Some(a) => a,
            None => (self.parts.dde)()?,
        };
        let uses = sess.uses;
        let r = self.connect(&mut *api, c, reused, uses);
        let connected = reused || r.is_ok();
        let r = r.and_then(|()| self.open_and_receive(&mut *api, c, xls, fmt, reused));
        // [Close()] は開いた RNE（文書）を閉じる命令。SymNavi 本体は閉じない（旧 VBA も別に閉じていた）
        if connected {
            let got = api.execute("[Close()]", 10_000);
            line(format!("cmd close {}", if got.ok { "ok".into() } else { format!("error={}", dde::err_name(got.err)) }));
            sess.api = Some(api);
        }
        r
    }

    /// 接続（SymNavi の起動・ログインを待つ）。続けて使う時は済んでいる
    fn connect(&mut self, api: &mut dyn Dde, c: &Ctx, reused: bool, uses: usize) -> Result<()> {
        if reused {
            line(format!("connect reuse n={uses}")); // n = この SymNavi で何本目か
            (c.report)(Some(0.12), "起動済みの SymNavi に続けて頼みます");
            return Ok(());
        }
        let t0 = Instant::now();
        while !api.connect(&self.cfg.dde_app, &self.cfg.dde_topic) {
            let (sec, why) = (t0.elapsed().as_secs_f64(), dde::err_name(api.last_error()));
            if sec > self.cfg.startup_wait_sec as f64 || c.dead() {
                let exited = if c.dead() { format!(" symnavi_exited rc={}", rc_text(&c.proc)) } else { String::new() };
                line(format!("connect failed sec={} error={why}{exited}", sec as i64));
                return Err(Error::extract(
                    format!("SymNavi に接続できませんでした（{} 秒）。SymNavi.exe の場所、ログイン ID / パスワード、サーバー名を確認してください。", sec as i64),
                    "SYM-002",
                ));
            }
            line(format!("connect wait sec={} error={why}", sec as i64));
            (c.report)(Some(0.05), &format!("SymNavi のログインを待っています（{} 秒）", sec as i64));
            api.pump(1.0);
        }
        line(format!("connect ok sec={}", t0.elapsed().as_secs()));
        (c.report)(Some(0.12), "SymNavi に接続しました");
        self.mark("接続・ログイン");
        Ok(())
    }

    fn open_and_receive(&mut self, api: &mut dyn Dde, c: &Ctx, xls: &Path, fmt: &str, reused: bool) -> Result<Got> {
        let startup = self.cfg.startup_wait_sec;
        let open_wait = if reused { startup.min(REUSE_OPEN_WAIT_SEC) } else { startup };
        let dead = || c.dead();
        let retry = dde::Retry {
            name: "open",
            timeout_ms: 60_000,
            limit_sec: open_wait as f64,
            cancel: &dead,
            on_retry: &mut |waited, why| {
                if why == "NOTPROCESSED" {
                    c.watcher.poll();
                    c.watcher.dismiss_start_screen();
                }
                let d = c.shared.text();
                let d = if d.is_empty() { d } else { format!("。{d}") };
                (c.report)(
                    Some(0.12 + 0.05 * ratio(waited, startup)),
                    &format!("SymNavi の準備ができるのを待っています（開く命令を送り直し中 {} 秒 / {open_wait} 秒）{d}", waited as i64),
                );
            },
        };
        let got = dde::execute_with_retry(api, &format!("[Open(\"{}\")]", c.rne.display()), retry, &line);
        if !got.ok {
            return Err(Error::extract(
                format!(
                    "SymNavi が RNE を開く命令を {open_wait} 秒送り直しても処理しませんでした（{}）: {}。SymNavi の画面（タスクバーの「Navigator クライアント」）に\
                    何が出ているか見てください。ログインに時間がかかるなら、設定 → 参照先 → 詳細 の「起動待ち秒数」を増やしてください。",
                    dde::err_name(got.err), c.rne.display()
                ),
                "SYM-003",
            ));
        }
        (c.report)(Some(0.18), &format!("RNE を開きました: {}", name_of(c.rne)));
        self.mark("開く");
        self.keep_minimized(&c.proc);
        self.wait_busy_window(c);
        self.keep_minimized(&c.proc);
        self.mark("問い合わせ（処理中）");

        // --- クリップボードで受け取る（設定 symnavi.receive）。だめならファイル（保存）で受け取る ---
        let mode = self.cfg.receive.to_lowercase();
        if mode == "clipboard" || mode == "compare" {
            let t = Instant::now();
            match self.copy_once(api, c, xls) {
                Ok(g) if mode == "clipboard" => return Ok(g),
                Ok(g) => self.compare.clipboard = Some((Ok(g), t.elapsed().as_secs_f64())),
                Err(e) if c.dead() => return Err(e),
                Err(e) => {
                    c.shared.clear();
                    log::warn!(target: LOG, "クリップボードで受け取れなかったため、ファイル（保存）で受け取ります: {e}");
                    self.compare.clipboard = Some((Err(e.to_string()), t.elapsed().as_secs_f64()));
                }
            }
            if mode == "compare" {
                // 保存の形式が効くかを確かめる（引数の間に空白の無い書き方で CSV を頼む）
                let path = xls.with_file_name(format!("{}_cmp.csv", stem_of(xls)));
                remove(&path);
                let t = Instant::now();
                line(format!("save compare format=CSV path={}", path.display()));
                let ok = self.save_once(api, c, &path, &format!("[Save(\"{}\",\"CSV\")]", path.display()))?;
                c.shared.clear();
                let fmt = if xls_reader::is_xls(&path) { "BIFF" } else { "CSV" };
                let got = if ok { Ok(Got { path, fmt: fmt.into(), enc: Enc::Cp932 }) } else { Err("保存されなかった".into()) };
                self.compare.csv = Some((got, t.elapsed().as_secs_f64()));
            }
        }

        // --- 保存 ---
        // 試すのは 1 回だけ。失敗したら Excel 経由（旧 VBA と同じ方式）に切り替える。
        // 小窓を何度も出させないため、ここで保存先や形式をあれこれ変えて試すことはしない
        let t = Instant::now();
        c.shared.dialog.lock().unwrap().error.clear();
        remove(xls);
        line(format!("save try=1/1 format={fmt} path={}", xls.display()));
        if self.save_once(api, c, xls, &format!("[Save(\"{}\", \"{fmt}\")]", xls.display()))? {
            self.compare.file_sec = t.elapsed().as_secs_f64();
            return Ok(Got { path: xls.into(), fmt: fmt.into(), enc: Enc::Cp932 });
        }
        let why = Some(c.shared.error()).filter(|e| !e.is_empty()).unwrap_or_else(|| "保存されなかった".into());
        Err(Error::extract(
            format!(
                "SymNavi が結果を保存できませんでした。SymNavi に結果を保存させるフォルダ（設定 → 参照先 → 詳細）が SymNavi から書けるか確かめてください。\
                 試した保存先: {}（{fmt}）: {why}",
                xls.display()
            ),
            "SYM-006",
        ))
    }

    /// SymNavi が「処理中」の小窓（問い合わせ・読み込み中）を出している間は保存を頼まない
    fn wait_busy_window(&self, c: &Ctx) {
        if !self.parts.desktop.available() {
            return;
        }
        let (t0, mut seen) = (Instant::now(), false);
        while (t0.elapsed().as_secs() as i64) < c.limit && !c.dead() {
            if !c.watcher.poll().iter().any(|w| c.watcher.is_symnavi(w) && w.title == BUSY_TITLE) {
                break;
            }
            seen = true;
            (c.report)(Some(0.2), &format!("SymNavi が問い合わせを実行しています（{} 秒）", t0.elapsed().as_secs()));
            nap(0.25);
        }
        if seen {
            line(format!("busy window closed sec={:.1}", t0.elapsed().as_secs_f64()));
        }
        nap(self.parts.timing.after_busy);
    }

    /// [Copy()] で SymNavi に問い合わせ表をクリップボードへ出させて読む。
    /// 利用者のコピーと重なったら使わない（通し番号と持ち主で確かめる）。読んだら利用者の文字を戻す
    fn copy_once(&mut self, api: &mut dyn Dde, c: &Ctx, xls: &Path) -> Result<Got> {
        let clip = &self.parts.clipboard;
        if !clip.available() {
            return Err(clip_err("クリップボードは Windows でのみ使えます"));
        }
        let user_text = clip.get_text();
        let seq0 = clip.sequence();
        (c.report)(Some(0.25), "SymNavi が結果をクリップボードに出しています");
        let retry = dde::Retry {
            name: "copy",
            timeout_ms: c.limit.max(1) as u32 * 1000,
            limit_sec: self.cfg.startup_wait_sec as f64,
            cancel: &|| c.dead() || c.shared.has_error(),
            on_retry: &mut |_, _| {},
        };
        let got = dde::execute_with_retry(api, "[Copy()]", retry, &line);
        let mut seq1 = seq0;
        let read = (|| {
            if c.shared.has_error() {
                return Err(clip_err(format!("SymNavi がエラーを表示しました:「{}」（コピー）", c.shared.error())));
            }
            if !got.ok {
                return Err(clip_err(format!("SymNavi がコピーの命令を処理しませんでした（{}）", dde::err_name(got.err))));
            }
            let t0 = Instant::now();
            while clip.sequence() == seq0 && t0.elapsed() < Duration::from_secs(5) {
                api.pump(0.1);
            }
            seq1 = clip.sequence();
            if seq1 == seq0 {
                return Err(clip_err("SymNavi がクリップボードに何も出しませんでした"));
            }
            let owner = clip.owner_pid();
            if owner != 0 && c.proc.as_ref().is_some_and(|p| p.pid() != owner) {
                return Err(clip_err("クリップボードが SymNavi 以外のアプリに書き換えられました（利用者のコピーと重なった可能性）"));
            }
            let t = clip.read_table()?;
            if clip.sequence() != seq1 {
                return Err(clip_err("読んでいる間にクリップボードが書き換えられました"));
            }
            line(format!("copy ok formats={} using={} bytes={}", t.names.join(","), t.format, t.data.len()));
            Ok(t)
        })();
        // SymNavi の表を置いたままにせず、利用者が入れていた文字を戻す。利用者がその後に別の物をコピーしていたら触らない
        if seq1 != seq0 && clip.sequence() == seq1 {
            clip.put_text(user_text.as_deref());
        }
        let t = read?;
        self.mark("コピー（クリップボード）");
        let (ext, fmt, enc) = if t.format == "CF_UNICODETEXT" { ("txt", "TXT", Enc::Utf8) } else { ("csv", "CSV", Enc::Cp932) };
        let path = xls.with_file_name(format!("{}_clip.{ext}", stem_of(xls)));
        std::fs::write(&path, &t.data).on(&path)?;
        Ok(Got { path, fmt: fmt.into(), enc })
    }

    /// [Save] を送り、ファイルができて大きさが落ち着いたら true。SymNavi がエラーの小窓を出したら false
    fn save_once(&mut self, api: &mut dyn Dde, c: &Ctx, path: &Path, command: &str) -> Result<bool> {
        let (ts, limit) = (Instant::now(), c.limit);
        let frac = |sec: i64| Some(0.22 + 0.30 * ratio(sec as f64, limit));
        let done = AtomicBool::new(false);
        let got = std::thread::scope(|s| {
            s.spawn(|| {
                let mut next = 1;
                while !done.load(SeqCst) {
                    if ts.elapsed().as_secs() >= next {
                        let sec = ts.elapsed().as_secs() as i64;
                        (c.report)(frac(sec), &c.shared.wait_text(sec, limit, "SymNavi が結果を保存しています"));
                        next = sec as u64 + 1;
                    }
                    nap(0.02);
                }
            });
            // 小窓（エラー）が出たら送り直さない。断られても同じ小窓が積み上がるだけなので
            let retry = dde::Retry {
                name: "save",
                timeout_ms: SAVE_ACK_SEC * 1000,
                limit_sec: self.cfg.startup_wait_sec as f64,
                cancel: &|| c.dead() || c.shared.has_error(),
                on_retry: &mut |_, _| {},
            };
            let got = dde::execute_with_retry(api, command, retry, &line);
            done.store(true, SeqCst);
            got
        });
        self.mark("保存の指示");
        // 小窓は少し遅れて出ることがあるので、ファイルを待つ間も見る
        let (poll, stable, grace) = (self.parts.timing.file_poll, self.parts.timing.stable, self.parts.timing.not_accepted);
        let need = if got.ok { poll } else { stable };
        let (mut last, mut since) = (None, Instant::now());
        let (mut last_echo, mut last_sec) = (-5, -1);
        loop {
            if c.shared.has_error() {
                line(format!("save failed by dialog: {}", c.shared.error().chars().take(120).collect::<String>()));
                return Ok(false);
            }
            let size = std::fs::metadata(path).ok().map(|m| m.len());
            if size != last {
                (last, since) = (size, Instant::now());
            }
            let took = ts.elapsed().as_secs_f64();
            // 大きさが落ち着いていて、SymNavi がファイルを閉じている（Windows では書き込み中は開けない）
            if let Some(n) = size.filter(|n| *n > 0) {
                if since.elapsed().as_secs_f64() >= need && sys::file_released(path) {
                    line(format!("output ok via=file sec={took:.1}: {} ({n} bytes)", path.display()));
                    self.mark("保存の確認");
                    return Ok(true);
                }
            }
            let sec = took as i64;
            if !got.ok && got.err != dde::EXECACKTIMEOUT && took >= grace && size.is_none() {
                // 命令自体が断られ、ファイルも小窓も無い
                line(format!("save not accepted error={}", dde::err_name(got.err)));
                let mut d = c.shared.dialog.lock().unwrap();
                if d.error.is_empty() {
                    d.error = format!("保存の命令が処理されませんでした（{}）", dde::err_name(got.err));
                }
                return Ok(false);
            }
            if sec - last_echo >= 5 {
                line(format!("wait sec={sec} limit={limit} file={}", size.map(|n| n.to_string()).unwrap_or_else(|| "-1".into())));
                last_echo = sec;
            }
            if sec != last_sec {
                (c.report)(frac(sec), &c.shared.wait_text(sec, limit, "SymNavi の結果を待っています"));
                last_sec = sec;
            }
            if sec > limit || c.dead() {
                line(format!("output missing after {sec}s: {}", path.display()));
                if c.dead() {
                    return Err(Error::extract("SymNavi が終了しました（中断された可能性）", "SYM-099"));
                }
                return Err(Error::extract(
                    format!(
                        "SymNavi の結果が {limit} 秒たっても届きませんでした。保存先ファイルができていません。\
                         SymNavi の画面（タスクバー）に確認やエラーが出ていないか見てください。\
                         時間のかかる RNE なら、設定 → 参照先 → 詳細 の「保存完了待ち秒数」を増やしてください。"
                    ),
                    "SYM-004",
                ));
            }
            api.pump(poll);
        }
    }

    // ---------- Excel 経由（旧 VBA と同じ方式） ----------

    /// symnavi_dde.vbs が見えない Excel を作り、Excel の DDEExecute で命令を送る
    fn dde_via_excel(&self, c: &Ctx, xls: &Path) -> Result<()> {
        let mut excel = 0;
        let r = self.run_dde_vbs(c, xls, &mut excel);
        // cscript を止めると Excel だけ残るため、ツールが作った Excel が残っていれば終了させる
        procs::close_excel(excel);
        r.map_err(|e| {
            let m = e.message.clone();
            let (text, code) = if m.contains("rc=6") {
                (
                    format!(
                        "SymNavi の結果が {} 秒たっても届きませんでした（{}）。保存先ファイルも、Excel のブックもできていません。\
                         SymNavi の画面（タスクバー）に確認やエラーが出ていないか見てください。\
                         時間のかかる RNE なら、設定 → 参照先 → 詳細 の「保存完了待ち秒数」を増やしてください。",
                        self.cfg.dde_timeout_sec, name_of(c.rne)
                    ),
                    "SYM-004",
                )
            } else if m.contains("rc=4") {
                (
                    format!(
                        "SymNavi に接続できませんでした（{} 秒）。SymNavi.exe の場所、ログイン ID / パスワード、サーバー名を確認してください。",
                        self.cfg.startup_wait_sec
                    ),
                    "SYM-002",
                )
            } else if m.contains("rc=5") {
                (format!("SymNavi が RNE を開けませんでした: {}。{}", c.rne.display(), last(&m, 200)), "SYM-003")
            } else {
                return e;
            };
            Error::extract(text, code).caused_by(e)
        })
    }

    /// symnavi_dde.vbs を動かし、その出力を画面に出す日本語と % に写す
    fn run_dde_vbs(&self, c: &Ctx, xls: &Path, excel: &mut u32) -> Result<()> {
        (c.report)(Some(0.05), "SymNavi に接続しています（ログイン待ち）");
        let s = &self.cfg;
        let args = [
            s.dde_app.clone(), s.dde_topic.clone(), c.rne.display().to_string(), xls.display().to_string(),
            s.startup_wait_sec.to_string(), s.dde_timeout_sec.to_string(), s.sheet_name.clone(),
        ];
        self.parts.vbs.run("symnavi_dde.vbs", &args, &mut |l| {
            if c.shared.has_error() {
                // SymNavi がエラーの小窓を出した（ツールが記録して OK 済み）。待ち続けても結果は来ない
                return Err(Error::extract(format!("SymNavi がエラーを表示しました:「{}」（Excel 経由）", c.shared.error()), "SYM-006"));
            }
            let kv = |k: &str| l.split_whitespace().find_map(|p| p.split_once('=').filter(|x| x.0 == k).map(|x| x.1));
            let num = |k: &str| kv(k).and_then(|v| v.parse::<i64>().ok());
            let (frac, text) = if l.starts_with("excel hwnd=") {
                let pid = winapi::pid(num("hwnd").unwrap_or(0) as usize);
                if pid != 0 {
                    *excel = pid;
                    procs::own_excel(pid);
                    log::info!(target: LOG, "ツールが使う Excel: pid={pid}（終わったら必ず閉じる）");
                }
                return Ok(());
            } else if l.starts_with("connect wait") {
                (Some(0.05), format!("SymNavi のログインを待っています（{} 秒）", kv("sec").unwrap_or("?")))
            } else if l.starts_with("connect ok") {
                (Some(0.12), "SymNavi に接続しました".into())
            } else if l.starts_with("cmd open ok") {
                self.keep_minimized(&c.proc);
                (Some(0.18), format!("RNE を開きました: {}", name_of(c.rne)))
            } else if l.starts_with("cmd save") {
                (Some(0.22), "SymNavi が問い合わせを実行しています（結果を待っています）".into())
            } else if l.starts_with("wait ") {
                let (sec, limit) = (num("sec").unwrap_or(0), num("limit").unwrap_or(1).max(1));
                (Some(0.22 + 0.30 * ratio(sec as f64, limit)), c.shared.wait_text(sec, limit, "SymNavi の結果を待っています"))
            } else if l.starts_with("found workbook") {
                (Some(0.55), "SymNavi の結果を Excel から受け取りました".into())
            } else if l.starts_with("output ok") {
                (Some(0.58), "SymNavi の結果を受け取りました".into())
            } else {
                (None, l.to_string()) // % は変えず文言だけ
            };
            (c.report)(frac, &text);
            Ok(())
        })
    }

    // ---------- 読み取り ----------

    /// 指定した形式ではなく、ファイルの中身で読み方を決める（SymNavi は TXT を指定しても xls で保存することがある）
    fn read_result(&self, got: &Got, tsv: &Path, report: &Progress) -> Result<()> {
        let size = std::fs::metadata(&got.path).on(&got.path)?.len();
        let sheet = &self.cfg.sheet_name;
        if !xls_reader::is_xls(&got.path) {
            report(Some(0.7), &format!("SymNavi の結果（テキスト）を読み込んでいます ({} bytes)", commau(size as usize)));
            let (rows, cols) = text_to_tsv(&got.path, tsv, got.fmt == "CSV", got.enc)?;
            log::info!(target: LOG, "テキストから TSV へ: {rows} 行 × {cols} 列");
            return Ok(());
        }
        report(Some(0.7), &format!("SymNavi の結果（Excel 97-2003）を読み込んでいます ({} bytes)", commau(size as usize)));
        let mut r = xls_reader::xls_to_tsv(&got.path, tsv, sheet);
        if let Err(first) = r.as_ref().map_err(|e| (e.kind == Kind::XlsFormat).then_some(e)) {
            if let Some(first) = first {
                // 書き終わりの直前に読んだ可能性。1 秒おいて 1 度だけ読み直す
                log::warn!(target: LOG, "xls を読めませんでした。1 秒おいて読み直します: {first}");
                nap(self.parts.timing.reread);
                r = xls_reader::xls_to_tsv(&got.path, tsv, sheet);
            }
        }
        match r {
            Ok((rows, cols, name)) => {
                log::info!(target: LOG, "xls（シート {name}）から TSV へ: {rows} 行 × {cols} 列（ツールで読込。ACE は使わない）");
                if name != *sheet {
                    log::warn!(target: LOG, "シート「{sheet}」が無いため、シート「{name}」を読みました");
                }
                Ok(())
            }
            Err(e) if e.kind != Kind::XlsFormat => Err(e),
            Err(e) if !cfg!(windows) => Err(Error::extract(format!("SymNavi の結果（xls）を読めません: {e}"), "XLS-001").caused_by(e)),
            Err(e) => {
                // 予備: ACE（cscript + xls_to_tsv.vbs）で xls を読む
                log::warn!(target: LOG, "ツールで xls を読めないため、ACE（xls_to_tsv.vbs）で読みます: {e}");
                let args = [got.path.display().to_string(), sheet.clone(), tsv.display().to_string()];
                self.parts.vbs.run("xls_to_tsv.vbs", &args, &mut |l| {
                    if let Some(n) = l.strip_prefix("progress rows=").and_then(|n| n.trim().parse::<usize>().ok()) {
                        report(Some((0.6 + 0.35 * ratio(n as f64, 20000)).min(0.95)), &format!("xls を読み込み中 {} 行", commau(n)));
                    }
                    Ok(())
                })
            }
        }
    }

    /// 「比べる」: ファイル（xls）で受け取った表と、クリップボード・CSV 保存で受け取った表の時間と中身の違いを記録する
    fn log_compare(&mut self, tag: &str, main_tsv: &Path) -> Result<()> {
        let cmp = std::mem::take(&mut self.compare);
        let (cols, rows) = read_tsv(main_tsv)?;
        let mut parts = vec![format!("ファイル（xls）{:.1} 秒・{} 行 × {} 列", cmp.file_sec, commau(rows.len()), cols.len())];
        for (key, label, tried) in [("clipboard", "クリップボード", cmp.clipboard), ("csv", "CSV で保存", cmp.csv)] {
            let Some((got, sec)) = tried else { continue };
            let got = match got {
                Ok(g) => g,
                Err(why) => {
                    parts.push(format!("{label} {sec:.1} 秒・受け取れず（{why}）"));
                    continue;
                }
            };
            let alt = main_tsv.with_file_name(format!("{}_{key}.tsv", stem_of(main_tsv)));
            let read = (|| {
                let kind = if got.fmt == "BIFF" {
                    xls_reader::xls_to_tsv(&got.path, &alt, &self.cfg.sheet_name)?;
                    "中身は xls（形式の指定は効かない）".to_string()
                } else {
                    text_to_tsv(&got.path, &alt, got.fmt == "CSV", got.enc)?;
                    format!("中身は {}", got.fmt)
                };
                read_tsv(&alt).map(|t| (kind, t))
            })();
            parts.push(match read {
                Err(e) => format!("{label} {sec:.1} 秒・読めず（{e}）"),
                Ok((kind, (c2, r2))) => {
                    let short = |s: &str| s.chars().take(30).collect::<String>();
                    let (mut diffs, mut examples) = (0, Vec::new());
                    for (i, (a, b)) in rows.iter().zip(&r2).enumerate() {
                        for (j, (x, y)) in a.iter().zip(b).enumerate().filter(|(_, (x, y))| x != y) {
                            diffs += 1;
                            if examples.len() < 4 {
                                examples.push(format!("「{}」{} 行目 xls「{}」/ {label}「{}」", cols[j], i + 2, short(x), short(y)));
                            }
                        }
                    }
                    let head = if c2 == cols { "列名同じ".into() } else { format!("列名ちがう（{label}: {}…）", c2.iter().take(5).cloned().collect::<Vec<_>>().join(", ")) };
                    let ex = if examples.is_empty() { String::new() } else { format!("（例: {}）", examples.join(" / ")) };
                    format!("{label} {sec:.1} 秒・{} 行 × {} 列・{kind}・{head}・値のちがい {} 個{ex}", commau(r2.len()), c2.len(), commau(diffs))
                }
            });
            remove(&got.path);
            remove(&alt);
        }
        log::warn!(target: LOG, "比べる {tag}: {}", parts.join(" ／ "));
        Ok(())
    }

    /// 起動済みの SymNavi で 1 本分: 開く → 保存 → 閉じる（文書だけ）→ 読む
    fn extract_once(&mut self, sess: &mut Session, rne: &Path, tag: &str, save_dir: &Path, tsv: &Path, report: &Progress) -> Result<PathBuf> {
        let short: String = tag.chars().take(8).collect(); // 短い名前（旧 VBA の Temp.xls のように）
        let out_for = |fmt: &str| {
            let ext = match fmt {
                "CSV" => "csv",
                "BIFF" => "xls",
                _ => "txt",
            };
            let p = save_dir.join(format!("{short}.{ext}"));
            remove(&p);
            p
        };
        self.compare = Compare::default();
        let (shared, watcher) = (sess.shared.clone(), sess.watcher.clone());
        shared.reset(Some(report.clone()));
        let c = Ctx { rne, report, shared: &shared, proc: sess.proc.clone(), watcher: &watcher, limit: self.cfg.dde_timeout_sec };

        // 保存形式。Excel 経由は旧 VBA と同じ BIFF。直接は設定（既定 BIFF）
        let use_excel = self.cfg.dde_client == "excel" || self.use_excel;
        let fmt = if use_excel { "BIFF".into() } else { Some(self.cfg.save_format.to_uppercase()).filter(|f| !f.is_empty()).unwrap_or_else(|| "TXT".into()) };
        let mut got = Got { path: out_for(&fmt), fmt, enc: Enc::Cp932 };
        let result = (|| {
            if use_excel {
                self.dde_via_excel(&c, &got.path)?;
                self.mark("SymNavi（Excel 経由）");
            } else {
                match self.dde_direct(sess, &c, &got.path, &got.fmt) {
                    Ok(g) => got = g,
                    Err(e) if e.code == "SYM-006" && self.cfg.excel_fallback => {
                        // 直接では SymNavi が保存できなかった。旧 VBA と同じ方式（Excel 経由・Excel 97-2003）でやり直す。
                        // 以降の RNE も、この実行の間は最初から Excel 経由にする（小窓を何度も出させない）
                        log::warn!(target: LOG, "直接の方式では SymNavi が保存できなかったため、旧 VBA と同じ Excel 経由に切り替えます: {e}");
                        report(Some(0.2), "旧 VBA と同じ方式（Excel 経由）でやり直しています");
                        self.use_excel = true;
                        sess.api = None; // 直接の会話は以後使わない
                        got = Got { path: out_for("BIFF"), fmt: "BIFF".into(), enc: Enc::Cp932 };
                        shared.clear();
                        self.dde_via_excel(&c, &got.path)?;
                    }
                    Err(e) => return Err(e),
                }
            }
            let size = std::fs::metadata(&got.path).map(|m| m.len()).unwrap_or(0);
            if size == 0 {
                return Err(Error::extract(format!("SymNavi の保存結果がありません: {}", got.path.display()), "SYM-004"));
            }
            log::info!(target: LOG, "SymNavi の保存結果: {} ({size} bytes, 形式 {})", got.path.display(), got.fmt);
            self.read_result(&got, tsv, report)?;
            self.mark("読込（TSV へ）");
            let parts: Vec<String> = self.marks.windows(2).map(|w| format!("{} {:.1} 秒", w[1].0, (w[1].1 - w[0].1).as_secs_f64())).collect();
            log::info!(target: LOG, "抽出の内訳 {tag}: {} / 合計 {:.1} 秒", parts.join(" / "), self.total());
            if let Some(job) = self.api_jobs.remove(tag) {
                self.log_api_compare(tag, &job, tsv);
            }
            if self.compare.clipboard.is_some() || self.compare.csv.is_some() {
                self.log_compare(tag, tsv)?;
            }
            report(Some(1.0), "抽出完了");
            if !tsv.exists() {
                return Err(Error::extract(format!("TSV が作られませんでした: {}", tsv.display()), if got.fmt == "BIFF" { "XLS-001" } else { "TSV-001" }));
            }
            Ok(tsv.to_path_buf())
        })();
        if result.is_ok() {
            remove(&got.path);
        } else if got.path.exists() {
            log::warn!(target: LOG, "失敗したため SymNavi の保存結果を残します（調査用）: {}", got.path.display());
        }
        result
    }

    fn log_api_compare(&self, tag: &str, job: &Value, tsv: &Path) {
        let r = naviapi::compare_text(tag, job, tsv, self.total()).and_then(|t| {
            log::warn!(target: LOG, "{t}");
            if truthy(job.get("layout")) {
                log::warn!(target: LOG, "{}", naviapi::layout_text(tag, job, &read_tsv(tsv)?.0));
            }
            Ok(())
        });
        if let Err(e) = r {
            log::warn!(target: LOG, "拡張 API と比べられませんでした: {e}");
        }
        remove(Path::new(job["out"].as_str().unwrap_or("")));
    }
}

fn name_of(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn stem_of(p: &Path) -> String {
    p.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

impl Extractor for SymNaviExtractor {
    fn extract(&mut self, rne: &Path, tag: &str, work: &Path, progress: Progress) -> Result<PathBuf> {
        if !rne.exists() {
            return Err(Error::extract(format!("RNE ファイルがありません: {}", rne.display()), "RNE-001"));
        }
        if let Some((tsv, rows, cols, job)) = self.api_tsv.remove(tag) {
            log::info!(target: LOG, "抽出の内訳 {tag}: 拡張 API（画面なし） {} / 合計 {} 秒（{rows} 行 × {cols} 列）", naviapi::steps_text(&job), naviapi::total_sec(&job));
            progress(Some(1.0), &format!("拡張 API で取り出しました（{} 行 × {cols} 列）", commau(rows)));
            return Ok(tsv);
        }
        if let Some(why) = self.api_failed.remove(tag) {
            log::warn!(target: LOG, "{tag}: 拡張 API で取り出せなかったため、SymNavi の画面で取り出します（{why}）");
        }
        std::fs::create_dir_all(work).on(work)?;
        // SymNavi に保存させるフォルダ（既定は <データの場所>\work）。実機で、%LOCALAPPDATA% の中は SymNavi から見えないことがあった。
        // 旧 VBA もブックの隣に保存していた。展開されていない書き方（{DATA} など）のままなら作業フォルダを使う
        let save_dir = match self.cfg.save_dir.as_str() {
            d if !d.is_empty() && !d.contains('{') => PathBuf::from(d),
            _ => work.to_path_buf(),
        };
        std::fs::create_dir_all(&save_dir).on(&save_dir)?;
        // TSV も同じフォルダに置く（Excel 経由のとき cscript が書く）
        let tsv = save_dir.join(format!("{tag}_{}_{}.tsv", stamp_now(), std::process::id()));
        self.marks = vec![("開始".into(), Instant::now())];
        for retried in [false, true] {
            let mut sess = self.session(&progress)?;
            let reused = sess.uses > 0;
            sess.uses += 1;
            let r = self.extract_once(&mut sess, rne, tag, &save_dir, &tsv, &progress);
            let alive = !sess.dead();
            let again = matches!(&r, Err(e) if reused && !retried && alive && matches!(e.code.as_str(), "SYM-002" | "SYM-003"));
            if again {
                // 続けて使った SymNavi が命令を受け付けない（前の RNE の小窓が残っている等）。
                // 起動し直してこの RNE をやり直す。この実行の残りは RNE ごとに起動する
                log::warn!(
                    target: LOG,
                    "続けて使った SymNavi が命令を受け付けませんでした。SymNavi を起動し直してやり直します（この実行の残りの RNE は 1 本ごとに起動します）: {}",
                    r.as_ref().unwrap_err()
                );
                progress(Some(0.02), "SymNavi が応答しないため、起動し直してやり直しています");
                self.reuse_broken = true;
                self.close(sess);
                continue;
            }
            let keep = match &r {
                Ok(_) => true,
                Err(e) => alive && KEEP_SESSION_CODES.contains(&e.code.as_str()),
            };
            sess.shared.reset(None);
            if keep && self.cfg.reuse_session && !self.reuse_broken {
                self.sess = Some(sess);
            } else {
                self.close(sess);
            }
            return r;
        }
        unreachable!()
    }

    fn close_session(&mut self) {
        if let Some(s) = self.sess.take() {
            self.close(s);
        }
    }

    /// 受け取り方「拡張 API」: SymNavi の画面を起動する前に、全 RNE を拡張 API で実行する（「比べる」なら時間を測るだけ）。
    /// 失敗しても今の方式の取り出しは続ける
    fn before_run(&mut self, items: &[(String, PathBuf)], work: &Path) {
        let compare = match self.cfg.receive.as_str() {
            "api" => false,
            "api_compare" => true,
            _ => return,
        };
        let stamp = stamp_now();
        let jobs: Vec<naviapi::Job> = items
            .iter()
            .filter(|(_, p)| p.exists())
            .map(|(tag, p)| naviapi::Job { tag: tag.clone(), rne: p.clone(), out: work.join(format!("{tag}_api_{stamp}.txt")) })
            .collect();
        if jobs.is_empty() {
            return;
        }
        let res = std::fs::create_dir_all(work).on(work).and_then(|()| {
            (self.parts.probe)(&naviapi::Probe {
                symnavi_exe: &self.cfg.exe,
                server: &self.cfg.server,
                cred: &self.cred,
                jobs: &jobs,
                work,
                scripts: &self.scripts,
                limit: Duration::from_secs(API_TIMEOUT_SEC),
            })
        });
        let res = match res {
            Ok(r) => r,
            Err(e) => {
                log::warn!(target: LOG, "拡張 API で{}ませんでした（今の方式で続けます）: {e}", if compare { "測れ" } else { "取り出せ" });
                self.api_failed.extend(jobs.into_iter().map(|j| (j.tag, e.to_string())));
                return;
            }
        };
        let show = |v: Option<&Value>| v.map(py_str).unwrap_or_else(|| "None".into());
        let or = |v: Option<&Value>, d: &str| v.filter(|v| truthy(Some(v))).map(py_str).unwrap_or_else(|| d.into());
        let login = res.get("steps").and_then(Value::as_array).and_then(|a| a.iter().find(|s| s["name"] == "login")).cloned().unwrap_or(Value::Null);
        let failed = truthy(res.get("error"));
        log::log!(
            target: LOG,
            if compare || failed { log::Level::Warn } else { log::Level::Info },
            "拡張 API の{}: 全体 {} 秒、ログイン {} 秒（rc={} {}）、データベース接続 {}、PowerShell {}・{} bit・{}{}",
            if compare { "測定" } else { "取り出し" }, show(res.get("seconds")), show(login.get("sec")), show(login.get("rc")), or(login.get("err"), ""),
            or(res.get("connect"), "-"), show(res.get("ps_version")), res.get("ptr_size").and_then(Value::as_i64).unwrap_or(0) * 8,
            show(res.get("language_mode")), if failed { format!("、エラー: {}", show(res.get("error"))) } else { String::new() }
        );
        for j in jobs {
            let Some(mut job) = res.get("jobs").and_then(|x| x.get(&j.tag)).filter(|x| truthy(Some(x))).cloned() else {
                self.api_failed.insert(j.tag, "拡張 API の結果がありません".into());
                continue;
            };
            job["out"] = Value::from(j.out.to_string_lossy());
            if compare {
                self.api_jobs.insert(j.tag, job);
                continue;
            }
            // 拡張 API で取り出す: 列名を付け、数の書き方を xls と同じにした TSV にする。だめならこの RNE は今の方式で
            let tsv = work.join(format!("{}_{stamp}_api.tsv", j.tag));
            match naviapi::build_tsv(&job, &tsv) {
                Ok((rows, cols)) => {
                    self.api_tsv.insert(j.tag, (tsv, rows, cols, job));
                }
                Err(e) => {
                    log::warn!(target: LOG, "{}: 拡張 API の結果を使えません（今の方式で取り出します）: {e}", j.tag);
                    self.api_failed.insert(j.tag, e.to_string());
                }
            }
            remove(&j.out);
        }
    }

    fn receive(&self) -> &str {
        &self.cfg.receive
    }

    fn owns_tsv(&self) -> bool {
        true
    }
}

impl Drop for SymNaviExtractor {
    fn drop(&mut self) {
        self.close_session();
    }
}

#[cfg(test)]
#[path = "symnavi_tests.rs"]
mod tests;
