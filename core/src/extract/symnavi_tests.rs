//! SymNavi 抽出の試験。SymNavi・DDE・画面・クリップボード・VBScript は偽物に差し替える。

use super::*;
use crate::extract::clipboard::Table;
use crate::extract::dde::{Reply, BUSY, FACK, NOTPROCESSED};
use crate::logsetup::{self, Level, Rec, Sink};
use crate::testutil::{fixture, settings};
use serde_json::json;
use std::sync::atomic::{AtomicU32, AtomicUsize};
use std::sync::MutexGuard;
use std::thread::ThreadId;

const OK: Reply = Reply { ok: true, flags: FACK, err: 0 };
const REFUSED: Reply = Reply { ok: false, flags: 0, err: NOTPROCESSED };
const BUSY_R: Reply = Reply { ok: false, flags: 0, err: BUSY };

// ---------------- 偽物 ----------------

/// このスレッドが書いたログだけを集める（ほかの試験と混ざらないように）
struct Capture(Mutex<Vec<String>>, ThreadId);
impl Sink for Capture {
    fn emit(&self, r: &Rec) {
        if std::thread::current().id() == self.1 {
            self.0.lock().unwrap().push(r.msg.clone());
        }
    }
}
struct Logs(Arc<Capture>, u64);
impl Logs {
    fn start() -> Self {
        let c = Arc::new(Capture(Mutex::default(), std::thread::current().id()));
        Logs(c.clone(), logsetup::add_sink(Level::Info, c))
    }
    fn all(&self) -> Vec<String> {
        self.0 .0.lock().unwrap().clone()
    }
    fn any(&self, part: &str) -> bool {
        self.all().iter().any(|l| l.contains(part))
    }
    fn find(&self, part: &str) -> String {
        self.all().into_iter().find(|l| l.contains(part)).unwrap_or_else(|| panic!("{part} がログに無い: {:#?}", self.all()))
    }
}
impl Drop for Logs {
    fn drop(&mut self) {
        logsetup::remove_sink(self.1);
    }
}

type Action = Arc<dyn Fn(&str) + Send + Sync>;

/// Windows の DDE の代わり。connect_fail 回は接続に失敗し、save の順に保存の結果を返す（最後の 1 つは繰り返す）
#[derive(Clone)]
struct FakeDde(Arc<Mutex<DdeState>>);
struct DdeState {
    connect_fail: usize,
    open: Vec<Reply>,
    save: Vec<Reply>,
    commands: Vec<String>,
    on_save: Option<Action>,
    on_copy: Option<Action>,
    service: String,
    closed: bool,
}
impl FakeDde {
    fn new(on_save: Option<Action>) -> Self {
        FakeDde(Arc::new(Mutex::new(DdeState {
            connect_fail: 0, open: vec![OK], save: vec![OK], commands: vec![], on_save, on_copy: None, service: String::new(), closed: false,
        })))
    }
    fn set(self, f: impl FnOnce(&mut DdeState)) -> Self {
        f(&mut self.0.lock().unwrap());
        self
    }
    fn s(&self) -> MutexGuard<'_, DdeState> {
        self.0.lock().unwrap()
    }
    fn count(&self, head: &str) -> usize {
        self.s().commands.iter().filter(|c| c.starts_with(head)).count()
    }
    fn heads(&self) -> Vec<String> {
        self.s().commands.iter().map(|c| c.split('(').next().unwrap().to_string()).collect()
    }
}
struct FakeConv(FakeDde);
impl Drop for FakeConv {
    fn drop(&mut self) {
        self.0.s().closed = true;
    }
}
impl Dde for FakeConv {
    fn connect(&mut self, service: &str, topic: &str) -> bool {
        let mut s = self.0.s();
        s.service = format!("{service}/{topic}");
        if s.connect_fail > 0 {
            s.connect_fail -= 1;
            return false;
        }
        true
    }
    fn last_error(&self) -> u32 {
        0x400A
    }
    fn execute(&mut self, command: &str, _: u32) -> Reply {
        let next = |v: &mut Vec<Reply>| if v.len() > 1 { v.remove(0) } else { v[0] };
        let (r, act) = {
            let mut s = self.0.s();
            s.commands.push(command.into());
            if command.starts_with("[Save(") {
                let r = next(&mut s.save);
                (r, s.on_save.clone().filter(|_| r.ok))
            } else if command.starts_with("[Open(") {
                (next(&mut s.open), None)
            } else if command == "[Copy()]" {
                (OK, s.on_copy.clone())
            } else {
                (OK, None)
            }
        };
        if let Some(a) = act {
            a(command);
        }
        r
    }
    fn pump(&mut self, seconds: f64) {
        nap(seconds.min(0.01));
    }
}

fn save_path(command: &str) -> PathBuf {
    command.split('"').nth(1).unwrap().into()
}
fn text_writer() -> Option<Action> {
    Some(Arc::new(|c: &str| std::fs::write(save_path(c), crate::cp932::encode("ﾛｯﾄ番号\t数量\r\nL3283B0\t12\r\n0012\t\r\n")).unwrap()))
}
fn xls_writer() -> Option<Action> {
    Some(Arc::new(|c: &str| {
        std::fs::copy(fixture("symnavi_page1.xls"), save_path(c)).unwrap();
    }))
}

