//! 実行前の確認。画面の「実行」タブと、実行ボタンを押したときに使う。
//!
//! level:
//!     error … このままでは 1 本も作れない（実行させない）
//!     warn  … 一部が作れない、または確認したほうがよい（実行はできる）
//!     ok    … 問題なし

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use crate::config::{resolve_rne, Settings};
use crate::error::{within, Result};
use crate::extract::winwatch::hidden_excel_pids;
use crate::pyfmt::now;

pub const NET_SEC: u64 = 5;
const NET: Duration = Duration::from_secs(NET_SEC);

/// 書けなければ理由
pub fn write_error(folder: &Path) -> Option<String> {
    let p = folder.join(format!(".rneconverter_write_test_{:x}_{:x}", std::process::id(), (now() * 1e6) as u64));
    std::fs::write(&p, b"").and_then(|()| std::fs::remove_file(&p)).err().map(|e| e.to_string())
}

/// 上限つきの確認。None = 応答がない
pub fn ask<T: Send + 'static>(p: &Path, f: impl FnOnce(&Path) -> T + Send + 'static) -> Option<T> {
    let p = p.to_path_buf();
    within(NET, move || f(&p))
}

struct Out(Vec<Value>);

impl Out {
    fn add(&mut self, level: &str, item: &str, message: String) {
        self.0.push(json!({"level": level, "item": item, "message": message}));
    }
}

pub fn run_checks(s: &Result<Settings>) -> Vec<Value> {
    checks_with(s, &hidden_excel_pids)
}

