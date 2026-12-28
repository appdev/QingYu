//! Quiet 本地文件夹 ↔ 轻羽 `vault-v2/` 双向同步引擎。清单里的位置：
//! - `notes/`、`library/`：Markdown 笔记和文件夹，和轻羽 App 互通
//! - `assets/`：轻羽认得的附件（图片、PDF 等 64 MiB 以内的文件），App 里也能看
//! - `qingyu/files/`：Quiet 文档、画板、数据表和更大的附件；`qingyu/meta/`：`.quiet` 里跟着库走的元数据。
//!   这两个前缀轻羽 App 原样保留，不下载也不删
//!
//! 其他细节：
//! - 自动导入 `.qingyu/library.json` 中的原生 folderId / noteId 映射，避免重复生成 UUID 与平铺到根目录
//! - 严格保留子文件夹层级与 `Trash/`（`trashed: true`）目录结构
//! - 写盘前做内容哈希对比，避免无效磁盘写入触发 FSEvents 刷新风暴
//! - 支持基于 `manifest.json.enc` ETag 的轻量 304 快路径检查

use super::{
    crypto::{
        hex_lower, parse_key_envelope, random_bytes, sha256_hex, unwrap_v2_key, wrap_v2_key,
        KeyEnvelope, SyncKey, CHUNK_THRESHOLD, KEY_FILE_PATH, REMOTE_MANIFEST_KEY,
    },
    protocol::{
        compare_files, load_remote_bytes, load_remote_text, publish_manifest_etag, read_manifest,
        recipe_chunk_ids, three_way_merge, upload_remote_bytes, Entry, Head,
    },
    s3::{GetResult, ObjectStore, PutOutcome},
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_ASSET_BYTES: usize = 64 * 1024 * 1024;
const QY_FILES: &str = "qingyu/files/";
const QY_META: &str = "qingyu/meta/";
/// `qingyu/` 下的文件分块上传，不受轻羽附件 64 MiB 的限制；不过整份要读进内存，还是得有个上限。
const MAX_QY_FILE: usize = 256 * 1024 * 1024;
const SYNC_TRASH_DIR: &str = ".qingyu/sync-trash";
const SYNC_TRASH_KEEP_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const GC_INTERVAL_SECS: u64 = 24 * 60 * 60;
const GC_GRACE_SECS: u64 = 7 * 24 * 60 * 60;
/// 单次同步异常删除其他设备的元数据分片达到该数量且占比 ≥ 50% 时发出提示（已备份到 `.qingyu/sync-trash/`，不阻塞同步）。
const META_DELETE_WARN_MIN: usize = 8;

/// 某个仓库的同步基线放在哪：轻羽云和自定义 S3 来回切换时，各自的基线都还在，切回去仍是增量同步。
pub fn checkpoint_rel(repository: &str) -> String {
    format!(".qingyu/sync-{}.json", &sha256_hex(repository.as_bytes())[..16])
}
const QINGYU_INDEX_REL: &str = ".qingyu/library.json";
const DEFAULT_FOLDER_ID: &str = "default";
const TRASH_DIR: &str = "Trash";

pub use super::model::{KeyState, MissingDownload, SyncReport};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderMeta {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub path: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteMeta {
    pub id: String,
    pub folder_id: String,
    pub created_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trashed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LocalFileStat {
    pub size: u64,
    pub mtime_secs: u64,
    pub mtime_nanos: u32,
    pub hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checkpoint {
    pub version: u8,
    pub repository: String,
    pub device_id: String,
    pub vault_id: Option<String>,
    pub baseline: Option<Head>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_manifest_etag: Option<String>,
    /// 轻羽 note_id -> 本地相对路径（如 `Android/a.md`、`Trash/b.md` 或 `a.md`）
    #[serde(default)]
    pub note_paths: BTreeMap<String, String>,
    /// 轻羽 folder_id -> 本地相对目录路径（根目录为 `""`）
    #[serde(default)]
    pub folder_paths: BTreeMap<String, String>,
    /// 保留轻羽原元数据，避免回写时丢字段
    #[serde(default)]
    pub note_metas: BTreeMap<String, NoteMeta>,
    /// Last completed round's native value and Quiet pin/order clock, independent of partial downloads.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pin_base: BTreeMap<String, (bool, u64)>,
    #[serde(default)]
    pub folders: BTreeMap<String, FolderMeta>,
    /// 已解析并缓存到 `folders` / `note_metas` 的远端元数据 vpath -> hash，断点续传时跳过重复下载。
    #[serde(default)]
    pub remote_meta_hashes: BTreeMap<String, String>,
    /// 本地文件 `(size, mtime)` -> `sha256` 缓存，避免每次同步把全库文件读入内存重算哈希。
    #[serde(default)]
    pub local_file_cache: BTreeMap<String, LocalFileStat>,
    /// 尚未解决的冲突 vpath -> 发生冲突时的远端 hash；在用户处理冲突副本前禁止自动用本机版本覆盖远端。
    #[serde(default)]
    pub unresolved_conflicts: BTreeMap<String, String>,
    /// 上次执行云端孤儿对象 GC 的 Unix 秒时间戳。
    #[serde(default)]
    pub last_gc_at: u64,
    /// 下载失败被暂时隔离的远端文件（vpath -> MissingDownload）：不阻断其余文件同步，不误判为本机删除，按退避自动重试。
    #[serde(default)]
    pub missing_downloads: BTreeMap<String, MissingDownload>,
    /// 单文件瞬时错误连续停在同一对象上的计数（vpath -> (hash, strikes)），达到阈值才隔离，避免断网误隔离。
    #[serde(default)]
    pub transient_strikes: BTreeMap<String, (String, u8)>,
}

#[derive(Deserialize)]
struct NativeQingYuIndex {
    library: NativeQingYuLibrary,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeQingYuLibrary {
    #[serde(default)]
    folders: Vec<FolderMeta>,
    #[serde(default)]
    notes: Vec<NativeQingYuNote>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeQingYuNote {
    id: String,
    folder_id: String,
    #[serde(default)]
    created_at: f64,
    #[serde(default)]
    conflict_of: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    trashed: bool,
    #[serde(default)]
    path: String,
    #[serde(default)]
    filename: Option<String>,
}

impl Checkpoint {
    pub fn load(folder: &Path, repository: &str) -> Self {
        let read = |rel: &str| checked_path(folder, rel).ok()
            .and_then(|p| fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .filter(|cp| cp.repository == repository);
        read(&checkpoint_rel(repository))
            .or_else(|| read(".quiet/qingyu-sync.json"))
            .unwrap_or_else(|| Self::fresh(folder, repository))
    }

    fn fresh(folder: &Path, repository: &str) -> Self {
        let mut cp = Self {
            version: 2,
            repository: repository.to_string(),
            device_id: uuid::Uuid::new_v4().to_string(),
            vault_id: None,
            baseline: None,
            last_manifest_etag: None,
            note_paths: BTreeMap::new(),
            folder_paths: BTreeMap::new(),
            note_metas: BTreeMap::new(),
            pin_base: BTreeMap::new(),
            folders: BTreeMap::new(),
            remote_meta_hashes: BTreeMap::new(),
            local_file_cache: BTreeMap::new(),
            unresolved_conflicts: BTreeMap::new(),
            last_gc_at: 0,
            missing_downloads: BTreeMap::new(),
            transient_strikes: BTreeMap::new(),
        };
        cp.seed_from_native_qingyu_index(folder);
        cp
    }

    /// 若目录本身是轻羽原生笔记库（含 `.qingyu/library.json`），预导入所有原生 folderId / noteId 映射，
    /// 避免首次同步给本地已有文件分配新 UUID 导致全量重复下载。
    fn seed_from_native_qingyu_index(&mut self, folder: &Path) {
        let Ok(idx_path) = checked_path(folder, QINGYU_INDEX_REL) else { return };
        let Ok(bytes) = fs::read(&idx_path) else { return };
        let Ok(parsed) = serde_json::from_slice::<NativeQingYuIndex>(&bytes) else { return };

        for f in parsed.library.folders {
            let dir_rel = resolve_folder_dir(&f);
            self.folder_paths.insert(f.id.clone(), dir_rel);
            self.folders.insert(f.id.clone(), f);
        }
        for n in parsed.library.notes {
            let rel = n.path.trim_start_matches('/').replace('\\', "/");
            if vault_path(&rel) && checked_path(folder, &rel).is_ok_and(|p| p.is_file()) {
                self.note_paths.insert(n.id.clone(), rel);
            }
            self.note_metas.insert(
                n.id.clone(),
                NoteMeta {
                    id: n.id,
                    folder_id: n.folder_id,
                    created_at: n.created_at,
                    conflict_of: n.conflict_of,
                    title: n.title,
                    pinned: Some(n.pinned),
                    trashed: Some(n.trashed),
                    filename: n.filename,
                    extra: BTreeMap::new(),
                },
            );
        }
    }

    pub fn save(&self, folder: &Path) -> Result<(), String> {
        let p = checked_path(folder, &checkpoint_rel(&self.repository))?;
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建同步目录失败：{e}"))?;
        }
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        crate::disk::write_atomic(&p, &json).map_err(|e| format!("保存同步状态失败：{e}"))
    }
}

// ---------- 轻羽虚拟路径编码（与 MiaoYanEditor 100% 一致） ----------

pub fn encode_id(id: &str) -> String {
    URL_SAFE_NO_PAD.encode(id.as_bytes())
}

pub fn decode_id(b64: &str) -> Option<String> {
    let bytes = URL_SAFE_NO_PAD.decode(b64.as_bytes()).ok()?;
    String::from_utf8(bytes).ok()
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

pub fn parse_note_id(vpath: &str) -> Option<String> {
    vpath
        .strip_prefix("notes/")
        .and_then(|s| s.strip_suffix(".md"))
        .and_then(decode_id)
}

pub fn parse_meta_id(vpath: &str) -> Option<String> {
    vpath
        .strip_prefix("library/notes/")
        .and_then(|s| s.strip_suffix(".json"))
        .and_then(decode_id)
}

pub fn parse_folder_id(vpath: &str) -> Option<String> {
    vpath
        .strip_prefix("library/folders/")
        .and_then(|s| s.strip_suffix(".json"))
        .and_then(decode_id)
}

pub fn qy_file_path(rel: &str) -> String {
    format!("{QY_FILES}{}", encode_id(rel))
}

pub fn qy_meta_path(rel: &str) -> String {
    format!("{QY_META}{}", encode_id(rel))
}

/// 远端路径对应的本地文件：附件、Quiet 文档或 `.quiet` 元数据（笔记和文件夹不在此列）。
pub fn parse_file_rel(vpath: &str) -> Option<String> {
    let decoded = |prefix: &str, suffix: &str| vpath.strip_prefix(prefix).and_then(|s| s.strip_suffix(suffix)).and_then(decode_id);
    if let Some(rel) = decoded("assets/", ".bin") { return synced_file(&rel).then_some(rel) }
    if let Some(rel) = decoded(QY_FILES, "") { return quiet_file(&rel).then_some(rel) }
    decoded(QY_META, "").filter(|rel| meta_file(rel))
}

/// 本版同步引擎负责管理的远端清单路径；不认得的前缀或文件（新版本或轻羽 App 写入的）原样保留，绝不删。
fn is_managed_vpath(vpath: &str) -> bool {
    parse_note_id(vpath).is_some()
        || parse_meta_id(vpath).is_some()
        || parse_folder_id(vpath).is_some()
        || parse_file_rel(vpath).is_some()
}

/// 超过单对象大小限制的文件（含大笔记、附件与 Quiet 文件）允许走 `recipes/` + `chunks/` 分片上传。
fn chunked(vpath: &str) -> bool {
    vpath.starts_with("notes/") || vpath.starts_with("assets/") || vpath.starts_with("qingyu/")
}

/// 本地文件该走哪条通道：Quiet 文档和超过 64 MiB 的附件放 `qingyu/files/`，其余附件放 `assets/`
/// 让轻羽 App 也能看到。太大的文件不传。
fn file_vpath(rel: &str, size: u64) -> Option<String> {
    let name = rel.rsplit('/').next().unwrap_or(rel).to_lowercase();
    let quiet_doc = [".xml", ".excalidraw", ".sqlite", ".markdown", ".mdown", ".mdx", ".txt"].iter().any(|e| name.ends_with(e));
    // `.attachments` 里的 .md/.markdown/.txt 是轻羽 App 的附件，得留在 assets/，换了通道 App 那边就当成删了
    let app_attachment = [".md", ".markdown", ".txt"].iter().any(|e| name.ends_with(e));
    if (!quiet_doc || app_attachment) && size <= MAX_ASSET_BYTES as u64 && synced_file(rel) { return Some(asset_path(rel)) }
    (quiet_file(rel) && size <= MAX_QY_FILE as u64).then(|| qy_file_path(rel))
}

/// 笔记库里除 Markdown 笔记以外、可以同步的文件。
fn quiet_file(rel: &str) -> bool {
    if matches!(rel, ".gitignore" | ".obsidian/app.json") { return true }
    let name = rel.rsplit('/').next().unwrap_or(rel).to_lowercase();
    vault_path(rel) && !name.ends_with(".md") && !sqlite_temp(&name) && name != "s3-connection.json"
}

/// `.quiet` 里跟着笔记库走的部分（docs/design/sync.md 1.5）：库格式、各设备的元数据分片和评论、
/// 文档主题、回收站里的文档。本机状态（`local/`）、历史版本、锁、临时文件和恢复用的副本只留在本机。
fn meta_file(rel: &str) -> bool {
    rel.starts_with(".quiet/") && crate::remote::safe_path(rel) && crate::library_files::synced(rel)
}

/// 返回 `.quiet/meta/<dev>/...`、`.quiet/meta/<dev>.json` 或 `.quiet/comments/<dev>/...` 所属的设备 ID。
fn meta_device_id(rel: &str) -> Option<&str> {
    if let Some(rest) = rel.strip_prefix(".quiet/meta/") {
        if let Some((dev, _)) = rest.split_once('/') {
            return (!dev.is_empty()).then_some(dev);
        }
        return rest.strip_suffix(".json").filter(|d| !d.is_empty());
    }
    rel.strip_prefix(".quiet/comments/")
        .and_then(|rest| rest.split_once('/'))
        .map(|(dev, _)| dev)
        .filter(|d| !d.is_empty())
}

/// 属于本机独占写入的元数据路径（`.quiet/meta/<id>/...`、`.quiet/meta/<id>.json`、`.quiet/comments/<id>/...`）。
/// 远端删除这些条目时绝不删除本地副本，而是重新写回清单。
fn is_own_meta(rel: &str, own_device_id: &str) -> bool {
    !own_device_id.is_empty() && meta_device_id(rel) == Some(own_device_id)
}

/// 按附件同步的文件，和轻羽 `asset_relative` 的规则一致：笔记以外的文件都算，
/// `.md/.markdown/.txt` 只有放在 `.attachments` 里才算（否则轻羽会拒收整份清单）。
/// SQLite 写到一半的日志文件不传。
fn synced_file(rel: &str) -> bool {
    let lower = rel.to_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let note_like = [".md", ".markdown", ".txt"].iter().any(|e| name.ends_with(e));
    vault_path(rel)
        && (!note_like || rel.split('/').any(|p| p == ".attachments"))
        && !sqlite_temp(name)
        && name != "s3-connection.json"
}

fn sqlite_temp(name: &str) -> bool { ["-journal", "-wal", "-shm"].iter().any(|s| name.ends_with(s)) }

fn vault_path(rel: &str) -> bool {
    crate::remote::safe_path(rel)
        && rel.split('/').all(|part| !part.starts_with('.') || matches!(part, ".assets" | ".attachments"))
}

fn checked_path(root: &Path, rel: &str) -> Result<std::path::PathBuf, String> {
    if !crate::remote::safe_path(rel) { return Err("轻羽同步路径无效".into()) }
    let mut path = root.to_path_buf();
    for part in rel.split('/') {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_dir() && !meta.is_file() => return Err("轻羽同步不能访问符号链接或特殊文件".into()),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("检查轻羽同步路径失败：{e}")),
        }
    }
    Ok(path)
}

// ---------- 密钥检查与解锁 ----------

pub fn check_key_state<S: ObjectStore + ?Sized>(store: &S) -> Result<KeyState, String> {
    key_status(store).map(|(state, _)| state)
}

/// Inspect the current envelope and identify the key a local cache may unlock.
pub fn key_status<S: ObjectStore + ?Sized>(store: &S) -> Result<(KeyState, Option<String>), String> {
    match store.get_if_changed(KEY_FILE_PATH, None)? {
        GetResult::Absent | GetResult::Unchanged => {
            if store.exists(REMOTE_MANIFEST_KEY)? {
                Ok((KeyState::MissingKey, None))
            } else {
                Ok((KeyState::New, None))
            }
        }
        GetResult::Found { body, .. } => match parse_key_envelope(&body)? {
            KeyEnvelope::V1Bucket { .. } => Ok((KeyState::V1Ready, None)),
            KeyEnvelope::V2Password { key_id, .. } => Ok((KeyState::Locked, Some(key_id))),
        },
    }
}

pub fn unlock_with_password<S: ObjectStore + ?Sized>(store: &S, password: &str) -> Result<SyncKey, String> {
    unlock(store, password, true)
}

pub const LEGACY_PASSWORDLESS: &str = "该同步库使用旧密钥格式，请使用新的同步前缀";

pub fn unlock_password_protected<S: ObjectStore + ?Sized>(store: &S, password: &str) -> Result<SyncKey, String> {
    if password.trim().is_empty() { return Err("请输入数据仓库密钥".into()); }
    unlock(store, password, false)
}

/// 用恢复密钥解锁：只核对它是不是这个仓库的密钥（`keyId`），不写任何东西。
pub fn unlock_with_recovery<S: ObjectStore + ?Sized>(store: &S, raw: [u8; 32]) -> Result<SyncKey, String> {
    match key_status(store)? {
        (KeyState::Locked, Some(key_id)) if key_id == sha256_hex(&raw) => SyncKey::from_raw(raw),
        (KeyState::Locked, _) => Err("这不是当前仓库的恢复密钥".into()),
        _ => Err("这个仓库还没有可用恢复密钥解开的数据仓库密钥".into()),
    }
}

/// 换数据仓库密钥：数据密钥不变，只用新密码重新包一次写回 `qingyu-key.json`，已加密的内容不用动，
/// 其他已解锁的设备照常同步。别的设备同时改过（etag 对不上）就放弃，不覆盖。
pub fn rewrap_password<S: ObjectStore + ?Sized>(store: &S, key: &SyncKey, new_password: &str) -> Result<(), String> {
    if new_password.trim().is_empty() { return Err("请输入数据仓库密钥".into()); }
    if !store.conditional_writes() { return Err("这个存储不支持条件写入，无法安全修改数据仓库密钥".into()); }
    let GetResult::Found { body, etag } = store.get_if_changed(KEY_FILE_PATH, None)? else {
        return Err("无法读取远端同步密钥".into());
    };
    match parse_key_envelope(&body)? {
        KeyEnvelope::V2Password { key_id, .. } if key_id == sha256_hex(key.raw()) => {}
        KeyEnvelope::V2Password { .. } => return Err("密钥刚在别的设备上改过，请用新的密钥".into()),
        KeyEnvelope::V1Bucket { .. } => return Err(LEGACY_PASSWORDLESS.into()),
    }
    let wrapped = wrap_v2_key(key.raw(), store.repository(), new_password)?;
    if store.put_if_match(KEY_FILE_PATH, wrapped, etag.as_deref())? { Ok(()) }
    else { Err("密钥刚在别的设备上改过，请用新的密钥".into()) }
}

fn unlock<S: ObjectStore + ?Sized>(store: &S, password: &str, allow_legacy: bool) -> Result<SyncKey, String> {
    match store.get_if_changed(KEY_FILE_PATH, None)? {
        GetResult::Absent | GetResult::Unchanged => {
            if store.exists(REMOTE_MANIFEST_KEY)? {
                return Err("远端同步密钥缺失，已停止以保护已有笔记".into());
            }
            let raw = random_bytes::<32>()?;
            let wrapped = wrap_v2_key(&raw, store.repository(), password)?;
            let created = store.put_if_absent(KEY_FILE_PATH, wrapped)?;
            if !created {
                let bytes = store.get(KEY_FILE_PATH)?.ok_or("无法读取远端同步密钥")?;
                return unlock_envelope(&bytes, store.repository(), password, allow_legacy);
            }
            SyncKey::from_raw(raw)
        }
        GetResult::Found { body, .. } => unlock_envelope(&body, store.repository(), password, allow_legacy),
    }
}

fn unlock_envelope(bytes: &[u8], repository: &str, password: &str, allow_legacy: bool) -> Result<SyncKey, String> {
    match parse_key_envelope(bytes)? {
        KeyEnvelope::V1Bucket { raw } if allow_legacy => SyncKey::from_raw(raw),
        KeyEnvelope::V1Bucket { .. } => Err(LEGACY_PASSWORDLESS.into()),
        KeyEnvelope::V2Password { key_id, salt, nonce, wrapped, normalization } => {
            let raw = unwrap_v2_key(
                &key_id,
                &salt,
                &nonce,
                &wrapped,
                normalization.as_deref(),
                repository,
                password,
            )?;
            SyncKey::from_raw(raw)
        }
    }
}

// ---------- 本地文件夹扫描 ----------

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as f64
}

fn file_mtime_ms(path: &Path) -> f64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as f64)
        .unwrap_or_else(now_ms)
}

fn sanitize_filename(name: &str) -> String {
    let trimmed = name.trim();
    let clean: String = trimmed
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let clean = clean.trim_matches('.').trim().to_string();
    if clean.is_empty() {
        "未命名笔记".to_string()
    } else {
        clean
    }
}

fn resolve_folder_dir(fmeta: &FolderMeta) -> String {
    let p = fmeta.path.trim().trim_matches('/').replace('\\', "/");
    if vault_path(&p) {
        return p;
    }
    if fmeta.id == DEFAULT_FOLDER_ID {
        return String::new();
    }
    sanitize_filename(&fmeta.name)
}

/// 文件的创建时间（取不到就用修改时间），毫秒。
fn file_born_ms(path: &Path, mtime: f64) -> f64 {
    fs::metadata(path).and_then(|m| m.created()).ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(mtime, |d| (d.as_millis() as f64).min(mtime))
}

/// 把文件的修改时间（和支持的系统上的创建时间）设成远端记的那个。不设的话，下载下来的文件
/// 全是同步那一刻的时间，列表和传给手机的创建时间都跟着错。
fn keep_times(path: &Path, modified_ms: f64, created_ms: Option<f64>) {
    if modified_ms <= 1.0 { return }
    let at = |ms: f64| UNIX_EPOCH + std::time::Duration::from_millis(ms as u64);
    #[allow(unused_mut)]
    let mut times = fs::FileTimes::new().set_modified(at(modified_ms));
    #[cfg(target_os = "macos")]
    if let Some(c) = created_ms.filter(|c| *c > 1.0) { use std::os::darwin::fs::FileTimesExt; times = times.set_created(at(c.min(modified_ms))); }
    #[cfg(windows)]
    if let Some(c) = created_ms.filter(|c| *c > 1.0) { use std::os::windows::fs::FileTimesExt; times = times.set_created(at(c.min(modified_ms))); }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = created_ms;
    let locked = crate::vfs::lock_flag(path);
    if locked && crate::vfs::set_lock_flag(path, false).is_err() { return }
    let _ = fs::File::options().write(true).open(path).and_then(|f| f.set_times(times));
    if locked { let _ = crate::vfs::set_lock_flag(path, true); }
}

/// 本机文件的时间：内容和上次同步的一样、时间却更晚，是以前下载时没保留时间，改回基线记的那个。
fn settled_mtime(cp: &Checkpoint, vpath: &str, hash: &str, full: &Path) -> f64 {
    let mtime = file_mtime_ms(full);
    match cp.baseline.as_ref().and_then(|b| b.files.get(vpath)) {
        Some(base) if base.hash == hash && base.mtime > 1.0 && base.mtime + 2000.0 < mtime => {
            keep_times(full, base.mtime, None);
            base.mtime
        }
        _ => mtime,
    }
}

/// 仅当目标文件不存在或内容不一致时写入，避免无效写盘触发 FSEvents 风暴（大文件按块流式比对，不把原文件整份读进内存）。
fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<bool, String> {
    if let Ok(meta) = fs::metadata(path)
        && meta.is_file()
        && meta.len() == bytes.len() as u64
        && let Ok(mut file) = fs::File::open(path)
    {
        let mut buf = [0u8; 64 * 1024];
        let mut offset = 0usize;
        let mut same = true;
        loop {
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if offset + n > bytes.len() || buf[..n] != bytes[offset..offset + n] {
                        same = false;
                        break;
                    }
                    offset += n;
                }
                Err(_) => {
                    same = false;
                    break;
                }
            }
        }
        if same && offset == bytes.len() {
            return Ok(false);
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
    }
    crate::disk::write_atomic(path, bytes).map_err(|e| format!("写入文件 {} 失败：{e}", path.display()))?;
    Ok(true)
}

fn file_mtime_parts(meta: &fs::Metadata) -> Option<(u64, u32)> {
    let d = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((d.as_secs(), d.subsec_nanos()))
}

fn hash_file_streaming(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|e| format!("读取文件 {} 失败：{e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("读取文件 {} 失败：{e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn file_sha256_cached(
    rel: &str,
    full: &Path,
    meta: &fs::Metadata,
    cache: &mut BTreeMap<String, LocalFileStat>,
) -> Result<String, String> {
    let size = meta.len();
    if let Some((secs, nanos)) = file_mtime_parts(meta) {
        if let Some(hit) = cache.get(rel)
            && hit.size == size
            && hit.mtime_secs == secs
            && hit.mtime_nanos == nanos
        {
            return Ok(hit.hash.clone());
        }
        let hash = hash_file_streaming(full)?;
        cache.insert(
            rel.to_owned(),
            LocalFileStat { size, mtime_secs: secs, mtime_nanos: nanos, hash: hash.clone() },
        );
        return Ok(hash);
    }
    hash_file_streaming(full)
}

#[derive(Clone)]
enum LocalPayload {
    Memory(Vec<u8>),
    Disk(PathBuf),
}

impl LocalPayload {
    fn read_bytes(&self) -> Result<Vec<u8>, String> {
        match self {
            LocalPayload::Memory(b) => Ok(b.clone()),
            LocalPayload::Disk(p) => fs::read(p).map_err(|e| format!("读取文件 {} 失败：{e}", p.display())),
        }
    }
}

struct ScannedLocal {
    files: BTreeMap<String, (Entry, LocalPayload)>,
    /// 本地已存在的 `.md` 内容哈希 -> 相对路径（用于首次对齐避免重复落盘）
    md_by_hash: HashMap<String, String>,
    skipped_non_md: usize,
    /// 太大没上传的文件；远端已有的那份不能因此被当成本机删除
    oversized: Vec<String>,
}

fn walk_local_dir(
    root: &Path,
    dir: &Path,
    md_files: &mut Vec<String>,
    asset_files: &mut Vec<String>,
    dirs: &mut Vec<String>,
    skipped: &mut usize,
) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("读取目录失败：{e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("读取目录条目失败：{e}"))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".DS_Store"
            || name == "Thumbs.db"
            || name == ".git"
            || name == ".quiet"
            || name == ".qingyu"
            || name == ".miaoyan"
            || name == ".miaoyan-conflicts"
            || name == ".qingyu-conflicts"
        {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if matches!(rel.as_str(), ".gitignore" | ".obsidian") {
            let file = if rel == ".obsidian" { ".obsidian/app.json" } else { ".gitignore" };
            if !entry.file_type().map_err(|e| e.to_string())?.is_symlink()
                && fs::symlink_metadata(root.join(file)).is_ok_and(|m| m.is_file()) { asset_files.push(file.into()); }
            continue
        }
        if name.starts_with('.') && !matches!(name.as_str(), ".assets" | ".attachments") { continue }
        let ty = entry.file_type().map_err(|e| format!("读取文件类型失败：{e}"))?;
        if ty.is_symlink() {
            *skipped += 1;
            continue;
        }
        if !vault_path(&rel) { return Err("文件夹中有轻羽同步无法安全访问的路径".into()) }
        if ty.is_file() && parse_conflict_original(&rel).is_some() { continue }
        if ty.is_dir() {
            if name == "thumbs" && rel.starts_with(".assets/") {
                continue;
            }
            if name == ".assets" || name == ".attachments" {
                walk_assets(root, &path, asset_files, skipped)?;
            } else if !name.starts_with('.') {
                if rel != TRASH_DIR {
                    dirs.push(rel);
                }
                walk_local_dir(root, &path, md_files, asset_files, dirs, skipped)?;
            }
        } else if ty.is_file() {
            if name.to_ascii_lowercase().ends_with(".md") {
                md_files.push(rel);
            } else if quiet_file(&rel) {
                asset_files.push(rel);
            } else if !sqlite_temp(&name.to_lowercase()) {
                *skipped += 1;
            }
        }
    }
    Ok(())
}

fn walk_assets(root: &Path, dir: &Path, asset_files: &mut Vec<String>, skipped: &mut usize) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("读取资源目录失败：{e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("读取资源条目失败：{e}"))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "thumbs" {
            continue;
        }
        let ty = entry.file_type().map_err(|e| format!("读取资源类型失败：{e}"))?;
        if ty.is_symlink() {
            *skipped += 1;
            continue;
        }
        if ty.is_dir() {
            walk_assets(root, &path, asset_files, skipped)?;
        } else if ty.is_file() && let Ok(rel) = path.strip_prefix(root) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            if parse_conflict_original(&rel).is_some() { continue }
            if !crate::remote::safe_path(&rel) { return Err("附件使用了轻羽同步不支持的路径".into()) }
            if quiet_file(&rel) || synced_file(&rel) { asset_files.push(rel); }
        }
    }
    Ok(())
}

/// `.quiet` 里要同步的文件（[`meta_file`]）。
fn walk_meta(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("读取笔记库元数据失败：{e}")),
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("读取笔记库元数据失败：{e}"))?;
        let ty = entry.file_type().map_err(|e| format!("读取文件类型失败：{e}"))?;
        let Ok(rel) = entry.path().strip_prefix(root).map(|p| p.to_string_lossy().replace('\\', "/")) else { continue };
        if ty.is_dir() {
            if !crate::library_files::skipped_dir(&rel) { walk_meta(root, &entry.path(), out)?; }
        } else if ty.is_file() && meta_file(&rel) {
            out.push(rel);
        }
    }
    Ok(())
}