struct FakeProc {
    pid: u32,
    ended: AtomicBool,
    kills: Arc<AtomicUsize>,
}
impl Process for FakeProc {
    fn pid(&self) -> u32 {
        self.pid
    }
    fn poll(&self) -> Option<i32> {
        self.ended.load(SeqCst).then_some(1)
    }
    fn kill(&self) {
        self.ended.store(true, SeqCst);
        self.kills.fetch_add(1, SeqCst);
    }
}

#[derive(Default)]
struct FakeDesktop {
    available: bool,
    windows: Mutex<Vec<Win>>,
    clicked: Mutex<Vec<String>>,
    minimized: Mutex<Vec<u32>>,
}
impl Desktop for FakeDesktop {
    fn available(&self) -> bool {
        self.available
    }
    fn windows(&self) -> Vec<Win> {
        self.windows.lock().unwrap().clone()
    }
    fn click(&self, dialog: usize, label: &str) -> bool {
        self.clicked.lock().unwrap().push(label.into());
        self.windows.lock().unwrap().retain(|w| w.hwnd != dialog);
        true
    }
    fn minimize(&self, pid: u32) -> usize {
        self.minimized.lock().unwrap().push(pid);
        1
    }
    fn close(&self, _: u32) -> usize {
        0
    }
}

/// クリップボードの代わり。SymNavi の [Copy()] で中身が載る
#[derive(Clone)]
struct FakeClip(Arc<ClipState>);
struct ClipState {
    available: bool,
    seq: AtomicU32,
    owner: u32,
    content: Option<Vec<u8>>,
    put: Mutex<Vec<String>>,
}
impl FakeClip {
    fn new(content: Option<&str>, owner: u32) -> Self {
        let content = content.map(crate::cp932::encode);
        FakeClip(Arc::new(ClipState { available: true, seq: AtomicU32::new(10), owner, content, put: Mutex::default() }))
    }
    fn none() -> Self {
        FakeClip(Arc::new(ClipState { available: false, seq: AtomicU32::new(0), owner: 0, content: None, put: Mutex::default() }))
    }
    fn dde(&self, on_save: Option<Action>) -> FakeDde {
        let me = self.clone();
        FakeDde::new(on_save).set(|s| {
            s.on_copy = Some(Arc::new(move |_| {
                if me.0.content.is_some() {
                    me.0.seq.fetch_add(1, SeqCst);
                }
            }))
        })
    }
}
impl Clipboard for FakeClip {
    fn available(&self) -> bool {
        self.0.available
    }
    fn sequence(&self) -> u32 {
        self.0.seq.load(SeqCst)
    }
    fn owner_pid(&self) -> u32 {
        self.0.owner
    }
    fn read_table(&self) -> Result<Table> {
        Ok(Table { format: "Csv".into(), data: self.0.content.clone().unwrap(), names: vec!["Csv".into(), "CF_TEXT".into()] })
    }
    fn get_text(&self) -> Option<String> {
        Some("利用者のメモ".into())
    }
    fn put_text(&self, t: Option<&str>) {
        self.0.put.lock().unwrap().push(t.unwrap_or("").into());
    }
}

/// 呼ばれたスクリプトの名前と引数
type Calls = Arc<Mutex<Vec<(String, Vec<String>)>>>;

/// symnavi_dde.vbs / xls_to_tsv.vbs の代わり。lines を順に流し、結果を作る
#[derive(Clone, Default)]
struct FakeVbs {
    lines: Vec<&'static str>,
    timeout: bool,
    calls: Calls,
}
impl Vbs for FakeVbs {
    fn run(&self, script: &str, args: &[String], on_line: OnLine) -> Result<()> {
        self.calls.lock().unwrap().push((script.into(), args.to_vec()));
        for l in &self.lines {
            on_line(l)?;
        }
        if self.timeout {
            return Err(Error::extract("VBScript が失敗しました (symnavi_dde.vbs rc=6): output missing", "SYM-099"));
        }
        std::fs::copy(fixture("symnavi_page1.xls"), &args[3]).unwrap();
        Ok(())
    }
}

// ---------------- 台 ----------------

type Shown = Arc<Mutex<Vec<(Option<f64>, String)>>>;

struct Bench {
    dir: PathBuf,
    rne: PathBuf,
    ex: SymNaviExtractor,
    starts: Arc<AtomicUsize>,
    /// 閉じた回数（偽の画面は「閉じる」を受け付けないので、終わらせた数と同じ）
    stops: Arc<AtomicUsize>,
    made: Arc<AtomicUsize>,
    vbs: FakeVbs,
    desktop: Arc<FakeDesktop>,
    shown: Shown,
}

impl Bench {
    fn new(fakes: Vec<FakeDde>, tweak: impl FnOnce(&mut Settings)) -> Self {
        Self::full(fakes, FakeClip::none(), FakeVbs::default(), FakeDesktop::default(), tweak)
    }

