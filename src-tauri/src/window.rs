//! 窓（Tauri / WebView2）。**ポートを使わない。子プロセスも作らない。**
//!
//! 画面は独自の宛先 `app://localhost/`（Windows では `http://app.localhost/`）を読む。その要求を同じプロセスの
//! `core::web::handle` に渡す。127.0.0.1 で待ち受けないので、ポートの取り合い・プロキシ・セキュリティ製品に左右されない。
//!
//! 【ブラウザ版との排他】 `<データの場所>\runtime\instance.lock` を OS のファイルロックで握る。後から開いた方は起動しない。
//! 【終わり方】 画面の「終了」・窓の ×（同じ確認を通る）・stop.bat。実行中なら中断し、SymNavi などの子は残さない。
//!              ブラウザ版のような自動終了はしない（窓を閉じる＝終了）。

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::SeqCst};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use rneconverter_core::extract::procs;
use rneconverter_core::instance::{self, InstanceLock};
use rneconverter_core::locking::pid_of;
use rneconverter_core::paths::AppPaths;
use rneconverter_core::progress::{ConsoleReporter, Reporter};
use rneconverter_core::pyfmt::dumps;
use rneconverter_core::web::state::{JobState, WebReporter};
use rneconverter_core::web::{self, App, Mode};
use rneconverter_core::{buildinfo, control, logsetup, trial};
use tauri::http;
use tauri::{AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent, Wry};
use rfd::{AsyncMessageDialog, MessageButtons, MessageDialogResult, MessageLevel};

use crate::{pages, TITLE};

const LOG: &str = "rneconverter.web";
/// 画面の宛先の名前（core の `host_ok` と揃える）
const SCHEME: &str = "app";

type Page = http::Response<Vec<u8>>;

/// 画面の宛先の頭。Windows（WebView2）は `http://<名前>.localhost`、ほかは `<名前>://localhost`
fn origin() -> String {
    if cfg!(windows) { format!("http://{SCHEME}.localhost") } else { format!("{SCHEME}://localhost") }
}

fn app_url(path: &str) -> tauri::Url {
    format!("{}{path}", origin()).parse().expect("app url")
}

fn is_app_url(url: &tauri::Url) -> bool {
    url.as_str().strip_prefix(&origin()).is_some_and(|r| r.is_empty() || r.starts_with('/'))
}

/// ほかの窓が既に開いていれば、前に出して true
pub fn other_window_is_open(p: &AppPaths) -> bool {
    instance::holder(&p.runtime).filter(|i| i["kind"] == "desktop").is_some_and(|i| instance::bring_to_front(pid_of(&i)))
}

fn page(status: u16, ctype: &str, body: String) -> Page {
    http::Response::builder().status(status).header("Content-Type", ctype).header("Cache-Control", "no-store").body(body.into_bytes()).unwrap()
}

/// 画面からの要求 1 件を core に渡す
fn answer(app: &Arc<App>, req: http::Request<Vec<u8>>) -> Page {
    let (head, body) = req.into_parts();
    let mut headers: Vec<(String, String)> =
        head.headers.iter().filter(|h| h.0 != "host").filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string()))).collect();
    headers.push(("host".into(), head.uri.host().unwrap_or("").into()));
    let r = web::handle(app, &web::Request { method: head.method.to_string(), path: head.uri.path().into(), query: head.uri.query().unwrap_or("").into(), headers, body });
    let mut b = http::Response::builder().status(r.status);
    for (k, v) in &r.headers {
        b = b.header(*k, v);
    }
    b.body(r.body).expect("応答を組み立てられません")
}

// ---------- 画面から呼ぶもの ----------
/// 窓の × を画面が受け取った（`app.js` の `__rneCloseRequested`）。受け取らなければ exe が自分で確かめる
static CLOSE_ACK: AtomicBool = AtomicBool::new(false);
/// exe が自分で確かめている最中（確かめの窓を重ねて出さない）
static CONFIRMING: AtomicBool = AtomicBool::new(false);

#[tauri::command]
fn close_ack() {
    CLOSE_ACK.store(true, SeqCst);
}

