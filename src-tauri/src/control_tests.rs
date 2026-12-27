//! --status / --stop を、本当に動いている（または動いているふりの）相手で確かめる

use std::process::Child;

use rneconverter_core::instance::{write_info, InstanceLock};
use rneconverter_core::pyfmt::dumps;

use super::*;
use crate::browser::tests::{bench, hung, start, Bench, SEC};

fn quick() -> Limits {
    Limits { starting: SEC, reply: SEC * 2, gone: SEC * 20 }
}

fn put(b: &Bench, name: &str, v: &Value) {
    std::fs::write(b.paths.runtime.join(name), dumps(v)).unwrap();
}

/// 眠っているだけのプロセスを、動いている版に見せる
fn fake(b: &Bench, kind: &str, state: Option<&str>) -> (Child, Value) {
    let c = hung(b);
    let mut v = json!({"kind": kind, "pid": c.id(), "started": sys::process_started(c.id()), "url": "http://127.0.0.1:9/", "why": ""});
    if let Some(s) = state {
        v["state"] = json!(s);
    }
    put(b, "instance.json", &v);
    (c, v)
}

fn end(mut c: Child) {
    c.kill().unwrap();
    c.wait().unwrap();
}

#[test]
fn 動いていないとき() {
    let b = bench();
    assert_eq!(status(&b.paths, true), ("動いていません".into(), 1));
    assert_eq!(stop(&b.paths, false, &quick()).1, 0);
    // 前に落ちた残り
    put(&b, "instance.json", &json!({"kind": "browser", "pid": 4_000_000, "started": 1.0, "state": "ready"}));
    put(&b, "web.lock", &json!({"pid": 4_000_000, "started": 1.0}));
    put(&b, "server.json", &json!({"url": "http://127.0.0.1:9/"}));
    assert_eq!(status(&b.paths, false).1, 1);
    assert_eq!(stop(&b.paths, false, &quick()).1, 0);
    assert!(["instance.json", "web.lock", "server.json"].iter().all(|f| !b.paths.runtime.join(f).exists()));
}

#[test]
fn ブラウザ版の状態と停止() {
    let b = bench();
    let mut r = start(&b, "x");
    let (line, rc) = status(&b.paths, false);
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!((rc, &v["state"], &v["url"], &v["pid"]), (0, &json!("ready"), &json!(r.url()), &json!(std::process::id())));
    assert_eq!(status(&b.paths, true).0, format!("ブラウザ版が使えます({})", r.url()));
    // 変換中は止めない
    r.app.state.try_start("t").unwrap();
    assert!(wait_until(SEC * 3, SEC / 20, || status(&b.paths, false).0.contains("busy")));
    let (why, rc) = stop(&b.paths, false, &quick());
    assert!(rc == 3 && why.contains("変換を実行中"), "{why}");
    assert!(probe(&r.url(), "RNEWebTest", SEC).is_some());
    r.app.state.finish(0);
    let (why, rc) = stop(&b.paths, false, &quick());
    assert_eq!((rc, why.as_str()), (0, "ブラウザ版を終了しました。"), "同じ試験のプロセスなので、印が消えたことで終わりを見る");
    assert_eq!(r.join(), 0);
}

#[test]
fn 強制なら中断して止める() {
    let b = bench();
    let mut r = start(&b, "x");
    r.app.state.try_start("t").unwrap();
    assert_eq!(stop(&b.paths, true, &quick()).1, 0);
    assert_eq!(r.join(), 0);
}

