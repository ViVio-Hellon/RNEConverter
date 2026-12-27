//! RNEConverter の処理のすべて。窓（Tauri）にもブラウザ版（Axum）にも依存しない。

pub mod backup;
pub mod bootstate;
pub mod buildinfo;
pub mod config;
pub mod config_store;
pub mod control;
pub mod cp932;
pub mod diagnose;
pub mod error;
pub mod extract;
pub mod instance;
pub mod import;
pub mod job;
pub mod locking;
pub mod logsetup;
pub mod paths;
pub mod progress;
pub mod pyfmt;
pub mod runlog;
pub mod store;
pub mod sys;
pub mod transform;
pub mod web;
pub mod winapi;

#[cfg(test)]
mod testutil;
