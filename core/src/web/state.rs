//! 実行状態とログ。**ツールに 1 つだけ持ち、全タブが同じものを見る。**
//!
//! どのタブから実行しても、どのタブを閉じても、処理は続く。
//! タブを開き直したり別のタブで開いたりしても、ここを読めば同じ進捗が出る。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::logsetup::{Rec, Sink};
use crate::progress::{ConsoleReporter, Reporter};
use crate::pyfmt::{iso, local, now, round_to};

const LOG_KEEP: usize = 3000;

/// ログを番号付きで保持する。画面は「前回の続きの番号から」取りに来る
#[derive(Default)]
pub struct LogBuffer(Mutex<(u64, VecDeque<(u64, String)>)>);

impl Sink for LogBuffer {
    fn emit(&self, r: &Rec) {
        let mut line = format!("{} {:<5} {}", local(r.created).format("%H:%M:%S"), r.level.name(), r.msg);
        if let Some(e) = &r.exc {
            line.push('\n');
            line.push_str(e.trim_end());
        }
        let mut s = self.0.lock().unwrap();
        s.0 += 1;
        let seq = s.0;
        s.1.push_back((seq, line));
        if s.1.len() > LOG_KEEP {
            s.1.pop_front();
        }
    }
}

impl LogBuffer {
    /// (最後の番号, 新しい方から limit 行まで)
    pub fn since(&self, seq: u64) -> (u64, Vec<Value>) {
        const LIMIT: usize = 500;
        let s = self.0.lock().unwrap();
        let new: Vec<_> = s.1.iter().filter(|l| l.0 > seq).collect();
        let tail = &new[new.len().saturating_sub(LIMIT)..];
        (s.0, tail.iter().map(|(n, l)| json!({"seq": n, "line": l})).collect())
    }
}

#[derive(Default)]
pub struct Job {
    pub job_id: u64,
    pub running: bool,
    pub started: Option<f64>,
    pub finished: Option<f64>,
    pub rc: Option<i32>,
    pub stage: String,
    pub overall: f64,
    pub current: f64,
    pub text: String,
    pub items: Vec<(String, String, String)>,
    pub result: String,
    pub result_ok: Option<bool>,
    pub started_by: String,
    pub run_id: String,
}

pub struct JobState {
    pub job: Mutex<Job>,
    pub cancel: Arc<AtomicBool>,
}

impl Default for JobState {
    fn default() -> Self {
        JobState { job: Mutex::new(Job { stage: "待機中".into(), ..Job::default() }), cancel: Arc::default() }
    }
}

impl JobState {
    /// 実行中でなければ新しい実行を始めて番号を返す。実行中なら None
    pub fn try_start(&self, started_by: &str) -> Option<u64> {
        let mut j = self.job.lock().unwrap();
        if j.running {
            return None;
        }
        self.cancel.store(false, SeqCst);
        *j = Job {
            job_id: j.job_id + 1,
            running: true,
            started: Some(now()),
            stage: "開始しています".into(),
            started_by: started_by.into(),
            ..Job::default()
        };
        Some(j.job_id)
    }

    pub fn finish(&self, rc: i32) {
        let mut j = self.job.lock().unwrap();
        j.running = false;
        j.finished = Some(now());
        j.rc = Some(rc);
        j.result_ok.get_or_insert(rc == 0);
    }

    pub fn running(&self) -> bool {
        self.job.lock().unwrap().running
    }

    pub fn snapshot(&self) -> Value {
        let j = self.job.lock().unwrap();
        json!({
            "job_id": j.job_id, "running": j.running, "cancelling": j.running && self.cancel.load(SeqCst),
            "started": j.started.map(iso), "finished": j.finished.map(iso),
            "elapsed": j.started.map(|s| (j.finished.unwrap_or_else(now) - s) as i64),
            "rc": j.rc, "stage": j.stage, "overall": round_to(j.overall, 1), "current": round_to(j.current, 1), "text": j.text,
            "items": j.items.iter().map(|(n, s, d)| json!({"name": n, "status": s, "detail": d})).collect::<Vec<_>>(),
            "result": j.result, "result_ok": j.result_ok, "started_by": j.started_by, "run_id": j.run_id,
        })
    }
}

/// 実行からの進捗を JobState に写す（ログにも出す）
pub struct WebReporter {
    pub state: Arc<JobState>,
    pub console: ConsoleReporter,
}

impl Reporter for WebReporter {
    fn stage(&self, text: &str) {
        self.console.stage(text);
        self.state.job.lock().unwrap().stage = text.into();
    }
    fn step(&self, i: usize, n: usize, text: &str) {
        self.console.step(i, n, text);
    }
    fn progress(&self, overall: f64, current: f64, text: &str) {
        self.console.progress(overall, current, text);
        let mut j = self.state.job.lock().unwrap();
        j.overall = j.overall.max(overall);
        j.current = current;
        if !text.is_empty() {
            j.text = text.into();
        }
    }
    fn item(&self, name: &str, status: &str, detail: &str) {
        self.console.item(name, status, detail);
        let mut j = self.state.job.lock().unwrap();
        let v = (name.to_string(), status.to_string(), detail.to_string());
        match j.items.iter_mut().find(|i| i.0 == name) {
            Some(i) => *i = v,
            None => j.items.push(v),
        }
    }
    fn done(&self, text: &str) {
        self.console.done(text);
        let mut j = self.state.job.lock().unwrap();
        (j.stage, j.result, j.result_ok) = ("完了".into(), text.into(), Some(true));
    }
    fn fail(&self, text: &str) {
        self.console.fail(text);
        let mut j = self.state.job.lock().unwrap();
        (j.stage, j.result, j.result_ok) = ("失敗あり".into(), text.into(), Some(false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logsetup::Level;

    #[test]
    fn ログは続きから取れ_古い行は捨てる() {
        let b = LogBuffer::default();
        for i in 0..3100 {
            b.emit(&Rec { created: 0.0, level: Level::Info, src: "a".into(), msg: format!("{i}"), exc: None });
        }
        let (last, l) = b.since(3098);
        assert_eq!((last, l.len()), (3100, 2));
        assert!(l[1]["line"].as_str().unwrap().ends_with("INFO  3099"));
        assert_eq!(b.since(0).1.len(), 500);
        assert_eq!(b.0.lock().unwrap().1.len(), LOG_KEEP);
    }

    #[test]
    fn 実行は同時に一つ() {
        let s = Arc::new(JobState::default());
        assert_eq!(s.try_start("画面"), Some(1));
        assert_eq!(s.try_start("画面"), None);
        let r = WebReporter { state: s.clone(), console: ConsoleReporter::default() };
        r.progress(50.0, 10.0, "a");
        r.progress(40.0, 20.0, "");
        r.item("X", "running", "");
        r.item("X", "ok", "3 行");
        let v = s.snapshot();
        assert_eq!((v["overall"].as_f64(), v["text"].as_str(), v["items"].as_array().unwrap().len()), (Some(50.0), Some("a"), 1));
        s.finish(1);
        assert_eq!(s.snapshot()["result_ok"], false);
        assert_eq!(s.try_start("別"), Some(2));
    }
}
