//! ブラウザ版（Axum。127.0.0.1 だけで待ち受ける）。
//!
//! 【多重起動】  web.lock を取れたプロセスだけがサーバーになる。2 つ目の起動は、動いているサーバーの /api/health で
//!              アプリ ID を確かめてから、その画面をブラウザで開いて終わる（新しいサーバーは立てない）。
//! 【入れ替え】  動いている画面が古い版（Python 版も含む）なら、終了させて新しい版で起動し直す。
//!              変換中・未保存なら入れ替えない。ランチャーからの起動では入れ替えず、動いている方を使う（連携契約 v1 §3）。
//! 【後片付け】  応答しない前回の画面（変換中でないもの）や、強制終了で残った記録は、次の起動か stop.bat で片付ける。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use rneconverter_core::control::{self, emit_error};
use rneconverter_core::instance::{self, InstanceLock};
use rneconverter_core::locking::{local_lock, pid_of, read_lock, same_process, Held};
use rneconverter_core::paths::AppPaths;
use rneconverter_core::pyfmt::{dumps, now};
use rneconverter_core::web::{self, reply, server_config, App, Mode, Request, Response, MAX_BODY, WATCH_SEC};
use rneconverter_core::{buildinfo, sys};
use serde_json::{json, Value};

const LOG: &str = "rneconverter.web";

type Slot = Arc<Mutex<Option<Arc<App>>>>;

#[derive(Default, Clone)]
pub struct Opts {
    /// None なら設定（server.open_browser）に従う
    pub open_browser: Option<bool>,
    pub port: Option<u16>,
    pub build: Option<String>,
    /// 起動したら App を渡す（試験用）
    pub ready: Option<Slot>,
}

/// 起動できない。人の起動なら窓で、ランチャー管理下なら通知で知らせる
fn failed(p: &AppPaths, code: &str, msg: &str) {
    emit_error(&p.app_id, "browser", code, msg);
    crate::notify(msg);
}

pub fn serve(p: &AppPaths, o: Opts) -> i32 {
    serve_once(p, &o, false)
}

fn serve_once(p: &AppPaths, o: &Opts, replaced: bool) -> i32 {
    // デスクトップ版との排他（instance.lock）。入れ替えた直後は、前の持ち主が離すのを少し待つ
    let t0 = Instant::now();
    let inst = loop {
        match InstanceLock::acquire(&p.runtime, "browser") {
            Ok(None) if replaced && t0.elapsed() < Duration::from_secs(5) => std::thread::sleep(Duration::from_millis(200)),
            Ok(l) => break l,
            Err(e) => {
                failed(p, "data_unavailable", &format!("データの場所に書けません: {e}"));
                return 1;
            }
        }
    };
    if inst.is_none() {
        let other = instance::holder(&p.runtime);
        let desktop = other.as_ref().is_some_and(|i| i["kind"] == "desktop");
        // 印がまだ無いのは、デスクトップ版が起動している最中
        if desktop || (other.is_none() && !p.runtime.join("web.lock").exists()) {
            let pid = other.as_ref().map_or(0, pid_of);
            let msg = "デスクトップ版の RNE Converter が動いています。ブラウザ版は起動しません。デスクトップ版の窓を使ってください。";
            log::warn!(target: LOG, "{msg}（pid={pid}）");
            emit_error(&p.app_id, "browser", "already_running_other_mode", msg);
            if !control::launcher() && !instance::bring_to_front(pid) && o.open_browser.is_none() {
                crate::notify(msg); // 窓を前に出せたなら、それで伝わる
            }
            return 5;
        }
    }
    if control::launcher() && inst.is_none() {
        return crate::control::reused(p, "browser");
    }
    let cfg = server_config(p);
    let open = o.open_browser.unwrap_or(cfg.open_browser) && !control::launcher();
    match local_lock(&p.runtime, "web.lock") {
        Ok(lock) => listen(p, o, cfg, open, lock),
        Err(_) => {
            // 握っているのは別のブラウザ版。その画面を開く（古い版・応答しないものは終わらせて起動し直す）
            drop(inst);
            join_running(p, o, open, replaced)
        }
    }
}

