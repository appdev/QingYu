//! 轻羽云存储（v2 托管存储）适配层：
//! 读取走临时 STS 凭证 + SigV4（自动续期 + 403 转 ListObjectsV2 判不存在），
//! 写入和删除走 `ClientAccount::storage_upload` / `storage_delete`。

use super::{
    crypto::sha256_hex,
    s3::{parse_list_objects, sign_s3_request, BoxFuture, GetResult, ObjectStore, S3Config},
};
use crate::client_account::{storage::UploadObject, ClientAccount, StorageConfig};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

pub struct CloudV2Store {
    account: Arc<ClientAccount>,
    session: PathBuf,
    account_id: String,
    cloud_prefix: String,
    vault_prefix: String,
    repository: String,
    config_version: u64,
    storage_generation: u64,
    can_upload: bool,
    base_identity: String,
    current: Mutex<StorageConfig>,
    client: reqwest::Client,
}

impl CloudV2Store {
    pub async fn connect(
        account: Arc<ClientAccount>,
        session: PathBuf,
        account_id: String,
    ) -> Result<Self, String> {
        let grant = account
            .sync_config(session.clone(), &account_id, None, true, None)
            .await
            .map_err(|e| e.to_string())?;
        let managed = grant
            .managed
            .as_ref()
            .filter(|m| m.protocol_version == 2)
            .ok_or("invalid_response")?;
        let cloud_prefix = grant.prefix.clone();
        let vault_prefix = format!("{cloud_prefix}vault-v2");
        let repository = managed.repository.clone();
        let config_version = managed.config_version;
        let storage_generation = grant.storage_generation;
        let can_upload = grant.can_upload != Some(false);

        let normalized = Self::to_s3_config(&grant, &vault_prefix)?;
        let base_identity = normalized.identity();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(45))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("初始化云存储客户端失败：{e}"))?;

        Ok(Self {
            account,
            session,
            account_id,
            cloud_prefix,
            vault_prefix,
            repository,
            config_version,
            storage_generation,
            can_upload,
            base_identity,
            current: Mutex::new(grant),
            client,
        })
    }

    pub fn repository(&self) -> &str {
        &self.repository
    }

    pub fn can_upload(&self) -> bool {
        self.can_upload
    }

    pub fn storage_generation(&self) -> u64 {
        self.storage_generation
    }

    pub fn cloud_binding(&self) -> String {
        let json = serde_json::json!([self.account_id, self.repository]).to_string();
        sha256_hex(json.as_bytes())
    }

    fn to_s3_config(grant: &StorageConfig, vault_prefix: &str) -> Result<S3Config, String> {
        S3Config {
            endpoint: grant.endpoint.clone(),
            region: grant.region.clone(),
            bucket: grant.bucket.clone(),
            prefix: vault_prefix.to_owned(),
            access_key_id: grant.access_key_id.clone(),
            secret_access_key: grant.secret_access_key.clone(),
            session_token: grant.managed.as_ref().map(|m| m.session_token.clone()),
            force_path_style: grant.force_path_style,
            concurrency: grant.concurrent_reqs.clamp(1, 16),
            timeout_secs: 45,
            tls_verify: true,
        }
        .normalize()
    }

    fn cloud_object_key(&self, rel_path: &str) -> String {
        if rel_path.is_empty() {
            return String::new();
        }
        let rel = rel_path.trim_start_matches('/');
        if rel == "qingyu-key.json" {
            return format!("{}qingyu-key.json", self.cloud_prefix);
        }
        let full = format!("{}/{rel}", self.vault_prefix.trim_matches('/'));
        let history_prefix = format!("{}/history/", self.vault_prefix.trim_matches('/'));
        if let Some(rest) = full.strip_prefix(&history_prefix) {
            if rest.contains('/') {
                return format!("{history_prefix}{}.json.enc", sha256_hex(rest.as_bytes()));
            }
        }
        full
    }

    async fn renew_if_needed(&self, rejected_key: Option<&str>) -> Result<StorageConfig, String> {
        let mut guard = self.current.lock().await;
        let now_sec = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let expiring = guard.credentials_expire_at.saturating_sub(now_sec) <= 120;
        let rejected_matches = rejected_key.is_some_and(|k| k == guard.access_key_id);
        if expiring || rejected_matches {
            let next = self
                .account
                .sync_config(
                    self.session.clone(),
                    &self.account_id,
                    rejected_key,
                    false,
                    Some(self.storage_generation),
                )
                .await
                .map_err(|e| e.to_string())?;
            let managed = next
                .managed
                .as_ref()
                .filter(|m| m.protocol_version == 2)
                .ok_or("storage_config_changed")?;
            if next.prefix != self.cloud_prefix
                || managed.config_version != self.config_version
                || managed.repository != self.repository
                || next.storage_generation != self.storage_generation
            {
                return Err("storage_config_changed".into());
            }
            *guard = next;
        }
        Ok(guard.clone())
    }

    async fn send_read(
        &self,
        method: &str,
        full_key: &str,
        query: &BTreeMap<String, String>,
        extra_headers: &BTreeMap<String, String>,
    ) -> Result<(u16, Option<String>, Vec<u8>), String> {
        let mut grant = self.renew_if_needed(None).await?;
        for retry in 0..2 {
            let cfg = Self::to_s3_config(&grant, &self.vault_prefix)?;
            let signed = sign_s3_request(&cfg, method, full_key, query, extra_headers, None)?;
            let req_method = reqwest::Method::from_bytes(method.as_bytes())
                .map_err(|e| format!("无效 HTTP 方法：{e}"))?;
            let mut req = self.client.request(req_method, &signed.url);
            for (k, v) in signed.headers {
                req = req.header(k, v);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| format!("云存储网络请求失败：{e}"))?;
            let status = resp.status().as_u16();
            let etag = resp
                .headers()
                .get("etag")
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned);
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| format!("读取云存储响应失败：{e}"))?
                .to_vec();
            if retry == 0 && matches!(status, 400 | 401 | 403) {
                let text = String::from_utf8_lossy(&bytes);
                if text.contains("ExpiredToken")
                    || text.contains("InvalidToken")
                    || text.contains("InvalidAccessKeyId")
                    || text.contains("InvalidSecurityToken")
                    || text.contains("SecurityTokenExpired")
                {
                    grant = self.renew_if_needed(Some(&grant.access_key_id)).await?;
                    continue;
                }
            }
            return Ok((status, etag, bytes));
        }
        Err("云存储凭证已过期，请重新同步".into())
    }

    async fn upload_object(
        &self,
        rel_path: &str,
        body: Vec<u8>,
        if_match: Option<String>,
        if_none_match: Option<String>,
    ) -> Result<u16, String> {
        if !self.can_upload {
            return Err("storage_expired".into());
        }
        let key = self.cloud_object_key(rel_path);
        let obj = UploadObject {
            config_version: self.config_version,
            storage_generation: Some(self.storage_generation),
            key,
            if_match,
            if_none_match,
        };
        self.account
            .storage_upload(self.session.clone(), &self.account_id, obj, body)
            .await
            .map_err(|e| e.to_string())
    }
}

