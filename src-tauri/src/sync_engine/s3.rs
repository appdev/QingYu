//! S3 SigV4 客户端、XML 列举解析与条件写入（ETag CAS）。
//! 供桌面 App 与服务端 `qingyu-api` 共用，彻底替代 JS 侧 `createS3Signer` / `createS3Adapter`。

use super::crypto::{hex_lower, random_bytes, sha256_hex};
use chrono::{DateTime, Utc};
use quick_xml::{events::Event, Reader};
use ring::hmac;
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::Arc,
    time::{Duration, SystemTime},
};
use url::Url;

#[derive(Clone, Debug)]
pub struct S3Config {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
    pub force_path_style: bool,
    pub concurrency: usize,
    pub timeout_secs: u64,
    pub tls_verify: bool,
}

impl S3Config {
    pub fn normalize(mut self) -> Result<Self, String> {
        if self.timeout_secs < 1 || self.timeout_secs > 300 {
            return Err("超时需要为 1–300 秒的整数".into());
        }
        if self.concurrency < 1 || self.concurrency > 16 {
            return Err("并发请求数需要为 1–16 的整数".into());
        }
        let parsed = Url::parse(self.endpoint.trim()).map_err(|_| "S3 地址格式无效".to_owned())?;
        let host = parsed.host_str().unwrap_or("");
        let is_local = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
        if parsed.scheme() != "https" && !(parsed.scheme() == "http" && is_local) {
            return Err("S3 地址需要使用 HTTPS".into());
        }
        if !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err("S3 地址格式无效".into());
        }
        self.endpoint = parsed.as_str().trim_end_matches('/').to_owned();
        self.bucket = self.bucket.trim().to_owned();
        if !valid_bucket(&self.bucket) {
            return Err("Bucket 名称无效".into());
        }
        self.prefix = self.prefix.trim().trim_matches('/').to_owned();
        if self.prefix.is_empty()
            || self.prefix.split('/').any(|part| {
                part.is_empty()
                    || part == "."
                    || part == ".."
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            })
        {
            return Err("请输入独立同步前缀，仅支持字母、数字、点、下划线和短横线".into());
        }
        let region = self.region.trim();
        self.region = if region.is_empty() {
            "us-east-1".to_owned()
        } else {
            region.to_owned()
        };
        self.access_key_id = self.access_key_id.trim().to_owned();
        if self.access_key_id.is_empty() || self.secret_access_key.is_empty() {
            return Err("请填写 S3 访问凭证".into());
        }
        Ok(self)
    }

    /// 与 mdsync `createS3Adapter(config).identity()` 完全一致。
    pub fn identity(&self) -> String {
        format!(
            "s3|{}|{}|{}|{}",
            self.endpoint, self.region, self.bucket, self.prefix
        )
    }

    pub fn full_key(&self, rel_path: &str) -> String {
        if rel_path.is_empty() {
            String::new()
        } else {
            format!("{}/{}", self.prefix, rel_path.trim_start_matches('/'))
        }
    }
}

fn valid_bucket(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() >= 3
        && b.len() <= 63
        && b[0].is_ascii_lowercase().then_some(()).or_else(|| b[0].is_ascii_digit().then_some(())).is_some()
        && (b[b.len() - 1].is_ascii_lowercase() || b[b.len() - 1].is_ascii_digit())
        && b.iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'.' || c == b'-')
}

#[derive(Clone, Debug)]
pub enum GetResult {
    Absent,
    Unchanged,
    Found { body: Vec<u8>, etag: Option<String> },
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 抽象对象存储接口，便于单元测试注入内存 S3，生产环境走 ReqwestS3Store 或 CloudV2Store。
pub trait ObjectStore: Send + Sync {
    fn identity(&self) -> String;
    fn key_cache_identity(&self) -> Option<String> {
        None
    }
    fn max_whole_object_bytes(&self) -> Option<usize> {
        None
    }
    fn get<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, String>>;
    fn get_if_changed<'a>(
        &'a self,
        path: &'a str,
        etag: Option<&'a str>,
    ) -> BoxFuture<'a, Result<GetResult, String>>;
    fn put<'a>(&'a self, path: &'a str, body: Vec<u8>) -> BoxFuture<'a, Result<(), String>>;
    fn put_if_absent<'a>(
        &'a self,
        path: &'a str,
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<bool, String>>;
    fn put_if_match<'a>(
        &'a self,
        path: &'a str,
        body: Vec<u8>,
        etag: Option<&'a str>,
    ) -> BoxFuture<'a, Result<bool, String>>;
    fn exists<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<bool, String>>;
    fn delete<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<(), String>>;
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

