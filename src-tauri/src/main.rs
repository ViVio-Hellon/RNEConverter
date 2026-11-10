//! RNE Converter デスクトップ版の外枠
//!
//! 【役割の分け方】（各言語が得意なことをする）
//!
//! - **Rust（ここ）**: 窓・Python の起動と監視・ブラウザ版との排他・2 つ目の起動の防止・終了の確認・
//!   閉じたときに子（Python・SymNavi・PowerShell 32bit）を残さない
//! - **Python（`start_app.py --bridge` 以下）**: SymNavi からの取り出し・変換・sqlite3・ログ・設定・履歴（ブラウザ版と同じ）
//! - **JS（`app/web/static`）**: 画面の操作（ブラウザ版と同じ画面）
//!
//! 【ポートを使わない】
//! 画面（WebView）は独自の宛先 `app://localhost/`（Windows では `http://app.localhost/`）を読む。
//! その要求をここで受けて、Python の標準入力へ渡す（`bridge.rs`）。127.0.0.1 で待ち受けないので、
//! ポートの取り合い・プロキシ・セキュリティ製品に左右されない。
//!
//! 【ブラウザ版との排他】
//! `<データの場所>\runtime\instance.lock` を OS のファイルロックで握る（ブラウザ版の Python も同じファイルを握る。
//! `app/instance.py`）。後から開いた方は起動しない。ロックはプロセスが終われば OS が外す。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod pages;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tauri::http::{Request, Response};
use tauri::{AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult};

use bridge::{Bridge, Failure, Phase};
use pages::TITLE;

/// 画面の宛先の名前。Python 側（`WebApp.allowed_hosts`）と揃える
const SCHEME: &str = "app";

/// この exe が始まった時刻（instance.json に書く。Python は pid と起動時刻で本人か確かめる）
static STARTED: OnceLock<f64> = OnceLock::new();
/// 起動させない理由（ブラウザ版が動いている）。あれば Python を起こさず、この画面だけ出す
static BLOCKED: OnceLock<(String, String)> = OnceLock::new();

/// 画面の宛先の頭。Windows（WebView2）は `http://<名前>.localhost`、ほかは `<名前>://localhost`
fn origin() -> String {
    if cfg!(windows) {
        format!("http://{SCHEME}.localhost")
    } else {
        format!("{SCHEME}://localhost")
    }
}

fn app_url(path: &str) -> tauri::Url {
    format!("{}{}", origin(), path).parse().expect("app url")
}

fn is_app_url(url: &tauri::Url) -> bool {
    url.as_str().starts_with(&origin())
}