fn scan_local(root: &Path, cp: &mut Checkpoint, remote: Option<&Head>) -> Result<ScannedLocal, String> {
    let mut md_files = Vec::new();
    let mut asset_files = Vec::new();
    let mut meta_files = Vec::new();
    let mut dirs = Vec::new();
    let mut skipped_non_md = 0usize;
    walk_local_dir(root, root, &mut md_files, &mut asset_files, &mut dirs, &mut skipped_non_md)?;
    walk_meta(root, &checked_path(root, ".quiet")?, &mut meta_files)?;
    checked_path(root, ".quiet/meta")?;
    let pins = crate::store::note_pins(root);
    if cp.pin_base.is_empty() && cp.baseline.is_some() {
        for (id, m) in &cp.note_metas {
            let pin = m.pinned.unwrap_or(false);
            let stamp = cp.note_paths.get(id).and_then(|p| pins.get(p)).filter(|p| p.1 == pin).map_or(0, |p| p.2);
            // A path without a Quiet pin clock has never expressed an unpin.
            cp.pin_base.insert(id.clone(), (pin && stamp != 0, stamp));
        }
    }
    md_files.sort();
    asset_files.sort();
    dirs.sort();

    let mut dir_to_folder: HashMap<String, String> = cp
        .folder_paths
        .iter()
        .map(|(id, p)| (p.clone(), id.clone()))
        .collect();

    let has_root_md = md_files.iter().any(|r| !r.contains('/'));
    if has_root_md && !dir_to_folder.contains_key("") {
        let fid = cp
            .folders
            .values()
            .find(|f| f.id == DEFAULT_FOLDER_ID || f.path.is_empty())
            .map(|f| f.id.clone())
            .unwrap_or_else(|| DEFAULT_FOLDER_ID.to_string());
        dir_to_folder.insert(String::new(), fid.clone());
        cp.folder_paths.insert(fid.clone(), String::new());
        cp.folders.entry(fid.clone()).or_insert_with(|| FolderMeta {
            id: fid,
            name: "备忘录".into(),
            path: String::new(),
            extra: BTreeMap::new(),
        });
    }

    let mut active_folder_ids = HashSet::new();
    if let Some(root_fid) = dir_to_folder.get("") {
        active_folder_ids.insert(root_fid.clone());
    }
    for d in &dirs {
        let fid = if let Some(existing) = dir_to_folder.get(d) {
            existing.clone()
        } else {
            let new_id = uuid::Uuid::new_v4().to_string();
            let name = d.rsplit('/').next().unwrap_or(d).to_string();
            dir_to_folder.insert(d.clone(), new_id.clone());
            cp.folder_paths.insert(new_id.clone(), d.clone());
            cp.folders.insert(
                new_id.clone(),
                FolderMeta { id: new_id.clone(), name, path: d.clone(), extra: BTreeMap::new() },
            );
            new_id
        };
        active_folder_ids.insert(fid);
    }

    let mut path_to_note: HashMap<String, String> = cp
        .note_paths
        .iter()
        .map(|(id, p)| (p.clone(), id.clone()))
        .collect();

    // 预计算已消失的旧笔记（按基线 hash 归类），用于识别本地重命名/移动以复用原 note_id
    let md_set: HashSet<&str> = md_files.iter().map(String::as_str).collect();
    let mut missing_by_hash: HashMap<String, Vec<String>> = HashMap::new();
    if let Some(ref base) = cp.baseline {
        for (nid, old_rel) in &cp.note_paths {
            if !md_set.contains(old_rel.as_str())
                && let Some(entry) = base.files.get(&note_path(nid))
            {
                missing_by_hash.entry(entry.hash.clone()).or_default().push(nid.clone());
            }
        }
    }
    // 没有基线（新设备、换了仓库、同步记录丢了）时，本机已有的笔记先认领云端内容相同的那篇，
    // 不然会换个新 id 再传一份，别的设备上就多出一篇重复的
    let mut unclaimed_by_hash: HashMap<String, Vec<String>> = HashMap::new();
    if cp.baseline.is_none() && let Some(rh) = remote {
        for (vpath, entry) in &rh.files {
            if let Some(nid) = parse_note_id(vpath) && !cp.note_paths.contains_key(&nid) {
                unclaimed_by_hash.entry(entry.hash.clone()).or_default().push(nid);
            }
        }
    }

    let mut files = BTreeMap::<String, (Entry, LocalPayload)>::new();
    let mut md_by_hash = HashMap::<String, String>::new();
    let mut seen_cache_rels = HashSet::<String>::new();

    // 1. 文件夹元数据
    for fid in &active_folder_ids {
        if let Some(fmeta) = cp.folders.get(fid) {
            let bytes = serde_json::to_vec(fmeta).map_err(|e| e.to_string())?;
            let entry = Entry {
                hash: sha256_hex(&bytes),
                size: bytes.len() as u64,
                mtime: now_ms(),
                kind: "file".into(),
                extra: BTreeMap::new(),
            };
            files.insert(folder_path(fid), (entry, LocalPayload::Memory(bytes)));
        }
    }

    // 2. Markdown 笔记与元数据（仅按 (size, mtime) 缓存流式算哈希，不把内容常驻内存）
    let mut active_note_ids = HashSet::new();
    for rel in &md_files {
        let full = root.join(rel);
        let file_meta = fs::metadata(&full).map_err(|e| format!("读取笔记 {rel} 失败：{e}"))?;
        let size = file_meta.len();
        let hash = file_sha256_cached(rel, &full, &file_meta, &mut cp.local_file_cache)?;
        seen_cache_rels.insert(rel.clone());
        md_by_hash.entry(hash.clone()).or_insert_with(|| rel.clone());

        let in_trash = rel.starts_with(&format!("{TRASH_DIR}/"));
        let (dir_rel, fname) = rel.rsplit_once('/').unwrap_or(("", rel.as_str()));
        let title_stem = fname.strip_suffix(".md").unwrap_or(fname).to_string();

        let nid = if let Some(existing) = path_to_note.get(rel) {
            existing.clone()
        } else if let Some(cands) = missing_by_hash.get_mut(&hash)
            && cands.len() == 1
        {
            let reused = cands.pop().unwrap();
            path_to_note.insert(rel.clone(), reused.clone());
            cp.note_paths.insert(reused.clone(), rel.clone());
            reused
        } else if let Some(claimed) = unclaimed_by_hash.get_mut(&hash).and_then(Vec::pop) {
            path_to_note.insert(rel.clone(), claimed.clone());
            cp.note_paths.insert(claimed.clone(), rel.clone());
            claimed
        } else {
            let new_id = uuid::Uuid::new_v4().to_string();
            path_to_note.insert(rel.clone(), new_id.clone());
            cp.note_paths.insert(new_id.clone(), rel.clone());
            new_id
        };
        active_note_ids.insert(nid.clone());
        let mtime = settled_mtime(cp, &note_path(&nid), &hash, &full);
        if let Ok(updated_meta) = fs::metadata(&full)
            && let Some((secs, nanos)) = file_mtime_parts(&updated_meta)
        {
            cp.local_file_cache.insert(
                rel.clone(),
                LocalFileStat { size: updated_meta.len(), mtime_secs: secs, mtime_nanos: nanos, hash: hash.clone() },
            );
        }

        let folder_id = if in_trash {
            cp.note_metas
                .get(&nid)
                .map(|m| m.folder_id.clone())
                .unwrap_or_else(|| DEFAULT_FOLDER_ID.to_string())
        } else {
            dir_to_folder
                .get(dir_rel)
                .cloned()
                .unwrap_or_else(|| DEFAULT_FOLDER_ID.to_string())
        };

        let meta = cp.note_metas.entry(nid.clone()).or_insert_with(|| NoteMeta {
            id: nid.clone(),
            folder_id: folder_id.clone(),
            created_at: file_born_ms(&full, mtime),
            conflict_of: None,
            title: Some(title_stem.clone()),
            pinned: Some(false),
            trashed: Some(in_trash),
            filename: Some(fname.to_string()),
            extra: BTreeMap::new(),
        });
        // 创建时间不可能晚于修改时间：以前按同步那一刻记下的，改回来
        if meta.created_at > mtime + 1000.0 { meta.created_at = mtime; }
        meta.folder_id = folder_id;
        meta.title = Some(title_stem);
        meta.filename = Some(fname.to_string());
        meta.trashed = Some(in_trash);
        if let Some((_, pinned, stamp)) = pins.get(rel) && *stamp != 0 && meta.pinned.unwrap_or(false) != *pinned {
            meta.pinned = Some(*pinned);
        }

        let note_entry = Entry {
            hash,
            size,
            mtime,
            kind: "file".into(),
            extra: BTreeMap::new(),
        };
        files.insert(note_path(&nid), (note_entry, LocalPayload::Disk(full)));

        let meta_bytes = serde_json::to_vec(meta).map_err(|e| e.to_string())?;
        let meta_entry = Entry {
            hash: sha256_hex(&meta_bytes),
            size: meta_bytes.len() as u64,
            mtime,
            kind: "file".into(),
            extra: BTreeMap::new(),
        };
        files.insert(meta_path(&nid), (meta_entry, LocalPayload::Memory(meta_bytes)));
    }

    cp.note_paths.retain(|id, _| active_note_ids.contains(id));

    // 3. 其余文件：附件、Quiet 文档、画板、数据表，以及 `.quiet` 里要同步的元数据
    let mut oversized = Vec::new();
    let others = asset_files.iter().map(|r| (r, false)).chain(meta_files.iter().map(|r| (r, true)));
    for (rel, meta) in others {
        let full = root.join(rel);
        let file_meta = fs::metadata(&full).map_err(|e| format!("读取文件 {rel} 失败：{e}"))?;
        let size = file_meta.len();
        let vpath = if meta { (size <= MAX_QY_FILE as u64).then(|| qy_meta_path(rel)) } else { file_vpath(rel, size) };
        let Some(vpath) = vpath else {
            skipped_non_md += 1;
            oversized.push(rel.clone());
            continue;
        };
        let hash = file_sha256_cached(rel, &full, &file_meta, &mut cp.local_file_cache)?;
        seen_cache_rels.insert(rel.clone());
        let mtime = settled_mtime(cp, &vpath, &hash, &full);
        if let Ok(updated_meta) = fs::metadata(&full)
            && let Some((secs, nanos)) = file_mtime_parts(&updated_meta)
        {
            cp.local_file_cache.insert(
                rel.clone(),
                LocalFileStat { size: updated_meta.len(), mtime_secs: secs, mtime_nanos: nanos, hash: hash.clone() },
            );
        }
        let entry = Entry {
            hash,
            size,
            mtime,
            kind: "file".into(),
            extra: BTreeMap::new(),
        };
        files.insert(vpath, (entry, LocalPayload::Disk(full)));
    }
    cp.local_file_cache.retain(|rel, _| seen_cache_rels.contains(rel));

    Ok(ScannedLocal { files, md_by_hash, skipped_non_md, oversized })
}

// ---------- 完整双向同步 ----------

fn target_md_rel_path(cp: &Checkpoint, meta: &NoteMeta) -> String {
    let base_name = meta
        .filename
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            let s = s.strip_suffix(".md").unwrap_or(s);
            format!("{}.md", sanitize_filename(s))
        })
        .unwrap_or_else(|| {
            let t = meta.title.as_deref().unwrap_or("未命名笔记");
            format!("{}.md", sanitize_filename(t))
        });

    if meta.trashed == Some(true) {
        return format!("{TRASH_DIR}/{base_name}");
    }

    let dir = cp
        .folder_paths
        .get(&meta.folder_id)
        .cloned()
        .or_else(|| cp.folders.get(&meta.folder_id).map(resolve_folder_dir))
        .filter(|p| vault_path(p))
        .unwrap_or_default();

    if dir.is_empty() {
        base_name
    } else {
        format!("{dir}/{base_name}")
    }
}

fn relocate_remote_note(folder: &Path, cp: &mut Checkpoint, nid: &str) -> Result<bool, String> {
    let (Some(old_rel), Some(nmeta)) = (cp.note_paths.get(nid).cloned(), cp.note_metas.get(nid).cloned()) else {
        return Ok(false);
    };
    let desired = target_md_rel_path(cp, &nmeta);
    if desired == old_rel || !vault_path(&desired) {
        return Ok(false);
    }
    let old_path = checked_path(folder, &old_rel)?;
    if !old_path.is_file() {
        return Ok(false);
    }
    let case_only = old_rel.eq_ignore_ascii_case(&desired);
    let target_rel = if case_only {
        desired
    } else {
        let stem = desired.strip_suffix(".md").unwrap_or(&desired);
        let mut chosen = None;
        for cand in std::iter::once(desired.clone()).chain((2..).map(|n| format!("{stem} ({n}).md"))) {
            let occupied = cp.note_paths.iter().any(|(id, p)| id != nid && p.eq_ignore_ascii_case(&cand));
            if !occupied && !checked_path(folder, &cand)?.try_exists().map_err(|e| e.to_string())? {
                chosen = Some(cand);
                break;
            }
        }
        chosen.unwrap_or(desired)
    };
    let target_path = checked_path(folder, &target_rel)?;
    if let Some(parent) = target_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目标目录失败：{e}"))?;
    }
    if case_only {
        let tmp = old_path.with_extension(format!("md.rename-{}", uuid::Uuid::new_v4()));
        crate::vfs::rename(&old_path, &tmp).map_err(|e| format!("重命名笔记失败：{e}"))?;
        if let Err(e) = crate::vfs::rename(&tmp, &target_path) {
            let _ = crate::vfs::rename(&tmp, &old_path);
            return Err(format!("重命名笔记失败：{e}"));
        }
    } else {
        crate::vfs::rename(&old_path, &target_path).map_err(|e| format!("重命名笔记失败：{e}"))?;
    }
    cp.note_paths.insert(nid.to_owned(), target_rel.clone());
    if let Some(stat) = cp.local_file_cache.remove(&old_rel) {
        cp.local_file_cache.insert(target_rel, stat);
    }
    Ok(true)
}

