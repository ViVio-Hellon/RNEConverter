//! 別に起こした exe の側（--status / --stop / ランチャーからの 2 つ目の起動）。
//! 動いている側は core の `web::App`（`watch_control`）。

use std::time::{Duration, Instant};

use rneconverter_core::locking::{clear_share_of, pid_of, read_lock, same_process};
use rneconverter_core::paths::AppPaths;
use rneconverter_core::{config, control, instance, sys};
use serde_json::{json, Value};

use crate::browser::{probe, request_shutdown, wait_until};

const LOG: &str = "rneconverter.web";

/// いま動いているもの
#[derive(Debug, Clone)]
pub struct Seen {
    /// stopped / starting / ready / busy
    pub state: String,
    /// browser / desktop
    pub mode: Option<String>,
    pub pid: Option<u32>,
    pub url: String,
    /// 処理中・未保存のわけ
    pub why: String,
    /// 画面の無い実行（--run / --ui / --only）の pid
    pub run: Option<u32>,
    pub info: Value,
}

/// 画面の無い実行が動いていれば、その pid（app.lock の持ち主が、画面を持つ版でないとき）
fn running_alone(p: &AppPaths, holder: Option<u32>) -> Option<u32> {
    read_lock(&p.runtime.join("app.lock")).filter(same_process).map(|v| pid_of(&v)).filter(|pid| Some(*pid) != holder)
}

pub fn seen(p: &AppPaths) -> Seen {
    // 印が無くても画面のロックの持ち主が生きていれば、ブラウザ版が動いている（印を書かない、もっと前の版）
    let older = || read_lock(&p.runtime.join("web.lock")).filter(same_process).map(|mut v| {
        v["kind"] = json!("browser");
        v
    });
    let Some(info) = instance::holder(&p.runtime).or_else(older) else {
        return Seen { state: "stopped".into(), mode: None, pid: None, url: String::new(), why: String::new(), run: running_alone(p, None), info: Value::Null };
    };
    let text = |k: &str| info[k].as_str().unwrap_or("").to_string();
    let (pid, mode) = (pid_of(&info), text("kind"));
    let (mut state, mut url) = (text("state"), text("url"));
    if state.is_empty() {
        // 状態を書かない前の版（1.0.0）が動いている
        state = "ready".into();
        if mode == "browser" {
            url = read_lock(&p.runtime.join("server.json")).and_then(|v| v["url"].as_str().map(str::to_string)).unwrap_or_default();
            if probe(&url, &p.app_id, Duration::from_secs(2)).is_none() {
                state = "starting".into();
            }
        }
    }
    Seen { state, pid: Some(pid), url, why: text("why"), run: running_alone(p, Some(pid)), mode: Some(mode), info }
}

