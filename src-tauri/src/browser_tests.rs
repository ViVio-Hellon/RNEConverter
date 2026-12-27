//! ブラウザ版を実際に立てて、HTTP で確かめる

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::thread::JoinHandle;

use super::*;

pub const SEC: Duration = Duration::from_secs(1);

pub struct Bench {
    pub dir: PathBuf,
    pub paths: AppPaths,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn bench() -> Bench {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!("rne_browser_{}_{}", std::process::id(), N.fetch_add(1, SeqCst)));
    let root = dir.join("app");
    std::fs::create_dir_all(root.join("config")).unwrap();
    std::fs::create_dir_all(root.join("rne")).unwrap();
    std::fs::create_dir_all(dir.join("share")).unwrap();
    let cfg = json!({"app_id": "RNEWebTest", "extract": {"mode": "tsv_dir", "rne_dir": "{APP_ROOT}/rne", "tsv_dir": "{APP_ROOT}/rne"},
                     "output": {"save_dir": dir.join("share")}, "symnavi": {"server": "SRV"}});
    std::fs::write(root.join("config/settings.json"), dumps(&cfg)).unwrap();
    std::fs::write(root.join("config/rne_list.json"), r#"[{"rne": "A.RNE", "output": "A"}]"#).unwrap();
    let paths = AppPaths::new(root, "RNEWebTest", Some(dir.join("local"))).ensure().unwrap();
    Bench { dir, paths }
}

pub struct Running {
    pub app: Arc<App>,
    th: Option<JoinHandle<i32>>,
}

impl Running {
    pub fn url(&self) -> String {
        self.app.url()
    }
    pub fn join(&mut self) -> i32 {
        let th = self.th.take().unwrap();
        assert!(wait_until(SEC * 20, SEC / 50, || th.is_finished()), "サーバーが終わらない");
        th.join().unwrap()
    }
    pub fn stop(mut self) {
        self.app.request_shutdown("test");
        assert_eq!(self.join(), 0);
    }
}

pub fn opts(build: &str) -> Opts {
    Opts { open_browser: Some(false), port: Some(0), build: Some(build.into()), ready: Some(Arc::default()) }
}

pub fn start(b: &Bench, build: &str) -> Running {
    let o = opts(build);
    let slot = o.ready.clone().unwrap();
    let p = b.paths.clone();
    let th = std::thread::spawn(move || serve(&p, o));
    assert!(wait_until(SEC * 20, SEC / 50, || slot.lock().unwrap().is_some() || th.is_finished()));
    let app = slot.lock().unwrap().take().expect("起動しない");
    Running { app, th: Some(th) }
}

fn health(url: &str) -> Value {
    probe(url, "RNEWebTest", SEC * 2).expect("応答しない")
}

fn stop_running(p: &AppPaths) -> i32 {
    crate::control::stop(p, true, &Default::default()).1
}

#[test]
fn 立てて頼んで終わる() {
    let b = bench();
    let mut r = start(&b, "x");
    let url = r.url();
    assert_eq!((&health(&url)["mode"], &health(&url)["ready"]), (&json!("browser"), &json!(true)));
    assert_eq!(call(&url, "GET", "/api/status", "", "", SEC * 2).unwrap().0, 403);
    assert_eq!(call(&url, "GET", "/api/status?since=0", &r.app.token, "", SEC * 2).unwrap().0, 200);
    assert_eq!(call(&url, "POST", "/api/run", &r.app.token, &"x".repeat(MAX_BODY + 1), SEC * 5).unwrap().0, 400);
    // 実行中は終わらせない。中断してよいと言われたら終わる
    r.app.state.try_start("t").unwrap();
    assert_eq!(call(&url, "POST", "/api/shutdown", &r.app.token, "{}", SEC * 2).unwrap().0, 409);
    // 使い回しの接続が開いたままでも終わる
    let _open = TcpStream::connect(url.strip_prefix("http://").unwrap().trim_end_matches('/')).unwrap();
    assert_eq!(stop_running(&b.paths), 0);
    assert_eq!(r.join(), 0);
    assert_eq!(r.app.reason(), "stop.bat");
    for f in ["server.json", "web.lock", "instance.json"] {
        assert!(!b.paths.runtime.join(f).exists(), "{f}");
    }
    assert_eq!(stop_running(&b.paths), 0); // 動いていなければ何もしない
}

#[test]
fn 二つ目の起動は動いている画面を使う() {
    let b = bench();
    let r = start(&b, "x");
    assert_eq!(serve(&b.paths, opts("x")), 0);
    assert_eq!(health(&r.url())["instance"], r.app.instance.as_str()); // 元のサーバーは生きている
    r.stop();
}

#[test]
fn 古い版の画面は終わらせて入れ替える() {
    let b = bench();
    let mut old = start(&b, "old");
    // 実行中は入れ替えない
    old.app.state.try_start("t").unwrap();
    assert_eq!(serve(&b.paths, opts("new")), 0);
    assert_eq!(health(&old.url())["build"], "old");
    old.app.state.finish(0);
    // 保存していない変更がある間も入れ替えない
    let say = |dirty: &str| {
        let q = Request { method: "GET".into(), path: "/api/status".into(), query: String::new(), body: vec![],
            headers: [("host", old.url().trim_start_matches("http://").trim_end_matches('/')), ("x-app-token", &old.app.token), ("x-tab-id", "t"), ("x-dirty", dirty)].map(|(k, v)| (k.into(), v.into())).to_vec() };
        assert_eq!(web::handle(&old.app, &q).status, 200);
    };
    say("1");
    assert_eq!(serve(&b.paths, opts("new")), 0);
    assert_eq!(health(&old.url())["build"], "old");
    say("0");
    let new = start(&b, "new");
    assert_eq!(old.join(), 0);
    assert_eq!(health(&new.url())["build"], "new");
    // 入れ替えた後も、デスクトップ版とは同時に動かない
    assert!(InstanceLock::acquire(&b.paths.runtime, "desktop").unwrap().is_none());
    new.stop();
}

#[test]
fn 放っておいたら終わる() {
    let b = bench();
    let mut r = start(&b, "x");
    assert!(!r.app.watch_once(now()));
    assert!(!r.app.watch_once(now() + 12.0 * 3600.0 - 60.0)); // 大きく飛んだ = スリープ。数え直す
    let mut t = now() + 12.0 * 3600.0 - 60.0;
    let end = t + 12.0 * 3600.0;
    while t <= end {
        t += 60.0;
        if r.app.watch_once(t) {
            break;
        }
    }
    assert!(t > end - 1.0);
    assert_eq!((r.join(), r.app.reason().as_str()), (0, "idle"));
}

/// 応答しない「前回の画面」の代わり: 眠るだけのプロセス
pub fn hung(b: &Bench) -> Child {
    let mut c = if cfg!(windows) { Command::new("ping") } else { Command::new("sleep") };
    c.args(if cfg!(windows) { &["-n", "60", "127.0.0.1"][..] } else { &["60"][..] });
    let c = c.stdout(Stdio::null()).spawn().unwrap();
    std::thread::sleep(SEC / 5);
    write_records(b, &json!({"pid": c.id(), "time": rneconverter_core::pyfmt::iso_now(), "started": sys::process_started(c.id())}));
    c
}

fn write_records(b: &Bench, lock: &Value) {
    std::fs::write(b.paths.runtime.join("web.lock"), dumps(lock)).unwrap();
    std::fs::write(b.paths.runtime.join("server.json"), r#"{"url": "http://127.0.0.1:9/"}"#).unwrap();
}

#[test]
fn 応答しない画面は片付ける() {
    let b = bench();
    let mut c = hung(&b);
    assert_eq!(stop_running(&b.paths), 0);
    assert!(wait_until(SEC * 5, SEC / 50, || c.try_wait().unwrap().is_some())); // 終わらせた
    assert!(!b.paths.runtime.join("web.lock").exists() && !b.paths.runtime.join("server.json").exists());
    // 持ち主がもういない記録（強制終了・PC の再起動の後）
    write_records(&b, &json!({"pid": 999999, "time": "2026-11-01T09:00:00"}));
    assert_eq!(stop_running(&b.paths), 0);
    assert!(!b.paths.runtime.join("web.lock").exists());
    // 番号だけ同じ別のプロセスは終わらせない
    let mut c = hung(&b);
    write_records(&b, &json!({"pid": c.id(), "time": "x", "started": 1000.0}));
    assert_eq!(stop_running(&b.paths), 0);
    assert!(c.try_wait().unwrap().is_none());
    c.kill().unwrap();
    c.wait().unwrap();
}

#[test]
fn 応答しない画面があっても起動し直せる() {
    let b = bench();
    let mut c = hung(&b);
    let r = start(&b, "x");
    assert!(wait_until(SEC * 5, SEC / 50, || c.try_wait().unwrap().is_some()));
    assert_eq!(health(&r.url())["build"], "x");
    r.stop();
}

#[test]
fn 変換中かもしれない応答しない画面は_起動し直しでも落とさない() {
    let b = bench();
    let mut c = hung(&b);
    let lock = json!({"pid": c.id(), "started": sys::process_started(c.id())});
    std::fs::write(b.paths.runtime.join("app.lock"), dumps(&lock)).unwrap();
    assert_eq!(serve(&b.paths, opts("x")), 3);
    assert!(c.try_wait().unwrap().is_none());
    c.kill().unwrap();
    c.wait().unwrap();
}

#[test]
fn 窓が動いていればブラウザ版は起動しない() {
    let b = bench();
    let lock = InstanceLock::acquire(&b.paths.runtime, "desktop").unwrap().unwrap();
    assert_eq!(serve(&b.paths, opts("x")), 5);
    drop(lock);
}

#[test]
fn 前の番号が使用中でも空いた番号で動く() {
    let b = bench();
    // 前の版の番号（8741〜8745）を塞ぐ。もうほかのアプリが使っていれば、それでよい
    let _busy: Vec<_> = (8741..8746).map(|n| TcpListener::bind(("127.0.0.1", n))).collect();
    let mut o = opts("x");
    o.port = None; // ふだんの起動
    let slot = o.ready.clone().unwrap();
    let p = b.paths.clone();
    let th = std::thread::spawn(move || serve(&p, o));
    assert!(wait_until(SEC * 10, SEC / 50, || slot.lock().unwrap().is_some()));
    let app = slot.lock().unwrap().take().unwrap();
    let port: u16 = app.url().trim_start_matches("http://127.0.0.1:").trim_end_matches('/').parse().unwrap();
    assert!(port != 0 && !(8741..8746).contains(&port));
    assert_eq!(health(&app.url())["ready"], true);
    app.request_shutdown("t");
    assert_eq!(th.join().unwrap(), 0);
}