    fn full(fakes: Vec<FakeDde>, clip: FakeClip, vbs: FakeVbs, desktop: FakeDesktop, tweak: impl FnOnce(&mut Settings)) -> Self {
        let dir = crate::testutil::tmp("symnavi");
        let rne = dir.join("【生産】引当仕掛.RNE");
        std::fs::write(&rne, "x").unwrap();
        let mut s = settings();
        s.symnavi.save_dir = String::new();
        s.symnavi.dde_timeout_sec = 300;
        s.symnavi.receive = "file".into();
        s.symnavi.dde_client = "python".into();
        s.symnavi.exe = "C:\\NAVICL\\bin\\SymNavi.exe".into();
        s.credentials = Credentials { id: "secret-id".into(), pass: "pw".into() };
        tweak(&mut s);
        let (starts, stops, made) = <(Arc<AtomicUsize>, Arc<AtomicUsize>, Arc<AtomicUsize>)>::default();
        let (st, sp, mk) = (starts.clone(), stops.clone(), made.clone());
        let desktop = Arc::new(desktop);
        let parts = Parts {
            desktop: desktop.clone(),
            clipboard: Box::new(clip),
            dde: Box::new(move || Ok(Box::new(FakeConv(fakes[mk.fetch_add(1, SeqCst)].clone())))),
            launch: Box::new(move |_, _| {
                st.fetch_add(1, SeqCst);
                Ok(Some(Arc::new(FakeProc { pid: 4321, ended: AtomicBool::new(false), kills: sp.clone() })))
            }),
            vbs: Box::new(vbs.clone()),
            probe: Box::new(|_| panic!("API は呼ばれないはず")),
            timing: Timing { no_window: 0.0, after_window: 0.0, after_busy: 0.0, file_poll: 0.0, stable: 0.02, not_accepted: 0.05, reread: 0.0 },
        };
        let ex = SymNaviExtractor::with_parts(&s, &dir, parts);
        Bench { rne, dir, ex, starts, stops, made, vbs, desktop, shown: Shown::default() }
    }

    fn work(&self) -> PathBuf {
        self.dir.join("work_folder_with_a_long_name")
    }
    fn extract(&mut self, tag: &str) -> Result<PathBuf> {
        let shown = self.shown.clone();
        self.ex.extract(&self.rne.clone(), tag, &self.work(), Arc::new(move |f, t| shown.lock().unwrap().push((f, t.into()))))
    }
    fn run3(&mut self) -> Vec<PathBuf> {
        ["SIKAHIKI", "SIKALOT", "SIKAODR"].map(|t| self.extract(t).unwrap()).to_vec()
    }
    fn texts(&self) -> Vec<String> {
        self.shown.lock().unwrap().iter().map(|x| x.1.clone()).collect()
    }
    fn count(&self) -> (usize, usize, usize) {
        (self.starts.load(SeqCst), self.stops.load(SeqCst), self.made.load(SeqCst))
    }
}

fn lines(p: &Path) -> Vec<String> {
    std::fs::read_to_string(p).unwrap().lines().map(str::to_string).collect()
}

fn excel(s: &mut Settings) {
    s.symnavi.dde_client = "excel".into();
}

/// SymNavi がエラーの小窓を出したことにする（見張りが記録する）
fn error_box(shared: &Arc<Mutex<Option<Arc<Shared>>>>, only: &'static str, other: Option<Action>) -> Option<Action> {
    let shared = shared.clone();
    Some(Arc::new(move |c: &str| {
        if c.contains(only) {
            shared.lock().unwrap().as_ref().unwrap().dialog.lock().unwrap().error = "集計値を「x」に保存できませんでした。".into();
        } else if let Some(o) = &other {
            o(c);
        }
    }))
}

// ---------------- Excel 経由 ----------------

#[test]
fn 進み具合は日本語で_保存先は短い名前() {
    let vbs = FakeVbs {
        lines: vec![
            "connect wait sec=1", "connect ok channel=1 sec=2", "cmd open ok", "cmd save ok",
            "wait sec=5 limit=300 file=-1 own_books=0 other_books=0", "wait sec=60 limit=300 file=-1 own_books=0 other_books=0",
            "found workbook Book1 in own Excel -> saved", "output ok via=own-excel: x (10 bytes)",
        ],
        ..FakeVbs::default()
    };
    let mut b = Bench::full(vec![], FakeClip::none(), vbs, FakeDesktop::default(), excel);
    let tsv = b.extract("SIKAHIKI").unwrap();
    assert!(tsv.exists());
    let args = b.vbs.calls.lock().unwrap()[0].1.clone();
    assert!(args[3].ends_with("SIKAHIKI.xls"));
    assert_eq!(args[6], "Page1"); // シート名を渡す
    let texts = b.texts();
    assert!(texts.contains(&"SymNavi に接続しました".into()));
    assert!(texts.contains(&"SymNavi の結果を待っています（5 秒 / 上限 300 秒）".into()));
    let slow: Vec<_> = texts.iter().filter(|t| t.starts_with("SymNavi の結果を待っています（60 秒")).collect();
    assert!(slow.len() == 1 && slow[0].contains("通常より時間がかかっています")); // 60 秒を過ぎたら案内
    assert!(texts.contains(&"SymNavi の結果を Excel から受け取りました".into()));
    let fr: Vec<f64> = b.shown.lock().unwrap().iter().filter_map(|x| x.0).collect();
    assert!(fr.windows(2).all(|w| w[0] <= w[1]), "進み具合が逆戻りしている {fr:?}");
    assert!(!texts.iter().any(|t| t.contains("wait sec")), "英語のまま画面に出ている");
}