fn download_note_path(folder: &Path, cp: &Checkpoint, id: &str) -> Result<String, String> {
    if let Some(rel) = cp.note_paths.get(id) { return Ok(rel.clone()) }
    let name = cp.note_metas.get(id).map(|m| target_md_rel_path(cp, m))
        .unwrap_or_else(|| format!("{}.md", sanitize_filename(id)));
    let stem = name.strip_suffix(".md").unwrap_or(&name);
    for rel in std::iter::once(name.clone()).chain((2..).map(|n| format!("{stem} ({n}).md"))) {
        if !cp.note_paths.values().any(|p| p.eq_ignore_ascii_case(&rel))
            && !checked_path(folder, &rel)?.try_exists().map_err(|e| e.to_string())? {
            return Ok(rel);
        }
    }
    unreachable!()
}

/// 轻量 ETag 检查：远端清单未变（HTTP 304）返回 `Ok(false)`，有变化或无缓存返回 `Ok(true)`。
pub fn remote_manifest_changed<S: ObjectStore>(folder: &Path, store: &S) -> Result<bool, String> {
    let cp = Checkpoint::load(folder, store.repository());
    let Some(ref etag) = cp.last_manifest_etag else {
        return Ok(true);
    };
    match store.get_if_changed(REMOTE_MANIFEST_KEY, Some(etag))? {
        GetResult::Unchanged => Ok(false),
        GetResult::Absent | GetResult::Found { .. } => Ok(true),
    }
}

/// 同步进度快照：供 UI 展示 `done / total`，`flushed` 为 true 时表示本批文件已落盘可刷新列表。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncProgress {
    pub done: usize,
    pub total: usize,
    pub flushed: bool,
}

const DOWNLOAD_WORKERS: usize = 8;
const DOWNLOAD_BATCH_SIZE: usize = 32;

/// 按 hash 去重并发下载远端对象（单文件失败隔离模式）：单个对象缺失或报错不会中止整批其余对象的下载。
fn fetch_blobs_best_effort<S: ObjectStore + ?Sized>(
    store: &S,
    key: &SyncKey,
    items: &[(String, Option<u64>)],
) -> HashMap<String, Result<Option<Vec<u8>>, String>> {
    let mut unique: Vec<(String, Option<u64>)> = Vec::new();
    let mut seen = HashSet::<&str>::new();
    for (hash, size) in items {
        if seen.insert(hash.as_str()) {
            unique.push((hash.clone(), *size));
        }
    }
    if unique.is_empty() {
        return HashMap::new();
    }
    #[cfg(target_family = "wasm")]
    {
        let mut out = HashMap::with_capacity(unique.len());
        for (hash, size) in unique {
            let res = load_remote_bytes(store, key, &hash, size);
            out.insert(hash, res);
        }
        return out;
    }
    #[cfg(not(target_family = "wasm"))]
    {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;
        if unique.len() == 1 {
            let (hash, size) = unique.pop().unwrap();
            let mut out = HashMap::with_capacity(1);
            out.insert(hash.clone(), load_remote_bytes(store, key, &hash, size));
            return out;
        }
        let next = AtomicUsize::new(0);
        let results: Mutex<HashMap<String, Result<Option<Vec<u8>>, String>>> = Mutex::new(HashMap::with_capacity(unique.len()));
        let workers = unique.len().min(store.concurrent_reqs().clamp(4, DOWNLOAD_WORKERS));
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    let Some((hash, size)) = unique.get(idx) else { break };
                    let res = load_remote_bytes(store, key, hash, *size);
                    results.lock().unwrap().insert(hash.clone(), res);
                });
            }
        });
        results.into_inner().unwrap()
    }
}

const TRANSIENT_STRIKES: u8 = 3;

fn missing_backoff_secs(strikes: u8) -> u64 {
    match strikes {
        0 | 1 => 60,
        2 => 5 * 60,
        3 => 15 * 60,
        _ => 60 * 60,
    }
}

/// 对象级永久/内容异常（缺失分块、哈希不匹配、密文损坏等）：可立即隔离该文件，不阻断其余文件下载。
fn is_object_corrupt_or_missing(err: &str) -> bool {
    err.contains("缺失")
        || err.contains("哈希校验失败")
        || err.contains("格式无效")
        || err.contains("版本无效")
        || err.contains("解密")
        || err.contains("NoSuchKey")
        || err.contains("404")
}

/// 按 hash 去重并发下载远端对象（wasm 上退化为串行）。任意对象出错时尽快中止其余并发拉取并返回错误。
fn fetch_blobs_parallel<S: ObjectStore + ?Sized>(
    store: &S,
    key: &SyncKey,
    items: &[(String, Option<u64>)],
) -> Result<HashMap<String, Option<Vec<u8>>>, String> {
    let mut unique: Vec<(String, Option<u64>)> = Vec::new();
    let mut seen = HashSet::<&str>::new();
    for (hash, size) in items {
        if seen.insert(hash.as_str()) {
            unique.push((hash.clone(), *size));
        }
    }
    if unique.is_empty() {
        return Ok(HashMap::new());
    }
    #[cfg(target_family = "wasm")]
    {
        let mut out = HashMap::with_capacity(unique.len());
        for (hash, size) in unique {
            let bytes = load_remote_bytes(store, key, &hash, size)?;
            out.insert(hash, bytes);
        }
        return Ok(out);
    }
    #[cfg(not(target_family = "wasm"))]
    {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Mutex;
        if unique.len() == 1 {
            let (hash, size) = unique.pop().unwrap();
            let mut out = HashMap::with_capacity(1);
            out.insert(hash.clone(), load_remote_bytes(store, key, &hash, size)?);
            return Ok(out);
        }
        let next = AtomicUsize::new(0);
        let failed = AtomicBool::new(false);
        let results: Mutex<HashMap<String, Option<Vec<u8>>>> = Mutex::new(HashMap::with_capacity(unique.len()));
        let first_err: Mutex<Option<String>> = Mutex::new(None);
        let workers = unique.len().min(store.concurrent_reqs().clamp(4, DOWNLOAD_WORKERS));
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    if failed.load(Ordering::Relaxed) { break }
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    let Some((hash, size)) = unique.get(idx) else { break };
                    match load_remote_bytes(store, key, hash, *size) {
                        Ok(bytes) => { results.lock().unwrap().insert(hash.clone(), bytes); }
                        Err(e) => {
                            failed.store(true, Ordering::Relaxed);
                            let mut slot = first_err.lock().unwrap();
                            if slot.is_none() { *slot = Some(e); }
                            break;
                        }
                    }
                });
            }
        });
        if let Some(e) = first_err.into_inner().unwrap() {
            return Err(e);
        }
        Ok(results.into_inner().unwrap())
    }
}

/// 批量/并发上传待发布对象（按 hash 去重；小对象聚合走 `put_batch` 减少授权往返，大文件流式逐个分片上传控制内存峰值）。
fn upload_blobs_parallel<S: ObjectStore + ?Sized>(
    store: &S,
    key: &SyncKey,
    items: &[(&Entry, &LocalPayload, bool)],
) -> Result<usize, String> {
    let mut unique: Vec<(&Entry, &LocalPayload, bool)> = Vec::new();
    let mut seen = HashSet::<&str>::new();
    for &(entry, payload, allow_chunk) in items {
        if seen.insert(entry.hash.as_str()) {
            unique.push((entry, payload, allow_chunk));
        }
    }
    if unique.is_empty() {
        return Ok(0);
    }
    let max_whole = store.max_whole_object_bytes();
    const BATCH_MAX_COUNT: usize = 64;
    const BATCH_MAX_BYTES: usize = 8 * 1024 * 1024;
    let mut whole_batch: Vec<(String, Vec<u8>)> = Vec::new();
    let mut whole_bytes = 0usize;
    let mut chunked_jobs: Vec<(&Entry, &LocalPayload)> = Vec::new();

    for (entry, payload, allow_chunk) in unique {
        if allow_chunk && entry.size as usize >= CHUNK_THRESHOLD {
            chunked_jobs.push((entry, payload));
            continue;
        }
        let bytes = payload.read_bytes()?;
        if matches!(payload, LocalPayload::Disk(_)) && sha256_hex(&bytes) != entry.hash {
            return Err("本地文件在同步过程中发生变化，请重试同步".into());
        }
        if allow_chunk && bytes.len() >= CHUNK_THRESHOLD {
            chunked_jobs.push((entry, payload));
            continue;
        }
        let encrypted = key.encrypt_object(&bytes)?;
        if max_whole.is_some_and(|limit| encrypted.len() > limit) {
            if allow_chunk {
                chunked_jobs.push((entry, payload));
                continue;
            }
            return Err("无法将加密对象分片至云存储大小限制".into());
        }
        whole_bytes += encrypted.len();
        whole_batch.push((format!("objects/{}", entry.hash), encrypted));
        if whole_batch.len() >= BATCH_MAX_COUNT || whole_bytes >= BATCH_MAX_BYTES {
            store.put_batch(std::mem::take(&mut whole_batch))?;
            whole_bytes = 0;
        }
    }
    if !whole_batch.is_empty() {
        store.put_batch(whole_batch)?;
    }
    for (entry, payload) in chunked_jobs {
        let bytes = payload.read_bytes()?;
        if matches!(payload, LocalPayload::Disk(_)) && sha256_hex(&bytes) != entry.hash {
            return Err("本地文件在同步过程中发生变化，请重试同步".into());
        }
        upload_remote_bytes(store, key, &entry.hash, &bytes, true)?;
    }
    Ok(items.len())
}

fn has_conflict_copy(folder: &Path, original_rel: &str) -> bool {
    let (dir_rel, _) = original_rel.rsplit_once('/').unwrap_or(("", original_rel));
    let dir_path = if dir_rel.is_empty() { folder.to_path_buf() } else { folder.join(dir_rel) };
    let Ok(entries) = fs::read_dir(&dir_path) else { return false };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if dir_rel.is_empty() { name } else { format!("{dir_rel}/{name}") };
        if parse_conflict_original(&rel).as_deref() == Some(original_rel) {
            return true;
        }
    }
    false
}

/// 清理云端长期不再被当前清单引用的孤儿对象（`objects/`、`recipes/`、`chunks/`），
/// 仅删除早于 `min_age_secs` 的对象，避免误删在途上传或其他设备的近期合并基线。
pub fn gc_orphan_objects<S: ObjectStore + ?Sized>(
    store: &S,
    key: &SyncKey,
    head: &Head,
    min_age_secs: u64,
    now_secs: u64,
) -> Result<usize, String> {
    let objects = store.list_prefix("objects/")?;
    let recipes = store.list_prefix("recipes/")?;
    let chunks = store.list_prefix("chunks/")?;
    if objects.is_empty() && recipes.is_empty() && chunks.is_empty() {
        return Ok(0);
    }
    let live_hashes: HashSet<&str> = head.files.values().map(|e| e.hash.as_str()).collect();
    let mut live_chunks: HashSet<String> = HashSet::new();
    for item in &recipes {
        if let Some(hash) = item.rel_path.strip_prefix("recipes/")
            && live_hashes.contains(hash)
        {
            let Some(cids) = recipe_chunk_ids(store, key, hash)? else {
                // 若活跃 recipe 读取异常，保守中止本次 GC，避免误删任何活跃分块
                return Err(format!("GC 读取活跃分块清单失败：{hash}"));
            };
            for cid in cids {
                live_chunks.insert(cid);
            }
        }
    }
    let is_expired = |ts: Option<u64>| ts.is_some_and(|t| now_secs.saturating_sub(t) >= min_age_secs);
    let mut stale: Vec<String> = Vec::new();
    for item in objects {
        if let Some(hash) = item.rel_path.strip_prefix("objects/")
            && !live_hashes.contains(hash)
            && is_expired(item.last_modified)
        {
            stale.push(item.rel_path);
        }
    }
    for item in recipes {
        if let Some(hash) = item.rel_path.strip_prefix("recipes/")
            && !live_hashes.contains(hash)
            && is_expired(item.last_modified)
        {
            stale.push(item.rel_path);
        }
    }
    for item in chunks {
        if let Some(cid) = item.rel_path.strip_prefix("chunks/")
            && !live_chunks.contains(cid)
            && is_expired(item.last_modified)
        {
            stale.push(item.rel_path);
        }
    }
    if stale.is_empty() {
        return Ok(0);
    }
    let count = stale.len();
    store.delete_batch(&stale)?;
    Ok(count)
}

/// 远端文件下载优先级：库格式标记最先，其次 Markdown / Quiet 文档让笔记最快可见，最后图片与附件/元数据。
fn download_priority(vpath: &str) -> u8 {
    if parse_note_id(vpath).is_some() { return 1 }
    let Some(rel) = parse_file_rel(vpath) else { return 3 };
    if rel == ".quiet/format.json" { return 0 }
    let lower = rel.to_lowercase();
    if [".xml", ".excalidraw", ".sqlite", ".markdown", ".mdown", ".mdx", ".txt"].iter().any(|e| lower.ends_with(e)) {
        return 1;
    }
    if rel.starts_with(".quiet/") { 2 } else { 3 }
}

/// 在给定本地文件夹与轻羽 `vault-v2/` 远端之间执行一次完整双向同步。
pub fn sync_folder<S: ObjectStore + ?Sized>(
    folder: &Path,
    store: &S,
    key: &SyncKey,
) -> Result<SyncReport, String> {
    sync_folder_with_progress(folder, store, key, |_| {})
}

/// 同 [`sync_folder`]，并在并发分批下载/落盘时回调 [`SyncProgress`]（供 UI 展示进度与实时刷新）。
pub fn sync_folder_with_progress<S: ObjectStore + ?Sized>(
    folder: &Path,
    store: &S,
    key: &SyncKey,
    on_progress: impl FnMut(SyncProgress),
) -> Result<SyncReport, String> {
    let own = crate::device::device().id;
    crate::journal::unrecorded(|| sync_folder_for_device_with_progress(folder, store, key, Some(own.as_str()), false, on_progress))
}

/// 同 [`sync_folder_with_progress`]，当 `retry_missing` 为 `true`（例如用户点「立即同步 / 立即重试」）时跳过退避冷却，立即重试所有此前下载失败的文件。
pub fn sync_folder_with_progress_and_retry<S: ObjectStore + ?Sized>(
    folder: &Path,
    store: &S,
    key: &SyncKey,
    retry_missing: bool,
    on_progress: impl FnMut(SyncProgress),
) -> Result<SyncReport, String> {
    let own = crate::device::device().id;
    crate::journal::unrecorded(|| sync_folder_for_device_with_progress(folder, store, key, Some(own.as_str()), retry_missing, on_progress))
}

#[cfg(test)]
fn sync_folder_for_device<S: ObjectStore + ?Sized>(
    folder: &Path,
    store: &S,
    key: &SyncKey,
    own_device_id: Option<&str>,
) -> Result<SyncReport, String> {
    sync_folder_for_device_with_progress(folder, store, key, own_device_id, false, |_| {})
}