impl ObjectStore for CloudV2Store {
    fn identity(&self) -> String {
        self.base_identity.clone()
    }

    fn key_cache_identity(&self) -> Option<String> {
        Some(serde_json::json!(["qingyu-v2", self.account_id, self.repository]).to_string())
    }

    fn max_whole_object_bytes(&self) -> Option<usize> {
        Some(256 * 1024)
    }

    fn get<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, String>> {
        Box::pin(async move {
            match self.get_if_changed(path, None).await? {
                GetResult::Absent | GetResult::Unchanged => Ok(None),
                GetResult::Found { body, .. } => Ok(Some(body)),
            }
        })
    }

    fn get_if_changed<'a>(
        &'a self,
        path: &'a str,
        etag: Option<&'a str>,
    ) -> BoxFuture<'a, Result<GetResult, String>> {
        Box::pin(async move {
            let key = self.cloud_object_key(path);
            let mut headers = BTreeMap::new();
            if let Some(tag) = etag {
                headers.insert("If-None-Match".into(), tag.to_owned());
            }
            let (status, resp_etag, body) = self
                .send_read("GET", &key, &BTreeMap::new(), &headers)
                .await?;
            match status {
                200..=299 => Ok(GetResult::Found {
                    body,
                    etag: resp_etag,
                }),
                304 => Ok(GetResult::Unchanged),
                404 => Ok(GetResult::Absent),
                403 => {
                    // 前缀受限的 S3 对不存在的对象可能返回 403 AccessDenied，用 ListObjectsV2 确认
                    let mut q = BTreeMap::new();
                    q.insert("list-type".into(), "2".into());
                    q.insert("prefix".into(), key);
                    q.insert("max-keys".into(), "1".into());
                    if let Ok((200, _, list_bytes)) =
                        self.send_read("GET", "", &q, &BTreeMap::new()).await
                    {
                        let xml = String::from_utf8_lossy(&list_bytes);
                        if xml.contains("<IsTruncated>false</IsTruncated>") {
                            let page = parse_list_objects(&xml);
                            if page.next_token.is_none() && page.keys.is_empty() {
                                return Ok(GetResult::Absent);
                            }
                        }
                    }
                    Err("云存储读取被拒绝（HTTP 403）".into())
                }
                other => Err(format!("云存储读取失败（HTTP {other}）")),
            }
        })
    }

    fn put<'a>(&'a self, path: &'a str, body: Vec<u8>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let status = self.upload_object(path, body, None, None).await?;
            if (200..300).contains(&status) {
                Ok(())
            } else {
                Err(format!("S3 写入失败（HTTP {status}）"))
            }
        })
    }

    fn put_if_absent<'a>(
        &'a self,
        path: &'a str,
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            let status = self
                .upload_object(path, body, None, Some("*".into()))
                .await?;
            if (200..300).contains(&status) {
                Ok(true)
            } else if status == 409 || status == 412 {
                Ok(false)
            } else {
                Err(format!("S3 写入失败（HTTP {status}）"))
            }
        })
    }

    fn put_if_match<'a>(
        &'a self,
        path: &'a str,
        body: Vec<u8>,
        etag: Option<&'a str>,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            let (if_match, if_none_match) = match etag {
                Some(t) => (Some(t.to_owned()), None),
                None => (None, Some("*".into())),
            };
            let status = self
                .upload_object(path, body, if_match, if_none_match)
                .await?;
            if (200..300).contains(&status) {
                Ok(true)
            } else if status == 409 || status == 412 {
                Ok(false)
            } else {
                Err(format!("S3 条件写入失败（HTTP {status}）"))
            }
        })
    }

    fn exists<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            let key = self.cloud_object_key(path);
            let (status, _, _) = self
                .send_read("HEAD", &key, &BTreeMap::new(), &BTreeMap::new())
                .await?;
            Ok((200..300).contains(&status))
        })
    }

    fn delete<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let key = self.cloud_object_key(path);
            self.account
                .storage_delete(
                    self.session.clone(),
                    &self.account_id,
                    self.config_version,
                    Some(self.storage_generation),
                    vec![key],
                )
                .await
                .map_err(|e| e.to_string())
        })
    }
}