/// 窓を閉じる（起動しない画面・進捗の小窓の「閉じる」）。ふだんの閉じ方（確認つき）を通る
#[tauri::command]
fn close_window(window: WebviewWindow) {
    let _ = window.close();
}

// ---------- 終わり方 ----------
/// 窓の × を押した。**画面の「終了」と同じ確認を通る**（保存していない設定・実行中の取り出しがあれば訊く）
fn on_close_requested(handle: AppHandle, window: WebviewWindow, app: Arc<App>) {
    if CONFIRMING.load(SeqCst) {
        let _ = window.unminimize();
        let _ = window.set_focus();
        return;
    }
    // まず画面に頼む（保存していない設定の確認もできる）。受け取ったと返事が無ければ、exe が自分で確かめる
    CLOSE_ACK.store(false, SeqCst);
    let _ = window.eval("window.__rneCloseRequested ? window.__rneCloseRequested() : 0");
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(1500));
        if !CLOSE_ACK.load(SeqCst) {
            confirm_close(handle, window, app);
        }
    });
}

/// 画面が答えないとき、exe が自分で確かめる（実行中なら「終了しますか」）
#[cfg_attr(not(windows), allow(unused_variables))]
fn confirm_close(handle: AppHandle, window: WebviewWindow, app: Arc<App>) {
    if CONFIRMING.swap(true, SeqCst) {
        return;
    }
    let quit = !app.state.running() || {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = handle.run_on_main_thread(move || {
            let ask = AsyncMessageDialog::new()
                .set_description("実行中です。中断して終了しますか？")
                .set_title(TITLE)
                .set_level(MessageLevel::Warning)
                .set_buttons(MessageButtons::OkCancelCustom(QUIT_YES.into(), QUIT_NO.into()));
            // 本体の窓の持ち物にする。しないと後ろに隠れて、× が効かないように見える
            #[cfg(windows)]
            let ask = ask.set_parent(&window);
            let _ = tx.send(ask.show());
        });
        rx.recv().is_ok_and(|answer| chose_quit(&tauri::async_runtime::block_on(answer)))
    };
    if quit {
        app.request_shutdown("窓を閉じた");
    }
    CONFIRMING.store(false, SeqCst);
}

const QUIT_YES: &str = "中断して終了する";
const QUIT_NO: &str = "やめる";

/// 確かめの窓で「終了する」を押したか。**はっきり「終了する」のときだけ真。**
/// 窓が出せなかった・× で閉じた・知らない答え は、どれも「やめる」（実行中の取り出しを黙って止めない）
fn chose_quit(answer: &MessageDialogResult) -> bool {
    match answer {
        MessageDialogResult::Custom(label) => label == QUIT_YES,
        // ボタンの名前を出せない環境では OK / キャンセルで返る
        MessageDialogResult::Ok => true,
        _ => false,
    }
}

/// 窓を出せるか（WebView2 が入っているか）。出せないなら理由
fn webview_error() -> Option<String> {
    tauri::webview_version().err().map(|e| e.to_string())
}

fn cannot_open(paths: &AppPaths, reason: &str) -> i32 {
    control::emit_error(&paths.app_id, "desktop", "internal", &format!("窓を開けませんでした: {reason}"));
    crate::notify(&format!(
        "RNE Converter の窓を開けませんでした。\n\n{reason}\n\n\
         Microsoft Edge WebView2 ランタイムが入っていない PC では、窓は使えません。\n\
         ブラウザ版（Start.vbs）を使ってください。機能は同じです。"
    ));
    1
}

