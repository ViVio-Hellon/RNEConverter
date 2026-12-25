//! SymNavi と Excel の画面（ウィンドウ）を見張る。Windows のみ。
//!
//! 目的は 2 つ:
//! - 後追い: 実行中に SymNavi / Excel が出した画面（ログイン・確認・エラーの小窓など）の題名をログに残す。
//! - 待ち合わせ: SymNavi の画面が出る（起動・ログインが進む）まで、命令を送るのを待つ。
//!
//! 見るのは SymNavi.exe と同じフォルダの exe と EXCEL.EXE の画面だけ（他のアプリの画面は記録しない）。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::sys;
use crate::winapi::{self, Hwnd};

const LOG: &str = "app.extract.winwatch";
/// Windows 標準の小窓（確認・エラー・入力）
pub const DIALOG_CLASS: &str = "#32770";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Win {
    pub hwnd: Hwnd,
    pub title: String,
    pub class: String,
    pub pid: u32,
    pub exe: String,
    pub iconic: bool,
    pub hidden: bool,
    pub minbox: bool,
    /// 小窓の中の文字（ラベルとボタン）
    pub labels: Vec<String>,
    pub buttons: Vec<String>,
}

fn base_name(p: &str) -> &str {
    p.rsplit(['\\', '/']).next().unwrap_or(p)
}

fn dir_name(p: &str) -> String {
    let p = p.replace('/', "\\").to_lowercase();
    p.rsplit_once('\\').map(|x| x.0.to_string()).unwrap_or_default()
}

impl Win {
    pub fn is_dialog(&self) -> bool {
        self.class == DIALOG_CLASS
    }
    pub fn is_excel(&self) -> bool {
        base_name(&self.exe).eq_ignore_ascii_case("excel.exe")
    }
    fn texts(&self) -> impl Iterator<Item = &String> {
        self.labels.iter().chain(&self.buttons)
    }
}

/// 画面を見る・触る窓口（試験では偽物に差し替える）
pub trait Desktop: Send + Sync {
    fn available(&self) -> bool;
    fn windows(&self) -> Vec<Win>;
    /// 小窓の中の、文字が label で始まるボタンを押す
    fn click(&self, dialog: Hwnd, label: &str) -> bool;
    /// その PID の本体の画面が出ていたら、前に出さずに最小化する。最小化した数を返す
    fn minimize(&self, pid: u32) -> usize;
    /// その PID の画面に「閉じる」を送る。送った数を返す
    fn close(&self, pid: u32) -> usize;
}

/// 本物の画面
pub struct RealDesktop;

/// 見えているトップレベルウィンドウの一覧。
/// 持ち主の画面が最小化されているために隠れている小窓も含める（hidden）。Windows は画面を最小化すると、
/// その画面が持つ小窓も隠す。SymNavi を最小化に戻しても「処理中」やエラーの小窓を見落とさないようにするため。
pub fn list_windows() -> Vec<Win> {
    let mut exes: HashMap<u32, String> = HashMap::new();
    winapi::top_windows()
        .into_iter()
        .filter_map(|h| {
            let class = winapi::class(h);
            let hidden = !winapi::visible(h);
            if hidden {
                let owner = winapi::owner(h);
                if class != DIALOG_CLASS || owner == 0 || !winapi::iconic(owner) {
                    return None;
                }
            }
            let pid = winapi::pid(h);
            let exe = exes.entry(pid).or_insert_with(|| winapi::exe_of(pid)).clone();
            Some(Win { hwnd: h, title: winapi::title(h), class, pid, exe, iconic: winapi::iconic(h), hidden, minbox: winapi::has_minimize_box(h), ..Win::default() })
        })
        .collect()
}

/// 小窓の部品（ラベル・ボタン）: (番号, ボタンか, 文字)。入力欄（Edit）はパスワードがあり得るので読まない
fn parts(dialog: Hwnd) -> Vec<(Hwnd, bool, String)> {
    winapi::child_windows(dialog)
        .into_iter()
        .filter_map(|h| {
            let class = winapi::class(h).to_lowercase();
            if class != "static" && class != "button" {
                return None;
            }
            let t = winapi::control_text(h)?.replace('&', "");
            Some((h, class == "button", t.split_whitespace().collect::<Vec<_>>().join(" ")))
        })
        .take(40)
        .collect()
}

impl Desktop for RealDesktop {
    fn available(&self) -> bool {
        cfg!(windows)
    }