#[test]
fn 時間切れの説明() {
    let vbs = FakeVbs { lines: vec!["connect ok channel=1 sec=1", "cmd open ok", "cmd save ok"], timeout: true, ..FakeVbs::default() };
    let e = Bench::full(vec![], FakeClip::none(), vbs, FakeDesktop::default(), excel).extract("SIKAHIKI").unwrap_err();
    for part in ["届きませんでした", "保存完了待ち秒数", "【生産】引当仕掛.RNE"] {
        assert!(e.message.contains(part), "{e}");
    }
    assert_eq!(e.code, "SYM-004");
}

// ---------------- 直接（DDE） ----------------

#[test]
fn 直接は_excel_も_ace_も使わない() {
    let f = FakeDde::new(text_writer()).set(|s| s.connect_fail = 2);
    let mut b = Bench::new(vec![f.clone()], |_| {});
    let tsv = b.extract("SIKAHIKI").unwrap();
    b.ex.close_session();
    assert!(b.vbs.calls.lock().unwrap().is_empty());
    assert_eq!(lines(&tsv), ["ﾛｯﾄ番号\t数量", "L3283B0\t12", "0012\t"]);
    let s = f.s();
    assert_eq!(s.service, "SymNavi/Macro");
    assert!(s.commands[0].starts_with("[Open(\"") && s.commands[0].contains("【生産】引当仕掛.RNE"));
    assert!(s.commands[1].starts_with("[Save(\"") && s.commands[1].ends_with("SIKAHIKI.xls\", \"BIFF\")]"), "{}", s.commands[1]); // 既定は旧 VBA と同じ形式
    assert_eq!(s.commands.last().unwrap(), "[Close()]");
    assert!(s.closed);
    let t = b.texts();
    assert!(t.contains(&"SymNavi のログインを待っています（0 秒）".into()) && t.contains(&"SymNavi に接続しました".into()));
}

#[test]
fn 保存させるフォルダは設定の場所() {
    let f = FakeDde::new(text_writer());
    let dir = crate::testutil::tmp("save").join("work");
    let d = dir.clone();
    let mut b = Bench::new(vec![f.clone()], |s| s.symnavi.save_dir = d.display().to_string());
    b.extract("SIKAHIKI").unwrap();
    assert!(f.s().commands[1].contains(dir.join("SIKAHIKI.xls").to_str().unwrap()));
    assert!(!dir.join("SIKAHIKI.xls").exists()); // 読んだら消す
}

#[test]
fn 頼んだ形式に関係なく中身で読む() {
    // 実機: TXT を指定しても SymNavi は Excel 97-2003 で保存した → 中身を見て読む（ACE は使わない）
    let mut b = Bench::new(vec![FakeDde::new(xls_writer())], |s| s.symnavi.save_format = "TXT".into());
    let l = lines(&b.extract("SIKAHIKI").unwrap());
    assert!(b.vbs.calls.lock().unwrap().is_empty());
    assert!(l[0].starts_with("ﾛｯﾄ番号\t引当番号\t数量"));
    assert!(l[1].starts_with("L000001\t00000001\t1\t1.25\t2026-10-21 08:30:01"));
    assert_eq!(l.len(), 502);
}

/// 起動のたびに、その SymNavi の小窓の記録を試験から触れるようにする
fn expose(b: &mut Bench) -> Arc<Mutex<Option<Arc<Shared>>>> {
    let slot: Arc<Mutex<Option<Arc<Shared>>>> = Arc::default();
    b.ex.on_session = Some(slot.clone());
    slot
}

#[test]
fn 保存できない小窓なら旧方式に切り替える() {
    let vbs = FakeVbs { lines: vec!["connect ok channel=1 sec=1", "cmd open ok", "cmd save ok", "output ok via=file: x (3 bytes)"], ..FakeVbs::default() };
    let f = FakeDde::new(None);
    let mut b = Bench::full(vec![f.clone()], FakeClip::none(), vbs, FakeDesktop::default(), |_| {});
    let slot = expose(&mut b);
    f.s().on_save = error_box(&slot, "", None);
    let logs = Logs::start();
    assert!(b.extract("SIKAHIKI").unwrap().exists());
    assert!(logs.any("Excel 経由に切り替えます"));
    let names = |b: &Bench| std::mem::take(&mut *b.vbs.calls.lock().unwrap()).into_iter().map(|c| (c.0, c.1[3].clone())).collect::<Vec<_>>();
    let c = names(&b);
    assert!(c.len() == 1 && c[0].0 == "symnavi_dde.vbs" && c[0].1.ends_with(".xls")); // xls はツールで読む
    // 次の RNE は最初から Excel 経由（直接で小窓を出させない）
    b.extract("SIKALOT").unwrap();
    assert_eq!(names(&b).len(), 1);
    assert_eq!(f.count("[Save("), 1);
}