/// 引数なしの起動。窓を閉じるまで戻らない
pub fn run(paths: AppPaths) -> i32 {
    if let Some(e) = webview_error() {
        return cannot_open(&paths, &e);
    }
    let lock = match InstanceLock::acquire(&paths.runtime, "desktop") {
        Ok(l) => l,
        Err(e) => {
            let m = format!("データの場所に書けません: {e}");
            control::emit_error(&paths.app_id, "desktop", "data_unavailable", &m);
            crate::notify(&m);
            return 1;
        }
    };
    let blocked = lock.is_none();
    if blocked && control::launcher() {
        // ランチャー管理下では、理由の窓も出さない
        let other = instance::holder(&paths.runtime);
        if other.is_some_and(|i| i["kind"] == "browser") || paths.runtime.join("web.lock").exists() {
            control::emit_error(&paths.app_id, "desktop", "already_running_other_mode", "ブラウザ版の RNE Converter が動いています。ブラウザ版を終了してから開いてください。");
            return 5;
        }
        return crate::control::reused(&paths, "desktop");
    }
    if blocked && instance::holder(&paths.runtime).is_some_and(|i| i["kind"] == "desktop") {
        return 0; // ほかの窓が動いている（前に出すのは other_window_is_open と single-instance の仕事）
    }
    // 前回の stop.bat の頼みが残っていたら捨てる（起動したとたんに終わらないように）
    if !blocked {
        instance::take_stop_request(&paths.runtime);
    }
    let for_error = paths.clone();
    let app = App::new(paths, Mode::Desktop, 0.0, buildinfo::current());
    let (for_page, for_close, for_setup, for_exit) = (app.clone(), app.clone(), app.clone(), app.clone());

    let is_trial = trial::is_trial(&app.paths);
    let mut ctx: tauri::Context<Wry> = tauri::generate_context!();
    let mut builder = tauri::Builder::<Wry>::default();
    if is_trial {
        // 本番の窓とは別のアプリにする（本番の窓が前に出て終わったり、画面の記憶が混ざったりしないように）
        ctx.config_mut().identifier.push_str(".trial");
    } else {
        // 2 つ目を開こうとしたら、開いている窓を前に出すだけ
        builder = builder.plugin(tauri_plugin_single_instance::init(|h, _args, _cwd| {
            if let Some(w) = h.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
        }));
    }
    let built = builder
        .register_asynchronous_uri_scheme_protocol(SCHEME, move |_ctx, request, responder| {
            let app = for_page.clone();
            // 要求ごとに別のスレッドで答える（画面は 1 秒ごとの状態・操作・静的ファイルを同時に出す）
            thread::spawn(move || {
                responder.respond(if blocked {
                    let hint = "ブラウザ版とデスクトップ版は同時に使えません。\n\
                                ブラウザの画面で「終了」を押してから、もう一度デスクトップ版を開いてください。\n\
                                （ブラウザの画面が見当たらないときは stop.bat で終了できます）";
                    page(200, "text/html; charset=utf-8", pages::blocked("ブラウザ版の RNE Converter が動いています", hint))
                } else {
                    answer(&app, request)
                })
            });
        })
        .invoke_handler(tauri::generate_handler![close_ack, close_window])
        .on_window_event(move |window, event| {
            if let WindowEvent::Resized(_) = event {
                for_close.minimized(window.is_minimized().unwrap_or(false));
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                if !blocked {
                    api.prevent_close();
                    if let Some(w) = window.app_handle().get_webview_window("main") {
                        on_close_requested(window.app_handle().clone(), w, for_close.clone());
                    }
                }
            }
        })
        .setup(move |t| {
            if !blocked {
                let h = t.handle().clone();
                for_setup.on_stop(move || h.exit(0));
                for_setup.watch_control();
                log::info!(target: LOG, "デスクトップ版の画面を開始しました（ポートは使いません。pid={}）", std::process::id());
            }
            let made = WebviewWindowBuilder::new(t, "main", WebviewUrl::External(app_url("/")))
                .title(if is_trial { format!("{TITLE}（試し）") } else { TITLE.into() })
                .inner_size(1280.0, 860.0)
                .min_inner_size(900.0, 600.0)
                .center()
                // アプリの外のページは窓の中で開かない
                .on_navigation(is_app_url)
                .build();
            match made {
                Ok(w) if !blocked => for_setup.on_poke(move || {
                    let _ = w.eval("window.__rnePoll ? window.__rnePoll() : 0");
                }),
                Ok(_) => {}
                Err(e) => {
                    let rc = cannot_open(&for_setup.paths, &e.to_string());
                    logsetup::flush();
                    std::process::exit(rc);
                }
            }
            Ok(())
        })
        .build(ctx);
    let built = match built {
        Ok(b) => b,
        Err(e) => return cannot_open(&for_error, &e.to_string()),
    };
    let rc = built.run_return(move |_, event| {
        if let RunEvent::Exit = event {
            for_exit.stop_job(); // OS の終了（ログオフなど）で閉じた時も、SymNavi などを残さない
        }
    });
    if !blocked {
        let why = app.reason();
        log::info!(target: LOG, "デスクトップ版の画面を終了しました（{}）", if why.is_empty() { "窓を閉じた" } else { &why });
    }
    drop(lock);
    rc
}