pub struct SignedRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

pub fn sign_s3_request(
    config: &S3Config,
    method: &str,
    full_key: &str,
    query: &BTreeMap<String, String>,
    extra_headers: &BTreeMap<String, String>,
    body: Option<&[u8]>,
) -> Result<SignedRequest, String> {
    let base = Url::parse(&config.endpoint).map_err(|_| "S3 地址格式无效".to_owned())?;
    let base_path = base.path().trim_end_matches('/');
    let host_only = base.host_str().ok_or("S3 地址缺少主机名")?;
    let port_suffix = base.port().map(|p| format!(":{p}")).unwrap_or_default();

    let (host_header, raw_path) = if config.force_path_style {
        let mut p = format!("{base_path}/{}", config.bucket);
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
        (format!("{}.{host_only}{port_suffix}", config.bucket), p)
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
    if let Some(ref token) = config.session_token {
        headers.insert("x-amz-security-token".into(), token.clone());
    }
    for (k, v) in extra_headers {
        headers.insert(k.to_lowercase(), v.trim().to_owned());
    }

    let signed_headers: String = headers.keys().cloned().collect::<Vec<_>>().join(";");
    let canonical_headers: String = headers
        .iter()
        .map(|(k, v)| format!("{k}:{v}\n"))
        .collect();

    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );
    let credential_scope = format!("{date_stamp}/{}/s3/aws4_request", config.region);
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );

    let k_date = hmac_sha256(
        format!("AWS4{}", config.secret_access_key).as_bytes(),
        date_stamp.as_bytes(),
    );
    let k_region = hmac_sha256(&k_date, config.region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex_lower(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
        config.access_key_id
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
    Ok(SignedRequest {
        url,
        headers: out_headers,
    })
}

pub struct ListPage {
    pub keys: Vec<String>,
    pub next_token: Option<String>,
}

pub fn parse_list_objects(xml: &str) -> ListPage {
    let mut reader = Reader::from_str(xml);
    let mut keys = Vec::new();
    let mut next_token = None;
    let mut in_contents = false;
    let mut current_tag = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.name().as_ref().to_owned();
                if name == "Contents" {
                    in_contents = true;
                }
                current_tag = name;
            }
            Ok(Event::End(e)) => {
                if e.name().as_ref() == "Contents" {
                    in_contents = false;
                }
                current_tag.clear();
            }
            Ok(Event::Text(e)) => {
                let s = e.as_ref().to_owned();
                if in_contents && current_tag == "Key" {
                    keys.push(s);
                } else if current_tag == "NextContinuationToken" && !s.is_empty() {
                    next_token = Some(s);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    ListPage { keys, next_token }
}

// ---------- ReqwestS3Store ----------

pub struct ReqwestS3Store {
    config: S3Config,
    client: reqwest::Client,
}

impl ReqwestS3Store {
    pub fn new(config: S3Config) -> Result<Self, String> {
        let config = config.normalize()?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.timeout_secs))
            .redirect(reqwest::redirect::Policy::none())
            .danger_accept_invalid_certs(!config.tls_verify)
            .build()
            .map_err(|e| format!("初始化网络客户端失败：{e}"))?;
        Ok(Self { config, client })
    }

    pub fn config(&self) -> &S3Config {
        &self.config
    }

    async fn send_raw(
        &self,
        method: &str,
        full_key: &str,
        query: &BTreeMap<String, String>,
        extra_headers: &BTreeMap<String, String>,
        body: Option<Vec<u8>>,
    ) -> Result<(u16, Option<String>, Vec<u8>), String> {
        let signed = sign_s3_request(
            &self.config,
            method,
            full_key,
            query,
            extra_headers,
            body.as_deref(),
        )?;
        let req_method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|e| format!("无效 HTTP 方法：{e}"))?;
        let mut req = self.client.request(req_method, &signed.url);
        for (k, v) in signed.headers {
            req = req.header(k, v);
        }
        if let Some(bytes) = body {
            req = req.body(bytes);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("S3 网络请求失败：{e}"))?;
        let status = resp.status().as_u16();
        let etag = resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned);
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("读取 S3 响应失败：{e}"))?
            .to_vec();
        Ok((status, etag, bytes))
    }

    /// 5 步连接与条件写入测试，与 `sync-store.ts` 的 `testS3Connection` 完全一致。
    pub async fn test_connection(&self) -> Result<(), String> {
        let key = format!(
            "{}/.connection-test/{}",
            self.config.prefix,
            uuid::Uuid::new_v4()
        );
        let bytes = random_bytes::<32>()?.to_vec();
        let expected_hash = sha256_hex(&bytes);
        let empty_q = BTreeMap::new();
        let mut failures: Vec<String> = Vec::new();

        let body_test = async {
            let mut h = BTreeMap::new();
            h.insert("If-None-Match".into(), "*".into());
            let (st, _, resp) = self
                .send_raw("PUT", &key, &empty_q, &h, Some(bytes.clone()))
                .await?;
            if !(200..300).contains(&st) {
                return Err(format_http_err("写入测试", st, &resp));
            }
            let (st, etag, resp) = self
                .send_raw("GET", &key, &empty_q, &BTreeMap::new(), None)
                .await?;
            if !(200..300).contains(&st) {
                return Err(format_http_err("读取测试", st, &resp));
            }
            if sha256_hex(&resp) != expected_hash {
                return Err("读取测试失败：返回内容与写入内容不一致".into());
            }
            let etag = etag.ok_or("连接测试失败：服务未返回 ETag，无法安全同步")?;
            let mut h_stale = BTreeMap::new();
            h_stale.insert("If-Match".into(), "\"qingyu-stale-test\"".into());
            let (st, _, resp) = self
                .send_raw("PUT", &key, &empty_q, &h_stale, Some(bytes.clone()))
                .await?;
            if st != 412 {
                let text = String::from_utf8_lossy(&resp);
                return Err(format!(
                    "条件写入测试失败：预期 HTTP 412，实际 HTTP {st}\n{}",
                    text.chars().take(4096).collect::<String>()
                )
                .trim()
                .to_owned());
            }
            let mut h_match = BTreeMap::new();
            h_match.insert("If-Match".into(), etag);
            let (st, _, resp) = self
                .send_raw("PUT", &key, &empty_q, &h_match, Some(bytes))
                .await?;
            if !(200..300).contains(&st) {
                return Err(format_http_err("条件写入测试", st, &resp));
            }
            Ok(())
        }
        .await;

        if let Err(e) = body_test {
            failures.push(e);
        }
        match self
            .send_raw("DELETE", &key, &empty_q, &BTreeMap::new(), None)
            .await
        {
            Ok((st, _, resp)) if !(200..300).contains(&st) && st != 404 => {
                failures.push(format_http_err("清理测试文件", st, &resp));
            }
            Err(e) => failures.push(e),
            _ => {}
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("\n"))
        }
    }
}