fn sync_folder_for_device_with_progress<S: ObjectStore + ?Sized>(
    folder: &Path,
    store: &S,
    key: &SyncKey,
    own_device_id: Option<&str>,
    retry_missing: bool,
    mut on_progress: impl FnMut(SyncProgress),
) -> Result<SyncReport, String> {
    fs::create_dir_all(folder).map_err(|e| format!("无法访问同步文件夹：{e}"))?;
    let own_id = own_device_id.unwrap_or("");
    let trash_batch = now_ms() as u64;

    for attempt in 0..3 {
        let mut cp = Checkpoint::load(folder, store.repository());
        let cached_etag = if attempt == 0 && cp.baseline.is_some() {
            cp.last_manifest_etag.as_deref()
        } else {
            None
        };
        let (remote_head, remote_etag, manifest_unchanged) = match store.get_if_changed(REMOTE_MANIFEST_KEY, cached_etag)? {
            GetResult::Unchanged => (cp.baseline.clone(), cp.last_manifest_etag.clone(), true),
            GetResult::Absent => (None, None, false),
            GetResult::Found { body, etag } => {
                let plain = key.decrypt_blob(&body)?;
                let head: Head = serde_json::from_slice(&plain)
                    .map_err(|_| "远端同步清单格式无效".to_owned())?;
                if head.version > 3 {
                    return Err(format!("远端同步清单版本 {} 高于当前支持版本", head.version));
                }
                (Some(head), etag, false)
            }
        };
        // Two S3 buckets can share a prefix. A different vault has no common baseline.
        if cp.vault_id.as_ref().is_some_and(|id| remote_head.as_ref().is_none_or(|head| &head.vault_id != id)) {
            cp = Checkpoint::fresh(folder, store.repository());
        }
        let prev_cache = cp.local_file_cache.clone();
        let prev_unresolved = cp.unresolved_conflicts.clone();
        let prev_missing = cp.missing_downloads.clone();
        let init_pins = cp.pin_base.is_empty() && !cp.note_metas.is_empty();
        let now_s = (now_ms() / 1000.0) as u64;
        // An old checkpoint may already contain native pins, even on a 304 or after a partial pull.
        let mut remote_pins: HashMap<_, _> = cp.note_metas.iter()
            .filter(|(id, m)| m.pinned == Some(true) && cp.pin_base.get(*id).is_none_or(|b| *b == (false, 0)))
            .map(|(id, _)| (id.clone(), true)).collect();
        let scanned = scan_local(folder, &mut cp, remote_head.as_ref())?;
        let mut local_entries: BTreeMap<String, Entry> = scanned.files.iter().map(|(k, (e, _))| (k.clone(), e.clone())).collect();
        // 太大没传的文件按「没变」处理，免得把别的设备上的那份删掉
        for rel in &scanned.oversized {
            for vpath in [asset_path(rel), qy_file_path(rel), qy_meta_path(rel)] {
                if let Some(e) = cp.baseline.as_ref().and_then(|b| b.files.get(&vpath)) { local_entries.insert(vpath, e.clone()); }
            }
        }
        // 此前下载失败被隔离的文件：
        // - 远端已删或本机已有：直接忘记；
        // - 尚未到重试时间且远端 hash 未变：按「未变」处理，绝不误判为本机删除；
        // - 已到重试时间（或用户手动触发、或远端版本已更新）：从 compare_base 剔除，重新拉取。
        let mut missing_due: Vec<String> = Vec::new();
        let mut forget_missing: Vec<String> = Vec::new();
        for (vpath, m) in &cp.missing_downloads {
            let Some(rh_entry) = remote_head.as_ref().and_then(|rh| rh.files.get(vpath)) else {
                forget_missing.push(vpath.clone());
                continue;
            };
            if local_entries.contains_key(vpath) {
                forget_missing.push(vpath.clone());
                continue;
            }
            // 无论本轮是否重试，都保住缺失笔记对应的远端 meta/folder 条目，避免因本机缺少正文而误删云端元数据
            if let Some(nid) = parse_note_id(vpath) {
                let mp = meta_path(&nid);
                if let Some(me) = remote_head.as_ref().and_then(|rh| rh.files.get(&mp)) {
                    local_entries.entry(mp).or_insert_with(|| me.clone());
                }
                if let Some(fid) = cp.note_metas.get(&nid).map(|m| m.folder_id.clone()) {
                    let fp = folder_path(&fid);
                    if let Some(fe) = remote_head.as_ref().and_then(|rh| rh.files.get(&fp)) {
                        local_entries.entry(fp).or_insert_with(|| fe.clone());
                    }
                }
            }
            if retry_missing || now_s >= m.next_try_at || rh_entry.hash != m.hash {
                missing_due.push(vpath.clone());
            } else {
                local_entries.insert(vpath.clone(), rh_entry.clone());
            }
        }
        for vpath in forget_missing {
            cp.missing_downloads.remove(&vpath);
            cp.transient_strikes.remove(&vpath);
        }
        // 不认得的远端条目（例如新版本新增的前缀或轻羽 App 自用的路径）按「本机未改动」处理，原样留给清单，避免下次同步被误删
        if let Some(base) = cp.baseline.as_ref() {
            for (vpath, entry) in &base.files {
                if !is_managed_vpath(vpath) {
                    local_entries.entry(vpath.clone()).or_insert_with(|| entry.clone());
                }
            }
        }
        // 尚未解决的冲突副本：只要本机冲突副本还在且远端仍是当初那个冲突版本，
        // 就不把本机文件自动推上去覆盖远端；一旦用户解决冲突删除副本，立即恢复正常上传。
        let mut resolved_conflicts = Vec::new();
        for (vpath, conflict_rhash) in &cp.unresolved_conflicts {
            let local_rel = parse_note_id(vpath)
                .and_then(|nid| cp.note_paths.get(&nid).cloned())
                .or_else(|| parse_file_rel(vpath));
            let still_present = local_rel.as_deref().is_some_and(|rel| has_conflict_copy(folder, rel));
            if !still_present {
                resolved_conflicts.push(vpath.clone());
                continue;
            }
            if let Some(rh_entry) = remote_head.as_ref().and_then(|rh| rh.files.get(vpath))
                && rh_entry.hash == *conflict_rhash
            {
                local_entries.insert(vpath.clone(), rh_entry.clone());
            }
        }
        for vpath in resolved_conflicts {
            cp.unresolved_conflicts.remove(&vpath);
        }

        // 旧版客户端不认得 `qingyu/` 前缀，会把整个 `qingyu/`（含 `.quiet/format.json`）从远端清单里清掉；
        // 此外，`.quiet/format.json` 和本机独占写入的 `.quiet/meta/<本机设备 id>/`、`.quiet/comments/<本机设备 id>/`
        // 若被远端清单抹掉，也绝不跟着删除本机文件，而是重新写回清单。
        let format_vpath = qy_meta_path(".quiet/format.json");
        let is_protected_vpath = |vpath: &str| -> bool {
            vpath == format_vpath
                || parse_file_rel(vpath).is_some_and(|rel| is_own_meta(&rel, own_id))
        };
        let qingyu_stripped = remote_head.as_ref().is_some_and(|rh| {
            let base_had_qy = cp.baseline.as_ref().is_some_and(|b| b.files.keys().any(|k| k.starts_with("qingyu/")));
            let remote_has_qy = rh.files.keys().any(|k| k.starts_with("qingyu/"));
            base_had_qy && !remote_has_qy && (
                cp.baseline.as_ref().is_some_and(|b| b.files.contains_key(&format_vpath))
                    || rh.device_name.as_deref() == Some("Quiet.md")
            )
        });
        let protected_missing: Vec<String> = remote_head
            .as_ref()
            .map(|rh| {
                local_entries
                    .keys()
                    .filter(|vpath| is_protected_vpath(vpath) && !rh.files.contains_key(*vpath))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let compare_base = if qingyu_stripped || !protected_missing.is_empty() || !missing_due.is_empty() {
            cp.baseline.as_ref().map(|b| {
                let mut h = b.clone();
                if qingyu_stripped {
                    h.files.retain(|k, _| !k.starts_with("qingyu/"));
                }
                for vpath in &protected_missing {
                    h.files.remove(vpath);
                }
                for vpath in &missing_due {
                    h.files.remove(vpath);
                }
                h
            })
        } else {
            None
        };

        let diff = compare_files(compare_base.as_ref().or(cp.baseline.as_ref()), &local_entries, remote_head.as_ref());
        let mut report = SyncReport {
            skipped_non_md: scanned.skipped_non_md,
            missing_downloads: cp.missing_downloads.values().cloned().collect(),
            ..Default::default()
        };

        // 304 快路径：远端未变且本地无变更、无冲突，直接结束（仅按周期顺带检查 GC，无变化时不重写 checkpoint）
        if manifest_unchanged
            && remote_pins.is_empty()
            && diff.local_changes.is_empty()
            && diff.remote_changes.is_empty()
            && diff.conflicts.is_empty()
        {
            let mut cp_dirty = init_pins || cp.local_file_cache != prev_cache
                || cp.unresolved_conflicts != prev_unresolved
                || cp.missing_downloads != prev_missing;
            if let Some(ref rh) = remote_head {
                let now_s = (now_ms() / 1000.0) as u64;
                if cp.last_gc_at == 0
                    || (now_s.saturating_sub(cp.last_gc_at) >= GC_INTERVAL_SECS
                        && gc_orphan_objects(store, key, rh, GC_GRACE_SECS, now_s).is_ok())
                {
                    cp.last_gc_at = now_s;
                    cp_dirty = true;
                }
            }
            if cp_dirty {
                cp.save(folder)?;
            }
            report.missing_downloads = cp.missing_downloads.values().cloned().collect();
            return Ok(report);
        }

        // 异常元数据删除提示：只统计设备元数据分片/评论（排除 `.quiet/trash/` 清空回收站，
        // 以及整台设备连同 `device.json` 一起被「移除已停用的设备」清掉的正常操作）。
        // 远端删除的文件都会先移入 `.qingyu/sync-trash/`，这里只做提示、不拦截同步。
        if let Some(ref rh) = remote_head {
            let mut local_dev_meta_total = 0usize;
            let mut local_dev_has_marker = HashSet::<String>::new();
            for vpath in local_entries.keys().filter(|k| k.starts_with(QY_META)) {
                let Some(rel) = parse_file_rel(vpath) else { continue };
                let Some(dev) = meta_device_id(&rel) else { continue };
                local_dev_meta_total += 1;
                if rel == format!(".quiet/meta/{dev}/device.json") || rel == format!(".quiet/meta/{dev}.json") {
                    local_dev_has_marker.insert(dev.to_string());
                }
            }
            let mut remote_meta_devs = HashSet::<String>::new();
            for vpath in rh.files.keys().filter(|k| k.starts_with(QY_META)) {
                if let Some(rel) = parse_file_rel(vpath)
                    && rel.starts_with(".quiet/meta/")
                    && let Some(dev) = meta_device_id(&rel)
                {
                    remote_meta_devs.insert(dev.to_string());
                }
            }
            let anomalous_meta_deletes = diff
                .remote_changes
                .iter()
                .filter(|vpath| {
                    if !vpath.starts_with(QY_META)
                        || rh.files.contains_key(*vpath)
                        || !local_entries.contains_key(*vpath)
                        || is_protected_vpath(vpath)
                    {
                        return false;
                    }
                    let Some(rel) = parse_file_rel(vpath) else { return false };
                    let Some(dev) = meta_device_id(&rel) else { return false };
                    // 整个设备目录连同 device.json 一起消失：属于「移除已停用的设备」，不计入异常
                    let retired = local_dev_has_marker.contains(dev) && !remote_meta_devs.contains(dev);
                    !retired
                })
                .count();
            if anomalous_meta_deletes >= META_DELETE_WARN_MIN && anomalous_meta_deletes * 2 >= local_dev_meta_total {
                report.warning = Some(format!(
                    "本次同步移除了 {anomalous_meta_deletes}/{local_dev_meta_total} 个元数据分片（已备份到 {SYNC_TRASH_DIR}/），请检查其他设备是否为最新版"
                ));
            }
        }

        let mut next_files: BTreeMap<String, Entry> = remote_head
            .as_ref()
            .map(|h| h.files.clone())
            .unwrap_or_default();
        let mut to_upload: BTreeMap<String, (Entry, LocalPayload, bool)> = BTreeMap::new();
        // 先收集待写入磁盘的冲突合并/副本与待删除列表，等 CAS 发布成功（或无需发布）后再统一提交，避免 CAS 重试看到半成品状态
        let mut pending_writes: Vec<(String, Vec<u8>, Option<(f64, Option<f64>)>)> = Vec::new();
        let mut remote_delete_vpaths: Vec<String> = Vec::new();
        let mut remote_removed_folders: Vec<(String, String)> = Vec::new();
        let mut remote_removed_metas: Vec<(String, String)> = Vec::new();
        let mut gone_dirs: Vec<String> = Vec::new();
        let mut pending_empty_dirs: Vec<String> = Vec::new();
        let mut new_unresolved_conflicts: Vec<(String, String)> = Vec::new();
        let mut stale_conflict_copies: Vec<(String, String)> = Vec::new();

        let flush_write = |rel: &str, bytes: &[u8], times: Option<(f64, Option<f64>)>| -> Result<bool, String> {
            let note = vault_path(rel) && rel.to_ascii_lowercase().ends_with(".md");
            if !(note || quiet_file(rel) || meta_file(rel)) {
                return Err("轻羽同步文件路径无效".into());
            }
            let path = checked_path(folder, rel)?;
            let wrote = write_if_changed(&path, bytes)?;
            if let Some((modified, created)) = times
                && (wrote || (file_mtime_ms(&path) - modified).abs() > 2000.0)
            {
                keep_times(&path, modified, created);
            }
            Ok(wrote)
        };

        if let Some(ref rh) = remote_head {
            // 预统计需要并发拉取的文件夹元数据、笔记元数据及文件，统一汇报进度并按优先级分批落盘
            let mut folder_jobs: Vec<(String, String, String, u64)> = Vec::new();
            for (vpath, entry) in &rh.files {
                let Some(fid) = parse_folder_id(vpath) else { continue };
                let cached = cp.folders.contains_key(&fid) && cp.remote_meta_hashes.get(vpath) == Some(&entry.hash);
                if !cached && (diff.remote_changes.contains(vpath) || !cp.folders.contains_key(&fid)) {
                    folder_jobs.push((vpath.clone(), fid, entry.hash.clone(), entry.size));
                }
            }
            let mut meta_jobs: Vec<(String, String, String, u64)> = Vec::new();
            for (vpath, entry) in &rh.files {
                let Some(nid) = parse_meta_id(vpath) else { continue };
                // A resumed batch may already have the metadata but not the note itself.
                let cached = cp.remote_meta_hashes.get(vpath) == Some(&entry.hash)
                    && local_entries.get(vpath).is_none_or(|e| e.hash == entry.hash) && cp.note_metas.contains_key(&nid);
                if cached && (diff.remote_changes.contains(vpath) || diff.converged.contains(vpath)) && let Some(pin) = cp.note_metas[&nid].pinned {
                    remote_pins.insert(nid.clone(), pin);
                }
                if !cached && (diff.remote_changes.contains(vpath) || !cp.note_metas.contains_key(&nid)) {
                    meta_jobs.push((vpath.clone(), nid, entry.hash.clone(), entry.size));
                }
            }
            enum RemoteDownload {
                Note { vpath: String, nid: String, hash: String, size: u64, mtime: f64 },
                File { vpath: String, rel: String, hash: String, size: u64, mtime: f64 },
            }
            let mut file_jobs: Vec<(u8, RemoteDownload)> = Vec::new();
            for vpath in &diff.remote_changes {
                if let Some(nid) = parse_note_id(vpath) {
                    if let Some(entry) = rh.files.get(vpath) {
                        // 若本地已有内容哈希完全一致的同文件（例如首次对接已有轻羽目录），直接复用映射不重复落盘
                        if !cp.note_paths.contains_key(&nid)
                            && let Some(existing_rel) = scanned.md_by_hash.get(&entry.hash)
                        {
                            cp.note_paths.insert(nid, existing_rel.clone());
                            cp.missing_downloads.remove(vpath);
                            continue;
                        }
                        file_jobs.push((download_priority(vpath), RemoteDownload::Note {
                            vpath: vpath.clone(),
                            nid,
                            hash: entry.hash.clone(),
                            size: entry.size,
                            mtime: entry.mtime,
                        }));
                    } else {
                        remote_delete_vpaths.push(vpath.clone());
                    }
                } else if let Some(asset_rel) = parse_file_rel(vpath) {
                    if let Some(entry) = rh.files.get(vpath) {
                        file_jobs.push((download_priority(vpath), RemoteDownload::File {
                            vpath: vpath.clone(),
                            rel: asset_rel,
                            hash: entry.hash.clone(),
                            size: entry.size,
                            mtime: entry.mtime,
                        }));
                    } else if !is_protected_vpath(vpath) {
                        remote_delete_vpaths.push(vpath.clone());
                    }
                }
            }
            file_jobs.sort_by_key(|(prio, _)| *prio);

            let total_work = folder_jobs.len() + meta_jobs.len() + file_jobs.len();
            let mut done_work = 0usize;
            if total_work > 0 {
                on_progress(SyncProgress { done: 0, total: total_work, flushed: false });
            }

            // 1. 并发拉取缺失或变化的文件夹元数据（缺失对象必须报错，绝不静默推进基线）
            if !folder_jobs.is_empty() {
                let reqs: Vec<(String, Option<u64>)> = folder_jobs.iter().map(|(_, _, h, s)| (h.clone(), Some(*s))).collect();
                let blobs = fetch_blobs_parallel(store, key, &reqs)?;
                for (vpath, fid, hash, _) in &folder_jobs {
                    let bytes = blobs
                        .get(hash)
                        .and_then(|o| o.as_ref())
                        .ok_or_else(|| format!("云端缺少文件夹元数据对象：{hash}"))?;
                    let fmeta = serde_json::from_slice::<FolderMeta>(bytes)
                        .map_err(|_| format!("远端文件夹元数据格式无效：{vpath}"))?;
                    let dir_rel = resolve_folder_dir(&fmeta);
                    cp.folder_paths.insert(fid.clone(), dir_rel);
                    cp.folders.insert(fid.clone(), fmeta);
                    cp.remote_meta_hashes.insert(vpath.clone(), hash.clone());
                }
                done_work += folder_jobs.len();
                on_progress(SyncProgress { done: done_work, total: total_work, flushed: false });
            }
            for vpath in &diff.remote_changes {
                if let Some(fid) = parse_folder_id(vpath) && !rh.files.contains_key(vpath) {
                    remote_removed_folders.push((vpath.clone(), fid));
                }
            }
            // 只为远端仍存在且未被本机删除的文件夹补齐纯空目录
            for (fid, dir_rel) in &cp.folder_paths {
                let fp = folder_path(fid);
                if !dir_rel.is_empty()
                    && rh.files.contains_key(&fp)
                    && !diff.local_changes.contains(&fp)
                    && !pending_empty_dirs.contains(dir_rel)
                {
                    pending_empty_dirs.push(dir_rel.clone());
                }
            }

            // 2. 并发拉取缺失或变化的笔记元数据，并立即落盘 checkpoint 以便断网续传不再重拉
            if !meta_jobs.is_empty() {
                let reqs: Vec<(String, Option<u64>)> = meta_jobs.iter().map(|(_, _, h, s)| (h.clone(), Some(*s))).collect();
                let blobs = fetch_blobs_parallel(store, key, &reqs)?;
                let mut relocated = false;
                for (vpath, nid, hash, _) in &meta_jobs {
                    let bytes = blobs
                        .get(hash)
                        .and_then(|o| o.as_ref())
                        .ok_or_else(|| format!("云端缺少笔记元数据对象：{hash}"))?;
                    let nmeta = serde_json::from_slice::<NoteMeta>(bytes)
                        .map_err(|_| format!("远端笔记元数据格式无效：{vpath}"))?;
                    if let Some(pin) = nmeta.pinned { remote_pins.insert(nid.clone(), pin); }
                    cp.note_metas.insert(nid.clone(), nmeta);
                    cp.remote_meta_hashes.insert(vpath.clone(), hash.clone());
                    if diff.remote_changes.contains(vpath) && relocate_remote_note(folder, &mut cp, nid)? {
                        report.downloaded += 1;
                        relocated = true;
                    }
                }
                done_work += meta_jobs.len();
                on_progress(SyncProgress { done: done_work, total: total_work, flushed: relocated });
            }
            for vpath in &diff.remote_changes {
                if let Some(nid) = parse_meta_id(vpath) && !rh.files.contains_key(vpath) {
                    remote_removed_metas.push((vpath.clone(), nid));
                }
            }
            if !folder_jobs.is_empty() || !meta_jobs.is_empty() {
                cp.save(folder)?;
            }

            // 3. 分批并发下载纯远端新增/更新的笔记与附件并实时落盘 + 保存断点（单文件缺失/损坏时隔离重试，不阻断其余文件）
            for batch in file_jobs.chunks(DOWNLOAD_BATCH_SIZE) {
                let reqs: Vec<(String, Option<u64>)> = batch
                    .iter()
                    .map(|(_, job)| match job {
                        RemoteDownload::Note { hash, size, .. } | RemoteDownload::File { hash, size, .. } => (hash.clone(), Some(*size)),
                    })
                    .collect();
                let blobs = fetch_blobs_best_effort(store, key, &reqs);
                // 识别瞬时错误（断网/5xx/超时）：批量出现多个瞬时错误视为整体网络中断，立刻中止本轮而不误隔离；
                // 只有单个文件连续 TRANSIENT_STRIKES 轮停在同一瞬时错误上，或对象明确 404/损坏，才隔离它并继续同步其余文件。
                let mut transient_jobs: Vec<(&str, &str, &str)> = Vec::new();
                for (_, job) in batch {
                    let (vpath, hash) = match job {
                        RemoteDownload::Note { vpath, hash, .. } | RemoteDownload::File { vpath, hash, .. } => (vpath.as_str(), hash.as_str()),
                    };
                    if let Some(Err(e)) = blobs.get(hash) && !is_object_corrupt_or_missing(e) {
                        transient_jobs.push((vpath, hash, e.as_str()));
                    }
                }
                if transient_jobs.len() > 1 {
                    return Err(transient_jobs[0].2.to_string());
                }
                if let Some(&(vpath, hash, err)) = transient_jobs.first() {
                    let strikes = cp
                        .transient_strikes
                        .get(vpath)
                        .filter(|(h, _)| h == hash)
                        .map_or(1, |(_, n)| n.saturating_add(1));
                    if strikes < TRANSIENT_STRIKES {
                        cp.transient_strikes.insert(vpath.to_string(), (hash.to_string(), strikes));
                        let _ = cp.save(folder);
                        return Err(err.to_string());
                    }
                    cp.transient_strikes.remove(vpath);
                }
                let mut wrote_in_batch = 0usize;
                let mut missing_changed = false;
                let record_missing = |cp: &mut Checkpoint, vpath: &str, label: String, hash: &str, reason: String| {
                    let strikes = cp
                        .missing_downloads
                        .get(vpath)
                        .filter(|m| m.hash == hash)
                        .map_or(1, |m| m.strikes.saturating_add(1));
                    let next_try_at = now_s.saturating_add(missing_backoff_secs(strikes));
                    cp.missing_downloads.insert(
                        vpath.to_string(),
                        MissingDownload {
                            vpath: vpath.to_string(),
                            label,
                            hash: hash.to_string(),
                            reason,
                            strikes,
                            next_try_at,
                        },
                    );
                };
                for (_, job) in batch {
                    match job {
                        RemoteDownload::Note { vpath, nid, hash, mtime, .. } => {
                            let fetched = blobs.get(hash);
                            let Some(Ok(Some(bytes))) = fetched else {
                                let label = download_note_path(folder, &cp, nid).unwrap_or_else(|_| nid.clone());
                                let reason = match fetched {
                                    Some(Err(e)) => e.clone(),
                                    _ => format!("云端缺少笔记对象：{hash}"),
                                };
                                record_missing(&mut cp, vpath, label, hash, reason);
                                missing_changed = true;
                                continue;
                            };
                            let target_rel = download_note_path(folder, &cp, nid)?;
                            let created = cp.note_metas.get(nid).map(|m| m.created_at);
                            if flush_write(&target_rel, bytes, Some((*mtime, created)))? {
                                report.downloaded += 1;
                                wrote_in_batch += 1;
                            }
                            cp.note_paths.insert(nid.clone(), target_rel);
                            cp.transient_strikes.remove(vpath);
                            if cp.missing_downloads.remove(vpath).is_some() {
                                missing_changed = true;
                            }
                        }
                        RemoteDownload::File { vpath, rel, hash, mtime, .. } => {
                            let fetched = blobs.get(hash);
                            let Some(Ok(Some(bytes))) = fetched else {
                                let reason = match fetched {
                                    Some(Err(e)) => e.clone(),
                                    _ => format!("云端缺少文件对象：{hash}"),
                                };
                                record_missing(&mut cp, vpath, rel.clone(), hash, reason);
                                missing_changed = true;
                                continue;
                            };
                            if flush_write(rel, bytes, Some((*mtime, None)))? {
                                report.downloaded += 1;
                                wrote_in_batch += 1;
                            }
                            cp.transient_strikes.remove(vpath);
                            if cp.missing_downloads.remove(vpath).is_some() {
                                missing_changed = true;
                            }
                        }
                    }
                }
                if wrote_in_batch > 0 || missing_changed {
                    cp.save(folder)?;
                }
                done_work += batch.len();
                on_progress(SyncProgress { done: done_work, total: total_work, flushed: wrote_in_batch > 0 });
            }
        }

        // 4. 处理本地变化（准备上传或从远端清单移除）
        let mut local_removed_folders: Vec<(String, String)> = Vec::new();
        let mut local_removed_metas: Vec<(String, String)> = Vec::new();
        for vpath in &diff.local_changes {
            if let Some((entry, payload)) = scanned.files.get(vpath) {
                let allow_chunk = chunked(vpath);
                to_upload.insert(vpath.clone(), (entry.clone(), payload.clone(), allow_chunk));
                next_files.insert(vpath.clone(), entry.clone());
            } else if is_managed_vpath(vpath) {
                next_files.remove(vpath);
                if let Some(fid) = parse_folder_id(vpath) {
                    local_removed_folders.push((vpath.clone(), fid));
                } else if let Some(nid) = parse_meta_id(vpath) {
                    local_removed_metas.push((vpath.clone(), nid));
                }
            }
        }

        // 5. 处理双向冲突
        let mut meta_conflicts = Vec::new();
        for conflict in &diff.conflicts {
            let vpath = &conflict.path;
            if parse_meta_id(vpath).is_some() || parse_folder_id(vpath).is_some() {
                meta_conflicts.push(conflict);
                continue;
            }
            if let Some(nid) = parse_note_id(vpath) {
                let local_bytes = match scanned.files.get(vpath) {
                    Some((_, payload)) => Some(payload.read_bytes()?),
                    None => None,
                };
                let remote_bytes = match &conflict.remote_hash {
                    Some(h) => Some(
                        load_remote_bytes(store, key, h, None)?
                            .ok_or_else(|| format!("云端缺少冲突笔记对象：{h}"))?,
                    ),
                    None => None,
                };
                let base_text = match &conflict.baseline_hash {
                    Some(h) => load_remote_text(store, key, h)?,
                    None => None,
                };
                match (local_bytes, remote_bytes) {
                    (Some(lb), Some(rb)) => {
                        let ltxt = String::from_utf8_lossy(&lb);
                        let rtxt = String::from_utf8_lossy(&rb);
                        if let Some(merged) = base_text
                            .as_deref()
                            .and_then(|b| three_way_merge(b, &ltxt, &rtxt))
                        {
                            let mbytes = merged.into_bytes();
                            if let Some(rel) = cp.note_paths.get(&nid) {
                                pending_writes.push((rel.clone(), mbytes.clone(), None));
                            }
                            let entry = Entry {
                                hash: sha256_hex(&mbytes),
                                size: mbytes.len() as u64,
                                mtime: now_ms(),
                                kind: "file".into(),
                                extra: BTreeMap::new(),
                            };
                            to_upload.insert(vpath.clone(), (entry.clone(), LocalPayload::Memory(mbytes), true));
                            next_files.insert(vpath.clone(), entry);
                        } else {
                            let rel = download_note_path(folder, &cp, &nid)?;
                            let rhash = conflict.remote_hash.clone().unwrap_or_else(|| sha256_hex(&rb));
                            let conflict_rel = conflict_copy_rel(&rel, &rhash);
                            if let Some(old_rhash) = cp.unresolved_conflicts.get(vpath)
                                && old_rhash != &rhash
                            {
                                let old_rel = conflict_copy_rel(&rel, old_rhash);
                                if old_rel != conflict_rel {
                                    stale_conflict_copies.push((old_rel, old_rhash.clone()));
                                }
                            }
                            pending_writes.push((conflict_rel, rb, None));
                            new_unresolved_conflicts.push((vpath.clone(), rhash));
                            report.conflicts += 1;
                        }
                    }
                    (Some(lb), None) => {
                        let entry = Entry {
                            hash: sha256_hex(&lb),
                            size: lb.len() as u64,
                            mtime: scanned.files.get(vpath).map_or_else(now_ms, |(e, _)| e.mtime),
                            kind: "file".into(),
                            extra: BTreeMap::new(),
                        };
                        to_upload.insert(vpath.clone(), (entry.clone(), LocalPayload::Memory(lb), true));
                        next_files.insert(vpath.clone(), entry);
                    }
                    (None, Some(rb)) => {
                        let rel = download_note_path(folder, &cp, &nid)?;
                        let mtime = remote_head.as_ref().and_then(|h| h.files.get(vpath)).map(|e| e.mtime);
                        let created = cp.note_metas.get(&nid).map(|m| m.created_at);
                        cp.note_paths.insert(nid, rel.clone());
                        pending_writes.push((rel, rb, mtime.map(|m| (m, created))));
                    }
                    (None, None) => {}
                }
            } else if let Some(asset_rel) = parse_file_rel(vpath) {
                if let Some(h) = &conflict.remote_hash {
                    let rb = load_remote_bytes(store, key, h, None)?
                        .ok_or_else(|| format!("云端缺少冲突文件对象：{h}"))?;
                    // 元数据每台设备只写自己那份，两边都改了多半是同一台设备的旧副本：以本机为准。
                    // `format.json` 以远端为准，各设备的库 id 才能一致。
                    if vpath.starts_with(QY_META) {
                        match scanned.files.get(vpath) {
                            Some((entry, payload)) if asset_rel != ".quiet/format.json" => {
                                to_upload.insert(vpath.clone(), (entry.clone(), payload.clone(), true));
                                next_files.insert(vpath.clone(), entry.clone());
                            }
                            _ => pending_writes.push((asset_rel, rb, remote_head.as_ref().and_then(|h| h.files.get(vpath)).map(|e| (e.mtime, None)))),
                        }
                        continue;
                    }
                    // Quiet 文档两边都改了：先按块三路合并，合不上再留冲突副本
                    let kind = crate::merge_file::Kind::of_name(&asset_rel);
                    if kind == crate::merge_file::Kind::Xml
                        && let Some((_, payload)) = scanned.files.get(vpath)
                        && let lb = payload.read_bytes()?
                        && let Some(base) = match &conflict.baseline_hash { Some(b) => load_remote_bytes(store, key, b, None)?, None => None }
                        && let crate::merge_file::FileMerge::Clean(merged) = crate::merge_file::merge_file(Some(&base), &lb, &rb, kind)
                    {
                        let entry = Entry { hash: sha256_hex(&merged), size: merged.len() as u64, mtime: now_ms(), kind: "file".into(), extra: BTreeMap::new() };
                        pending_writes.push((asset_rel, merged.clone(), None));
                        to_upload.insert(vpath.clone(), (entry.clone(), LocalPayload::Memory(merged), true));
                        next_files.insert(vpath.clone(), entry);
                        continue;
                    }
                    let copy = conflict_copy_rel(&asset_rel, h);
                    if let Some(old_rhash) = cp.unresolved_conflicts.get(vpath)
                        && old_rhash != h
                    {
                        let old_rel = conflict_copy_rel(&asset_rel, old_rhash);
                        if old_rel != copy {
                            stale_conflict_copies.push((old_rel, old_rhash.clone()));
                        }
                    }
                    pending_writes.push((copy, rb, None));
                    new_unresolved_conflicts.push((vpath.clone(), h.clone()));
                    report.conflicts += 1;
                } else if let Some((entry, payload)) = scanned.files.get(vpath) {
                    // 远端删除但本机刚改过：保留本机修改并重新上传，和 Markdown 笔记的冲突策略一致
                    to_upload.insert(vpath.clone(), (entry.clone(), payload.clone(), chunked(vpath)));
                    next_files.insert(vpath.clone(), entry.clone());
                }
            }
        }

        // 笔记、文件夹的元数据两边都改了（例如这边改名、那边挪文件夹或置顶）：按字段合并后传上去，
        // 本机缓存也换成合并结果。不合并的话这轮按云端算，下一轮又把本机旧版推回去，总有一边的改动丢掉。
        let mut relocate_after = Vec::new();
        for conflict in meta_conflicts {
            let vpath = &conflict.path;
            let local = scanned.files.get(vpath).map(|(_, p)| p.read_bytes()).transpose()?;
            let remote = match &conflict.remote_hash {
                Some(h) => Some(load_remote_bytes(store, key, h, None)?.ok_or_else(|| format!("云端缺少元数据对象：{h}"))?),
                None => None,
            };
            // 基线对象可能已被清理，取不到就按没有基线合并
            let base = conflict.baseline_hash.as_ref().and_then(|h| load_remote_bytes(store, key, h, None).ok().flatten());
            let merged = match (&local, &remote) {
                (Some(l), Some(r)) => merge_meta_json(base.as_deref(), l, r).unwrap_or_else(|| r.clone()),
                (Some(l), None) => l.clone(),
                (None, Some(r)) => r.clone(),
                (None, None) => continue,
            };
            let bytes = if let Some(nid) = parse_meta_id(vpath) {
                // 笔记本身这轮删掉了，元数据跟着走，不留孤儿
                if !next_files.contains_key(&note_path(&nid)) {
                    next_files.remove(vpath);
                    continue;
                }
                let Ok(meta) = serde_json::from_slice::<NoteMeta>(&merged) else { continue };
                if let Some(pin) = meta.pinned { remote_pins.insert(nid.clone(), pin); }
                let bytes = serde_json::to_vec(&meta).map_err(|e| e.to_string())?;
                cp.note_metas.insert(nid.clone(), meta);
                relocate_after.push(nid);
                bytes
            } else if let Some(fid) = parse_folder_id(vpath) {
                let Ok(fmeta) = serde_json::from_slice::<FolderMeta>(&merged) else { continue };
                let bytes = serde_json::to_vec(&fmeta).map_err(|e| e.to_string())?;
                cp.folders.insert(fid, fmeta);
                bytes
            } else {
                continue;
            };
            let hash = sha256_hex(&bytes);
            cp.remote_meta_hashes.insert(vpath.clone(), hash.clone());
            if conflict.remote_hash.as_deref() != Some(hash.as_str()) {
                let entry = Entry { hash, size: bytes.len() as u64, mtime: now_ms(), kind: "file".into(), extra: BTreeMap::new() };
                to_upload.insert(vpath.clone(), (entry.clone(), LocalPayload::Memory(bytes), false));
                next_files.insert(vpath.clone(), entry);
            }
        }

        // 6. 先发布新清单（CAS 成功后再提交本地合并/删除，避免 CAS 冲突重试时破坏本地状态）
        let needs_publish = !to_upload.is_empty()
            || remote_head.as_ref().is_none_or(|rh| rh.files != next_files);

        let final_head = if needs_publish {
            let upload_items: Vec<(&Entry, &LocalPayload, bool)> = to_upload.values().map(|(e, p, c)| (e, p, *c)).collect();
            report.uploaded += upload_blobs_parallel(store, key, &upload_items)?;
            let vault_id = remote_head
                .as_ref()
                .map(|h| h.vault_id.clone())
                .or_else(|| cp.vault_id.clone())
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let new_head = Head {
                version: 3,
                vault_id: vault_id.clone(),
                snapshot_id: uuid::Uuid::new_v4().to_string(),
                parent_snapshot_id: remote_head.as_ref().map(|h| h.snapshot_id.clone()),
                device_id: cp.device_id.clone(),
                device_name: Some("QingYu".into()),
                created_at: now_ms(),
                files: next_files,
                folders: None,
                reset_generations: remote_head.as_ref().and_then(|h| h.reset_generations.clone()),
                authors: remote_head.as_ref().and_then(|h| h.authors.clone()),
            };
            let new_etag = match publish_manifest_etag(store, key, &new_head, remote_etag.as_deref())? {
                PutOutcome::Conflict => {
                    if attempt < 2 {
                        continue;
                    }
                    return Err("云端清单同时被其他设备更新，请稍后重试同步".into());
                }
                PutOutcome::Stored { etag } => etag,
            };
            report.published = true;
            cp.vault_id = Some(vault_id);
            cp.baseline = Some(new_head.clone());
            // 直接复用 PUT 响应的 ETag，免去再次全量下载解密 manifest；若服务端未返回则回退读取
            cp.last_manifest_etag = match new_etag {
                Some(tag) => Some(tag),
                None => read_manifest(store, key).ok().flatten().and_then(|(_, tag)| tag),
            };
            Some(new_head)
        } else if let Some(rh) = remote_head {
            cp.vault_id = Some(rh.vault_id.clone());
            cp.baseline = Some(rh.clone());
            cp.last_manifest_etag = remote_etag;
            Some(rh)
        } else {
            None
        };

        // 7. 清单已定稿：提交本地冲突合并/副本、远端删除（移入 sync-trash）与目录增删
        for (vpath, fid) in remote_removed_folders {
            cp.folders.remove(&fid);
            cp.remote_meta_hashes.remove(&vpath);
            if let Some(dir) = cp.folder_paths.remove(&fid) {
                gone_dirs.push(dir);
            }
        }
        for (vpath, nid) in remote_removed_metas {
            cp.note_metas.remove(&nid);
            cp.remote_meta_hashes.remove(&vpath);
        }
        for (vpath, fid) in local_removed_folders {
            cp.folders.remove(&fid);
            cp.folder_paths.remove(&fid);
            cp.remote_meta_hashes.remove(&vpath);
        }
        for (vpath, nid) in local_removed_metas {
            cp.note_metas.remove(&nid);
            cp.remote_meta_hashes.remove(&vpath);
        }
        // 合并后的元数据可能换了文件名或文件夹，本机文件跟着挪过去
        for nid in &relocate_after {
            if relocate_remote_note(folder, &mut cp, nid)? { report.downloaded += 1; }
        }
        for (vpath, rhash) in new_unresolved_conflicts {
            cp.unresolved_conflicts.insert(vpath, rhash);
        }
        for vpath in &remote_delete_vpaths {
            if let Some(nid) = parse_note_id(vpath) {
                if let Some(old_rel) = cp.note_paths.remove(&nid)
                    && vault_path(&old_rel) && old_rel.to_ascii_lowercase().ends_with(".md")
                {
                    report.deleted_local += usize::from(trash_if_present(folder, &old_rel, trash_batch)?);
                }
            } else if let Some(asset_rel) = parse_file_rel(vpath) {
                report.deleted_local += usize::from(trash_if_present(folder, &asset_rel, trash_batch)?);
            }
        }
        if report.deleted_local > 0 {
            prune_sync_trash(&folder.join(SYNC_TRASH_DIR), trash_batch);
        }
        for (rel, bytes, times) in pending_writes {
            if flush_write(&rel, &bytes, times)? {
                report.downloaded += 1;
            }
        }
        // 未解决冲突期间远端再次更新：新冲突副本已落盘，清理上一份未被用户手动修改过的旧冲突副本，
        // 避免另一端每次自动保存都在本机堆积出大量同名冲突文件。
        for (old_rel, old_rhash) in stale_conflict_copies {
            if let Ok(path) = checked_path(folder, &old_rel)
                && fs::read(&path).is_ok_and(|bytes| sha256_hex(&bytes) == old_rhash)
            {
                let _ = fs::remove_file(&path);
            }
        }
        for dir_rel in &pending_empty_dirs {
            if !dir_rel.is_empty() && vault_path(dir_rel) {
                let target = checked_path(folder, dir_rel)?;
                if !target.is_dir() {
                    fs::create_dir_all(target).map_err(|e| e.to_string())?;
                    report.downloaded += 1;
                }
            }
        }
        // 不删的话下次扫描会把空目录当成新文件夹，换个 id 又传回去
        gone_dirs.retain(|d| !d.is_empty() && d != TRASH_DIR && vault_path(d) && !cp.folder_paths.values().any(|p| p == d));
        gone_dirs.sort_by_key(|d| std::cmp::Reverse(d.matches('/').count()));
        for dir in &gone_dirs {
            report.deleted_local += usize::from(remove_empty_dir(&checked_path(folder, dir)?));
        }

        let updates: Vec<_> = remote_pins.into_iter().filter_map(|(id, pin)| {
            let (was, stamp) = cp.pin_base.get(&id).copied().unwrap_or_default();
            if was == pin { return None }
            let rel = cp.note_paths.get(&id)?;
            (vault_path(rel) && checked_path(folder, rel).is_ok()).then(|| (rel.clone(), pin, stamp))
        }).collect();
        if !updates.is_empty() {
            checked_path(folder, &format!(".quiet/meta/{}", crate::device::device().id))?;
            report.downloaded += crate::store::import_pins(folder, &updates).map_err(|e| e.to_string())?;
        }
        let pins = crate::store::note_pins(folder);
        cp.pin_base = cp.note_paths.iter().filter_map(|(id, path)| {
            let pin = cp.note_metas.get(id)?.pinned.unwrap_or(false);
            Some((id.clone(), (pin, pins.get(path).map_or(0, |p| p.2))))
        }).collect();

        // 8. 按周期执行保守云端孤儿对象 GC（首次仅初始化时间戳；此后每 24h 清理超过 7 天且不在当前清单的对象）
        if let Some(ref head) = final_head {
            let now_s = (now_ms() / 1000.0) as u64;
            if cp.last_gc_at == 0
                || (now_s.saturating_sub(cp.last_gc_at) >= GC_INTERVAL_SECS
                    && gc_orphan_objects(store, key, head, GC_GRACE_SECS, now_s).is_ok())
            {
                cp.last_gc_at = now_s;
            }
        }

        cp.save(folder)?;
        report.missing_downloads = cp.missing_downloads.values().cloned().collect();
        return Ok(report);
    }

    Err("同步重试次数已达上限".into())
}

/// 按字段三路合并两份元数据 JSON：只有一边改的字段取那一边；两边都改了，有基线时取本机，
/// 没有基线（首次对接）时取云端。任一份不是 JSON 对象就返回 `None`。
fn merge_meta_json(base: Option<&[u8]>, local: &[u8], remote: &[u8]) -> Option<Vec<u8>> {
    use serde_json::{Map, Value};
    let object = |bytes: &[u8]| serde_json::from_slice::<Map<String, Value>>(bytes).ok();
    let (l, r) = (object(local)?, object(remote)?);
    let b = base.and_then(object);
    let mut out = r.clone();
    let keys: std::collections::BTreeSet<&String> = l.keys().chain(r.keys()).collect();
    for k in keys {
        let (lv, rv) = (l.get(k), r.get(k));
        if lv == rv { continue }
        let take_local = match &b {
            Some(b) => lv != b.get(k),
            None => rv.is_none(),
        };
        if take_local {
            match lv {
                Some(v) => { out.insert(k.clone(), v.clone()); }
                None => { out.remove(k); }
            }
        }
    }
    serde_json::to_vec(&out).ok()
}

/// 同步删除本地文件时先移入 `.qingyu/sync-trash/<batch>/`，避免误删无法恢复。
fn trash_if_present(root: &Path, rel: &str, batch_ms: u64) -> Result<bool, String> {
    let src = checked_path(root, rel)?;
    match fs::symlink_metadata(&src) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("检查待删除文件失败：{e}")),
    }
    let trash_root = root.join(SYNC_TRASH_DIR);
    let mut dest = trash_root.join(batch_ms.to_string()).join(rel);
    if dest.exists() {
        let file_name = dest.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_string();
        let parent = dest.parent().unwrap_or(&trash_root).to_path_buf();
        for n in 2.. {
            let candidate = parent.join(format!("{file_name}.{n}"));
            if !candidate.exists() {
                dest = candidate;
                break;
            }
        }
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建同步回收站目录失败：{e}"))?;
    }
    if crate::vfs::rename(&src, &dest).is_err() {
        fs::copy(&src, &dest).map_err(|e| format!("备份待删除文件失败：{e}"))?;
        crate::vfs::remove_file(&src).map_err(|e| format!("删除轻羽同步文件失败：{e}"))?;
    }
    Ok(true)
}