type Work = Box<dyn FnOnce(Arc<dyn Reporter>) -> i32 + Send>;

/// すぐ実行し、進捗だけを小さな窓で見せる（`--ui`）。窓を出せなければコンソールの表示で実行する
pub fn run_with_progress(title: &str, hint: &str, work: Work) -> i32 {
    if let Some(e) = webview_error() {
        log::warn!(target: LOG, "窓を出せないため、コンソールの表示で実行します（{e}）");
        return work(Arc::new(ConsoleReporter::default()));
    }
    let state = Arc::new(JobState::default());
    let rc = Arc::new(AtomicI32::new(1));
    let (html, shown, for_close) = (pages::progress(title, hint), state.clone(), state.clone());
    let (title, out) = (title.to_string(), rc.clone());
    state.try_start("ui");
    let built = tauri::Builder::<Wry>::default()
        .register_uri_scheme_protocol(SCHEME, move |_ctx, req| match req.uri().path() {
            "/progress" => page(200, "application/json", dumps(&shown.snapshot())),
            _ => page(200, "text/html; charset=utf-8", html.clone()),
        })
        .invoke_handler(tauri::generate_handler![close_ack, close_window])
        .on_window_event(move |_, event| {
            // 終わるまでは閉じない（途中で閉じて、書きかけで止まらないように）
            if let WindowEvent::CloseRequested { api, .. } = event {
                if for_close.running() {
                    api.prevent_close();
                }
            }
        })
        .setup(move |t| {
            let made = WebviewWindowBuilder::new(t, "progress", WebviewUrl::External(app_url("/")))
                .title(title)
                .inner_size(560.0, 270.0)
                .resizable(false)
                .center()
                .on_navigation(is_app_url)
                .build();
            let shown = made.is_ok();
            if let Err(e) = made {
                log::warn!(target: LOG, "窓を出せないため、コンソールの表示で実行します（{e}）");
            }
            let h = t.handle().clone();
            thread::spawn(move || {
                let r = work(Arc::new(WebReporter { state: state.clone(), console: ConsoleReporter::default() }));
                out.store(r, SeqCst);
                state.finish(r);
                if !shown {
                    h.exit(r);
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!());
    match built {
        Ok(b) => drop(b.run_return(|_, e| {
            if let RunEvent::Exit = e {
                procs::kill_children();
            }
        })),
        Err(e) => log::error!(target: LOG, "窓を出せません: {e}"),
    }
    rc.load(SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 画面の宛先はosで決まる() {
        let url = app_url("/api/status?since=0");
        assert!(is_app_url(&url) && url.as_str().ends_with("/api/status?since=0"));
        for u in ["http://127.0.0.1:8741/", "https://example.com/", "http://app.localhost.evil.example/"] {
            assert!(!is_app_url(&u.parse().unwrap()), "{u}");
        }
    }

    #[test]
    fn 終了の確かめは終了するを押したときだけ終わる() {
        assert!(chose_quit(&MessageDialogResult::Custom(QUIT_YES.into())));
        assert!(chose_quit(&MessageDialogResult::Ok));
        for a in [MessageDialogResult::Custom(QUIT_NO.into()), MessageDialogResult::Cancel, MessageDialogResult::No, MessageDialogResult::Custom("".into())] {
            assert!(!chose_quit(&a));
        }
    }
}