/// ツールのフォルダ（`start_app.py` がある所）。
///
/// 配るときは exe をフォルダの直下に置く。開発中は `src-tauri/target/...` から動くので、上へたどって探す。
/// `RNE_CONVERTER_ROOT` で指定もできる。
fn app_root() -> PathBuf {
    if let Ok(root) = std::env::var("RNE_CONVERTER_ROOT") {
        if !root.trim().is_empty() {
            return PathBuf::from(root.trim());
        }
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let mut dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let start = dir.clone();
    for _ in 0..5 {
        if dir.join("start_app.py").is_file() {
            return dir;
        }
        match dir.parent() {
            Some(parent) => dir = parent.to_path_buf(),
            None => break,
        }
    }
    start
}

/// アプリ ID（`config/settings.json` の app_id。Python の `_read_app_id` と同じ決め方）
fn app_id(root: &Path) -> String {
    std::fs::read_to_string(root.join("config").join("settings.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}')).ok())
        .and_then(|conf| conf.get("app_id").and_then(|v| v.as_str()).map(str::to_string))
        .unwrap_or_else(|| "RNEConverter".into())
}

/// データの場所（Python の `app/paths.py` の `default_base` と同じ決め方）
fn data_dir(root: &Path) -> PathBuf {
    if let Ok(dir) = std::env::var("RNE_CONVERTER_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    let id = app_id(root);
    if cfg!(windows) {
        if let Ok(home) = std::env::var("USERPROFILE") {
            return PathBuf::from(home).join(id);
        }
    }
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local").join("share").join(id)
}

/// 起動できないときに案内するログの場所（Python が答えられないとき用）
fn log_hint(root: &Path) -> String {
    data_dir(root).join("logs").join("rneconverter").display().to_string()
}

/// ブラウザ版・ほかのデスクトップ版と同時に動かないための錠（OS のファイルロック）。取れたら握ったまま返す。
fn take_instance_lock(runtime: &Path) -> Option<std::fs::File> {
    let _ = std::fs::create_dir_all(runtime);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(runtime.join("instance.lock"))
        .ok()?;
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(_) => None,
    }
}

/// 錠を握っている版の印を書く（Python の `app/instance.py` が読む）
fn write_instance_info(runtime: &Path) {
    let info = serde_json::json!({
        "kind": "desktop",
        "pid": std::process::id(),
        "started": STARTED.get().copied().unwrap_or(0.0),
    });
    let _ = std::fs::write(runtime.join("instance.json"), serde_json::to_vec(&info).unwrap_or_default());
}

/// 錠を握っている版（"browser" / "desktop"）。印が読めなければ空
fn holder_kind(runtime: &Path) -> String {
    std::fs::read_to_string(runtime.join("instance.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_string))
        .unwrap_or_default()
}

fn html(status: u16, body: String) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header("Content-Type", "text/html; charset=utf-8")
        .header("Cache-Control", "no-store")
        .body(body.into_bytes())
        .unwrap()
}

fn json_error(status: u16, message: &str) -> Response<Vec<u8>> {
    let body = serde_json::json!({ "error": message });
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json; charset=utf-8")
        .body(serde_json::to_vec(&body).unwrap())
        .unwrap()
}

/// 画面からの要求 1 件を Python へ渡す。
fn handle(bridge: &Bridge, request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    let uri = request.uri().clone();
    let path = uri.path().to_string();
    let wants_page = request.method() == "GET" && !path.starts_with("/api/") && !path.contains('.');

    if let Some((message, hint)) = BLOCKED.get() {
        return if wants_page { html(200, pages::blocked(message, hint)) } else { json_error(503, message) };
    }
    if bridge.phase() == Phase::Starting {
        // 画面なら少しだけ待ち、まだなら「起動しています」を出して読み直してもらう。画面以外は始まるまで待つ
        let limit = if wants_page { Duration::from_millis(400) } else { Duration::from_secs(120) };
        if !bridge.wait_started(limit) && bridge.phase() == Phase::Starting {
            return html(200, pages::starting());
        }
    }
    let down = |reason: &str| {
        if wants_page {
            html(503, pages::failure(bridge.failure().as_ref(), &bridge.python(), &bridge.stderr_tail(), &log_hint(bridge.root())))
        } else {
            json_error(503, reason)
        }
    };
    if bridge.phase() != Phase::Started {
        return down("ツールの処理（Python）が動いていません。窓を閉じて開き直してください。");
    }
    if request.body().len() > bridge::MAX_BODY {
        return json_error(413, "送信内容が大きすぎます");
    }

    let host = uri.host().unwrap_or("app.localhost").to_string();
    let mut headers: Vec<(String, String)> = request
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .filter(|(k, _)| !k.eq_ignore_ascii_case("host"))
        .collect();
    headers.push(("Host".into(), host));

    match bridge.call(request.method().as_str(), &path, uri.query().unwrap_or(""), headers, request.body(), false) {
        Ok(reply) => {
            let mut builder = Response::builder().status(reply.status);
            for (k, v) in &reply.headers {
                // 長さと転送の方法は WebView が自分で決める
                if k.eq_ignore_ascii_case("content-length") || k.eq_ignore_ascii_case("transfer-encoding") {
                    continue;
                }
                builder = builder.header(k.as_str(), v.as_str());
            }
            builder.body(reply.body).unwrap_or_else(|_| json_error(500, "応答を組み立てられませんでした"))
        }
        Err(reason) => down(&reason),
    }
}

// ------------------------------------------------------------------
// 画面から呼ぶもの
// ------------------------------------------------------------------
/// 窓の × を画面が受け取った（`app.js` の `__rneCloseRequested`）。受け取らなければ exe が自分で確かめる
static CLOSE_ACK: AtomicBool = AtomicBool::new(false);
/// exe が自分で確かめている最中（確かめの窓を重ねて出さない）
static CONFIRMING: AtomicBool = AtomicBool::new(false);

#[tauri::command]
fn close_ack() {
    CLOSE_ACK.store(true, Ordering::SeqCst);
}

/// 窓を閉じる（起動できなかった画面の「閉じる」）。ふだんの閉じ方（確認つき）を通る
#[tauri::command]
fn close_window(window: WebviewWindow) {
    let _ = window.close();
}

// ------------------------------------------------------------------
// 終わり方
// ------------------------------------------------------------------
/// いちばん大きい窓の × を押した。**画面の「終了」と同じ確認を通る**
/// （保存していない設定・実行中の取り出しがあれば訊く）。
fn on_close_requested(app: AppHandle, window: WebviewWindow, bridge: Arc<Bridge>) {
    if bridge.phase() != Phase::Started {
        // 起動しなかった・起動中・止まった: 確かめることが無い
        app.exit(0);
        return;
    }
    if CONFIRMING.load(Ordering::SeqCst) {
        let _ = window.unminimize();
        let _ = window.set_focus();
        return;
    }
    // まず画面に頼む（保存していない設定の確認もできる）。受け取ったと返事が無ければ、exe が自分で確かめる
    CLOSE_ACK.store(false, Ordering::SeqCst);
    let _ = window.eval("window.__rneCloseRequested ? window.__rneCloseRequested() : 0");
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(1500));
        if !CLOSE_ACK.load(Ordering::SeqCst) {
            confirm_close(app, bridge);
        }
    });
}

/// 画面が答えないとき、exe が自分で確かめる（実行中なら「終了しますか」）。
fn confirm_close(app: AppHandle, bridge: Arc<Bridge>) {
    if CONFIRMING.swap(true, Ordering::SeqCst) {
        return;
    }
    let json = vec![("Content-Type".to_string(), "application/json".to_string())];
    match bridge.call("POST", "/api/shutdown", "", json.clone(), b"{}", true) {
        Ok(reply) if reply.status == 409 => {
            let message = serde_json::from_slice::<serde_json::Value>(&reply.body)
                .ok()
                .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(str::to_string))
                .unwrap_or_else(|| "実行中です。中断して終了しますか？".into());
            let answer = app
                .dialog()
                .message(message)
                .title(TITLE)
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::OkCancelCustom(QUIT_YES.into(), QUIT_NO.into()))
                .blocking_show_with_result();
            if chose_quit(&answer) {
                let _ = bridge.call("POST", "/api/shutdown", "", json, br#"{"force": true}"#, true);
                exit_soon(app);
            }
        }
        // 200: Python が「終わってよい」（quit）を知らせてくる。来なくても少し待って終える
        // それ以外（Python が居ない等）: そのまま終える
        _ => exit_soon(app),
    }
    CONFIRMING.store(false, Ordering::SeqCst);
}