    fn windows(&self) -> Vec<Win> {
        let mut all = list_windows();
        for w in all.iter_mut().filter(|w| w.is_dialog()) {
            for (_, button, t) in parts(w.hwnd).into_iter().filter(|p| !p.2.is_empty()) {
                let (list, max, len) = if button { (&mut w.buttons, 8, 40) } else { (&mut w.labels, 12, 200) };
                if list.len() < max {
                    list.push(t.chars().take(len).collect());
                }
            }
        }
        all
    }

    fn click(&self, dialog: Hwnd, label: &str) -> bool {
        parts(dialog).iter().find(|p| p.1 && p.2.starts_with(label)).is_some_and(|p| winapi::click(p.0))
    }

    /// SymNavi は RNE を開くたびに画面を元の大きさに戻して前に出すため（MFC の動き）
    fn minimize(&self, pid: u32) -> usize {
        let main: Vec<Win> = list_windows().into_iter().filter(|w| w.pid == pid && !w.is_dialog() && !w.hidden && !w.iconic && w.minbox).collect();
        main.iter().for_each(|w| winapi::minimize(w.hwnd));
        main.len()
    }

    fn close(&self, pid: u32) -> usize {
        post_close(pid)
    }
}

/// その PID の見えているトップレベル画面に「閉じる」を送る。送った数を返す。
/// 旧 VBA が Word の Tasks で SymNavi を閉じていたのと同じ「普通の閉じ方」
pub fn post_close(pid: u32) -> usize {
    if pid == 0 {
        return 0;
    }
    list_windows().iter().filter(|w| w.pid == pid && winapi::close(w.hwnd)).count()
}

fn excel_main_pids() -> HashSet<u32> {
    list_windows().iter().filter(|w| w.is_excel() && w.class == "XLMAIN").map(|w| w.pid).collect()
}

/// 画面のある Excel の数。EXCEL.EXE の数より少なければ、見えない Excel が残っている。Windows 以外は None
pub fn excel_with_window() -> Option<usize> {
    cfg!(windows).then(|| excel_main_pids().len())
}

/// 画面の無い（見えない）EXCEL.EXE の PID。以前の実行（Excel 経由）で残ったものなど
pub fn hidden_excel_pids() -> Vec<u32> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let seen = excel_main_pids();
    sys::processes().iter().filter(|p| p.name.eq_ignore_ascii_case("excel.exe") && !seen.contains(&p.pid)).map(|p| p.pid).collect()
}

/// 見えない Excel を終了させる（画面からの操作で、確認のあとに呼ぶ）
pub fn close_hidden_excel() -> Value {
    let (closed, failed): (Vec<u32>, Vec<u32>) = hidden_excel_pids().into_iter().partition(|p| sys::kill_pid(*p));
    if !closed.is_empty() || !failed.is_empty() {
        log::warn!(target: LOG, "見えない Excel を終了させました: 終了 {closed:?} / 失敗 {failed:?}");
    }
    json!({"closed": closed.len(), "failed": failed.len(), "pids": closed})
}

/// 伏せる文字（ID・パスワード）を隠す
pub fn mask_text(text: &str, mask: &[String]) -> String {
    mask.iter().filter(|m| m.chars().count() >= 2).fold(text.to_string(), |t, m| t.replace(m.as_str(), "<伏せ字>"))
}

fn describe(w: &Win, mask: &[String]) -> String {
    let title = if w.title.is_empty() { "（題名なし）" } else { &w.title };
    let exe = Some(base_name(&w.exe)).filter(|e| !e.is_empty()).unwrap_or("?");
    let mut t = format!(
        "{}「{title}」({exe} pid={} class={}{})",
        if w.is_dialog() { "小窓" } else { "画面" }, w.pid, w.class, if w.iconic { "、最小化" } else { "" }
    );
    let inside: Vec<String> = w.texts().map(|x| format!("「{x}」")).collect();
    if !inside.is_empty() {
        t += &format!(" 中身: {}", inside.join(" / "));
    }
    mask_text(&t, mask)
}

type OnDialog = Box<dyn Fn(&Win, &WindowWatcher) + Send + Sync>;

