//! Sync and history, item by item: a remote and its transport (`remote`), the sync engine
//! (`engine`), git export and push, a file's diff between versions, and the running app
//! (`control`, desktop only).

pub mod remote {
    pub use crate::remote::{Error, Http, Request, Response, Result, SyncRemote};
    #[cfg(not(any(target_family = "wasm", target_os = "ios")))]
    pub use crate::remote::UreqHttp;
}
pub mod engine { pub use crate::remote::engine::{BATCH_BYTES, BATCH_COUNT, BATCH_SMALL, Dir, FORMAT_FILE, Folder, Local, Outcome, State, attachment, synced, take_order, unsynced}; }
#[cfg(not(any(target_family = "wasm", target_os = "ios")))]
pub mod proxy { pub use crate::remote::proxy::{Source, refresh}; }
pub mod file_diff { pub use crate::file_diff::{FileDiff, Status}; }
pub mod merge_file { pub use crate::merge_file::{FileMerge, Kind, merge_file, parse_doc}; }
pub mod object_model { pub use crate::object_model::FileVersion; }
#[cfg(not(target_family = "wasm"))]
pub mod git_export { pub use crate::git_export::{Commit, Options, OtherHistory, Source, export}; }
#[cfg(not(target_family = "wasm"))]
pub mod git_history { pub use crate::git_history::{Change, Choices, Decision, History, Place, author_of, decide, edit_message, find, outside_message}; }
#[cfg(not(target_family = "wasm"))]
pub mod git_push { pub use crate::git_push::{Diverged, Pushed}; }
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub mod control { pub use crate::control::{Instance, ask, forget, instances}; }
