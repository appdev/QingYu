//! File protocol for the self-hosted browser library. Paths are relative to that library.

use crate::remote::qingyu::model::{Profile, Subscription, SyncReport, Usage};
use serde::{Deserialize, Serialize};

pub const SNAPSHOT: &str = "/api/library";
pub const FILE: &str = "/api/library/file";
pub const QINGYU: &str = "/api/qingyu";
pub const WRITE_HEADER: &str = "x-qingyu-write";

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum QingYuCommand {
    Login { email: String, password: String },
    DeviceLink { code: String },
    Unlock { password: String },
    Refresh,
    Bind,
    Unbind,
    Sync,
    Logout,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QingYuKey {
    Unknown,
    New,
    Locked,
    Missing,
    Ready,
}

#[derive(Serialize, Deserialize)]
pub struct QingYuStatus {
    pub account: Option<String>,
    pub profile: Option<Profile>,
    pub subscription: Option<Subscription>,
    pub usage: Option<Usage>,
    pub bound: bool,
    pub key: QingYuKey,
    pub last_sync: Option<u64>,
    pub result: Option<QingYuReport>,
    pub error: Option<String>,
    pub revision: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct QingYuReport {
    pub uploaded: usize,
    pub downloaded: usize,
    pub deleted: usize,
    pub conflicts: usize,
    pub skipped: usize,
}

impl From<SyncReport> for QingYuReport {
    fn from(r: SyncReport) -> Self {
        Self { uploaded: r.uploaded, downloaded: r.downloaded, deleted: r.deleted_local, conflicts: r.conflicts, skipped: r.skipped_non_md }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    pub revision: String,
    pub files: Vec<Change>,
}

#[derive(Serialize, Deserialize)]
pub struct Save {
    pub id: String,
    pub revision: String,
    pub changes: Vec<Change>,
}

#[derive(Serialize, Deserialize)]
pub struct Saved {
    pub revision: String,
}

#[derive(Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    #[serde(flatten)]
    pub value: Contents,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Contents {
    Directory,
    File(String),
    Lazy,
    Copy(String),
    Delete,
}

/// Assets and binary attachments stay on the server until shown in the browser.
pub fn is_lazy(path: &str) -> bool {
    if path.starts_with(".quiet/") { return false }
    if path.split('/').any(|part| matches!(part, ".assets" | ".attachments")) { return true }
    let Some(ext) = path.rsplit('.').next().filter(|_| path.contains('.')) else { return false };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "avif" | "bmp" | "ico" | "heic"
            | "mp4" | "mov" | "webm" | "mp3" | "wav" | "ogg" | "m4a"
            | "pdf" | "zip" | "tar" | "gz"
    )
}

pub fn visible(path: &str) -> bool {
    crate::remote::safe_path(path)
        && !path.split('/').any(|part| matches!(part, ".qingyu-server" | ".quiet-server" | ".qingyu" | ".git") || part.starts_with(".qingyu-tmp-") || part.starts_with(".quiet-tmp-"))
        && path != ".quiet/qingyu-sync.json"
        && path != ".quiet/local" && !path.starts_with(".quiet/local/")
}