/// × の確かめの窓のボタン
const QUIT_YES: &str = "中断して終了する";
const QUIT_NO: &str = "やめる";

/// 確かめの窓で「終了する」を押したか。**はっきり「終了する」のときだけ真。**
/// 窓が出せなかった・窓の × で閉じた・知らない答え は、どれも「やめる」（実行中の取り出しを黙って止めない）。
fn chose_quit(answer: &MessageDialogResult) -> bool {
    match answer {
        MessageDialogResult::Custom(label) => label == QUIT_YES,
        // ボタンの名前を出せない環境では OK / キャンセルで返る
        MessageDialogResult::Ok => true,
        _ => false,
    }
}

fn exit_soon(app: AppHandle) {
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(3000));
        app.exit(0);
    });
}

/// 窓を出せなかった（WebView2 が無いなど）。Windows ではメッセージボックスで知らせる
fn tell_cannot_open(reason: &str) {
    let text = format!(
        "RNE Converter（デスクトップ版）の窓を開けませんでした。\n\n{reason}\n\n\
         Microsoft Edge WebView2 ランタイムが入っていない PC では、デスクトップ版は使えません。\n\
         ブラウザ版（Start.vbs）を使ってください。"
    );
    eprintln!("{text}");
    #[cfg(windows)]
    unsafe {
        #[link(name = "user32")]
        extern "system" {
            fn MessageBoxW(hwnd: *mut std::ffi::c_void, text: *const u16, caption: *const u16, kind: u32) -> i32;
        }
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        MessageBoxW(std::ptr::null_mut(), wide(&text).as_ptr(), wide(TITLE).as_ptr(), 0x10);
    }
}