#[test]
fn 切り替えない設定なら報告し_同じ_symnavi_を使い続ける() {
    let f = FakeDde::new(None);
    let mut b = Bench::new(vec![f.clone()], |s| {
        s.symnavi.excel_fallback = false;
        s.symnavi.dde_timeout_sec = 5;
    });
    let slot = expose(&mut b);
    f.s().on_save = error_box(&slot, "SIKAHIKI", text_writer());
    assert_eq!(b.extract("SIKAHIKI").unwrap_err().code, "SYM-006");
    assert_eq!(f.count("[Save("), 1); // 小窓を何度も出させない
    assert!(b.extract("SIKALOT").unwrap().exists());
    b.ex.close_session();
    assert_eq!(b.count(), (1, 1, 1));
}

#[test]
fn 忙しい時は送り直す() {
    let f = FakeDde::new(text_writer()).set(|s| s.save = vec![BUSY_R, BUSY_R, OK]);
    let logs = Logs::start();
    Bench::new(vec![f.clone()], |_| {}).extract("SIKAHIKI").unwrap();
    assert_eq!(f.count("[Save("), 3);
    assert!(logs.any("cmd save busy"));
    assert!(logs.find("cmd save ok").contains("tries=3"));
}

#[test]
fn 処理されない保存は送り直してから報告() {
    let f = FakeDde::new(text_writer()).set(|s| s.save = vec![REFUSED]);
    let e = Bench::new(vec![f.clone()], |s| {
        s.symnavi.startup_wait_sec = 1;
        s.symnavi.excel_fallback = false;
    })
    .extract("SIKAHIKI")
    .unwrap_err();
    assert_eq!(e.code, "SYM-006");
    assert!(e.message.contains("NOTPROCESSED"), "{e}");
    assert!(f.count("[Save(") > 1);
    assert_eq!(f.s().commands.last().unwrap(), "[Close()]");
}

#[test]
fn 起動直後に断られた開く命令を送り直す() {
    // 実機: 起動直後（ログイン中とみられる）は開く命令を NOTPROCESSED で断る
    let f = FakeDde::new(text_writer()).set(|s| s.open = vec![REFUSED, REFUSED, OK]);
    let logs = Logs::start();
    let mut b = Bench::new(vec![f.clone()], |s| s.symnavi.startup_wait_sec = 30);
    b.extract("SIKAHIKI").unwrap();
    assert_eq!(f.count("[Open("), 3);
    assert!(logs.any("cmd open notprocessed tries=1"));
    assert!(logs.find("cmd open ok").contains("tries=3"));
    assert!(b.texts().iter().any(|t| t.starts_with("SymNavi の準備ができるのを待っています")));
}

#[test]
fn 開く命令がずっと断られる() {
    let f = FakeDde::new(text_writer()).set(|s| s.open = vec![REFUSED]);
    let e = Bench::new(vec![f], |s| s.symnavi.startup_wait_sec = 1).extract("SIKAHIKI").unwrap_err();
    assert_eq!(e.code, "SYM-003");
    assert!(e.message.contains("送り直しても"));
}

#[test]
fn 接続できない時は会話を切って閉じる() {
    let f = FakeDde::new(None).set(|s| s.connect_fail = 10_000);
    let mut b = Bench::new(vec![f.clone()], |s| s.symnavi.startup_wait_sec = 0);
    assert_eq!(b.extract("SIKAHIKI").unwrap_err().code, "SYM-002");
    assert!(f.s().closed);
    assert_eq!(b.count().1, 1);
}

// ---------------- 1 回だけ起動して続けて使う ----------------

#[test]
fn 起動は_1_回() {
    let f = FakeDde::new(text_writer());
    let mut b = Bench::new(vec![f.clone()], |_| {});
    let logs = Logs::start();
    let tsvs = b.run3();
    assert_eq!(b.count(), (1, 0, 1)); // 処理の間は閉じない
    b.ex.close_session();
    b.ex.close_session(); // 2 回呼んでもよい
    assert!(tsvs.iter().all(|t| t.exists()));
    assert_eq!(b.count(), (1, 1, 1));
    assert_eq!(f.heads(), ["[Open", "[Save", "[Close"].repeat(3));
    assert!(f.s().closed);
    for part in ["続けて使います（2 本目", "3 本を 1 回の起動で処理", "connect reuse n=2", "connect reuse n=3"] {
        assert!(logs.any(part), "{part}");
    }
    let first = logs.find("抽出の内訳 SIKAHIKI:");
    let later = logs.find("抽出の内訳 SIKALOT:");
    assert!(first.contains("起動・画面待ち") && first.contains("接続・ログイン"));
    assert!(!later.contains("起動・画面待ち")); // 2 本目は起動しない
    for part in ["開く", "問い合わせ（処理中）", "保存の指示", "保存の確認", "読込（TSV へ）", "合計"] {
        assert!(later.contains(part), "{later}");
    }
}

