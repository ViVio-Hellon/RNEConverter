//! 抽出を TSV 読取に置き換えて、全体の流れ（型推定 → 生成 → 配布 → 実行記録）を通す。

use super::*;
use crate::extract::Progress;
use crate::progress::ConsoleReporter;
use crate::store::{browse, sqlite_writer::verify_database};
use crate::testutil::{fixture, settings, tmp};
use crate::{cp932, runlog};

thread_local! {
    /// 立てると、書いた Parquet を 1 行少ないものにすり替える
    pub static SPOIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct Bench {
    base: PathBuf,
    paths: AppPaths,
    s: Settings,
}

fn entry(rne: &str, output: &str) -> RneEntry {
    RneEntry { rne: rne.into(), output: output.into(), enabled: true, table_name: None, key_columns: vec![], type_overrides: vec![] }
}

fn names(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    v.sort();
    v
}

impl Bench {
    fn new() -> Self {
        let base = tmp("job");
        let paths = AppPaths::new(&base, "RNEConverterTest", Some(base.join("local"))).ensure().unwrap();
        std::fs::create_dir_all(base.join("share")).unwrap();
        let mut s = settings();
        s.extract.mode = "tsv_dir".into();
        s.extract.rne_dir = base.join("rne").display().to_string();
        s.extract.tsv_dir = s.extract.rne_dir.clone();
        s.output.save_dir = base.join("share").display().to_string();
        s.output.replace_wait_sec = 0.0;
        s.output.also_write_csv = true;
        s.rne_list = vec![RneEntry { key_columns: vec!["引当番号".into()], ..entry("SAMPLE.RNE", "SAMPLE") }, entry("MISSING.RNE", "MISSING")];
        let b = Bench { base, paths, s };
        b.add("SAMPLE");
        b
    }
    fn add(&self, name: &str) {
        let d = self.base.join("rne");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::copy(fixture("SAMPLE.tsv"), d.join(format!("{name}.tsv"))).unwrap();
        std::fs::write(d.join(format!("{name}.RNE")), "dummy").unwrap();
    }
    fn share(&self) -> PathBuf {
        self.base.join("share")
    }
    fn job(&self, only: &[&str]) -> Job<'_> {
        Job {
            settings: &self.s,
            paths: &self.paths,
            reporter: Arc::new(ConsoleReporter::default()),
            only: only.iter().map(|s| s.to_string()).collect(),
            mode: None,
            cancel: Arc::default(),
        }
    }
    fn go(&self, job: &Job, ex: Option<Box<dyn Extractor>>) -> i32 {
        let _one = ONE.lock().unwrap_or_else(|x| x.into_inner());
        let rec = RunRecorder::start("test", "", &self.s, &self.paths.work);
        match ex {
            Some(ex) => run_with(job, rec, ex),
            None => run(job, rec),
        }
    }
    fn run(&self, only: &[&str]) -> i32 {
        self.go(&self.job(only), None)
    }
    fn last(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.paths.runtime.join("last_run.json")).unwrap()).unwrap()
    }
    fn record(&self) -> Value {
        runlog::load_run(self.last()["run_id"].as_str().unwrap(), &self.paths.logs, &self.paths.logs).unwrap().unwrap()
    }
    fn events(&self) -> Vec<Value> {
        self.record()["events"].as_array().unwrap().clone()
    }
}

/// 実行は同時に 1 本だけ（記録がほかの試験の行と混ざらないように）
static ONE: Mutex<()> = Mutex::new(());

fn has(ev: &[Value], part: &str) -> bool {
    ev.iter().any(|e| e["msg"].as_str().unwrap().contains(part))
}