/// この exe の起動時刻（エポック秒）。Python の `locking.process_started` と同じ値になるよう、
/// Windows では OS に聞く（exe の読み込みに時間がかかっても食い違わない）
fn process_started() -> f64 {
    #[cfg(windows)]
    unsafe {
        #[repr(C)]
        #[derive(Default, Clone, Copy)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
            fn GetProcessTimes(
                process: *mut std::ffi::c_void,
                creation: *mut FileTime,
                exit: *mut FileTime,
                kernel: *mut FileTime,
                user: *mut FileTime,
            ) -> i32;
        }
        let mut t = [FileTime::default(); 4];
        let [a, b, c, d] = &mut t;
        if GetProcessTimes(GetCurrentProcess(), a, b, c, d) != 0 {
            let v = ((t[0].high as u64) << 32) | t[0].low as u64; // 1601-01-01 からの 100ns
            return v as f64 / 1e7 - 11_644_473_600.0;
        }
    }
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn main() {
    let _ = STARTED.set(process_started());
    let root = app_root();
    let runtime = data_dir(&root).join("runtime");
    let bridge = Bridge::new(root, bridge::new_token());

    let for_protocol = bridge.clone();
    let for_close = bridge.clone();
    let for_setup = bridge.clone();
    let for_exit = bridge.clone();

    let built = tauri::Builder::default()
        // 2 つ目のデスクトップ版を開こうとしたら、開いている窓を前に出すだけ
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .register_asynchronous_uri_scheme_protocol(SCHEME, move |_ctx, request, responder| {
            let bridge = for_protocol.clone();
            // 要求ごとに別のスレッドで答える（画面は 1 秒ごとの状態・操作・静的ファイルを同時に出す）
            thread::spawn(move || responder.respond(handle(&bridge, request)));
        })
        .invoke_handler(tauri::generate_handler![close_ack, close_window])
        .on_window_event(move |window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    if let Some(webview) = window.app_handle().get_webview_window("main") {
                        on_close_requested(window.app_handle().clone(), webview, for_close.clone());
                    }
                }
            }
        })
        .setup(move |app| {
            match take_instance_lock(&runtime) {
                Some(lock) => {
                    write_instance_info(&runtime);
                    // 終わるまで握っておく（終われば OS が外す）
                    Box::leak(Box::new(lock));
                    let handle = app.handle().clone();
                    for_setup.set_on_quit(move || handle.exit(0));
                    let handle = app.handle().clone();
                    for_setup.set_on_lost(move || {
                        // 理由の画面を出す（読み直すと `handle` が失敗の画面を返す）
                        if let Some(window) = handle.get_webview_window("main") {
                            let _ = window.eval("location.reload()");
                        }
                    });
                    // Python は別スレッドで起こす。窓はすぐに出す（「起動しています」）
                    let starter = for_setup.clone();
                    thread::spawn(move || starter.start());
                }
                None if holder_kind(&runtime) == "desktop" => {
                    // ほかのデスクトップ版が動いている（窓を前に出すのは single-instance の仕事）
                    app.handle().exit(0);
                    return Ok(());
                }
                None => {
                    // ブラウザ版が動いている（印がまだ無いのは、ブラウザ版が起動している最中）。後から開いたこちらは起動しない
                    let message = "ブラウザ版の RNE Converter が動いています".to_string();
                    let hint = "ブラウザ版とデスクトップ版は同時に使えません。\n\
                                ブラウザの画面で「終了」を押してから、もう一度デスクトップ版を開いてください。\n\
                                （ブラウザの画面が見当たらないときは stop.bat で終了できます）"
                        .to_string();
                    for_setup.block(Failure { message: message.clone(), hint: hint.clone(), log_dir: String::new() });
                    let _ = BLOCKED.set((message, hint));
                }
            }
            WebviewWindowBuilder::new(app, "main", WebviewUrl::External(app_url("/")))
                .title(TITLE)
                .inner_size(1280.0, 860.0)
                .min_inner_size(900.0, 600.0)
                .center()
                // アプリの外のページは窓の中で開かない
                .on_navigation(is_app_url)
                .build()?;
            Ok(())
        })
        .build(tauri::generate_context!());

    let app = match built {
        Ok(app) => app,
        Err(e) => {
            tell_cannot_open(&e.to_string());
            for_exit.shutdown(Duration::from_secs(3));
            std::process::exit(1);
        }
    };
    app.run(move |_app, event| {
        if let RunEvent::Exit = event {
            // 標準入力を閉じて Python に終わってもらう（実行中なら中断・SymNavi も止める）。終わらなければ止める
            for_exit.shutdown(Duration::from_secs(20));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 画面の宛先はosで決まる() {
        let url = app_url("/api/status?since=0");
        assert!(is_app_url(&url));
        assert!(url.as_str().ends_with("/api/status?since=0"));
        assert!(!is_app_url(&"http://127.0.0.1:8741/".parse().unwrap()));
        assert!(!is_app_url(&"https://example.com/".parse().unwrap()));
    }

    #[test]
    fn 終了の確かめは終了するを押したときだけ終わる() {
        assert!(chose_quit(&MessageDialogResult::Custom(QUIT_YES.into())));
        assert!(chose_quit(&MessageDialogResult::Ok));
        assert!(!chose_quit(&MessageDialogResult::Custom(QUIT_NO.into())));
        assert!(!chose_quit(&MessageDialogResult::Cancel));
        assert!(!chose_quit(&MessageDialogResult::No));
        assert!(!chose_quit(&MessageDialogResult::Custom("".into())));
    }

    #[test]
    fn データの場所と錠() {
        // 環境変数を触るので 1 つの試験にまとめる（試験は並んで走る）
        let dir = std::env::temp_dir().join(format!("rne_desktop_test_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(dir.join("config").join("settings.json"), "\u{feff}{\"app_id\": \"RNEテスト\"}").unwrap();
        assert_eq!(app_id(&dir), "RNEテスト");
        std::env::set_var("RNE_CONVERTER_HOME", dir.join("home"));
        assert_eq!(data_dir(&dir), dir.join("home"));
        assert!(log_hint(&dir).contains("rneconverter"));
        std::env::remove_var("RNE_CONVERTER_HOME");

        let runtime = dir.join("runtime");
        let first = take_instance_lock(&runtime);
        assert!(first.is_some(), "1 つ目は錠を取れる");
        assert!(take_instance_lock(&runtime).is_none(), "2 つ目は取れない");
        write_instance_info(&runtime);
        assert_eq!(holder_kind(&runtime), "desktop");
        drop(first);
        assert!(take_instance_lock(&runtime).is_some(), "1 つ目が終われば取れる");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