fn win(hwnd: usize, class: &str, title: &str, labels: &[&str], buttons: &[&str]) -> Win {
    let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect();
    Win {
        hwnd, class: class.into(), title: title.into(), pid: 4321, exe: "C:\\NAVICL\\bin\\SymNavi.exe".into(), labels: v(labels), buttons: v(buttons),
        ..Win::default()
    }
}

#[test]
fn 開いた後に最小化に戻す() {
    // SymNavi は 2 本目以降の RNE を開くと画面を元に戻して前に出す → 開いた後に最小化に戻す
    let d = FakeDesktop { available: true, windows: Mutex::new(vec![win(1, "Afx", "Navigator", &[], &[])]), ..FakeDesktop::default() };
    let mut b = Bench::full(vec![FakeDde::new(text_writer())], FakeClip::none(), FakeVbs::default(), d, |_| {});
    b.run3();
    b.ex.close_session();
    assert_eq!(*b.desktop.minimized.lock().unwrap(), [4321; 6]); // 1 本につき「開いた直後」と「処理中の後」の 2 回
}

#[test]
fn 設定で切れば毎回起動() {
    let mut b = Bench::new((0..3).map(|_| FakeDde::new(text_writer())).collect(), |s| s.symnavi.reuse_session = false);
    b.run3();
    assert_eq!(b.count(), (3, 3, 3));
}

#[test]
fn 続けて使った_symnavi_が答えなければ_1_度だけ起動し直す() {
    let first = FakeDde::new(text_writer()).set(|s| s.open = vec![OK, REFUSED]);
    let mut b = Bench::new(vec![first, FakeDde::new(text_writer()), FakeDde::new(text_writer())], |s| s.symnavi.startup_wait_sec = 1);
    let logs = Logs::start();
    b.run3();
    b.ex.close_session();
    assert!(logs.any("起動し直してやり直します"));
    assert_eq!(b.count(), (3, 3, 3)); // 1 本目 + 2 本目のやり直し + 3 本目（以降は 1 本ごと）
}

#[test]
fn 時間切れの_symnavi_は使い続けない() {
    // 受け付けたがファイルを作らない（実機で起きたこと）
    let mut b = Bench::new(vec![FakeDde::new(None), FakeDde::new(text_writer())], |s| s.symnavi.dde_timeout_sec = 1);
    let e = b.extract("SIKAHIKI").unwrap_err();
    assert_eq!(e.code, "SYM-004");
    assert!(e.message.contains("届きませんでした"));
    assert_eq!(b.count().1, 1);
    assert!(b.extract("SIKALOT").unwrap().exists());
    assert_eq!(b.count().0, 2);
}

#[test]
fn 起動できなければ起動済みと扱わない() {
    let mut b = Bench::new(vec![], |_| {});
    let st = b.starts.clone();
    b.ex.parts.launch = Box::new(move |_, _| {
        st.fetch_add(1, SeqCst);
        Err(Error::extract("SymNavi が見つかりません", "SYM-001"))
    });
    for _ in 0..2 {
        assert_eq!(b.extract("SIKAHIKI").unwrap_err().code, "SYM-001");
    }
    assert_eq!(b.count().0, 2);
}

// ---------------- クリップボード ----------------

const CSV: &str = "ﾛｯﾄ番号,数量,備考\r\nL3283B0,12,\"A, B\"\r\n0012,,\r\n";

fn clip_bench(clip: &FakeClip, f: &FakeDde, receive: &str) -> Bench {
    let r = receive.to_string();
    Bench::full(vec![f.clone()], clip.clone(), FakeVbs::default(), FakeDesktop::default(), |s| s.symnavi.receive = r)
}

#[test]
fn クリップボードなら保存させない() {
    let clip = FakeClip::new(Some(CSV), 0);
    let f = clip.dde(text_writer());
    let logs = Logs::start();
    let tsv = clip_bench(&clip, &f, "clipboard").extract("SIKAHIKI").unwrap();
    assert_eq!(lines(&tsv), ["ﾛｯﾄ番号\t数量\t備考", "L3283B0\t12\tA, B", "0012\t\t"]);
    assert_eq!(f.heads(), ["[Open", "[Copy", "[Close"]);
    assert_eq!(*clip.0.put.lock().unwrap(), ["利用者のメモ"]); // 利用者の文字を戻す
    assert!(logs.any("コピー（クリップボード）"));
}

#[test]
fn ほかのアプリの内容ならファイルで受け取る() {
    let clip = FakeClip::new(Some(CSV), 999);
    let f = clip.dde(text_writer());
    let logs = Logs::start();
    clip_bench(&clip, &f, "clipboard").extract("SIKAHIKI").unwrap();
    assert_eq!(f.count("[Save("), 1);
    assert!(logs.any("ファイル（保存）で受け取ります"));
}

