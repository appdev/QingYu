//! mdsync 核心同步协议：manifest CAS、加密对象/分块读写、三路差异比较与无冲突行级三路合并。

use super::{
    crypto::{fastcdc_chunks, sha256_hex, SyncKey, CHUNK_THRESHOLD, REMOTE_MANIFEST_KEY},
    s3::{GetResult, ObjectStore},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub hash: String,
    pub size: u64,
    pub mtime: f64,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

fn default_kind() -> String {
    "file".to_owned()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Head {
    pub version: u8,
    pub vault_id: String,
    pub snapshot_id: String,
    pub parent_snapshot_id: Option<String>,
    pub device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    pub created_at: f64,
    pub files: BTreeMap<String, Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folders: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_generations: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authors: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SyncState {
    pub device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    pub vault_id: Option<String>,
    pub baseline: Option<Head>,
    #[serde(default)]
    pub hash_cache: BTreeMap<String, serde_json::Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl SyncState {
    pub fn fresh() -> Self {
        Self {
            device_id: uuid::Uuid::new_v4().to_string(),
            device_name: Some("轻羽 QingYu".into()),
            vault_id: None,
            baseline: None,
            hash_cache: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Default)]
pub struct Diff {
    pub local_changes: Vec<String>,
    pub remote_changes: Vec<String>,
    pub converged: Vec<String>,
    pub conflicts: Vec<Conflict>,
}

#[derive(Clone, Debug)]
pub struct Conflict {
    pub path: String,
    pub baseline_hash: Option<String>,
    pub local_hash: Option<String>,
    pub remote_hash: Option<String>,
}

/// 三路比较 baseline / local / remote。
pub fn compare_files(
    baseline: Option<&Head>,
    local: &BTreeMap<String, Entry>,
    remote: Option<&Head>,
) -> Diff {
    let mut all_paths = HashSet::<&str>::new();
    if let Some(b) = baseline {
        for k in b.files.keys() {
            all_paths.insert(k.as_str());
        }
    }
    for k in local.keys() {
        all_paths.insert(k.as_str());
    }
    if let Some(r) = remote {
        for k in r.files.keys() {
            all_paths.insert(k.as_str());
        }
    }

    let mut sorted: Vec<&str> = all_paths.into_iter().collect();
    sorted.sort_unstable();

    let mut diff = Diff::default();
    for path in sorted {
        let b = baseline.and_then(|h| h.files.get(path)).map(|e| e.hash.as_str());
        let l = local.get(path).map(|e| e.hash.as_str());
        let r = remote.and_then(|h| h.files.get(path)).map(|e| e.hash.as_str());

        if l == r {
            if b != r && remote.is_some() {
                diff.converged.push(path.to_owned());
            }
        } else if l == b {
            // 本地相对基线未变，远端变了
            diff.remote_changes.push(path.to_owned());
        } else if r == b {
            // 远端相对基线未变，本地变了
            diff.local_changes.push(path.to_owned());
        } else {
            // 两边都改了且内容不同
            diff.conflicts.push(Conflict {
                path: path.to_owned(),
                baseline_hash: b.map(ToOwned::to_owned),
                local_hash: l.map(ToOwned::to_owned),
                remote_hash: r.map(ToOwned::to_owned),
            });
        }
    }
    diff
}

pub fn advance_baseline_for_paths(
    previous: Option<&Head>,
    remote: &Head,
    paths: &HashSet<String>,
) -> Head {
    let mut base = previous.cloned().unwrap_or_else(|| Head {
        version: remote.version,
        vault_id: remote.vault_id.clone(),
        snapshot_id: remote.snapshot_id.clone(),
        parent_snapshot_id: remote.parent_snapshot_id.clone(),
        device_id: remote.device_id.clone(),
        device_name: remote.device_name.clone(),
        created_at: remote.created_at,
        files: BTreeMap::new(),
        folders: None,
        reset_generations: remote.reset_generations.clone(),
        authors: remote.authors.clone(),
    });
    base.vault_id = remote.vault_id.clone();
    for path in paths {
        if let Some(entry) = remote.files.get(path) {
            base.files.insert(path.clone(), entry.clone());
        } else {
            base.files.remove(path);
        }
    }
    base
}

// ---------- 远端对象 & 清单读写 ----------

pub async fn read_manifest<S: ObjectStore>(
    store: &S,
    key: &SyncKey,
) -> Result<Option<(Head, Option<String>)>, String> {
    match store.get_if_changed(REMOTE_MANIFEST_KEY, None).await? {
        GetResult::Absent | GetResult::Unchanged => Ok(None),
        GetResult::Found { body, etag } => {
            let plain = key.decrypt_blob(&body)?;
            let head: Head = serde_json::from_slice(&plain)
                .map_err(|_| "远端同步清单格式无效".to_owned())?;
            if head.version > 3 {
                return Err(format!("远端同步清单版本 {} 高于当前支持版本", head.version));
            }
            Ok(Some((head, etag)))
        }
    }
}

pub async fn publish_manifest<S: ObjectStore>(
    store: &S,
    key: &SyncKey,
    head: &Head,
    expected_etag: Option<&str>,
) -> Result<bool, String> {
    let body = key.encrypt_manifest(head)?;
    store.put_if_match(REMOTE_MANIFEST_KEY, body, expected_etag).await
}

pub async fn load_remote_bytes<S: ObjectStore>(
    store: &S,
    key: &SyncKey,
    hash: &str,
    size_hint: Option<u64>,
) -> Result<Option<Vec<u8>>, String> {
    let obj_key = format!("objects/{hash}");
    let rec_key = format!("recipes/{hash}");
    let order = if size_hint.is_some_and(|s| s as usize >= CHUNK_THRESHOLD) {
        [rec_key.as_str(), obj_key.as_str()]
    } else {
        [obj_key.as_str(), rec_key.as_str()]
    };

    let mut found: Option<(&str, Vec<u8>)> = None;
    for candidate in order {
        if let Some(blob) = store.get(candidate).await? {
            found = Some((candidate, blob));
            break;
        }
    }
    let Some((storage_key, blob)) = found else {
        return Ok(None);
    };

    let plain = if blob.first() == Some(&3) {
        let (header, payload) = key.decrypt_described(&blob)?;
        if let Some(chunks) = header.get("chunks").and_then(|v| v.as_array()) {
            if !payload.is_empty() {
                return Err("远端分块清单格式无效".into());
            }
            let mut assembled = Vec::with_capacity(size_hint.unwrap_or(0) as usize);
            for item in chunks {
                let arr = item.as_array().ok_or("远端分块条目无效")?;
                let cid = arr
                    .first()
                    .and_then(|v| v.as_str())
                    .ok_or("远端分块 ID 无效")?;
                let chunk_blob = store
                    .get(&format!("chunks/{cid}"))
                    .await?
                    .ok_or_else(|| format!("远端分块缺失：{cid}"))?;
                let chunk_plain = key.decrypt_blob(&chunk_blob)?;
                assembled.extend_from_slice(&chunk_plain);
            }
            assembled
        } else {
            if storage_key.starts_with("recipes/") {
                return Err("远端分块清单缺少 chunks 字段".into());
            }
            payload
        }
    } else {
        if storage_key.starts_with("recipes/") {
            return Err("远端分块清单版本无效".into());
        }
        key.decrypt_blob(&blob)?
    };

    if sha256_hex(&plain) != hash {
        return Err(format!("远端对象哈希校验失败：{hash}"));
    }
    Ok(Some(plain))
}

pub async fn load_remote_text<S: ObjectStore>(
    store: &S,
    key: &SyncKey,
    hash: &str,
) -> Result<Option<String>, String> {
    let Some(bytes) = load_remote_bytes(store, key, hash, None).await? else {
        return Ok(None);
    };
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "远端文本文件 UTF-8 编码无效".to_owned())
}

pub async fn upload_remote_bytes<S: ObjectStore>(
    store: &S,
    key: &SyncKey,
    hash: &str,
    bytes: &[u8],
    allow_chunking: bool,
) -> Result<(), String> {
    let max_whole = store.max_whole_object_bytes();
    let should_chunk = allow_chunking && bytes.len() >= CHUNK_THRESHOLD;
    if should_chunk {
        return upload_chunked(store, key, hash, bytes).await;
    }
    let encrypted = key.encrypt_object(bytes)?;
    if max_whole.is_some_and(|limit| encrypted.len() > limit) {
        if allow_chunking {
            return upload_chunked(store, key, hash, bytes).await;
        }
        return Err("无法将加密对象分片至云存储大小限制".into());
    }
    store.put(&format!("objects/{hash}"), encrypted).await
}

async fn upload_chunked<S: ObjectStore>(
    store: &S,
    key: &SyncKey,
    hash: &str,
    bytes: &[u8],
) -> Result<(), String> {
    let chunks = fastcdc_chunks(bytes);
    let mut manifest_chunks = Vec::with_capacity(chunks.len());
    let mut uploaded = HashSet::new();
    for chunk in chunks {
        let cid = key.chunk_id(chunk);
        manifest_chunks.push(serde_json::json!([cid, chunk.len()]));
        if uploaded.insert(cid.clone()) {
            let chunk_key = format!("chunks/{cid}");
            if !store.exists(&chunk_key).await? {
                let enc = key.encrypt_object(chunk)?;
                store.put(&chunk_key, enc).await?;
            }
        }
    }
    let header = serde_json::json!({ "chunks": manifest_chunks });
    let recipe_blob = key.encrypt_described(&header, &[])?;
    store.put(&format!("recipes/{hash}"), recipe_blob).await
}

// ---------- 三路行级无冲突合并 ----------

fn split_lines_keep_ending(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            lines.push(&text[start..=i]);
            start = i + 1;
        }
        i += 1;
    }
    if start < bytes.len() {
        lines.push(&text[start..]);
    }
    lines
}

#[derive(Debug, Clone)]
struct EditHunk {
    base_start: usize,
    base_end: usize,
    replacement: Vec<String>,
}

/// 计算 `base -> target` 的行级编辑块（LCS DP，适合常规 Markdown 笔记；超大文件退回冲突副本以保安全）。
fn diff_lines(base: &[&str], target: &[&str]) -> Option<Vec<EditHunk>> {
    // 跳过公共前后缀，大幅缩小矩阵
    let mut prefix = 0usize;
    while prefix < base.len() && prefix < target.len() && base[prefix] == target[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < base.len() - prefix
        && suffix < target.len() - prefix
        && base[base.len() - 1 - suffix] == target[target.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let a = &base[prefix..base.len() - suffix];
    let b = &target[prefix..target.len() - suffix];
    if a.is_empty() && b.is_empty() {
        return Some(Vec::new());
    }
    // 防止极端大文本内存暴涨
    if a.len().saturating_mul(b.len()) > 4_000_000 {
        return None;
    }
    let m = a.len();
    let n = b.len();
    let mut dp = vec![0u32; (m + 1) * (n + 1)];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i * (n + 1) + j] = if a[i] == b[j] {
                dp[(i + 1) * (n + 1) + (j + 1)] + 1
            } else {
                dp[(i + 1) * (n + 1) + j].max(dp[i * (n + 1) + (j + 1)])
            };
        }
    }
    let mut hunks = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < m || j < n {
        if i < m && j < n && a[i] == b[j] {
            i += 1;
            j += 1;
        } else {
            let a_start = i;
            let b_start = j;
            while i < m || j < n {
                if i < m && j < n && a[i] == b[j] {
                    break;
                }
                if i < m && (j == n || dp[(i + 1) * (n + 1) + j] >= dp[i * (n + 1) + (j + 1)]) {
                    i += 1;
                } else {
                    j += 1;
                }
            }
            hunks.push(EditHunk {
                base_start: prefix + a_start,
                base_end: prefix + i,
                replacement: b[b_start..j].iter().map(|s| (*s).to_owned()).collect(),
            });
        }
    }
    Some(hunks)
}

/// 三路合并：若本地和远端修改互不重叠（或做了完全相同的修改），返回合并结果；有重叠冲突时返回 `None`。
pub fn three_way_merge(base: &str, local: &str, remote: &str) -> Option<String> {
    if local == remote {
        return Some(local.to_owned());
    }
    if local == base {
        return Some(remote.to_owned());
    }
    if remote == base {
        return Some(local.to_owned());
    }
    let base_lines = split_lines_keep_ending(base);
    let local_lines = split_lines_keep_ending(local);
    let remote_lines = split_lines_keep_ending(remote);

    let local_hunks = diff_lines(&base_lines, &local_lines)?;
    let remote_hunks = diff_lines(&base_lines, &remote_lines)?;

    // 检查是否有重叠或相邻插入冲突
    let mut merged_hunks: Vec<EditHunk> = Vec::new();
    let (mut li, mut ri) = (0usize, 0usize);
    while li < local_hunks.len() && ri < remote_hunks.len() {
        let lh = &local_hunks[li];
        let rh = &remote_hunks[ri];
        if lh.base_end < rh.base_start
            || (lh.base_end == rh.base_start
                && lh.base_start < lh.base_end
                && rh.base_start < rh.base_end)
        {
            merged_hunks.push(lh.clone());
            li += 1;
        } else if rh.base_end < lh.base_start
            || (rh.base_end == lh.base_start
                && rh.base_start < rh.base_end
                && lh.base_start < lh.base_end)
        {
            merged_hunks.push(rh.clone());
            ri += 1;
        } else if lh.base_start == rh.base_start
            && lh.base_end == rh.base_end
            && lh.replacement == rh.replacement
        {
            merged_hunks.push(lh.clone());
            li += 1;
            ri += 1;
        } else {
            return None;
        }
    }
    merged_hunks.extend_from_slice(&local_hunks[li..]);
    merged_hunks.extend_from_slice(&remote_hunks[ri..]);

    let mut out = String::with_capacity(local.len().max(remote.len()));
    let mut cursor = 0usize;
    for hunk in merged_hunks {
        for line in &base_lines[cursor..hunk.base_start] {
            out.push_str(line);
        }
        for line in &hunk.replacement {
            out.push_str(line);
        }
        cursor = hunk.base_end;
    }
    for line in &base_lines[cursor..] {
        out.push_str(line);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_way_merge_merges_non_overlapping_and_rejects_overlap() {
        let base = "# 标题\r\n\r\n第一段\r\n\r\n第二段\r\n\r\n第三段\r\n";
        let local = base.replace("第一段", "本地第一段");
        let remote = base.replace("第三段", "远端第三段");
        let merged = three_way_merge(base, &local, &remote).unwrap();
        assert!(merged.contains("本地第一段"));
        assert!(merged.contains("远端第三段"));

        let overlap_l = base.replace("第二段", "LOCAL");
        let overlap_r = base.replace("第二段", "REMOTE");
        assert!(three_way_merge(base, &overlap_l, &overlap_r).is_none());
    }
}
