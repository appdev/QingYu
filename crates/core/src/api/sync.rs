//! Sync and history, item by item: HTTP transport (`remote`), proxy resolution,
//! file diff/merge, git safety-net history, and the running app (`control`, desktop only).

pub mod remote {
    pub use crate::remote::{Error, Http, Request, Response, Result};
    #[cfg(not(any(target_family = "wasm", target_os = "ios")))]
    pub use crate::remote::UreqHttp;
}
#[cfg(not(any(target_family = "wasm", target_os = "ios")))]
pub mod proxy { pub use crate::remote::proxy::{Source, refresh}; }
pub mod file_diff { pub use crate::file_diff::{FileDiff, Status}; }
pub mod merge_file { pub use crate::merge_file::{FileMerge, Kind, merge_file, parse_doc}; }
#[cfg(not(target_family = "wasm"))]
pub mod git_history { pub use crate::git_history::{Change, Choices, Decision, History, Place, author_of, decide, edit_message, find, outside_message}; }
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub mod control { pub use crate::control::{Instance, ask, forget, instances}; }