fn format_http_err(op: &str, status: u16, body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let snippet: String = text.chars().take(4096).collect();
    format!("{op}失败（HTTP {status}）\n{snippet}")
        .trim()
        .to_owned()
}

impl ObjectStore for ReqwestS3Store {
    fn identity(&self) -> String {
        self.config.identity()
    }

    fn get<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, String>> {
        Box::pin(async move {
            match self.get_if_changed(path, None).await? {
                GetResult::Absent => Ok(None),
                GetResult::Found { body, .. } => Ok(Some(body)),
                GetResult::Unchanged => Ok(None),
            }
        })
    }

    fn get_if_changed<'a>(
        &'a self,
        path: &'a str,
        etag: Option<&'a str>,
    ) -> BoxFuture<'a, Result<GetResult, String>> {
        Box::pin(async move {
            let key = self.config.full_key(path);
            let mut headers = BTreeMap::new();
            if let Some(tag) = etag {
                headers.insert("If-None-Match".into(), tag.to_owned());
            }
            let (status, resp_etag, body) = self
                .send_raw("GET", &key, &BTreeMap::new(), &headers, None)
                .await?;
            match status {
                200..=299 => Ok(GetResult::Found {
                    body,
                    etag: resp_etag,
                }),
                304 => Ok(GetResult::Unchanged),
                404 => Ok(GetResult::Absent),
                other => Err(format_http_err("S3 读取", other, &body)),
            }
        })
    }

    fn put<'a>(&'a self, path: &'a str, body: Vec<u8>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let key = self.config.full_key(path);
            let (status, _, resp) = self
                .send_raw("PUT", &key, &BTreeMap::new(), &BTreeMap::new(), Some(body))
                .await?;
            if (200..300).contains(&status) {
                Ok(())
            } else {
                Err(format_http_err("S3 写入", status, &resp))
            }
        })
    }

    fn put_if_absent<'a>(
        &'a self,
        path: &'a str,
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<bool, String>> {
        self.put_if_match(path, body, None)
    }

    fn put_if_match<'a>(
        &'a self,
        path: &'a str,
        body: Vec<u8>,
        etag: Option<&'a str>,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            let key = self.config.full_key(path);
            let mut headers = BTreeMap::new();
            match etag {
                None => {
                    headers.insert("If-None-Match".into(), "*".into());
                }
                Some(tag) => {
                    headers.insert("If-Match".into(), tag.to_owned());
                }
            }
            let (status, _, resp) = self
                .send_raw("PUT", &key, &BTreeMap::new(), &headers, Some(body))
                .await?;
            if (200..300).contains(&status) {
                Ok(true)
            } else if status == 409 || status == 412 {
                Ok(false)
            } else {
                Err(format_http_err("S3 条件写入", status, &resp))
            }
        })
    }

    fn exists<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            let key = self.config.full_key(path);
            let (status, _, _) = self
                .send_raw("HEAD", &key, &BTreeMap::new(), &BTreeMap::new(), None)
                .await?;
            Ok((200..300).contains(&status))
        })
    }

    fn delete<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let key = self.config.full_key(path);
            let (status, _, resp) = self
                .send_raw("DELETE", &key, &BTreeMap::new(), &BTreeMap::new(), None)
                .await?;
            if (200..300).contains(&status) || status == 404 {
                Ok(())
            } else {
                Err(format_http_err("S3 删除", status, &resp))
            }
        })
    }
}

