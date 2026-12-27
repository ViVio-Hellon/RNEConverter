//! RNEConverter.exe の入口。
//!
//! - 引数なし … 窓（`window.rs`。ポートを使わない）
//! - `--web`  … ブラウザ版（`browser.rs`。127.0.0.1 だけで待ち受ける。WebView2 の無い PC の予備）
//! - `--run` など … コンソール
//!
//! 処理はすべて `rneconverter-core` にあり、どの入口からも同じものを呼ぶ。

// 黒い画面を出さない（デバッグ版も。取り違えて使っても出ないように）。コンソールから起動した時の表示は attach_console が受け持つ
#![windows_subsystem = "windows"]

mod browser;
mod cli;
mod control;
mod pages;
mod window;

use std::io::IsTerminal;
use std::sync::Arc;

use rneconverter_core::config::{self, Settings};
use rneconverter_core::error::Kind;
use rneconverter_core::job::{self, Job};
use rneconverter_core::locking::local_lock;
use rneconverter_core::logsetup;
use rneconverter_core::paths::{app_root, read_app_id, AppPaths};
use rneconverter_core::progress::{ConsoleReporter, Reporter};
use rneconverter_core::runlog::RunRecorder;
use rneconverter_core::control::{err_line, out_line};
use rneconverter_core::{buildinfo, import, sys};

use cli::Action;

pub const TITLE: &str = "RNE Converter";
const LOG: &str = "rneconverter";

/// コンソールの無い起動（Start.vbs・ダブルクリック）でも気づけるように、メッセージボックスも出す
pub fn notify(message: &str) {
    log::error!(target: LOG, "{message}");
    if !std::io::stdout().is_terminal() {
        sys::alert(TITLE, message);
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    sys::attach_console();
    let rc = start(&argv);
    logsetup::flush();
    std::process::exit(rc);
}

fn start(argv: &[String]) -> i32 {
    let args = match cli::parse(argv) {
        Ok(a) => a,
        Err(e) => {
            err_line(&format!("{e}\n\n{}", cli::HELP));
            return 2;
        }
    };
    match args.action {
        Action::Help => {
            out_line(cli::HELP);
            return 0;
        }
        Action::Version => {
            out_line(&format!("RNEConverter {} ({})", buildinfo::VERSION, buildinfo::current()));
            return 0;
        }
        _ => {}
    }
    let root = app_root();
    let paths = match AppPaths::new(&root, &read_app_id(&root), None).ensure() {
        Ok(p) => p,
        Err(e) => {
            notify(&format!("データの場所を作れません: {e}\n（環境変数 RNE_CONVERTER_HOME か、利用者のフォルダを確かめてください）"));
            return 1;
        }
    };
    if let Some(i) = &args.import {
        return match import::run(i, &paths.runtime.join("scripts")) {
            Ok(text) => {
                out_line(&text);
                0
            }
            Err(e) => {
                err_line(&format!("変換できません: {}", e.typed()));
                1
            }
        };
    }
    if args.action == Action::Status {
        let (line, rc) = control::status(&paths, args.text); // ランチャーが 1 秒ごとに聞くので、ログは残さない
        out_line(&line);
        return rc;
    }
    if args.action == Action::Window && window::other_window_is_open(&paths) {
        return 0; // 開いている窓を前に出した
    }
    if args.wait_screen {
        browser::show_wait_screen(&paths);
    }
    let migrated = paths.migrate_legacy();
    if let Err(e) = logsetup::setup(&paths, args.action != Action::Window) {
        err_line(&format!("ログを始められません: {e}")); // 記録できなくても動かす
    }
    log::info!(target: LOG, "データの場所: {}（設定の変更・認証・ログ・記録）", paths.base.display());
    if !migrated.is_empty() {
        log::info!(target: LOG, "以前の場所（%LOCALAPPDATA%）から写しました: {}", migrated.join("、"));
    }
    match args.action {
        Action::Window => window::run(paths),
        Action::Web => browser::serve(&paths, browser::Opts { open_browser: (args.no_browser || args.wait_screen).then_some(false), ..Default::default() }),
        Action::Stop => browser::stop_running(&paths),
        a => batch(&paths, a, args.only, args.mode),
    }
}

/// 画面を出さない動き（設定の検証・すぐ実行）
fn batch(paths: &AppPaths, action: Action, only: Vec<String>, mode: Option<String>) -> i32 {
    let s = match config::load(paths) {
        Ok(s) => s,
        Err(e) => {
            log::error!(target: LOG, "設定エラー:\n{e}");
            return 2;
        }
    };
    if action == Action::Check {
        log::info!(target: LOG, "設定 OK: rne={} backup={} save_dir={} mode={}", s.rne_list.len(), s.backup_list.len(), s.output.save_dir, s.extract.mode);
        return 0;
    }
    let _lock = match local_lock(&paths.runtime, "app.lock") {
        Ok(l) => l,
        Err(e) if e.kind == Kind::LockHeld => {
            log::error!(target: LOG, "{e}");
            return 3;
        }
        Err(e) => {
            logsetup::exception(LOG, "予期しないエラー", &e);
            return 1;
        }
    };
    let go = {
        let (s, paths) = (s.clone(), paths.clone());
        move |trigger: &str, rep: Arc<dyn Reporter>| run_job(&s, &paths, trigger, rep, only, mode)
    };
    if action == Action::Ui {
        let hint = format!("ログ: {}", job::log_target(&s, paths).display());
        return window::run_with_progress(&s.display_name, &hint, Box::new(move |rep| go("ui", rep)));
    }
    go("cli", Arc::new(ConsoleReporter::default()))
}

fn run_job(s: &Settings, paths: &AppPaths, trigger: &str, reporter: Arc<dyn Reporter>, only: Vec<String>, mode: Option<String>) -> i32 {
    let rec = RunRecorder::start(trigger, "", s, &paths.work);
    job::run(&Job { settings: s, paths, reporter, only, mode, cancel: Default::default() }, rec)
}
