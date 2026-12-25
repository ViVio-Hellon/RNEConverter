//! 進捗の受け口。画面（web::state）・小窓・コンソールが同じ形で受け取る。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const LOG: &str = "app.progress";

/// stage: いま何をしているか / step: 何本目 / progress: 全体 % と、いまの処理の % と補足
/// item: RNE ごとの状態（waiting / running / ok / error）と補足
pub trait Reporter: Send + Sync {
    fn stage(&self, _text: &str) {}
    fn step(&self, _i: usize, _n: usize, _text: &str) {}
    fn progress(&self, _overall: f64, _current: f64, _text: &str) {}
    fn item(&self, _name: &str, _status: &str, _detail: &str) {}
    fn done(&self, _text: &str) {}
    fn fail(&self, _text: &str) {}
}

pub struct Silent;
impl Reporter for Silent {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Extract,
    Convert,
    Build,
    Publish,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Extract => "extract",
            Phase::Convert => "convert",
            Phase::Build => "build",
            Phase::Publish => "publish",
        }
    }
    fn range(self) -> (f64, f64) {
        match self {
            Phase::Extract => (0.0, 45.0),
            Phase::Convert => (45.0, 55.0),
            Phase::Build => (55.0, 85.0),
            Phase::Publish => (85.0, 100.0),
        }
    }
}

/// RNE ごとの進み具合。平均を全体にする（生成を並べて走らせても逆戻りしない）
pub type Fractions = Mutex<HashMap<usize, f64>>;

/// 段階が変わった・進んだ時に呼ぶ（出力名・段階・説明）
pub type OnPhase = Arc<dyn Fn(&str, Phase, &str) + Send + Sync>;

/// 1 本の RNE の中で、段階ごとの % を全体 % に写す小道具
#[derive(Clone)]
pub struct Scope {
    pub reporter: Arc<dyn Reporter>,
    pub fractions: Arc<Fractions>,
    pub index: usize,
    pub total: usize,
    pub name: String,
    /// 実行記録へ「いまどの段階か」を知らせる（失敗した段階を残すため）
    pub on_phase: OnPhase,
}

impl Scope {
    pub fn update(&self, phase: Phase, frac: f64, text: &str) {
        (self.on_phase)(&self.name, phase, text);
        let (lo, hi) = phase.range();
        let cur = lo + (hi - lo) * frac.clamp(0.0, 1.0);
        let overall = {
            let mut f = self.fractions.lock().unwrap();
            let e = f.entry(self.index).or_insert(0.0);
            *e = e.max(cur / 100.0);
            f.values().sum::<f64>() / self.total.max(1) as f64 * 100.0
        };
        self.reporter.progress(overall, cur, text);
    }
}

/// ログに出すだけ（診断起動・自動実行向け）
pub struct ConsoleReporter(Mutex<f64>);

impl Default for ConsoleReporter {
    fn default() -> Self {
        ConsoleReporter(Mutex::new(-10.0))
    }
}

impl Reporter for ConsoleReporter {
    fn stage(&self, text: &str) {
        log::info!(target: LOG, "[stage] {text}");
    }
    fn progress(&self, overall: f64, current: f64, text: &str) {
        let mut last = self.0.lock().unwrap();
        if overall - *last >= 5.0 || current >= 100.0 {
            *last = overall;
            log::info!(target: LOG, "[progress] 全体 {overall:3.0}%  現在 {current:3.0}%  {text}");
        }
    }
    fn item(&self, name: &str, status: &str, detail: &str) {
        log::info!(target: LOG, "[item] {name}: {status} {detail}");
    }
    fn step(&self, i: usize, n: usize, text: &str) {
        log::info!(target: LOG, "[{i}/{n}] {text}");
    }
    fn done(&self, text: &str) {
        log::info!(target: LOG, "[done] {text}");
    }
    fn fail(&self, text: &str) {
        log::error!(target: LOG, "[fail] {text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 全体は逆戻りしない() {
        struct R(Mutex<Vec<(f64, f64)>>);
        impl Reporter for R {
            fn progress(&self, o: f64, c: f64, _: &str) {
                self.0.lock().unwrap().push((o, c));
            }
        }
        let r = Arc::new(R(Mutex::new(vec![])));
        let f = Arc::new(Fractions::default());
        let s = |index| Scope { reporter: r.clone(), fractions: f.clone(), index, total: 2, name: "x".into(), on_phase: Arc::new(|_, _, _| {}) };
        s(0).update(Phase::Publish, 1.0, "");
        s(1).update(Phase::Extract, 1.0, "");
        s(0).update(Phase::Extract, 0.0, "");
        assert_eq!(*r.0.lock().unwrap(), [(50.0, 100.0), (72.5, 45.0), (72.5, 0.0)]);
    }
}
