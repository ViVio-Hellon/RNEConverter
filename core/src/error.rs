//! 失敗の表し方。種類（Python 版の例外の名前。記録と分析が見る）・文言・エラーコード・原因の連鎖・起きた場所。

use std::fmt;
use std::panic::Location;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Extract,
    Publish,
    LockHeld,
    TsvFormat,
    XlsFormat,
    ParquetMismatch,
    Config,
    Cancelled,
    /// ファイル・ネットワーク（OS のエラー）
    Os,
    Permission,
    NoSpace,
    NotFound,
    /// 指定・値の誤り
    Value,
    Runtime,
}

impl Kind {
    /// 記録に残す種類の名前（以前の記録と同じ名前にそろえる）
    pub fn name(self) -> &'static str {
        match self {
            Kind::Extract => "ExtractError",
            Kind::Publish => "PublishError",
            Kind::LockHeld => "LockHeld",
            Kind::TsvFormat => "TsvFormatError",
            Kind::XlsFormat => "XlsFormatError",
            Kind::ParquetMismatch => "ParquetMismatch",
            Kind::Config => "ConfigError",
            Kind::Cancelled => "Cancelled",
            Kind::Os | Kind::NoSpace => "OSError",
            Kind::Permission => "PermissionError",
            Kind::NotFound => "FileNotFoundError",
            Kind::Value => "ValueError",
            Kind::Runtime => "RuntimeError",
        }
    }
}

#[derive(Debug)]
pub struct Error {
    pub kind: Kind,
    pub code: String,
    pub message: String,
    pub cause: Option<Box<Error>>,
    pub at: &'static Location<'static>,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    #[track_caller]
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Error { kind, code: String::new(), message: message.into(), cause: None, at: Location::caller() }
    }

    /// 取り出しの失敗。code は diagnose のエラーコード（例: SYM-004）
    #[track_caller]
    pub fn extract(message: impl Into<String>, code: &str) -> Self {
        Error { code: code.into(), ..Error::new(Kind::Extract, message) }
    }

    pub fn caused_by(mut self, cause: impl Into<Error>) -> Self {
        self.cause = Some(Box::new(cause.into()));
        self
    }

    /// どのファイルでの失敗かを足す
    pub fn on(mut self, path: impl AsRef<std::path::Path>) -> Self {
        self.message = format!("{}: '{}'", self.message, path.as_ref().display());
        self
    }

    /// 想定している失敗（文言だけで分かる）。これ以外は詳細もログに残す
    pub fn expected(&self) -> bool {
        matches!(self.kind, Kind::Extract | Kind::Publish | Kind::LockHeld | Kind::TsvFormat | Kind::ParquetMismatch)
    }

    pub fn is_os(&self) -> bool {
        matches!(self.kind, Kind::Os | Kind::Permission | Kind::NoSpace | Kind::NotFound)
    }

    /// 開発担当向けの詳細（種類・場所・原因の連鎖）
    pub fn detail(&self) -> String {
        let mut out = String::new();
        let mut cur = Some(self);
        while let Some(e) = cur {
            if !out.is_empty() {
                out.push_str("原因:\n");
            }
            out.push_str(&format!("  {}:{}\n{}: {}\n", e.at.file(), e.at.line(), e.kind.name(), e.message));
            cur = e.cause.as_deref();
        }
        out
    }

    pub fn typed(&self) -> String {
        format!("{}: {}", self.kind.name(), self.message)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    #[track_caller]
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind as K;
        let kind = match e.kind() {
            K::StorageFull => Kind::NoSpace,
            K::PermissionDenied => Kind::Permission,
            K::NotFound => Kind::NotFound,
            // Windows の「別のプロセスが使用中」（ERROR_SHARING_VIOLATION / LOCK_VIOLATION）
            _ if cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)) => Kind::Permission,
            _ => Kind::Os,
        };
        Error::new(kind, e.to_string())
    }
}

impl From<rusqlite::Error> for Error {
    #[track_caller]
    fn from(e: rusqlite::Error) -> Self {
        Error::new(Kind::Runtime, e.to_string())
    }
}

/// OS のエラーに、どのファイルかを足す
pub trait OnPath<T> {
    fn on(self, path: impl AsRef<std::path::Path>) -> Result<T>;
}

impl<T> OnPath<T> for std::io::Result<T> {
    #[track_caller]
    fn on(self, path: impl AsRef<std::path::Path>) -> Result<T> {
        match self {
            Ok(v) => Ok(v),
            Err(e) => Err(Error::from(e).on(path)),
        }
    }
}

/// 上限つきで待つ。共有フォルダ（UNC）は、届かないと数十秒戻ってこないことがあるため。
/// 上限を超えたら None（裏で続いても結果は使わない）。
pub fn within<T: Send + 'static>(limit: std::time::Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(limit).ok()
}