#[test]
fn 失敗しても残りを続ける() {
    let b = Bench::new();
    assert_eq!(b.run(&[]), 1); // MISSING が失敗するので 1
    let out = b.share().join("SAMPLE.sqlite3");
    assert_eq!(verify_database(&out, "仕掛").unwrap(), 4);
    let meta = browse::meta(&out).unwrap();
    assert_eq!(meta["source_rne"], "SAMPLE.RNE");
    assert_eq!(meta["empty_as_null"], "False");
    assert!(meta.contains_key("generated_at"));
    let last = b.last();
    let st: Vec<_> = last["results"].as_array().unwrap().iter().map(|r| (r["output"].as_str().unwrap(), r["status"].as_str().unwrap())).collect();
    assert!(st.contains(&("SAMPLE", "ok")) && st.contains(&("MISSING", "error")) && st.len() == 2);
    assert!(b.paths.backup.join("SAMPLE.sqlite3").exists());
    let csv = cp932::decode_strict(&std::fs::read(b.share().join("SAMPLE.csv")).unwrap()).unwrap();
    let l: Vec<&str> = csv.lines().collect();
    assert!(l.len() == 5 && l[0].starts_with("ﾛｯﾄ番号,引当番号") && l[1].contains("04000001"));
    assert!(!b.share().join(".rneconverter.lock").exists());
    assert_eq!(b.record()["result"], "partial");
}

