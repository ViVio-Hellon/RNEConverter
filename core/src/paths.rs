//! 実行時ファイルの配置。
//!
//! アプリ本体（exe のフォルダ）と、実行中に変化するファイル（設定の変更・認証・ログ・記録・作業）を分ける。
//!
//! データの場所:
//! - 環境変数 `RNE_CONVERTER_HOME` があればそこ
//! - Windows: `%USERPROFILE%\<app_id>`（例 `C:\Users\<利用者>\RNEConverter`）
//! - それ以外: `~/.local/share/<app_id>`
//!
//! アプリ本体のフォルダには置かない（新しい版に入れ替えると消えるため）。
//! 以前の `%LOCALAPPDATA%\<app_id>` に残っているもの（認証・ログ・記録・控え）は、初回に写す。

use std::path::{Path, PathBuf};

use crate::config_store::read_json;

pub const TOOL_ID: &str = "rneconverter"; // ログのフォルダ名・ファイル名の頭（ログの決まり: logs\<ツールID>\<ツールID>_…）
const SUBDIRS: [&str; 6] = ["runtime", "logs", "cache", "work", "backup", "config"];

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub app_id: String,
    /// アプリ本体のフォルダ（exe と config がある所）
    pub root: PathBuf,
    /// データの場所
    pub base: PathBuf,
    pub runtime: PathBuf,
    pub logs: PathBuf,
    pub work: PathBuf,
    pub backup: PathBuf,
    pub config: PathBuf,
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// アプリ本体のフォルダ。`RNE_CONVERTER_ROOT` → exe のフォルダ（開発中は `config/settings.json` が見つかるまで上へ）
pub fn app_root() -> PathBuf {
    if let Some(root) = env("RNE_CONVERTER_ROOT") {
        return PathBuf::from(root.trim());
    }
    let start = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
    start.ancestors().take(5).find(|d| d.join("config").join("settings.json").is_file()).unwrap_or(&start).to_path_buf()
}

pub fn read_app_id(root: &Path) -> String {
    read_json(&root.join("config").join("settings.json"))
        .ok()
        .flatten()
        .and_then(|v| v.get("app_id").and_then(|x| x.as_str()).map(str::to_string))
        .unwrap_or_else(|| "RNEConverter".into())
}

pub fn default_base(app_id: &str) -> PathBuf {
    if let Some(home) = env("RNE_CONVERTER_HOME") {
        return PathBuf::from(home);
    }
    if cfg!(windows) {
        return PathBuf::from(env("USERPROFILE").unwrap_or_else(|| "C:\\".into())).join(app_id);
    }
    PathBuf::from(env("HOME").unwrap_or_default()).join(".local").join("share").join(app_id)
}

/// Windows では区切りを `\\` にそろえる（設定では `{DATA}/work` のように書く。SymNavi などの古いアプリに `/` は渡さない）
pub fn native(s: &str) -> String {
    if cfg!(windows) { s.replace('/', "\\") } else { s.into() }
}

/// 同じ場所かを比べるための形（Windows は大文字小文字と区切りを区別しない）
pub fn norm(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) { s.replace('/', "\\").trim_end_matches('\\').to_lowercase() } else { s.trim_end_matches('/').to_string() }
}

impl AppPaths {
    pub fn new(root: impl Into<PathBuf>, app_id: &str, base: Option<PathBuf>) -> Self {
        let base = PathBuf::from(native(&base.unwrap_or_else(|| default_base(app_id)).to_string_lossy()));
        AppPaths {
            app_id: app_id.into(),
            root: root.into(),
            runtime: base.join("runtime"),
            logs: base.join("logs").join(TOOL_ID),
            work: base.join("work"),
            backup: base.join("backup"),
            config: base.join("config"),
            base,
        }
    }

    pub fn ensure(self) -> std::io::Result<Self> {
        for name in SUBDIRS {
            std::fs::create_dir_all(self.base.join(name))?;
        }
        std::fs::create_dir_all(&self.logs)?;
        Ok(self)
    }

    /// 以前の置き場所（`%LOCALAPPDATA%\<app_id>`）から写す（新しい側に無いものだけ）
    pub fn migrate_legacy(&self) -> Vec<&'static str> {
        env("LOCALAPPDATA").map(|local| self.migrate_from(&Path::new(&local).join(&self.app_id))).unwrap_or_default()
    }

    pub fn migrate_from(&self, old: &Path) -> Vec<&'static str> {
        let mut done = Vec::new();
        if old.is_dir() && norm(old) != norm(&self.base) {
            let _ = self.migrate_inner(old, &mut done);
        }
        done
    }

    fn migrate_inner(&self, old: &Path, done: &mut Vec<&'static str>) -> std::io::Result<()> {
        let (from, to) = (old.join("config").join("credentials.json"), self.config.join("credentials.json"));
        if from.is_file() && !to.exists() {
            std::fs::create_dir_all(&self.config)?;
            std::fs::copy(from, to)?;
            done.push("認証情報");
        }
        for (name, label) in [("logs", "ログ・実行記録"), ("backup", "控え")] {
            let (src, dst) = (old.join(name), self.base.join(name));
            if src.is_dir() && !dst.join(".migrated").exists() {
                copy_tree(&src, &dst)?;
                std::fs::write(dst.join(".migrated"), src.to_string_lossy().as_bytes())?;
                done.push(label);
            }
        }
        Ok(())
    }
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let to = dst.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_tree(&e.path(), &to)?;
        } else {
            std::fs::copy(e.path(), to)?;
        }
    }
    Ok(())
}
