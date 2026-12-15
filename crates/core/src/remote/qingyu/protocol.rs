//! 轻羽 mdsync 核心同步协议（同步版）：manifest CAS、加密对象/分块读写、三路差异比较与行级三路合并。

use super::{
    crypto::{fastcdc_chunks, sha256_hex, SyncKey, CHUNK_THRESHOLD, REMOTE_MANIFEST_KEY},
    s3::{GetResult, ObjectStore, PutOutcome},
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
            diff.remote_changes.push(path.to_owned());
        } else if r == b {
            diff.local_changes.push(path.to_owned());
        } else {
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

// ---------- 远端对象 & 清单读写 ----------

pub fn read_manifest<S: ObjectStore + ?Sized>(
    store: &S,
    key: &SyncKey,
) -> Result<Option<(Head, Option<String>)>, String> {
    match store.get_if_changed(REMOTE_MANIFEST_KEY, None)? {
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

pub fn publish_manifest<S: ObjectStore + ?Sized>(
    store: &S,
    key: &SyncKey,
    head: &Head,
    expected_etag: Option<&str>,
) -> Result<bool, String> {
    Ok(matches!(publish_manifest_etag(store, key, head, expected_etag)?, PutOutcome::Stored { .. }))
}

pub fn publish_manifest_etag<S: ObjectStore + ?Sized>(
    store: &S,
    key: &SyncKey,
    head: &Head,
    expected_etag: Option<&str>,
) -> Result<PutOutcome, String> {
    let body = key.encrypt_manifest(head)?;
    store.put_if_match_etag(REMOTE_MANIFEST_KEY, body, expected_etag)
}

/// 若 `recipes/{hash}` 存在，解析并返回其中引用的所有分块 ID（用于云端垃圾回收可达性分析）。
pub fn recipe_chunk_ids<S: ObjectStore + ?Sized>(
    store: &S,
    key: &SyncKey,
    hash: &str,
) -> Result<Option<Vec<String>>, String> {
    let Some(blob) = store.get(&format!("recipes/{hash}"))? else {
        return Ok(None);
    };
    let (header, payload) = key.decrypt_described(&blob)?;
    if !payload.is_empty() {
        return Err("远端分块清单格式无效".into());
    }
    let chunks = header
        .get("chunks")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "远端分块清单缺少 chunks 字段".to_owned())?;
    let mut ids = Vec::with_capacity(chunks.len());
    for item in chunks {
        let cid = item
            .as_array()
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .ok_or_else(|| "远端分块 ID 无效".to_owned())?;
        ids.push(cid.to_owned());
    }
    Ok(Some(ids))
}

pub fn load_remote_bytes<S: ObjectStore + ?Sized>(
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
        if let Some(blob) = store.get(candidate)? {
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
                    .get(&format!("chunks/{cid}"))?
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

pub fn load_remote_text<S: ObjectStore + ?Sized>(
    store: &S,
    key: &SyncKey,
    hash: &str,
) -> Result<Option<String>, String> {
    let Some(bytes) = load_remote_bytes(store, key, hash, None)? else {
        return Ok(None);
    };
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "远端文本文件 UTF-8 编码无效".to_owned())
}

pub fn upload_remote_bytes<S: ObjectStore + ?Sized>(
    store: &S,
    key: &SyncKey,
    hash: &str,
    bytes: &[u8],
    allow_chunking: bool,
) -> Result<(), String> {
    let max_whole = store.max_whole_object_bytes();
    let should_chunk = allow_chunking && bytes.len() >= CHUNK_THRESHOLD;
    if should_chunk {
        return upload_chunked(store, key, hash, bytes);
    }
    let encrypted = key.encrypt_object(bytes)?;
    if max_whole.is_some_and(|limit| encrypted.len() > limit) {
        if allow_chunking {
            return upload_chunked(store, key, hash, bytes);
        }
        return Err("无法将加密对象分片至云存储大小限制".into());
    }
    store.put(&format!("objects/{hash}"), encrypted)
}

fn upload_chunked<S: ObjectStore + ?Sized>(
    store: &S,
    key: &SyncKey,
    hash: &str,
    bytes: &[u8],
) -> Result<(), String> {
    let chunks = fastcdc_chunks(bytes);
    let mut manifest_chunks = Vec::with_capacity(chunks.len());
    let mut seen = HashSet::new();
    let mut unique: Vec<(String, &[u8])> = Vec::new();
    for chunk in chunks {
        let cid = key.chunk_id(chunk);
        manifest_chunks.push(serde_json::json!([cid, chunk.len()]));
        if seen.insert(cid.clone()) {
            unique.push((cid, chunk));
        }
    }
    // 并发检查已存在的分块，再批量授权并上传缺失分块，避免逐块 4 RTT 串行瓶颈
    let mut missing: Vec<(String, Vec<u8>)> = Vec::new();
    if unique.len() == 1 {
        let (cid, chunk) = &unique[0];
        let chunk_key = format!("chunks/{cid}");
        if !store.exists(&chunk_key)? {
            missing.push((chunk_key, key.encrypt_object(chunk)?));
        }
    } else if !unique.is_empty() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Mutex;
        let next = AtomicUsize::new(0);
        let failed = AtomicBool::new(false);
        let first_err: Mutex<Option<String>> = Mutex::new(None);
        let to_upload: Mutex<Vec<(String, Vec<u8>)>> = Mutex::new(Vec::new());
        let workers = unique.len().min(store.concurrent_reqs().clamp(1, 8));
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    if failed.load(Ordering::Relaxed) {
                        break;
                    }
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    let Some((cid, chunk)) = unique.get(idx) else { break };
                    let chunk_key = format!("chunks/{cid}");
                    match store.exists(&chunk_key) {
                        Ok(true) => {}
                        Ok(false) => match key.encrypt_object(chunk) {
                            Ok(enc) => to_upload.lock().unwrap().push((chunk_key, enc)),
                            Err(e) => {
                                failed.store(true, Ordering::Relaxed);
                                let mut slot = first_err.lock().unwrap();
                                if slot.is_none() { *slot = Some(e); }
                                break;
                            }
                        },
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
        if let Some(err) = first_err.into_inner().unwrap() {
            return Err(err);
        }
        missing = to_upload.into_inner().unwrap();
    }
    if !missing.is_empty() {
        store.put_batch(missing)?;
    }
    let header = serde_json::json!({ "chunks": manifest_chunks });
    let recipe_blob = key.encrypt_described(&header, &[])?;
    store.put(&format!("recipes/{hash}"), recipe_blob)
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

/// 使用 Myers $O((n + m) \cdot D)$ 差分算法生成编辑块，避免大文档 $O(n \cdot m)$ 内存爆炸与误判冲突。
fn diff_lines(base: &[&str], target: &[&str]) -> Option<Vec<EditHunk>> {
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
    let b_mid = &base[prefix..base.len() - suffix];
    let t_mid = &target[prefix..target.len() - suffix];
    if b_mid.is_empty() && t_mid.is_empty() {
        return Some(Vec::new());
    }

    let n = b_mid.len();
    let m = t_mid.len();
    const MAX_EDIT_DISTANCE: usize = 1024;
    let max_d = (n + m).min(MAX_EDIT_DISTANCE);
    let offset = max_d as isize;
    let mut v = vec![0u32; 2 * max_d + 1];
    let mut trace: Vec<Vec<u32>> = Vec::new();
    let mut found_d: Option<usize> = None;

    'outer: for d in 0..=max_d {
        let d_isize = d as isize;
        let lo = (offset - d_isize) as usize;
        let hi = (offset + d_isize) as usize;
        trace.push(v[lo..=hi].to_vec());
        let mut k = -d_isize;
        while k <= d_isize {
            let k_idx = (offset + k) as usize;
            let mut x = if k == -d_isize || (k != d_isize && v[k_idx - 1] < v[k_idx + 1]) {
                v[k_idx + 1] as usize
            } else {
                v[k_idx - 1] as usize + 1
            };
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && b_mid[x] == t_mid[y] {
                x += 1;
                y += 1;
            }
            v[k_idx] = x as u32;
            if x >= n && y >= m {
                found_d = Some(d);
                break 'outer;
            }
            k += 2;
        }
    }

    let d_final = found_d?;
    // 回溯最短编辑脚本（Delete(base_idx) / Insert(base_idx, line)）
    enum Op {
        Delete(usize),
        Insert(usize, usize),
    }
    let mut ops: Vec<Op> = Vec::with_capacity(d_final);
    let mut x = n;
    let mut y = m;
    for d in (1..=d_final).rev() {
        let prev = &trace[d];
        let d_isize = d as isize;
        let prev_get = |kk: isize| -> usize { prev[(kk + d_isize) as usize] as usize };
        let k = x as isize - y as isize;
        let prev_k = if k == -d_isize || (k != d_isize && prev_get(k - 1) < prev_get(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = prev_get(prev_k);
        let prev_y = (prev_x as isize - prev_k) as usize;
        let (x_mid, y_mid) = if prev_k == k + 1 {
            (prev_x, prev_y + 1)
        } else {
            (prev_x + 1, prev_y)
        };
        while x > x_mid && y > y_mid {
            x -= 1;
            y -= 1;
        }
        if prev_k == k + 1 {
            ops.push(Op::Insert(prev_x, prev_y));
        } else {
            ops.push(Op::Delete(prev_x));
        }
        x = prev_x;
        y = prev_y;
    }
    ops.reverse();

    let mut hunks: Vec<EditHunk> = Vec::new();
    for op in ops {
        match op {
            Op::Delete(bx) => {
                let pos = prefix + bx;
                if let Some(last) = hunks.last_mut()
                    && last.base_end == pos
                {
                    last.base_end = pos + 1;
                } else {
                    hunks.push(EditHunk { base_start: pos, base_end: pos + 1, replacement: Vec::new() });
                }
            }
            Op::Insert(bx, ty) => {
                let pos = prefix + bx;
                if let Some(last) = hunks.last_mut()
                    && last.base_end == pos
                {
                    last.replacement.push(t_mid[ty].to_string());
                } else {
                    hunks.push(EditHunk {
                        base_start: pos,
                        base_end: pos,
                        replacement: vec![t_mid[ty].to_string()],
                    });
                }
            }
        }
    }
    Some(hunks)
}

/// 若两边修改无重叠行，则返回自动合并后的文本；存在冲突则返回 `None`。
pub fn three_way_merge(base: &str, local: &str, remote: &str) -> Option<String> {
    if local == remote {
        return Some(local.to_string());
    }
    if local == base {
        return Some(remote.to_string());
    }
    if remote == base {
        return Some(local.to_string());
    }
    let b = split_lines_keep_ending(base);
    let l = split_lines_keep_ending(local);
    let r = split_lines_keep_ending(remote);
    let lh = diff_lines(&b, &l)?;
    let rh = diff_lines(&b, &r)?;

    let mut out = String::new();
    let mut cursor = 0usize;
    let mut li = 0usize;
    let mut ri = 0usize;
    while li < lh.len() || ri < rh.len() {
        let take_left = match (lh.get(li), rh.get(ri)) {
            (Some(a), Some(c)) => {
                let overlap = (a.base_start < c.base_end && c.base_start < a.base_end)
                    || (a.base_start == a.base_end
                        && a.base_start >= c.base_start
                        && a.base_start <= c.base_end)
                    || (c.base_start == c.base_end
                        && c.base_start >= a.base_start
                        && c.base_start <= a.base_end);
                if overlap {
                    if a.base_start == c.base_start
                        && a.base_end == c.base_end
                        && a.replacement == c.replacement
                    {
                        if a.base_start < cursor {
                            return None;
                        }
                        for line in &b[cursor..a.base_start] {
                            out.push_str(line);
                        }
                        for line in &a.replacement {
                            out.push_str(line);
                        }
                        cursor = a.base_end;
                        li += 1;
                        ri += 1;
                        continue;
                    }
                    return None;
                }
                (a.base_start, a.base_end) < (c.base_start, c.base_end)
            }
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        let hunk = if take_left {
            let h = &lh[li];
            li += 1;
            h
        } else {
            let h = &rh[ri];
            ri += 1;
            h
        };
        if hunk.base_start < cursor {
            return None;
        }
        for line in &b[cursor..hunk.base_start] {
            out.push_str(line);
        }
        for line in &hunk.replacement {
            out.push_str(line);
        }
        cursor = hunk.base_end;
    }
    for line in &b[cursor..] {
        out.push_str(line);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_way_merge_handles_insertion_at_modified_line_without_panicking() {
        let base = "a\nb\n";
        let ins = "x\na\nb\n";
        let mod0 = "A\nb\n";
        assert_eq!(three_way_merge(base, ins, mod0), None);
        assert_eq!(three_way_merge(base, mod0, ins), None);
        // Same insertion on both sides converges cleanly.
        assert_eq!(three_way_merge(base, ins, ins).as_deref(), Some(ins));
        // Non-overlapping insertion at line 0 and modification at line 1 merges cleanly.
        assert_eq!(
            three_way_merge("a\nb\nc\n", "x\na\nb\nc\n", "a\nb\nC\n").as_deref(),
            Some("x\na\nb\nC\n")
        );
    }

    #[test]
    fn three_way_merge_handles_large_files_with_distant_edits() {
        let mut lines: Vec<String> = (0..2000).map(|i| format!("line {i}\n")).collect();
        let base = lines.concat();
        lines[0] = "TOP EDITED\n".into();
        let local = lines.concat();
        lines[0] = "line 0\n".into();
        lines[1999] = "BOTTOM EDITED\n".into();
        let remote = lines.concat();
        let merged = three_way_merge(&base, &local, &remote).expect("Myers diff should merge distant edits");
        assert!(merged.starts_with("TOP EDITED\n"));
        assert!(merged.ends_with("BOTTOM EDITED\n"));
    }
}