/// 既に動いている → その画面を開いて終わる
fn join_running(p: &AppPaths, o: &Opts, open: bool, replaced: bool) -> i32 {
    let url = read_lock(&p.runtime.join("server.json")).and_then(|v| v["url"].as_str().map(str::to_string)).unwrap_or_default();
    let mut health = probe(&url, &p.app_id, Duration::from_secs(2));
    if health.is_none() && !replaced {
        // 起動の途中かもしれないので少し待つ。それでも応答しなければ、応答しなくなった前回の画面（自分のもの）
        // なので終わらせて起動し直す（ロックの PID は起動時刻まで確かめてあり、別のプログラムではない）
        // （Windows は、閉じたポートへの接続が断られるまで 1 回 2 秒かかる。全部で 10 秒までにする）
        let t0 = Instant::now();
        for _ in 0..10 {
            if t0.elapsed() > Duration::from_secs(8) {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
            let url = read_lock(&p.runtime.join("server.json")).and_then(|v| v["url"].as_str().map(str::to_string)).unwrap_or_default();
            health = probe(&url, &p.app_id, Duration::from_secs(2));
            if health.is_some() {
                break;
            }
        }
        // 変換中かもしれない（app.lock を握っている）ものは落とさない
        let busy = read_lock(&p.runtime.join("app.lock")).is_some_and(|v| same_process(&v));
        if health.is_none() && !busy && end_unresponsive(p, "起動") {
            return serve_once(p, o, true);
        }
    }
    let Some(h) = health else {
        let msg = "RNE Converter は起動中ですが、画面に接続できません（変換中かもしれません）。少し待ってからもう一度起動するか、stop.bat で終了してから起動してください。";
        log::error!(target: LOG, "{msg}");
        if o.open_browser.is_none() {
            crate::notify(msg); // --no-browser は人が見ていない起動。窓を出すと、押されるまで終わらない
        }
        return 3;
    };
    let url = read_lock(&p.runtime.join("server.json")).and_then(|v| v["url"].as_str().map(str::to_string)).unwrap_or(url);
    let mine = o.build.clone().unwrap_or_else(buildinfo::current);
    let theirs = h["build"].as_str().unwrap_or("?");
    if theirs != mine && h["running"] != true && h["busy"] != true {
        // 新しい版に入れ替えた後、古い版の画面が残っている。そのまま開くと古い方を使うことになるので、終了させて起動し直す
        log::warn!(target: LOG, "動いている画面は古い版です（{theirs} → {mine}）。終了させて新しい版で起動し直します");
        if !replaced && request_shutdown(&url, r#"{"if_idle": true}"#).is_some_and(|r| r.0 == 200) && wait_gone(&p.runtime.join("web.lock"), Duration::from_secs(20)) {
            return serve_once(p, o, true);
        }
        log::error!(target: LOG, "古い版の画面を終了できませんでした。そのまま開きます");
    } else if theirs != mine {
        log::warn!(target: LOG, "動いている画面は古い版ですが、実行中か、保存していない変更があるため入れ替えません。終わってから起動し直してください");
    }
    log::info!(target: LOG, "すでに起動しています。開いている画面を表示します: {url}");
    if open {
        open_browser(&url);
    }
    0
}

fn open_browser(url: &str) {
    if !sys::open_path(url) {
        log::warn!(target: LOG, "ブラウザを開けません（{url} を手で開いてください）");
    }
}

/// サーバーになる。終わるまで戻らない。
/// ポートは OS に選ばせる（ポート 0）。**決まった番号へ戻る道は持たない**（--port は試験用だけ）
fn listen(p: &AppPaths, o: &Opts, cfg: web::ServerCfg, open: bool, lock: Held) -> i32 {
    let listener = match TcpListener::bind(("127.0.0.1", o.port.unwrap_or(0))) {
        Ok(l) => l,
        Err(e) => {
            drop(lock);
            failed(p, "bind_failed", &format!("画面用のポートを確保できませんでした: {e}"));
            return 4;
        }
    };
    let app = App::new(p.clone(), Mode::Browser, cfg.idle_exit_minutes as f64 * 60.0, o.build.clone().unwrap_or_else(buildinfo::current));
    let port = listener.local_addr().map_or(0, |a| a.port());
    app.port.store(port, SeqCst);
    let url = app.url();
    let info_file = p.runtime.join("server.json");
    let info = json!({"url": url, "pid": std::process::id(), "port": port, "started": app.started_at, "instance": app.instance});
    if let Err(e) = std::fs::write(&info_file, dumps(&info)) {
        log::error!(target: LOG, "接続先の記録を書けません: {e}");
    }
    log::info!(target: LOG, "画面を開始しました: {url} (pid={})", std::process::id());
    app.watch_control();
    let broken = Arc::new(AtomicBool::new(false));
    prepare(app.clone(), open, o.ready.clone(), broken.clone());

    let served = http(app.clone(), listener);
    if let Err(e) = served {
        log::error!(target: LOG, "画面のサーバーが止まりました: {e}");
    }
    app.stop_job();
    let _ = std::fs::remove_file(&info_file);
    drop(lock);
    let why = app.reason();
    log::info!(target: LOG, "画面を終了しました（{}）", if why.is_empty() { "停止" } else { &why });
    i32::from(broken.load(SeqCst))
}

/// 待ち受けを始めたあとの準備。ブラウザは先に開き、終わるまでは待機画面を見せる
fn prepare(app: Arc<App>, open: bool, slot: Option<Slot>, broken: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let url = app.url();
        app.boot("接続を確認しています", 30);
        // 実際に応答することを確かめてから開く
        let answers = (0..50).any(|i| {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(100));
            }
            probe(&url, &app.paths.app_id, Duration::from_millis(500)).is_some()
        });
        if !answers {
            log::error!(target: LOG, "画面のサーバーに接続できません: {url}");
            if control::launcher() {
                broken.store(true, SeqCst);
                emit_error(&app.paths.app_id, "browser", "internal", "画面のサーバーに接続できません。セキュリティ製品がこの PC の中の通信を止めていないか確かめてください。");
                return app.request_shutdown("接続できない");
            }
        }
        if open {
            open_browser(&url);
        }
        app.boot("設定を確認しています", 45);
        let _ = web::settings_api::load_form(&app.paths); // 読めなくても画面は開く（画面が理由を出す）
        #[cfg(debug_assertions)] // 画面の試験で待機画面を見るため（配る exe には入らない）
        if let Some(ms) = std::env::var("RNE_TEST_BOOT_MS").ok().and_then(|v| v.parse().ok()) {
            std::thread::sleep(Duration::from_millis(ms));
        }
        app.boot("画面を準備しています", 90);
        app.mark_ready();
        if let Some(slot) = slot {
            *slot.lock().unwrap() = Some(app);
        }
    });
}

