//! 別に起こした exe の側（--status / --stop / ランチャーからの 2 つ目の起動）。
//! 動いている側は core の `web::App`（`watch_control`）。

use std::time::{Duration, Instant};

use rneconverter_core::control;
use rneconverter_core::instance;
use rneconverter_core::locking::{pid_of, read_lock, same_process};
use rneconverter_core::paths::AppPaths;
use serde_json::Value;

use crate::browser::probe;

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
    let Some(info) = instance::holder(&p.runtime) else {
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