#[test]
fn 何も載らなければファイルで受け取る() {
    let clip = FakeClip::new(None, 0);
    let f = clip.dde(text_writer());
    clip_bench(&clip, &f, "clipboard").extract("SIKAHIKI").unwrap();
    assert_eq!(f.count("[Save("), 1);
    assert!(clip.0.put.lock().unwrap().is_empty()); // 何も載っていなければ触らない
}

#[test]
fn 比べるは時間と違いを残す() {
    let clip = FakeClip::new(Some(CSV), 0);
    let f = clip.dde(xls_writer());
    let logs = Logs::start();
    let tsv = clip_bench(&clip, &f, "compare").extract("SIKAHIKI").unwrap();
    let saves: Vec<String> = f.s().commands.iter().filter(|c| c.starts_with("[Save(")).cloned().collect();
    assert_eq!(saves.len(), 2);
    assert!(saves[0].ends_with("_cmp.csv\",\"CSV\")]")); // 空白なしの書き方で CSV を試す
    assert!(saves[1].contains("\", \"BIFF\")]"));
    let l = logs.find("比べる SIKAHIKI");
    for part in ["ファイル（xls）", "クリップボード", "値のちがい", "CSV で保存", "中身は xls（形式の指定は効かない）"] {
        assert!(l.contains(part), "{l}");
    }
    assert_eq!(lines(&tsv).len(), 502); // 出力はファイル（xls）の方
    let left: Vec<_> = std::fs::read_dir(tsv.parent().unwrap()).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(left, [tsv]); // 比べた一時ファイルは消す
}

// ---------------- 拡張 API ----------------

fn left_over(b: &Bench) -> bool {
    std::fs::read_dir(b.work()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".txt"))
}

#[test]
fn api_と比べる() {
    let f = FakeDde::new(text_writer());
    let mut b = Bench::new(vec![f], |s| s.symnavi.receive = "api_compare".into());
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let s2 = seen.clone();
    b.ex.parts.probe = Box::new(move |p| {
        s2.lock().unwrap().extend(p.jobs.iter().map(|j| j.tag.clone()));
        std::fs::write(&p.jobs[0].out, "L3283B0\t12\n0012\t\n").unwrap();
        Ok(json!({"ok": true, "seconds": 4.2, "ps_version": "5.1", "ptr_size": 4, "language_mode": "FullLanguage",
            "steps": [{"name": "login", "sec": 0.7, "rc": 0, "err": ""}],
            "jobs": {"SIKAHIKI": {"ok": true, "sec": {"open": 0.4, "execute": 1.1, "total": 3.0}, "rows_written": 2, "fields": 2}}}))
    });
    let logs = Logs::start();
    b.ex.before_run(&[("SIKAHIKI".into(), b.rne.clone()), ("NONE".into(), b.dir.join("none.RNE"))], &b.work());
    let tsv = b.extract("SIKAHIKI").unwrap();
    assert_eq!(*seen.lock().unwrap(), ["SIKAHIKI"]); // RNE が無いものは測らない
    assert!(logs.any("拡張 API の測定: 全体 4.2 秒、ログイン 0.7 秒（rc=0 ）、データベース接続 -、PowerShell 5.1・32 bit・FullLanguage"));
    assert!(logs.find("API と比べる SIKAHIKI").contains("値のちがい そのまま 0 個 → 数の書式をそろえると 0 個"));
    assert_eq!(lines(&tsv)[0], "ﾛｯﾄ番号\t数量"); // 出力は今の方式
    assert!(!left_over(&b)); // API の出力は消す
}

#[test]
fn api_の失敗で実行は止めない() {
    let mut b = Bench::new(vec![FakeDde::new(text_writer())], |s| s.symnavi.receive = "api_compare".into());
    b.ex.parts.probe = Box::new(|_| Err(Error::new(Kind::Runtime, "32 bit の PowerShell がありません")));
    let logs = Logs::start();
    b.ex.before_run(&[("SIKAHIKI".into(), b.rne.clone())], &b.work());
    assert!(b.extract("SIKAHIKI").unwrap().exists());
    assert!(logs.any("拡張 API で測れませんでした"));
}

#[test]
fn ほかの受け取り方では_api_を呼ばない() {
    for r in ["file", "clipboard", "compare"] {
        let mut b = Bench::new(vec![], |s| s.symnavi.receive = r.into()); // 偽の API は呼ばれたら落ちる
        b.ex.before_run(&[("SIKAHIKI".into(), b.rne.clone())], &b.work());
    }
}

fn cols() -> Value {
    json!([{"what": "cp", "kind": 1, "i": 0, "name": "ﾛｯﾄ番号"}, {"what": "di", "kind": 3, "i": 0, "name": "条件"},
           {"what": "di", "kind": 4, "i": 0, "name": "数量"}, {"what": "di", "kind": 4, "i": 1, "name": "板厚"}])
}

