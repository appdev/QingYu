//! The server is a QingYu device. The browser only configures its binding and reads status.

use crate::library::{Library, atomic, read_json};
use anyhow::Result;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use fdl_core::remote::{
    UreqHttp,
    qingyu::{
        api::{API_ORIGIN, ApiClient, ClientInfo, Profile, Subscription, Tokens, Usage, now_secs},
        live::{self, LiveError},
        crypto::{KEY_FILE_PATH, KeyEnvelope, SyncKey, decode_cached_key, encode_cached_key, parse_key_envelope},
        s3::{CloudV2Store, ObjectStore},
        sync::{KeyState, check_key_state, unlock_with_password},
    },
};
use fdl_core::web_library::{QingYuCommand as Command, QingYuKey, QingYuReport, QingYuStatus};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc, atomic::{AtomicBool, Ordering}},
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_secs(180);
const SAVE_DELAY: Duration = Duration::from_secs(2);
const EXPIRED: &str = "轻羽登录已过期，请退出后重新登录。";
const RETRY: Duration = Duration::from_secs(300);
const CONNECT_FAILED: &str = "无法连接轻羽云。请检查账号会话、订阅和服务器网络。";
const STORAGE_CHANGED: &str = "轻羽的云仓库已变更。请退出后重新连接，再确认绑定。";

#[derive(Clone, Serialize, Deserialize)]
struct Stored {
    origin: String,
    account: String,
    #[serde(default)]
    profile: Option<Profile>,
    #[serde(default)]
    subscription: Option<Subscription>,
    #[serde(default)]
    usage: Option<Usage>,
    tokens: Tokens,
    repository: String,
    bound: bool,
    key: Option<String>,
}

struct Session {
    file: PathBuf,
    stored: Arc<Mutex<Stored>>,
    active: Arc<AtomicBool>,
    api: Arc<ApiClient<UreqHttp>>,
}

const DEVICE_NAME: &str = "QingYu Web";

/// Kept beside the session, so that it outlives the container and differs between two libraries on
/// one computer. Without one (the file cannot be written) the server only adds a sign-in.
fn device_id(session: &Path) -> String {
    let path = session.with_file_name("qingyu-device");
    if let Ok(id) = std::fs::read_to_string(&path) && !id.trim().is_empty() { return id.trim().to_string() }
    let Ok(id) = crate::random().map(|bytes| URL_SAFE_NO_PAD.encode(bytes)) else { return String::new() };
    if atomic(&path, |out| Ok(std::io::Write::write_all(out, id.as_bytes())?)).is_err() {
        eprintln!("could not save the QingYu device id");
        return String::new();
    }
    id
}

fn account_api(session: &Path, tokens: Option<Tokens>) -> ApiClient<UreqHttp> {
    ApiClient::new(UreqHttp::new(None), tokens).with_client(ClientInfo::new(device_id(session), DEVICE_NAME, "web"))
}

impl Session {
    fn new(file: PathBuf, stored: Stored) -> Self {
        let api = account_api(&file, Some(stored.tokens.clone()));
        let stored = Arc::new(Mutex::new(stored));
        let save_to = file.clone();
        let state = stored.clone();
        let active = Arc::new(AtomicBool::new(true));
        let enabled = active.clone();
        let api = api.with_token_hook(move |tokens| {
            let mut state = state.lock().unwrap();
            if !enabled.load(Ordering::Relaxed) { return }
            state.tokens = tokens.clone();
            if write_session(&save_to, &state).is_err() { eprintln!("could not persist rotated QingYu tokens"); }
        });
        Self { file, stored, active, api: Arc::new(api) }
    }

    fn change(&self, amend: impl FnOnce(&mut Stored)) -> Result<()> {
        let mut state = self.stored.lock().unwrap();
        let mut next = state.clone();
        amend(&mut next);
        write_session(&self.file, &next)?;
        *state = next;
        Ok(())
    }
}

fn write_session(file: &Path, state: &Stored) -> Result<()> {
    // The temporary file makes the replacement atomic and is private to the server user.
    atomic(file, |out| Ok(serde_json::to_writer(out, state)?))
}

enum Event { Sync, Expired }

