//! 轻羽笔记库与 mdsync 虚拟路径之间的映射，以及完整同步循环（合并、冲突保留、占位附件、提交落盘）。

use super::{
    crypto::{
        decode_cached_key, encode_cached_key, encode_v1_bucket_key, parse_key_envelope,
        random_bytes, sha256_hex, unwrap_v2_key, wrap_v2_key, KeyEnvelope, SyncKey, KEY_FILE_PATH,
        REMOTE_MANIFEST_KEY,
    },
    protocol::{
        advance_baseline_for_paths, compare_files, load_remote_bytes, load_remote_text,
        publish_manifest, read_manifest, three_way_merge, upload_remote_bytes, Entry, Head,
        SyncState,
    },
    s3::{GetResult, ObjectStore},
};
use crate::file_library::{
    assets::{
        self,
        placeholders::{self, Placeholder, Placeholders},
        Asset, AssetRemoval, AssetStat, AssetSync, StageFiles, StagedAsset,
    },
    DiskLibrary, Folder, Library, Note, NoteShare,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

/// 前端靠这句话识别"同步途中本机又改了笔记"，改动时两边一起改。
pub const SNAPSHOT_CHANGED: &str = "同步期间本机笔记发生变化，已保留新内容，请再次同步";

/// 抽象笔记库锁容器：同时适配服务端 `Arc<Mutex<DiskLibrary>>` 和桌面端 `Arc<Mutex<Option<DiskLibrary>>>`。
pub trait LibraryStore: Send + Sync {
    fn snapshot_for_sync(
        &self,
    ) -> Result<(Library, PathBuf, u64, Vec<AssetStat>, Placeholders), String>;
    fn commit_sync(
        &self,
        root: &Path,
        expected_revision: u64,
        merged: Library,
        asset_sync: &AssetSync,
    ) -> Result<(), String>;
    /// 只写同步记录，笔记不动。同步记录已被别处改过时什么也不做。
    fn record_sync_state(
        &self,
        root: &Path,
        expected: Option<&serde_json::Value>,
        next: serde_json::Value,
    ) -> Result<(), String>;
    fn materialize_placeholder(
        &self,
        rel_path: &str,
        expected_hash: &str,
        bytes: &[u8],
    ) -> Result<(), String>;
}

impl LibraryStore for Arc<Mutex<Option<DiskLibrary>>> {
    fn snapshot_for_sync(
        &self,
    ) -> Result<(Library, PathBuf, u64, Vec<AssetStat>, Placeholders), String> {
        let guard = self.lock().map_err(|e| e.to_string())?;
        let disk = guard.as_ref().ok_or("请先打开本地笔记库")?;
        if disk.data.notes.iter().any(|n| n.read_only) {
            return Err("笔记库含不可读或损坏的文件，已停止同步，避免上传不完整正文".into());
        }
        let disk_assets = assets::scan_assets(&disk.root)?;
        let placeholders = placeholders::load(disk)?;
        Ok((
            disk.data.clone(),
            disk.root.clone(),
            disk.revision,
            disk_assets,
            placeholders,
        ))
    }

    fn commit_sync(
        &self,
        root: &Path,
        expected_revision: u64,
        merged: Library,
        asset_sync: &AssetSync,
    ) -> Result<(), String> {
        let mut guard = self.lock().map_err(|e| e.to_string())?;
        let disk = guard.as_mut().ok_or("笔记库已关闭")?;
        if disk.root != root || disk.revision != expected_revision {
            return Err(SNAPSHOT_CHANGED.into());
        }
        disk.commit_bytes(merged, "sync", &HashMap::new(), Some(asset_sync))
    }

    fn record_sync_state(
        &self,
        root: &Path,
        expected: Option<&serde_json::Value>,
        next: serde_json::Value,
    ) -> Result<(), String> {
        let mut guard = self.lock().map_err(|e| e.to_string())?;
        let disk = guard.as_mut().ok_or("笔记库已关闭")?;
        disk.record_sync_state(root, expected, next)
    }

    fn materialize_placeholder(
        &self,
        rel_path: &str,
        expected_hash: &str,
        bytes: &[u8],
    ) -> Result<(), String> {
        let mut guard = self.lock().map_err(|e| e.to_string())?;
        let disk = guard.as_mut().ok_or("笔记库已关闭")?;
        placeholders::update(disk, rel_path, expected_hash, Some(bytes))
    }
}

impl LibraryStore for Arc<Mutex<DiskLibrary>> {
    fn snapshot_for_sync(
        &self,
    ) -> Result<(Library, PathBuf, u64, Vec<AssetStat>, Placeholders), String> {
        let guard = self.lock().map_err(|e| e.to_string())?;
        if guard.data.notes.iter().any(|n| n.read_only) {
            return Err("笔记库含不可读或损坏的文件，已停止同步，避免上传不完整正文".into());
        }
        let disk_assets = assets::scan_assets(&guard.root)?;
        let placeholders = placeholders::load(&guard)?;
        Ok((
            guard.data.clone(),
            guard.root.clone(),
            guard.revision,
            disk_assets,
            placeholders,
        ))
    }

    fn commit_sync(
        &self,
        root: &Path,
        expected_revision: u64,
        merged: Library,
        asset_sync: &AssetSync,
    ) -> Result<(), String> {
        let mut guard = self.lock().map_err(|e| e.to_string())?;
        if guard.root != root || guard.revision != expected_revision {
            return Err(SNAPSHOT_CHANGED.into());
        }
        guard.commit_bytes(merged, "sync", &HashMap::new(), Some(asset_sync))
    }

    fn record_sync_state(
        &self,
        root: &Path,
        expected: Option<&serde_json::Value>,
        next: serde_json::Value,
    ) -> Result<(), String> {
        let mut guard = self.lock().map_err(|e| e.to_string())?;
        guard.record_sync_state(root, expected, next)
    }

    fn materialize_placeholder(
        &self,
        rel_path: &str,
        expected_hash: &str,
        bytes: &[u8],
    ) -> Result<(), String> {
        let mut guard = self.lock().map_err(|e| e.to_string())?;
        placeholders::update(&mut guard, rel_path, expected_hash, Some(bytes))
    }
}

pub const MAX_ASSET_BYTES: usize = 64 * 1024 * 1024;
pub const AUTO_DOWNLOAD_BYTES: u64 = 1_000_000;
pub const SYNC_PASSWORD_REQUIRED: &str = "需要输入数据仓库密钥";

pub fn encode_id(id: &str) -> String {
    URL_SAFE_NO_PAD.encode(id.as_bytes())
}

pub fn note_path(id: &str) -> String {
    format!("notes/{}.md", encode_id(id))
}

pub fn meta_path(id: &str) -> String {
    format!("library/notes/{}.json", encode_id(id))
}

pub fn folder_path(id: &str) -> String {
    format!("library/folders/{}.json", encode_id(id))
}

pub fn asset_path(rel: &str) -> String {
    format!("assets/{}.bin", encode_id(rel))
}

pub fn asset_relative(path: &str) -> Result<String, String> {
    let inner = path
        .strip_prefix("assets/")
        .and_then(|s| s.strip_suffix(".bin"))
        .ok_or("附件同步路径无效")?;
    let bytes = URL_SAFE_NO_PAD
        .decode(inner.as_bytes())
        .map_err(|_| "附件同步路径无效".to_owned())?;
    let value = String::from_utf8(bytes).map_err(|_| "附件同步路径无效".to_owned())?;
    if asset_path(&value) != path
        || value.contains('\\')
        || value.contains(':')
        || value.chars().any(|c| c.is_control() || c == '\x7f')
    {
        return Err("附件路径超出笔记库范围或属于内部文件".into());
    }
    let parts: Vec<&str> = value.split('/').collect();
    let lower_last = parts.last().map(|s| s.to_lowercase()).unwrap_or_default();
    if lower_last == "s3-connection.json" {
        return Err("附件路径超出笔记库范围或属于内部文件".into());
    }
    let is_md = lower_last.ends_with(".md")
        || lower_last.ends_with(".markdown")
        || lower_last.ends_with(".txt");
    if is_md && !parts.contains(&".attachments") {
        return Err("附件路径超出笔记库范围或属于内部文件".into());
    }
    if parts.iter().any(|part| {
        part.is_empty()
            || *part == "."
            || *part == ".."
            || matches!(
                part.to_lowercase().as_str(),
                ".qingyu" | ".qingyu-conflicts" | ".git"
            )
    }) {
        return Err("附件路径超出笔记库范围或属于内部文件".into());
    }
    Ok(value)
}

pub fn owned_path(path: &str) -> bool {
    let valid_b64 = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    if let Some(rest) = path.strip_prefix("notes/").and_then(|s| s.strip_suffix(".md")) {
        return valid_b64(rest);
    }
    if let Some(rest) = path
        .strip_prefix("library/notes/")
        .and_then(|s| s.strip_suffix(".json"))
    {
        return valid_b64(rest);
    }
    if let Some(rest) = path
        .strip_prefix("library/folders/")
        .and_then(|s| s.strip_suffix(".json"))
    {
        return valid_b64(rest);
    }
    asset_relative(path).is_ok()
}

fn check_head(head: &Head) -> Result<(), String> {
    if head.version != 3 || head.files.len() > 30_000 {
        return Err("远端笔记库协议或文件格式无效，已停止同步".into());
    }
    for (path, entry) in &head.files {
        let max_size = if path.starts_with("assets/") {
            MAX_ASSET_BYTES as u64
        } else {
            4 * 1024 * 1024
        };
        if !owned_path(path)
            || entry.hash.len() != 64
            || !entry
                .hash
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            || entry.size > max_size
            || !entry.mtime.is_finite()
            || entry.mtime < 0.0
        {
            return Err("远端笔记库协议或文件格式无效，已停止同步".into());
        }
    }
    Ok(())
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as f64
}

fn copy_id(id: &str, token: &str) -> String {
    let digest = sha256_hex(format!("{id}\n{token}").as_bytes());
    format!("conflict-{}", &digest[..40])
}

fn conflict_copy_path(path: &str, hash: &str) -> Result<String, String> {
    let rel = asset_relative(path)?;
    let slash = rel.rfind('/').map(|i| i as isize).unwrap_or(-1);
    let dot = rel.rfind('.').map(|i| i as isize).unwrap_or(-1);
    let split = if dot > slash + 1 {
        dot as usize
    } else {
        rel.len()
    };
    Ok(asset_path(&format!(
        "{}（冲突-{}）{}",
        &rel[..split],
        &hash[..12.min(hash.len())],
        &rel[split..]
    )))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NoteMeta {
    id: String,
    folder_id: String,
    created_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conflict_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trashed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    share: Option<NoteShare>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    follow_title: Option<String>,
}

impl NoteMeta {
    fn from_note(note: &Note) -> Self {
        Self {
            id: note.id.clone(),
            folder_id: note.folder_id.clone(),
            created_at: note.created_at,
            conflict_of: note.conflict_of.clone(),
            title: note.title.clone(),
            pinned: Some(note.pinned),
            trashed: Some(note.trashed),
            filename: note.filename.clone(),
            share: note.share.clone(),
            follow_title: note.follow_title.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalNoteAlias {
    title: Option<String>,
    filename: Option<String>,
    local_title: String,
    local_filename: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalFolderAlias {
    name: String,
    path: Option<String>,
    local_name: String,
    local_path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Checkpoint {
    version: u8,
    target: String,
    state: SyncState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cloud_binding: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    placeholder_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_note_names: Option<HashMap<String, LocalNoteAlias>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_folder_names: Option<HashMap<String, LocalFolderAlias>>,
}

#[derive(Clone)]
enum VirtualContent {
    Bytes(Vec<u8>),
    DiskAsset { rel_path: String, hash: String },
    /// 远端拉来的附件只记暂存文件，内容留在磁盘上，需要时再读。
    Staged { staged: StagedAsset },
    Placeholder { hash: String },
}

#[derive(Clone)]
struct VirtualFile {
    content: VirtualContent,
    size: u64,
    mtime: f64,
}

impl VirtualFile {
    fn hash(&self) -> String {
        match &self.content {
            VirtualContent::Bytes(b) => sha256_hex(b),
            VirtualContent::DiskAsset { hash, .. } => hash.clone(),
            VirtualContent::Staged { staged } => staged.hash.clone(),
            VirtualContent::Placeholder { hash } => hash.clone(),
        }
    }
}

// ---------- Password & Key Management ----------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordInfo {
    pub state: String, // "new" | "locked" | "unlocked"
    pub etag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub immutable: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordAction {
    pub state: String,
    pub etag: Option<String>,
    pub password: String,
}

pub trait KeyCacheStore: Send + Sync {
    fn get_key(&self, target: &str) -> Result<Option<String>, String>;
    fn set_key(&self, target: &str, key_b64: &str) -> Result<(), String>;
}

/// 打开受密码保护的仓库密钥（v2）或传统桶权限密钥（v1）。
pub async fn open_sync_key<S: ObjectStore, K: KeyCacheStore>(
    store: &S,
    cache: &K,
    require_password_v2: bool,
) -> Result<SyncKey, String> {
    match store.get_if_changed(KEY_FILE_PATH, None).await? {
        GetResult::Absent | GetResult::Unchanged => {
            if store.get(REMOTE_MANIFEST_KEY).await?.is_some() {
                return Err("远端同步密钥缺失，已停止以保护已有笔记".into());
            }
            if require_password_v2 {
                return Err(SYNC_PASSWORD_REQUIRED.into());
            }
            // v1 bucket-permissions 自动初始化
            let raw = random_bytes::<32>()?;
            let body = encode_v1_bucket_key(&raw);
            let _ = store.put_if_absent(KEY_FILE_PATH, body).await?;
            let bytes = store
                .get(KEY_FILE_PATH)
                .await?
                .ok_or("无法读取同步密钥")?;
            match parse_key_envelope(&bytes)? {
                KeyEnvelope::V1Bucket { raw } => SyncKey::from_raw(raw),
                KeyEnvelope::V2Password { .. } => {
                    Err("该同步库受 App 数据仓库密钥保护，Web 部署端请使用独立同步前缀".into())
                }
            }
        }
        GetResult::Found { body, .. } => match parse_key_envelope(&body)? {
            KeyEnvelope::V1Bucket { raw } => {
                if require_password_v2 {
                    return Err("该同步库使用旧密钥格式，请使用新的同步前缀".into());
                }
                SyncKey::from_raw(raw)
            }
            KeyEnvelope::V2Password { key_id, .. } => {
                let primary = store
                    .key_cache_identity()
                    .unwrap_or_else(|| store.identity());
                let fallback = store.identity();
                for target in [primary.as_str(), fallback.as_str()] {
                    if let Some(saved) = cache.get_key(target)? {
                        if let Ok(raw) = decode_cached_key(&saved) {
                            if sha256_hex(&raw) == key_id {
                                if target != primary {
                                    let _ = cache.set_key(&primary, &saved);
                                }
                                return SyncKey::from_raw(raw);
                            }
                        }
                    }
                }
                Err(SYNC_PASSWORD_REQUIRED.into())
            }
        },
    }
}

/// 查询、解锁或设置/更改 v2 数据仓库密钥（与 `sync-password.ts` 的 `manageSyncPassword` 完全一致）。
pub async fn manage_sync_password<S: ObjectStore, K: KeyCacheStore>(
    store: &S,
    cache: &K,
    repository: &str,
    is_cloud: bool,
    action: Option<PasswordAction>,
) -> Result<PasswordInfo, String> {
    let immutable = is_cloud.then_some(true);
    let primary = store
        .key_cache_identity()
        .unwrap_or_else(|| store.identity());
    let fallback = store.identity();

    let (envelope, etag) = match store.get_if_changed(KEY_FILE_PATH, None).await? {
        GetResult::Absent | GetResult::Unchanged => {
            if store.get(REMOTE_MANIFEST_KEY).await?.is_some() {
                return Err("远端同步密钥缺失，已停止以保护已有笔记".into());
            }
            (None, None)
        }
        GetResult::Found { body, etag } => (Some(parse_key_envelope(&body)?), etag),
    };

    if matches!(envelope, Some(KeyEnvelope::V1Bucket { .. })) {
        return Err("该同步库使用旧密钥格式，请使用新的同步前缀".into());
    }

    let cached_raw = match &envelope {
        Some(KeyEnvelope::V2Password { key_id, .. }) => {
            let mut found = None;
            for target in [primary.as_str(), fallback.as_str()] {
                if let Some(saved) = cache.get_key(target)? {
                    if let Ok(raw) = decode_cached_key(&saved) {
                        if sha256_hex(&raw) == *key_id {
                            found = Some(raw);
                            break;
                        }
                    }
                }
            }
            found
        }
        _ => None,
    };

    let state = match (&envelope, &cached_raw) {
        (None, _) => "new",
        (Some(_), Some(_)) => "unlocked",
        (Some(_), None) => "locked",
    };

    let Some(act) = action else {
        return Ok(PasswordInfo {
            state: state.to_owned(),
            etag,
            immutable,
        });
    };

    if act.state != state || act.etag != etag {
        return Err("数据仓库密钥状态已变更，请重新打开密钥设置".into());
    }
    if is_cloud && state == "unlocked" {
        return Err("云存储密钥设定后不可修改".into());
    }

    let raw = match (&envelope, cached_raw) {
        (
            Some(KeyEnvelope::V2Password {
                key_id,
                salt,
                nonce,
                wrapped,
                normalization,
            }),
            None,
        ) => unwrap_v2_key(
            key_id,
            salt,
            nonce,
            wrapped,
            normalization.as_deref(),
            repository,
            &act.password,
        )?,
        (_, cached) => {
            if envelope.is_some() && etag.is_none() {
                return Err("服务未返回 ETag，无法安全修改数据仓库密钥".into());
            }
            let raw = match cached {
                Some(r) => r,
                None => {
                    if let Some(saved) = store
                        .key_cache_identity()
                        .and_then(|id| cache.get_key(&id).ok().flatten())
                    {
                        decode_cached_key(&saved)?
                    } else {
                        random_bytes::<32>()?
                    }
                }
            };
            let body = wrap_v2_key(&raw, repository, &act.password)?;
            if !store.put_if_match(KEY_FILE_PATH, body, etag.as_deref()).await? {
                return Err("数据仓库密钥状态已变更，请重新打开密钥设置".into());
            }
            raw
        }
    };

    if cached_raw.is_none() {
        cache.set_key(&primary, &encode_cached_key(&raw))?;
    }
    Ok(PasswordInfo {
        state: "unlocked".into(),
        etag: None,
        immutable,
    })
}

// ---------- Full Sync Orchestrator ----------

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncOutcome {
    pub conflicts: usize,
    pub notes: usize,
    pub folders: usize,
    pub assets: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

pub struct SyncOptions {
    pub on_demand: bool,
    pub can_upload: bool,
    pub is_cloud: bool,
    pub cloud_binding: Option<String>,
    pub require_password_v2: bool,
}

/// 在 Rust 端对 `DiskLibrary` 执行完整的一次同步（对比 -> 自动合并 -> 冲突保留 -> 拉取/占位 -> 推送 -> 原子落盘）。
pub async fn sync_library<
    L: LibraryStore,
    S: ObjectStore,
    K: KeyCacheStore,
    F: Fn(&str) + Send + Sync,
>(
    store_lock: L,
    object_store: &S,
    key_cache: &K,
    options: SyncOptions,
    progress: F,
) -> Result<SyncOutcome, String> {
    match sync_library_once(&store_lock, object_store, key_cache, &options, &progress, true).await {
        // 缓存的哈希和实际内容对不上（文件被改过但大小和时间没变），这次不用缓存全部重算。
        // 出错时还没发布远端索引，也没有落盘，重来一遍是安全的。
        Err(error) if error == STALE_ASSET_HASH => {
            sync_library_once(&store_lock, object_store, key_cache, &options, &progress, false).await
        }
        result => result,
    }
}

const STALE_ASSET_HASH: &str = "本地附件内容与记录的哈希不一致";

/// 记录里的大小和修改时间都和磁盘一致时，返回上次算好的哈希。
fn cached_asset_hash(
    cache: &BTreeMap<String, serde_json::Value>,
    key: &str,
    asset: &AssetStat,
) -> Option<String> {
    let entry = cache.get(key)?;
    let hash = entry.get("hash")?.as_str()?;
    let fresh = entry.get("size")?.as_u64()? == asset.size
        && entry.get("mtime")?.as_f64()? == asset.modified
        && hash.len() == 64
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    fresh.then(|| hash.to_owned())
}

async fn sync_library_once<
    L: LibraryStore,
    S: ObjectStore,
    K: KeyCacheStore,
    F: Fn(&str) + Send + Sync,
>(
    store_lock: &L,
    object_store: &S,
    key_cache: &K,
    options: &SyncOptions,
    progress: &F,
    use_hash_cache: bool,
) -> Result<SyncOutcome, String> {
    // 1. 读取当前库快照、附件和占位索引
    let (library, root, start_revision, disk_assets, placeholders) =
        store_lock.snapshot_for_sync()?;

    let target = object_store.identity();
    let previous: Option<Checkpoint> = library
        .sync
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    if let (Some(ref binding), Some(ref prev)) = (&options.cloud_binding, &previous) {
        if prev.cloud_binding.as_deref().is_some_and(|b| b != binding) {
            return Err("account_changed".into());
        }
    }
    let changed_directory = options.cloud_binding.is_some()
        && previous.as_ref().is_some_and(|prev| {
            prev.target != target
                && (prev.cloud_binding.is_some()
                    || prev.target.ends_with("/vault-v2"))
        });
    let can_upload = options.can_upload && !changed_directory;

    let saved_state = previous
        .as_ref()
        .filter(|p| p.target == target)
        .map(|p| p.state.clone());
    let saved_placeholder_count = previous
        .as_ref()
        .filter(|p| p.version == 2)
        .and_then(|p| p.placeholder_count)
        .unwrap_or(0);
    if placeholders.len() != saved_placeholder_count {
        return Err("附件占位索引与同步记录不匹配，已停止同步".into());
    }
    if saved_placeholder_count > 0 && saved_state.is_none() {
        return Err("请先使用原 S3 连接下载全部附件，再切换同步目标".into());
    }

    let mut state = saved_state.clone().unwrap_or_else(SyncState::fresh);

    // 2. 构建虚拟文件表
    let (mut files, local_folders) = library_files(&library, previous.as_ref())?;

    // 扫描本机附件。大小和修改时间都没变的沿用上次记下的哈希，不再整份读盘；
    // 格式和 mdsync 的 hashCache 相同，旧版 TS 同步留下的记录也能直接用。
    let mut hash_cache = BTreeMap::new();
    for asset in &disk_assets {
        let key = asset_path(&asset.path);
        let cached = use_hash_cache.then(|| cached_asset_hash(&state.hash_cache, &key, asset)).flatten();
        let hash = match cached {
            Some(hash) => hash,
            None => sha256_hex(&assets::read_asset(&root, asset)?),
        };
        hash_cache.insert(
            key,
            serde_json::json!({ "mtime": asset.modified, "size": asset.size, "hash": hash }),
        );
        files.insert(
            asset_path(&asset.path),
            VirtualFile {
                size: asset.size,
                mtime: asset.modified,
                content: VirtualContent::DiskAsset {
                    rel_path: asset.path.clone(),
                    hash,
                },
            },
        );
    }
    // 只留下本机现有附件的记录，删掉的附件和笔记正文不进缓存（正文本来就在内存里）。
    state.hash_cache = hash_cache;

    // 合并占位附件
    let mut shadowed: Vec<(String, Placeholder)> = Vec::new();
    for (rel, ph) in &placeholders {
        let key = asset_path(rel);
        asset_relative(&key)?;
        let base_entry = saved_state
            .as_ref()
            .and_then(|s| s.baseline.as_ref())
            .and_then(|b| b.files.get(&key));
        if base_entry.is_none_or(|e| {
            e.hash != ph.hash || e.size != ph.size || (e.mtime - ph.mtime).abs() > 1e-6
        }) {
            return Err("附件占位与同步基线不匹配，已停止同步".into());
        }
        if files.contains_key(&key) {
            shadowed.push((key, ph.clone()));
        } else {
            files.insert(
                key,
                VirtualFile {
                    size: ph.size,
                    mtime: ph.mtime,
                    content: VirtualContent::Placeholder {
                        hash: ph.hash.clone(),
                    },
                },
            );
        }
    }

    let original_hashes: HashMap<String, String> = files
        .iter()
        .map(|(k, v)| (k.clone(), v.hash()))
        .collect();

    let mut stage = StageFiles::new(&root);

    let run_result = async {
        progress("正在连接 S3…");
        let sync_key = open_sync_key(object_store, key_cache, options.require_password_v2).await?;
        let mut conflict_count = 0usize;

        for attempt in 0..6 {
            progress(if attempt > 0 {
                "远端发生变化，正在重新合并…"
            } else {
                "正在比较笔记库…"
            });

            let (remote_head, remote_etag) = match read_manifest(object_store, &sync_key).await? {
                Some((h, etag)) => {
                    check_head(&h)?;
                    (Some(h), etag)
                }
                None => (None, None),
            };
            if remote_head.is_none() && state.baseline.is_some() {
                return Err("远端索引缺失，未将本机笔记视为已删除；请检查前缀或恢复远端".into());
            }

            // 处理被本地新文件覆盖的占位附件
            if !shadowed.is_empty() {
                for (path, ph) in shadowed.drain(..) {
                    let local_h = files.get(&path).map(|f| f.hash());
                    let remote_h = remote_head
                        .as_ref()
                        .and_then(|r| r.files.get(&path))
                        .map(|e| e.hash.as_str());
                    if local_h.as_deref() != Some(ph.hash.as_str())
                        && remote_h == Some(ph.hash.as_str())
                    {
                        progress("正在保留远端附件…");
                        let dest = conflict_copy_path(&path, &ph.hash)?;
                        if !files.contains_key(&dest) {
                            let bytes = load_remote_bytes(
                                object_store,
                                &sync_key,
                                &ph.hash,
                                Some(ph.size),
                            )
                            .await?
                            .ok_or("附件冲突版本未完整下载，已停止同步")?;
                            let staged = stage.write(&bytes)?;
                            files.insert(
                                dest,
                                VirtualFile {
                                    size: bytes.len() as u64,
                                    mtime: ph.mtime,
                                    content: VirtualContent::Staged { staged },
                                },
                            );
                        }
                    }
                }
            }

            let local_entries = build_entries(&files);
            let mut diff = compare_files(state.baseline.as_ref(), &local_entries, remote_head.as_ref());

            if let Some(ref remote) = remote_head {
                if !diff.converged.is_empty() {
                    let set: HashSet<String> = diff.converged.iter().cloned().collect();
                    state.vault_id = Some(remote.vault_id.clone());
                    state.baseline = Some(advance_baseline_for_paths(
                        state.baseline.as_ref(),
                        remote,
                        &set,
                    ));
                }
            }

            // 自动合并非重叠文本冲突
            if !diff.conflicts.is_empty() {
                progress("正在合并修改…");
                let remote = remote_head.as_ref().ok_or("冲突缺少远端版本")?;
                let mut merged_paths = HashSet::new();
                for conflict in &diff.conflicts {
                    if !conflict.path.starts_with("notes/") {
                        continue;
                    }
                    let (Some(ref base_h), Some(ref rem_h)) =
                        (&conflict.baseline_hash, &conflict.remote_hash)
                    else {
                        continue;
                    };
                    let Some(VirtualFile {
                        content: VirtualContent::Bytes(local_b),
                        ..
                    }) = files.get(&conflict.path)
                    else {
                        continue;
                    };
                    let Ok(local_text) = std::str::from_utf8(local_b) else {
                        continue;
                    };
                    let (Some(base_text), Some(rem_text)) = (
                        load_remote_text(object_store, &sync_key, base_h).await?,
                        load_remote_text(object_store, &sync_key, rem_h).await?,
                    ) else {
                        continue;
                    };
                    if let Some(merged_text) = three_way_merge(&base_text, local_text, &rem_text) {
                        let bytes = merged_text.into_bytes();
                        files.insert(
                            conflict.path.clone(),
                            VirtualFile {
                                size: bytes.len() as u64,
                                mtime: now_ms(),
                                content: VirtualContent::Bytes(bytes),
                            },
                        );
                        merged_paths.insert(conflict.path.clone());
                    }
                }
                if !merged_paths.is_empty() {
                    state.vault_id = Some(remote.vault_id.clone());
                    state.baseline = Some(advance_baseline_for_paths(
                        state.baseline.as_ref(),
                        remote,
                        &merged_paths,
                    ));
                    let updated_entries = build_entries(&files);
                    diff = compare_files(
                        state.baseline.as_ref(),
                        &updated_entries,
                        remote_head.as_ref(),
                    );
                }
            }

            // 保留无法自动合并的冲突副本
            if !diff.conflicts.is_empty() {
                let remote = remote_head.as_ref().ok_or("冲突缺少远端版本")?;
                let mut resolved_paths = HashSet::new();
                conflict_count += diff.conflicts.len();

                // 附件冲突
                for c in diff.conflicts.iter().filter(|c| c.path.starts_with("assets/")) {
                    if let Some(other) = remote.files.get(&c.path) {
                        let bytes = load_remote_bytes(
                            object_store,
                            &sync_key,
                            &other.hash,
                            Some(other.size),
                        )
                        .await?
                        .ok_or("附件冲突版本未完整下载，已停止同步")?;
                        let dest = if files.contains_key(&c.path) {
                            conflict_copy_path(&c.path, &other.hash)?
                        } else {
                            c.path.clone()
                        };
                        let staged = stage.write(&bytes)?;
                        files.insert(
                            dest,
                            VirtualFile {
                                size: bytes.len() as u64,
                                mtime: other.mtime,
                                content: VirtualContent::Staged { staged },
                            },
                        );
                    }
                    resolved_paths.insert(c.path.clone());
                }

                // 文件夹冲突
                for c in diff
                    .conflicts
                    .iter()
                    .filter(|c| c.path.starts_with("library/folders/"))
                {
                    let local_folder: Option<Folder> = files
                        .get(&c.path)
                        .and_then(|f| match &f.content {
                            VirtualContent::Bytes(b) => serde_json::from_slice(b).ok(),
                            _ => None,
                        });
                    let remote_text = match remote.files.get(&c.path) {
                        Some(e) => load_remote_text(object_store, &sync_key, &e.hash).await?,
                        None => None,
                    };
                    let remote_folder: Option<Folder> =
                        remote_text.as_deref().and_then(|t| serde_json::from_str(t).ok());
                    if let (Some(lf), Some(rf)) = (&local_folder, &remote_folder) {
                        if lf.name != rf.name {
                            let new_id = copy_id(
                                &lf.id,
                                &format!(
                                    "{}{}",
                                    c.remote_hash.as_deref().unwrap_or(""),
                                    serde_json::to_string(lf).unwrap_or_default()
                                ),
                            );
                            let dup_folder = Folder {
                                id: new_id.clone(),
                                name: format!("{}（冲突副本）", lf.name),
                                path: String::new(),
                            };
                            let dup_bytes = serde_json::to_vec(&dup_folder).unwrap();
                            files.insert(
                                folder_path(&new_id),
                                VirtualFile {
                                    size: dup_bytes.len() as u64,
                                    mtime: 1.0,
                                    content: VirtualContent::Bytes(dup_bytes),
                                },
                            );
                            let note_meta_keys: Vec<String> = files
                                .keys()
                                .filter(|k| k.starts_with("library/notes/"))
                                .cloned()
                                .collect();
                            for mk in note_meta_keys {
                                if let Some(VirtualFile {
                                    content: VirtualContent::Bytes(b),
                                    mtime,
                                    ..
                                }) = files.get(&mk)
                                {
                                    if let Ok(mut nm) = serde_json::from_slice::<NoteMeta>(b) {
                                        if nm.folder_id == lf.id {
                                            nm.folder_id = new_id.clone();
                                            let nb = serde_json::to_vec(&nm).unwrap();
                                            let mt = *mtime;
                                            files.insert(
                                                mk,
                                                VirtualFile {
                                                    size: nb.len() as u64,
                                                    mtime: mt,
                                                    content: VirtualContent::Bytes(nb),
                                                },
                                            );
                                        }
                                    }
                                }
                            }
                            if let Some(rt) = remote_text {
                                let rb = rt.into_bytes();
                                files.insert(
                                    c.path.clone(),
                                    VirtualFile {
                                        size: rb.len() as u64,
                                        mtime: 1.0,
                                        content: VirtualContent::Bytes(rb),
                                    },
                                );
                            }
                        }
                    } else if local_folder.is_none() {
                        if let Some(rt) = remote_text {
                            let rb = rt.into_bytes();
                            files.insert(
                                c.path.clone(),
                                VirtualFile {
                                    size: rb.len() as u64,
                                    mtime: 1.0,
                                    content: VirtualContent::Bytes(rb),
                                },
                            );
                        }
                    }
                    resolved_paths.insert(c.path.clone());
                }

                // 笔记冲突
                let mut note_ids = HashSet::new();
                for c in diff
                    .conflicts
                    .iter()
                    .filter(|c| !c.path.starts_with("library/folders/") && !c.path.starts_with("assets/"))
                {
                    let mp = if c.path.starts_with("notes/") {
                        c.path
                            .replacen("notes/", "library/notes/", 1)
                            .strip_suffix(".md")
                            .map(|s| format!("{s}.json"))
                            .unwrap_or_else(|| c.path.clone())
                    } else {
                        c.path.clone()
                    };
                    let local_id = files.get(&mp).and_then(|f| match &f.content {
                        VirtualContent::Bytes(b) => {
                            serde_json::from_slice::<NoteMeta>(b).ok().map(|m| m.id)
                        }
                        _ => None,
                    });
                    let remote_id = match remote.files.get(&mp) {
                        Some(e) => load_remote_text(object_store, &sync_key, &e.hash)
                            .await?
                            .and_then(|t| serde_json::from_str::<NoteMeta>(&t).ok())
                            .map(|m| m.id),
                        None => None,
                    };
                    if let Some(nid) = local_id.or(remote_id) {
                        note_ids.insert(nid);
                    }
                }

                for nid in note_ids {
                    let bp = note_path(&nid);
                    let mp = meta_path(&nid);
                    let has_local = files.contains_key(&mp) && files.contains_key(&bp);
                    if let (Some(rm_entry), Some(rb_entry)) =
                        (remote.files.get(&mp), remote.files.get(&bp))
                    {
                        let rm_text = load_remote_text(object_store, &sync_key, &rm_entry.hash)
                            .await?
                            .ok_or("远端笔记元数据缺失")?;
                        let rb_text = load_remote_text(object_store, &sync_key, &rb_entry.hash)
                            .await?
                            .ok_or("远端笔记正文缺失")?;
                        let mut other: NoteMeta =
                            serde_json::from_str(&rm_text).map_err(|_| "远端笔记元数据无效")?;
                        if has_local {
                            let dup_id =
                                copy_id(&nid, &format!("{}:{}", rb_entry.hash, rm_entry.hash));
                            other.id = dup_id.clone();
                            other.conflict_of = Some(nid.clone());
                            other.share = None;
                            let mb = serde_json::to_vec(&other).unwrap();
                            files.insert(
                                meta_path(&dup_id),
                                VirtualFile {
                                    size: mb.len() as u64,
                                    mtime: other.created_at,
                                    content: VirtualContent::Bytes(mb),
                                },
                            );
                            let bb = rb_text.into_bytes();
                            files.insert(
                                note_path(&dup_id),
                                VirtualFile {
                                    size: bb.len() as u64,
                                    mtime: rb_entry.mtime,
                                    content: VirtualContent::Bytes(bb),
                                },
                            );
                        } else {
                            let mb = rm_text.into_bytes();
                            files.insert(
                                mp.clone(),
                                VirtualFile {
                                    size: mb.len() as u64,
                                    mtime: other.created_at,
                                    content: VirtualContent::Bytes(mb),
                                },
                            );
                            let bb = rb_text.into_bytes();
                            files.insert(
                                bp.clone(),
                                VirtualFile {
                                    size: bb.len() as u64,
                                    mtime: rb_entry.mtime,
                                    content: VirtualContent::Bytes(bb),
                                },
                            );
                        }
                    }
                    resolved_paths.insert(bp);
                    resolved_paths.insert(mp);
                }

                state.vault_id = Some(remote.vault_id.clone());
                state.baseline = Some(advance_baseline_for_paths(
                    state.baseline.as_ref(),
                    remote,
                    &resolved_paths,
                ));
                let updated_entries = build_entries(&files);
                diff = compare_files(
                    state.baseline.as_ref(),
                    &updated_entries,
                    remote_head.as_ref(),
                );
            }

            // 拉取远端变更
            if !diff.remote_changes.is_empty() {
                progress("正在接收远端笔记…");
                let remote = remote_head.as_ref().ok_or("缺少远端同步记录")?;
                let mut pulled = HashSet::new();
                for path in &diff.remote_changes {
                    match remote.files.get(path) {
                        None => {
                            files.remove(path);
                        }
                        Some(entry) => {
                            if path.starts_with("assets/") {
                                if options.on_demand && entry.size >= AUTO_DOWNLOAD_BYTES {
                                    files.insert(
                                        path.clone(),
                                        VirtualFile {
                                            size: entry.size,
                                            mtime: entry.mtime,
                                            content: VirtualContent::Placeholder {
                                                hash: entry.hash.clone(),
                                            },
                                        },
                                    );
                                } else {
                                    let bytes = load_remote_bytes(
                                        object_store,
                                        &sync_key,
                                        &entry.hash,
                                        Some(entry.size),
                                    )
                                    .await?
                                    .ok_or("远端附件缺失，已停止同步")?;
                                    let staged = stage.write(&bytes)?;
                                    files.insert(
                                        path.clone(),
                                        VirtualFile {
                                            size: bytes.len() as u64,
                                            mtime: entry.mtime,
                                            content: VirtualContent::Staged { staged },
                                        },
                                    );
                                }
                            } else {
                                let bytes = load_remote_bytes(
                                    object_store,
                                    &sync_key,
                                    &entry.hash,
                                    Some(entry.size),
                                )
                                .await?
                                .ok_or("远端同步文件缺失")?;
                                files.insert(
                                    path.clone(),
                                    VirtualFile {
                                        size: bytes.len() as u64,
                                        mtime: entry.mtime,
                                        content: VirtualContent::Bytes(bytes),
                                    },
                                );
                            }
                        }
                    }
                    pulled.insert(path.clone());
                }
                state.vault_id = Some(remote.vault_id.clone());
                state.baseline = Some(advance_baseline_for_paths(
                    state.baseline.as_ref(),
                    remote,
                    &pulled,
                ));
            }

            // 修复悬空文件夹引用
            restore_referenced_folders(
                &mut files,
                &local_folders,
                remote_head.as_ref(),
                object_store,
                &sync_key,
                &mut state,
            )
            .await?;

            // 非按需模式时补齐所有占位附件
            if !options.on_demand {
                let placeholder_keys: Vec<(String, String, u64, f64)> = files
                    .iter()
                    .filter_map(|(k, v)| match &v.content {
                        VirtualContent::Placeholder { hash } => {
                            Some((k.clone(), hash.clone(), v.size, v.mtime))
                        }
                        _ => None,
                    })
                    .collect();
                for (path, hash, size, mtime) in placeholder_keys {
                    progress("正在下载附件…");
                    let bytes = load_remote_bytes(object_store, &sync_key, &hash, Some(size))
                        .await?
                        .ok_or("附件下载不完整，已停止同步")?;
                    if bytes.len() as u64 != size {
                        return Err("附件下载不完整，已停止同步".into());
                    }
                    let staged = stage.write(&bytes)?;
                    files.insert(
                        path,
                        VirtualFile {
                            size,
                            mtime,
                            content: VirtualContent::Staged { staged },
                        },
                    );
                }
            }

            // 重新比较并推送本地变更
            let final_entries = build_entries(&files);
            let final_diff = compare_files(
                state.baseline.as_ref(),
                &final_entries,
                remote_head.as_ref(),
            );
            if !final_diff.conflicts.is_empty() || !final_diff.remote_changes.is_empty() {
                continue;
            }

            // 远端已经收下的本机版本。本地落盘失败时靠它记住"这是我发的"，免得下次把自己的旧版本当成冲突。
            let mut published: Option<SyncState> = None;
            if can_upload && !final_diff.local_changes.is_empty() {
                progress("正在上传笔记…");
                let mut uploaded_hashes = HashSet::new();
                for path in &final_diff.local_changes {
                    if let Some(vf) = files.get(path) {
                        let hash = vf.hash();
                        if remote_head
                            .as_ref()
                            .is_some_and(|r| r.files.values().any(|e| e.hash == hash))
                            || !uploaded_hashes.insert(hash.clone())
                        {
                            continue;
                        }
                        let raw_bytes = match &vf.content {
                            VirtualContent::Bytes(b) => b.clone(),
                            VirtualContent::Staged { staged } => staged.read(&root)?,
                            VirtualContent::DiskAsset { rel_path, .. } => {
                                let stat = disk_assets
                                    .iter()
                                    .find(|a| a.path == *rel_path)
                                    .ok_or("本地附件已变化，请重新同步")?;
                                let bytes = assets::read_asset(&root, stat)?;
                                // 哈希可能来自缓存，上传前用实际内容核对一次，免得按错的哈希存进远端。
                                if sha256_hex(&bytes) != hash {
                                    return Err(STALE_ASSET_HASH.into());
                                }
                                bytes
                            }
                            VirtualContent::Placeholder { .. } => continue,
                        };
                        upload_remote_bytes(
                            object_store,
                            &sync_key,
                            &hash,
                            &raw_bytes,
                            options.is_cloud,
                        )
                        .await?;
                    }
                }

                let mut next_files = remote_head
                    .as_ref()
                    .map(|r| r.files.clone())
                    .unwrap_or_default();
                for path in &final_diff.local_changes {
                    match final_entries.get(path) {
                        Some(entry) => {
                            next_files.insert(path.clone(), entry.clone());
                        }
                        None => {
                            next_files.remove(path);
                        }
                    }
                }
                let vault_id = state
                    .vault_id
                    .clone()
                    .or_else(|| remote_head.as_ref().map(|r| r.vault_id.clone()))
                    .unwrap_or_else(|| state.device_id.clone());
                let new_head = Head {
                    version: 3,
                    vault_id: vault_id.clone(),
                    snapshot_id: uuid::Uuid::new_v4().to_string(),
                    parent_snapshot_id: remote_head.as_ref().map(|r| r.snapshot_id.clone()),
                    device_id: state.device_id.clone(),
                    device_name: state.device_name.clone(),
                    created_at: now_ms(),
                    files: next_files,
                    folders: None,
                    reset_generations: remote_head
                        .as_ref()
                        .and_then(|r| r.reset_generations.clone()),
                    authors: remote_head.as_ref().and_then(|r| r.authors.clone()),
                };
                if !publish_manifest(object_store, &sync_key, &new_head, remote_etag.as_deref())
                    .await?
                {
                    // 并发写入冲突，重试下一轮合并
                    continue;
                }
                // 只认快照里原样发上去的路径；合并出来的新内容本机磁盘上还没有，不能算已同步。
                let acknowledged: HashSet<String> = final_diff
                    .local_changes
                    .iter()
                    .filter(|path| {
                        original_hashes.get(*path).map(String::as_str)
                            == new_head.files.get(*path).map(|e| e.hash.as_str())
                    })
                    .cloned()
                    .collect();
                if !acknowledged.is_empty() {
                    let mut recorded = state.clone();
                    recorded.vault_id = Some(vault_id.clone());
                    recorded.baseline = Some(advance_baseline_for_paths(
                        saved_state.as_ref().and_then(|s| s.baseline.as_ref()),
                        &new_head,
                        &acknowledged,
                    ));
                    published = Some(recorded);
                }
                state.vault_id = Some(vault_id);
                state.baseline = Some(new_head);
            }

            // 3. 重建 Library 与 AssetSync 并原子提交到 DiskLibrary
            progress("正在保存同步结果…");
            let mut merged = rebuild_library(&files, &library.active_id)?;
            let (asset_sync, asset_count) =
                build_asset_sync(&files, &disk_assets, &original_hashes)?;
            let placeholder_count = asset_sync.placeholders.len();
            let checkpoint = Checkpoint {
                version: if placeholder_count > 0 { 2 } else { 1 },
                target: target.clone(),
                state: state.clone(),
                cloud_binding: options.cloud_binding.clone(),
                placeholder_count: (placeholder_count > 0).then_some(placeholder_count),
                local_note_names: None,
                local_folder_names: None,
            };
            merged.sync = Some(serde_json::to_value(&checkpoint).map_err(|e| e.to_string())?);

            // 同步期间用户还在写，磁盘版本已经变了：本机没动过的笔记用同步结果，
            // 同步没碰过的笔记留下新写的内容，两边都改了的才放弃这次落盘。
            let mut revision = start_revision;
            let mut rebased_times = 0;
            loop {
                let error = match store_lock.commit_sync(&root, revision, merged.clone(), &asset_sync) {
                    Ok(()) => break,
                    Err(error) => error,
                };
                if error != SNAPSHOT_CHANGED {
                    return Err(error);
                }
                // 变基途中读库或重建出错也按放弃处理，下面照样记下已发布的版本。
                let rebase = || -> Result<Option<(Library, u64)>, String> {
                    let (current, current_root, current_revision, current_assets, current_placeholders) =
                        store_lock.snapshot_for_sync()?;
                    if current_root != root
                        || current_assets != disk_assets
                        || current_placeholders != placeholders
                        || current.sync != library.sync
                    {
                        return Ok(None);
                    }
                    let (current_files, _) = library_files(&current, previous.as_ref())?;
                    let Some(next_files) =
                        rebase_on_local_edits(&original_hashes, &files, &current_files)
                    else {
                        return Ok(None);
                    };
                    let mut next = rebuild_library(&next_files, &current.active_id)?;
                    next.sync = merged.sync.clone();
                    Ok(Some((next, current_revision)))
                };
                let mut rebased = None;
                if rebased_times < 3 {
                    rebased_times += 1;
                    rebased = rebase().ok().flatten();
                }
                let Some((next, current_revision)) = rebased else {
                    if let Some(recorded) = published.take() {
                        record_published(store_lock, &root, &library, &target, options, recorded);
                    }
                    return Err(error);
                };
                merged = next;
                revision = current_revision;
            }

            let notice = if changed_directory {
                Some("云存储目录已变更，已确认新基线，下次同步可上传".into())
            } else if !options.can_upload {
                Some("轻羽云存储写入权益已到期，续费后可继续上传".into())
            } else {
                None
            };
            return Ok(SyncOutcome {
                conflicts: conflict_count,
                notes: merged.notes.len(),
                folders: merged.folders.len(),
                assets: asset_count,
                notice,
            });
        }
        Err("多台设备持续修改，已保留本机内容，请稍后再次同步".into())
    }
    .await;

    drop(stage);
    run_result
}

/// 同步途中本机又改了笔记，把同步结果重新套到最新的本地内容上。
/// 本机没改过的路径用同步结果；同步没动过的路径保留本机新内容；两边都改了返回 None。附件不在这里处理。
fn rebase_on_local_edits(
    original: &HashMap<String, String>,
    synced: &BTreeMap<String, VirtualFile>,
    current: &BTreeMap<String, VirtualFile>,
) -> Option<BTreeMap<String, VirtualFile>> {
    let mut next = synced.clone();
    let paths: std::collections::BTreeSet<&String> = original
        .keys()
        .chain(synced.keys())
        .chain(current.keys())
        .filter(|path| !path.starts_with("assets/"))
        .collect();
    for path in paths {
        let before = original.get(path).map(String::as_str);
        let synced_hash = synced.get(path).map(VirtualFile::hash);
        let current_hash = current.get(path).map(VirtualFile::hash);
        if current_hash.as_deref() == before || current_hash == synced_hash {
            continue;
        }
        if synced_hash.as_deref() != before {
            return None;
        }
        match current.get(path) {
            Some(file) => {
                next.insert(path.clone(), file.clone());
            }
            None => {
                next.remove(path);
            }
        }
    }
    Some(next)
}

/// 本地落盘失败时只记下已经发布到远端的版本，沿用本机原来的别名等字段。
/// 写不进去也不影响结果：下次同步最多多出一份冲突副本，不会丢内容。
fn record_published<L: LibraryStore>(
    store_lock: &L,
    root: &Path,
    snapshot: &Library,
    target: &str,
    options: &SyncOptions,
    recorded: SyncState,
) {
    let Ok(state) = serde_json::to_value(&recorded) else {
        return;
    };
    let mut next = snapshot
        .sync
        .clone()
        .filter(|sync| sync.get("target").and_then(|t| t.as_str()) == Some(target))
        .unwrap_or_else(|| {
            let mut fresh = serde_json::json!({ "version": 1, "target": target });
            if let Some(binding) = &options.cloud_binding {
                fresh["cloudBinding"] = binding.clone().into();
            }
            fresh
        });
    next["state"] = state;
    let _ = store_lock.record_sync_state(root, snapshot.sync.as_ref(), next);
}

/// 把笔记和文件夹换成同步用的虚拟文件。本机改过名的项按同步记录里的别名还原成远端名称。
fn library_files(
    library: &Library,
    previous: Option<&Checkpoint>,
) -> Result<(BTreeMap<String, VirtualFile>, HashMap<String, Vec<u8>>), String> {
    let mut files: BTreeMap<String, VirtualFile> = BTreeMap::new();
    let mut local_folders: HashMap<String, Vec<u8>> = HashMap::new();
    let folder_aliases = previous.and_then(|p| p.local_folder_names.as_ref());
    let note_aliases = previous.and_then(|p| p.local_note_names.as_ref());

    for folder in &library.folders {
        let mut logical = folder.clone();
        if let Some(alias) = folder_aliases.and_then(|m| m.get(&folder.id)) {
            if alias.local_name == folder.name && alias.local_path == folder.path {
                logical.name = alias.name.clone();
                logical.path = alias.path.clone().unwrap_or_default();
            }
        }
        let bytes = serde_json::to_vec(&logical).map_err(|e| e.to_string())?;
        let fp = folder_path(&folder.id);
        local_folders.insert(fp.clone(), bytes.clone());
        files.insert(
            fp,
            VirtualFile {
                size: bytes.len() as u64,
                mtime: 1.0,
                content: VirtualContent::Bytes(bytes),
            },
        );
    }

    for note in &library.notes {
        let mut meta = NoteMeta::from_note(note);
        if let Some(alias) = note_aliases.and_then(|m| m.get(&note.id)) {
            if note.title.as_deref() == Some(alias.local_title.as_str())
                && note.filename.as_deref() == Some(alias.local_filename.as_str())
            {
                meta.title = alias.title.clone();
                meta.filename = alias.filename.clone();
            }
        }
        let meta_bytes = serde_json::to_vec(&meta).map_err(|e| e.to_string())?;
        files.insert(
            meta_path(&note.id),
            VirtualFile {
                size: meta_bytes.len() as u64,
                mtime: note.created_at,
                content: VirtualContent::Bytes(meta_bytes),
            },
        );
        let body_bytes = note.source.as_bytes().to_vec();
        files.insert(
            note_path(&note.id),
            VirtualFile {
                size: body_bytes.len() as u64,
                mtime: note.updated_at,
                content: VirtualContent::Bytes(body_bytes),
            },
        );
    }
    Ok((files, local_folders))
}

fn build_entries(files: &BTreeMap<String, VirtualFile>) -> BTreeMap<String, Entry> {
    files
        .iter()
        .map(|(path, vf)| {
            (
                path.clone(),
                Entry {
                    hash: vf.hash(),
                    size: vf.size,
                    mtime: vf.mtime,
                    kind: "vault".into(),
                    extra: BTreeMap::new(),
                },
            )
        })
        .collect()
}

async fn restore_referenced_folders<S: ObjectStore>(
    files: &mut BTreeMap<String, VirtualFile>,
    local_folders: &HashMap<String, Vec<u8>>,
    remote_head: Option<&Head>,
    object_store: &S,
    sync_key: &SyncKey,
    state: &mut SyncState,
) -> Result<(), String> {
    let mut restored_remote = HashSet::new();
    let meta_keys: Vec<String> = files
        .keys()
        .filter(|k| k.starts_with("library/notes/"))
        .cloned()
        .collect();
    for mk in meta_keys {
        let Some(VirtualFile {
            content: VirtualContent::Bytes(b),
            mtime,
            ..
        }) = files.get(&mk).cloned()
        else {
            continue;
        };
        let Ok(mut meta) = serde_json::from_slice::<NoteMeta>(&b) else {
            continue;
        };
        let fp = folder_path(&meta.folder_id);
        if files.contains_key(&fp) {
            continue;
        }
        if meta.trashed == Some(true) {
            if files.contains_key(&folder_path("default")) {
                meta.folder_id = "default".into();
                let nb = serde_json::to_vec(&meta).unwrap();
                files.insert(
                    mk,
                    VirtualFile {
                        size: nb.len() as u64,
                        mtime,
                        content: VirtualContent::Bytes(nb),
                    },
                );
                continue;
            }
        }
        if let Some(entry) = remote_head.and_then(|r| r.files.get(&fp)) {
            if let Some(text) = load_remote_text(object_store, sync_key, &entry.hash).await? {
                let bytes = text.into_bytes();
                files.insert(
                    fp.clone(),
                    VirtualFile {
                        size: bytes.len() as u64,
                        mtime: 1.0,
                        content: VirtualContent::Bytes(bytes),
                    },
                );
                restored_remote.insert(fp);
                continue;
            }
        }
        if let Some(local_bytes) = local_folders.get(&fp) {
            files.insert(
                fp,
                VirtualFile {
                    size: local_bytes.len() as u64,
                    mtime: 1.0,
                    content: VirtualContent::Bytes(local_bytes.clone()),
                },
            );
        }
    }
    if !restored_remote.is_empty() {
        if let Some(remote) = remote_head {
            state.vault_id = Some(remote.vault_id.clone());
            state.baseline = Some(advance_baseline_for_paths(
                state.baseline.as_ref(),
                remote,
                &restored_remote,
            ));
        }
    }
    Ok(())
}

fn rebuild_library(files: &BTreeMap<String, VirtualFile>, active_id: &str) -> Result<Library, String> {
    let mut folders = Vec::new();
    let mut metas = Vec::new();
    let mut bodies: HashMap<String, (String, f64)> = HashMap::new();

    for (path, vf) in files {
        let VirtualContent::Bytes(bytes) = &vf.content else {
            continue;
        };
        if path.starts_with("library/folders/") {
            let folder: Folder =
                serde_json::from_slice(bytes).map_err(|_| "同步文件夹数据格式无效")?;
            folders.push(folder);
        } else if path.starts_with("library/notes/") {
            let meta: NoteMeta =
                serde_json::from_slice(bytes).map_err(|_| "同步笔记元数据格式无效")?;
            metas.push(meta);
        } else if path.starts_with("notes/") {
            let text =
                String::from_utf8(bytes.clone()).map_err(|_| "同步笔记正文 UTF-8 无效")?;
            bodies.insert(path.clone(), (text, vf.mtime));
        }
    }

    if folders.is_empty() {
        folders.push(Folder {
            id: "default".into(),
            name: "备忘录".into(),
            path: String::new(),
        });
    }
    let mut notes = Vec::with_capacity(metas.len());
    for meta in metas {
        let bp = note_path(&meta.id);
        let (source, updated_at) = bodies
            .remove(&bp)
            .ok_or("同步结果缺少笔记正文，未覆盖本机笔记")?;
        notes.push(Note {
            id: meta.id,
            folder_id: meta.folder_id,
            source,
            created_at: meta.created_at,
            updated_at,
            title: meta.title,
            pinned: meta.pinned.unwrap_or(false),
            trashed: meta.trashed.unwrap_or(false),
            conflict_of: meta.conflict_of,
            path: String::new(),
            read_only: false,
            filename: meta.filename,
            share: meta.share,
            follow_title: meta.follow_title,
        });
    }
    notes.sort_by(|a, b| {
        b.created_at
            .partial_cmp(&a.created_at)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let resolved_active = if notes.iter().any(|n| n.id == active_id) {
        active_id.to_owned()
    } else {
        notes.first().map(|n| n.id.clone()).unwrap_or_default()
    };
    Ok(Library {
        version: 1,
        folders,
        notes,
        active_id: resolved_active,
        sync: None,
    })
}

fn build_asset_sync(
    files: &BTreeMap<String, VirtualFile>,
    disk_assets: &[AssetStat],
    original_hashes: &HashMap<String, String>,
) -> Result<(AssetSync, usize), String> {
    let mut writes = Vec::new();
    let mut deletes = Vec::new();
    let mut placeholders = Placeholders::new();
    let mut count = 0usize;

    for (path, vf) in files {
        if !path.starts_with("assets/") {
            continue;
        }
        let rel = asset_relative(path)?;
        count += 1;
        match &vf.content {
            VirtualContent::Staged { staged } => {
                writes.push(Asset {
                    path: rel,
                    staged: staged.clone(),
                    modified: vf.mtime,
                    previous_hash: original_hashes.get(path).cloned(),
                });
            }
            VirtualContent::Placeholder { hash } => {
                placeholders.insert(
                    rel,
                    Placeholder {
                        hash: hash.clone(),
                        size: vf.size,
                        mtime: vf.mtime,
                    },
                );
            }
            _ => {}
        }
    }

    for asset in disk_assets {
        let key = asset_path(&asset.path);
        if !files.contains_key(&key) {
            if let Some(prev_hash) = original_hashes.get(&key) {
                deletes.push(AssetRemoval {
                    path: asset.path.clone(),
                    hash: prev_hash.clone(),
                });
            }
        }
    }

    Ok((
        AssetSync {
            writes,
            deletes,
            placeholders,
        },
        count,
    ))
}

/// 按需下载单张占位附件并落盘。
pub async fn download_placeholder_asset<L: LibraryStore, S: ObjectStore, K: KeyCacheStore>(
    store_lock: L,
    object_store: &S,
    key_cache: &K,
    rel_path: &str,
    expected_hash: &str,
    expected_size: u64,
    require_password_v2: bool,
) -> Result<(), String> {
    let sync_key = open_sync_key(object_store, key_cache, require_password_v2).await?;
    let bytes = load_remote_bytes(object_store, &sync_key, expected_hash, Some(expected_size))
        .await?
        .ok_or("远端附件缺失")?;
    if bytes.len() as u64 != expected_size {
        return Err("附件下载不完整".into());
    }
    store_lock.materialize_placeholder(rel_path, expected_hash, &bytes)
}