/// Axum で受けて core の handle に渡す。止めるように頼まれるまで戻らない
fn http(app: Arc<App>, listener: TcpListener) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let (tx, rx) = tokio::sync::watch::channel(false);
    app.on_stop(move || {
        let _ = tx.send(true);
    });
    let watcher = app.clone();
    let mut stop = rx.clone();
    let r = rt.block_on(async move {
        tokio::spawn(async move {
            // 見張り（放っておいたら終わる・スリープ復帰）
            loop {
                tokio::time::sleep(Duration::from_secs(WATCH_SEC)).await;
                if watcher.watch_once(now()) {
                    return;
                }
            }
        });
        let ctrl_c = app.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                log::info!(target: LOG, "Ctrl+C で終了します");
                ctrl_c.request_shutdown("Ctrl+C");
            }
        });
        let router = axum::Router::new().fallback(move |req: axum::extract::Request| answer(app.clone(), req));
        let mut quit = rx.clone();
        let server = axum::serve(tokio::net::TcpListener::from_std(listener)?, router).with_graceful_shutdown(async move {
            let _ = quit.wait_for(|v| *v).await;
        });
        tokio::select! {
            r = async { server.await } => r,
            // 開いたままの接続（ブラウザの使い回し）を待って終われなくなるのを防ぐ
            () = async { let _ = stop.wait_for(|v| *v).await; tokio::time::sleep(Duration::from_secs(3)).await } => Ok(()),
        }
    });
    rt.shutdown_timeout(Duration::from_secs(1));
    r
}

async fn answer(app: Arc<App>, req: axum::extract::Request) -> axum::response::Response {
    let (head, body) = req.into_parts();
    let r = match axum::body::to_bytes(body, MAX_BODY).await {
        Err(_) => reply(400, &json!({"error": "送信内容が大きすぎます"})),
        Ok(body) => {
            let headers = head.headers.iter().filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string()))).collect();
            let q = Request {
                method: head.method.to_string(),
                path: head.uri.path().into(),
                query: head.uri.query().unwrap_or("").into(),
                headers,
                body: body.to_vec(),
            };
            // 共有フォルダなどを待つ処理なので、受け付けとは別のスレッドで
            let done = tokio::task::spawn_blocking(move || web::handle(&app, &q)).await;
            done.unwrap_or_else(|_| reply(500, &json!({"error": "内部エラー（ログに詳細）"})))
        }
    };
    to_http(r)
}