fn prune_sync_trash(trash_root: &Path, now_ms: u64) {
    let Ok(entries) = fs::read_dir(trash_root) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(ts) = name.to_str().and_then(|s| s.parse::<u64>().ok()) else { continue };
        if now_ms.saturating_sub(ts) > SYNC_TRASH_KEEP_MS {
            let _ = crate::vfs::remove_dir_all(entry.path());
        }
    }
}

fn remove_if_present(path: &Path) -> Result<bool, String> {
    match crate::vfs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("删除轻羽同步文件失败：{e}")),
    }
}

/// 只删空目录（顺带 Finder 留下的 `.DS_Store`）；里面还有东西就留着，交给下次扫描按新文件夹上传。
fn remove_empty_dir(path: &Path) -> bool {
    let Ok(entries) = fs::read_dir(path) else { return false };
    let names: Vec<_> = entries.flatten().map(|e| e.file_name()).collect();
    if names.iter().any(|n| n != ".DS_Store") { return false }
    let _ = fs::remove_file(path.join(".DS_Store"));
    fs::remove_dir(path).is_ok()
}

/// 同步无法三路合并时写出的冲突副本（`{prefix}（冲突-{8hex}）{ext}`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictFile {
    pub conflict_rel: String,
    pub original_rel: String,
    pub original_exists: bool,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictAction {
    /// 保留本机原文件，删除冲突副本。
    KeepLocal,
    /// 用冲突副本覆盖原文件，并删除冲突副本。
    KeepRemote,
}

const CONFLICT_TAG_PREFIX: &str = "（冲突-";
const CONFLICT_TAG_SUFFIX: &str = "）";

fn conflict_copy_rel(original_rel: &str, rhash: &str) -> String {
    let (dir, name) = original_rel
        .rsplit_once('/')
        .map(|(d, n)| (format!("{d}/"), n))
        .unwrap_or((String::new(), original_rel));
    let (stem, ext) = name
        .rsplit_once('.')
        .filter(|(a, _)| !a.is_empty())
        .map(|(a, b)| (a, format!(".{b}")))
        .unwrap_or((name, String::new()));
    let short = &rhash[..8.min(rhash.len())];
    format!("{dir}{stem}{CONFLICT_TAG_PREFIX}{short}{CONFLICT_TAG_SUFFIX}{ext}")
}

/// 若 `rel` 是轻羽同步写出的冲突副本路径，返回其对应的原文件相对路径。
pub fn parse_conflict_original(rel: &str) -> Option<String> {
    let (dir, name) = match rel.rsplit_once('/') {
        Some((d, n)) => (Some(d), n),
        None => (None, rel),
    };
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, Some(e)),
        _ => (name, None),
    };
    let head = stem.strip_suffix(CONFLICT_TAG_SUFFIX)?;
    let (base, hash) = head.rsplit_once(CONFLICT_TAG_PREFIX)?;
    if base.is_empty() || hash.len() != 8 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let orig_name = match ext {
        Some(e) => format!("{base}.{e}"),
        None => base.to_string(),
    };
    Some(match dir {
        Some(d) => format!("{d}/{orig_name}"),
        None => orig_name,
    })
}

/// 扫描文件夹中尚未处理的冲突副本（跳过 `.quiet`、`.git` 等内部目录，保留 `.assets`）。
pub fn scan_conflicts(folder: &Path) -> Vec<ConflictFile> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<ConflictFile>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                if name.starts_with('.') && name != ".assets" {
                    continue;
                }
                walk(root, &path, out);
            } else if path.is_file()
                && let Ok(rel) = path.strip_prefix(root)
            {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if let Some(original_rel) = parse_conflict_original(&rel_str) {
                    let original_exists = root.join(&original_rel).is_file();
                    let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    out.push(ConflictFile { conflict_rel: rel_str, original_rel, original_exists, size });
                }
            }
        }
    }
    let mut out = Vec::new();
    if folder.is_dir() {
        walk(folder, folder, &mut out);
    }
    out.sort_by(|a, b| a.original_rel.cmp(&b.original_rel).then_with(|| a.conflict_rel.cmp(&b.conflict_rel)));
    out
}