/// SymNavi / Excel の画面の出入りをログに書く。小窓が出たら on_dialog で知らせる
pub struct WindowWatcher {
    pub desktop: Arc<dyn Desktop>,
    pub mask: Vec<String>,
    sym_dir: String,
    on_dialog: OnDialog,
    seen: Mutex<BTreeMap<Hwnd, String>>,
    current: Mutex<Vec<Win>>,
    dismissed: Mutex<HashSet<Hwnd>>,
    stop: AtomicBool,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl WindowWatcher {
    pub fn new(symnavi_exe: &str, desktop: Arc<dyn Desktop>, mask: Vec<String>, on_dialog: OnDialog) -> Arc<Self> {
        Arc::new(WindowWatcher {
            desktop,
            mask,
            sym_dir: dir_name(symnavi_exe),
            on_dialog,
            seen: Mutex::default(),
            current: Mutex::default(),
            dismissed: Mutex::default(),
            stop: AtomicBool::new(false),
            thread: Mutex::new(None),
        })
    }

    pub fn is_symnavi(&self, w: &Win) -> bool {
        !self.sym_dir.is_empty() && !w.exe.is_empty() && dir_name(&w.exe) == self.sym_dir
    }

    /// SymNavi の「起動画面」（新規 / 開く / キャンセル と「次回の起動時にもこの画面を表示」）が出ていればキャンセルを押す。
    /// 出ている間は DDE の命令を NOTPROCESSED で断るため。キャンセルは「何もせずメイン画面に移る」ボタンで、
    /// データにも設定にも影響しない（ヘルプ「起動画面」）。押したら true（同じ画面には 1 度だけ）
    pub fn dismiss_start_screen(&self) -> bool {
        let now = self.current.lock().unwrap().clone();
        for w in now.iter().filter(|w| self.is_symnavi(w) && w.is_dialog() && w.texts().any(|t| t.contains("次回の起動時にもこの画面を表示"))) {
            if self.dismissed.lock().unwrap().insert(w.hwnd) && self.desktop.click(w.hwnd, "キャンセル") {
                log::warn!(target: LOG, "SymNavi の起動画面が出ていたため「キャンセル」を押しました（命令を受け付けない原因のため）。\
                    SymNavi のオプション → 画面タブ →「起動画面 表示する」をオフにすると出なくなります");
                return true;
            }
        }
        false
    }

    /// 1 回見る。変化をログに書き、今の対象画面を返す（見張りスレッドと処理側の両方から呼ばれる）
    pub fn poll(&self) -> Vec<Win> {
        let mut seen = self.seen.lock().unwrap();
        let now: Vec<Win> = self.desktop.windows().into_iter().filter(|w| self.is_symnavi(w) || w.is_excel()).collect();
        let cur: BTreeMap<Hwnd, String> = now.iter().map(|w| (w.hwnd, describe(w, &self.mask))).collect();
        *self.current.lock().unwrap() = now.clone();
        let mut dialogs = Vec::new();
        for w in &now {
            let text = &cur[&w.hwnd];
            let old = seen.get(&w.hwnd);
            if old != Some(text) {
                let who = if self.is_symnavi(w) { "SymNavi" } else { "Excel" };
                log::info!(target: LOG, "{who} の{}: {text}", if old.is_some() { "画面が変わりました" } else { "画面が出ました" });
                if w.is_dialog() {
                    dialogs.push(w);
                }
            }
        }
        for (_, text) in seen.iter().filter(|(h, _)| !cur.contains_key(h)) {
            log::info!(target: LOG, "画面が閉じました: {text}");
        }
        *seen = cur;
        for w in dialogs {
            (self.on_dialog)(w, self);
        }
        now
    }

    /// SymNavi の画面が出るまで待つ。出たら true、時間切れ・取りやめで false
    pub fn wait_symnavi(&self, limit: Duration, cancel: &dyn Fn() -> bool, tick: &dyn Fn(f64)) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < limit {
            if self.poll().iter().any(|w| self.is_symnavi(w)) {
                return true;
            }
            if cancel() {
                return false;
            }
            tick(t0.elapsed().as_secs_f64());
            std::thread::sleep(Duration::from_millis(500));
        }
        false
    }

    /// 1 秒ごとの見張りを始める
    pub fn start(self: &Arc<Self>) {
        if !self.desktop.available() {
            return;
        }
        let me = self.clone();
        let th = std::thread::Builder::new().name("win-watch".into()).spawn(move || {
            let mut next = Instant::now() + Duration::from_secs(1);
            while !me.stop.load(SeqCst) {
                std::thread::sleep(Duration::from_millis(100));
                if Instant::now() >= next {
                    me.poll();
                    next = Instant::now() + Duration::from_secs(1);
                }
            }
        });
        *self.thread.lock().unwrap() = th.ok();
    }

    pub fn stop(&self) {
        self.stop.store(true, SeqCst);
        if let Some(t) = self.thread.lock().unwrap().take() {
            let _ = t.join();
        }
        self.poll(); // 最後の状態を残す
    }
}
