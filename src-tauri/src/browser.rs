//! ブラウザ版（Axum。127.0.0.1 だけで待ち受ける）。
//!
//! 【多重起動】  web.lock を取れたプロセスだけがサーバーになる。2 つ目の起動は、動いているサーバーの /api/health で
//!              アプリ ID を確かめてから、その画面をブラウザで開いて終わる（新しいサーバーは立てない）。
//! 【入れ替え】  動いている画面が古い版（Python 版も含む）なら、終了させて新しい版で起動し直す。
//! 【後片付け】  応答しない前回の画面や、強制終了で残った記録は、次の起動か stop.bat で片付ける。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use rneconverter_core::bootstate::{self, Boot};
use rneconverter_core::instance::{self, InstanceLock};
use rneconverter_core::locking::{local_lock, pid_of, read_lock, same_process, Held};
use rneconverter_core::paths::AppPaths;
use rneconverter_core::pyfmt::{dumps, now};
use rneconverter_core::web::{self, reply, server_config, App, Mode, Request, Response, MAX_BODY, WATCH_SEC};
use rneconverter_core::{buildinfo, logsetup, sys};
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

/// 待機画面（Start.vbs から）。起動に時間がかかる時・起動できない時に、理由と進み具合が見えるようにする
pub fn show_wait_screen(p: &AppPaths) {
    bootstate::write(&p.runtime, "ツールを起動しています", 25, Boot::default());
    let f = p.runtime.join("loading.html");
    if std::fs::write(&f, include_str!("../../core/assets/web/loading.html")).is_ok() {
        sys::open_path(&f.to_string_lossy());
    }
}

fn log_dir(p: &AppPaths) -> String {
    logsetup::status()["active"].as_str().filter(|d| !d.is_empty()).map_or_else(|| p.logs.display().to_string(), str::to_string)
}

fn boot(p: &AppPaths, stage: &str, pct: i64) {
    bootstate::write(&p.runtime, stage, pct, Boot::default());
}

fn boot_failed(p: &AppPaths, pct: i64, error: &str) {
    bootstate::write(&p.runtime, "起動できませんでした", pct, Boot { error, log_dir: &log_dir(p), ..Boot::default() });
}

pub fn serve(p: &AppPaths, o: Opts) -> i32 {
    boot(p, "設定を確認しています", 45);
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
                let msg = format!("データの場所に書けません: {e}");
                boot_failed(p, 45, &msg);
                crate::notify(&msg);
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
            let front = instance::bring_to_front(pid);
            let msg = format!(
                "デスクトップ版の RNE Converter が動いています{}。ブラウザ版は起動しません。デスクトップ版の窓を使ってください。",
                if front { "（窓を前に出しました）" } else { "" }
            );
            log::warn!(target: LOG, "{msg}（pid={pid}）");
            bootstate::write(&p.runtime, "デスクトップ版が動いています", 100, Boot { error: &msg, ..Boot::default() });
            return 5;
        }
    }
    let cfg = server_config(p);
    let open = o.open_browser.unwrap_or(cfg.open_browser);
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
        if health.is_none() && end_unresponsive(p, "起動") {
            boot(p, "応答しない前回の画面を終了しました。起動し直しています", 45);
            return serve_once(p, o, true);
        }
    }
    let Some(h) = health else {
        let msg = "RNE Converter は起動中ですが、画面に接続できません。少し待ってからもう一度起動するか、stop.bat で終了してから起動してください。";
        boot_failed(p, 50, msg);
        crate::notify(msg);
        return 3;
    };
    let url = read_lock(&p.runtime.join("server.json")).and_then(|v| v["url"].as_str().map(str::to_string)).unwrap_or(url);
    let mine = o.build.clone().unwrap_or_else(buildinfo::current);
    let theirs = h["build"].as_str().unwrap_or("?");
    if theirs != mine && h["running"] != true {
        // 新しい版に入れ替えた後、古い版の画面が残っている。そのまま開くと古い方を使うことになるので、終了させて起動し直す
        log::warn!(target: LOG, "動いている画面は古い版です（{theirs} → {mine}）。終了させて新しい版で起動し直します");
        boot(p, "古い版の画面を終了しています", 40);
        if !replaced && request_shutdown(&url) && wait_gone(&p.runtime.join("web.lock"), Duration::from_secs(20)) {
            return serve_once(p, o, true);
        }
        log::error!(target: LOG, "古い版の画面を終了できませんでした。そのまま開きます");
    } else if theirs != mine {
        log::warn!(target: LOG, "動いている画面は古い版ですが、実行中のため入れ替えません。終わってから起動し直してください");
    }
    log::info!(target: LOG, "すでに起動しています。開いている画面を表示します: {url}");
    bootstate::write(&p.runtime, "すでに起動しています。画面に移ります", 100, Boot { url: &url, ..Boot::default() });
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

