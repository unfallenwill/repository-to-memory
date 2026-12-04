use std::fmt;

/// 工具错误分类，决定进程退出码（见 DESIGN §3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// 用法或环境错误，退出码 2。
    Usage,
    /// 校验或验证失败，退出码 1。
    Validation,
    /// 其他内部或文件错误，退出码 2。
    Environment,
}

#[derive(Debug, Clone)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

impl Error {
    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Usage,
            message: message.into(),
        }
    }

    pub fn validation(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Validation,
            message: message.into(),
        }
    }

    pub fn env(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Environment,
            message: message.into(),
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self.kind {
            ErrorKind::Validation => 1,
            ErrorKind::Usage | ErrorKind::Environment => 2,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Error::env(format!("文件操作失败：{value}"))
    }
}

impl From<git2::Error> for Error {
    fn from(value: git2::Error) -> Self {
        Error::env(format!("Git 操作失败：{value}"))
    }
}

impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self {
        Error::env(format!("JSON 处理失败：{value}"))
    }
}

impl From<serde_yaml_ng::Error> for Error {
    fn from(value: serde_yaml_ng::Error) -> Self {
        Error::env(format!("YAML 处理失败：{value}"))
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn io_context(path: &std::path::Path, action: &str, err: std::io::Error) -> Error {
    Error::env(format!("无法{action} {}：{err}", path.display()))
}