/// 供 `Arc<dyn ObjectStore>` 直接使用。
impl<T: ObjectStore + ?Sized> ObjectStore for Arc<T> {
    fn identity(&self) -> String {
        (**self).identity()
    }
    fn key_cache_identity(&self) -> Option<String> {
        (**self).key_cache_identity()
    }
    fn max_whole_object_bytes(&self) -> Option<usize> {
        (**self).max_whole_object_bytes()
    }
    fn get<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, String>> {
        (**self).get(path)
    }
    fn get_if_changed<'a>(
        &'a self,
        path: &'a str,
        etag: Option<&'a str>,
    ) -> BoxFuture<'a, Result<GetResult, String>> {
        (**self).get_if_changed(path, etag)
    }
    fn put<'a>(&'a self, path: &'a str, body: Vec<u8>) -> BoxFuture<'a, Result<(), String>> {
        (**self).put(path, body)
    }
    fn put_if_absent<'a>(
        &'a self,
        path: &'a str,
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<bool, String>> {
        (**self).put_if_absent(path, body)
    }
    fn put_if_match<'a>(
        &'a self,
        path: &'a str,
        body: Vec<u8>,
        etag: Option<&'a str>,
    ) -> BoxFuture<'a, Result<bool, String>> {
        (**self).put_if_match(path, body, etag)
    }
    fn exists<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<bool, String>> {
        (**self).exists(path)
    }
    fn delete<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<(), String>> {
        (**self).delete(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_list_objects_v2_xml_and_normalizes_s3_config() {
        let xml = r#"<ListBucketResult><IsTruncated>true</IsTruncated><NextContinuationToken>tok123</NextContinuationToken><Contents><Key>p/a.md</Key></Contents><Contents><Key>p/b.md</Key></Contents></ListBucketResult>"#;
        let page = parse_list_objects(xml);
        assert_eq!(page.keys, vec!["p/a.md", "p/b.md"]);
        assert_eq!(page.next_token.as_deref(), Some("tok123"));

        let cfg = S3Config {
            endpoint: "https://s3.example.com/".into(),
            region: " ".into(),
            bucket: "my-notes".into(),
            prefix: "/qingyu/vault/".into(),
            access_key_id: "AKIA".into(),
            secret_access_key: "SECRET".into(),
            session_token: None,
            force_path_style: true,
            concurrency: 2,
            timeout_secs: 45,
            tls_verify: true,
        }
        .normalize()
        .unwrap();
        assert_eq!(
            cfg.identity(),
            "s3|https://s3.example.com|us-east-1|my-notes|qingyu/vault"
        );
    }
}