struct Live {
    stop: mpsc::Sender<()>,
    events: mpsc::Receiver<Event>,
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

impl Live {
    fn start(api: Arc<ApiClient<UreqHttp>>) -> std::io::Result<Self> {
        let (stop, stopped) = mpsc::channel();
        let (tx, events) = mpsc::channel();
        std::thread::Builder::new().name("qingyu-live".into()).spawn(move || {
            let device = fdl_core::device::device().id;
            let mut delay = Duration::from_secs(2);
            let mut reconnect = false;
            while matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                let token = api.ensure_access_token();
                if stopped.try_recv().is_ok() { break }
                let result = token.map(|token| live::connect(API_ORIGIN, &token, &device));
                let auth = match result {
                    Ok(Ok(mut feed)) => {
                        if reconnect { let _ = tx.send(Event::Sync); }
                        reconnect = true;
                        delay = Duration::from_secs(2);
                        let mut ping = Instant::now();
                        loop {
                            if stopped.try_recv().is_ok() { feed.close(); return }
                            if ping.elapsed() >= Duration::from_secs(25) {
                                if feed.ping().is_err() { break }
                                ping = Instant::now();
                            }
                            match feed.read() {
                                Ok(Some(event)) if event.device != device => { let _ = tx.send(Event::Sync); }
                                Ok(_) => {}
                                Err(_) => break,
                            }
                        }
                        feed.close();
                        false
                    }
                    Ok(Err(LiveError::Auth)) => {
                        if stopped.try_recv().is_ok() { break }
                        api.refresh().is_err_and(|e| e.is_auth_expired())
                    }
                    Ok(Err(LiveError::Offline(_))) => false,
                    Err(e) => e.is_auth_expired(),
                };
                if auth { let _ = tx.send(Event::Expired); break }
                if !matches!(stopped.recv_timeout(delay), Err(mpsc::RecvTimeoutError::Timeout)) { break }
                delay = (delay * 2).min(Duration::from_secs(30));
            }
        })?;
        Ok(Self { stop, events })
    }
}

pub struct QingYu {
    file: PathBuf,
    session: Option<Session>,
    store: Option<Box<dyn ObjectStore>>,
    key: Option<SyncKey>,
    key_state: Option<KeyState>,
    last: Option<(u64, QingYuReport)>,
    last_error: Option<&'static str>,
    next: Instant,
    live: Option<Live>,
    expired: bool,
}

impl QingYu {
    pub fn open(directory: &Path) -> Self {
        let file = directory.join("qingyu-session.json");
        let (session, last_error) = match read_json::<Stored>(&file) {
            Ok(Some(state)) if state.origin == API_ORIGIN => (Some(Session::new(file.clone(), state)), None),
            Ok(None) => (None, None),
            _ => (None, Some("无法读取服务端轻羽会话。请重新登录轻羽。")),
        };
        Self { file, session, store: None, key: None, key_state: None, last: None, last_error, next: Instant::now(), live: None, expired: false }
    }

    pub fn status(&self) -> QingYuStatus {
        let (account, profile, subscription, usage, bound, cached) = self.session.as_ref().map_or_else(Default::default, |s| {
            let state = s.stored.lock().unwrap();
            (Some(state.account.clone()), state.profile.clone(), state.subscription.clone(), state.usage.clone(), state.bound, state.key.is_some())
        });
        let key = if self.key.is_some() || cached && self.key_state.is_none() { QingYuKey::Ready } else {
            match self.key_state {
                Some(KeyState::New) => QingYuKey::New,
                Some(KeyState::Locked) => QingYuKey::Locked,
                Some(KeyState::MissingKey) => QingYuKey::Missing,
                _ => QingYuKey::Unknown,
            }
        };
        QingYuStatus { account, profile, subscription, usage, bound, key, last_sync: self.last.as_ref().map(|(time, _)| *time),
            result: self.last.as_ref().map(|(_, r)| r.clone()), error: self.expired.then_some(EXPIRED).or(self.last_error).map(str::to_owned), revision: None }
    }

    fn enabled(&self) -> bool {
        !self.expired && self.session.as_ref().is_some_and(|s| {
            let state = s.stored.lock().unwrap();
            state.bound && (self.key.is_some() || self.key_state.is_none() && state.key.is_some())
        })
    }

