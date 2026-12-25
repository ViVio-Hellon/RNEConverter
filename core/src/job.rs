//! 実行フロー（旧 起動開始() + データ作成() の置き換え）。
//!
//! 1. 作業フォルダの掃除、バックアップ（旧 Ms1）
//! 2. RNE ごとに: 抽出（SymNavi → TSV）→ 型推定 → SQLite 生成（ローカル）→ 共有フォルダへ差し替え配布
//! 3. 実行記録（<log.dir>/runs/…/<実行番号>.json と runtime/last_run.json。runlog.rs / diagnose.rs）
//!
//! 旧 VBA との違い:
//! - 1 つの RNE が失敗しても次の RNE を処理し、最後にまとめて失敗を報告する。
//! - 失敗しても Excel が残ることはなく、終了コードとログで分かる。
//! - 出力は「完成してから差し替え」なので、読む側が古いファイルを開いていても処理は止まらない。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::backup::run_backups;
use crate::buildinfo;
use crate::config::{resolve_rne, RneEntry, Settings};
use crate::diagnose::{classify, phase_label, title_of};
use crate::error::{Error, Kind, OnPath, Result};
use crate::extract::{procs, symnavi::SymNaviExtractor, Extractor, TsvDirExtractor};
use crate::locking::share_lock;
use crate::logsetup;
use crate::paths::AppPaths;
use crate::progress::{Fractions, Phase, Reporter, Scope};
use crate::pyfmt::{commau, dumps_indent, iso_now, repr_float, round_to, stamp_now};
use crate::runlog::{save_record, RunRecorder};
use crate::store::csv_writer::{write_csv, Encoding};
use crate::store::parquet_check::check_parquet;
use crate::store::parquet_writer::write_parquet;
use crate::store::publisher::{publish, Options};
use crate::store::sqlite_writer::{build_database, Spec};
use crate::transform::tsv_reader::read_tsv;
use crate::transform::typing_rules::{convert_rows, infer_types};

const LOG: &str = "rneconverter";
const CANCELLED: &str = "利用者が中断しました";

/// 1 回の実行の指定
pub struct Job<'a> {
    pub settings: &'a Settings,
    pub paths: &'a AppPaths,
    pub reporter: Arc<dyn Reporter>,
    /// この出力名だけ（空ならすべて）
    pub only: Vec<String>,
    /// 抽出方式の一時的な上書き
    pub mode: Option<String>,
    /// 立ったら次の RNE に進む前に止める（処理中の RNE は子プロセスを止めて失敗扱い）
    pub cancel: Arc<AtomicBool>,
}

pub fn log_target(s: &Settings, paths: &AppPaths) -> PathBuf {
    if s.log.dir.is_empty() { paths.logs.clone() } else { s.log.dir.clone().into() }
}

pub fn make_extractor(s: &Settings, mode: Option<&str>, paths: &AppPaths) -> Box<dyn Extractor> {
    if mode.unwrap_or(&s.extract.mode) == "tsv_dir" {
        Box::new(TsvDirExtractor(s.extract.tsv_dir.clone().into()))
    } else {
        Box::new(SymNaviExtractor::new(s, &paths.runtime.join("scripts")))
    }
}

/// 途中の結果。生成のスレッドからも書く
#[derive(Default)]
struct State {
    results: Vec<Value>,
    errors: Vec<String>,
    cancelled: bool,
}

/// 実行する。実行記録は必ず残す。戻り値は終了コード（0 = 全部成功 / 1 = 失敗・中断あり）
pub fn run(job: &Job, rec: Arc<RunRecorder>) -> i32 {
    run_with(job, rec, make_extractor(job.settings, job.mode.as_deref(), job.paths))
}

fn run_with(job: &Job, rec: Arc<RunRecorder>, extractor: Box<dyn Extractor>) -> i32 {
    let st = Mutex::new(State::default());
    // 想定外のエラー（panic）でも記録は残す
    let body = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_body(job, &rec, extractor, &st)));
    let rc = body.unwrap_or_else(|p| {
        let e = panic_error(&*p);
        log::error!(target: LOG, "実行中に予期しないエラー（実行番号 {}）: {}", rec.run_id, e.message);
        rec.note_error("全体", &e.typed(), &classify(&e, ""));
        let msg = format!("予期しないエラーで止まりました: {}。実行番号 {}", e.message, rec.run_id);
        st.lock().unwrap_or_else(|x| x.into_inner()).errors.push(e.typed());
        job.reporter.fail(&msg);
        1
    });
    let st = st.into_inner().unwrap_or_else(|x| x.into_inner());
    let record = rec.finish(rc, &st.errors, st.cancelled);
    let saved = save_record(&record, &log_target(job.settings, job.paths), &job.paths.logs);
    let last = json!({
        "run_id": rec.run_id, "started": record["started"], "finished": record["finished"], "host": record["host"], "version": buildinfo::VERSION,
        "result": record["result"], "record": saved["path"], "results": st.results, "errors": st.errors,
    });
    let p = job.paths.runtime.join("last_run.json");
    if let Err(e) = std::fs::write(&p, dumps_indent(&last, 2)) {
        log::warn!(target: LOG, "last_run.json を書けません: {e}");
    }
    logsetup::flush();
    rc
}