#[test]
fn 既定は_sqlite_だけ() {
    let mut b = Bench::new();
    b.s.output.also_write_csv = false;
    std::fs::write(b.share().join("SAMPLE.current.json"), r#"{"file": "SAMPLE.20260101T000000.sqlite3"}"#).unwrap();
    assert_eq!(b.run(&["SAMPLE"]), 0);
    assert_eq!(names(&b.share()), ["SAMPLE.sqlite3"]); // 前に書いた .current.json は消す
    b.s.output.write_pointer = true;
    b.run(&["SAMPLE"]);
    assert_eq!(names(&b.share()), ["SAMPLE.current.json", "SAMPLE.sqlite3"]);
}

#[test]
fn 選んだ形式だけ作る() {
    let mut b = Bench::new();
    b.s.output.write_sqlite = false;
    assert_eq!(b.run(&["SAMPLE"]), 0);
    assert_eq!(names(&b.share()), ["SAMPLE.csv"]);
    assert!(!b.paths.backup.join("SAMPLE.sqlite3").exists());

    let mut b = Bench::new();
    (b.s.output.write_sqlite, b.s.output.also_write_csv, b.s.output.also_write_parquet) = (false, false, true);
    assert_eq!(b.run(&["SAMPLE"]), 0);
    assert_eq!(names(&b.share()), ["SAMPLE.parquet"]);
    assert!(names(&b.paths.work).is_empty()); // 作業用は残さない
    assert!(has(&b.events(), "照合 OK。元の値 と全 4 行 × 14 列が一致"));
}

#[test]
fn parquet_は_sqlite_と照合する() {
    let mut b = Bench::new();
    (b.s.output.also_write_csv, b.s.output.also_write_parquet) = (false, true);
    assert_eq!(b.run(&["SAMPLE"]), 0);
    assert!(has(&b.events(), "照合 OK。SQLite と全 4 行 × 14 列が一致"));
    assert_eq!(names(&b.share()), ["SAMPLE.parquet", "SAMPLE.sqlite3"]);
    // 中身が違えば配布しない
    std::fs::remove_file(b.share().join("SAMPLE.parquet")).unwrap();
    SPOIL.set(true);
    assert_eq!(b.run(&["SAMPLE"]), 1);
    SPOIL.set(false);
    assert_eq!(names(&b.share()), ["SAMPLE.sqlite3"]);
    assert!(!names(&b.paths.work).iter().any(|n| n.ends_with(".parquet")));
}

/// 取り出しに時間がかかる相手
struct Slow {
    inner: TsvDirExtractor,
    order: Arc<Mutex<Vec<String>>>,
    wait: Duration,
}
impl Extractor for Slow {
    fn extract(&mut self, rne: &Path, tag: &str, work: &Path, p: Progress) -> Result<PathBuf> {
        self.order.lock().unwrap().push(format!("start {tag}"));
        std::thread::sleep(self.wait);
        self.order.lock().unwrap().push(format!("extract {tag}"));
        self.inner.extract(rne, tag, work, p)
    }
    fn close_session(&mut self) {
        self.order.lock().unwrap().push("close".into());
    }
}

/// 配布が終わった時を記録する
struct Watch(Arc<Mutex<Vec<String>>>, Mutex<Vec<(f64, String)>>);
impl Reporter for Watch {
    fn item(&self, name: &str, status: &str, detail: &str) {
        if status == "ok" || status == "error" {
            self.0.lock().unwrap().push(format!("{status} {name}"));
            assert!(!detail.is_empty());
        }
    }
    fn progress(&self, o: f64, _: f64, t: &str) {
        self.1.lock().unwrap().push((o, t.into()));
    }
}

#[test]
fn 生成は次の取り出しと並び_symnavi_は最後に_1_回閉じる() {
    let mut b = Bench::new();
    b.add("B");
    b.add("C");
    b.s.rne_list = ["SAMPLE", "B", "C"].map(|n| entry(&format!("{n}.RNE"), n)).to_vec();
    let order = Arc::new(Mutex::new(Vec::new()));
    let watch = Arc::new(Watch(order.clone(), Mutex::default()));
    let ex = Slow { inner: TsvDirExtractor(b.base.join("rne")), order: order.clone(), wait: Duration::from_millis(500) };
    let job = Job { reporter: watch.clone(), ..b.job(&[]) };
    assert_eq!(b.go(&job, Some(Box::new(ex))), 0);
    let o = order.lock().unwrap().clone();
    let at = |s: &str| o.iter().position(|x| x == s).unwrap_or_else(|| panic!("{s} {o:?}"));
    // 1 本目は、2 本目の取り出しが始まってから終わるまでの間に配布まで進む
    assert!(at("start B") < at("ok SAMPLE") && at("ok SAMPLE") < at("extract B"), "{o:?}");
    assert!(at("close") > at("extract C") && o.iter().filter(|x| *x == "close").count() == 1);
    assert_eq!(names(&b.share()).iter().filter(|n| n.ends_with(".sqlite3")).count(), 3);
    // 並べた生成の行も、その RNE の行として記録
    assert!(b.events().iter().any(|e| e["item"] == "SAMPLE" && e["msg"].as_str().unwrap().contains("sqlite 生成")));
    // 全体 % は逆戻りせず 100 で終わる。行数の進み具合も出る
    let p = watch.1.lock().unwrap();
    assert!(p.windows(2).all(|w| w[0].0 <= w[1].0 + 1e-9) && p.last().unwrap().0 == 100.0, "{p:?}");
    assert!(p.iter().any(|x| x.1.contains('行')));
}

#[test]
fn 最初から中断なら何もしない() {
    let b = Bench::new();
    let job = b.job(&[]);
    job.cancel.store(true, SeqCst);
    assert_eq!(b.go(&job, None), 1);
    assert!(b.last()["errors"].as_array().unwrap().contains(&json!(CANCELLED)));
    assert_eq!(b.last()["result"], "cancelled");
    assert!(names(&b.share()).is_empty());
}

#[test]
fn 想定外のエラーでも記録が残る() {
    struct Broken;
    impl Extractor for Broken {
        fn extract(&mut self, _: &Path, _: &str, _: &Path, _: Progress) -> Result<PathBuf> {
            panic!("わざと落とす")
        }
    }
    let b = Bench::new();
    assert_eq!(b.go(&b.job(&[]), Some(Box::new(Broken))), 1);
    let r = b.record();
    assert_eq!(r["result"], "error");
    assert!(r["errors"][0].as_str().unwrap().contains("わざと落とす"), "{}", r["errors"]);
}

#[test]
fn 対象が無い() {
    let b = Bench::new();
    assert_eq!(b.run(&["NAI"]), 1);
    assert!(b.last()["errors"][0].as_str().unwrap().contains("処理対象の RNE がありません"));
}
