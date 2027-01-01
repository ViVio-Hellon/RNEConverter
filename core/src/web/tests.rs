//! 画面の API の試験。複数タブ = 同じツールに複数の画面が同時に問い合わせる状況として試す。
//! 通信（ポート・多重起動・終了）を通した試験は src-tauri 側にある。

use std::path::{Path, PathBuf};

use super::*;
use crate::testutil::{fixture, tmp};

struct Bench {
    base: PathBuf,
    root: PathBuf,
    share: PathBuf,
    app: Arc<App>,
}

struct Tab {
    app: Arc<App>,
    id: &'static str,
}

fn enc(s: &str) -> String {
    s.bytes().map(|b| format!("%{b:02X}")).collect()
}

impl Tab {
    fn raw(&self, method: &str, path: &str, body: Option<&Value>, token: &str, host: &str) -> Response {
        let (p, q) = path.split_once('?').unwrap_or((path, ""));
        let headers = vec![("host".into(), host.into()), ("x-app-token".into(), token.into()), ("x-tab-id".into(), self.id.into())];
        handle(&self.app, &Request { method: method.into(), path: p.into(), query: q.into(), headers, body: body.map(dumps).unwrap_or_default().into_bytes() })
    }
    fn json(r: Response) -> (u16, Value) {
        (r.status, serde_json::from_slice(&r.body).unwrap_or(Value::Null))
    }
    fn get(&self, path: &str) -> (u16, Value) {
        Self::json(self.raw("GET", path, None, &self.app.token, "127.0.0.1:0"))
    }
    fn post(&self, path: &str, body: &Value) -> (u16, Value) {
        Self::json(self.raw("POST", path, Some(body), &self.app.token, "127.0.0.1:0"))
    }
    fn wait_done(&self) -> Value {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(30) {
            let s = self.get("/api/status?since=0").1;
            if s["running"] == false {
                return s;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        panic!("実行が終わらない");
    }
}

fn bench(name: &str) -> Bench {
    let base = tmp(name);
    let (root, share) = (base.join("app"), base.join("share"));
    for d in [root.join("config"), root.join("rne"), share.clone()] {
        std::fs::create_dir_all(d).unwrap();
    }
    for n in ["A", "B"] {
        std::fs::copy(fixture("SAMPLE.tsv"), root.join(format!("rne/{n}.tsv"))).unwrap();
        std::fs::write(root.join(format!("rne/{n}.RNE")), "x").unwrap();
    }
    let cfg = json!({
        "app_id": "RNEWebTest", "server": {"idle_exit_minutes": 30},
        "extract": {"mode": "tsv_dir", "rne_dir": "{APP_ROOT}/rne", "tsv_dir": "{APP_ROOT}/rne"},
        "output": {"save_dir": share, "replace_wait_sec": 0, "also_write_csv": true, "also_write_parquet": true},
        "symnavi": {"exe": "C:/NAVICL/bin/SymNavi.exe", "server": "SRV"},
    });
    std::fs::write(root.join("config/settings.json"), dumps(&cfg)).unwrap();
    let list = json!([{"enabled": true, "rne": "A.RNE", "output": "A", "key_columns": ["引当番号"]}, {"enabled": true, "rne": "B.RNE", "output": "B"}]);
    std::fs::write(root.join("config/rne_list.json"), dumps(&list)).unwrap();
    let paths = AppPaths::new(&root, "RNEWebTest", Some(base.join("local"))).ensure().unwrap();
    let app = App::new(paths, Mode::Browser, 1800.0, "b".into());
    app.mark_ready();
    Bench { app, base, root, share }
}

impl Bench {
    fn tabs(&self) -> (Tab, Tab) {
        (Tab { app: self.app.clone(), id: "t1" }, Tab { app: self.app.clone(), id: "t2" })
    }
    fn slow(&self, ms: u64) {
        self.app.slow_ms.store(ms, SeqCst);
    }
}

fn read(p: &Path) -> Vec<u8> {
    std::fs::read(p).unwrap()
}

// ---------- 自動で終わる条件（ブラウザ版） ----------
#[test]
fn スリープしていた間は数えない() {
    let a = bench("idle1").app;
    let t = 1_000_000.0;
    a.session.lock().unwrap().last_seen = t;
    assert_eq!(a.idle_check(t + 15.0), None);
    // 2 時間スリープ。戻った直後は終わらず、そこから数え直す
    let woke = t + 7200.0;
    assert_eq!(a.idle_check(woke), None);
    let k = (1..1000).find(|k| a.idle_check(woke + 15.0 * *k as f64) == Some("idle")).unwrap();
    assert!(15 * k > 30 * 60 && 15 * k < 31 * 60);
}

#[test]
fn 画面を全部閉じたら猶予のあとに終わる() {
    let a = bench("idle2").app;
    let t = 2_000_000.0;
    a.session.lock().unwrap().last_tick = Some(t);
    a.seen("A", t, None, false);
    a.bye("A", t);
    assert_eq!(a.idle_check(t + 60.0), None); // 再読み込みの間は待つ
    assert_eq!(a.idle_check(t + 135.0), Some("closed"));
    // 猶予のうちに開き直したら終わらない
    a.bye("A", t + 135.0);
    a.seen("B", t + 140.0, None, false);
    assert_eq!(a.idle_check(t + 150.0), None);
    assert_eq!(a.idle_check(t + 235.0), None);
    assert_eq!(a.idle_check(t + 320.0), None);
}

#[test]
fn 実行中は終わらない() {
    let a = bench("idle3").app;
    let t = 4_000_000.0;
    a.session.lock().unwrap().last_seen = t - 36000.0;
    a.state.try_start("x").unwrap();
    assert_eq!(a.idle_check(t), None);
}

// ---------- 安全 ----------
#[test]
fn ほかのサイトやトークンの無い要求を通さない() {
    let b = bench("guard");
    let (t, _) = b.tabs();
    let (code, h) = Tab::json(t.raw("GET", "/api/health", None, "", "127.0.0.1:0"));
    assert_eq!((code, &h["app_id"], &h["ready"], &h["mode"]), (200, &json!("RNEWebTest"), &json!(true), &json!("browser")));
    let (code, r) = Tab::json(t.raw("GET", "/api/status", None, "", "127.0.0.1:0"));
    assert_eq!((code, &r["reload"]), (403, &json!(true)));
    for p in ["/api/health", "/", "/api/status", "/app.js"] {
        assert_eq!(t.raw("GET", p, None, &b.app.token, "evil.example:0").status, 403, "{p}");
    }
    for p in ["/api/run", "/api/bye", "/api/shutdown"] {
        assert_eq!(t.raw("POST", p, Some(&json!({"token": b.app.token})), &b.app.token, "evil.example:0").status, 403, "{p}");
        assert_eq!(t.raw("POST", p, Some(&json!({})), "", "localhost:0").status, 403, "{p}");
    }
    let html = t.raw("GET", "/", None, "", "localhost:0");
    let text = String::from_utf8(html.body).unwrap();
    assert!(text.contains(&format!("content=\"{}\"", b.app.token)) && !text.contains("{{"));
    let csp = &html.headers.iter().find(|h| h.0 == "Content-Security-Policy").unwrap().1;
    assert!(csp.contains("connect-src 'self';"));
    assert_eq!(t.raw("GET", "/../config/settings.json", None, "", "localhost:0").status, 404);
    assert_eq!(t.raw("PUT", "/", None, "", "localhost:0").status, 405);
    let big = json!({"x": "a".repeat(MAX_BODY)});
    assert_eq!(t.post("/api/run", &big).0, 400);
    assert_eq!(t.get("/api/nai").0, 404);
}

#[test]
fn 準備が終わるまでは待機画面だけを返す() {
    let b = bench("wait");
    let a = App::new(b.app.paths.clone(), Mode::Browser, 0.0, "b".into());
    let t = Tab { app: a.clone(), id: "t" };
    a.boot("設定を確認しています", 60);
    let page = |t: &Tab| String::from_utf8(t.raw("GET", "/", None, "", "127.0.0.1:0").body).unwrap();
    assert!(page(&t).contains("起動しています") && !page(&t).contains(&a.token));
    let h = t.get("/api/health").1;
    assert_eq!((&h["ready"], &h["stage"], &h["pct"]), (&json!(false), &json!("設定を確認しています"), &json!(60)));
    assert_eq!((t.get("/api/status").0, t.post("/api/run", &json!({})).0), (503, 503));
    assert_eq!(t.raw("GET", "/", None, "", "evil.example:0").status, 403);
    a.mark_ready();
    assert!(page(&t).contains(&a.token) && t.get("/api/health").1["ready"] == true);
}

// ---------- 止めてよいか（連携契約 v1 §5・§6） ----------
#[test]
fn 未保存の間は止めず_放っておいても終わらない() {
    let b = bench("dirty");
    let (a, t) = (&b.app, now());
    let head = |dirty: &str| Request {
        method: "POST".into(), path: "/api/client".into(), query: String::new(), body: b"{}".to_vec(),
        headers: [("host", "127.0.0.1:0"), ("x-app-token", &a.token), ("x-tab-id", "t1"), ("x-dirty", dirty)].map(|(k, v)| (k.into(), v.into())).to_vec(),
    };
    assert_eq!(handle(a, &head("0")).status, 200);
    assert_eq!(a.stop_blocker(t), None); // 画面を開いただけなら止めてよい
    handle(a, &head("1"));
    b.tabs().0.get("/api/status?since=0"); // 有無を言わない要求では変わらない
    assert!(a.stop_blocker(t).unwrap().contains("保存していない"));
    assert!(a.try_quit(false, "t").is_err() && !a.stopping.load(SeqCst));
    assert_eq!(b.tabs().1.post("/api/shutdown", &json!({"if_idle": true})).0, 409);
    // 12 時間たっても、全部閉じたことになっていなければ終わらない
    let mut at = t;
    while at < t + 13.0 * 3600.0 {
        at += 60.0;
        assert_eq!(a.idle_check(at), None);
    }
    // 保存したら止めてよい。そこから数え直して終わる
    handle(a, &head("0"));
    assert_eq!(a.stop_blocker(now()), None);
    a.session.lock().unwrap().last_seen = at;
    assert_eq!((1..=31).find_map(|k| a.idle_check(at + 60.0 * k as f64)), Some("idle"));
}

#[test]
fn 未保存のまま画面を閉じたら捨てたとみなして終わる() {
    let b = bench("dirtybye");
    let t = 3_000_000.0;
    b.app.session.lock().unwrap().last_tick = Some(t);
    b.app.seen("A", t, Some(true), false);
    b.app.seen("B", t, None, false);
    b.app.bye("B", t);
    assert_eq!(b.app.idle_check(t + 80.0), None);
    b.app.bye("A", t + 80.0);
    assert_eq!(b.app.idle_check(t + 150.0), None);
    assert_eq!(b.app.idle_check(t + 210.0), Some("closed"));
}

#[test]
fn 変換中は画面を閉じても終わらない() {
    let b = bench("runbye");
    let t = 5_000_000.0;
    b.app.session.lock().unwrap().last_tick = Some(t);
    b.app.seen("A", t, None, false);
    b.app.bye("A", t);
    b.app.state.try_start("x").unwrap();
    for k in 1..20 {
        assert_eq!(b.app.idle_check(t + 60.0 * k as f64), None);
    }
    assert!(b.app.stop_blocker(t).unwrap().contains("変換を実行中"));
    assert!(!b.app.watch_once(t + 1200.0));
    b.app.state.finish(0);
    assert_eq!((21..30).find_map(|k| b.app.idle_check(t + 60.0 * k as f64)), Some("closed"));
}

#[test]
fn 画面が答えなければ止めない() {
    let b = bench("silent");
    let t = now();
    b.app.seen("A", t, Some(false), false);
    assert_eq!(b.app.stop_blocker(t + SILENT_SEC - 1.0), None);
    assert!(b.app.stop_blocker(t + SILENT_SEC + 1.0).unwrap().contains("分かりません"));
    // ブラウザが眠らせた画面は、眠る前の知らせを信じる
    let sleep = |dirty| b.tabs().0.raw("POST", "/api/bye", Some(&json!({"token": b.app.token, "tab": "A", "asleep": true, "dirty": dirty})), "", "127.0.0.1:0").status;
    assert_eq!(sleep(false), 200);
    assert_eq!(b.app.stop_blocker(now() + 9999.0), None);
    sleep(true);
    assert!(b.app.stop_blocker(now() + 9999.0).unwrap().contains("保存していない"));
    // 窓: 画面がまだ 1 度もつながっていない・読み直して前の画面が無くなった
    let d = App::new(b.app.paths.clone(), Mode::Desktop, 0.0, "b".into());
    // ページそのものの要求には、画面の番号が付かない
    let get = |p: &str| Tab { app: d.clone(), id: if p == "/" { "" } else { "w" } }.raw("GET", p, None, &d.token, "app.localhost").status;
    assert!(d.unheard(now()) && d.stop_blocker(now()).is_none()); // 待ってみるが、入力のしようが無いので止めてよい
    assert_eq!((get("/"), d.is_ready()), (200, false));
    assert_eq!((get("/api/status"), d.is_ready()), (200, true)); // つながって初めて「準備ができた」
    assert_eq!(d.stop_blocker(now()), None);
    assert!(!d.unheard(now()));
    d.seen("w", now(), Some(true), false);
    get("/"); // 読み直すと、前の画面の未保存はもう無い。遅れて届いても数えない
    d.seen("w", now(), Some(true), false);
    assert!(d.unheard(now()) && d.stop_blocker(now()).is_none());
}

#[test]
fn 閉じた画面は_あとから知らせが届いても数え直さない() {
    let t = 6_000_000.0;
    for (name, late_first) in [("late1", false), ("late2", true)] {
        let a = bench(name).app;
        a.session.lock().unwrap().last_tick = Some(t);
        a.seen("A", t, Some(false), false);
        if late_first { a.seen("A", t, Some(false), true) }
        a.bye("A", t);
        if !late_first { a.seen("A", t + 1.0, Some(true), true) } // 未保存の印が付いていても、閉じた画面のもの
        a.bye("A", t + 60.0); // 二重に届いても、待つ長さは延びない
        assert_eq!(a.idle_check(t + 60.0), None);
        assert_eq!(a.idle_check(t + 121.0), Some("closed"));
    }
    // 2 つ開いて 1 つだけ閉じた。再読み込み・「戻る」で戻った画面（新しい番号）も、開いていると数える
    let a = bench("late3").app;
    a.session.lock().unwrap().last_tick = Some(t);
    a.seen("A", t, None, false);
    a.seen("B", t, None, false);
    a.bye("A", t);
    a.seen("A", t, None, true);
    assert!((1..20).all(|k| a.idle_check(t + 60.0 * k as f64).is_none()));
    a.bye("B", t + 1200.0);
    a.seen("B2", t + 1201.0, None, false);
    assert!((1..20).all(|k| a.idle_check(t + 1200.0 + 60.0 * k as f64).is_none()));
}

#[test]
fn 裏の画面は最後の知らせを信じ_答えを待つ長さには限りがある() {
    let a = bench("away").app;
    a.seen("A", now() - 1000.0, Some(false), true);
    assert!(a.unheard(now()) && a.stop_blocker(now()).is_none());
    a.seen("A", now() - 1000.0, Some(false), false); // 表なのに答えない
    let t0 = Instant::now();
    a.wait_answer(Duration::from_millis(600));
    assert!(t0.elapsed() >= Duration::from_millis(600) && a.stop_blocker(now()).unwrap().contains("分かりません"));
    // 窓を最小化したあとで答えていれば、その時の状態を信じる。戻したら、もう信じない
    a.minimized(true);
    a.session.lock().unwrap().minimized_at = Some(now() - 1001.0);
    assert!(a.stop_blocker(now()).is_none());
    a.session.lock().unwrap().minimized_at = Some(now() - 900.0); // 最小化より前から答えていない
    assert!(a.stop_blocker(now()).is_some());
    a.minimized(false);
    assert!(a.stop_blocker(now()).is_some());
    // 頼まれて答えれば、すぐ決まる。未保存なら断る
    let b = a.clone();
    a.on_poke(move || b.seen("A", now(), Some(true), false));
    let t0 = Instant::now();
    a.wait_answer(ANSWER_WAIT);
    assert!(t0.elapsed() < ANSWER_WAIT && a.stop_blocker(now()).unwrap().contains("保存していない"));
}

/// 強制終了で変換を中断しても、作りかけが完成品の名前で残らない
#[test]
fn 強制終了で作りかけを完成品にしない() {
    let b = bench("forcekill");
    let (t, _) = b.tabs();
    let names = || { let mut v: Vec<_> = std::fs::read_dir(&b.share).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect(); v.sort(); v };
    t.post("/api/run", &json!({}));
    t.wait_done();
    let before: Vec<_> = names().iter().map(|n| (n.clone(), read(&b.share.join(n)))).collect();
    assert_eq!(before.len(), 6);
    let rows = |p: &std::path::Path| {
        let q = crate::store::parquet_check::read_parquet(p).unwrap();
        format!("{:?}", q.columns)
    };
    let good = rows(&b.share.join("A.parquet"));
    assert!(good.len() > 100);
    for ms in [0, 20, 60, 150] {
        t.post("/api/run", &json!({}));
        std::thread::sleep(Duration::from_millis(ms));
        b.app.stop_job(); // 終わる時に必ず通るところ
        assert_eq!(names(), before.iter().map(|x| x.0.clone()).collect::<Vec<_>>(), "一時ファイルや印が残っている");
        for n in names() {
            let p = b.share.join(&n);
            if n.ends_with(".sqlite3") {
                let c = rusqlite::Connection::open(&p).unwrap();
                assert_eq!(c.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
            } else if n.ends_with(".parquet") {
                // 生成のたびに変わる情報（時刻など）が入るので、長さではなく、最後まで読めて中身が同じことを見る
                assert_eq!(rows(&p), good, "{n}");
            } else {
                assert_eq!(&read(&p), &before.iter().find(|x| x.0 == n).unwrap().1, "{n}");
            }
        }
        t.wait_done();
    }
    // 終わると決めたあとは、もう始められない
    b.app.request_shutdown("t");
    assert_eq!(t.post("/api/run", &json!({})).0, 409);
}

#[test]
fn 窓の版は窓の宛先だけを受ける() {
    let b = bench("deskhost");
    let a = App::new(b.app.paths.clone(), Mode::Desktop, 0.0, "b".into());
    let t = Tab { app: a.clone(), id: "w" };
    let ok = t.raw("GET", "/", None, "", "app.localhost");
    assert_eq!(ok.status, 200);
    assert!(ok.headers.iter().any(|h| h.1.contains("ipc: http://ipc.localhost")));
    assert!(String::from_utf8(ok.body).unwrap().contains("content=\"desktop\""));
    assert_eq!(t.raw("GET", "/", None, "", "127.0.0.1:0").status, 403);
    // 窓は、放っておいても画面が閉じても、自分からは終わらない（見張りを動かさない・idle_exit_sec = 0）
    assert_eq!(a.idle_check(now() + 1e7), None);
}

#[test]
fn 閉じた知らせはトークンが要る() {
    let b = bench("bye");
    let (t, _) = b.tabs();
    assert_eq!(t.post("/api/bye", &json!({"token": "wrong", "tab": "t1"})).0, 403);
    assert!(b.app.session.lock().unwrap().closed_at.is_none());
    let r = t.raw("POST", "/api/bye", Some(&json!({"token": b.app.token, "tab": "t1"})), "", "127.0.0.1:0");
    assert_eq!(r.status, 200);
    assert!(b.app.session.lock().unwrap().closed_at.is_some());
}

// ---------- 設定 ----------
#[test]
fn 別のタブの設定を上書きしない() {
    let b = bench("conflict");
    let (t1, t2) = b.tabs();
    let (mut f1, mut f2) = (t1.get("/api/settings").1, t2.get("/api/settings").1);
    assert_eq!(f1["revision"], f2["revision"]);
    assert_eq!(f1["credentials"], json!({"id": "", "has_password": false})); // パスワードそのものは返さない
    f1["output"]["table_name"] = json!("仕掛X");
    f1["credentials"] = json!({"id": "user1", "password": "pw1"});
    let (code, r1) = t1.post("/api/settings", &f1);
    assert_eq!(code, 200, "{r1}");
    f2["output"]["table_name"] = json!("仕掛Y");
    let (code, r2) = t2.post("/api/settings", &f2);
    assert_eq!((code, &r2["revision"]), (409, &r1["revision"]));
    let mut cur = t2.get("/api/settings").1;
    assert_eq!(cur["output"]["table_name"], "仕掛X");
    assert_eq!(cur["credentials"], json!({"id": "user1", "has_password": true}));
    // パスワード欄を空で保存しても消えない
    cur["output"]["table_name"] = json!("仕掛Z");
    cur["credentials"] = json!({"id": "user1"});
    assert_eq!(t2.post("/api/settings", &cur).0, 200);
    let cred: Value = serde_json::from_slice(&read(&b.app.paths.config.join("credentials.json"))).unwrap();
    assert_eq!(cred, json!({"id": "user1", "pass": "pw1"}));
    // status の settings_revision で他のタブが変更に気づける
    assert_eq!(t1.get("/api/status?since=0").1["settings_revision"], t1.get("/api/settings").1["revision"]);
    // 消す指定をした時だけ消える
    let mut cur = t1.get("/api/settings").1;
    cur["credentials"] = json!({"id": "user1", "clear_password": true});
    assert_eq!(t1.post("/api/settings", &cur).0, 200);
    assert_eq!(t1.get("/api/settings").1["credentials"]["has_password"], false);
}

#[test]
fn 版を入れ替えても設定が残る() {
    let b = bench("survive");
    let (t1, t2) = b.tabs();
    let (cfg, rne) = (b.root.join("config/settings.json"), b.root.join("config/rne_list.json"));
    let before = (read(&cfg), read(&rne));
    let mut f = t1.get("/api/settings").1;
    let sub = b.share.join("sub");
    f["output"]["save_dir"] = json!(sub);
    f["rne_list"][0]["rne"] = json!("【生産】引当仕掛.RNE");
    assert_eq!(t1.post("/api/settings", &f).0, 200);
    assert_eq!((read(&cfg), read(&rne)), before); // ツールのフォルダは書き換えない
    let user: Value = serde_json::from_slice(&read(&b.app.paths.config.join("settings.json"))).unwrap();
    assert_eq!(user["output"]["save_dir"], json!(sub)); // 変えた項目はデータの場所に
    assert!(user.get("app_id").is_none()); // 既定のままの項目は書かない
    let f2 = t2.get("/api/settings").1;
    assert_eq!(f2["output"]["save_dir"], json!(sub));
    assert_eq!(f2["rne_list"][0]["rne"], "【生産】引当仕掛.RNE");
    assert_eq!(f2["resolved"]["data_dir"], json!(b.app.paths.base));
}

#[test]
fn 不正な設定は保存しない() {
    let b = bench("invalid");
    let (t, _) = b.tabs();
    let base = t.get("/api/settings").1;
    let cases: [(&str, Value, &str); 8] = [
        ("/output/keep_versions", json!("abc"), "残す世代数 は整数で入力してください（'abc'）"),
        ("/output/keep_versions", json!(51), "残す世代数 は 0〜50 で入力してください（51）"),
        ("/output/replace_wait_sec", json!("x"), "再試行の待ち秒数 は数値で入力してください（'x'）"),
        ("/output/csv_encoding", json!("euc"), "CSV の文字コードが不正です: euc"),
        ("/extract/mode", json!("x"), "抽出方式が不正です: x"),
        ("/symnavi/receive", json!("x"), "SymNavi からの受け取り方が不正です: x"),
        ("/log/keep_days", json!(0), "ログの保持日数 は 1〜3650 で入力してください（0）"),
        ("/rne_list/1/output", json!("a"), "RNE 一覧: 出力名 a が重複しています"),
    ];
    for (at, v, want) in cases {
        let mut f = base.clone();
        *f.pointer_mut(at).unwrap() = v;
        assert_eq!(t.post("/api/settings", &f), (400, json!({"error": want})), "{at}");
    }
    let mut f = base.clone();
    for k in ["write_sqlite", "also_write_csv", "also_write_parquet"] {
        f["output"][k] = json!(false);
    }
    assert!(t.post("/api/settings", &f).1["error"].as_str().unwrap().contains("1 つ以上"));
    for (row, want) in [(json!({"rne": "x"}), "両方必要"), (json!({"rne": "x", "output": "a/b"}), "使えない文字")] {
        let mut f = base.clone();
        f["rne_list"][1] = row;
        assert!(t.post("/api/settings", &f).1["error"].as_str().unwrap().contains(want));
    }
    assert_eq!(t.get("/api/settings").1, base); // 1 つも書かれていない
}

#[test]
fn 設定の変更をログに残しログの場所も変わる() {
    let b = bench("logdir");
    let (t, _) = b.tabs();
    let mut f = t.get("/api/settings").1;
    f["log"]["dir"] = json!(b.base.join("logshare"));
    f["log"]["keep_days"] = json!(30);
    f["symnavi"]["dde_timeout_sec"] = json!(200);
    f["credentials"] = json!({"id": "u", "password": "himitsu"});
    assert_eq!(t.post("/api/settings", &f).0, 200);
    let s = t.get("/api/status?since=0").1;
    let text = s["log"].to_string();
    assert!(text.contains("symnavi.dde_timeout_sec: （無し） → 200"), "{text}");
    assert!(text.contains("log.keep_days") && text.contains("認証: パスワードを変更") && !text.contains("himitsu"));
    assert_eq!(logsetup::read_log_config(&b.app.paths).dir, b.base.join("logshare").join("rneconverter"));
}

// ---------- 実行（複数タブ） ----------
#[test]
fn 二つのタブから実行しても一つだけ動く() {
    let b = bench("run2");
    let (t1, t2) = b.tabs();
    b.slow(400);
    let (code, r) = t1.post("/api/run", &json!({}));
    assert_eq!(code, 202, "{r}");
    let (code, r) = t2.post("/api/run", &json!({}));
    assert_eq!((code, &r["status"]["running"]), (409, &json!(true))); // 2 本目は始めない
    assert_eq!(t2.post("/api/excel/close-hidden", &json!({})).0, 409); // 実行中は終了させない
    let (_, s) = (t2.post("/api/shutdown", &json!({})), t2.get("/api/status?since=0").1);
    assert_eq!((&s["running"], &s["job_id"]), (&json!(true), &json!(1)));
    let s = t2.wait_done();
    assert_eq!((&s["rc"], &s["overall"], &s["job_id"]), (&json!(0), &json!(100.0), &json!(1)), "{s}");
    assert!(s["items"].as_array().unwrap().iter().all(|i| i["status"] == "ok"));
    for n in ["A", "B"] {
        for e in ["sqlite3", "csv", "parquet"] {
            assert!(b.share.join(format!("{n}.{e}")).is_file());
        }
    }
    // 続きのログだけを返す
    let seq = s["log_seq"].as_u64().unwrap();
    t1.post("/api/run", &json!({}));
    t1.wait_done();
    let log = t1.get(&format!("/api/status?since={seq}")).1["log"].clone();
    let log = log.as_array().unwrap();
    assert!(!log.is_empty() && log.iter().all(|l| l["seq"].as_u64().unwrap() > seq));
}

#[test]
fn 選んだファイルだけ作る() {
    let b = bench("only");
    let (t, _) = b.tabs();
    assert_eq!(t.post("/api/run", &json!({"only": []})).0, 400);
    assert_eq!(t.post("/api/run", &json!({"only": "A"})).0, 400);
    assert_eq!(t.post("/api/run", &json!({"only": [1]})).0, 400);
    assert!(t.post("/api/run", &json!({"only": ["A", "Z"]})).1["error"].as_str().unwrap().contains("設定にありません: Z"));
    assert_eq!(t.post("/api/run", &json!({"only": ["B"]})).0, 202);
    assert_eq!(t.wait_done()["rc"], 0);
    assert!(b.share.join("B.sqlite3").is_file() && !b.share.join("A.sqlite3").exists());
}

#[test]
fn 一部の失敗を履歴となぜなぜで辿れる() {
    let b = bench("history");
    let (t1, t2) = b.tabs();
    std::fs::remove_file(b.root.join("rne/B.tsv")).unwrap();
    t1.post("/api/run", &json!({}));
    let s = t1.wait_done();
    assert_eq!(s["rc"], 1);
    let id = s["run_id"].as_str().unwrap().to_string();
    assert_eq!(s["last_run"]["run_id"], id.as_str());
    assert!(s["result"].as_str().unwrap().contains(&id)); // 失敗の案内に実行番号
    assert!(s.get("logging").is_some());
    let (code, l) = t2.get("/api/runs");
    let run = &l["runs"][0];
    assert_eq!((code, run["run_id"].as_str().unwrap(), &run["result"]), (200, id.as_str(), &json!("partial")));
    let bad: Vec<_> = run["items"].as_array().unwrap().iter().filter(|i| i["status"] == "error").collect();
    assert_eq!((bad.len(), &bad[0]["output"], &bad[0]["code"]), (1, &json!("B"), &json!("TSV-002")));
    assert!(!bad[0]["title"].as_str().unwrap().is_empty());
    assert_eq!(t2.get("/api/runs?failed=1").1["runs"].as_array().unwrap().len(), 1);
    let (code, d) = t1.get(&format!("/api/runs/detail?id={id}"));
    assert_eq!((code, &d["analysis"]["items"][0]["code"]), (200, &json!("TSV-002")));
    assert!(!d["analysis"]["items"][0]["candidates"].as_array().unwrap().is_empty());
    assert!(d["sheet"].as_str().unwrap().contains("【なぜなぜ分析】"));
    assert!(!d["record"]["events"].as_array().unwrap().is_empty());
    assert_eq!(d["phases"]["extract"], "抽出（SymNavi）");
    assert_eq!(t1.get("/api/runs/detail?id=../../etc/passwd").0, 400);
    assert_eq!(t1.get("/api/runs/detail?id=20200101-000000-NOPC").0, 404);
    // 詳しい記録のファイルだけが無くなったら、一覧の要約で見せる
    std::fs::remove_dir_all(b.app.paths.logs.join("runs").join(&id[..6])).unwrap();
    let (code, d) = t1.get(&format!("/api/runs/detail?id={id}"));
    assert_eq!(code, 200, "{d}");
    assert!(d["record"]["summary_only"].as_str().unwrap().contains("要約だけ"));
    assert_eq!(d["analysis"]["items"][0]["code"], "TSV-002");
}

#[test]
fn 別のタブから中断できる() {
    let b = bench("cancel");
    let (t1, t2) = b.tabs();
    assert_eq!(t2.post("/api/cancel", &json!({})).1["cancelled"], false);
    b.slow(400);
    t1.post("/api/run", &json!({}));
    assert_eq!(t2.post("/api/cancel", &json!({})).1["cancelled"], true);
    let s = t1.wait_done();
    assert_eq!(s["rc"], 1);
    assert!(s["last_run"]["errors"].as_array().unwrap().contains(&json!("利用者が中断しました")), "{s}");
}

#[test]
fn 確認で止まるものは始めない() {
    let b = bench("blocked");
    let (t, _) = b.tabs();
    let mut f = t.get("/api/settings").1;
    f["output"]["save_dir"] = json!(b.share.join("nowhere"));
    t.post("/api/settings", &f);
    let (code, r) = t.post("/api/run", &json!({}));
    assert_eq!(code, 400);
    assert!(r["checks"].as_array().unwrap().iter().any(|c| c["level"] == "error" && c["item"] == "出力先"));
    let s = t.get("/api/status?since=0").1;
    assert_eq!((&s["running"], &s["job_id"]), (&json!(false), &json!(0)));
}

#[test]
fn 終了を頼むと止める関数が呼ばれる() {
    let b = bench("shutdown");
    let (t, _) = b.tabs();
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = Mutex::new(tx);
    b.app.on_stop(move || tx.lock().unwrap().send(()).unwrap());
    b.slow(800);
    t.post("/api/run", &json!({}));
    assert_eq!(t.post("/api/shutdown", &json!({})).0, 409);
    assert_eq!(t.post("/api/shutdown", &json!({"force": true})).0, 200);
    rx.recv_timeout(Duration::from_secs(20)).unwrap();
    assert!(!b.app.state.running()); // 実行が止まってから
    assert_eq!(b.app.reason(), "user");
}

// ---------- 確認・一覧 ----------
#[test]
fn rne_の無いものは警告だけ() {
    let b = bench("missing");
    std::fs::remove_file(b.root.join("rne/B.tsv")).unwrap();
    let r = b.tabs().0.get("/api/check").1;
    let level = |n: &str| r["checks"].as_array().unwrap().iter().find(|c| c["item"] == n).unwrap()["level"].clone();
    assert_eq!((level("A"), level("B")), (json!("ok"), json!("warn")));
}

#[test]
fn フォルダを選べる() {
    let b = bench("fs");
    let (t, _) = b.tabs();
    let (code, r) = t.get(&format!("/api/fs?path={}&ext=.rne", enc(&b.root.join("rne").to_string_lossy())));
    assert_eq!((code, &r["files"]), (200, &json!(["A.RNE", "B.RNE"])));
    let (_, r) = t.get(&format!("/api/fs?path={}", enc(&b.root.to_string_lossy())));
    assert_eq!((&r["dirs"], &r["parent"]), (&json!(["config", "rne"]), &json!(b.base)));
    assert_eq!(t.get(&format!("/api/fs?path={}", enc(&b.root.join("nai").to_string_lossy()))).0, 400);
}

#[test]
fn rne_の場所を保存前に確かめられる() {
    let b = bench("resolve");
    let (t, _) = b.tabs();
    let abs = b.root.join("rne").join("B.RNE");
    let (code, r) = t.post("/api/rne/resolve", &json!({"rne_dir": "{APP_ROOT}/rne", "rows": ["A.RNE", "NAI.RNE", abs, ""]}));
    let states = |r: &Value| r["items"].as_array().unwrap().iter().map(|i| i["state"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!((code, states(&r)), (200, ["ok", "missing", "ok", "empty"].map(String::from).to_vec()));
    assert_eq!(r["items"][0]["path"], json!(b.root.join("rne").join("A.RNE")));
    assert_eq!(r["items"][2]["path"], json!(abs)); // フルパスはそのまま
    let other = b.root.join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("A.RNE"), "x").unwrap();
    let (_, r) = t.post("/api/rne/resolve", &json!({"rne_dir": other, "rows": ["A.RNE", "B.RNE"]}));
    assert_eq!(states(&r), ["ok", "missing"]);
}

#[test]
fn 必要なものがそろっているかを見せる() {
    let b = bench("req");
    let (t, _) = b.tabs();
    let r = t.get("/api/requirements").1;
    assert_eq!((&r["ready"], &r["mode"]), (&json!(true), &json!("tsv_dir")), "{r}");
    assert_eq!(r["outputs"][0]["files"], json!(["A.sqlite3", "A.csv", "A.parquet"].map(|n| b.share.join(n))));
    let mut f = t.get("/api/settings").1;
    f["extract"]["mode"] = json!("symnavi");
    f["credentials"] = json!({"id": "u1"});
    t.post("/api/settings", &f);
    let r = t.get("/api/requirements").1;
    assert_eq!(r["ready"], false);
    let cred = r["items"].as_array().unwrap().iter().find(|i| i["key"] == "cred").unwrap().clone();
    assert_eq!((cred["value"].as_str().unwrap(), cred["state"].as_str().unwrap()), ("ID u1・パスワード未登録", "missing"));
}

#[test]
fn できたデータを画面で確かめられる() {
    let b = bench("data");
    let (t1, t2) = b.tabs();
    let l = t1.get("/api/data/list").1;
    assert!(l["items"].as_array().unwrap().iter().all(|i| i["exists"] == false));
    assert_eq!(t1.get("/api/data/rows?name=A").0, 404); // まだ作っていない
    t1.post("/api/run", &json!({}));
    t1.wait_done();
    let a = t2.get("/api/data/list").1["items"][0].clone();
    assert_eq!((&a["exists"], &a["rows"], &a["where"]), (&json!(true), &json!(4), &json!("配布先")));
    assert!(a["generated_at"].is_string());
    let (code, r) = t2.get(&format!("/api/data/rows?name=A&sort={}&dir=desc", enc("引当数量")));
    assert_eq!(code, 200, "{r}");
    let col = r["columns"].as_array().unwrap().iter().position(|c| c == "引当数量").unwrap();
    let got: Vec<f64> = r["rows"].as_array().unwrap().iter().map(|x| x[col].as_f64().unwrap()).collect();
    assert_eq!(got, [1000.0, 4.0, 2.0, 0.0]);
    assert_eq!((&r["sort"], &r["direction"], &r["total"], &r["table"]), (&json!("引当数量"), &json!("desc"), &json!(4), &json!("仕掛")));
    assert_eq!(t2.get(&format!("/api/data/rows?name=A&q={}", enc("1.5/1M"))).1["total"], 1);
    assert_eq!(t2.get("/api/data/rows?name=../../etc").0, 400); // RNE 一覧の出力名しか開けない
    assert_eq!(t2.get("/api/data/rows?name=A&offset=x").0, 400);
    // 配布先に届かなくなったら、この PC の控えを読む
    std::fs::remove_dir_all(&b.share).unwrap();
    assert_eq!(t1.get("/api/data/list").1["items"][0]["where"], "この PC の控え");
    let (code, r) = t1.get("/api/data/rows?name=A");
    assert_eq!((code, &r["total"]), (200, &json!(4)));
}

#[test]
fn サーバー節の既定と変更() {
    let b = bench("srvcfg");
    let c = server_config(&b.app.paths);
    assert_eq!((c.idle_exit_minutes, c.open_browser), (30, true));
}

#[test]
fn 配布先に届かなくてもこの_pc_の控えを見せる() {
    let b = bench("noshare");
    let (t, _) = b.tabs();
    t.post("/api/run", &json!({}));
    t.wait_done();
    std::fs::remove_dir_all(&b.share).unwrap();
    std::fs::write(&b.share, "フォルダではない").unwrap(); // 中を見ようとすると OS のエラーになる
    let (code, l) = t.get("/api/data/list");
    let items = l["items"].as_array().unwrap();
    assert_eq!(code, 200, "{l}");
    assert!(items.iter().all(|i| i["exists"] == true && i["where"] != "配布先"), "{l}");
    assert_eq!(t.get("/api/data/rows?name=A").0, 200);
}

#[test]
fn 作るファイルの選択を設定と同じ場所に残す() {
    let b = bench("picks");
    let t = b.tabs().0;
    let rev = settings_api::revision(&b.app.paths);
    assert_eq!(t.get("/api/picks").1, json!({"unpicked": null, "used_before": false}));
    std::fs::write(b.app.paths.runtime.join("last_run.json"), "{}").unwrap();
    assert_eq!(t.get("/api/picks").1["used_before"], true);
    assert_eq!(t.post("/api/picks", &json!({"unpicked": ["A", "消えた名前"]})).0, 200);
    assert_eq!(t.get("/api/picks").1["unpicked"], json!(["A", "消えた名前"]));
    assert_eq!(settings_api::revision(&b.app.paths), rev, "ほかのタブに「設定が保存された」と出さない");
    assert_eq!(t.post("/api/picks", &json!({"unpicked": "A"})).0, 400);
    std::fs::write(config_store::picks_path(&b.app.paths), "壊れた").unwrap();
    assert_eq!(t.get("/api/picks").1["unpicked"], json!([]));
}