fn panic_error(p: &(dyn std::any::Any + Send)) -> Error {
    let m = p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()));
    Error::new(Kind::Runtime, m.unwrap_or_else(|| "内部エラー".into()))
}

/// 作業フォルダの、24 時間より古いファイルを消す
fn cleanup_work(work: &Path) {
    for e in std::fs::read_dir(work).into_iter().flatten().flatten() {
        let old = e.metadata().ok().filter(|m| m.is_file()).and_then(|m| m.modified().ok()?.elapsed().ok());
        if old.is_some_and(|a| a > Duration::from_secs(24 * 3600)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// 取り出しまで済んだ 1 本
struct Extracted<'a> {
    entry: &'a RneEntry,
    rne: PathBuf,
    tsv: PathBuf,
    /// 使い終わったら TSV を消してよいか
    owned: bool,
    began: Instant,
    scope: Scope,
}

/// 実行 1 回の間、変わらないもの
struct Run<'a> {
    job: &'a Job<'a>,
    rec: Arc<RunRecorder>,
    st: &'a Mutex<State>,
    /// 配布（共有フォルダのロック）は 1 本ずつ。並んだ生成どうしが、共有ロックを取り合わないように
    publish: Mutex<()>,
}

struct Built {
    rows: usize,
    columns: usize,
    published: String,
    seconds: f64,
}

/// SQLite のほかに選ばれた形式
#[derive(Clone, Copy, PartialEq)]
enum Extra {
    Csv,
    Parquet,
}

fn run_body(job: &Job, rec: &Arc<RunRecorder>, mut ex: Box<dyn Extractor>, st: &Mutex<State>) -> i32 {
    let (s, rep) = (job.settings, &job.reporter);
    let error = |m: String| st.lock().unwrap().errors.push(m);
    cleanup_work(&job.paths.work);

    if !s.backup_list.is_empty() {
        rep.stage("バックアップ中");
        for r in run_backups(&s.backup_list, s.backup_min_size) {
            st.lock().unwrap().results.push(json!({"backup": r.file, "status": r.status, "detail": r.detail}));
            if r.status == "error" {
                error(format!("backup {}: {}", r.file, r.detail));
                rec.note_error(&format!("バックアップ {}", r.file), &r.detail, "BAK-001");
            }
        }
    }

    let targets: Vec<&RneEntry> = s.rne_list.iter().filter(|e| e.enabled && (job.only.is_empty() || job.only.contains(&e.output))).collect();
    if targets.is_empty() {
        let msg = "処理対象の RNE がありません（enabled=true の定義が無い、または --only が一致しない）";
        error(msg.into());
        rec.note_error("RNE 一覧", msg, "CFG-001");
    }
    targets.iter().for_each(|e| rep.item(&e.output, "waiting", &e.rne));
    match ex.receive() {
        "api_compare" => rep.stage("拡張 API で測っています（試験。終わったら今の方式で取り出します）"),
        "api" => rep.stage("拡張 API で全 RNE を取り出しています（SymNavi の画面は使いません）"),
        _ => {}
    }
    let rne_dir = Path::new(&s.extract.rne_dir);
    let items: Vec<_> = targets.iter().map(|e| (e.output.clone(), resolve_rne(rne_dir, &e.rne))).collect();
    ex.before_run(&items, &job.paths.work);

    // SymNavi からの取り出しは 1 本ずつ（SymNavi は同時に 1 つしか動かせない）。
    // 取り出し終わった RNE の変換・SQLite 生成・配布は、次の RNE の取り出しと並べて別のスレッドで進める
    let run = Run { job, rec: rec.clone(), st, publish: Mutex::new(()) };
    let parallel = s.output.parallel_build && targets.len() > 1;
    std::thread::scope(|sc| {
        let (tx, rx) = mpsc::channel::<Extracted>();
        let rx = Arc::new(Mutex::new(rx));
        if parallel {
            for n in 0..2 {
                let (rx, run) = (rx.clone(), &run);
                let work = move || loop {
                    let next = rx.lock().unwrap().recv();
                    match next {
                        Ok(x) => run.build(x),
                        Err(_) => return,
                    }
                };
                std::thread::Builder::new().name(format!("build_{n}")).spawn_scoped(sc, work).expect("スレッドを作れません");
            }
        }
        run.extract_all(&mut *ex, &targets, &|x| if parallel { tx.send(x).expect("生成のスレッドがありません") } else { run.build(x) }, parallel);
        // SymNavi は 1 回だけ起動して全 RNE を続けて処理する。取り出しが終わったらすぐ閉じる（生成の終わりは待たない）
        ex.close_session();
        drop(tx); // 生成のスレッドは、残りを終えたら抜ける（ここで待つ）
    });

    let mut state = st.lock().unwrap();
    if state.cancelled && !state.errors.iter().any(|e| e == CANCELLED) {
        state.errors.push(CANCELLED.into());
    }
    rep.progress(100.0, 100.0, "すべての処理が終わりました");
    if job.cancel.load(SeqCst) {
        procs::kill_children();
    }
    if !state.errors.is_empty() {
        rep.fail(&format!("{} 件の失敗があります。実行番号 {}（「履歴」タブで原因の手がかりを見られます）", state.errors.len(), rec.run_id));
        return 1;
    }
    let ok: Vec<String> = state.results.iter().filter(|r| r["status"] == "ok").map(|r| format!("{} {}行", r["output"].as_str().unwrap_or(""), r["rows"])).collect();
    rep.done(&format!("{} を {} へ配布しました", ok.join("、"), s.output.save_dir));
    0
}

impl<'a> Run<'a> {
    fn extract_all(&self, ex: &mut dyn Extractor, targets: &[&'a RneEntry], next: &dyn Fn(Extracted<'a>), parallel: bool) {
        let (rep, total) = (&self.job.reporter, targets.len());
        let fractions = Arc::new(Fractions::default());
        for (i, &entry) in targets.iter().enumerate() {
            if self.job.cancel.load(SeqCst) {
                let mut st = self.st.lock().unwrap();
                st.cancelled = true;
                st.errors.push(CANCELLED.into());
                targets[i..].iter().for_each(|e| rep.item(&e.output, "error", "中断"));
                return;
            }
            rep.step(i, total, &format!("{} ({})", entry.output, entry.rne));
            let began = Instant::now();
            match self.extract(ex, entry, &fractions, i, total, began) {
                Err(e) => {
                    self.failed(entry, &e, began); // 1 本の失敗で残りを止めない
                    continue;
                }
                Ok(x) => {
                    if parallel {
                        rep.item(&entry.output, "running", "変換・生成・配布中（次の RNE と並行）");
                    }
                    next(x);
                }
            }
            rep.step(i + 1, total, &format!("{} 取り出し完了", entry.output));
        }
    }

    /// 前半: SymNavi から取り出す
    fn extract(&self, ex: &mut dyn Extractor, entry: &'a RneEntry, fractions: &Arc<Fractions>, index: usize, total: usize, began: Instant) -> Result<Extracted<'a>> {
        let (s, rep) = (self.job.settings, &self.job.reporter);
        let rne = resolve_rne(Path::new(&s.extract.rne_dir), &entry.rne);
        self.rec.item(entry, Some(&rne));
        let rec = self.rec.clone();
        let scope = Scope {
            reporter: rep.clone(),
            fractions: fractions.clone(),
            index,
            total,
            name: entry.output.clone(),
            on_phase: Arc::new(move |name, phase, text| rec.phase(name, phase.name(), text)),
        };
        rep.item(&entry.output, "running", "抽出中");
        rep.stage(&format!("{}: 取り出し中", entry.output));
        scope.update(Phase::Extract, 0.0, "開始");
        let (shown, last) = (scope.clone(), Mutex::new((0.0, String::new())));
        let progress = Arc::new(move |frac: Option<f64>, text: &str| {
            let (f, t) = {
                let mut l = last.lock().unwrap();
                l.0 = frac.unwrap_or(l.0);
                if !text.is_empty() {
                    l.1 = text.into();
                }
                l.clone()
            };
            shown.update(Phase::Extract, f, &t);
        });
        let tsv = ex.extract(&rne, &entry.output, &self.job.paths.work, progress)?;
        Ok(Extracted { entry, rne, tsv, owned: ex.owns_tsv(), began, scope })
    }

    /// 後半（変換 → SQLite 生成 → 配布）を、結果の記録まで。panic しても残りは続ける
    fn build(&self, x: Extracted) {
        let (entry, began) = (x.entry, x.began);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.build_one(&x))).unwrap_or_else(|p| Err(panic_error(&*p)));
        match r {
            Err(e) => self.failed(entry, &e, began),
            Ok(b) => {
                self.st.lock().unwrap().results.push(json!({
                    "output": entry.output, "rows": b.rows, "columns": b.columns, "published": b.published, "seconds": b.seconds, "status": "ok",
                }));
                self.rec.item_done(&entry.output, b.rows, b.columns, &b.published, b.seconds);
                self.job.reporter.item(&entry.output, "ok", &format!("{} 行 / {} 秒", commau(b.rows), repr_float(b.seconds)));
            }
        }
    }

    fn failed(&self, entry: &RneEntry, e: &Error, began: Instant) {
        let cancelled = self.job.cancel.load(SeqCst);
        let info = self.rec.item_failed(&entry.output, e, cancelled);
        let s = |k: &str| info[k].as_str().unwrap_or("").to_string();
        let (code, phase) = (s("code"), s("phase"));
        if e.expected() || cancelled {
            log::error!(target: LOG, "{} 失敗 [{code} {} / {}]: {e}", entry.output, title_of(&code), phase_label(&phase));
        } else {
            logsetup::exception(LOG, &format!("{} 失敗 [{code} / {}]: {e}", entry.output, phase_label(&phase)), e);
        }
        let msg = if cancelled { s("message") } else { e.to_string() };
        {
            let mut st = self.st.lock().unwrap();
            st.results.push(json!({"output": entry.output, "status": "error", "error": msg, "code": code}));
            st.errors.push(format!("{}: {msg}", entry.output));
            st.cancelled |= cancelled;
        }
        let short: String = msg.chars().take(120).collect();
        self.job.reporter.item(&entry.output, "error", &format!("[{code}] {short} ({:.0} 秒)", began.elapsed().as_secs_f64()));
    }

    /// 中断されたら、段階の区切り（生成の前・配布の前）で止める（配布し終えたものは残る）
    fn check_cancel(&self, place: &str) -> Result<()> {
        if self.job.cancel.load(SeqCst) {
            return Err(Error::new(Kind::Cancelled, format!("{CANCELLED}（{place}の前）")));
        }
        Ok(())
    }

    fn publish(&self, local: &Path, name: &str, ext: &str) -> Result<PathBuf> {
        let (o, l) = (&self.job.settings.output, &self.job.settings.lock);
        let dest = Path::new(&o.save_dir);
        let _one = self.publish.lock().unwrap_or_else(|x| x.into_inner());
        let _held = share_lock(dest, l.share_lock, l.stale_minutes)?;
        publish(local, dest, name, ext, &Options { retries: o.replace_retries, wait_sec: o.replace_wait_sec, keep_versions: o.keep_versions, pointer: o.write_pointer })
    }

    fn build_one(&self, x: &Extracted) -> Result<Built> {
        let (rep, out, name) = (&self.job.reporter, &self.job.settings.output, x.entry.output.as_str());
        let update = |p: Phase, f: f64, t: &str| x.scope.update(p, f, t);
        let stage = |t: &str| rep.stage(&format!("{name}: {t}"));
        self.rec.bind(name);

        rep.item(name, "running", "変換中");
        stage("変換中");
        update(Phase::Convert, 0.1, "TSV を読み込み中");
        let (columns, raw) = read_tsv(&x.tsv)?;
        update(Phase::Convert, 0.5, &format!("{} 行 × {} 列、型を判定中", commau(raw.len()), columns.len()));
        let tsv_name = x.tsv.file_name().unwrap_or_default().to_string_lossy();
        log::info!(target: LOG, "{name}: {} 行 × {} 列（{tsv_name}）", raw.len(), columns.len());
        let types = infer_types(&columns, &raw, &x.entry.type_overrides)?;
        let rows = convert_rows(&raw, &types, out.empty_as_null);
        drop(raw);
        update(Phase::Convert, 1.0, "変換完了");

        let db = self.job.paths.work.join(format!("{name}_{}.sqlite3", stamp_now()));
        let table = x.entry.table_name.as_deref().unwrap_or(&out.table_name);
        let meta: Vec<(String, String)> = [
            ("source_rne", x.rne.file_name().unwrap_or_default().to_string_lossy().into_owned()),
            ("source_tsv", tsv_name.into_owned()),
            ("tool_version", buildinfo::VERSION.into()),
            ("empty_as_null", if out.empty_as_null { "True" } else { "False" }.into()),
            ("run_id", self.rec.run_id.clone()),
        ]
        .map(|(k, v)| (k.to_string(), v))
        .to_vec();
        let extras: Vec<Extra> = [(out.also_write_csv, Extra::Csv), (out.also_write_parquet, Extra::Parquet)].into_iter().filter(|e| e.0).map(|e| e.1).collect();

        // SQLite（Parquet は、これと照合してから配布する）
        let mut count = rows.len();
        if out.write_sqlite {
            self.check_cancel("SQLite 生成")?;
            rep.item(name, "running", "SQLite 生成中");
            stage("SQLite を生成中");
            update(Phase::Build, 0.0, "SQLite を生成中");
            let spec = Spec { table, columns: &columns, types: &types, meta: &meta, key_columns: &x.entry.key_columns, journal_mode: &out.journal_mode };
            #[cfg(debug_assertions)] // 画面の試験で「実行中」を見るため（配る exe には入らない）
            if let Some(ms) = std::env::var("RNE_TEST_SLOW_MS").ok().and_then(|v| v.parse().ok()) {
                std::thread::sleep(std::time::Duration::from_millis(ms));
            }
            count = build_database(&db, &spec, &rows, &mut |f, t| update(Phase::Build, f, &t))?;
        } else {
            update(Phase::Build, 1.0, "SQLite は出力しない設定");
        }

        self.check_cancel("配布")?;
        rep.item(name, "running", "配布中");
        stage("共有フォルダへ配布中");
        update(Phase::Publish, 0.1, &format!("{} へコピー中", out.save_dir));
        let mut published = None;
        if out.write_sqlite {
            let p = self.publish(&db, name, ".sqlite3")?;
            update(Phase::Publish, if extras.is_empty() { 1.0 } else { 0.7 }, &format!("配布完了: {}", p.file_name().unwrap_or_default().to_string_lossy()));
            published = Some(p);
        }
        for (i, kind) in extras.iter().enumerate() {
            let (label, ext) = if *kind == Extra::Csv { ("CSV", "csv") } else { ("Parquet", "parquet") };
            stage(&format!("{label} を配布中"));
            let local = db.with_extension(ext);
            let r = (|| {
                if *kind == Extra::Csv {
                    let enc = Encoding::parse(&out.csv_encoding).ok_or_else(|| Error::new(Kind::Value, format!("unknown encoding: {}", out.csv_encoding)))?;
                    write_csv(&local, &columns, &rows, enc)?;
                } else {
                    let mut m = vec![("generated_at".to_string(), iso_now()), ("table".into(), table.into())];
                    m.extend(meta.iter().cloned());
                    write_parquet(&local, &columns, &types, &rows, &m, table)?;
                    #[cfg(test)]
                    if tests::SPOIL.get() {
                        write_parquet(&local, &columns, &types, &rows[1..], &m, table)?;
                    }
                    stage("Parquet を照合中");
                    let n = check_parquet(&local, &columns, &types, &rows, out.write_sqlite.then_some((db.as_path(), table)))?;
                    let base = if out.write_sqlite { "SQLite" } else { "元の値" };
                    log::info!(target: LOG, "{name}: Parquet の照合 OK。{base} と全 {n} 行 × {} 列が一致", columns.len());
                }
                self.publish(&local, name, &format!(".{ext}"))
            })();
            let _ = std::fs::remove_file(&local); // 作業用は残さない
            let p = r?;
            published.get_or_insert(p);
            update(Phase::Publish, 0.7 + 0.3 * (i + 1) as f64 / extras.len() as f64, &format!("{label} 配布完了"));
        }
        if out.write_sqlite && out.also_write_local_copy {
            let keep = self.job.paths.backup.join(format!("{name}.sqlite3"));
            if let Err(e) = std::fs::copy(&db, &keep).on(&keep) {
                log::warn!(target: LOG, "ローカル控えのコピーに失敗: {e}");
            }
        }
        let _ = std::fs::remove_file(&db);
        if x.owned {
            let _ = std::fs::remove_file(&x.tsv);
        }
        Ok(Built {
            rows: count,
            columns: columns.len(),
            published: published.map(|p| p.display().to_string()).unwrap_or_else(|| "None".into()),
            seconds: round_to(x.began.elapsed().as_secs_f64(), 1),
        })
    }
}

#[cfg(test)]
#[path = "job_tests.rs"]
mod tests;
