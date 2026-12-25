//! 起動の進み具合を、待機画面（loading.html）へ知らせる。
//!
//! Start.vbs は exe を起動する前に、`<データの場所>\runtime\loading.html` を開く。
//! その画面は同じフォルダの boot_state.js を 0.5 秒ごとに読み直し、段階・%・経過時間を出す。
//! exe は段階が進むたびに boot_state.js を書き換える（ファイルなのでサーバーが無くても伝わる）。
//! 待機画面は、それとは別にツールのサーバー（http://127.0.0.1:8741〜/boot.js）にも直接問い合わせ、応答があれば画面へ移る。

use std::io::{Seek, Write};
use std::path::Path;

use serde_json::json;

use crate::pyfmt::{dumps, now};

pub const STATE_FILE: &str = "boot_state.js";

#[derive(Default)]
pub struct Boot<'a> {
    pub url: &'a str,
    pub error: &'a str,
    pub log_dir: &'a str,
}

/// 段階を書く。失敗しても起動は止めない（待機画面が出ないだけ）
pub fn write(runtime: &Path, stage: &str, pct: i64, b: Boot) {
    let data = json!({"stage": stage, "pct": pct.clamp(0, 100), "url": b.url, "error": b.error,
                      "log_dir": b.log_dir, "time": now(), "pid": std::process::id()});
    let body = format!("window.__rneBootState && window.__rneBootState({});\n", dumps(&data));
    let _ = (|| {
        std::fs::create_dir_all(runtime)?;
        // Start.vbs が先に作ったファイルを**その場で書き換える**（待機画面が読んでいる最中でも差し替えで失敗しない）
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(runtime.join(STATE_FILE))?;
        f.write_all(body.as_bytes())?;
        let len = f.stream_position()?;
        f.set_len(len)
    })();
}