/// 解决单个冲突副本：保留本机（删除副本）或用云端覆盖（原子替换原文件并删除副本）。
pub fn resolve_conflict(folder: &Path, conflict_rel: &str, action: ConflictAction) -> Result<String, String> {
    if conflict_rel.split('/').any(|p| p.is_empty() || p == "." || p == "..") {
        return Err("非法的冲突文件路径".into());
    }
    let original_rel = parse_conflict_original(conflict_rel).ok_or_else(|| "不是有效的冲突副本路径".to_string())?;
    let conflict_path = folder.join(conflict_rel);
    if !conflict_path.is_file() {
        return Err("冲突副本已不存在".into());
    }
    match action {
        ConflictAction::KeepLocal => {
            fs::remove_file(&conflict_path).map_err(|e| format!("删除冲突副本失败：{e}"))?;
        }
        ConflictAction::KeepRemote => {
            let bytes = fs::read(&conflict_path).map_err(|e| format!("读取冲突副本失败：{e}"))?;
            let orig_path = folder.join(&original_rel);
            if let Some(parent) = orig_path.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
            }
            let tmp = orig_path.with_extension("qy-resolve.tmp");
            fs::write(&tmp, &bytes).map_err(|e| format!("写入临时文件失败：{e}"))?;
            fs::rename(&tmp, &orig_path).map_err(|e| format!("替换原文件失败：{e}"))?;
            let _ = remove_if_present(&conflict_path)?;
        }
    }
    Ok(original_rel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::qingyu::protocol::publish_manifest;
    use crate::remote::qingyu::s3::MemoryStore;

    #[test]
    fn recovery_key_unlocks_and_a_new_password_keeps_the_data_key() {
        let store = MemoryStore::new("recover");
        let other = MemoryStore::new("someone-else");
        let key = unlock_password_protected(&store, "旧密码").unwrap();
        unlock_password_protected(&other, "旧密码").unwrap();
        let raw = *key.raw();
        assert_eq!(unlock_with_recovery(&store, raw).unwrap().raw(), &raw);
        assert!(unlock_with_recovery(&other, raw).is_err());

        rewrap_password(&store, &key, "新密码").unwrap();
        assert!(unlock_password_protected(&store, "旧密码").is_err());
        assert_eq!(unlock_password_protected(&store, "新密码").unwrap().raw(), &raw);
        // 别的仓库的数据密钥改不了这里
        let stranger = SyncKey::from_raw([9; 32]).unwrap();
        assert!(rewrap_password(&store, &stranger, "第三个").is_err());
        assert_eq!(unlock_password_protected(&store, "新密码").unwrap().raw(), &raw);
    }

    #[test]
    fn each_repository_keeps_its_own_baseline() {
        let (a, b) = (MemoryStore::new("repo-a"), MemoryStore::new("repo-b"));
        let key = SyncKey::from_raw([3; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.md"), "一").unwrap();
        sync_folder(&root, &a, &key).unwrap();
        let baseline_a = Checkpoint::load(&root, "repo-a").baseline;
        assert!(baseline_a.is_some());
        sync_folder(&root, &b, &key).unwrap();
        assert_eq!(Checkpoint::load(&root, "repo-a").baseline, baseline_a);
        assert!(Checkpoint::load(&root, "repo-b").baseline.is_some());
        assert!(root.join(checkpoint_rel("repo-a")).starts_with(root.join(".qingyu")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn first_sync_keeps_different_notes_with_the_same_name() {
        let store = MemoryStore::new("same-name");
        let key = SyncKey::from_raw([7; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        let a = root.join("a");
        let b = root.join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("日记.md"), "来自轻羽").unwrap();
        fs::write(b.join("日记.md"), "来自 Web").unwrap();
        sync_folder(&a, &store, &key).unwrap();
        sync_folder(&b, &store, &key).unwrap();
        assert_eq!(fs::read_to_string(b.join("日记.md")).unwrap(), "来自 Web");
        assert_eq!(fs::read_to_string(b.join("日记 (2).md")).unwrap(), "来自轻羽");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn folder_deleted_elsewhere_is_not_uploaded_again() {
        let store = MemoryStore::new("folder-gone");
        let key = SyncKey::from_raw([5; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        let (phone, mac) = (root.join("phone"), root.join("mac"));
        fs::create_dir_all(phone.join("画板")).unwrap();
        fs::create_dir_all(phone.join("Kept")).unwrap();
        fs::write(phone.join("Kept/a.md"), "留着").unwrap();
        sync_folder(&phone, &store, &key).unwrap();
        sync_folder(&mac, &store, &key).unwrap();
        assert!(mac.join("画板").is_dir());
        fs::write(mac.join("画板/.DS_Store"), "").unwrap();

        fs::remove_dir(phone.join("画板")).unwrap();
        sync_folder(&phone, &store, &key).unwrap();
        sync_folder(&mac, &store, &key).unwrap();
        assert!(!mac.join("画板").exists());
        assert!(mac.join("Kept/a.md").is_file());
        // 第二轮扫描也不能把它当新文件夹传回去
        sync_folder(&mac, &store, &key).unwrap();
        sync_folder(&phone, &store, &key).unwrap();
        assert!(!phone.join("画板").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn empty_folder_alone_wakes_the_receiving_library_once() {
        let store = MemoryStore::new("empty");
        let key = SyncKey::from_raw([33; 32]).unwrap();
        let a = crate::vfs::TestDir::new("empty-a");
        let b = crate::vfs::TestDir::new("empty-b");
        fs::create_dir(a.join("empty")).unwrap();
        sync_folder(&a, &store, &key).unwrap();
        assert_eq!(sync_folder(&b, &store, &key).unwrap().downloaded, 1);
        assert!(b.join("empty").is_dir());
        assert_eq!(sync_folder(&b, &store, &key).unwrap().downloaded, 0);
    }

    #[test]
    fn legacy_checkpoint_keeps_native_and_quiet_pins() {
        let vault = MemoryStore::new("legacy-pins");
        let key = SyncKey::from_raw([38; 32]).unwrap();
        let root = crate::vfs::TestDir::new("legacy-pins");
        for name in ["native.md", "quiet.md"] { fs::write(root.join(name), name).unwrap(); }
        let mut lib = crate::store::Store::open_top_folder(&root).unwrap();
        let entries = lib.list();
        let id = |name| entries.iter().find(|e| e.meta.rel == name).unwrap().id.as_str();
        lib.update_meta(id("native.md"), |m| m.reading = true).unwrap();
        fs::write(root.join("unseen.md"), "unseen").unwrap();
        let pins = crate::store::note_pins(&root);
        assert_eq!(pins["native.md"].2, 0);
        assert!(!pins.contains_key("unseen.md"));
        sync_folder(&root, &vault, &key).unwrap();
        let mut cp = Checkpoint::load(&root, vault.repository());
        let (mut head, etag) = read_manifest(&vault, &key).unwrap().unwrap();
        for (nid, path) in &cp.note_paths {
            if path == "quiet.md" { continue }
            let m = cp.note_metas.get_mut(nid).unwrap();
            m.pinned = Some(true);
            let bytes = serde_json::to_vec(m).unwrap();
            let entry = head.files.get_mut(&meta_path(nid)).unwrap();
            entry.hash = sha256_hex(&bytes);
            entry.size = bytes.len() as u64;
            upload_remote_bytes(&vault, &key, &entry.hash, &bytes, false).unwrap();
        }
        assert!(publish_manifest(&vault, &key, &head, etag.as_deref()).unwrap());
        cp.last_manifest_etag = read_manifest(&vault, &key).unwrap().unwrap().1;
        cp.baseline = Some(head);
        cp.pin_base.clear();
        cp.save(&root).unwrap();
        let r = sync_folder(&root, &vault, &key).unwrap();
        assert!(!r.published);
        assert_eq!(r.downloaded, 2);
        let pins = crate::store::note_pins(&root);
        assert!(pins["native.md"].1 && pins["unseen.md"].1);
        lib.set_pinned(id("quiet.md"), true).unwrap();
        cp.pin_base.clear();
        cp.save(&root).unwrap();
        assert!(sync_folder(&root, &vault, &key).unwrap().published);
        let head = read_manifest(&vault, &key).unwrap().unwrap().0;
        for nid in cp.note_paths.keys() {
            let e = &head.files[&meta_path(nid)];
            let bytes = load_remote_bytes(&vault, &key, &e.hash, None).unwrap().unwrap();
            assert_eq!(serde_json::from_slice::<NoteMeta>(&bytes).unwrap().pinned, Some(true));
        }
    }

    #[test]
    fn native_pin_round_trip_respects_quiet_order() {
        let vault = MemoryStore::new("pins");
        let key = SyncKey::from_raw([39; 32]).unwrap();
        let a = crate::vfs::TestDir::new("pin-a");
        let b = crate::vfs::TestDir::new("pin-b");
        let root = a.path();
        fs::write(root.join("one.md"), "body").unwrap();
        let mut lib = crate::store::Store::open_top_folder(root).unwrap();
        let id = lib.list().into_iter().find(|e| e.meta.rel == "one.md").unwrap().id;
        lib.set_pin(&id, Some(Some("a0".into()))).unwrap();
        sync_folder(root, &vault, &key).unwrap();
        sync_folder(b.path(), &vault, &key).unwrap();
        assert!(crate::store::note_pins(b.path())["one.md"].1);
        let cp = Checkpoint::load(root, vault.repository());
        let nid = cp.note_paths.keys().next().unwrap();
        assert_eq!(cp.note_metas[nid].pinned, Some(true));
        let native = |on| {
            let (mut head, etag) = read_manifest(&vault, &key).unwrap().unwrap();
            let entry = head.files.get_mut(&meta_path(nid)).unwrap();
            let mut m = cp.note_metas[nid].clone();
            m.pinned = Some(on);
            let bytes = serde_json::to_vec(&m).unwrap();
            entry.hash = sha256_hex(&bytes);
            entry.size = bytes.len() as u64;
            upload_remote_bytes(&vault, &key, &entry.hash, &bytes, false).unwrap();
            assert!(publish_manifest(&vault, &key, &head, etag.as_deref()).unwrap());
        };
        native(false);
        sync_folder(root, &vault, &key).unwrap();
        let m = lib.list().remove(0).meta;
        assert!(!m.pinned && m.pin_order.is_none());
        sync_folder(root, &vault, &key).unwrap();
        native(true);
        sync_folder(root, &vault, &key).unwrap();
        assert!(lib.list()[0].meta.pinned);
        sync_folder(root, &vault, &key).unwrap();
        lib.set_pin(&id, Some(Some("a1".into()))).unwrap();
        native(false);
        sync_folder(root, &vault, &key).unwrap();
        assert_eq!(lib.list()[0].meta.pin_order.as_deref(), Some("a1"));
        sync_folder(root, &vault, &key).unwrap();
        assert!(!sync_folder(root, &vault, &key).unwrap().published);
    }

    #[test]
    fn locked_note_keeps_times_moves_and_can_be_removed() {
        let dir = crate::vfs::TestDir::new("locked-sync");
        let root = dir.path();
        let p = root.join("one.md");
        fs::write(&p, "text").unwrap();
        let mut cp = Checkpoint::fresh(root, "test");
        scan_local(root, &mut cp, None).unwrap();
        let id = cp.note_paths.keys().next().unwrap().clone();
        cp.note_metas.get_mut(&id).unwrap().filename = Some("two.md".into());
        cp.note_metas.get_mut(&id).unwrap().title = Some("two".into());
        crate::vfs::set_lock_flag(&p, true).unwrap();
        let marked = crate::vfs::lock_flag(&p);
        keep_times(&p, 1_700_000_000_000., None);
        assert_eq!(file_mtime_ms(&p), 1_700_000_000_000.);
        assert!(relocate_remote_note(root, &mut cp, &id).unwrap());
        assert_eq!(crate::vfs::lock_flag(&root.join("two.md")), marked);
        assert!(trash_if_present(root, "two.md", 1).unwrap());
        assert!(remove_if_present(&root.join(SYNC_TRASH_DIR).join("1/two.md")).unwrap());
    }

    #[test]
    fn sync_filters_internal_paths_and_note_like_assets() {
        assert!(vault_path(".assets/image.webp"));
        assert!(!vault_path(".qingyu-server/qingyu-session.json"));
        assert!(parse_file_rel(&asset_path(".assets/image.webp")).is_some());
        assert!(parse_file_rel(&asset_path(".attachments/readme.txt")).is_some());
        for rel in ["note.md", "a.markdown", "b.txt", ".quiet/meta/x.json", "表.sqlite-journal", ".DS_Store"] {
            assert!(parse_file_rel(&asset_path(rel)).is_none(), "{rel}");
        }
        assert!(parse_file_rel(&qy_file_path("文档/计划.xml")).is_some());
        assert!(parse_file_rel(&qy_file_path("资料/说明.txt")).is_some());
        assert!(parse_file_rel(&qy_file_path("笔记.md")).is_none());
        for rel in [".quiet/format.json", ".quiet/meta/dev/00.json", ".quiet/comments/dev/c.json", ".quiet/trash/a.xml", ".quiet/themes/t.css"] {
            assert!(parse_file_rel(&qy_meta_path(rel)).is_some(), "{rel}");
        }
        for rel in [".quiet/local/dev/files.json", ".quiet/history/a/1.xml", ".quiet/meta/dev/00.json.bak", ".quiet/settings.json", ".quiet/meta/dev/00.json.ab.tmp",
            ".quiet/meta/dev.tmp/00.json", ".quiet/trash/index.json", ".quiet/trash/index.json.v5"] {
            assert!(parse_file_rel(&qy_meta_path(rel)).is_none(), "{rel}");
        }
    }

    #[test]
    fn every_file_a_note_makes_goes_across() {
        let store = MemoryStore::new("all-files");
        let key = SyncKey::from_raw([3; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        let (mac, phone) = (root.join("mac"), root.join("phone"));
        let made = [
            ("文档/计划.xml", &b"<title>t</title>\n<p>x</p>\n"[..]), ("画板/草图.excalidraw", b"{}"),
            ("数据库/任务.sqlite", b"SQLite format 3\0"), ("资料/报告.pdf", b"%PDF"), (".assets/录音.m4a", b"m4a"),
            (".gitignore", b"ignore"), (".obsidian/app.json", b"{}"),
        ];
        for (rel, bytes) in made {
            fs::create_dir_all(mac.join(rel).parent().unwrap()).unwrap();
            fs::write(mac.join(rel), bytes).unwrap();
        }
        fs::write(mac.join("数据库/任务.sqlite-journal"), "tmp").unwrap();
        fs::write(mac.join("资料/说明.txt"), "txt").unwrap();
        fs::write(mac.join(".obsidian/other.json"), "private").unwrap();
        let report = sync_folder(&mac, &store, &key).unwrap();
        assert_eq!(report.skipped_non_md, 0);
        // 轻羽认得的附件放 assets/，Quiet 自己的文件放 qingyu/files/
        let (head, _) = read_manifest(&store, &key).unwrap().unwrap();
        for rel in ["资料/报告.pdf", ".assets/录音.m4a"] { assert!(head.files.contains_key(&asset_path(rel)), "{rel}"); }
        for rel in ["文档/计划.xml", "画板/草图.excalidraw", "数据库/任务.sqlite", "资料/说明.txt", ".gitignore", ".obsidian/app.json"] { assert!(head.files.contains_key(&qy_file_path(rel)), "{rel}"); }
        assert!(!head.files.contains_key(&qy_file_path(".obsidian/other.json")));
        assert!(head.files.keys().all(|k| parse_file_rel(k).is_none_or(|rel| !rel.ends_with("-journal"))));
        sync_folder(&phone, &store, &key).unwrap();
        for (rel, bytes) in made { assert_eq!(fs::read(phone.join(rel)).unwrap(), bytes, "{rel}"); }
        assert_eq!(fs::read_to_string(phone.join("资料/说明.txt")).unwrap(), "txt");
        assert!(!phone.join("数据库/任务.sqlite-journal").exists());

        fs::remove_file(phone.join("资料/报告.pdf")).unwrap();
        sync_folder(&phone, &store, &key).unwrap();
        sync_folder(&mac, &store, &key).unwrap();
        assert!(!mac.join("资料/报告.pdf").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn library_metadata_goes_across_and_device_state_stays() {
        let store = MemoryStore::new("meta");
        let key = SyncKey::from_raw([6; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        let (mac, pc) = (root.join("mac"), root.join("pc"));
        let shared = [
            (".quiet/format.json", "{\"format\":6,\"id\":\"lib\"}"), (".quiet/meta/mac/00.json", "{\"v\":1}"),
            (".quiet/meta/mac/device.json", "{}"), (".quiet/comments/mac/doc.json", "[]"), (".quiet/trash/old.xml", "<title>旧</title>"),
        ];
        let local = [".quiet/local/mac/files.json", ".quiet/history/doc/1.xml", ".quiet/meta/mac/00.json.bak", ".quiet/settings.json"];
        for (rel, text) in shared.iter().copied().chain(local.iter().map(|r| (*r, "x"))) {
            fs::create_dir_all(mac.join(rel).parent().unwrap()).unwrap();
            fs::write(mac.join(rel), text).unwrap();
        }
        // 另一台设备自己的库格式和分片
        fs::create_dir_all(pc.join(".quiet/meta/pc")).unwrap();
        fs::write(pc.join(".quiet/format.json"), "{\"format\":6,\"id\":\"other\"}").unwrap();
        fs::write(pc.join(".quiet/meta/pc/00.json"), "{\"v\":2}").unwrap();

        sync_folder(&mac, &store, &key).unwrap();
        sync_folder(&pc, &store, &key).unwrap();
        sync_folder(&mac, &store, &key).unwrap();
        for (rel, text) in shared { assert_eq!(fs::read_to_string(pc.join(rel)).unwrap(), text, "{rel}"); }
        for rel in local { assert!(!pc.join(rel).exists(), "{rel}"); }
        assert_eq!(fs::read_to_string(mac.join(".quiet/meta/pc/00.json")).unwrap(), "{\"v\":2}");
        let (head, _) = read_manifest(&store, &key).unwrap().unwrap();
        assert!(head.files.keys().all(|k| !k.starts_with("assets/") || parse_file_rel(k).is_some_and(|r| !r.starts_with(".quiet"))));

        // 回收站清掉一篇，另一台也跟着清
        fs::remove_file(mac.join(".quiet/trash/old.xml")).unwrap();
        sync_folder(&mac, &store, &key).unwrap();
        sync_folder(&pc, &store, &key).unwrap();
        assert!(!pc.join(".quiet/trash/old.xml").exists());
        fs::remove_dir_all(root).unwrap();
    }

    fn set_mtime(path: &Path, ms: u64) {
        fs::File::options().write(true).open(path).unwrap()
            .set_modified(UNIX_EPOCH + std::time::Duration::from_millis(ms)).unwrap();
    }

    fn created_of(head: &Head, store: &MemoryStore, key: &SyncKey, nid: &str) -> f64 {
        let entry = &head.files[&meta_path(nid)];
        let bytes = load_remote_bytes(store, key, &entry.hash, Some(entry.size)).unwrap().unwrap();
        serde_json::from_slice::<NoteMeta>(&bytes).unwrap().created_at
    }

    #[test]
    fn synced_notes_keep_their_times() {
        let store = MemoryStore::new("times");
        let key = SyncKey::from_raw([8; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        let (mac, phone) = (root.join("mac"), root.join("phone"));
        let then = 1_700_000_000_000u64;
        fs::create_dir_all(mac.join("旧")).unwrap();
        fs::write(mac.join("旧/笔记.md"), "很久以前写的").unwrap();
        fs::write(mac.join("旧/图.png"), "png").unwrap();
        set_mtime(&mac.join("旧/笔记.md"), then);
        set_mtime(&mac.join("旧/图.png"), then);
        sync_folder(&mac, &store, &key).unwrap();
        let (head, _) = read_manifest(&store, &key).unwrap().unwrap();
        let nid = Checkpoint::load(&mac, store.repository()).note_paths.into_iter().find(|(_, r)| r == "旧/笔记.md").unwrap().0;
        assert_eq!(head.files[&note_path(&nid)].mtime, then as f64);
        assert!(created_of(&head, &store, &key, &nid) <= then as f64);

        // 下载下来的文件带着原来的时间，不是同步那一刻
        sync_folder(&phone, &store, &key).unwrap();
        for rel in ["旧/笔记.md", "旧/图.png"] { assert_eq!(file_mtime_ms(&phone.join(rel)), then as f64, "{rel}"); }

        // 以前下载时丢了时间的文件：内容没变，时间改回基线的，也不重新上传
        set_mtime(&phone.join("旧/笔记.md"), then + 86_400_000);
        let report = sync_folder(&phone, &store, &key).unwrap();
        assert_eq!((report.uploaded, file_mtime_ms(&phone.join("旧/笔记.md"))), (0, then as f64));

        // 远端按同步那一刻记下的创建时间（晚于修改时间）下次同步时改回来
        let mut cp = Checkpoint::load(&mac, store.repository());
        cp.note_metas.get_mut(&nid).unwrap().created_at = (then + 86_400_000) as f64;
        cp.save(&mac).unwrap();
        sync_folder(&mac, &store, &key).unwrap();
        let (head, _) = read_manifest(&store, &key).unwrap().unwrap();
        assert_eq!(created_of(&head, &store, &key, &nid), then as f64);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_quiet_document_changed_on_both_sides_merges() {
        let store = MemoryStore::new("xml-merge");
        let key = SyncKey::from_raw([4; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        let (mac, pc) = (root.join("mac"), root.join("pc"));
        let xml = |ps: &[&str]| format!("<title>t</title>\n{}", ps.iter().map(|p| format!("<p>{p}</p>\n")).collect::<String>());
        fs::create_dir_all(&mac).unwrap();
        fs::write(mac.join("计划.xml"), xml(&["一", "二", "三", "四"])).unwrap();
        sync_folder(&mac, &store, &key).unwrap();
        sync_folder(&pc, &store, &key).unwrap();
        fs::write(mac.join("计划.xml"), xml(&["一 改", "二", "三", "四"])).unwrap();
        fs::write(pc.join("计划.xml"), xml(&["一", "二", "三", "四 改了"])).unwrap();
        sync_folder(&mac, &store, &key).unwrap();
        let report = sync_folder(&pc, &store, &key).unwrap();
        assert_eq!(report.conflicts, 0);
        sync_folder(&mac, &store, &key).unwrap();
        let both = xml(&["一 改", "二", "三", "四 改了"]);
        assert_eq!(fs::read_to_string(pc.join("计划.xml")).unwrap(), both);
        assert_eq!(fs::read_to_string(mac.join("计划.xml")).unwrap(), both);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn different_vault_with_the_same_prefix_cannot_delete_local_notes() {
        let (old, new) = (MemoryStore::new("shared-prefix"), MemoryStore::new("shared-prefix"));
        let (old_key, new_key) = (SyncKey::from_raw([1; 32]).unwrap(), SyncKey::from_raw([2; 32]).unwrap());
        let folder = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        let note = folder.join("Kept.md");
        fs::create_dir_all(&folder).unwrap();
        fs::write(&note, "Keep this note").unwrap();
        sync_folder(&folder, &old, &old_key).unwrap();
        assert!(sync_folder(&folder, &new, &new_key).unwrap().uploaded > 0);
        assert_eq!(fs::read_to_string(&note).unwrap(), "Keep this note");
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn password_protected_vault_requires_a_key_and_preserves_existing_envelopes() {
        let store = MemoryStore::new("custom-prefix");
        assert!(unlock_password_protected(&store, " ").is_err());
        assert!(store.get(KEY_FILE_PATH).unwrap().is_none());
        let created = unlock_password_protected(&store, "test-vault-pass").unwrap();
        let envelope = store.get(KEY_FILE_PATH).unwrap().unwrap();
        assert_eq!(key_status(&store).unwrap(), (KeyState::Locked, Some(sha256_hex(created.raw()))));
        assert!(unlock_password_protected(&store, "wrong-pass").is_err());
        assert_eq!(unlock_password_protected(&store, "test-vault-pass").unwrap().raw(), created.raw());
        assert_eq!(store.get(KEY_FILE_PATH).unwrap().unwrap(), envelope);

        let legacy = serde_json::to_vec(&serde_json::json!({"version": 1, "protection": "bucket-permissions",
            "key": super::super::crypto::encode_cached_key(created.raw())})).unwrap();
        store.put(KEY_FILE_PATH, legacy.clone()).unwrap();
        assert_eq!(check_key_state(&store).unwrap(), KeyState::V1Ready);
        assert_eq!(unlock_password_protected(&store, "test-vault-pass").err().as_deref(), Some(LEGACY_PASSWORDLESS));
        assert_eq!(store.get(KEY_FILE_PATH).unwrap().unwrap(), legacy);
    }

    #[test]
    fn two_devices_sync_and_three_way_merge_markdown_and_images() {
        let store = MemoryStore::new("space-test-1");
        let key = unlock_with_password(&store, "test-vault-pass").unwrap();
        assert_eq!(check_key_state(&store).unwrap(), KeyState::Locked);

        let key_b = unlock_with_password(&store, "test-vault-pass").unwrap();
        assert_eq!(key.raw(), key_b.raw());

        let tmp = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        let dir_a = tmp.join("device_a");
        let dir_b = tmp.join("device_b");
        fs::create_dir_all(dir_a.join("工作")).unwrap();
        fs::create_dir_all(dir_a.join("Trash")).unwrap();
        fs::create_dir_all(dir_a.join(".assets")).unwrap();
        fs::create_dir_all(&dir_b).unwrap();

        fs::write(dir_a.join("工作/周报.md"), "# 周报\n\n第一行\n第二行\n第三行\n").unwrap();
        fs::write(dir_a.join("Trash/旧草稿.md"), "旧草稿").unwrap();
        fs::write(dir_a.join(".assets/pic.png"), b"\x89PNG\r\n\x1a\nfake-png").unwrap();

        let r1 = sync_folder(&dir_a, &store, &key).unwrap();
        assert!(r1.uploaded >= 4);

        let r2 = sync_folder(&dir_b, &store, &key_b).unwrap();
        assert_eq!(r2.downloaded, 3);
        assert_eq!(
            fs::read_to_string(dir_b.join("工作/周报.md")).unwrap(),
            "# 周报\n\n第一行\n第二行\n第三行\n"
        );
        // 废纸篓笔记必须落在 Trash/ 下，而不是根目录
        assert!(dir_b.join("Trash/旧草稿.md").is_file());
        assert!(!dir_b.join("旧草稿.md").exists());
        assert!(!dir_b.join("周报.md").exists());
        assert_eq!(
            fs::read(dir_b.join(".assets/pic.png")).unwrap(),
            b"\x89PNG\r\n\x1a\nfake-png"
        );

        // 远端无变更时，ETag 快路径直接返回 false
        assert!(!remote_manifest_changed(&dir_b, &store).unwrap());

        fs::write(dir_a.join("工作/周报.md"), "# 周报（A改标题）\n\n第一行\n第二行\n第三行\n").unwrap();
        fs::write(dir_b.join("工作/周报.md"), "# 周报\n\n第一行\n第二行\n第三行（B改尾部）\n").unwrap();

        sync_folder(&dir_a, &store, &key).unwrap();
        sync_folder(&dir_b, &store, &key_b).unwrap();
        sync_folder(&dir_a, &store, &key).unwrap();

        let expected = "# 周报（A改标题）\n\n第一行\n第二行\n第三行（B改尾部）\n";
        assert_eq!(fs::read_to_string(dir_a.join("工作/周报.md")).unwrap(), expected);
        assert_eq!(fs::read_to_string(dir_b.join("工作/周报.md")).unwrap(), expected);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn conflict_files_parse_scan_and_resolve() {
        assert_eq!(parse_conflict_original("周报（冲突-1234abcd）.md").as_deref(), Some("周报.md"));
        assert_eq!(parse_conflict_original("工作/周报（冲突-deadbeef）.md").as_deref(), Some("工作/周报.md"));
        assert_eq!(parse_conflict_original(".assets/pic（冲突-00112233）.png").as_deref(), Some(".assets/pic.png"));
        assert_eq!(parse_conflict_original("普通笔记.md"), None);
        assert_eq!(parse_conflict_original("普通（冲突-nothex!）.md"), None);

        let tmp = std::env::temp_dir().join(format!("qingyu-conflict-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(tmp.join("工作")).unwrap();
        fs::write(tmp.join("工作/周报.md"), "local version").unwrap();
        fs::write(tmp.join("工作/周报（冲突-1234abcd）.md"), "remote version").unwrap();
        fs::write(tmp.join("工作/孤立（冲突-deadbeef）.md"), "orphan remote").unwrap();

        let found = scan_conflicts(&tmp);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].original_rel, "工作/周报.md");
        assert!(found[0].original_exists);
        assert_eq!(found[1].original_rel, "工作/孤立.md");
        assert!(!found[1].original_exists);

        // 用云端覆盖
        resolve_conflict(&tmp, "工作/周报（冲突-1234abcd）.md", ConflictAction::KeepRemote).unwrap();
        assert_eq!(fs::read_to_string(tmp.join("工作/周报.md")).unwrap(), "remote version");
        assert!(!tmp.join("工作/周报（冲突-1234abcd）.md").exists());

        // 保留本机（删除冲突副本）
        resolve_conflict(&tmp, "工作/孤立（冲突-deadbeef）.md", ConflictAction::KeepLocal).unwrap();
        assert!(!tmp.join("工作/孤立（冲突-deadbeef）.md").exists());
        assert!(scan_conflicts(&tmp).is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unknown_remote_prefixes_survive_repeated_syncs() {
        let store = MemoryStore::new("unknown-prefix");
        let key = SyncKey::from_raw([8; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.md"), "初版").unwrap();
        sync_folder(&root, &store, &key).unwrap();

        // 模拟新版本客户端或轻羽 App 写入本版不认得的清单前缀和条目
        let (mut head, etag) = read_manifest(&store, &key).unwrap().unwrap();
        let foreign = Entry { hash: sha256_hex(b"future"), size: 6, mtime: now_ms(), kind: "file".into(), extra: BTreeMap::new() };
        head.snapshot_id = uuid::Uuid::new_v4().to_string();
        head.files.insert("future/custom/payload".into(), foreign.clone());
        head.files.insert(asset_path("ignored.txt"), foreign.clone());
        assert!(publish_manifest(&store, &key, &head, etag.as_deref()).unwrap());

        // 第一轮同步吸收新清单，第二轮改本地笔记再同步：陌生条目必须原样保留在云端
        sync_folder(&root, &store, &key).unwrap();
        fs::write(root.join("a.md"), "改过").unwrap();
        sync_folder(&root, &store, &key).unwrap();
        let (after, _) = read_manifest(&store, &key).unwrap().unwrap();
        assert_eq!(after.files.get("future/custom/payload"), Some(&foreign));
        assert_eq!(after.files.get(&asset_path("ignored.txt")), Some(&foreign));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn old_client_stripping_qingyu_namespace_cannot_delete_local_files_or_format_marker() {
        let store = MemoryStore::new("legacy-strip");
        let key = SyncKey::from_raw([9; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        for (rel, body) in [
            ("笔记.md", "# 笔记"),
            (".quiet/format.json", "{\"format\":6,\"id\":\"lib\"}"),
            (".quiet/meta/mac/00.json", "{\"v\":1}"),
            ("画板/草图.excalidraw", "{\"elements\":[]}"),
            ("文档/计划.xml", "<title>计划</title>\n<p>内容</p>\n"),
        ] {
            fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
            fs::write(root.join(rel), body).unwrap();
        }
        sync_folder(&root, &store, &key).unwrap();

        // 模拟旧版 Quiet.md 客户端不认得 qingyu/*，把整个 qingyu/ 命名空间从远端清单里抹掉
        let (mut head, etag) = read_manifest(&store, &key).unwrap().unwrap();
        head.snapshot_id = uuid::Uuid::new_v4().to_string();
        head.device_name = Some("Quiet.md".into());
        head.files.retain(|k, _| !k.starts_with("qingyu/"));
        assert!(publish_manifest(&store, &key, &head, etag.as_deref()).unwrap());

        // 新版再次同步：绝不删本机 .quiet/format.json、元数据和画板/文档，并且重新写回清单
        let report = sync_folder(&root, &store, &key).unwrap();
        assert_eq!(report.deleted_local, 0);
        assert!(root.join(".quiet/format.json").is_file());
        assert!(root.join(".quiet/meta/mac/00.json").is_file());
        assert!(root.join("画板/草图.excalidraw").is_file());
        assert!(root.join("文档/计划.xml").is_file());
        let (restored, _) = read_manifest(&store, &key).unwrap().unwrap();
        assert!(restored.files.contains_key(&qy_meta_path(".quiet/format.json")));
        assert!(restored.files.contains_key(&qy_meta_path(".quiet/meta/mac/00.json")));
        assert!(restored.files.contains_key(&qy_file_path("画板/草图.excalidraw")));
        assert!(restored.files.contains_key(&qy_file_path("文档/计划.xml")));

        // 单独从远端删掉 .quiet/format.json 时，本机也绝不删除它
        let (mut head2, etag2) = read_manifest(&store, &key).unwrap().unwrap();
        head2.snapshot_id = uuid::Uuid::new_v4().to_string();
        head2.files.remove(&qy_meta_path(".quiet/format.json"));
        assert!(publish_manifest(&store, &key, &head2, etag2.as_deref()).unwrap());
        sync_folder(&root, &store, &key).unwrap();
        assert!(root.join(".quiet/format.json").is_file());
        let (restored2, _) = read_manifest(&store, &key).unwrap().unwrap();
        assert!(restored2.files.contains_key(&qy_meta_path(".quiet/format.json")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn conflict_copies_stay_local_and_never_upload() {
        let store = MemoryStore::new("local-conflicts");
        let key = SyncKey::from_raw([10; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        let (a, b) = (root.join("a"), root.join("b"));
        fs::create_dir_all(a.join(".assets")).unwrap();
        fs::create_dir_all(b.join(".assets")).unwrap();
        fs::write(a.join(".assets/pic.jpg"), b"cloud-image").unwrap();
        fs::write(b.join(".assets/pic.jpg"), b"local-image").unwrap();
        sync_folder(&a, &store, &key).unwrap();

        // b 首次同步生成冲突副本，再同步一次也不得把冲突副本上传到云端
        let r1 = sync_folder(&b, &store, &key).unwrap();
        assert_eq!(r1.conflicts, 1);
        assert_eq!(scan_conflicts(&b).len(), 1);
        sync_folder(&b, &store, &key).unwrap();
        let (head, _) = read_manifest(&store, &key).unwrap().unwrap();
        assert!(head.files.keys().all(|k| parse_file_rel(k).is_none_or(|rel| parse_conflict_original(&rel).is_none())));
        sync_folder(&a, &store, &key).unwrap();
        assert!(scan_conflicts(&a).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn remote_deleting_own_device_meta_reuploads_instead_of_deleting_local() {
        let store = MemoryStore::new("repro-b-own-meta");
        let key = SyncKey::from_raw([11; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        for (rel, body) in [
            (".quiet/format.json", "{\"format\":6,\"id\":\"lib\"}"),
            (".quiet/meta/pc/device.json", "{\"id\":\"pc\"}"),
            (".quiet/meta/pc/00.json", "{\"v\":1}"),
            (".quiet/meta/pc/01.json", "{\"v\":2}"),
            (".quiet/comments/pc/doc.json", "[]"),
            (".quiet/meta/other/00.json", "{\"v\":9}"),
            ("文档/计划.xml", "<title>计划</title>\n<p>内容</p>\n"),
        ] {
            fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
            fs::write(root.join(rel), body).unwrap();
        }
        sync_folder_for_device(&root, &store, &key, Some("pc")).unwrap();

        // 复现 B：远端只删了本机自己的 meta/comments，其余 qingyu/ 条目都还在
        let (mut head, etag) = read_manifest(&store, &key).unwrap().unwrap();
        head.snapshot_id = uuid::Uuid::new_v4().to_string();
        for rel in [".quiet/meta/pc/device.json", ".quiet/meta/pc/00.json", ".quiet/meta/pc/01.json", ".quiet/comments/pc/doc.json"] {
            head.files.remove(&qy_meta_path(rel));
        }
        assert!(publish_manifest(&store, &key, &head, etag.as_deref()).unwrap());

        let report = sync_folder_for_device(&root, &store, &key, Some("pc")).unwrap();
        assert_eq!(report.deleted_local, 0);
        let (restored, _) = read_manifest(&store, &key).unwrap().unwrap();
        for rel in [".quiet/meta/pc/device.json", ".quiet/meta/pc/00.json", ".quiet/meta/pc/01.json", ".quiet/comments/pc/doc.json"] {
            assert!(root.join(rel).is_file(), "{rel} should remain locally");
            assert!(restored.files.contains_key(&qy_meta_path(rel)), "{rel} should be reuploaded");
        }

        // 本机主动清理自己的旧分片时，仍能正常从远端移除
        fs::remove_file(root.join(".quiet/meta/pc/01.json")).unwrap();
        sync_folder_for_device(&root, &store, &key, Some("pc")).unwrap();
        let (after_local_del, _) = read_manifest(&store, &key).unwrap().unwrap();
        assert!(!after_local_del.files.contains_key(&qy_meta_path(".quiet/meta/pc/01.json")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn partial_mass_meta_deletion_warns_without_wedging_and_backs_up_to_sync_trash() {
        let store = MemoryStore::new("meta-warn");
        let key = SyncKey::from_raw([12; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join(".quiet/meta/pc")).unwrap();
        fs::create_dir_all(root.join(".quiet/meta/other")).unwrap();
        fs::write(root.join(".quiet/format.json"), "{\"format\":6,\"id\":\"lib\"}").unwrap();
        fs::write(root.join(".quiet/meta/pc/device.json"), "{\"id\":\"pc\"}").unwrap();
        fs::write(root.join(".quiet/meta/pc/00.json"), "{\"v\":1}").unwrap();
        fs::write(root.join(".quiet/meta/other/device.json"), "{\"id\":\"other\"}").unwrap();
        for i in 0..10 {
            fs::write(root.join(format!(".quiet/meta/other/{i:02x}.json")), format!("{{\"v\":{i}}}")).unwrap();
        }
        sync_folder_for_device(&root, &store, &key, Some("pc")).unwrap();

        // 远端保留 other/device.json 但一次性删掉其 10 个分片（非正常的整机移除）：发出提示、备份到 sync-trash，且不卡死同步
        let (mut head, etag) = read_manifest(&store, &key).unwrap().unwrap();
        head.snapshot_id = uuid::Uuid::new_v4().to_string();
        for i in 0..10 {
            head.files.remove(&qy_meta_path(&format!(".quiet/meta/other/{i:02x}.json")));
        }
        assert!(publish_manifest(&store, &key, &head, etag.as_deref()).unwrap());

        let report = sync_folder_for_device(&root, &store, &key, Some("pc")).unwrap();
        assert_eq!(report.deleted_local, 10);
        assert!(report.warning.as_deref().is_some_and(|w| w.contains(SYNC_TRASH_DIR)), "{:?}", report.warning);
        let batches: Vec<_> = fs::read_dir(root.join(SYNC_TRASH_DIR)).unwrap().flatten().collect();
        assert_eq!(batches.len(), 1);
        for i in 0..10 {
            assert!(batches[0].path().join(format!(".quiet/meta/other/{i:02x}.json")).is_file());
        }
        // 后续本地修改仍能正常同步出去
        fs::write(root.join("新笔记.md"), "ok").unwrap();
        let r2 = sync_folder_for_device(&root, &store, &key, Some("pc")).unwrap();
        assert!(r2.uploaded > 0);
        assert!(r2.warning.is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn emptying_trash_and_retiring_inactive_device_do_not_warn() {
        let store = MemoryStore::new("normal-meta-deletes");
        let key = SyncKey::from_raw([14; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join(".quiet/meta/pc")).unwrap();
        fs::create_dir_all(root.join(".quiet/meta/old-dev")).unwrap();
        fs::create_dir_all(root.join(".quiet/trash")).unwrap();
        fs::write(root.join(".quiet/format.json"), "{\"format\":6,\"id\":\"lib\"}").unwrap();
        fs::write(root.join(".quiet/meta/pc/device.json"), "{\"id\":\"pc\"}").unwrap();
        for i in 0..9 {
            fs::write(root.join(format!(".quiet/meta/pc/{i:02x}.json")), format!("{{\"v\":{i}}}")).unwrap();
        }
        fs::write(root.join(".quiet/meta/old-dev/device.json"), "{\"id\":\"old-dev\"}").unwrap();
        for i in 0..10 {
            fs::write(root.join(format!(".quiet/meta/old-dev/{i:02x}.json")), format!("{{\"v\":{i}}}")).unwrap();
            fs::write(root.join(format!(".quiet/trash/item-{i}.xml")), format!("<title>{i}</title>")).unwrap();
        }
        sync_folder_for_device(&root, &store, &key, Some("pc")).unwrap();

        // 1. 另一台设备清空 .quiet/trash/（10 个回收站文件）：正常同步，不报警告
        let (mut head, etag) = read_manifest(&store, &key).unwrap().unwrap();
        head.snapshot_id = uuid::Uuid::new_v4().to_string();
        for i in 0..10 {
            head.files.remove(&qy_meta_path(&format!(".quiet/trash/item-{i}.xml")));
        }
        assert!(publish_manifest(&store, &key, &head, etag.as_deref()).unwrap());
        let r1 = sync_folder_for_device(&root, &store, &key, Some("pc")).unwrap();
        assert_eq!(r1.deleted_local, 10);
        assert!(r1.warning.is_none(), "emptying trash should not warn: {:?}", r1.warning);

        // 2. 两台设备的库里移除已停用设备 old-dev（11/21，连同 device.json 整个目录删除）：正常同步，不报警告
        let (mut head2, etag2) = read_manifest(&store, &key).unwrap().unwrap();
        head2.snapshot_id = uuid::Uuid::new_v4().to_string();
        head2.files.remove(&qy_meta_path(".quiet/meta/old-dev/device.json"));
        for i in 0..10 {
            head2.files.remove(&qy_meta_path(&format!(".quiet/meta/old-dev/{i:02x}.json")));
        }
        assert!(publish_manifest(&store, &key, &head2, etag2.as_deref()).unwrap());
        let r2 = sync_folder_for_device(&root, &store, &key, Some("pc")).unwrap();
        assert_eq!(r2.deleted_local, 11);
        assert!(r2.warning.is_none(), "retiring device should not warn: {:?}", r2.warning);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn remote_deletions_move_local_files_into_sync_trash() {
        let store = MemoryStore::new("sync-trash");
        let key = SyncKey::from_raw([13; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        let (a, b) = (root.join("a"), root.join("b"));
        for (rel, bytes) in [
            ("笔记.md", &b"# Hello"[..]),
            ("资料/报告.pdf", b"%PDF-1.4"),
            (".quiet/trash/old.xml", b"<title>old</title>"),
        ] {
            fs::create_dir_all(a.join(rel).parent().unwrap()).unwrap();
            fs::write(a.join(rel), bytes).unwrap();
        }
        sync_folder_for_device(&a, &store, &key, Some("dev-a")).unwrap();
        sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();

        // a 删除这三个文件，b 同步后它们应被移入 .qingyu/sync-trash/<batch>/ 而非硬删
        for rel in ["笔记.md", "资料/报告.pdf", ".quiet/trash/old.xml"] {
            fs::remove_file(a.join(rel)).unwrap();
        }
        sync_folder_for_device(&a, &store, &key, Some("dev-a")).unwrap();
        let report = sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert_eq!(report.deleted_local, 3);
        for rel in ["笔记.md", "资料/报告.pdf", ".quiet/trash/old.xml"] {
            assert!(!b.join(rel).exists(), "{rel} should be removed from original path");
        }
        let batches: Vec<_> = fs::read_dir(b.join(SYNC_TRASH_DIR)).unwrap().flatten().collect();
        assert_eq!(batches.len(), 1);
        let batch = batches[0].path();
        assert_eq!(fs::read(batch.join("笔记.md")).unwrap(), b"# Hello");
        assert_eq!(fs::read(batch.join("资料/报告.pdf")).unwrap(), b"%PDF-1.4");
        assert_eq!(fs::read(batch.join(".quiet/trash/old.xml")).unwrap(), b"<title>old</title>");

        // 下次同步不得把回收站里的文件重新上传
        let r2 = sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert_eq!(r2.uploaded, 0);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn interrupted_first_sync_flushes_progressively_and_resumes_without_redownloading() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct FlakyStore<'a> {
            inner: &'a MemoryStore,
            obj_gets: AtomicUsize,
            fail_after: usize,
        }
        impl ObjectStore for FlakyStore<'_> {
            fn repository(&self) -> &str { self.inner.repository() }
            fn get(&self, rel_path: &str) -> Result<Option<Vec<u8>>, String> {
                if rel_path.starts_with("objects/") {
                    let n = self.obj_gets.fetch_add(1, Ordering::SeqCst) + 1;
                    if n > self.fail_after { return Err("simulated network drop".into()); }
                }
                self.inner.get(rel_path)
            }
            fn get_if_changed(&self, rel_path: &str, etag: Option<&str>) -> Result<GetResult, String> {
                self.inner.get_if_changed(rel_path, etag)
            }
            fn put(&self, rel_path: &str, body: Vec<u8>) -> Result<(), String> { self.inner.put(rel_path, body) }
            fn put_if_absent(&self, rel_path: &str, body: Vec<u8>) -> Result<bool, String> { self.inner.put_if_absent(rel_path, body) }
            fn put_if_match(&self, rel_path: &str, body: Vec<u8>, etag: Option<&str>) -> Result<bool, String> { self.inner.put_if_match(rel_path, body, etag) }
            fn exists(&self, rel_path: &str) -> Result<bool, String> { self.inner.exists(rel_path) }
            fn delete(&self, rel_path: &str) -> Result<(), String> { self.inner.delete(rel_path) }
        }

        let store = MemoryStore::new("resume-test");
        let key = SyncKey::from_raw([21; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-resume-{}", uuid::Uuid::new_v4()));
        let (a, b) = (root.join("a"), root.join("b"));
        fs::create_dir_all(a.join("工作")).unwrap();
        fs::create_dir_all(a.join(".assets")).unwrap();
        // 40 篇独立笔记 + 5 张图片，超过单批 32 篇，确保中途断网时第一批已落盘
        for i in 0..40 {
            fs::write(a.join(format!("工作/笔记-{i:02}.md")), format!("# Note {i}\nBody {i}\n")).unwrap();
        }
        for i in 0..5 {
            fs::write(a.join(format!(".assets/img-{i}.png")), vec![i as u8 + 1; 64]).unwrap();
        }
        sync_folder_for_device(&a, &store, &key, Some("dev-a")).unwrap();

        // 1 文件夹 + 40 篇 meta + 32 篇第一批笔记 = 73 次 object GET 后模拟断网
        let flaky = FlakyStore { inner: &store, obj_gets: AtomicUsize::new(0), fail_after: 76 };
        let mut progress_log = Vec::new();
        let err = sync_folder_for_device_with_progress(&b, &flaky, &key, Some("dev-b"), false, |p| progress_log.push(p)).unwrap_err();
        assert!(err.contains("simulated network drop"), "unexpected error: {err}");
        // 第一批 32 篇笔记已落盘且触发了 flushed=true，而不是 0 篇
        let on_disk_mid: usize = fs::read_dir(b.join("工作")).unwrap().count();
        assert_eq!(on_disk_mid, DOWNLOAD_BATCH_SIZE, "first batch should already be on disk");
        assert!(progress_log.iter().any(|p| p.flushed && p.done > 0 && p.done < p.total));
        // 优先级：笔记先于图片落盘
        assert!(!b.join(".assets/img-0.png").exists(), "assets should download after notes");

        // 恢复网络后再次同步：只需补拉剩下的 8 篇笔记 + 5 张图片（不重拉已落盘的 32 篇与 40 个 meta）
        let resumed = FlakyStore { inner: &store, obj_gets: AtomicUsize::new(0), fail_after: 10_000 };
        let rep = sync_folder_for_device(&b, &resumed, &key, Some("dev-b")).unwrap();
        assert_eq!(rep.downloaded, 8 + 5, "should only download remaining notes and assets");
        assert_eq!(rep.uploaded, 0, "resuming should not re-upload anything");
        assert_eq!(resumed.obj_gets.load(Ordering::SeqCst), 8 + 5, "already-cached metas and flushed files must not be re-fetched");
        assert_eq!(fs::read_dir(b.join("工作")).unwrap().count(), 40);
        assert_eq!(fs::read_dir(b.join(".assets")).unwrap().count(), 5);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unresolved_conflict_does_not_clobber_remote_until_resolved() {
        let store = MemoryStore::new("conflict-hold");
        let key = SyncKey::from_raw([31; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-conflict-hold-{}", uuid::Uuid::new_v4()));
        let (a, b) = (root.join("a"), root.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("周报.md"), "base\n").unwrap();
        sync_folder_for_device(&a, &store, &key, Some("dev-a")).unwrap();
        sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();

        fs::write(a.join("周报.md"), "remote-edit\n").unwrap();
        fs::write(b.join("周报.md"), "local-edit\n").unwrap();
        sync_folder_for_device(&a, &store, &key, Some("dev-a")).unwrap();

        // b 检测到冲突：生成冲突副本，本机保留 local-edit
        let r1 = sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert_eq!(r1.conflicts, 1);
        let conflicts = scan_conflicts(&b);
        assert_eq!(conflicts.len(), 1);

        // 用户未解决冲突前再次同步：不得把 b 的 local-edit 自动推上去覆盖云端和 a！
        let r2 = sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert_eq!(r2.uploaded, 0);
        sync_folder_for_device(&a, &store, &key, Some("dev-a")).unwrap();
        assert_eq!(fs::read_to_string(a.join("周报.md")).unwrap(), "remote-edit\n");

        // 用户在 b 上选择 KeepLocal 后，下次同步正常推送 local-edit 到云端与 a
        resolve_conflict(&b, &conflicts[0].conflict_rel, ConflictAction::KeepLocal).unwrap();
        let r3 = sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert!(r3.uploaded > 0);
        sync_folder_for_device(&a, &store, &key, Some("dev-a")).unwrap();
        assert_eq!(fs::read_to_string(a.join("周报.md")).unwrap(), "local-edit\n");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_remote_blob_is_isolated_without_deleting_remote() {
        let store = MemoryStore::new("missing-blob");
        let key = SyncKey::from_raw([32; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-missing-blob-{}", uuid::Uuid::new_v4()));
        let (a, b) = (root.join("a"), root.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("重要.md"), "important").unwrap();
        sync_folder_for_device(&a, &store, &key, Some("dev-a")).unwrap();

        // 人为删除云端对象内容但保留 manifest 引用
        let hash = sha256_hex(b"important");
        store.delete(&format!("objects/{hash}")).unwrap();

        let rep = sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert_eq!(rep.missing_downloads.len(), 1);
        assert_eq!(rep.missing_downloads[0].label, "重要.md");
        // 下次同步绝不能把缺失误判成 b 删除了该笔记或元数据
        let rep2 = sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert!(!rep2.published);
        let (head, _) = read_manifest(&store, &key).unwrap().unwrap();
        assert!(head.files.values().any(|e| e.hash == hash));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn large_markdown_note_chunks_and_syncs_cleanly() {
        let store = MemoryStore::new("large-md");
        let key = SyncKey::from_raw([33; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-large-md-{}", uuid::Uuid::new_v4()));
        let (a, b) = (root.join("a"), root.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        // 生成不可高度压缩的 >300 KiB 文本，确保加密后远超 256 KiB 单对象上限
        let mut big = String::with_capacity(320 * 1024);
        for i in 0..9000u32 {
            let v = i.wrapping_mul(2654435761);
            big.push_str(&format!("{v:08x}-{:08x}-{:08x}-{:08x}\n", v ^ 0xa5a5_5a5a, v.rotate_left(7), v.rotate_right(11)));
        }
        fs::write(a.join("超长日志.md"), &big).unwrap();
        sync_folder_for_device(&a, &store, &key, Some("dev-a")).unwrap();
        sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert_eq!(fs::read_to_string(b.join("超长日志.md")).unwrap(), big);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gc_reclaims_expired_orphans_while_preserving_live_objects_and_chunks() {
        let store = MemoryStore::new("gc-test");
        let key = SyncKey::from_raw([34; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-gc-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.md"), "v1").unwrap();
        sync_folder_for_device(&root, &store, &key, Some("dev-a")).unwrap();
        let v1_hash = sha256_hex(b"v1");
        assert!(store.exists(&format!("objects/{v1_hash}")).unwrap());

        fs::write(root.join("a.md"), "v2-updated").unwrap();
        sync_folder_for_device(&root, &store, &key, Some("dev-a")).unwrap();
        let v2_hash = sha256_hex(b"v2-updated");
        let (head, _) = read_manifest(&store, &key).unwrap().unwrap();

        // MemoryStore 返回 last_modified = Some(0)，因此 now_secs >= min_age_secs 时 v1 孤儿对象被回收，v2 保留
        let removed = gc_orphan_objects(&store, &key, &head, GC_GRACE_SECS, GC_GRACE_SECS + 10).unwrap();
        assert!(removed >= 1);
        assert!(!store.exists(&format!("objects/{v1_hash}")).unwrap());
        assert!(store.exists(&format!("objects/{v2_hash}")).unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn renaming_markdown_note_preserves_note_id() {
        let store = MemoryStore::new("rename-note");
        let key = SyncKey::from_raw([35; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-rename-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("旧标题.md"), "独特内容").unwrap();
        sync_folder_for_device(&root, &store, &key, Some("dev-a")).unwrap();
        let old_id = Checkpoint::load(&root, store.repository())
            .note_paths
            .into_iter()
            .find(|(_, p)| p == "旧标题.md")
            .unwrap()
            .0;

        fs::rename(root.join("旧标题.md"), root.join("新标题.md")).unwrap();
        sync_folder_for_device(&root, &store, &key, Some("dev-a")).unwrap();
        let new_id = Checkpoint::load(&root, store.repository())
            .note_paths
            .into_iter()
            .find(|(_, p)| p == "新标题.md")
            .unwrap()
            .0;
        assert_eq!(old_id, new_id, "renaming a note should preserve its note_id");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn remote_markdown_rename_moves_file_on_other_device() {
        let store = MemoryStore::new("rename-note-sync");
        let key = SyncKey::from_raw([37; 32]).unwrap();
        let a = std::env::temp_dir().join(format!("qingyu-rename-a-{}", uuid::Uuid::new_v4()));
        let b = std::env::temp_dir().join(format!("qingyu-rename-b-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(a.join("网页剪辑")).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("网页剪辑/Flutter开发者 1.md"), "# Flutter\n内容").unwrap();

        sync_folder_for_device(&a, &store, &key, Some("dev-a")).unwrap();
        sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert!(b.join("网页剪辑/Flutter开发者 1.md").is_file());

        // Device A renames the file without changing its content.
        fs::rename(a.join("网页剪辑/Flutter开发者 1.md"), a.join("网页剪辑/Flutter开发者.md")).unwrap();
        let rep_a = sync_folder_for_device(&a, &store, &key, Some("dev-a")).unwrap();
        assert!(rep_a.published);

        // Device B syncs and moves the local file to the new name.
        let rep_b = sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert_eq!(rep_b.downloaded, 1);
        assert!(b.join("网页剪辑/Flutter开发者.md").is_file());
        assert!(!b.join("网页剪辑/Flutter开发者 1.md").exists());
        assert_eq!(fs::read_to_string(b.join("网页剪辑/Flutter开发者.md")).unwrap(), "# Flutter\n内容");

        // Subsequent sync on Device B is a clean no-op.
        let rep_b2 = sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert_eq!((rep_b2.uploaded, rep_b2.downloaded, rep_b2.published), (0, 0, false));

        fs::remove_dir_all(a).unwrap();
        fs::remove_dir_all(b).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_in_vault_are_skipped_without_failing_sync() {
        let store = MemoryStore::new("skip-symlink");
        let key = SyncKey::from_raw([36; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-symlink-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("ok.md"), "hello").unwrap();
        std::os::unix::fs::symlink(root.join("ok.md"), root.join("link.md")).unwrap();
        let rep = sync_folder_for_device(&root, &store, &key, Some("dev-a")).unwrap();
        assert!(rep.uploaded > 0);
        assert!(rep.skipped_non_md >= 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn one_missing_file_is_left_out_and_the_rest_come() {
        let store = MemoryStore::new("missing-one");
        let key = SyncKey::from_raw([41; 32]).unwrap();
        let a = std::env::temp_dir().join(format!("qingyu-miss-a-{}", uuid::Uuid::new_v4()));
        let b = std::env::temp_dir().join(format!("qingyu-miss-b-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("good-1.md"), "alpha").unwrap();
        fs::write(a.join("good-2.md"), "beta").unwrap();
        fs::write(a.join("broken.md"), "gamma-missing").unwrap();
        sync_folder_for_device(&a, &store, &key, Some("dev-a")).unwrap();

        // Remove only broken.md's blob from remote storage.
        let broken_hash = sha256_hex(b"gamma-missing");
        let broken_obj_key = format!("objects/{broken_hash}");
        let saved_blob = store.objects.lock().unwrap().remove(&broken_obj_key).unwrap();

        let rep = sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert_eq!(rep.downloaded, 2);
        assert!(b.join("good-1.md").is_file() && b.join("good-2.md").is_file());
        assert!(!b.join("broken.md").exists());
        assert_eq!(rep.missing_downloads.len(), 1);
        assert_eq!(rep.missing_downloads[0].label, "broken.md");

        // Next sync during cooldown must NOT delete broken.md from remote!
        let rep2 = sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert!(!rep2.published);
        assert_eq!(rep2.missing_downloads.len(), 1);
        let (head, _) = read_manifest(&store, &key).unwrap().unwrap();
        assert!(head.files.values().any(|e| e.hash == broken_hash), "missing file must remain in remote manifest");

        // Restore the blob on remote and retry manually: broken.md downloads and missing list clears.
        store.objects.lock().unwrap().insert(broken_obj_key, saved_blob);
        let rep3 = sync_folder_for_device_with_progress(&b, &store, &key, Some("dev-b"), true, |_| {}).unwrap();
        assert_eq!(rep3.downloaded, 1);
        assert!(rep3.missing_downloads.is_empty());
        assert_eq!(fs::read_to_string(b.join("broken.md")).unwrap(), "gamma-missing");

        fs::remove_dir_all(a).unwrap();
        fs::remove_dir_all(b).unwrap();
    }

    #[test]
    fn a_round_stopped_for_everything_leaves_no_file_out() {
        struct FailingObjects { inner: MemoryStore }
        impl ObjectStore for FailingObjects {
            fn repository(&self) -> &str { self.inner.repository() }
            fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
                if key == REMOTE_MANIFEST_KEY { return self.inner.get(key); }
                Err("HTTP 503 service unavailable".into())
            }
            fn get_if_changed(&self, key: &str, etag: Option<&str>) -> Result<GetResult, String> {
                self.inner.get_if_changed(key, etag)
            }
            fn exists(&self, key: &str) -> Result<bool, String> { self.inner.exists(key) }
            fn put(&self, key: &str, body: Vec<u8>) -> Result<(), String> { self.inner.put(key, body) }
            fn put_if_absent(&self, key: &str, body: Vec<u8>) -> Result<bool, String> { self.inner.put_if_absent(key, body) }
            fn put_if_match(&self, key: &str, body: Vec<u8>, etag: Option<&str>) -> Result<bool, String> {
                self.inner.put_if_match(key, body, etag)
            }
            fn put_if_match_etag(&self, key: &str, body: Vec<u8>, etag: Option<&str>) -> Result<PutOutcome, String> {
                self.inner.put_if_match_etag(key, body, etag)
            }
            fn delete(&self, key: &str) -> Result<(), String> { self.inner.delete(key) }
        }

        let inner = MemoryStore::new("all-fail");
        let key = SyncKey::from_raw([42; 32]).unwrap();
        let a = std::env::temp_dir().join(format!("qingyu-fail-a-{}", uuid::Uuid::new_v4()));
        let b = std::env::temp_dir().join(format!("qingyu-fail-b-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("file.xml"), "<doc><p>hi</p></doc>").unwrap();
        sync_folder_for_device(&a, &inner, &key, Some("dev-a")).unwrap();

        let failing = FailingObjects { inner };
        let err = sync_folder_for_device(&b, &failing, &key, Some("dev-b")).unwrap_err();
        assert!(err.contains("503"));
        let cp = Checkpoint::load(&b, failing.repository());
        assert!(cp.missing_downloads.is_empty(), "global outage must not mark files missing");

        fs::remove_dir_all(a).unwrap();
        fs::remove_dir_all(b).unwrap();
    }

    #[test]
    fn a_left_out_file_removed_remotely_is_forgotten() {
        let store = MemoryStore::new("missing-removed");
        let key = SyncKey::from_raw([43; 32]).unwrap();
        let a = std::env::temp_dir().join(format!("qingyu-rm-a-{}", uuid::Uuid::new_v4()));
        let b = std::env::temp_dir().join(format!("qingyu-rm-b-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("stay.md"), "stay").unwrap();
        fs::write(a.join("gone.md"), "gone-soon").unwrap();
        sync_folder_for_device(&a, &store, &key, Some("dev-a")).unwrap();

        let gone_hash = sha256_hex(b"gone-soon");
        store.objects.lock().unwrap().remove(&format!("objects/{gone_hash}"));
        let rep = sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert_eq!(rep.missing_downloads.len(), 1);

        // Device A deletes gone.md and syncs.
        fs::remove_file(a.join("gone.md")).unwrap();
        sync_folder_for_device(&a, &store, &key, Some("dev-a")).unwrap();

        // Device B syncs and forgets the removed missing file.
        let rep2 = sync_folder_for_device(&b, &store, &key, Some("dev-b")).unwrap();
        assert!(rep2.missing_downloads.is_empty());
        assert!(Checkpoint::load(&b, store.repository()).missing_downloads.is_empty());

        fs::remove_dir_all(a).unwrap();
        fs::remove_dir_all(b).unwrap();
    }

    fn md_names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".md")).collect();
        v.sort();
        v
    }

    fn remote_note_count(store: &MemoryStore, key: &SyncKey) -> usize {
        read_manifest(store, key).unwrap().unwrap().0.files.keys().filter(|k| parse_note_id(k).is_some()).count()
    }

    #[test]
    fn a_fresh_device_with_the_same_notes_claims_them_instead_of_duplicating() {
        let store = MemoryStore::new("claim");
        let key = SyncKey::from_raw([11; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        let (a, b) = (root.join("a"), root.join("b"));
        for d in [&a, &b] {
            fs::create_dir_all(d).unwrap();
            fs::write(d.join("一.md"), "同样的内容").unwrap();
            fs::write(d.join("二.md"), "另一篇").unwrap();
        }
        sync_folder_for_device(&a, &store, &key, Some("A")).unwrap();
        let ids_before = read_manifest(&store, &key).unwrap().unwrap().0.files.keys().filter(|k| parse_note_id(k).is_some()).cloned().collect::<Vec<_>>();
        sync_folder_for_device(&b, &store, &key, Some("B")).unwrap();
        assert_eq!(remote_note_count(&store, &key), 2);
        let ids_after = read_manifest(&store, &key).unwrap().unwrap().0.files.keys().filter(|k| parse_note_id(k).is_some()).cloned().collect::<Vec<_>>();
        assert_eq!(ids_before, ids_after);
        sync_folder_for_device(&a, &store, &key, Some("A")).unwrap();
        assert_eq!(md_names(&a), ["一.md", "二.md"]);
        assert_eq!(md_names(&b), ["一.md", "二.md"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn markdown_attachments_from_the_app_stay_in_assets() {
        let store = MemoryStore::new("md-attachment");
        let key = SyncKey::from_raw([12; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        let (a, b) = (root.join("a"), root.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::write(a.join("n.md"), "正文").unwrap();
        sync_folder_for_device(&a, &store, &key, Some("A")).unwrap();
        // 轻羽 App 传上来的 .attachments 里的 Markdown 和纯文本附件
        let (mut head, etag) = read_manifest(&store, &key).unwrap().unwrap();
        for rel in [".attachments/说明.md", ".attachments/附录.txt"] {
            let body = format!("{rel} 的内容").into_bytes();
            let hash = sha256_hex(&body);
            crate::remote::qingyu::protocol::upload_remote_bytes(&store, &key, &hash, &body, true).unwrap();
            head.files.insert(asset_path(rel), Entry { hash, size: body.len() as u64, mtime: now_ms(), kind: "file".into(), extra: BTreeMap::new() });
        }
        head.snapshot_id = uuid::Uuid::new_v4().to_string();
        assert!(publish_manifest(&store, &key, &head, etag.as_deref()).unwrap());
        for _ in 0..2 {
            sync_folder_for_device(&b, &store, &key, Some("B")).unwrap();
            sync_folder_for_device(&a, &store, &key, Some("A")).unwrap();
        }
        let files = read_manifest(&store, &key).unwrap().unwrap().0.files;
        for rel in [".attachments/说明.md", ".attachments/附录.txt"] {
            assert!(files.contains_key(&asset_path(rel)), "{rel}");
            assert!(!files.contains_key(&qy_file_path(rel)), "{rel}");
            assert!(b.join(rel).is_file() && a.join(rel).is_file(), "{rel}");
        }
        // 本机改了也照样走 assets/
        fs::write(b.join(".attachments/说明.md"), "改过").unwrap();
        sync_folder_for_device(&b, &store, &key, Some("B")).unwrap();
        sync_folder_for_device(&a, &store, &key, Some("A")).unwrap();
        assert_eq!(fs::read_to_string(a.join(".attachments/说明.md")).unwrap(), "改过");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_rename_and_a_move_made_on_two_devices_both_survive() {
        let store = MemoryStore::new("meta-merge");
        let key = SyncKey::from_raw([13; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        let (a, b) = (root.join("a"), root.join("b"));
        fs::create_dir_all(a.join("子")).unwrap();
        fs::write(a.join("子/占位.md"), "x").unwrap();
        fs::write(a.join("原名.md"), "正文").unwrap();
        sync_folder_for_device(&a, &store, &key, Some("A")).unwrap();
        sync_folder_for_device(&b, &store, &key, Some("B")).unwrap();
        fs::rename(a.join("原名.md"), a.join("新名.md")).unwrap();
        fs::rename(b.join("原名.md"), b.join("子/原名.md")).unwrap();
        sync_folder_for_device(&a, &store, &key, Some("A")).unwrap();
        sync_folder_for_device(&b, &store, &key, Some("B")).unwrap();
        sync_folder_for_device(&a, &store, &key, Some("A")).unwrap();
        for d in [&a, &b] {
            assert!(d.join("子/新名.md").is_file(), "{}", d.display());
            assert_eq!(md_names(d), Vec::<String>::new());
            assert_eq!(md_names(&d.join("子")), ["占位.md", "新名.md"]);
        }
        // 再来一轮不该有任何改动
        assert!(!sync_folder_for_device(&b, &store, &key, Some("B")).unwrap().published);
        assert!(!sync_folder_for_device(&a, &store, &key, Some("A")).unwrap().published);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn meta_fields_merge_by_side() {
        let base = br#"{"id":"n","title":"a","pinned":false,"folderId":"f"}"#;
        let local = br#"{"id":"n","title":"b","pinned":false,"folderId":"f"}"#;
        let remote = br#"{"id":"n","title":"a","pinned":true,"folderId":"g","x":1}"#;
        let merged: serde_json::Value = serde_json::from_slice(&merge_meta_json(Some(base), local, remote).unwrap()).unwrap();
        assert_eq!(merged, serde_json::json!({"id":"n","title":"b","pinned":true,"folderId":"g","x":1}));
        // 没有基线时两边不同的字段取云端，本机独有的字段留着
        let merged: serde_json::Value = serde_json::from_slice(&merge_meta_json(None, br#"{"title":"b","y":2}"#, br#"{"title":"a"}"#).unwrap()).unwrap();
        assert_eq!(merged, serde_json::json!({"title":"a","y":2}));
        assert!(merge_meta_json(None, b"[]", b"{}").is_none());
    }

    #[test]
    fn repeated_remote_edits_during_unresolved_conflict_replace_stale_copy() {
        let store = MemoryStore::new("conflict-dedup");
        let key = SyncKey::from_raw([14; 32]).unwrap();
        let root = std::env::temp_dir().join(format!("qingyu-sync-test-{}", uuid::Uuid::new_v4()));
        let (a, b) = (root.join("a"), root.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("文稿.xml"), "<title>文稿</title>\n<p>v0</p>\n").unwrap();
        sync_folder_for_device(&a, &store, &key, Some("A")).unwrap();
        sync_folder_for_device(&b, &store, &key, Some("B")).unwrap();

        // 两端同时改同一段落触发冲突，随后 A 端连续保存 3 次
        fs::write(b.join("文稿.xml"), "<title>文稿</title>\n<p>local-edit</p>\n").unwrap();
        for n in 1..=3 {
            fs::write(a.join("文稿.xml"), format!("<title>文稿</title>\n<p>remote-{n}</p>\n")).unwrap();
            sync_folder_for_device(&a, &store, &key, Some("A")).unwrap();
            sync_folder_for_device(&b, &store, &key, Some("B")).unwrap();
            let conflicts = scan_conflicts(&b);
            assert_eq!(conflicts.len(), 1, "round {n}: {conflicts:?}");
            assert!(
                fs::read_to_string(b.join(&conflicts[0].conflict_rel))
                    .unwrap()
                    .contains(&format!("remote-{n}"))
            );
        }

        // 若用户手动编辑了当前冲突副本，下次远端再改时保留用户改过的副本，不丢失内容
        let edited = scan_conflicts(&b)[0].conflict_rel.clone();
        fs::write(b.join(&edited), "<title>文稿</title>\n<p>user-edited-conflict</p>\n").unwrap();
        fs::write(a.join("文稿.xml"), "<title>文稿</title>\n<p>remote-4</p>\n").unwrap();
        sync_folder_for_device(&a, &store, &key, Some("A")).unwrap();
        sync_folder_for_device(&b, &store, &key, Some("B")).unwrap();
        let conflicts = scan_conflicts(&b);
        assert_eq!(conflicts.len(), 2, "{conflicts:?}");
        assert!(b.join(&edited).is_file());
        fs::remove_dir_all(root).unwrap();
    }
}
