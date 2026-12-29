//! 轻羽客户端 `/api/client/v1/` 同步 HTTP 封装（基于 `fdl_core::remote::Http`）。

use crate::remote::{Http, Request};
use chrono::DateTime;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub use super::model::{API_ORIGIN, Profile, Subscription, Usage};
const API_PREFIX: &str = "/api/client/v1";

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLink {
    pub code: String,
    pub expires_at: u64,
    pub expires_in: Option<u64>,
}

/// 登录和刷新时报给服务端的本机信息。`device_id` 固定不变，重新登录时服务端靠它换掉这台设备的旧记录；其余只在设备列表里显示。
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClientInfo {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub app_version: String,
}

impl ClientInfo {
    pub fn new(device_id: impl Into<String>, device_name: impl Into<String>, platform: impl Into<String>) -> Self {
        Self { device_id: device_id.into(), device_name: device_name.into(), platform: platform.into(), app_version: env!("CARGO_PKG_VERSION").into() }
    }
}

/// 登录着同一账号的一台设备。旧版本客户端没报过信息，名字和系统可能是空的。
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSession {
    pub id: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub app_version: String,
    /// Unix 秒；登录和刷新令牌时更新
    #[serde(default)]
    pub last_active_at: u64,
    #[serde(default)]
    pub current: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: u64,
    pub session_expires_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RedeemResult {
    #[serde(default)]
    pub quota_bytes: u64,
    #[serde(default)]
    pub duration_days: Option<u64>,
    #[serde(default)]
    pub years: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StorageConfig {
    pub protocol_version: u32,
    pub provider: String,
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    pub repository: String,
    pub config_version: u64,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: String,
    pub credentials_expire_at: u64,
    pub force_path_style: bool,
    pub concurrent_reqs: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadGrantRequest {
    pub key: String,
    pub size: u64,
    pub md5: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub if_match: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub if_none_match: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadGrant {
    pub id: String,
    pub key: String,
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    pub expires_at: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadAuthorizeReply {
    pub config_version: u64,
    #[serde(default)]
    pub charged_bytes: u64,
    #[serde(default)]
    pub quota_bytes: u64,
    pub grants: Vec<UploadGrant>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl ApiError {
    pub fn new(status: u16, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { status, code: code.into(), message: message.into() }
    }

    pub fn is_auth_expired(&self) -> bool {
        self.status == 401
            && matches!(
                self.code.as_str(),
                "invalid_token" | "invalid_refresh_token" | "session_expiring" | "unauthorized"
            )
    }

    pub fn is_quota_or_expired(&self) -> bool {
        matches!(self.code.as_str(), "storage_expired" | "quota_exceeded")
    }

    pub fn is_config_changed(&self) -> bool {
        self.status == 409 && matches!(self.code.as_str(), "storage_config_changed" | "storage_busy")
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.message.is_empty() {
            write!(f, "{}", self.message)
        } else if !self.code.is_empty() {
            write!(f, "{}", self.code)
        } else {
            write!(f, "HTTP {}", self.status)
        }
    }
}

impl std::error::Error for ApiError {}

#[derive(Deserialize)]
struct Envelope<T> {
    status: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    msg: String,
    data: Option<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStorageConfig {
    protocol_version: Option<u32>,
    provider: Option<String>,
    endpoint: String,
    region: String,
    bucket: String,
    prefix: Option<String>,
    repository: Option<String>,
    config_version: Option<u64>,
    access_key_id: String,
    secret_access_key: String,
    session_token: Option<String>,
    credentials_expire_at: Value,
    #[serde(default)]
    force_path_style: bool,
    #[serde(default)]
    concurrent_reqs: Option<usize>,
    #[serde(default)]
    read_only: Option<bool>,
    #[serde(default)]
    upload_mode: Option<String>,
    #[serde(default)]
    delete_mode: Option<String>,
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn parse_expiry(v: &Value) -> Result<u64, ApiError> {
    if let Some(n) = v.as_u64() {
        return Ok(n);
    }
    if let Some(s) = v.as_str()
        && let Ok(dt) = DateTime::parse_from_rfc3339(s)
        && let Ok(ts) = u64::try_from(dt.timestamp())
    {
        return Ok(ts);
    }
    Err(ApiError::new(500, "invalid_response", "无效的凭证过期时间"))
}

/// 轻羽 API 客户端，持有当前会话令牌并在访问令牌过期时自动轮换刷新。
pub struct ApiClient<H: Http> {
    pub http: H,
    tokens: Mutex<Option<Tokens>>,
    refreshing: Mutex<()>,
    on_tokens: Option<Box<dyn Fn(&Tokens) + Send + Sync>>,
    client: Option<ClientInfo>,
}

impl<H: Http> ApiClient<H> {
    pub fn new(http: H, tokens: Option<Tokens>) -> Self {
        Self { http, tokens: Mutex::new(tokens), refreshing: Mutex::new(()), on_tokens: None, client: None }
    }

    pub fn with_client(mut self, client: ClientInfo) -> Self {
        self.client = Some(client);
        self
    }

    /// 换取令牌的请求都带上本机信息；调用方已显式提供的字段不覆盖。
    fn token_request(&self, path: &str, mut body: Value) -> Result<Tokens, ApiError> {
        if let Some(client) = &self.client
            && let (Some(body), Ok(Value::Object(client))) = (body.as_object_mut(), serde_json::to_value(client))
        {
            for (k, v) in client {
                body.entry(k).or_insert(v);
            }
        }
        let tokens: Tokens = self.send_json("POST", path, None, Some(&body))?;
        self.set_tokens(Some(tokens.clone()));
        Ok(tokens)
    }

    pub fn with_token_hook(mut self, hook: impl Fn(&Tokens) + Send + Sync + 'static) -> Self {
        self.on_tokens = Some(Box::new(hook));
        self
    }

    pub fn current_tokens(&self) -> Option<Tokens> {
        self.tokens.lock().unwrap().clone()
    }

    pub fn set_tokens(&self, t: Option<Tokens>) {
        if let Some(ref tok) = t
            && let Some(ref hook) = self.on_tokens
        {
            hook(tok);
        }
        *self.tokens.lock().unwrap() = t;
    }

    fn send_json<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        bearer: Option<&str>,
        body: Option<&Value>,
    ) -> Result<T, ApiError> {
        self.request_json(method, &format!("{API_PREFIX}/{}", path.trim_start_matches('/')), bearer, body)
    }

    fn request_json<T: DeserializeOwned>(
        &self, method: &str, path: &str, bearer: Option<&str>, body: Option<&Value>,
    ) -> Result<T, ApiError> {
        let mut headers = Vec::new();
        if let Some(token) = bearer {
            headers.push(("Authorization".to_string(), format!("Bearer {token}")));
        }
        let body_bytes = if let Some(v) = body {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
            Some(serde_json::to_vec(v).map_err(|e| ApiError::new(0, "serialize", e.to_string()))?)
        } else if method == "POST" {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
            Some(b"{}".to_vec())
        } else {
            None
        };
        self.request(method, path, headers, body_bytes)
    }

    pub(super) fn request<T: DeserializeOwned>(&self, method: &str, path: &str, mut headers: Vec<(String, String)>, body: Option<Vec<u8>>) -> Result<T, ApiError> {
        headers.push(("Accept".into(), "application/json".into()));
        let req = Request {
            method: method.to_string(),
            url: format!("{API_ORIGIN}{path}"),
            headers,
            body,
        };
        let resp = self
            .http
            .send(req)
            .map_err(|e| ApiError::new(0, "network", e.to_string()))?;
        let env: Envelope<Value> = serde_json::from_slice(&resp.body).map_err(|_| {
            ApiError::new(
                resp.status,
                "invalid_response",
                format!("服务端返回了无法解析的响应 (HTTP {})", resp.status),
            )
        })?;
        if resp.status >= 200 && resp.status < 300 && env.status == "ok" {
            serde_json::from_value(env.data.unwrap_or(Value::Null))
                .map_err(|_| ApiError::new(resp.status, "invalid_response", "服务端返回了无效的数据"))
        } else {
            Err(ApiError::new(resp.status, env.code, env.msg))
        }
    }

    pub fn signup_email_domains(&self) -> Result<Vec<String>, ApiError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Application { signup_email_domains: Vec<String> }
        let application: Application = self.request_json("GET", "/api/get-application?id=admin%2Fapp-customers", None, None)?;
        Ok(application.signup_email_domains)
    }

    pub fn signup(&self, email: &str, password: &str) -> Result<(), ApiError> {
        let body = json!({"application": "app-customers", "organization": "customers", "email": email.trim(), "password": password});
        let _: String = self.request_json("POST", "/api/signup", None, Some(&body))?;
        Ok(())
    }

    pub fn send_password_reset_code(&self, email: &str) -> Result<(), ApiError> {
        let body = json!({"applicationId": "admin/app-customers", "dest": email.trim(), "method": "forget", "type": "email"});
        let _: bool = self.request_json("POST", "/api/send-verification-code", None, Some(&body))?;
        Ok(())
    }

    pub fn reset_password(&self, email: &str, code: &str, password: &str) -> Result<(), ApiError> {
        let body = json!({"userOwner": "customers", "userName": email.trim(), "code": code, "newPassword": password});
        let _: bool = self.request_json("POST", "/api/set-password", None, Some(&body))?;
        Ok(())
    }

    /// 邮箱 + 密码登录。
    pub fn login(&self, username: &str, password: &str) -> Result<Tokens, ApiError> {
        self.token_request("login", json!({ "username": username.trim(), "password": password }))
    }

    pub fn create_device_link(&self) -> Result<DeviceLink, ApiError> {
        self.authed("POST", "device-link", Some(&json!({})))
    }

    /// 通知服务端当前设备已提交新版本，唤醒同账号其他在线设备立即拉取。
    pub fn sync_poke(&self, device_id: &str) -> Result<usize, ApiError> {
        let v: Value = self.authed("POST", "sync/poke", Some(&json!({ "deviceId": device_id })))?;
        Ok(v.get("notified").and_then(Value::as_u64).unwrap_or(0) as usize)
    }

    pub fn redeem_device_link(&self, code: &str, device_name: &str) -> Result<Tokens, ApiError> {
        self.token_request("device-link-redeem", json!({"code":code,"deviceName":device_name}))
    }

    /// 登录着这个账号的客户端，本机排在最前。
    pub fn device_sessions(&self) -> Result<Vec<DeviceSession>, ApiError> {
        #[derive(Deserialize)]
        struct Reply { sessions: Vec<DeviceSession> }
        self.authed::<Reply>("GET", "sessions", None).map(|r| r.sessions)
    }

    /// 让另一台设备退出登录；`None` 是本机以外的全部。那台设备已经退出也算成功。
    pub fn revoke_sessions(&self, id: Option<&str>) -> Result<(), ApiError> {
        let body = id.map_or_else(|| json!({ "others": true }), |id| json!({ "sessionId": id }));
        match self.authed::<Value>("POST", "sessions-revoke", Some(&body)) {
            Err(e) if e.code != "session_not_found" => Err(e),
            _ => Ok(()),
        }
    }

    /// 使用刷新令牌轮换获取新的访问/刷新令牌对。
    pub fn refresh(&self) -> Result<Tokens, ApiError> {
        self.refresh_after(None)
    }

    fn refresh_after(&self, access: Option<&str>) -> Result<Tokens, ApiError> {
        // Revoke and attachment PUT share this session and must not rotate the same token twice.
        let _refreshing = self.refreshing.lock().unwrap();
        let current = self.current_tokens()
            .ok_or_else(|| ApiError::new(401, "invalid_refresh_token", "尚未登录轻羽账号"))?;
        if access.is_some_and(|access| access != current.access_token) { return Ok(current); }
        self.token_request("refresh", json!({ "refreshToken": current.refresh_token }))
    }

    /// 获取有效的访问令牌，若即将过期则自动刷新。
    pub fn ensure_access_token(&self) -> Result<String, ApiError> {
        let cur = self.tokens.lock().unwrap().clone();
        let Some(tok) = cur else {
            return Err(ApiError::new(401, "invalid_token", "尚未登录轻羽账号"));
        };
        if tok.expires_at.saturating_sub(now_secs()) <= 60 {
            let next = self.refresh_after(Some(&tok.access_token))?;
            return Ok(next.access_token);
        }
        Ok(tok.access_token)
    }

    /// 带一次 401 `invalid_token` 自动刷新重试的鉴权请求。
    pub(super) fn authed<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<T, ApiError> {
        self.with_access(|token| self.send_json(method, path, Some(token), body))
    }

    pub(super) fn with_access<T>(&self, send: impl Fn(&str) -> Result<T, ApiError>) -> Result<T, ApiError> {
        let token = self.ensure_access_token()?;
        match send(&token) {
            Ok(v) => Ok(v),
            Err(e) if e.status == 401 && e.code == "invalid_token" => {
                let next = self.refresh_after(Some(&token))?;
                send(&next.access_token)
            }
            Err(e) => Err(e),
        }
    }

    pub fn logout(&self) -> Result<(), ApiError> {
        let _: Value = self.authed("POST", "logout", Some(&json!({})))?;
        let _refreshing = self.refreshing.lock().unwrap();
        self.set_tokens(None);
        Ok(())
    }

    pub fn me(&self) -> Result<Profile, ApiError> {
        self.authed("GET", "me", None)
    }

    pub fn update_profile(&self, display_name: Option<&str>, avatar: Option<&str>) -> Result<Profile, ApiError> {
        let mut body = serde_json::Map::new();
        if let Some(name) = display_name {
            body.insert("displayName".into(), Value::String(name.to_string()));
        }
        if let Some(pic) = avatar {
            body.insert("avatar".into(), Value::String(pic.to_string()));
        }
        self.authed("POST", "profile", Some(&Value::Object(body)))
    }

    pub fn subscription(&self) -> Result<Subscription, ApiError> {
        self.authed("GET", "subscription", None)
    }

    pub fn usage(&self) -> Result<Usage, ApiError> {
        self.authed("GET", "usage", None)
    }

    pub fn redeem(&self, code: &str) -> Result<RedeemResult, ApiError> {
        self.authed("POST", "redeem", Some(&json!({ "activationCode": code.trim() })))
    }

    pub fn storage_config(&self, rejected_key: Option<&str>) -> Result<StorageConfig, ApiError> {
        let body = match rejected_key {
            Some(k) => json!({ "rejectedKey": k }),
            None => json!({}),
        };
        let raw: RawStorageConfig = self.authed("POST", "storage-config", Some(&body))?;
        if raw.protocol_version != Some(2)
            || raw.read_only != Some(true)
            || raw.upload_mode.as_deref() != Some("presigned")
            || raw.delete_mode.as_deref() != Some("server")
        {
            return Err(ApiError::new(500, "invalid_response", "服务端未返回兼容的存储协议 v2 配置"));
        }
        let prefix = raw
            .prefix
            .filter(|p| p.starts_with("users/") && p.ends_with('/'))
            .ok_or_else(|| ApiError::new(500, "invalid_response", "存储 prefix 无效"))?;
        let repository = raw
            .repository
            .filter(|r| !r.trim().is_empty())
            .ok_or_else(|| ApiError::new(500, "invalid_response", "存储 repository 无效"))?;
        let config_version = raw
            .config_version
            .filter(|&v| v > 0)
            .ok_or_else(|| ApiError::new(500, "invalid_response", "存储 configVersion 无效"))?;
        let session_token = raw
            .session_token
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ApiError::new(500, "invalid_response", "存储缺少 STS sessionToken"))?;
        let credentials_expire_at = parse_expiry(&raw.credentials_expire_at)?;
        Ok(StorageConfig {
            protocol_version: 2,
            provider: raw.provider.unwrap_or_else(|| "s3".into()),
            endpoint: raw.endpoint,
            region: raw.region,
            bucket: raw.bucket,
            prefix,
            repository,
            config_version,
            access_key_id: raw.access_key_id,
            secret_access_key: raw.secret_access_key,
            session_token,
            credentials_expire_at,
            force_path_style: raw.force_path_style,
            concurrent_reqs: raw.concurrent_reqs.unwrap_or(2).clamp(1, 16),
        })
    }

    pub fn upload_authorize(
        &self,
        config_version: u64,
        objects: &[UploadGrantRequest],
    ) -> Result<UploadAuthorizeReply, ApiError> {
        let body = json!({
            "configVersion": config_version,
            "objects": objects,
        });
        self.authed("POST", "upload-authorize", Some(&body))
    }

    pub fn upload_complete(
        &self,
        config_version: u64,
        grant_ids: &[String],
    ) -> Result<Value, ApiError> {
        let body = json!({
            "configVersion": config_version,
            "grantIds": grant_ids,
        });
        self.authed("POST", "upload-complete", Some(&body))
    }

    pub fn objects_delete(&self, config_version: u64, keys: &[String]) -> Result<Value, ApiError> {
        let body = json!({
            "configVersion": config_version,
            "keys": keys,
        });
        self.authed("POST", "objects-delete", Some(&body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_link_accepts_responses_with_or_without_a_relative_expiry() {
        let old: DeviceLink = serde_json::from_value(json!({"code":"test","expiresAt":900})).unwrap();
        let new: DeviceLink = serde_json::from_value(json!({"code":"test","expiresAt":900,"expiresIn":300})).unwrap();
        assert_eq!(old.expires_at, 900);
        assert_eq!(old.expires_in, None);
        assert_eq!(new.expires_in, Some(300));
    }

    #[test]
    fn account_forms_use_the_existing_public_endpoints() {
        use std::collections::VecDeque;
        struct TestHttp(Mutex<VecDeque<(&'static str, Option<Value>, Value)>>);
        impl Http for TestHttp {
            fn send(&self, req: Request) -> crate::remote::Result<crate::remote::Response> {
                let (path, body, data) = self.0.lock().unwrap().pop_front().unwrap();
                assert_eq!(req.url, format!("https://api.qynotes.com{path}"));
                assert_eq!(req.method, if body.is_some() { "POST" } else { "GET" });
                assert!(!req.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("authorization")));
                assert_eq!(req.body.map(|b| serde_json::from_slice::<Value>(&b).unwrap()), body);
                Ok(crate::remote::Response {
                    status: 200, body: serde_json::to_vec(&json!({"status": "ok", "data": data})).unwrap(),
                    ..Default::default()
                })
            }
        }
        let api = ApiClient::new(TestHttp(Mutex::new(VecDeque::from([
            ("/api/get-application?id=admin%2Fapp-customers", None, json!({"signupEmailDomains": ["example.com"]})),
            ("/api/signup", Some(json!({"application":"app-customers","organization":"customers","email":"test@example.com","password":"test-password"})), json!("customers/test@example.com")),
            ("/api/send-verification-code", Some(json!({"applicationId":"admin/app-customers","dest":"test@example.com","method":"forget","type":"email"})), json!(true)),
            ("/api/set-password", Some(json!({"userOwner":"customers","userName":"test@example.com","newPassword":"new-password","code":"012345"})), json!(true)),
        ]))), None);
        assert_eq!(api.signup_email_domains().unwrap(), ["example.com"]);
        api.signup(" test@example.com ", "test-password").unwrap();
        api.send_password_reset_code("test@example.com").unwrap();
        api.reset_password("test@example.com", "012345", "new-password").unwrap();
        assert!(api.http.0.lock().unwrap().is_empty());
    }

    #[test]
    fn login_and_refresh_use_the_official_api_origin() {
        struct TestHttp(Mutex<Vec<String>>);
        impl Http for TestHttp {
            fn send(&self, req: Request) -> crate::remote::Result<crate::remote::Response> {
                self.0.lock().unwrap().push(req.url);
                Ok(crate::remote::Response { status: 200, body: serde_json::to_vec(&json!({
                    "status": "ok",
                    "data": {"accessToken": "test-access", "refreshToken": "test-refresh", "expiresAt": 100, "sessionExpiresAt": 200}
                })).unwrap(), ..Default::default() })
            }
        }
        let api = ApiClient::new(TestHttp(Mutex::default()), None);
        api.login("test@example.com", "test-password").unwrap();
        api.refresh().unwrap();
        assert_eq!(*api.http.0.lock().unwrap(), [
            "https://api.qynotes.com/api/client/v1/login",
            "https://api.qynotes.com/api/client/v1/refresh",
        ]);
    }

    #[test]
    fn device_sessions_name_this_client_and_sign_out_others() {
        struct TestHttp(Mutex<Vec<(String, Value)>>);
        impl Http for TestHttp {
            fn send(&self, req: Request) -> crate::remote::Result<crate::remote::Response> {
                let path = req.url.rsplit('/').next().unwrap().to_string();
                let body = req.body.as_deref().map_or(Value::Null, |b| serde_json::from_slice(b).unwrap());
                let gone = body["sessionId"] == "gone";
                let reply = match path.as_str() {
                    "login" | "refresh" => json!({"status":"ok","data":{"accessToken":"a","refreshToken":"r","expiresAt":u64::MAX,"sessionExpiresAt":u64::MAX}}),
                    "sessions" => json!({"status":"ok","data":{"sessions":[{"id":"me","deviceName":"Mac","platform":"macos","appVersion":"1.0","lastActiveAt":9,"createdAt":1,"current":true},{"id":"old"}]}}),
                    _ if gone => json!({"status":"error","code":"session_not_found","msg":"","data":null}),
                    _ => json!({"status":"ok","data":{"revoked":1}}),
                };
                self.0.lock().unwrap().push((path, body));
                Ok(crate::remote::Response { status: if gone { 404 } else { 200 }, body: serde_json::to_vec(&reply).unwrap(), ..Default::default() })
            }
        }
        let api = ApiClient::new(TestHttp(Mutex::default()), None)
            .with_client(ClientInfo { device_id: "mac-1".into(), device_name: "Mac".into(), platform: "macos".into(), app_version: "1.0".into() });
        api.login("a@example.com", "pw").unwrap();
        api.refresh().unwrap();
        let list = api.device_sessions().unwrap();
        assert!(list[0].current && list[0].last_active_at == 9);
        assert_eq!(list[1], DeviceSession { id: "old".into(), ..Default::default() });
        api.revoke_sessions(Some("old")).unwrap();
        api.revoke_sessions(Some("gone")).unwrap();
        api.revoke_sessions(None).unwrap();
        let sent = api.http.0.lock().unwrap();
        assert_eq!(sent[0].1, json!({"username":"a@example.com","password":"pw","deviceId":"mac-1","deviceName":"Mac","platform":"macos","appVersion":"1.0"}));
        assert_eq!(sent[1].1, json!({"refreshToken":"r","deviceId":"mac-1","deviceName":"Mac","platform":"macos","appVersion":"1.0"}));
        assert_eq!(sent[3], ("sessions-revoke".into(), json!({"sessionId":"old"})));
        assert_eq!(sent[5].1, json!({"others":true}));
    }

    #[test]
    fn simultaneous_expired_requests_refresh_the_session_once() {
        use std::sync::{Barrier, atomic::{AtomicUsize, Ordering}};
        struct TestHttp(AtomicUsize);
        impl Http for TestHttp {
            fn send(&self, req: Request) -> crate::remote::Result<crate::remote::Response> {
                assert!(req.url.ends_with("/refresh"));
                assert_eq!(self.0.fetch_add(1, Ordering::SeqCst), 0);
                Ok(crate::remote::Response { status: 200, body: serde_json::to_vec(&json!({
                    "status":"ok", "data":{"accessToken":"new-access","refreshToken":"new-refresh","expiresAt":u64::MAX,"sessionExpiresAt":u64::MAX}
                })).unwrap(), ..Default::default() })
            }
        }
        let api = ApiClient::new(TestHttp(AtomicUsize::new(0)), Some(Tokens {
            access_token: "old-access".into(), refresh_token: "old-refresh".into(), expires_at: u64::MAX, session_expires_at: u64::MAX,
        }));
        let old_requests = Barrier::new(2);
        let request = || api.with_access(|token| {
            if token == "old-access" {
                old_requests.wait();
                return Err(ApiError::new(401, "invalid_token", "expired"));
            }
            assert_eq!(token, "new-access");
            Ok(())
        }).unwrap();
        std::thread::scope(|scope| {
            let other = scope.spawn(request);
            request();
            other.join().unwrap();
        });
        assert_eq!(api.http.0.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn update_profile_posts_only_specified_fields() {
        struct TestHttp(Mutex<Vec<(String, Value)>>);
        impl Http for TestHttp {
            fn send(&self, req: Request) -> crate::remote::Result<crate::remote::Response> {
                let body: Value = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
                self.0.lock().unwrap().push((req.url, body));
                Ok(crate::remote::Response {
                    status: 200,
                    body: serde_json::to_vec(&json!({
                        "status": "ok",
                        "data": {
                            "id": "u1", "name": "a@example.com", "email": "a@example.com",
                            "displayName": "新昵称", "avatar": "data:image/png;base64,AA==", "customAvatar": true
                        }
                    })).unwrap(),
                    ..Default::default()
                })
            }
        }
        let api = ApiClient::new(TestHttp(Mutex::default()), Some(Tokens {
            access_token: "tok".into(), refresh_token: "ref".into(), expires_at: u64::MAX, session_expires_at: u64::MAX,
        }));
        let p = api.update_profile(Some("新昵称"), Some("data:image/png;base64,AA==")).unwrap();
        assert_eq!(p.display_name, "新昵称");
        assert!(p.custom_avatar);
        let calls = api.http.0.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "https://api.qynotes.com/api/client/v1/profile");
        assert_eq!(calls[0].1, json!({"displayName": "新昵称", "avatar": "data:image/png;base64,AA=="}));
    }
}