fn to_http(r: Response) -> axum::response::Response {
    let mut b = axum::http::Response::builder().status(r.status);
    for (k, v) in &r.headers {
        b = b.header(*k, v);
    }
    b.body(Body::from(r.body)).expect("応答を組み立てられません")
}

// ---------- 動いている画面とのやりとり ----------

/// 127.0.0.1 への 1 往復。**プロキシを通さない**（社内プロキシが 127.0.0.1 を除外していないと、
/// 自分の確認がプロキシへ行って失敗し続け、起動のたびに待たされるため）
fn call(url: &str, method: &str, path: &str, token: &str, body: &str, limit: Duration) -> Option<(u16, String)> {
    let addr: SocketAddr = url.strip_prefix("http://")?.trim_end_matches('/').parse().ok()?;
    let mut s = TcpStream::connect_timeout(&addr, limit).ok()?;
    s.set_read_timeout(Some(limit)).ok()?;
    s.set_write_timeout(Some(limit)).ok()?;
    let auth = if token.is_empty() { String::new() } else { format!("X-App-Token: {token}\r\n") };
    write!(s, "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).ok()?;
    let mut raw = Vec::new();
    let read = s.read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n")?;
    let status = head.split(' ').nth(1)?.parse().ok()?;
    // 相手が閉じる前に時間切れになっても、中身が揃っていれば使う
    let size: usize = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|n| n.trim().parse().ok())).unwrap_or(0);
    (read.is_ok() || body.len() >= size).then(|| (status, body.to_string()))
}

pub fn probe(url: &str, app_id: &str, limit: Duration) -> Option<Value> {
    let (_, body) = call(url, "GET", "/api/health", "", "", limit)?;
    serde_json::from_str::<Value>(&body).ok().filter(|v| v["app_id"] == app_id)
}

/// 起動中の画面に終了を頼む（トークンは画面から 1 回取得する。同じ PC の同じ利用者だけが読める）
pub fn request_shutdown(url: &str, body: &str) -> Option<(u16, String)> {
    let sent = (|| {
        let (_, html) = call(url, "GET", "/", "", "", Duration::from_secs(3))?;
        let token = html.split("name=\"app-token\" content=\"").nth(1)?.split('"').next()?.to_string();
        call(url, "POST", "/api/shutdown", &token, body, Duration::from_secs(5))
    })();
    if sent.is_none() {
        log::error!(target: LOG, "終了を要求できませんでした: {url}");
    }
    sent
}

pub fn wait_until(limit: Duration, step: Duration, mut f: impl FnMut() -> bool) -> bool {
    let t0 = Instant::now();
    loop {
        if f() {
            return true;
        }
        if t0.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(step);
    }
}

fn wait_gone(f: &Path, limit: Duration) -> bool {
    wait_until(limit, Duration::from_millis(200), || !f.exists())
}

/// 画面のサーバーが応答しない時: ロックの持ち主が本当に前回のこのツールなら終わらせ、ロックと接続先の記録を片付ける。
/// 持ち主がもういなければ（PC の再起動・強制終了の後）、記録だけ片付ける。片付けたら true
pub fn end_unresponsive(p: &AppPaths, why: &str) -> bool {
    let lock = p.runtime.join("web.lock");
    let info = read_lock(&lock).unwrap_or(Value::Null);
    let pid = pid_of(&info);
    if pid != 0 && pid != std::process::id() && same_process(&info) {
        log::warn!(target: LOG, "前回の画面（pid={pid}、{} に起動）が応答しません。終了させます（{why}）", info["time"].as_str().unwrap_or("?"));
        sys::kill_pid(pid);
        if !wait_until(Duration::from_secs(5), Duration::from_millis(100), || !sys::pid_alive(pid)) {
            log::error!(target: LOG, "前回の画面（pid={pid}）を終了できませんでした");
            return false;
        }
    } else if lock.exists() {
        log::warn!(target: LOG, "前回の画面はもう動いていません。残っていた記録を片付けます（pid={pid}）");
    }
    for f in [lock, p.runtime.join("server.json")] {
        match std::fs::remove_file(&f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                log::error!(target: LOG, "片付けられません: {}（{e}）", f.display());
                return false;
            }
            _ => {}
        }
    }
    true
}

#[cfg(test)]
#[path = "browser_tests.rs"]
pub mod tests;