    pub fn saved(&mut self, now: Instant) {
        if self.enabled() && self.next > now { self.next = now + SAVE_DELAY; }
    }

    pub fn due(&mut self) -> bool {
        if !self.enabled() { self.live = None; return false }
        if let Some(live) = &self.live {
            for event in live.events.try_iter() {
                match event {
                    Event::Sync => self.next = Instant::now(),
                    Event::Expired => self.expired = true,
                }
            }
            if self.expired {
                self.live = None;
                return false
            }
        } else if self.key.is_some() && let Some(s) = &self.session {
            self.live = Live::start(s.api.clone()).ok();
        }
        Instant::now() >= self.next
    }

    pub fn command(&mut self, command: Command) -> Result<(), &'static str> {
        match command {
            Command::Login { email, password } => {
                if email.trim().is_empty() || password.is_empty() { return Err("请输入账号和密码。") }
                self.login(|api| api.login(&email, &password))
            }
            Command::DeviceLink { code } => {
                let code = code.trim();
                if code.len() != 43 || !code.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) { return Err("轻羽设备码无效。") }
                self.login(|api| api.redeem_device_link(code, DEVICE_NAME))
            }
            Command::Unlock { password } => {
                if password.is_empty() { return Err("请输入仓库密钥密码。") }
                self.connect()?;
                let store = self.store.as_ref().expect("connected");
                if self.key_state == Some(KeyState::MissingKey) { return Err("云仓库已有数据，但缺少密钥文件。") }
                let key = unlock_with_password(store.as_ref(), &password).map_err(|_| "无法解锁仓库。请检查仓库密码或轻羽云的连接。")?;
                self.cache_key(key)?;
                self.next = Instant::now();
                Ok(())
            }
            Command::Bind | Command::Unbind => {
                let bind = matches!(command, Command::Bind);
                let session = self.session.as_ref().ok_or("请先登录轻羽。")?;
                if bind && self.key.is_none() && session.stored.lock().unwrap().key.is_none() { return Err("请先解锁云仓库。") }
                session.change(|s| s.bound = bind).map_err(|_| "保存绑定状态失败。")?;
                if !bind { self.live = None; }
                self.next = Instant::now();
                Ok(())
            }
            Command::Refresh => self.refresh_account(),
            Command::Logout => self.logout(),
            Command::Sync => unreachable!("sync runs with the library locked"),
        }.inspect(|_| self.last_error = None)
    }

    fn login(&mut self, login: impl FnOnce(&ApiClient<UreqHttp>) -> Result<Tokens, fdl_core::remote::qingyu::api::ApiError>) -> Result<(), &'static str> {
        if self.session.is_some() { return Err("切换账号前请先退出当前轻羽账号。") }
        let api = account_api(&self.file, None);
        login(&api).map_err(|e| if e.status == 401 { "轻羽账号、密码或设备码无效。" } else { CONNECT_FAILED })?;
        let api = Arc::new(api);
        let result = (|| {
            let profile = api.me().map_err(|_| CONNECT_FAILED)?;
            let store = CloudV2Store::connect(api.clone()).map_err(|_| CONNECT_FAILED)?;
            let key_state = check_key_state(&store).map_err(|_| CONNECT_FAILED)?;
            let key = if key_state == KeyState::V1Ready { Some(unlock_with_password(&store, "").map_err(|_| CONNECT_FAILED)?) } else { None };
            let account = [&profile.email, &profile.name, &profile.id].into_iter().find(|value| !value.is_empty()).ok_or(CONNECT_FAILED)?.clone();
            let state = Stored { origin: API_ORIGIN.into(), account, profile: Some(profile),
                subscription: api.subscription().ok(), usage: api.usage().ok(), tokens: api.current_tokens().ok_or(CONNECT_FAILED)?,
                repository: store.repository().to_string(), bound: false, key: key.as_ref().map(|key| encode_cached_key(key.raw())) };
            write_session(&self.file, &state).map_err(|_| "无法保存服务端轻羽会话。")?;
            self.session = Some(Session::new(self.file.clone(), state));
            self.key = key;
            self.key_state = Some(key_state);
            Ok(())
        })();
        if result.is_err() { let _ = api.logout(); }
        result
    }

    fn refresh_account(&mut self) -> Result<(), &'static str> {
        let session = self.session.as_ref().ok_or("请先登录轻羽。")?;
        let profile = session.api.me().map_err(|e| {
            if e.is_auth_expired() { self.expired = true; self.live = None; EXPIRED } else { CONNECT_FAILED }
        })?;
        let subscription = session.api.subscription().ok();
        let usage = session.api.usage().ok();
        session.change(|s| { s.profile = Some(profile); s.subscription = subscription; s.usage = usage; })
            .map_err(|_| "无法保存轻羽账号状态。")?;
        self.store = None;
        self.connect()
    }

    fn logout(&mut self) -> Result<(), &'static str> {
        self.live = None;
        {
            // Serialize deletion with the token hook, including a rotation already writing.
            let _guard = self.session.as_ref().map(|s| s.stored.lock().unwrap());
            match std::fs::remove_file(&self.file) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err("无法清理服务端轻羽会话。"),
            }
            if let Some(s) = &self.session { s.active.store(false, Ordering::Relaxed); }
        }
        // Remote revocation can wait for network I/O. Never hold the host's sync lock for it.
        if let Some(session) = self.session.take() && session.api.current_tokens().is_some()
            && std::thread::Builder::new().name("qingyu-logout".into()).spawn(move || {
                if session.api.logout().is_err() { eprintln!("QingYu remote logout failed"); }
            }).is_err() { eprintln!("Could not start QingYu remote logout"); }
        self.store = None;
        self.key = None;
        self.key_state = None;
        self.expired = false;
        self.last = None;
        Ok(())
    }

    fn connect(&mut self) -> Result<(), &'static str> {
        if self.store.is_some() { return Ok(()) }
        let session = self.session.as_ref().ok_or("请先登录轻羽。")?;
        let store = CloudV2Store::connect(session.api.clone()).map_err(|_| CONNECT_FAILED)?;
        let cached = {
            let state = session.stored.lock().unwrap();
            if state.repository != store.repository() { return Err(STORAGE_CHANGED) }
            state.key.clone()
        };
        let state = check_key_state(&store).map_err(|_| CONNECT_FAILED)?;
        let key = match state {
            KeyState::V1Ready => Some(unlock_with_password(&store, "").map_err(|_| CONNECT_FAILED)?),
            KeyState::Locked => {
                if let Some(cached) = cached {
                    let bytes = store.get(KEY_FILE_PATH).map_err(|_| CONNECT_FAILED)?.ok_or(CONNECT_FAILED)?;
                    let key_id = match parse_key_envelope(&bytes).map_err(|_| CONNECT_FAILED)? {
                        KeyEnvelope::V2Password { key_id, .. } => key_id,
                        KeyEnvelope::V1Bucket { .. } => return Err(CONNECT_FAILED),
                    };
                    let key = decode_cached_key(&cached).ok().and_then(|raw| SyncKey::from_raw(raw).ok())
                        .filter(|key| key.key_id() == key_id);
                    if key.is_none() { session.change(|s| s.key = None).map_err(|_| "无法清理过期仓库密钥。")?; }
                    key
                } else { None }
            }
            _ => None,
        };
        self.key_state = Some(state);
        if key.is_none() { self.live = None; }
        self.key = key;
        self.store = Some(Box::new(store));
        Ok(())
    }

    fn cache_key(&mut self, key: SyncKey) -> Result<(), &'static str> {
        self.session.as_ref().ok_or("请先登录轻羽。")?
            .change(|s| s.key = Some(encode_cached_key(key.raw()))).map_err(|_| "保存服务端仓库密钥失败。")?;
        self.key = Some(key);
        Ok(())
    }

    pub fn sync(&mut self, library: &mut Library) -> Result<(), &'static str> {
        let result = self.sync_inner(library, |api, device| api.sync_poke(device).map(|_| ()));
        self.next = Instant::now() + if result.is_ok() { INTERVAL } else { RETRY };
        self.last_error = result.as_ref().err().copied();
        result
    }

    fn sync_inner(&mut self, library: &mut Library, poke: impl FnOnce(&ApiClient<UreqHttp>, &str) -> Result<(), fdl_core::remote::qingyu::api::ApiError>) -> Result<(), &'static str> {
        if self.expired { return Err(EXPIRED) }
        if !self.session.as_ref().is_some_and(|s| s.stored.lock().unwrap().bound) { return Err("请先绑定服务器笔记库。") }
        self.connect()?;
        let (Some(store), Some(key)) = (&self.store, &self.key) else { return Err("请先解锁云仓库。") };
        let result = library.sync_qingyu(store.as_ref(), key);
        let report = match result {
            Ok(r) => r,
            Err(_) => {
                self.store = None;
                return Err("轻羽同步失败。请检查云仓库连接和仓库密码后重试。");
            }
        };
        if report.published && let Some(s) = &self.session && let Err(e) = poke(&s.api, &fdl_core::device::device().id) {
            if e.is_auth_expired() { self.expired = true; self.live = None; }
            eprintln!("QingYu sync notification failed");
        }
        self.last = Some((now_secs(), report.into()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use fdl_core::{
        remote::qingyu::{s3::GetResult, sync::sync_folder},
        web_library::{Change, Contents, Save},
    };
    use std::collections::BTreeMap;

    fn session(bound: bool) -> Stored {
        Stored {
            origin: API_ORIGIN.into(), account: "user@example.test".into(), repository: "repository".into(), bound,
            profile: None, subscription: None, usage: None,
            tokens: Tokens { access_token: "test-access-value".into(), refresh_token: "test-refresh-value".into(), expires_at: 5, session_expires_at: 10 },
            key: Some(encode_cached_key(&[7; 32])),
        }
    }

    #[test]
    fn restores_binding_without_exposing_credentials() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("qingyu-session.json");
        write_session(&file, &session(true)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let mut sync = QingYu::open(temp.path());
        assert!(sync.due());
        let status = serde_json::to_value(sync.status()).unwrap();
        assert_eq!(status["account"], "user@example.test");
        assert_eq!(status["bound"], true);
        assert_eq!(status["key"], "ready");
        for value in ["test-access-value", "test-refresh-value", &encode_cached_key(&[7; 32])] {
            assert!(!status.to_string().contains(value));
        }
        sync.command(Command::Unbind).unwrap();
        assert!(!QingYu::open(temp.path()).due());
    }

    #[test]
    fn each_library_keeps_its_own_device_id() {
        let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let session = one.path().join("qingyu-session.json");
        let id = device_id(&session);
        assert!(!id.is_empty() && id.len() <= 64);
        assert_eq!(device_id(&session), id);
        assert_ne!(device_id(&two.path().join("qingyu-session.json")), id);
        assert_eq!(device_id(&one.path().join("missing/qingyu-session.json")), "");
    }

    #[derive(Clone, Default)]
    struct Vault(Arc<Mutex<BTreeMap<String, Vec<u8>>>>);

    impl ObjectStore for Vault {
        fn repository(&self) -> &str { "repository" }
        fn get(&self, path: &str) -> Result<Option<Vec<u8>>, String> { Ok(self.0.lock().unwrap().get(path).cloned()) }
        fn get_if_changed(&self, path: &str, etag: Option<&str>) -> Result<GetResult, String> {
            let Some(body) = self.get(path)? else { return Ok(GetResult::Absent) };
            let tag = fdl_core::remote::qingyu::crypto::sha256_hex(&body);
            Ok(if Some(tag.as_str()) == etag { GetResult::Unchanged } else { GetResult::Found { body, etag: Some(tag) } })
        }
        fn put(&self, path: &str, bytes: Vec<u8>) -> Result<(), String> { self.0.lock().unwrap().insert(path.into(), bytes); Ok(()) }
        fn put_if_absent(&self, path: &str, bytes: Vec<u8>) -> Result<bool, String> {
            if self.exists(path)? { return Ok(false) }
            self.put(path, bytes)?;
            Ok(true)
        }
        fn put_if_match(&self, path: &str, bytes: Vec<u8>, etag: Option<&str>) -> Result<bool, String> {
            if etag.is_some() && !matches!(self.get_if_changed(path, etag)?, GetResult::Unchanged) { return Ok(false) }
            self.put(path, bytes)?;
            Ok(true)
        }
        fn exists(&self, path: &str) -> Result<bool, String> { Ok(self.0.lock().unwrap().contains_key(path)) }
        fn delete(&self, path: &str) -> Result<(), String> { self.0.lock().unwrap().remove(path); Ok(()) }
    }

    #[test]
    fn logout_does_not_wait_for_live_or_allow_late_token_writes() {
        let temp = tempfile::tempdir().unwrap();
        let mut q = QingYu::open(temp.path());
        let s = Session::new(q.file.clone(), session(true));
        let api = s.api.clone();
        let tokens = api.current_tokens().unwrap();
        api.set_tokens(Some(tokens.clone()));
        assert!(q.file.exists());
        api.set_tokens(None); // The test has no remote session to revoke.
        q.session = Some(s);
        let (stop, stopped) = mpsc::channel();
        let (release, waiting) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            stopped.recv().unwrap();
            waiting.recv_timeout(Duration::from_secs(2)).unwrap();
            api.set_tokens(Some(tokens));
        });
        q.live = Some(Live { stop, events: mpsc::channel().1 });
        q.command(Command::Logout).unwrap();
        assert!(!q.file.exists() && q.live.is_none());
        release.send(()).unwrap();
        worker.join().unwrap();
        assert!(!q.file.exists());
    }

    #[test]
    fn saves_debounce_and_remote_events_bypass_the_timer() {
        let tmp = tempfile::tempdir().unwrap();
        let mut q = QingYu::open(tmp.path());
        let now = Instant::now();
        q.next = now + INTERVAL;
        q.saved(now);
        assert_eq!(q.next, now + INTERVAL);
        q.session = Some(Session::new(q.file.clone(), session(true)));
        q.saved(now);
        q.saved(now + Duration::from_secs(1));
        assert_eq!(q.next, now + Duration::from_secs(3));
        assert!(!q.due());
        let (stop, stopped) = mpsc::channel();
        q.live = Some(Live { stop, events: mpsc::channel().1 });
        q.command(Command::Unbind).unwrap();
        assert!(stopped.try_recv().is_ok() && !q.due());
        q.command(Command::Bind).unwrap();
        q.next = now + INTERVAL;
        let (tx, events) = mpsc::channel();
        q.live = Some(Live { stop: mpsc::channel().0, events });
        tx.send(Event::Sync).unwrap();
        assert!(q.due());
        tx.send(Event::Expired).unwrap();
        assert!(!q.due() && q.live.is_none());
    }

    #[test]
    fn server_library_syncs_both_ways_and_keeps_its_checkpoint_private() {
        let local = tempfile::tempdir().unwrap();
        let remote = tempfile::tempdir().unwrap();
        let vault = Vault::default();
        let key = SyncKey::from_raw([7; 32]).unwrap();
        std::fs::write(remote.path().join("From QingYu.md"), "remote content").unwrap();
        sync_folder(remote.path(), &vault, &key).unwrap();

        let mut library = Library::open(local.path()).unwrap();
        let revision = library.snapshot().unwrap().revision;
        let body = "browser content";
        let saved = library.save(Save { id: "7d8b859a-e603-46df-a139-180124781409".into(), revision, base: None, client: String::new(), changes: vec![
            Change { path: "From Web.md".into(), value: Contents::File(STANDARD.encode(body)) },
        ] }).unwrap();
        let mut sync = QingYu::open(library.state_dir());
        sync.session = Some(Session::new(sync.file.clone(), session(true)));
        sync.store = Some(Box::new(vault.clone()));
        sync.key = Some(key.clone());
        let mut pokes = 0;
        sync.sync_inner(&mut library, |_, id| { assert!(!id.is_empty()); pokes += 1; Ok(()) }).unwrap();
        assert_eq!(pokes, 1);

        let snapshot = library.snapshot().unwrap();
        assert_ne!(snapshot.revision, saved.revision);
        assert!(snapshot.files.iter().any(|item| item.path == "From QingYu.md"));
        assert!(!snapshot.files.iter().any(|item| item.path.starts_with(".qingyu/sync-")));
        sync_folder(remote.path(), &vault, &key).unwrap();
        assert_eq!(std::fs::read_to_string(remote.path().join("From Web.md")).unwrap(), body);
        sync.sync_inner(&mut library, |_, _| { pokes += 1; Ok(()) }).unwrap();
        assert_eq!(pokes, 1);
        assert_eq!(library.revision().unwrap(), snapshot.revision);
    }
}