#[test]
fn 応答しないものは落とさずに_1() {
    let b = bench();
    let (mut c, _) = fake(&b, "desktop", Some("ready"));
    let (why, rc) = stop(&b.paths, false, &quick());
    assert!(rc == 1 && why.contains("応答しません"), "{rc} {why}");
    assert!(c.try_wait().unwrap().is_none());
    // 印はあるのに答えないブラウザ版は「使える」と言わない
    put(&b, "instance.json", &json!({"kind": "browser", "pid": c.id(), "started": sys::process_started(c.id()), "url": "http://127.0.0.1:9/", "state": "ready"}));
    let (line, rc) = status(&b.paths, true);
    assert!(rc == 2 && line.contains("応答しません"), "{rc} {line}");
    // 強制なら落とし、配布の途中の書きかけも片付ける
    let share = b.dir.join("share");
    std::fs::write(share.join(format!("A.sqlite3.tmp-{}", c.id())), "書きかけ").unwrap();
    std::fs::write(share.join(".rneconverter.lock"), json!({"host": sys::raw_host(), "pid": c.id()}).to_string()).unwrap();
    assert_eq!(std::thread::scope(|s| {
        let h = s.spawn(|| stop(&b.paths, true, &quick()).1);
        c.wait().unwrap(); // 落とされたら引き取る（Linux では引き取るまで残って見える）
        h.join().unwrap()
    }), 0);
    assert_eq!(std::fs::read_dir(&share).unwrap().count(), 0);
}

#[test]
fn 終わると答えたのに終わらなければ_1() {
    let b = bench();
    let (mut c, _) = fake(&b, "desktop", Some("ready"));
    let rt = b.paths.runtime.clone();
    let t = std::thread::spawn(move || {
        assert!(wait_until(SEC * 5, SEC / 50, || match read_lock(&rt.join("stop_request.json")) {
            Some(q) => {
                control::reply(&rt, q["id"].as_str().unwrap(), 0, "終了します。");
                true
            }
            None => false,
        }));
    });
    let (why, rc) = stop(&b.paths, false, &Limits { gone: SEC, ..quick() });
    t.join().unwrap();
    assert!(rc == 1 && why.contains("時間内に終わりません"), "{rc} {why}");
    assert!(c.try_wait().unwrap().is_none());
    end(c);
}

#[test]
fn すぐ実行だけが動いているとき() {
    let b = bench();
    let mut c = hung(&b);
    std::fs::remove_file(b.paths.runtime.join("web.lock")).unwrap(); // 画面は持っていない
    put(&b, "app.lock", &json!({"pid": c.id(), "started": sys::process_started(c.id())}));
    let (line, rc) = status(&b.paths, true);
    assert!(rc == 1 && line.contains("すぐ実行が動いています"), "{line}");
    let (why, rc) = stop(&b.paths, false, &quick());
    assert!(rc == 3 && why.contains("すぐ実行が動いています"), "{why}");
    assert!(c.try_wait().unwrap().is_none());
    // 窓も一緒に開いていれば「使える（処理中）」
    let lock = InstanceLock::acquire(&b.paths.runtime, "desktop").unwrap().unwrap();
    assert!(write_info(&b.paths.runtime, "desktop", "ready", "", ""));
    let (line, rc) = status(&b.paths, false);
    assert!(rc == 0 && line.contains(r#""state":"busy""#) && line.contains("すぐ実行が動いています"), "{line}");
    drop(lock);
    end(c);
}

/// 前の版（1.0.0）は状態を書かず、頼まれると変換を中断する。変換中なら頼まない
#[test]
fn 前の版が変換中なら頼まない() {
    let b = bench();
    for kind in ["desktop", "browser"] {
        let (mut c, v) = fake(&b, kind, None);
        put(&b, "app.lock", &v);
        let (why, rc) = stop(&b.paths, false, &quick());
        assert!(rc == 3 && why.contains("変換を実行中"), "{kind} {rc} {why}");
        assert!(!b.paths.runtime.join("stop_request.json").exists() && c.try_wait().unwrap().is_none());
        std::fs::remove_file(b.paths.runtime.join("app.lock")).unwrap();
        // 変換中でなければ頼む。答えなくても落とさない
        assert_eq!(stop(&b.paths, false, &Limits { gone: SEC, ..quick() }).1, 1, "{kind}");
        assert_eq!(b.paths.runtime.join("stop_request.json").exists(), kind == "desktop");
        let _ = std::fs::remove_file(b.paths.runtime.join("stop_request.json"));
        assert!(c.try_wait().unwrap().is_none());
        end(c);
    }
}

#[test]
fn はっきり_y_のときだけ強制する() {
    for y in ["y\n", "Y\r\n", " y "] {
        assert!(yes(y));
    }
    for n in ["", "\n", "n", "yes?", "はい", "yy"] {
        assert!(!yes(n));
    }
}