/// 準備ができる（か、止まる）まで待つ
pub fn wait_ready(p: &AppPaths, limit: Duration) -> Seen {
    let t0 = Instant::now();
    loop {
        let s = seen(p);
        if s.state != "starting" || t0.elapsed() >= limit {
            return s;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub const RUNNING_ALONE: &str = "すぐ実行が動いています";

/// --status。（標準出力の 1 行, 終了コード）
pub fn status(p: &AppPaths, text: bool) -> (String, i32) {
    let mut s = seen(p);
    let browser = s.mode.as_deref() == Some("browser");
    let label = if browser { "ブラウザ版" } else { "デスクトップ版" };
    let mut hung = false;
    if browser && s.state != "starting" && probe(&s.url, &p.app_id, Duration::from_secs(3)).is_none() {
        // 印はあるのに答えない。使えるとは言わない
        hung = true;
        s.state = "starting".into();
    }
    if s.run.is_some() && s.state == "ready" {
        s.state = "busy".into();
    }
    let why = if s.run.is_some() { RUNNING_ALONE } else { &s.why };
    let mut m = match s.state.as_str() {
        "ready" | "busy" if browser => format!("{label}が使えます({})", s.url),
        "ready" | "busy" => format!("{label}が使えます"),
        "starting" if hung => format!("{label}が応答しません"),
        "starting" => format!("{label}の準備中です"),
        _ => "動いていません".into(),
    };
    if !why.is_empty() {
        m = format!("{m}。{why}");
    }
    let code = match s.state.as_str() {
        "ready" | "busy" => 0,
        "starting" => 2,
        _ => 1,
    };
    (if text { m } else { control::status_line(&p.app_id, &s.state, s.mode.as_deref(), s.pid, &s.url, &m) }, code)
}

// ---------- ランチャーからの 2 つ目の起動（同じ版が動いている） ----------

/// 動いている方の ready（reused）を出して 0 で終わる。答えなければ、落とさずに error
pub fn reused(p: &AppPaths, mode: &str) -> i32 {
    let s = wait_ready(p, Duration::from_secs(30));
    let answers = || wait_until(Duration::from_secs(10), Duration::from_millis(300), || probe(&s.url, &p.app_id, Duration::from_secs(2)).is_some());
    match s.pid {
        Some(pid) if s.state != "starting" && (mode != "browser" || answers()) => {
            let extra = if mode == "browser" { json!({"url": s.url, "reused": true}) } else { json!({"reused": true}) };
            control::emit("ready", &p.app_id, mode, pid, extra);
            0
        }
        _ => {
            control::emit_error(&p.app_id, mode, "internal", "もう動いている RNE Converter が応答しません。ツールを停止してから、もう一度起動してください。");
            1
        }
    }
}

// ---------- --stop ----------

/// 待つ長さ（試験では短くする）
pub struct Limits {
    /// 準備ができるまで
    pub starting: Duration,
    /// 頼みへの答え（動いている側は、画面の答えを最大 5 秒待つ）
    pub reply: Duration,
    /// 「終わる」と答えてから、本当に終わるまで（実行の中断は最大 15 秒）
    pub gone: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { starting: Duration::from_secs(5), reply: Duration::from_secs(11), gone: Duration::from_secs(25) }
    }
}

const HOW_TO_FORCE: &str = "（中断してよければ、強制終了してください）";

/// --stop。（標準出力の 1 行, 終了コード）。
/// 0 = 止めた・もともと動いていない / 3 = 処理中・未保存（か分からない）ので止めなかった / 1 = 応答しない・時間内に終わらない・失敗。
/// force でなければ、処理を中断せず、プロセスも落とさない
pub fn stop(p: &AppPaths, force: bool, lim: &Limits) -> (String, i32) {
    let s = wait_ready(p, if force { Duration::from_secs(1) } else { lim.starting });
    if let Some(run) = s.run {
        if !force {
            return (format!("{RUNNING_ALONE}。終わってから止めてください{HOW_TO_FORCE}。"), 3);
        }
        if !stop_run(p, run, lim) {
            return ("すぐ実行を止められませんでした。".into(), 1);
        }
    }
    let Some(pid) = s.pid else {
        clean_leftovers(p);
        return if s.run.is_some() { ("すぐ実行を中断して止めました。".into(), 0) } else { ("動いていません。".into(), 0) };
    };
    let ended = || {
        if cfg!(test) && pid == std::process::id() {
            return instance::holder(&p.runtime).is_none(); // 試験では、動いている側も同じプロセスにいる
        }
        !same_process(&s.info)
    };
    let gone = |limit| wait_until(limit, Duration::from_millis(200), ended);
    let mut asked = true;
    if s.info["state"].is_null() {
        // 状態を書かない前の版（1.0.0）。前の版は頼まれると変換を中断するので、変換中なら頼まない
        if !force && read_lock(&p.runtime.join("app.lock")).is_some_and(|v| same_process(&v)) {
            return (format!("変換を実行中です。終わってから止めてください{HOW_TO_FORCE}。"), 3);
        }
        if s.mode.as_deref() == Some("browser") {
            match request_shutdown(&s.url, if force { r#"{"force": true}"# } else { "{}" }) {
                Some((409, _)) => return (format!("変換を実行中です。終わってから止めてください{HOW_TO_FORCE}。"), 3),
                Some((200, _)) => {}
                _ => asked = false,
            }
        } else {
            asked = instance::request_stop(&p.runtime, pid, "", true).is_ok();
        }
    } else {
        let id = format!("{}-{}", std::process::id(), rneconverter_core::pyfmt::now());
        control::clear_reply(&p.runtime);
        let mut answer = None;
        asked = instance::request_stop(&p.runtime, pid, &id, force).is_ok()
            && wait_until(lim.reply, Duration::from_millis(100), || {
                answer = control::take_reply(&p.runtime, &id);
                answer.is_some() || !same_process(&s.info)
            });
        if let Some((code, why)) = answer.filter(|a| a.0 != 0) {
            return (why, code);
        }
    }
    let label = if s.mode.as_deref() == Some("browser") { "ブラウザ版" } else { "デスクトップ版" };
    if asked && gone(lim.gone) {
        clean_leftovers(p);
        return (format!("{label}を終了しました。"), 0);
    }
    if !force {
        let what = if asked { "時間内に終わりません" } else { "応答しません" };
        return (format!("{label}が{what}。落とさずに残しています（終わらないときは、強制終了してください）。"), 1);
    }
    log::warn!(target: LOG, "{label}（pid={pid}）が終わらないため、強制終了します");
    if !same_process(&s.info) || kill(p, pid, || gone(Duration::from_secs(5))) {
        return (format!("{label}を強制終了しました。"), 0);
    }
    (format!("{label}を止められませんでした。"), 1)
}

/// プロセスと子を落とし、配布の途中だった書きかけを片付ける
fn kill(p: &AppPaths, pid: u32, gone: impl Fn() -> bool) -> bool {
    sys::kill_tree(pid);
    if !gone() {
        return false;
    }
    if let Ok(s) = config::load(p) {
        clear_share_of(s.output.save_dir.as_ref(), pid);
    }
    clean_leftovers(p);
    true
}

/// 画面の無い実行を止める。まず頼み（子の SymNavi なども片付く）、終わらなければ落とす
fn stop_run(p: &AppPaths, pid: u32, lim: &Limits) -> bool {
    let Some(info) = read_lock(&p.runtime.join("app.lock")).filter(|v| pid_of(v) == pid) else { return true };
    let gone = |limit| wait_until(limit, Duration::from_millis(200), || !same_process(&info));
    log::info!(target: LOG, "すぐ実行（pid={pid}）に中断を頼みます");
    (control::request_run_stop(&p.runtime, pid).is_ok() && gone(lim.gone)) || kill(p, pid, || gone(Duration::from_secs(5)))
}

/// 持ち主がもういない印（強制終了・PC の再起動の後）を片付ける。次は普通に起動できる
fn clean_leftovers(p: &AppPaths) {
    for f in ["web.lock", "app.lock", "instance.json"] {
        let f = p.runtime.join(f);
        if read_lock(&f).is_some_and(|v| !same_process(&v)) {
            let _ = std::fs::remove_file(&f);
        }
    }
    if !p.runtime.join("web.lock").exists() {
        let _ = std::fs::remove_file(p.runtime.join("server.json"));
    }
}

/// stop.bat から: 3 なら理由を見せて、強制終了するか訊く。**キーを押せない時は訊かない**
pub fn stop_asking(p: &AppPaths, force: bool) -> i32 {
    let (line, rc) = stop(p, force, &Limits::default());
    control::out_line(&line);
    if !sys::can_ask() {
        return rc;
    }
    let mut rc = rc;
    if rc == 3 && !force && yes(&ask("強制終了しますか (Y/N) [N]: ")) {
        let r = stop(p, true, &Limits::default());
        control::out_line(&r.0);
        rc = r.1;
    }
    ask("\nEnter キーを押すと閉じます。");
    rc
}

fn ask(text: &str) -> String {
    use std::io::Write;
    let mut o = std::io::stdout();
    let _ = o.write_all(text.as_bytes()).and_then(|()| o.flush());
    let mut s = String::new();
    let _ = std::io::stdin().read_line(&mut s);
    s
}

/// はっきり Y と答えたときだけ
fn yes(answer: &str) -> bool {
    matches!(answer.trim(), "y" | "Y" | "ｙ" | "Ｙ")
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod tests;
