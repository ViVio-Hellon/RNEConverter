//! いま動いているコードの「版の指紋」（build）。
//!
//! 版の番号は手で上げるまで変わらないので、ソースと画面の中身から短い指紋を作り（build.rs）、
//! - 画面の右上・ログ・実行記録に出す（どのコードで動いたかを後から確かめられる）
//! - 2 回目の起動で、動いている画面が古い版なら終了させて新しい版で起動し直す
//!
//! のに使う。

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 環境変数 `RNE_CONVERTER_BUILD` は試験用（「古い版が動いている」場面を作る）
pub fn current() -> String {
    std::env::var("RNE_CONVERTER_BUILD").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| env!("RNE_BUILD").into())
}
