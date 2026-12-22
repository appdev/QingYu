//! Remote HTTP transport and QingYu sync backend.

pub mod qingyu;
#[cfg(not(any(target_family = "wasm", target_os = "ios")))]
pub use crate::proxy;
#[cfg(not(any(target_family = "wasm", target_os = "ios")))]
mod ureq_http;

#[cfg(not(any(target_family = "wasm", target_os = "ios")))]
pub use ureq_http::UreqHttp;

/// Why a remote call failed, sorted by what the person can do about it, so
/// the interface can say it in plain words instead of showing HTTP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// No network, the host could not be found or reached, or it timed out.
    Offline(String),
    /// The sign-in is missing, expired or revoked, or lacks the permission.
    Auth(String),
    /// The repository or what was asked of it is not there (or is hidden from this sign-in).
    NotFound(String),
    /// The branch moved since the commit's parent: pull, merge, push again.
    Rejected,
    /// Too many requests; `reset` is when it lifts (Unix seconds), when known.
    RateLimited { reset: Option<u64> },
    /// The account's space or a size limit is used up.
    Quota(String),
    /// The service no longer speaks this app's protocol.
    Upgrade,
    /// The folder on this device could not be read or written.
    Local(String),
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Offline(m) => write!(f, "offline: {m}"),
            Error::Auth(m) => write!(f, "not signed in or not allowed: {m}"),
            Error::NotFound(m) => write!(f, "not found: {m}"),
            Error::Rejected => write!(f, "the branch moved: pull first"),
            Error::RateLimited { reset: Some(t) } => write!(f, "rate limited until {t}"),
            Error::RateLimited { reset: None } => write!(f, "rate limited"),
            Error::Quota(m) => write!(f, "out of space: {m}"),
            Error::Upgrade => write!(f, "update QingYu to keep syncing"),
            Error::Local(m) => write!(f, "this device: {m}"),
            Error::Other(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    /// A header's value, by its name in any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// HTTP for the remote. `send` fails only when no response came
/// ([`Error::Offline`] / [`Error::Other`]); any status is a response.
pub trait Http {
    fn send(&self, req: Request) -> Result<Response>;
    /// [`send`](Self::send), told how many bytes of the body have gone out as they go (where the client can tell; else all at the end).
    fn send_counted(&self, req: Request, sent: &dyn Fn(u64)) -> Result<Response> {
        let n = req.body.as_ref().map_or(0, |b| b.len() as u64);
        let r = self.send(req)?;
        sent(n);
        Ok(r)
    }
    /// [`send_counted`](Self::send_counted), given up as soon as `stop` is set (the person paused):
    /// where the client can, in the middle of the body going out or coming in.
    fn send_until(&self, req: Request, sent: &dyn Fn(u64), stop: &std::sync::Arc<std::sync::atomic::AtomicBool>) -> Result<Response> {
        if stop.load(std::sync::atomic::Ordering::SeqCst) { return Err(Error::Offline(PAUSED.into())) }
        self.send_counted(req, sent)
    }
}

/// The error of a request given up because the person paused ([`Http::send_until`]).
pub const PAUSED: &str = "paused";

/// A path from the remote that is safe to write under the folder: relative,
/// no `.` / `..` / empty parts, nothing Windows can't name.
pub fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && path.split('/').all(|p| {
            !p.is_empty() && p != "." && p != ".." && !p.ends_with(['.', ' '])
                && !p.chars().any(|c| matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control())
        })
}

#[cfg(test)]
mod tests {
    use super::safe_path;

    #[test]
    fn unsafe_paths_are_rejected() {
        for bad in ["", "/etc/passwd", "../out", "a/../../b", "a/./b", "a//b", "a\\b", "a:b", "a ", "a."] {
            assert!(!safe_path(bad), "{bad:?} should be rejected");
        }
        assert!(safe_path("notes/周报.md"));
        assert!(safe_path(".quiet/meta/dev/00.json"));
    }
}