fn checks_with(s: &Result<Settings>, hidden_excel: &dyn Fn() -> Vec<u32>) -> Vec<Value> {
    let mut o = Out(Vec::new());
    let s = match s {
        Ok(s) => s,
        Err(e) => {
            o.add("error", "設定", e.to_string());
            return o.0;
        }
    };

    // 配布先
    if s.output.save_dir.is_empty() {
        o.add("error", "出力先", "配布先フォルダが未設定です（設定 → 出力先）".into());
    } else {
        let d = Path::new(&s.output.save_dir);
        let (level, m) = match ask(d, |p| p.is_dir().then(|| write_error(p))) {
            None => ("warn", format!("配布先フォルダの応答が {NET_SEC} 秒ありません: {}（ネットワークが遅いか、届きません）", d.display())),
            Some(None) => ("error", format!("配布先フォルダに届きません: {}（ネットワーク・フォルダ名を確認）", d.display())),
            Some(Some(Some(e))) => ("error", format!("配布先フォルダに書き込めません: {}（{e}）", d.display())),
            Some(Some(None)) => ("ok", format!("書き込めます: {}", d.display())),
        };
        o.add(level, "出力先", m);
    }

    // 抽出方式ごとの前提
    let symnavi = s.extract.mode == "symnavi";
    if symnavi {
        if !cfg!(windows) {
            o.add("error", "抽出方式", "SymNavi からの抽出は Windows でのみ動きます（検証には抽出方式 tsv_dir）".into());
        }
        if Path::new(&s.symnavi.exe).is_file() {
            o.add("ok", "SymNavi", s.symnavi.exe.clone());
        } else {
            o.add("error", "SymNavi", format!("SymNavi.exe が見つかりません: {}（設定 → 参照先）", s.symnavi.exe));
        }
        let cs = Path::new(&s.cscript.path);
        if cfg!(windows) && cs.is_absolute() && !cs.is_file() {
            o.add("error", "cscript", format!("cscript.exe が見つかりません: {}", cs.display()));
        }
        if s.credentials.id.is_empty() || s.credentials.pass.is_empty() {
            o.add("error", "認証", "SymNavi のログイン ID / パスワードが未登録です（設定 → 認証）".into());
        } else {
            o.add("ok", "認証", format!("ID {} で登録済み", s.credentials.id));
        }
    }

    // RNE ファイル
    let rne_dir = Path::new(&s.extract.rne_dir);
    let enabled: Vec<_> = s.rne_list.iter().filter(|r| r.enabled).collect();
    if enabled.is_empty() {
        o.add("error", "RNE 一覧", "有効な RNE がありません（設定 → RNE 一覧）".into());
    }
    let dir_ok = ask(rne_dir, |p| p.is_dir());
    match dir_ok {
        None => o.add("warn", "RNE フォルダ", format!("RNE フォルダの応答が {NET_SEC} 秒ありません: {}", rne_dir.display())),
        Some(false) => o.add("error", "RNE フォルダ", format!("RNE フォルダがありません: {}（設定 → 参照先）", rne_dir.display())),
        Some(true) => {}
    }
    let mut found = 0;
    for r in &enabled {
        if s.extract.mode == "tsv_dir" {
            let dir = Path::new(&s.extract.tsv_dir);
            let stem = Path::new(&r.rne).file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let cands: [PathBuf; 2] = [dir.join(format!("{}.tsv", r.output)), dir.join(format!("{stem}.tsv"))];
            match cands.iter().find(|c| c.is_file()) {
                Some(c) => {
                    found += 1;
                    o.add("ok", &r.output, format!("TSV: {}", c.display()));
                }
                None => o.add("warn", &r.output, format!("TSV が見つかりません: {}", cands[0].display())),
            }
            continue;
        }
        let p = resolve_rne(rne_dir, &r.rne);
        match ask(&p, |p| p.is_file()) {
            None => o.add("warn", &r.output, format!("RNE の応答が {NET_SEC} 秒ありません: {}", p.display())),
            Some(true) => {
                found += 1;
                o.add("ok", &r.output, format!("RNE: {}", p.display()));
            }
            Some(false) => o.add("warn", &r.output, format!("RNE が見つかりません: {}（設定 → RNE 一覧で RNE ファイルを指定）", p.display())),
        }
    }
    if !enabled.is_empty() && found == 0 && dir_ok == Some(true) {
        o.add("error", "RNE", format!("有効な RNE が 1 つも見つかりません。RNE フォルダを確認してください: {}", rne_dir.display()));
    }

    // 見えない Excel（以前の Excel 経由の実行で残ったもの）。SymNavi や Excel 経由の連携を邪魔することがある
    let hidden = hidden_excel();
    if !hidden.is_empty() {
        let pids = hidden.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
        o.0.push(json!({
            "level": "warn", "item": "Excel", "action": "close_hidden_excel",
            "message": format!("画面の無い（見えない）Excel が {} 個残っています（pid {pids}）。\
                以前の実行（Excel 経由）の残りとみられます。終了させてから実行してください", hidden.len()),
        }));
    }

    // ログ（書けなくても実行はできる。この PC に書く）
    if !s.log.dir.is_empty() {
        let d = Path::new(&s.log.dir);
        let (level, m) = match ask(d, |p| std::fs::create_dir_all(p).err().map(|e| e.to_string()).or_else(|| write_error(p))) {
            None => ("warn", format!("ログの保存先の応答が {NET_SEC} 秒ありません: {}（届くまでこの PC に書きます）", d.display())),
            Some(Some(e)) => ("warn", format!("ログの保存先に書けません: {}（{e}）。届くまでこの PC に書きます", d.display())),
            Some(None) => ("ok", format!("書き込めます: {}", d.display())),
        };
        o.add(level, "ログ", m);
    }
    o.0
}

pub fn has_blocking(checks: &[Value]) -> bool {
    checks.iter().any(|c| c["level"] == "error")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 見えない_excel_には終了のボタンを付ける() {
        let out = checks_with(&Ok(crate::testutil::settings()), &|| vec![111, 222]);
        let ex = out.iter().find(|c| c["item"] == "Excel").unwrap();
        assert_eq!(ex["action"], "close_hidden_excel");
        assert!(ex["message"].as_str().unwrap().contains("2 個"));
    }

    #[test]
    fn 応答の遅い共有で止まらない() {
        let t0 = std::time::Instant::now();
        assert_eq!(within(Duration::from_millis(200), || std::thread::sleep(Duration::from_secs(2))), None);
        assert!(t0.elapsed() < Duration::from_secs(1));
        assert_eq!(within(Duration::from_secs(1), || 5), Some(5));
    }
}