/// (出力名, 本文, 件数, 列の情報)
fn probe_with(spec: Vec<(&'static str, &'static str, usize, Value)>) -> RunProbe {
    Box::new(move |p| {
        let mut jobs = json!({});
        for j in p.jobs {
            let s = spec.iter().find(|s| s.0 == j.tag).unwrap();
            std::fs::write(&j.out, s.1).unwrap();
            jobs[&j.tag] = json!({"ok": true, "sec": {"open": 0.2, "total": 1.0}, "fields": 3, "records": s.2, "cols": s.3});
        }
        Ok(json!({"ok": true, "seconds": 2.0, "steps": [], "jobs": jobs}))
    })
}

#[test]
fn api_の行を_tsv_にする() {
    let mut b = Bench::new(vec![], |s| s.symnavi.receive = "api".into());
    b.ex.parts.probe = probe_with(vec![("SIKAHIKI", "L1\t35.000\t1220.00\n0012\t0.0\t1,234.50\n", 2, cols())]);
    b.ex.before_run(&[("SIKAHIKI".into(), b.rne.clone())], &b.work());
    let tsv = b.extract("SIKAHIKI").unwrap();
    // 種類 3 は列ではない・数は xls と同じ形
    assert_eq!(lines(&tsv), ["ﾛｯﾄ番号\t数量\t板厚", "L1\t35\t1220", "0012\t0\t1234.5"]);
    assert_eq!(b.count(), (0, 0, 0)); // SymNavi の画面は起動しない
    assert!(!left_over(&b));
}

#[test]
fn api_がだめな_rne_だけ画面で取り出す() {
    let mut b = Bench::new(vec![FakeDde::new(text_writer())], |s| s.symnavi.receive = "api".into());
    let two = Value::from(cols().as_array().unwrap()[..2].to_vec());
    b.ex.parts.probe = probe_with(vec![("SIKAHIKI", "L1\t1\t2\n", 1, two), ("SIKALOT", "L1\t1\t2\n", 5, cols())]); // 列名が足りない・行数が合わない
    let logs = Logs::start();
    b.ex.before_run(&[("SIKAHIKI".into(), b.rne.clone()), ("SIKALOT".into(), b.rne.clone())], &b.work());
    for t in ["SIKAHIKI", "SIKALOT"] {
        assert_eq!(lines(&b.extract(t).unwrap())[0], "ﾛｯﾄ番号\t数量"); // 画面の方式の結果
    }
    for part in ["列名を決められません", "行数が合いません", "SymNavi の画面で取り出します"] {
        assert!(logs.any(part), "{part}");
    }
}

// ---------------- 小窓 ----------------

/// 小窓を出して見張りに見せる。戻り値: (記録された文言, エラー, 押したボタン)
fn show_box(title: &str, labels: &[&str], buttons: &[&str]) -> (String, String, Vec<String>) {
    let d = Arc::new(FakeDesktop { available: true, windows: Mutex::new(vec![win(7, "#32770", title, labels, buttons)]), ..FakeDesktop::default() });
    let shared = Arc::new(Shared::default());
    let s2 = shared.clone();
    let w = WindowWatcher::new("c:\\navicl\\bin\\symnavi.exe", d.clone(), vec!["secret-id".into(), "p".into()], Box::new(move |w, me| on_dialog(w, me, &s2)));
    w.poll();
    let clicked = d.clicked.lock().unwrap().clone();
    (shared.text(), shared.error(), clicked)
}

#[test]
fn 小窓の扱い() {
    // OK だけのエラーは記録して OK
    let (text, error, clicked) = show_box("Navigator クライアント", &["集計値を「C:\\w\\SIKAHIKI.xls」に保存できませんでした。"], &["OK"]);
    assert_eq!(clicked, ["OK"]);
    assert!(error.contains("保存できませんでした") && text.starts_with("SymNavi のエラー:「集計値"));
    // 案内は閉じるだけ
    let (_, error, clicked) = show_box("Navigator クライアント", &["問い合わせが終了しました。"], &["ＯＫ"]);
    assert_eq!((error.as_str(), clicked), ("", vec!["ＯＫ".to_string()]));
    // 確認（はい / いいえ）は押さずに知らせる。ID は伏せる
    let (text, _, clicked) = show_box("Navigator クライアント", &["ユーザ secret-id で接続中です。続けますか？"], &["はい", "いいえ"]);
    assert!(clicked.is_empty());
    assert!(text.contains("小窓") && text.contains("<伏せ字>") && !text.contains("secret-id"), "{text}");
    // 起動画面はキャンセル
    let (_, _, clicked) = show_box("起動画面", &[], &["新規", "開く", "キャンセル", "次回の起動時にもこの画面を表示"]);
    assert_eq!(clicked, ["キャンセル"]);
}

#[test]
fn 起動の引数と伏せ字() {
    let c = settings().symnavi;
    assert_eq!(login_args(&SymNavi { args: "-d -u".into(), server: "SRV".into(), ..c }, "u", "p"), "-d -u\"u\",\"p\",\"SRV\"");
}