/// サーバーになる。終わるまで戻らない
fn listen(p: &AppPaths, o: &Opts, cfg: web::ServerCfg, open: bool, lock: Held) -> i32 {
    let first = o.port.unwrap_or(cfg.port);
    let tries: Vec<u16> = if first == 0 { vec![0] } else { (0..cfg.port_retry).filter_map(|i| first.checked_add(i)).collect() };
    let mut last = String::new();
    let bound = tries.iter().find_map(|n| {
        TcpListener::bind(("127.0.0.1", *n))
            .map_err(|e| {
                last = e.to_string();
                log::warn!(target: LOG, "ポート {n} は使用中です（{e}）");
            })
            .ok()
    });
    let Some(listener) = bound else {
        drop(lock);
        let msg = format!("画面用のポートを確保できませんでした（{}〜{}）: {last}", tries[0], tries[tries.len() - 1]);
        boot_failed(p, 60, &msg);
        crate::notify(&msg);
        return 4;
    };
    let app = App::new(p.clone(), Mode::Browser, cfg.idle_exit_minutes as f64 * 60.0, o.build.clone().unwrap_or_else(buildinfo::current));
    let port = listener.local_addr().map_or(first, |a| a.port());
    app.port.store(port, std::sync::atomic::Ordering::SeqCst);
    let url = app.url();
    let info_file = p.runtime.join("server.json");
    let info = json!({"url": url, "pid": std::process::id(), "port": port, "started": app.started_at, "instance": app.instance});
    if let Err(e) = std::fs::write(&info_file, dumps(&info)) {
        log::error!(target: LOG, "接続先の記録を書けません: {e}");
    }
    log::info!(target: LOG, "画面を開始しました: {url} (pid={})", std::process::id());
    boot(p, "画面を準備しています", 70);
    after_start(p.clone(), url, open, o.ready.clone().map(|r| (r, app.clone())));

    let served = http(app.clone(), listener);
    if let Err(e) = served {
        log::error!(target: LOG, "画面のサーバーが止まりました: {e}");
    }
    app.stop_job();
    let _ = std::fs::remove_file(&info_file);
    drop(lock);
    let why = app.reason();
    log::info!(target: LOG, "画面を終了しました（{}）", if why.is_empty() { "停止" } else { &why });
    0
}

/// 実際に応答してからブラウザを開く
fn after_start(p: AppPaths, url: String, open: bool, ready: Option<(Slot, Arc<App>)>) {
    std::thread::spawn(move || {
        boot(&p, "接続を確認しています", 90);
        let ok = (0..50).any(|i| {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(100));
            }
            probe(&url, &p.app_id, Duration::from_millis(500)).is_some()
        });
        if ok {
            bootstate::write(&p.runtime, "起動しました", 100, Boot { url: &url, ..Boot::default() });
        } else {
            boot_failed(&p, 90, &format!("画面のサーバーに接続できません: {url}"));
        }
        if let Some((slot, app)) = ready {
            *slot.lock().unwrap() = Some(app);
        }
        if open {
            open_browser(&url);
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
fn request_shutdown(url: &str) -> bool {
    let sent = (|| {
        let (_, html) = call(url, "GET", "/", "", "", Duration::from_secs(3))?;
        let token = html.split("name=\"app-token\" content=\"").nth(1)?.split('"').next()?.to_string();
        call(url, "POST", "/api/shutdown", &token, r#"{"force": true}"#, Duration::from_secs(5)).filter(|r| r.0 == 200)
    })();
    if sent.is_none() {
        log::error!(target: LOG, "終了を要求できませんでした: {url}");
    }
    sent.is_some()
}

fn wait_until(limit: Duration, step: Duration, mut f: impl FnMut() -> bool) -> bool {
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
fn end_unresponsive(p: &AppPaths, why: &str) -> bool {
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

/// stop.bat から。起動中の版に正常終了を頼む。
/// 窓はポートが無いので、runtime の stop_request.json で伝える
pub fn stop_running(p: &AppPaths) -> i32 {
    if let Some(other) = instance::holder(&p.runtime).filter(|i| i["kind"] == "desktop") {
        return stop_desktop(p, &other, Duration::from_secs(30));
    }
    let info_file = p.runtime.join("server.json");
    let Some(info) = read_lock(&info_file) else {
        if p.runtime.join("web.lock").exists() {
            end_unresponsive(p, "stop.bat"); // 接続先の記録が無いのにロックだけ残っている
        }
        log::info!(target: LOG, "起動中の画面はありません");
        return 0;
    };
    let url = info["url"].as_str().unwrap_or("");
    if probe(url, &p.app_id, Duration::from_secs(2)).is_none() {
        // 応答しない画面が残っている、または前回の記録だけが残っている。どちらも片付けて、次は普通に起動できるようにする
        log::info!(target: LOG, "起動中の画面に接続できません: {url}");
        if end_unresponsive(p, "stop.bat") {
            log::info!(target: LOG, "片付けました。Start.vbs で起動できます");
            return 0;
        }
        return 1;
    }
    if !request_shutdown(url) {
        return 1;
    }
    if wait_until(Duration::from_secs(20), Duration::from_millis(200), || !info_file.exists()) {
        log::info!(target: LOG, "画面を終了しました");
        return 0;
    }
    log::warn!(target: LOG, "終了を要求しましたが、まだ終わっていません（実行中の処理を止めています）");
    1
}

/// 窓に終了を頼む。応答しなければ止める（SymNavi などの子も OS がまとめて止める）
fn stop_desktop(p: &AppPaths, info: &Value, limit: Duration) -> i32 {
    let pid = pid_of(info);
    log::info!(target: LOG, "デスクトップ版（pid={pid}）に終了を頼みます");
    if let Err(e) = instance::request_stop(&p.runtime, pid) {
        log::error!(target: LOG, "終了を頼めません: {e}");
    }
    let gone = || !same_process(info);
    if wait_until(limit, Duration::from_millis(300), gone) {
        log::info!(target: LOG, "デスクトップ版を終了しました");
        return 0;
    }
    log::warn!(target: LOG, "デスクトップ版が {} 秒たっても終わらないため、止めます（pid={pid}）", limit.as_secs());
    sys::kill_pid(pid);
    if wait_until(Duration::from_secs(5), Duration::from_millis(100), gone) {
        return 0;
    }
    log::error!(target: LOG, "デスクトップ版（pid={pid}）を止められませんでした");
    1
}

#[cfg(test)]
#[path = "browser_tests.rs"]
mod tests;
