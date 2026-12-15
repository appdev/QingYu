//! 轻羽云存储 v2 适配层（同步版）：
//! - 读取：临时 STS 凭证 + AWS SigV4 直连 S3/TOS（自动续期，403 转 ListObjectsV2 判不存在）。
//! - 写入/删除：走轻羽账号 API `upload-authorize` → 预签名 PUT → `upload-complete` / `objects-delete`。

use super::api::{now_secs, ApiClient, StorageConfig, UploadGrantRequest};
use super::crypto::{hex_lower, md5_base64, sha256_hex};
use crate::remote::{Http, Request};
use chrono::{DateTime, Utc};
use quick_xml::{events::Event, Reader};
use ring::hmac;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use url::Url;

#[cfg(not(target_family = "wasm"))]
mod custom;
#[cfg(not(target_family = "wasm"))]
pub use custom::{CustomS3Config, CustomS3Store};

pub const MAX_WHOLE_OBJECT_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub enum GetResult {
    Absent,
    Unchanged,
    Found { body: Vec<u8>, etag: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PutOutcome {
    Conflict,
    Stored { etag: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedObject {
    pub rel_path: String,
    pub last_modified: Option<u64>,
}

pub trait ObjectStore: Send + Sync {
    fn repository(&self) -> &str;
    fn conditional_writes(&self) -> bool { true }
    fn concurrent_reqs(&self) -> usize { 4 }
    fn max_whole_object_bytes(&self) -> Option<usize> {
        Some(MAX_WHOLE_OBJECT_BYTES)
    }
    fn get(&self, rel_path: &str) -> Result<Option<Vec<u8>>, String>;
    fn get_if_changed(&self, rel_path: &str, etag: Option<&str>) -> Result<GetResult, String>;
    fn put(&self, rel_path: &str, body: Vec<u8>) -> Result<(), String>;
    fn put_batch(&self, items: Vec<(String, Vec<u8>)>) -> Result<(), String> {
        for (rel_path, body) in items {
            self.put(&rel_path, body)?;
        }
        Ok(())
    }
    fn put_if_absent(&self, rel_path: &str, body: Vec<u8>) -> Result<bool, String>;
    fn put_if_match(&self, rel_path: &str, body: Vec<u8>, etag: Option<&str>) -> Result<bool, String>;
    fn put_if_match_etag(&self, rel_path: &str, body: Vec<u8>, etag: Option<&str>) -> Result<PutOutcome, String> {
        if self.put_if_match(rel_path, body, etag)? {
            Ok(PutOutcome::Stored { etag: None })
        } else {
            Ok(PutOutcome::Conflict)
        }
    }
    fn exists(&self, rel_path: &str) -> Result<bool, String>;
    fn list_prefix(&self, _rel_prefix: &str) -> Result<Vec<ListedObject>, String> {
        Ok(Vec::new())
    }
    fn delete(&self, rel_path: &str) -> Result<(), String>;
    fn delete_batch(&self, rel_paths: &[String]) -> Result<(), String> {
        for rel_path in rel_paths {
            self.delete(rel_path)?;
        }
        Ok(())
    }
}

// ---------- AWS SigV4 ----------

fn uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~')
            || (!encode_slash && b == b'/');
        if keep {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let k = hmac::Key::new(hmac::HMAC_SHA256, key);
    let tag = hmac::sign(&k, data);
    let mut out = [0u8; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

pub fn sign_s3_request(
    cfg: &StorageConfig,
    method: &str,
    full_key: &str,
    query: &BTreeMap<String, String>,
    extra_headers: &BTreeMap<String, String>,
    body: Option<&[u8]>,
) -> Result<Request, String> {
    let base = Url::parse(&cfg.endpoint).map_err(|_| "S3 地址格式无效".to_owned())?;
    let base_path = base.path().trim_end_matches('/');
    let host_only = base.host_str().ok_or("S3 地址缺少主机名")?;
    let port_suffix = base.port().map(|p| format!(":{p}")).unwrap_or_default();

    let (host_header, raw_path) = if cfg.force_path_style {
        let mut p = format!("{base_path}/{}", cfg.bucket);
        if !full_key.is_empty() {
            p.push('/');
            p.push_str(full_key);
        }
        (format!("{host_only}{port_suffix}"), p)
    } else {
        let mut p = base_path.to_owned();
        if !full_key.is_empty() {
            p.push('/');
            p.push_str(full_key);
        } else if p.is_empty() {
            p.push('/');
        }
        (format!("{}.{host_only}{port_suffix}", cfg.bucket), p)
    };

    let canonical_uri = if raw_path.starts_with('/') {
        uri_encode(&raw_path, false)
    } else {
        format!("/{}", uri_encode(&raw_path, false))
    };
    let canonical_query: String = query
        .iter()
        .map(|(k, v)| format!("{}={}", uri_encode(k, true), uri_encode(v, true)))
        .collect::<Vec<_>>()
        .join("&");

    let now: DateTime<Utc> = SystemTime::now().into();
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = now.format("%Y%m%d").to_string();
    let payload_hash = sha256_hex(body.unwrap_or(&[]));

    let mut headers = BTreeMap::<String, String>::new();
    headers.insert("host".into(), host_header.clone());
    headers.insert("x-amz-content-sha256".into(), payload_hash.clone());
    headers.insert("x-amz-date".into(), amz_date.clone());
    if !cfg.session_token.is_empty() {
        headers.insert("x-amz-security-token".into(), cfg.session_token.clone());
    }
    for (k, v) in extra_headers {
        headers.insert(k.to_lowercase(), v.trim().to_owned());
    }

    let signed_headers: String = headers.keys().cloned().collect::<Vec<_>>().join(";");
    let canonical_headers: String = headers.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );
    let credential_scope = format!("{date_stamp}/{}/s3/aws4_request", cfg.region);
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );

    let k_date = hmac_sha256(
        format!("AWS4{}", cfg.secret_access_key).as_bytes(),
        date_stamp.as_bytes(),
    );
    let k_region = hmac_sha256(&k_date, cfg.region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex_lower(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
        cfg.access_key_id
    );

    let mut url = format!("{}://{host_header}{canonical_uri}", base.scheme());
    if !canonical_query.is_empty() {
        url.push('?');
        url.push_str(&canonical_query);
    }

    let mut out_headers = Vec::with_capacity(headers.len());
    for (k, v) in headers {
        if k != "host" {
            out_headers.push((k, v));
        }
    }
    out_headers.push(("authorization".into(), authorization));

    Ok(Request {
        method: method.to_string(),
        url,
        headers: out_headers,
        body: body.map(|b| b.to_vec()),
    })
}

fn parse_list_page(xml: &str) -> (Vec<(String, Option<u64>)>, Option<String>) {
    let mut reader = Reader::from_str(xml);
    let mut items = Vec::new();
    let mut in_contents = false;
    let mut tag = 0u8; // 1=Key, 2=LastModified, 3=IsTruncated, 4=NextContinuationToken
    let mut cur_key: Option<String> = None;
    let mut cur_mtime: Option<u64> = None;
    let mut truncated = false;
    let mut next_token: Option<String> = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                b"Contents" => {
                    in_contents = true;
                    cur_key = None;
                    cur_mtime = None;
                }
                b"Key" if in_contents => tag = 1,
                b"LastModified" if in_contents => tag = 2,
                b"IsTruncated" if !in_contents => tag = 3,
                b"NextContinuationToken" if !in_contents => tag = 4,
                _ => {}
            },
            Ok(Event::End(e)) => {
                if e.name().as_ref() == b"Contents" {
                    if let Some(k) = cur_key.take() {
                        items.push((k, cur_mtime.take()));
                    }
                    in_contents = false;
                }
                tag = 0;
            }
            Ok(Event::Text(t)) if tag != 0 => {
                if let Ok(text) = t.unescape() {
                    match tag {
                        1 => cur_key = Some(text.into_owned()),
                        2 => {
                            cur_mtime = DateTime::parse_from_rfc3339(text.trim())
                                .ok()
                                .map(|dt| dt.timestamp().max(0) as u64);
                        }
                        3 => truncated = text.trim().eq_ignore_ascii_case("true"),
                        4 => next_token = Some(text.into_owned()),
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    (items, truncated.then_some(next_token).flatten().filter(|s| !s.is_empty()))
}

fn parse_list_keys(xml: &str) -> Vec<String> {
    parse_list_page(xml).0.into_iter().map(|(k, _)| k).collect()
}

// ---------- CloudV2Store ----------

pub struct CloudV2Store<H: Http + Send + Sync> {
    api: Arc<ApiClient<H>>,
    cloud_prefix: String,
    vault_prefix: String,
    repository: String,
    config_version: u64,
    current: Mutex<StorageConfig>,
}

impl<H: Http + Send + Sync> CloudV2Store<H> {
    pub fn connect(api: Arc<ApiClient<H>>) -> Result<Self, String> {
        let cfg = api.storage_config(None).map_err(|e| e.to_string())?;
        let cloud_prefix = cfg.prefix.clone();
        let vault_prefix = format!("{cloud_prefix}vault-v2");
        let repository = cfg.repository.clone();
        let config_version = cfg.config_version;
        Ok(Self {
            api,
            cloud_prefix,
            vault_prefix,
            repository,
            config_version,
            current: Mutex::new(cfg),
        })
    }

    fn cloud_object_key(&self, rel_path: &str) -> String {
        let rel = rel_path.trim_start_matches('/');
        if rel.is_empty() {
            return String::new();
        }
        if rel == "qingyu-key.json" {
            return format!("{}qingyu-key.json", self.cloud_prefix);
        }
        format!("{}/{rel}", self.vault_prefix.trim_matches('/'))
    }

    fn renew_if_needed(&self, rejected_key: Option<&str>) -> Result<StorageConfig, String> {
        let mut guard = self.current.lock().unwrap();
        let expiring = guard.credentials_expire_at.saturating_sub(now_secs()) <= 120;
        let rejected_matches = rejected_key.is_some_and(|k| k == guard.access_key_id);
        if expiring || rejected_matches {
            let next = self
                .api
                .storage_config(rejected_key)
                .map_err(|e| e.to_string())?;
            if next.prefix != self.cloud_prefix
                || next.config_version != self.config_version
                || next.repository != self.repository
            {
                return Err("storage_config_changed: 云存储配置已变更，请重新同步".into());
            }
            *guard = next;
        }
        Ok(guard.clone())
    }

    fn list_exact_exists(&self, cfg: &StorageConfig, full_key: &str) -> Result<bool, (u16, String)> {
        let mut q = BTreeMap::new();
        q.insert("list-type".into(), "2".into());
        q.insert("prefix".into(), full_key.to_string());
        q.insert("max-keys".into(), "1".into());
        let req = sign_s3_request(cfg, "GET", "", &q, &BTreeMap::new(), None).map_err(|e| (0, e))?;
        let resp = self.api.http.send(req).map_err(|e| (0, e.to_string()))?;
        if resp.status >= 200 && resp.status < 300 {
            let xml = String::from_utf8_lossy(&resp.body);
            Ok(parse_list_keys(&xml).iter().any(|k| k == full_key))
        } else {
            Err((resp.status, format!("列举对象失败 (HTTP {})", resp.status)))
        }
    }

    fn complete_grants_best_effort(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        for chunk in ids.chunks(100) {
            if self.api.upload_complete(self.config_version, chunk).is_err() {
                let _ = self.api.upload_complete(self.config_version, chunk);
            }
        }
    }

    fn presigned_put(
        &self,
        rel_path: &str,
        body: Vec<u8>,
        if_match: Option<String>,
        if_none_match: Option<String>,
    ) -> Result<PutOutcome, String> {
        let key = self.cloud_object_key(rel_path);
        let grant_req = UploadGrantRequest {
            key,
            size: body.len() as u64,
            md5: md5_base64(&body),
            if_match,
            if_none_match,
        };
        let reply = self
            .api
            .upload_authorize(self.config_version, &[grant_req])
            .map_err(|e| e.to_string())?;
        let grant = reply
            .grants
            .into_iter()
            .next()
            .ok_or_else(|| "服务端未返回上传授权".to_owned())?;

        let headers: Vec<(String, String)> = grant.headers.into_iter().collect();
        let put_req = Request {
            method: "PUT".into(),
            url: grant.url,
            headers,
            body: Some(body),
        };
        let resp = self.api.http.send(put_req).map_err(|e| e.to_string())?;
        if resp.status == 409 || resp.status == 412 {
            return Ok(PutOutcome::Conflict);
        }
        if resp.status < 200 || resp.status >= 300 {
            return Err(format!("上传对象失败 (HTTP {})", resp.status));
        }
        let etag = resp.header("etag").map(str::to_owned);
        self.complete_grants_best_effort(&[grant.id]);
        Ok(PutOutcome::Stored { etag })
    }
}

impl<H: Http + Send + Sync> ObjectStore for CloudV2Store<H> {
    fn repository(&self) -> &str {
        &self.repository
    }

    fn concurrent_reqs(&self) -> usize {
        self.current.lock().unwrap().concurrent_reqs.clamp(1, 16)
    }

    fn get(&self, rel_path: &str) -> Result<Option<Vec<u8>>, String> {
        match self.get_if_changed(rel_path, None)? {
            GetResult::Found { body, .. } => Ok(Some(body)),
            GetResult::Absent | GetResult::Unchanged => Ok(None),
        }
    }

    fn get_if_changed(&self, rel_path: &str, etag: Option<&str>) -> Result<GetResult, String> {
        let full_key = self.cloud_object_key(rel_path);
        for attempt in 0..2 {
            let cfg = self.renew_if_needed(None)?;
            let mut extra = BTreeMap::new();
            if let Some(tag) = etag {
                extra.insert("if-none-match".into(), tag.to_string());
            }
            let req = sign_s3_request(&cfg, "GET", &full_key, &BTreeMap::new(), &extra, None)?;
            let resp = self.api.http.send(req).map_err(|e| e.to_string())?;
            match resp.status {
                200..=299 => {
                    let out_etag = resp.header("etag").map(|s| s.to_string());
                    return Ok(GetResult::Found { body: resp.body, etag: out_etag });
                }
                304 => return Ok(GetResult::Unchanged),
                404 => return Ok(GetResult::Absent),
                403 => {
                    // 只读 STS 在对象不存在时可能返回 403，通过 ListObjectsV2 区分不存在还是凭据失效
                    if let Ok(false) = self.list_exact_exists(&cfg, &full_key) {
                        return Ok(GetResult::Absent);
                    }
                    if attempt == 0 {
                        let _ = self.renew_if_needed(Some(&cfg.access_key_id))?;
                        continue;
                    }
                    return Err("云存储访问被拒绝 (HTTP 403)".into());
                }
                s => return Err(format!("读取远端对象失败 (HTTP {s})")),
            }
        }
        Err("读取远端对象重试失败".into())
    }

    fn put(&self, rel_path: &str, body: Vec<u8>) -> Result<(), String> {
        let _ = self.presigned_put(rel_path, body, None, None)?;
        Ok(())
    }

    fn put_batch(&self, items: Vec<(String, Vec<u8>)>) -> Result<(), String> {
        if items.is_empty() {
            return Ok(());
        }
        if items.len() == 1 {
            let (rel, body) = items.into_iter().next().unwrap();
            return self.put(&rel, body);
        }
        let mut iter = items.into_iter().peekable();
        let workers = self.concurrent_reqs().clamp(1, 8);
        while iter.peek().is_some() {
            let mut batch: Vec<(String, Vec<u8>)> = Vec::with_capacity(64);
            let mut reqs: Vec<UploadGrantRequest> = Vec::with_capacity(64);
            while batch.len() < 64 {
                let Some((rel, body)) = iter.next() else { break };
                reqs.push(UploadGrantRequest {
                    key: self.cloud_object_key(&rel),
                    size: body.len() as u64,
                    md5: md5_base64(&body),
                    if_match: None,
                    if_none_match: None,
                });
                batch.push((rel, body));
            }
            let reply = self
                .api
                .upload_authorize(self.config_version, &reqs)
                .map_err(|e| e.to_string())?;
            if reply.grants.len() != batch.len() {
                return Err("服务端返回上传授权数量不匹配".into());
            }
            let jobs: Vec<_> = reply.grants.into_iter().zip(batch).collect();
            let completed: Mutex<Vec<String>> = Mutex::new(Vec::with_capacity(jobs.len()));
            let first_err: Mutex<Option<String>> = Mutex::new(None);
            let failed = std::sync::atomic::AtomicBool::new(false);
            let next = std::sync::atomic::AtomicUsize::new(0);
            let w = jobs.len().min(workers);
            std::thread::scope(|scope| {
                for _ in 0..w {
                    scope.spawn(|| loop {
                        if failed.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                        let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some((grant, (_, body))) = jobs.get(idx) else { break };
                        let headers: Vec<(String, String)> = grant.headers.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                        let put_req = Request {
                            method: "PUT".into(),
                            url: grant.url.clone(),
                            headers,
                            body: Some(body.clone()),
                        };
                        match self.api.http.send(put_req) {
                            Ok(resp) if (200..300).contains(&resp.status) => {
                                completed.lock().unwrap().push(grant.id.clone());
                            }
                            Ok(resp) => {
                                failed.store(true, std::sync::atomic::Ordering::Relaxed);
                                let mut slot = first_err.lock().unwrap();
                                if slot.is_none() {
                                    *slot = Some(format!("上传对象失败 (HTTP {})", resp.status));
                                }
                                break;
                            }
                            Err(e) => {
                                failed.store(true, std::sync::atomic::Ordering::Relaxed);
                                let mut slot = first_err.lock().unwrap();
                                if slot.is_none() {
                                    *slot = Some(e.to_string());
                                }
                                break;
                            }
                        }
                    });
                }
            });
            let ids = completed.into_inner().unwrap();
            self.complete_grants_best_effort(&ids);
            if let Some(err) = first_err.into_inner().unwrap() {
                return Err(err);
            }
        }
        Ok(())
    }

    fn put_if_absent(&self, rel_path: &str, body: Vec<u8>) -> Result<bool, String> {
        Ok(matches!(
            self.presigned_put(rel_path, body, None, Some("*".into()))?,
            PutOutcome::Stored { .. }
        ))
    }

    fn put_if_match(
        &self,
        rel_path: &str,
        body: Vec<u8>,
        etag: Option<&str>,
    ) -> Result<bool, String> {
        Ok(matches!(self.put_if_match_etag(rel_path, body, etag)?, PutOutcome::Stored { .. }))
    }

    fn put_if_match_etag(
        &self,
        rel_path: &str,
        body: Vec<u8>,
        etag: Option<&str>,
    ) -> Result<PutOutcome, String> {
        match etag {
            Some(tag) => self.presigned_put(rel_path, body, Some(tag.to_string()), None),
            None => self.presigned_put(rel_path, body, None, Some("*".into())),
        }
    }

    fn exists(&self, rel_path: &str) -> Result<bool, String> {
        let full_key = self.cloud_object_key(rel_path);
        for attempt in 0..2 {
            let cfg = self.renew_if_needed(None)?;
            match self.list_exact_exists(&cfg, &full_key) {
                Ok(found) => return Ok(found),
                Err((403, _)) if attempt == 0 => {
                    let _ = self.renew_if_needed(Some(&cfg.access_key_id))?;
                }
                Err((_, msg)) => return Err(msg),
            }
        }
        Err("列举对象重试失败".into())
    }

    fn list_prefix(&self, rel_prefix: &str) -> Result<Vec<ListedObject>, String> {
        let vault_root = format!("{}/", self.vault_prefix.trim_matches('/'));
        let full_prefix = format!("{vault_root}{}", rel_prefix.trim_start_matches('/'));
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..500 {
            let mut page_result = None;
            for attempt in 0..2 {
                let cfg = self.renew_if_needed(None)?;
                let mut q = BTreeMap::new();
                q.insert("list-type".into(), "2".into());
                q.insert("prefix".into(), full_prefix.clone());
                q.insert("max-keys".into(), "1000".into());
                if let Some(ref t) = token {
                    q.insert("continuation-token".into(), t.clone());
                }
                let req = sign_s3_request(&cfg, "GET", "", &q, &BTreeMap::new(), None)?;
                let resp = self.api.http.send(req).map_err(|e| e.to_string())?;
                if (200..300).contains(&resp.status) {
                    let xml = String::from_utf8_lossy(&resp.body);
                    page_result = Some(parse_list_page(&xml));
                    break;
                }
                if resp.status == 403 && attempt == 0 {
                    let _ = self.renew_if_needed(Some(&cfg.access_key_id))?;
                    continue;
                }
                return Err(format!("列举对象失败 (HTTP {})", resp.status));
            }
            let Some((items, next)) = page_result else {
                return Err("列举对象重试失败".into());
            };
            for (k, mtime) in items {
                if let Some(rel) = k.strip_prefix(&vault_root) {
                    out.push(ListedObject { rel_path: rel.to_owned(), last_modified: mtime });
                }
            }
            match next {
                Some(t) => token = Some(t),
                None => { token = None; break; }
            }
        }
        if token.is_some() {
            return Err("列举对象超过分页上限".into());
        }
        Ok(out)
    }

    fn delete(&self, rel_path: &str) -> Result<(), String> {
        self.delete_batch(&[rel_path.to_owned()])
    }

    fn delete_batch(&self, rel_paths: &[String]) -> Result<(), String> {
        for chunk in rel_paths.chunks(1000) {
            let keys: Vec<String> = chunk.iter().map(|p| self.cloud_object_key(p)).collect();
            self.api
                .objects_delete(self.config_version, &keys)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// 内存对象存储，用于单元测试端到端同步逻辑。
#[cfg(test)]
#[derive(Default)]
pub struct MemoryStore {
    pub repo: String,
    pub objects: Mutex<BTreeMap<String, (Vec<u8>, String)>>,
}

#[cfg(test)]
impl MemoryStore {
    pub fn new(repo: &str) -> Self {
        Self { repo: repo.to_string(), objects: Mutex::new(BTreeMap::new()) }
    }
}

#[cfg(test)]
impl ObjectStore for MemoryStore {
    fn repository(&self) -> &str {
        &self.repo
    }

    fn get(&self, rel_path: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(self.objects.lock().unwrap().get(rel_path).map(|(b, _)| b.clone()))
    }

    fn get_if_changed(&self, rel_path: &str, etag: Option<&str>) -> Result<GetResult, String> {
        let guard = self.objects.lock().unwrap();
        match guard.get(rel_path) {
            None => Ok(GetResult::Absent),
            Some((body, tag)) => {
                if etag.is_some_and(|t| t == tag) {
                    Ok(GetResult::Unchanged)
                } else {
                    Ok(GetResult::Found { body: body.clone(), etag: Some(tag.clone()) })
                }
            }
        }
    }

    fn put(&self, rel_path: &str, body: Vec<u8>) -> Result<(), String> {
        let tag = format!("\"{}\"", &sha256_hex(&body)[..16]);
        self.objects.lock().unwrap().insert(rel_path.to_string(), (body, tag));
        Ok(())
    }

    fn put_if_absent(&self, rel_path: &str, body: Vec<u8>) -> Result<bool, String> {
        let mut guard = self.objects.lock().unwrap();
        if guard.contains_key(rel_path) {
            return Ok(false);
        }
        let tag = format!("\"{}\"", &sha256_hex(&body)[..16]);
        guard.insert(rel_path.to_string(), (body, tag));
        Ok(true)
    }

    fn put_if_match(
        &self,
        rel_path: &str,
        body: Vec<u8>,
        etag: Option<&str>,
    ) -> Result<bool, String> {
        Ok(matches!(self.put_if_match_etag(rel_path, body, etag)?, PutOutcome::Stored { .. }))
    }

    fn put_if_match_etag(
        &self,
        rel_path: &str,
        body: Vec<u8>,
        etag: Option<&str>,
    ) -> Result<PutOutcome, String> {
        let mut guard = self.objects.lock().unwrap();
        match (etag, guard.get(rel_path)) {
            (None, Some(_)) => return Ok(PutOutcome::Conflict),
            (Some(want), Some((_, have))) if want != have => return Ok(PutOutcome::Conflict),
            (Some(_), None) => return Ok(PutOutcome::Conflict),
            _ => {}
        }
        let tag = format!("\"{}\"", &sha256_hex(&body)[..16]);
        guard.insert(rel_path.to_string(), (body, tag.clone()));
        Ok(PutOutcome::Stored { etag: Some(tag) })
    }

    fn exists(&self, rel_path: &str) -> Result<bool, String> {
        Ok(self.objects.lock().unwrap().contains_key(rel_path))
    }

    fn list_prefix(&self, rel_prefix: &str) -> Result<Vec<ListedObject>, String> {
        let guard = self.objects.lock().unwrap();
        Ok(guard
            .keys()
            .filter(|k| k.starts_with(rel_prefix))
            .map(|k| ListedObject { rel_path: k.clone(), last_modified: Some(0) })
            .collect())
    }

    fn delete(&self, rel_path: &str) -> Result<(), String> {
        self.objects.lock().unwrap().remove(rel_path);
        Ok(())
    }
}
