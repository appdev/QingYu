//! 轻羽云同步桌面后台运行时：
//! - 单后台工作线程处理认证、令牌轮换、密钥解锁、存储 v2 连接与定时增量同步
//! - 本地状态与凭据保存在 `<app_data>/qingyu/`（凭据文件权限 0600）
//! - 主线程通过轻量定时 pump 将状态变化同步到全局 [`QingYu`]

use super::{AccountHttp, BoundFolder, DeviceCode, DeviceLinkFailure, QingYu, SyncBackend, SyncPhase, View, account_api};
use crate::design::{toast, Toast, ToastTone};
use crate::l10n::{diagnostic, tr};
use fdl_core::remote::qingyu::api::{
    now_secs, ApiClient, ApiError, DeviceLink, DeviceSession, Profile, Tokens, API_ORIGIN,
};
use fdl_core::remote::qingyu::crypto::{decode_cached_key, decode_recovery_key, encode_cached_key, encode_recovery_key, sha256_hex, SyncKey, REMOTE_MANIFEST_KEY};
use fdl_core::remote::qingyu::model::{Subscription, Usage};
use fdl_core::remote::qingyu::s3::{CloudV2Store, CustomS3Config, CustomS3Store, ObjectStore};
use fdl_core::remote::qingyu::share;
use fdl_core::remote::qingyu::sync::{
    key_status, resolve_conflict as resolve_conflict_file, rewrap_password, scan_conflicts,
    sync_folder_with_progress_and_retry, unlock_password_protected, unlock_with_password,
    unlock_with_recovery, Checkpoint, ConflictAction, KeyState, LEGACY_PASSWORDLESS,
};
use gpui::{AnyWindowHandle, App, Global, Task};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

const AUTO_SYNC_INTERVAL: Duration = Duration::from_secs(180);
const CUSTOM_S3_AUTO_SYNC_INTERVAL: Duration = Duration::from_secs(30);
const SAVE_SYNC_DEBOUNCE: Duration = Duration::from_secs(2);
const ERROR_BACKOFF: Duration = Duration::from_secs(300);
const FOCUS_SYNC_THROTTLE: Duration = Duration::from_secs(3);
const QUIT_WAIT: Duration = Duration::from_secs(5);
const LIVE_PING_INTERVAL: Duration = Duration::from_secs(30);
/// 事件驱动 pump 的最高刷新频率（与上游 9f20f3bf 一致，避免连续保存或进度推送刷屏）。
#[cfg_attr(target_os = "android", allow(dead_code))]
const PUMP_TURN: Duration = Duration::from_millis(200);
/// Android 需在每轮检查平台网络恢复标志，保持 500 ms 轮询。
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
const ANDROID_PUMP_POLL: Duration = Duration::from_millis(500);

/// 选中同步的那一边；登录和 S3 配置各存各的，这里只记哪边在同步。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Backend { #[default] Official, CustomS3 }

impl Backend {
    fn public(self) -> SyncBackend { match self { Backend::Official => SyncBackend::QingYu, Backend::CustomS3 => SyncBackend::S3 } }
    fn of(b: SyncBackend) -> Self { match b { SyncBackend::QingYu => Backend::Official, SyncBackend::S3 => Backend::CustomS3 } }
    /// 密钥缓存和「导出过恢复密钥」记录的前缀：S3 的仓库名就是前缀，可能和轻羽的重名，所以分开记。
    fn tag(self) -> &'static str { match self { Backend::Official => "qingyu:", Backend::CustomS3 => "s3:" } }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedState {
    #[serde(default)]
    backend: Backend,
    /// Identifies the server that issued the saved session.
    #[serde(default)]
    api_origin: String,
    #[serde(default)]
    profile: Option<Profile>,
    /// 登录过期的账号：账号页照样显示头像和邮箱，等重新登录
    #[serde(default)]
    expired: Option<Profile>,
    #[serde(default)]
    folder_key: Option<String>,
    #[serde(default)]
    folder_name: Option<String>,
    #[serde(default)]
    folder_path: Option<PathBuf>,
    /// 旧版单独的暂停状态，读入时并进 `sync_enabled`
    #[serde(default, skip_serializing)]
    paused: bool,
    /// 云同步总开关（None 表示旧版升级：已登录或已配 S3 默认开，全新安装默认关）
    #[serde(default)]
    sync_enabled: Option<bool>,
    /// 上次拉取到的套餐/用量/密钥/同步时间快照，启动与进入「设置 › 同步」时首屏立即渲染
    #[serde(default)]
    subscription: Option<Subscription>,
    #[serde(default)]
    usage: Option<Usage>,
    #[serde(default)]
    key_state: Option<KeyState>,
    #[serde(default)]
    last_repo: Option<String>,
    #[serde(default)]
    last_synced_at: Option<u64>,
    /// 在本机导出过恢复密钥的仓库（带后端前缀），没导出过的在密钥行提醒一句
    #[serde(default)]
    recovery_saved: BTreeSet<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedSecrets {
    #[serde(default)]
    s3: Option<CustomS3Config>,
    #[serde(default)]
    tokens: Option<Tokens>,
    /// 解锁过的 32 字节数据密钥（Base64），按「后端前缀 + repository」各存一份，来回切换不用重输
    #[serde(default)]
    cached_keys: BTreeMap<String, String>,
    /// 旧版只缓存一个仓库，读入时并进 `cached_keys`
    #[serde(default, skip_serializing)]
    cached_key_repo: Option<String>,
    #[serde(default, skip_serializing)]
    cached_key_b64: Option<String>,
}

impl SavedSecrets {
    fn migrated(mut self, backend: Backend) -> Self {
        if let (Some(repo), Some(b64)) = (self.cached_key_repo.take(), self.cached_key_b64.take()) {
            self.cached_keys.entry(format!("{}{repo}", backend.tag())).or_insert(b64);
        }
        self
    }

    /// 退出或断开一边时，丢掉这一边所有仓库的密钥
    fn forget_keys(&mut self, backend: Backend) {
        self.cached_keys.retain(|k, _| !k.starts_with(backend.tag()));
    }
}

fn home_dir() -> PathBuf {
    if cfg!(mobile) || std::env::var_os("QUIET_MD_HOME").is_some() {
        return fdl_core::app_dirs::local_data_dir().join("qingyu");
    }
    let base = dirs::data_local_dir()
        .or_else(dirs::config_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("QingYu")
}

fn state_path() -> PathBuf {
    home_dir().join("state.json")
}

fn secrets_path() -> PathBuf {
    home_dir().join("secrets.json")
}

fn avatars_dir() -> PathBuf {
    home_dir().join("avatars")
}

fn resolve_avatar_url(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() { return None; }
    if s.starts_with("https://") || s.starts_with("http://") { return Some(s.to_string()); }
    if s.starts_with('/') { return Some(format!("{}{s}", API_ORIGIN.trim_end_matches('/'))); }
    None
}

fn avatar_cache_hash(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() { return None; }
    if s.starts_with("data:") { return Some(sha256_hex(s.as_bytes())); }
    resolve_avatar_url(s).map(|u| sha256_hex(u.as_bytes()))
}

/// 若已缓存过该头像地址的本机文件，直接返回路径（启动时无需等网络）。
fn cached_avatar_for(profile: Option<&Profile>) -> Option<String> {
    let hash = avatar_cache_hash(profile?.avatar.as_deref()?)?;
    let prefix = format!("avatar-{}.", &hash[..16]);
    fs::read_dir(avatars_dir()).ok()?.flatten().find_map(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        (name.starts_with(&prefix) && e.path().is_file()).then(|| e.path().to_string_lossy().into_owned())
    })
}

/// 下载并缓存轻羽云账号头像到本地 `<app_data>/qingyu/avatars/`；失败时静默回退到首字母头像。
fn fetch_avatar_for(profile: Option<&Profile>) -> Option<String> {
    use fdl_core::remote::{Http, Request};
    let raw = profile?.avatar.as_deref()?.trim();
    if raw.is_empty() { return None; }
    if let Some(hit) = cached_avatar_for(profile) { return Some(hit); }
    let (bytes, hash) = if let Some((b, _)) = fdl_core::whiteboard::data_url_bytes(raw) {
        (b, sha256_hex(raw.as_bytes()))
    } else {
        let url = resolve_avatar_url(raw)?;
        #[cfg(target_os = "ios")]
        let http = AccountHttp::new();
        #[cfg(not(target_os = "ios"))]
        let http = AccountHttp::new(None);
        let resp = http.send(Request { method: "GET".into(), url: url.clone(), headers: vec![], body: None }).ok()?;
        if !(200..300).contains(&resp.status) || resp.body.is_empty() || resp.body.len() > 4 * 1024 * 1024 {
            return None;
        }
        (resp.body, sha256_hex(url.as_bytes()))
    };
    let ext = match image::guess_format(&bytes).ok()? {
        image::ImageFormat::Png => "png",
        image::ImageFormat::Jpeg => "jpg",
        image::ImageFormat::WebP => "webp",
        image::ImageFormat::Gif => "gif",
        _ => return None,
    };
    let dir = avatars_dir();
    fs::create_dir_all(&dir).ok()?;
    let name = format!("avatar-{}.{ext}", &hash[..16]);
    let dst = dir.join(&name);
    let tmp = dir.join(format!("{name}.part"));
    fs::write(&tmp, &bytes).ok()?;
    fs::rename(&tmp, &dst).ok()?;
    if let Ok(rd) = fs::read_dir(&dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with("avatar-") && n != name { let _ = fs::remove_file(e.path()); }
        }
    }
    Some(dst.to_string_lossy().into_owned())
}

static SECRETS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn load_state() -> SavedState {
    fs::read(state_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_state(s: &SavedState) {
    let _ = write_state(s);
}

fn write_state(s: &SavedState) -> anyhow::Result<()> {
    let p = state_path();
    if let Some(dir) = p.parent() { fs::create_dir_all(dir)?; }
    let tmp = p.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    let res = fs::write(&tmp, serde_json::to_vec_pretty(s)?).and_then(|()| fs::rename(&tmp, &p));
    if res.is_err() { let _ = fs::remove_file(&tmp); }
    res?;
    Ok(())
}

fn load_secrets_from(path: &Path, backend: Backend) -> SavedSecrets {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<SavedSecrets>(&b).ok())
        .unwrap_or_default()
        .migrated(backend)
}

fn load_secrets_unlocked() -> SavedSecrets {
    load_secrets_from(&secrets_path(), load_state().backend)
}

fn load_secrets() -> SavedSecrets {
    let _guard = SECRETS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_secrets_unlocked()
}

fn write_secrets_to(p: &Path, s: &SavedSecrets) -> anyhow::Result<()> {
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir)?;
    }
    use std::io::Write;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    let tmp = p.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let res = (|| -> anyhow::Result<()> {
        let mut file = options.open(&tmp)?;
        file.write_all(&serde_json::to_vec_pretty(s)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, p)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

fn save_secrets_unlocked(s: &SavedSecrets) -> anyhow::Result<()> {
    write_secrets_to(&secrets_path(), s)
}

fn update_secrets(f: impl FnOnce(&mut SavedSecrets)) -> anyhow::Result<SavedSecrets> {
    let _guard = SECRETS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut sec = load_secrets_unlocked();
    f(&mut sec);
    save_secrets_unlocked(&sec)?;
    Ok(sec)
}

fn clear_secrets() {
    let _guard = SECRETS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = fs::remove_file(secrets_path());
}

pub(super) enum UnlockKey { Password(String), Recovery(String) }

enum Cmd {
    Login { email: String, password: String, window: AnyWindowHandle },
    Activate(Backend),
    DisconnectS3 { window: AnyWindowHandle },
    ChangeKey { old: Option<String>, new: String },
    ExportRecovery { password: String, reply: Sender<Result<String, String>> },
    #[cfg_attr(mobile, allow(dead_code))]
    LinkDevice,
    #[cfg(mobile)]
    RedeemLink { code: String, window: AnyWindowHandle },
    ConnectS3(CustomS3Config),
    Logout { window: AnyWindowHandle },
    Unlock { key: UnlockKey, reply: Sender<Result<(), String>> },
    Redeem { code: String },
    RefreshAccount,
    UpdateProfile { display_name: Option<String>, avatar: Option<String>, reply: Sender<Result<(), String>> },
    Share { account: String, source: String, action: Box<share::Action>, control: Arc<share::Control>, reply: Sender<anyhow::Result<share::State>> },
    ShareSaved { account: String, source: String, note: Arc<share::SavedNote>, control: Arc<share::Control> },
    ShareRevoked { account: String, source: String },
    #[allow(dead_code)]
    SetWorkspace(BoundFolder),
    SyncNow,
    RemotePoke,
    AuthExpired(Arc<std::sync::atomic::AtomicBool>),
    Saved,
    ResolveConflict { conflict_rel: String, action: ConflictAction },
    Focused,
    Blurred,
    #[cfg(target_os = "android")]
    Online,
    SetSyncEnabled(bool),
    Quit(Sender<()>),
}

struct Update {
    view: View,
    share_api: Option<Arc<ApiClient<AccountHttp>>>,
    toast: Option<(AnyWindowHandle, &'static str)>,
    poke: bool,
}

#[derive(Clone)]
struct UpdateTx {
    tx: Sender<Update>,
    wake: Option<Arc<async_lock::Semaphore>>,
}

impl UpdateTx {
    fn new(tx: Sender<Update>, wake: Option<Arc<async_lock::Semaphore>>) -> Self {
        Self { tx, wake }
    }

    fn send(&self, update: Update) {
        if self.tx.send(update).is_ok()
            && let Some(wake) = &self.wake
        {
            wake.add_permits(1);
        }
    }
}

impl From<Sender<Update>> for UpdateTx {
    fn from(tx: Sender<Update>) -> Self {
        Self { tx, wake: None }
    }
}

struct Runtime {
    tx: Sender<Cmd>,
    share_api: RefCell<Option<Arc<ApiClient<AccountHttp>>>>,
    shares: RefCell<BTreeMap<(String, String), Weak<share::Control>>>,
    _pump: Task<()>,
}

impl Global for Runtime {}

impl Runtime {
    fn share_control(&self, account: &str, source: &str) -> Arc<share::Control> {
        let mut shares = self.shares.borrow_mut();
        shares.retain(|_, control| control.strong_count() != 0);
        let entry = shares.entry((account.into(), source.into())).or_default();
        if let Some(control) = entry.upgrade() { return control; }
        let control = Arc::new(share::Control::default());
        *entry = Arc::downgrade(&control);
        control
    }
}

fn current_workspace(cx: &App) -> Option<BoundFolder> {
    let store = cx.try_global::<crate::shared_store::SharedStore>()?;
    store.top_folders().into_iter().find(|(_, _, _, err)| err.is_none())
        .map(|(key, name, path, _)| BoundFolder { key, name, path })
}

pub fn init(cx: &mut App) {
    let (cmd_tx, cmd_rx) = channel::<Cmd>();
    let (view_tx, view_rx) = channel::<Update>();
    let initial_ws = current_workspace(cx);
    // Android 需每轮轮询平台网络恢复标志；桌面与 iOS 仅在收到工作线程更新或本地写入时唤醒，
    // 并节流到最多每 200 ms 一轮，静置时不再定时唤醒主循环。
    #[cfg(target_os = "android")]
    let woken: Option<Arc<async_lock::Semaphore>> = None;
    #[cfg(not(target_os = "android"))]
    let woken = Some(Arc::new(async_lock::Semaphore::new(0)));

    let (writes, written) = channel();
    let wake_writes = woken.clone();
    fdl_core::journal::on_local_write(move |path| {
        if writes.send(path.to_path_buf()).is_ok()
            && let Some(wake) = &wake_writes
        {
            wake.add_permits(1);
        }
    });

    let cmd_tx_worker = cmd_tx.clone();
    let update_tx = UpdateTx::new(view_tx, woken.clone());
    let _ = std::thread::Builder::new()
        .name("qingyu-sync".into())
        .spawn(move || worker_loop(cmd_rx, cmd_tx_worker, update_tx, initial_ws));

    let pump = cx.spawn(async move |cx| {
        // 同步线程在之后的每次更新里都带着同一句提示，直到下一个操作清掉；只有变了才往下交，免得 toast 反复弹
        let mut last_notice: Option<String> = None;
        let mut last_turn: Option<Instant> = None;
        loop {
            match &woken {
                Some(sem) => {
                    sem.acquire().await.forget();
                    while let Some(g) = sem.try_acquire() { g.forget() }
                    if let Some(prev) = last_turn {
                        let since = prev.elapsed();
                        if since < PUMP_TURN {
                            cx.background_executor().timer(PUMP_TURN - since).await;
                            while let Some(g) = sem.try_acquire() { g.forget() }
                        }
                    }
                    last_turn = Some(Instant::now());
                }
                None => cx.background_executor().timer(ANDROID_PUMP_POLL).await,
            }
            let paths = written.try_iter().collect::<Vec<_>>();
            if !paths.is_empty() { cx.update(|cx| {
                if let Some(folder) = &QingYu::view(cx).folder && paths.iter().any(|p| crate::disk_poll::shared_path(&folder.path, p)) {
                    QingYu::saved(cx);
                }
            }); }
            #[cfg(target_os = "android")]
            if crate::android::take_online() { cx.update(QingYu::online); }
            let mut latest = None;
            let mut toasts = Vec::new();
            let mut poke = false;
            while let Ok(update) = view_rx.try_recv() {
                latest = Some((update.view, update.share_api));
                toasts.extend(update.toast);
                poke |= update.poke;
            }
            if let Some((mut v, api)) = latest {
                if v.notice == last_notice { v.notice = None; } else { last_notice = v.notice.clone(); }
                cx.update(|cx| {
                    cx.global::<Runtime>().share_api.replace(api);
                    let prev = QingYu::view(cx);
                    if poke
                        || (matches!(v.sync, SyncPhase::Synced { downloaded: 1.., .. }) && prev.sync != v.sync)
                        || prev.conflicts != v.conflicts
                    {
                        crate::disk_poll::suppress_sync_echo();
                        crate::disk_poll::poke();
                    }
                    if v.bucket.is_some() && QingYu::view(cx).bucket.is_none() {
                        for window in crate::app::workspaces(cx) {
                            let _ = window.update(cx, |w, _, _| { w.qingyu.s3_form = None; });
                        }
                    }
                    crate::profile::set_account(v.profile.as_ref().map(|p| {
                        let who = [&p.display_name, &p.name, &p.email].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default();
                        (who, v.avatar_path.clone())
                    }));
                    QingYu::set(cx, v);
                    for window in crate::app::workspaces(cx) {
                        #[cfg(mobile)]
                        let _ = window.update(cx, |w, window, cx| w.qy_mobile_update(window, cx));
                        #[cfg(not(mobile))]
                        let _ = window.update(cx, |w, window, cx| w.qy_after_login(window, cx));
                    }
                    for (window, message) in toasts {
                        toast::show(window, Toast::new(ToastTone::Success, message), cx);
                    }
                });
            }
        }
    });

    cx.set_global(Runtime { tx: cmd_tx, share_api: RefCell::default(), shares: RefCell::default(), _pump: pump });
    cx.on_app_quit(|cx| { quit(cx); async {} }).detach();
}

fn send(cmd: Cmd, cx: &App) {
    if cx.has_global::<Runtime>() {
        let _ = cx.global::<Runtime>().tx.send(cmd);
    }
}

pub(crate) fn share_request(account: String, source: String, action: share::Action, cx: &App)
    -> (Receiver<anyhow::Result<share::State>>, Arc<share::Control>) {
    let (reply, rx) = channel();
    let Some(runtime) = cx.try_global::<Runtime>() else { return (rx, Arc::default()); };
    let control = runtime.share_control(&account, &source);
    let revoke = matches!(action, share::Action::Revoke(_));
    if revoke || matches!(action, share::Action::Inspect) && control.uploading().is_some() {
        let api = runtime.share_api.borrow().clone().filter(|_| QingYu::view(cx).profile.as_ref().is_some_and(|p| p.id == account));
        let tx = runtime.tx.clone();
        let control = control.clone();
        let _ = std::thread::Builder::new().name("qingyu-share-status".into()).spawn(move || {
            let result = match api {
                Some(api) => share::run(api.as_ref(), &home_dir(), &account, &source, action, &control),
                None => Err(ApiError::new(401, "invalid_token", "尚未登录轻羽账号").into()),
            };
            if revoke && result.is_ok() { let _ = tx.send(Cmd::ShareRevoked { account, source }); }
            let _ = reply.send(result);
        });
    } else {
        let _ = runtime.tx.send(Cmd::Share { account, source, action: Box::new(action), control: control.clone(), reply });
    }
    (rx, control)
}

/// 登录着这个账号的设备。同步线程可能正忙着传文件，这里另开线程问，不排队。
pub(super) fn device_sessions(cx: &App) -> Option<Receiver<Result<Vec<DeviceSession>, ApiError>>> {
    account_request(|api| api.device_sessions(), cx)
}

/// 让另一台设备退出登录；`None` 是本机以外的全部。
pub(super) fn revoke_sessions(id: Option<String>, cx: &App) -> Option<Receiver<Result<(), ApiError>>> {
    account_request(move |api| api.revoke_sessions(id.as_deref()), cx)
}

fn account_request<T: Send + 'static>(ask: impl FnOnce(&ApiClient<AccountHttp>) -> Result<T, ApiError> + Send + 'static, cx: &App) -> Option<Receiver<Result<T, ApiError>>> {
    let runtime = cx.try_global::<Runtime>()?;
    let api = runtime.share_api.borrow().clone()?;
    let (reply, rx) = channel();
    let tx = runtime.tx.clone();
    let _ = std::thread::Builder::new().name("qingyu-devices".into()).spawn(move || {
        let result = ask(&api);
        // 本机自己被踢了：让同步线程去核对，账号页换成重新登录
        if result.as_ref().is_err_and(ApiError::is_auth_expired) { let _ = tx.send(Cmd::RefreshAccount); }
        let _ = reply.send(result);
    });
    Some(rx)
}

pub(crate) fn queue_share_update(account: String, source: String, note: share::SavedNote, cx: &App) {
    let Some(runtime) = cx.try_global::<Runtime>() else { return; };
    let control = runtime.share_control(&account, &source);
    let _ = runtime.tx.send(Cmd::ShareSaved { account, source, note: Arc::new(note), control });
}

pub fn login(email: String, password: String, window: AnyWindowHandle, cx: &mut App) {
    pending(cx);
    send(Cmd::Login { email, password, window }, cx);
}

fn pending(cx: &mut App) {
    let mut view = QingYu::view(cx).clone();
    view.busy = true;
    view.error = None;
    view.notice = None;
    QingYu::set(cx, view);
}

#[cfg_attr(mobile, allow(dead_code))]
pub fn create_device_link(cx: &mut App) {
    let mut view = QingYu::view(cx).clone();
    if view.busy || view.profile.is_none() { return; }
    view.busy = true;
    view.device_link = None;
    if cx.global::<Runtime>().tx.send(Cmd::LinkDevice).is_err() {
        view.busy = false;
        view.device_link = Some(Err(device_link_error(None, Instant::now())));
    }
    QingYu::set(cx, view);
}

#[cfg(mobile)]
pub fn redeem_link(code: String, window: AnyWindowHandle, cx: &mut App) {
    pending(cx);
    send(Cmd::RedeemLink { code, window }, cx);
}

pub fn connect_s3(config: CustomS3Config, cx: &mut App) {
    pending(cx);
    send(Cmd::ConnectS3(config), cx);
}

pub fn logout(window: AnyWindowHandle, cx: &mut App) {
    send(Cmd::Logout { window }, cx);
}

pub(super) fn unlock(key: UnlockKey, cx: &mut App) -> Receiver<Result<(), String>> {
    let (reply, rx) = channel();
    if let Some(runtime) = cx.try_global::<Runtime>()
        && runtime.tx.send(Cmd::Unlock { key, reply }).is_ok()
    {
        pending(cx);
    }
    rx
}

pub fn redeem(code: String, cx: &mut App) {
    send(Cmd::Redeem { code }, cx);
}

pub fn refresh_account(cx: &mut App) {
    send(Cmd::RefreshAccount, cx);
}

pub fn update_profile(display_name: Option<String>, avatar: Option<String>, cx: &App) -> Receiver<Result<(), String>> {
    let (reply, rx) = channel();
    if let Some(runtime) = cx.try_global::<Runtime>() {
        if runtime.tx.send(Cmd::UpdateProfile { display_name, avatar, reply }).is_err() {
            let (tx, err_rx) = channel();
            let _ = tx.send(Err(tr("同步服务未就绪。", "Sync service is not ready.").into()));
            return err_rx;
        }
    } else {
        let _ = reply.send(Err(tr("尚未登录轻羽账号。", "Not signed in to QingYu Cloud.").into()));
    }
    rx
}

pub fn activate(backend: SyncBackend, cx: &mut App) {
    pending(cx);
    send(Cmd::Activate(Backend::of(backend)), cx);
}

pub fn disconnect_s3(window: AnyWindowHandle, cx: &mut App) {
    send(Cmd::DisconnectS3 { window }, cx);
}

pub fn change_key(old: Option<String>, new: String, cx: &mut App) {
    pending(cx);
    send(Cmd::ChangeKey { old, new }, cx);
}

/// 核对当前密钥后交回恢复密钥。只经这条回信走，不进 View，免得被克隆到各处。
pub fn export_recovery(password: String, cx: &App) -> Receiver<Result<String, String>> {
    let (reply, rx) = channel();
    if let Some(runtime) = cx.try_global::<Runtime>() { let _ = runtime.tx.send(Cmd::ExportRecovery { password, reply }); }
    rx
}

pub fn set_workspace(key: String, name: String, path: PathBuf, cx: &mut App) {
    send(Cmd::SetWorkspace(BoundFolder { key, name, path }), cx);
}

pub fn focused(cx: &mut App) {
    send(Cmd::Focused, cx);
}

#[cfg(target_os = "android")]
pub fn online(cx: &mut App) {
    send(Cmd::Online, cx);
}

pub fn set_sync_enabled(enabled: bool, cx: &mut App) {
    send(Cmd::SetSyncEnabled(enabled), cx);
}

fn redact_log_line(line: &str, home: Option<&str>) -> String {
    let mut out = if let Some(h) = home.filter(|h| !h.is_empty()) {
        line.replace(h, "~")
    } else {
        line.to_string()
    };
    for marker in ["Bearer ", "token=", "access_token=", "refresh_token=", "secret=", "secretAccessKey", "password="] {
        if let Some(pos) = out.find(marker) {
            out.truncate(pos + marker.len());
            out.push_str("<redacted>");
        }
    }
    out
}

/// 生成供排障复制的脱敏同步日志：含应用版本、后端状态、同步记录路径（绝不含笔记正文或密钥）与最近同步日志行。
pub fn sync_log(view: &View) -> String {
    use std::fmt::Write;
    let home = dirs::home_dir().map(|p| p.display().to_string());
    let redact_path = |p: &Path| {
        let s = p.display().to_string();
        match home.as_deref().filter(|h| !h.is_empty()) {
            Some(h) if s.starts_with(h) => format!("~{}", &s[h.len()..]),
            _ => s,
        }
    };
    let mut out = String::new();
    let _ = writeln!(out, "QingYu {} ({} {})", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH);
    let backend = match view.active {
        Some(SyncBackend::QingYu) => format!("QingYu Cloud ({API_ORIGIN})"),
        Some(SyncBackend::S3) => match &view.bucket {
            Some((bucket, endpoint)) => format!("Custom S3 (bucket={bucket}, endpoint={endpoint})"),
            None => "Custom S3".into(),
        },
        None => "None".into(),
    };
    let _ = writeln!(
        out,
        "backend: {backend} | sync_enabled: {} | key_unlocked: {}",
        view.sync_enabled, view.key_unlocked
    );
    let _ = writeln!(out, "phase: {:?}", view.sync);
    if let Some(ref f) = view.folder {
        let _ = writeln!(out, "folder: {} ({})", f.name, redact_path(&f.path));
        if let Some(repo) = load_state().last_repo {
            let cp = Checkpoint::load(&f.path, &repo);
            let files = cp.baseline.as_ref().map_or(0, |b| b.files.len());
            let _ = writeln!(
                out,
                "checkpoint: files={files} unresolved_conflicts={} missing_downloads={}",
                cp.unresolved_conflicts.len(),
                cp.missing_downloads.len()
            );
        }
    }
    if !view.conflicts.is_empty() {
        let _ = writeln!(out, "conflicts ({}):", view.conflicts.len());
        for c in view.conflicts.iter().take(30) {
            let _ = writeln!(out, "  - {} (copy: {}, {} B)", c.original_rel, c.conflict_rel, c.size);
        }
    }
    if !view.missing_downloads.is_empty() {
        let _ = writeln!(out, "missing_downloads ({}):", view.missing_downloads.len());
        for m in view.missing_downloads.iter().take(50) {
            let short = &m.hash[..12.min(m.hash.len())];
            let _ = writeln!(out, "  - {} [{}] strikes={} reason={}", m.label, short, m.strikes, redact_log_line(&m.reason, home.as_deref()));
        }
    }
    if let Ok(raw) = fs::read_to_string(crate::logging::path()) {
        let lines: Vec<String> = raw
            .lines()
            .filter(|l| l.contains("qingyu") || l.contains("PANIC") || l.contains("ERROR"))
            .map(|l| redact_log_line(l, home.as_deref()))
            .collect();
        let start = lines.len().saturating_sub(120);
        if !lines[start..].is_empty() {
            let _ = writeln!(out, "\nrecent sync log:");
            for line in &lines[start..] {
                let _ = writeln!(out, "{line}");
            }
        }
    }
    out
}

fn quit(cx: &App) {
    if !cx.has_global::<Runtime>() { return; }
    let (tx, rx) = channel();
    if cx.global::<Runtime>().tx.send(Cmd::Quit(tx)).is_ok() && !crate::platform::restarting() {
        let _ = rx.recv_timeout(QUIT_WAIT);
    }
}

pub fn sync_now(cx: &mut App) {
    send(Cmd::SyncNow, cx);
}

pub fn saved(cx: &App) {
    send(Cmd::Saved, cx);
}

pub fn blurred(cx: &App) {
    send(Cmd::Blurred, cx);
}

pub fn resolve_conflict(conflict_rel: String, action: ConflictAction, cx: &App) {
    send(Cmd::ResolveConflict { conflict_rel, action }, cx);
}

// ---------- 后台线程状态机 ----------

struct QueuedShare { note: Arc<share::SavedNote>, control: Arc<share::Control>, due: Instant }

struct LiveWatcher {
    stop: Arc<std::sync::atomic::AtomicBool>,
    account: String,
}

impl Drop for LiveWatcher {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

struct Worker {
    state: SavedState,
    secrets: SavedSecrets,
    api: Option<Arc<ApiClient<AccountHttp>>>,
    store: Option<Box<dyn ObjectStore>>,
    sync_key: Option<SyncKey>,
    workspace: Option<BoundFolder>,
    sync_enabled: bool,
    foreground: bool,
    live: Option<LiveWatcher>,
    view: View,
    tx: UpdateTx,
    last_sync_attempt: Instant,
    last_focus_sync: Option<Instant>,
    pending_save_at: Option<Instant>,
    share_updates: BTreeMap<(String, String), QueuedShare>,
    /// 刚用恢复密钥解锁：这时可以不输旧密钥直接设新的
    recovered: bool,
}

impl Worker {
    fn new(tx: impl Into<UpdateTx>, workspace: Option<BoundFolder>) -> Self {
        let mut w = Self::restore(load_state(), load_secrets(), tx);
        w.workspace = workspace;
        w
    }

    fn restore(state: SavedState, secrets: SavedSecrets, tx: impl Into<UpdateTx>) -> Self {
        let tx = tx.into();
        let mut secrets = secrets.migrated(state.backend);
        let mut state = state;
        // A session from another server or of unknown origin cannot be used on QingYu Cloud. A custom S3 setup stays.
        if state.api_origin != API_ORIGIN {
            if secrets.s3.is_none() {
                (state, secrets) = (SavedState::default(), SavedSecrets::default());
            } else {
                secrets.tokens = None;
                secrets.forget_keys(Backend::Official);
                state.profile = None;
                state.expired = None;
                state.subscription = None;
                state.usage = None;
            }
        }
        let has_official = secrets.tokens.is_some() && state.profile.is_some();
        let has_s3 = secrets.s3.is_some();
        // 旧版停在暂停的，升级后按关闭云同步算，不擅自恢复
        if std::mem::take(&mut state.paused) { state.sync_enabled = Some(false); }
        let sync_enabled = state.sync_enabled.unwrap_or(has_official || has_s3);
        let active_backend = match state.backend {
            Backend::Official if has_official => Some(Backend::Official),
            Backend::CustomS3 if has_s3 => Some(Backend::CustomS3),
            _ => None,
        };
        let folder = match (&state.folder_key, &state.folder_name, &state.folder_path) {
            (Some(k), Some(n), Some(p)) => Some(BoundFolder {
                key: k.clone(),
                name: n.clone(),
                path: p.clone(),
            }),
            _ => None,
        };
        let cached_key_unlocked = active_backend.is_some_and(|b| {
            state.last_repo.as_deref().is_some_and(|repo| {
                let id = format!("{}{repo}", b.tag());
                secrets.cached_keys.contains_key(&id)
            })
        });
        let cached_missing = folder
            .as_ref()
            .zip(state.last_repo.as_deref())
            .map(|(f, repo)| Checkpoint::load(&f.path, repo).missing_downloads.into_values().collect())
            .unwrap_or_default();
        let avatar_path = cached_avatar_for(state.profile.as_ref().or(state.expired.as_ref()));
        let initial_sync = if !sync_enabled {
            SyncPhase::Idle
        } else if let Some(at) = state.last_synced_at.filter(|_| active_backend.is_some() && cached_key_unlocked) {
            SyncPhase::Synced { at, uploaded: 0, downloaded: 0, conflicts: 0, skipped_non_md: 0 }
        } else {
            SyncPhase::Idle
        };
        let view = View {
            ready: false,
            busy: false,
            sync_enabled,
            profile: state.profile.clone(),
            expired: state.expired.clone(),
            avatar_path,
            bucket: secrets.s3.as_ref().map(|c| (c.bucket.clone(), c.endpoint.clone())),
            active: active_backend.map(Backend::public),
            conditional_writes: true,
            device_link: None,
            subscription: state.subscription.clone(),
            usage: state.usage.clone(),
            key_state: state.key_state.clone(),
            key_unlocked: cached_key_unlocked,
            recovery_saved: false,
            recovered: false,
            folder,
            sync: initial_sync,
            progress: None,
            conflicts: Vec::new(),
            missing_downloads: cached_missing,
            share_errors: BTreeMap::new(),
            error: None,
            notice: None,
        };
        Self {
            state,
            secrets,
            api: None,
            store: None,
            sync_key: None,
            workspace: None,
            sync_enabled,
            foreground: true,
            live: None,
            view,
            tx,
            last_sync_attempt: Instant::now(),
            last_focus_sync: None,
            pending_save_at: None,
            share_updates: BTreeMap::new(),
            recovered: false,
        }
    }

    fn emit(&self) {
        self.emit_with(None, false);
    }

    fn emit_update(&self, toast: Option<(AnyWindowHandle, &'static str)>) {
        self.emit_with(toast, false);
    }

    fn emit_with(&self, toast: Option<(AnyWindowHandle, &'static str)>, poke: bool) {
        let share_api = self.api.clone().filter(|_| self.view.profile.is_some());
        let mut view = self.view.clone();
        view.active = self.active().map(Backend::public);
        view.sync_enabled = self.sync_enabled;
        view.bucket = self.secrets.s3.as_ref().map(|c| (c.bucket.clone(), c.endpoint.clone()));
        // 还没连上仓库（离线、关着同步）时按上次的仓库认，免得误报没保存过
        view.recovery_saved = self.key_id().or_else(|| Some(format!("{}{}", self.active()?.tag(), self.state.last_repo.as_ref()?)))
            .is_some_and(|id| self.state.recovery_saved.contains(&id));
        view.recovered = self.recovered && self.sync_key.is_some();
        self.tx.send(Update { view, share_api, toast, poke });
    }

    /// 正在同步的那一边：选中的后端还连着才算（轻羽要有会话和账号，S3 要有配置）。
    fn active(&self) -> Option<Backend> {
        match self.state.backend {
            Backend::Official if self.secrets.tokens.is_some() && self.view.profile.is_some() => Some(Backend::Official),
            Backend::CustomS3 if self.secrets.s3.is_some() => Some(Backend::CustomS3),
            _ => None,
        }
    }

    /// 当前仓库在密钥缓存和恢复密钥记录里的名字
    fn key_id(&self) -> Option<String> {
        Some(format!("{}{}", self.active()?.tag(), self.store.as_ref()?.repository()))
    }

    /// 选中的那一边断开了（退出账号、断开 S3）：停下同步，丢掉它的连接和解锁状态。
    fn stop_active(&mut self) {
        self.store = None;
        self.sync_key = None;
        self.recovered = false;
        self.last_focus_sync = None;
        self.pending_save_at = None;
        self.view.key_state = None;
        self.view.key_unlocked = false;
        self.view.conflicts.clear();
        self.view.missing_downloads.clear();
        self.view.conditional_writes = true;
        self.view.sync = SyncPhase::Idle;
        self.state.key_state = None;
        self.state.last_repo = None;
        self.state.last_synced_at = None;
    }

    /// 退出或断开之后存盘：两边都没了就整个删掉凭据文件。
    fn save_after_removal(&mut self) {
        save_state(&self.state);
        if self.secrets.tokens.is_none() && self.secrets.s3.is_none() {
            clear_secrets();
            self.secrets = SavedSecrets::default();
        } else {
            let keep_tokens = self.secrets.tokens.is_some();
            let s3 = self.secrets.s3.clone();
            let cached_keys = self.secrets.cached_keys.clone();
            if let Ok(sec) = update_secrets(|sec| {
                if !keep_tokens { sec.tokens = None; }
                sec.s3 = s3;
                sec.cached_keys = cached_keys;
            }) {
                self.secrets = sec;
            }
        }
    }

    fn session_api(api: ApiClient<AccountHttp>) -> Arc<ApiClient<AccountHttp>> {
        Arc::new(api.with_token_hook(|tok| {
            let _ = update_secrets(|sec| {
                sec.tokens = Some(tok.clone());
            });
        }))
    }

    fn ensure_workspace_bound(&mut self) -> bool {
        if self.active().is_none() {
            return false;
        }
        let Some(ws) = self.workspace.clone() else { return false; };
        if self.view.folder.as_ref() == Some(&ws) {
            return false;
        }
        self.state.folder_key = Some(ws.key.clone());
        self.state.folder_name = Some(ws.name.clone());
        self.state.folder_path = Some(ws.path.clone());
        save_state(&self.state);
        self.view.folder = Some(ws);
        true
    }

    fn boot(&mut self) {
        self.ensure_workspace_bound();
        self.refresh_conflicts();
        // 先把本地缓存的账号、空间、密钥和同步状态立即推给界面，避免启动或打开同步设置时逐项跳动。
        self.view.ready = true;
        // 云同步关着也建好账号连接，改资料、添加设备照常可用；这里不发请求
        if let Some(tokens) = self.secrets.tokens.clone() {
            self.api = Some(Self::session_api(account_api(Some(tokens))));
        }
        self.emit();
        if !self.sync_enabled {
            return;
        }
        self.refresh_account_inner(false);
        self.ensure_workspace_bound();
        self.refresh_conflicts();
        self.emit();
        if self.sync_key.is_some() && self.view.folder.is_some() {
            self.handle_sync(false);
        }
    }

    /// 登录过期：轻羽云停下，头像和邮箱留给账号页提示重新登录。
    fn expire_session(&mut self) {
        self.mark_expired();
        save_state(&self.state);
    }

    fn mark_expired(&mut self) {
        if self.active() == Some(Backend::Official) { self.stop_active(); }
        if let Some(profile) = self.view.profile.take() {
            self.state.expired = Some(profile.clone());
            self.view.expired = Some(profile);
        }
        self.view.device_link = None;
        self.view.subscription = None;
        self.view.usage = None;
        self.state.profile = None;
        self.state.subscription = None;
        self.state.usage = None;
    }

    /// 刷新轻羽账号（登录着就刷，不论在不在同步），再重连正在同步的那一边。
    fn refresh_account_inner(&mut self, clear_msg: bool) {
        if self.api.is_none() && self.active().is_none() { return; }
        self.view.busy = true;
        if clear_msg {
            self.view.error = None;
            self.view.notice = None;
        }
        self.emit();

        let mut account_ok = true;
        if let Some(api) = self.api.clone() {
            match api.me() {
                Ok(profile) => {
                    self.state.expired = None; self.view.expired = None;
                    self.state.profile = Some(profile.clone());
                    self.view.avatar_path = fetch_avatar_for(Some(&profile)); self.view.profile = Some(profile);
                    if let Ok(sub) = api.subscription() {
                        self.state.subscription = Some(sub.clone());
                        self.view.subscription = Some(sub);
                    }
                    if let Ok(usage) = api.usage() {
                        self.state.usage = Some(usage.clone());
                        self.view.usage = Some(usage);
                    }
                    save_state(&self.state);
                }
                Err(e) => {
                    account_ok = false;
                    if e.is_auth_expired() {
                        self.expire_session();
                    } else {
                        self.view.error = Some(crate::localized_format!("获取轻羽账号信息失败：{}", "Couldn’t load your QingYu account: {}", e));
                    }
                }
            }
        }
        if self.sync_enabled && (self.active() == Some(Backend::CustomS3) || account_ok && self.active().is_some()) {
            self.connect_store_and_key();
        }
        self.view.busy = false;
        self.emit();
    }

    fn connect_store_and_key(&mut self) {
        let store: Result<Box<dyn ObjectStore>, String> = match self.active() {
            Some(Backend::CustomS3) => {
                let Some(config) = self.secrets.s3.clone() else { return };
                CustomS3Store::connect(config).map(|s| Box::new(s) as _)
            }
            Some(Backend::Official) => {
                let Some(api) = self.api.clone() else { return };
                CloudV2Store::connect(api).map(|s| Box::new(s) as _)
            }
            None => return,
        };
        match store {
            Ok(store) => {
                let status = key_status(&*store);
                self.check_store(store, status);
            }
            Err(e) => self.view.error = Some(diagnostic(&e)),
        }
    }

    fn check_store(&mut self, store: Box<dyn ObjectStore>, status: Result<(KeyState, Option<String>), String>) {
        let cache = self.active().map(|b| format!("{}{}", b.tag(), store.repository()));
        self.view.key_state = None;
        self.view.key_unlocked = false;
        self.sync_key = None;
        self.recovered = false;
        match status {
            Ok((ks, key_id)) => {
                if ks == KeyState::Locked
                    && let Some(b64) = cache.as_ref().and_then(|c| self.secrets.cached_keys.get(c))
                    && let Ok(raw) = decode_cached_key(b64)
                    && key_id.as_deref() == Some(sha256_hex(&raw).as_str())
                {
                    self.sync_key = SyncKey::from_raw(raw).ok();
                }
                if ks == KeyState::V1Ready {
                    if self.active() == Some(Backend::CustomS3) { self.view.error = Some(diagnostic(LEGACY_PASSWORDLESS)); }
                    else { self.sync_key = unlock_with_password(&*store, "").ok(); }
                }
                self.view.key_state = Some(ks.clone());
                self.view.key_unlocked = self.sync_key.is_some();
                self.state.key_state = Some(ks);
                self.state.last_repo = Some(store.repository().to_string());
                save_state(&self.state);
                if let Some(ref f) = self.view.folder {
                    self.view.missing_downloads = Checkpoint::load(&f.path, store.repository()).missing_downloads.into_values().collect();
                }
            }
            Err(e) => self.view.error = Some(crate::localized_format!("检查远端密钥失败：{}", "Couldn’t check the vault key: {}", diagnostic(&e))),
        }
        self.store = Some(store);
    }

    fn handle_login(&mut self, window: AnyWindowHandle, link: bool, authorize: impl FnOnce(&ApiClient<AccountHttp>) -> Result<Tokens, ApiError>) {
        self.view.busy = true;
        self.view.error = None;
        self.view.notice = None;
        self.emit();

        let api = account_api(None);
        // 只记步骤和状态码，令牌、设备码都不进日志
        let failed = |step: &str, e: &ApiError| {
            crate::logging::write(&format!("qingyu sign-in failed at {step}: HTTP {} {}", e.status, e.code));
            sign_in_error(e, link && step == "authorize")
        };
        let session = authorize(&api).map_err(|e| failed("authorize", &e)).and_then(|tokens| {
            let profile = api.me().map_err(|e| failed("me", &e))?;
            let secrets = update_secrets(|sec| {
                sec.tokens = Some(tokens);
            })
            .map_err(|e| crate::localized_format!("无法保存轻羽会话：{}", "Couldn’t save the QingYu session: {}", e))?;
            Ok((secrets, profile))
        });
        match session {
            Ok((secrets, profile)) => {
                if self.state.profile.as_ref().map(|p| &p.id) != Some(&profile.id) {
                    self.share_updates.clear();
                    self.view.share_errors.clear();
                }
                // 自定义 S3 正在同步时登录只是登上账号，不抢同步；总开关关着就不算在同步
                let s3_syncing = self.sync_enabled && self.active() == Some(Backend::CustomS3);
                self.state.expired = None; self.view.expired = None;
                self.state.profile = Some(profile.clone());
                self.view.avatar_path = fetch_avatar_for(Some(&profile)); self.view.profile = Some(profile);
                // Replace the credentials before recording their issuer.
                self.state.api_origin = API_ORIGIN.to_string();
                self.secrets = secrets;
                self.api = Some(Self::session_api(api));
                self.sync_enabled = true;
                self.state.sync_enabled = Some(true);
                self.view.sync_enabled = true;
                if !s3_syncing {
                    self.state.backend = Backend::Official;
                    self.stop_active();
                }
                save_state(&self.state);
                self.refresh_account_inner(false);
                self.ensure_workspace_bound();
                if self.view.error.is_none() {
                    self.emit_update(Some((window, tr("已登录轻羽账号。", "Signed in to QingYu."))));
                }
                if self.sync_enabled && self.sync_key.is_some() && self.view.folder.is_some() {
                    self.handle_sync(false);
                }
            }
            Err(e) => {
                self.view.busy = false;
                self.view.error = Some(e);
                self.emit();
            }
        }
    }

    /// 保存一份 S3 配置。轻羽云正在同步时只存下来，等用户在 S3 页签里点「改为同步到这里」；否则直接开始同步到这里。
    fn handle_connect_s3(&mut self, config: CustomS3Config) {
        self.view.busy = true;
        self.view.error = None;
        self.view.notice = None;
        self.emit();
        // 云同步关着时不算轻羽云在同步，免得一保存反而把它打开
        let take_over = !(self.sync_enabled && self.active() == Some(Backend::Official));
        match CustomS3Store::connect(config.clone()).and_then(|store| {
            let status = key_status(&store)?;
            if status.0 == KeyState::V1Ready { return Err(LEGACY_PASSWORDLESS.into()); }
            if status.0 == KeyState::MissingKey { return Err("远端同步密钥缺失，已停止以保护已有笔记".into()); }
            let secrets = update_secrets(|sec| {
                sec.s3 = Some(config.clone());
                sec.forget_keys(Backend::CustomS3);
            })
            .map_err(|e| e.to_string())?;
            Ok((store, secrets, status))
        }) {
            Ok((store, secrets, status)) => {
                self.secrets = secrets;
                self.sync_enabled = true;
                self.state.sync_enabled = Some(true);
                self.view.sync_enabled = true;
                if take_over {
                    self.state.backend = Backend::CustomS3;
                    self.stop_active();
                    save_state(&self.state);
                    self.check_store(Box::new(store), Ok(status));
                    self.ensure_workspace_bound();
                } else {
                    save_state(&self.state);
                    self.view.notice = Some(tr("已保存自定义 S3。点「改为同步到这里」就换过来。",
                        "Custom S3 saved. Choose Sync here instead to switch to it.").into());
                }
            }
            Err(e) => self.view.error = Some(diagnostic(&e)),
        }
        self.view.busy = false;
        self.emit();
        if take_over && self.sync_enabled && self.sync_key.is_some() && self.view.folder.is_some() {
            self.handle_sync(false);
        }
    }

    /// 改为同步到另一边：这一边停下，账号和配置都留着；那一边解锁过就直接接着同步。
    fn handle_activate(&mut self, backend: Backend) {
        let ready = match backend {
            Backend::Official => self.secrets.tokens.is_some() && self.view.profile.is_some(),
            Backend::CustomS3 => self.secrets.s3.is_some(),
        };
        if !ready || self.active() == Some(backend) {
            self.view.busy = false;
            self.emit();
            return;
        }
        self.sync_enabled = true;
        self.state.sync_enabled = Some(true);
        self.view.sync_enabled = true;
        self.state.backend = backend;
        self.stop_active();
        save_state(&self.state);
        self.view.error = None;
        self.view.notice = None;
        self.connect_store_and_key();
        self.ensure_workspace_bound();
        self.refresh_conflicts();
        self.view.busy = false;
        self.emit();
        if self.sync_key.is_some() && self.view.folder.is_some() {
            self.handle_sync(false);
        }
    }

    fn handle_device_link(&mut self) {
        self.view.busy = true;
        self.view.device_link = None;
        self.emit();
        self.view.device_link = Some(match (&self.api, &self.view.profile) {
            (Some(api), Some(_)) => match api.create_device_link() {
                Ok(link) => {
                    let now = Instant::now();
                    let code = device_code(link, now, now_secs);
                    // An already expired response must not trigger an issuance every tick.
                    if code.deadline > now { Ok(code) } else {
                        Err(DeviceLinkFailure { message: device_link_unavailable(), retry_at: Some(now + Duration::from_secs(60)) })
                    }
                }
                Err(e) => Err(device_link_error(Some(&e), Instant::now())),
            },
            _ => Err(DeviceLinkFailure { message: device_link_auth_expired(), retry_at: None }),
        });
        self.view.busy = false;
        self.emit();
    }

    /// 退出轻羽账号：只清轻羽这边；它正在同步就停下，S3 配置不动。
    fn sign_out(&mut self) {
        self.share_updates.clear();
        self.view.share_errors.clear();
        if self.active() == Some(Backend::Official) { self.stop_active(); }
        if let Some(ref api) = self.api {
            let _ = api.logout();
        }
        self.api = None;
        self.secrets.tokens = None;
        self.secrets.forget_keys(Backend::Official);
        self.state.profile = None;
        self.state.expired = None;
        self.state.subscription = None;
        self.state.usage = None;
        self.state.recovery_saved.retain(|k| !k.starts_with(Backend::Official.tag()));
        if self.secrets.s3.is_none() {
            self.sync_enabled = false;
            self.state.sync_enabled = Some(false);
            self.view.sync_enabled = false;
        }
        self.view.profile = None; self.view.expired = None; self.view.avatar_path = None;
        self.view.device_link = None;
        self.view.subscription = None;
        self.view.usage = None;
        self.view.error = None;
        self.view.notice = None;
    }

    fn handle_logout(&mut self, window: AnyWindowHandle) {
        self.sign_out();
        self.save_after_removal();
        self.emit_update(Some((window, tr("已退出轻羽账号，本机文件保留。", "Signed out of QingYu. Your local files were kept."))));
    }

    /// 断开自定义 S3：只清 S3 这边；轻羽账号还登录着。
    fn disconnect_s3(&mut self) {
        if self.active() == Some(Backend::CustomS3) { self.stop_active(); }
        self.secrets.s3 = None;
        self.secrets.forget_keys(Backend::CustomS3);
        self.state.recovery_saved.retain(|k| !k.starts_with(Backend::CustomS3.tag()));
        if self.secrets.tokens.is_none() || self.view.profile.is_none() {
            self.sync_enabled = false;
            self.state.sync_enabled = Some(false);
            self.view.sync_enabled = false;
        }
        self.view.error = None;
        self.view.notice = None;
    }

    fn handle_disconnect_s3(&mut self, window: AnyWindowHandle) {
        self.disconnect_s3();
        self.save_after_removal();
        self.emit_update(Some((window, tr("已断开自定义 S3。", "Disconnected from custom S3."))));
    }

    /// 解开了：数据密钥按仓库记在本机，之后这台设备不再问。
    fn unlocked(&mut self, sk: SyncKey, recovered: bool) {
        if let Some(id) = self.key_id() {
            let encoded = encode_cached_key(sk.raw());
            self.secrets.cached_keys.insert(id.clone(), encoded.clone());
            if let Ok(sec) = update_secrets(|sec| {
                sec.cached_keys.insert(id, encoded);
            }) {
                self.secrets = sec;
            }
        }
        self.sync_key = Some(sk);
        self.recovered = recovered;
        self.view.key_unlocked = true;
        self.view.key_state = Some(KeyState::Locked);
        self.state.key_state = Some(KeyState::Locked);
        if let Some(ref store) = self.store {
            self.state.last_repo = Some(store.repository().to_string());
        }
        self.view.notice = recovered.then(|| tr("已用恢复密钥解锁。", "Unlocked with the recovery key.").into());
        save_state(&self.state);
        self.view.busy = false;
        self.ensure_workspace_bound();
        self.emit();
    }

    fn handle_unlock(&mut self, key: UnlockKey, reply: Sender<Result<(), String>>) {
        self.view.busy = true;
        self.view.error = None;
        self.view.notice = None;
        self.emit();
        if self.store.is_none() { self.connect_store_and_key(); }
        let connect_error = self.view.error.take();
        let recovered = matches!(key, UnlockKey::Recovery(_));
        let result = match &self.store {
            Some(store) => {
                let result = match key {
                    UnlockKey::Password(password) if self.active() == Some(Backend::CustomS3) => unlock_password_protected(&**store, &password),
                    UnlockKey::Password(password) => unlock_with_password(&**store, &password),
                    UnlockKey::Recovery(code) => decode_recovery_key(&code).and_then(|raw| unlock_with_recovery(&**store, raw)),
                };
                self.view.conditional_writes = store.conditional_writes();
                result.map_err(|error| if error == "数据仓库密钥错误或密钥文件已损坏" {
                    tr("密钥错误，请重新输入。", "Incorrect vault key. Try again.").into()
                } else { diagnostic(&error) })
            }
            None => Err(connect_error.unwrap_or_else(|| tr("无法连接数据仓库，请重试。", "Could not connect to the vault. Try again.").into())),
        };
        match result {
            Ok(sk) => {
                self.unlocked(sk, recovered);
                let _ = reply.send(Ok(()));
                if self.sync_enabled && self.view.folder.is_some() { self.handle_sync(false); }
            }
            Err(error) => {
                self.view.busy = false;
                self.emit();
                let _ = reply.send(Err(error));
            }
        }
    }

    /// 输入的密钥能解开仓库，且解出的正是本机在用的数据密钥。
    fn verify_password(&self, password: &str) -> Result<(), String> {
        let (Some(store), Some(key)) = (&self.store, &self.sync_key) else { return Err("请先解锁数据仓库密钥".into()) };
        let sk = if self.active() == Some(Backend::CustomS3) { unlock_password_protected(&**store, password) }
            else { unlock_with_password(&**store, password) }?;
        if sk.raw() == key.raw() { Ok(()) } else { Err("数据仓库密钥错误或密钥文件已损坏".into()) }
    }

    fn handle_change_key(&mut self, old: Option<String>, new: String) {
        let result = match old {
            Some(old) => self.verify_password(&old),
            None if self.recovered => Ok(()),
            None => Err("请输入当前的数据仓库密钥".into()),
        }.and_then(|()| match (&self.store, &self.sync_key) {
            (Some(store), Some(key)) => rewrap_password(&**store, key, &new),
            _ => Err("请先解锁数据仓库密钥".into()),
        });
        self.view.busy = false;
        match result {
            Ok(()) => {
                self.recovered = false;
                self.view.notice = Some(tr("数据仓库密钥已修改。其他设备照常同步，新设备要用新的密钥。",
                    "Vault key changed. Your other devices keep syncing; new devices need the new key.").into());
            }
            Err(e) => self.view.error = Some(diagnostic(&e)),
        }
        self.emit();
    }

    fn handle_export_recovery(&mut self, password: String, reply: Sender<Result<String, String>>) {
        let result = self.verify_password(&password).map(|()| encode_recovery_key(self.sync_key.as_ref().unwrap().raw()));
        if result.is_ok() && let Some(id) = self.key_id() && self.state.recovery_saved.insert(id) {
            save_state(&self.state);
            self.emit();
        }
        let _ = reply.send(result.map_err(|e| diagnostic(&e)));
    }

    fn handle_redeem(&mut self, code: String) {
        let Some(api) = self.api.clone() else { return };
        self.view.busy = true;
        self.view.error = None;
        self.view.notice = None;
        self.emit();
        match api.redeem(&code) {
            Ok(res) => {
                let gb = res.quota_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let dur = res
                    .duration_days
                    .map(|d| crate::localized_format!("{} 天", "{} days", d))
                    .or_else(|| res.years.map(|y| crate::localized_format!("{} 年", "{} years", y)))
                    .unwrap_or_default();
                self.view.notice = Some(crate::localized_format!("激活码兑换成功：{} GB {}", "Code redeemed: {} GB {}", format!("{gb:.2}"), dur));
                self.refresh_account_inner(false);
            }
            Err(e) => {
                self.view.busy = false;
                self.view.error = Some(crate::localized_format!("兑换失败：{}", "Couldn’t redeem the code: {}", e));
                self.emit();
            }
        }
    }

    fn handle_update_profile(&mut self, display_name: Option<String>, avatar: Option<String>, reply: Sender<Result<(), String>>) {
        let Some(api) = self.api.clone() else {
            let _ = reply.send(Err(tr("尚未登录轻羽账号。", "Not signed in to QingYu Cloud.").into()));
            return;
        };
        match api.update_profile(display_name.as_deref(), avatar.as_deref()) {
            Ok(profile) => {
                self.state.profile = Some(profile.clone());
                self.view.avatar_path = fetch_avatar_for(Some(&profile));
                self.view.profile = Some(profile);
                save_state(&self.state);
                self.emit();
                let _ = reply.send(Ok(()));
            }
            Err(e) => {
                if e.is_auth_expired() {
                    self.expire_session();
                    self.emit();
                }
                let _ = reply.send(Err(e.to_string()));
            }
        }
    }

    fn handle_set_workspace(&mut self, ws: BoundFolder) {
        self.workspace = Some(ws);
        if self.ensure_workspace_bound() {
            self.emit();
            if self.sync_enabled && self.sync_key.is_some() {
                self.handle_sync(false);
            }
        }
    }

    fn handle_focused(&mut self) {
        self.foreground = true;
        if !self.sync_enabled { return; }
        self.ensure_workspace_bound();
        let now = Instant::now();
        if self.should_focus_sync(now) {
            self.last_focus_sync = Some(now);
            self.handle_sync(false);
        }
    }

    fn handle_blurred(&mut self) {
        self.foreground = false;
    }

    fn ensure_live(&mut self, cmd_tx: &Sender<Cmd>) {
        let want_account = (self.sync_enabled
            && self.active() == Some(Backend::Official)
            && self.sync_key.is_some()
            && self.view.folder.is_some()
            && (!cfg!(mobile) || self.foreground))
            .then(|| self.view.profile.as_ref().map(|p| p.id.clone()))
            .flatten()
            .filter(|id| !id.is_empty());
        let (Some(account), Some(api)) = (want_account, self.api.clone()) else {
            self.live = None;
            return;
        };
        if self.live.as_ref().is_some_and(|w| w.account == account && !w.stop.load(std::sync::atomic::Ordering::Relaxed)) {
            return;
        }
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_thread = stop.clone();
        let tx = cmd_tx.clone();
        let device_id = fdl_core::device::device().id;
        let _ = std::thread::Builder::new()
            .name("qingyu-live".into())
            .spawn(move || run_live_loop(api, device_id, tx, stop_thread));
        self.live = Some(LiveWatcher { stop, account });
    }

    #[cfg(target_os = "android")]
    fn handle_online(&mut self) {
        if !self.sync_enabled { return; }
        self.ensure_workspace_bound();
        if self.sync_key.is_some() && self.view.folder.is_some() {
            self.handle_sync(false);
        }
    }

    fn handle_set_sync_enabled(&mut self, enabled: bool) {
        self.sync_enabled = enabled;
        self.state.sync_enabled = Some(enabled);
        self.view.sync_enabled = enabled;
        save_state(&self.state);
        if !enabled {
            self.live = None;
            self.pending_save_at = None;
            self.view.busy = false;
            self.view.progress = None;
            self.view.sync = SyncPhase::Idle;
            self.emit();
            return;
        }
        if self.api.is_none() && let Some(tokens) = self.secrets.tokens.clone() {
            self.api = Some(Self::session_api(account_api(Some(tokens))));
        }
        if self.api.is_some() || self.active().is_some() {
            self.refresh_account_inner(false);
            self.ensure_workspace_bound();
            self.refresh_conflicts();
        }
        self.emit();
        if self.sync_key.is_some() && self.view.folder.is_some() {
            self.handle_sync(false);
        }
    }

    fn handle_sync_now(&mut self) {
        if !self.sync_enabled {
            self.sync_enabled = true;
            self.state.sync_enabled = Some(true);
            self.view.sync_enabled = true;
            save_state(&self.state);
        }
        self.ensure_workspace_bound();
        self.handle_sync(true);
    }

    fn handle_quit(&mut self, done: Sender<()>) {
        if crate::platform::restarting() { let _ = done.send(()); return; }
        for ((account, source), job) in std::mem::take(&mut self.share_updates) {
            if job.due <= Instant::now() + SAVE_SYNC_DEBOUNCE && self.view.profile.as_ref().is_some_and(|p| p.id == account) {
                let _ = self.run_share(&account, &source, share::Action::Sync(job.note), &job.control);
            }
        }
        if self.sync_enabled {
            self.ensure_workspace_bound();
            if self.sync_key.is_some() && self.view.folder.is_some() {
                self.handle_sync(false);
            }
        }
        let _ = done.send(());
    }

    fn refresh_conflicts(&mut self) {
        self.view.conflicts = self.view.folder.as_ref()
            .map(|f| scan_conflicts(&f.path))
            .unwrap_or_default();
    }

    fn handle_saved(&mut self, now: Instant) {
        if !self.sync_enabled {
            return;
        }
        self.ensure_workspace_bound();
        if self.view.folder.is_none() || self.sync_key.is_none() {
            return;
        }
        self.pending_save_at = Some(now + SAVE_SYNC_DEBOUNCE);
    }

    fn pending_save_due(&self, now: Instant) -> bool {
        self.pending_save_at.is_some_and(|deadline| now >= deadline)
    }

    fn next_timeout(&self, now: Instant) -> Option<Duration> {
        self.share_updates.values().map(|job| job.due)
            .chain(self.pending_save_at)
            .chain(self.next_auto_sync_due())
            .min()
            .map(|due| due.saturating_duration_since(now))
    }

    fn run_share(&mut self, account: &str, source: &str, action: share::Action, control: &share::Control) -> anyhow::Result<share::State> {
        let result = match (&self.api, &self.view.profile) {
            (Some(api), Some(profile)) if profile.id == account => share::run(api.as_ref(), &home_dir(), account, source, action, control),
            _ => Err(ApiError::new(401, "invalid_token", "尚未登录轻羽账号").into()),
        };
        if result.as_ref().is_err_and(share::auth_error) && self.view.profile.as_ref().is_some_and(|p| p.id == account) {
            self.expire_session();
            self.share_updates.clear();
            self.view.share_errors.clear();
            self.emit();
        }
        result
    }

    fn update_saved_share(&mut self, now: Instant) {
        let Some(key) = self.share_updates.iter().filter(|(_, job)| job.due <= now)
            .min_by_key(|(_, job)| job.due).map(|(key, _)| key.clone()) else { return };
        let mut job = self.share_updates.remove(&key).unwrap();
        let (account, source) = &key;
        if !self.view.profile.as_ref().is_some_and(|p| p.id == *account) { return; }
        match self.run_share(account, source, share::Action::Sync(job.note.clone()), &job.control) {
            Ok(_) => { if self.view.share_errors.remove(source).is_some() { self.emit(); } }
            Err(error) if !share::upload_revoked(&error) => {
                let failure = share::failure(&error);
                let retry = matches!(failure, share::ShareFailure::Network | share::ShareFailure::Unavailable | share::ShareFailure::Conflict);
                self.view.share_errors.insert(source.clone(), failure);
                self.emit();
                if retry {
                    job.due = Instant::now() + FOCUS_SYNC_THROTTLE;
                    self.share_updates.insert(key, job);
                }
            }
            Err(_) => {}
        }
    }

    fn handle_resolve_conflict(&mut self, conflict_rel: String, action: ConflictAction) {
        let Some(folder) = self.view.folder.clone() else { return };
        match resolve_conflict_file(&folder.path, &conflict_rel, action) {
            Ok(_) => {
                self.refresh_conflicts();
                self.view.error = None;
                self.view.notice = Some(match action {
                    ConflictAction::KeepLocal => tr("已保留本机版本并删除冲突副本。", "Kept local version and removed conflict copy.").into(),
                    ConflictAction::KeepRemote => tr("已用云端版本覆盖原文件。", "Replaced the file with the cloud version.").into(),
                });
                self.emit();
                self.handle_saved(Instant::now());
            }
            Err(e) => {
                self.view.error = Some(e);
                self.emit();
            }
        }
    }

    fn handle_sync(&mut self, retry_missing: bool) {
        self.pending_save_at = None;
        self.last_sync_attempt = Instant::now();
        if !self.sync_enabled { return; }
        let Some(folder) = self.view.folder.clone() else { return };
        if !folder.path.is_dir() {
            self.view.sync = SyncPhase::Error(tr("找不到同步文件夹", "Sync folder is unavailable").into());
            self.emit();
            return;
        }
        if self.store.is_none() {
            self.connect_store_and_key();
        }
        let (Some(store), Some(key)) = (&self.store, &self.sync_key) else {
            self.view.sync = SyncPhase::Error(tr("请先解锁数据仓库密钥", "Unlock the vault key first").into());
            self.emit();
            return;
        };

        self.view.sync = SyncPhase::Syncing;
        self.view.progress = None;
        self.view.error = None;
        self.emit();

        // 首次连接已有云端仓库且本机只有未动过的入门指南：先清掉入门指南，避免把指南传上云或与旧版指南图片冲突
        if Checkpoint::load(&folder.path, store.repository()).baseline.is_none()
            && crate::guides::pristine(&folder.path)
            && store.exists(REMOTE_MANIFEST_KEY).unwrap_or(false)
        {
            let _ = crate::guides::clear_pristine(&folder.path);
        }

        let progress_tx = self.tx.clone();
        let progress_api = self.api.clone().filter(|_| self.view.profile.is_some());
        let mut progress_view = self.view.clone();
        progress_view.active = self.active().map(Backend::public);
        progress_view.sync_enabled = self.sync_enabled;
        progress_view.bucket = self.secrets.s3.as_ref().map(|c| (c.bucket.clone(), c.endpoint.clone()));
        progress_view.recovery_saved = self.key_id().is_some_and(|id| self.state.recovery_saved.contains(&id));
        progress_view.recovered = self.recovered && self.sync_key.is_some();
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        let started = Instant::now();
        let result = sync_folder_with_progress_and_retry(&folder.path, &**store, key, retry_missing, |p| {
            let now = Instant::now();
            if p.flushed || p.done == 0 || p.done >= p.total || now.saturating_duration_since(last_emit) >= Duration::from_millis(250) {
                last_emit = now;
                let mut v = progress_view.clone();
                v.progress = (p.total > 0).then_some((p.done, p.total));
                progress_tx.send(Update { view: v, share_api: progress_api.clone(), toast: None, poke: p.flushed });
            }
        });
        self.view.progress = None;
        self.view.conditional_writes = store.conditional_writes();
        let repo = store.repository().to_string();
        match result {
            Ok(report) => {
                self.refresh_conflicts();
                let at = now_secs();
                self.view.sync = SyncPhase::from_report(at, &report);
                self.view.missing_downloads = report.missing_downloads.clone();
                self.state.last_synced_at = Some(at);
                self.state.last_repo = Some(repo);
                if let Some(ref w) = report.warning {
                    crate::logging::write(&format!("qingyu sync warning: {w}"));
                    self.view.notice = Some(w.clone());
                }
                crate::logging::write(&format!(
                    "qingyu sync: {}ms (up={} down={} del={} missing={} published={})",
                    started.elapsed().as_millis(), report.uploaded, report.downloaded, report.deleted_local, report.missing_downloads.len(), report.published
                ));
                if self.active() == Some(Backend::Official) && let Some(ref api) = self.api {
                    if report.published {
                        match api.sync_poke(&fdl_core::device::device().id) {
                            Ok(n) => crate::logging::write(&format!("qingyu sync: poke notified={n}")),
                            Err(e) => crate::logging::write(&format!("qingyu sync: poke err={e}")),
                        }
                    }
                    if (self.view.usage.is_none() || report.uploaded > 0 || report.downloaded > 0)
                        && let Ok(u) = api.usage()
                    {
                        self.state.usage = Some(u.clone());
                        self.view.usage = Some(u);
                    }
                }
                save_state(&self.state);
                self.emit_with(None, report.downloaded > 0 || report.deleted_local > 0);
            }
            Err(e) => {
                // 若存储配置发生变更，重置 store 以便下次重新协商
                if e.contains("storage_config_changed") {
                    self.store = None;
                }
                self.refresh_conflicts();
                self.view.sync = SyncPhase::Error(sync_error_message(&e));
                self.emit_with(None, true);
            }
        }
    }

    fn should_focus_sync(&self, now: Instant) -> bool {
        if !self.sync_enabled || self.view.folder.is_none() || self.sync_key.is_none() {
            return false;
        }
        self.last_focus_sync.is_none_or(|t| now.saturating_duration_since(t) >= FOCUS_SYNC_THROTTLE)
    }

    fn auto_sync_interval(&self) -> Option<Duration> {
        if !self.sync_enabled || self.view.folder.is_none() || self.sync_key.is_none() {
            return None;
        }
        Some(if matches!(self.view.sync, SyncPhase::Error(_)) {
            ERROR_BACKOFF
        } else if !self.view.missing_downloads.is_empty() {
            Duration::from_secs(60)
        } else if self.active() == Some(Backend::CustomS3) && (!cfg!(mobile) || self.foreground) {
            CUSTOM_S3_AUTO_SYNC_INTERVAL
        } else {
            AUTO_SYNC_INTERVAL
        })
    }

    fn next_auto_sync_due(&self) -> Option<Instant> {
        self.auto_sync_interval().map(|wait| self.last_sync_attempt + wait)
    }

    fn should_auto_sync(&self, now: Instant) -> bool {
        self.auto_sync_interval().is_some_and(|wait| now.saturating_duration_since(self.last_sync_attempt) >= wait)
    }

    fn maybe_auto_sync(&mut self) {
        if !self.sync_enabled { return; }
        self.ensure_workspace_bound();
        if self.should_auto_sync(Instant::now()) {
            self.handle_sync(false);
        }
    }
}

fn device_code(link: DeviceLink, received: Instant, unix_secs: impl FnOnce() -> u64) -> DeviceCode {
    let secs = link.expires_in.unwrap_or_else(|| link.expires_at.saturating_sub(unix_secs()));
    let deadline = received.checked_add(Duration::from_secs(secs)).unwrap_or(received);
    let url = fdl_core::app_url::Target::QingYuLink { code: link.code }.to_url();
    DeviceCode { url, deadline }
}

/// 登录失败时给人看的一句话：扫码兑换失败多半是码过期或已用过，单独说清楚。
fn sign_in_error(e: &ApiError, redeeming: bool) -> String {
    match e {
        e if e.code == "network" => tr("连不上轻羽云，请检查网络。", "Couldn’t reach QingYu Cloud. Check your network connection.").into(),
        e if e.status == 429 => tr("尝试太频繁，请一分钟后再试。", "Too many attempts. Try again in a minute.").into(),
        e if redeeming && e.status == 401 => tr("二维码已失效或已经用过。请在电脑上重新打开「添加设备」，再扫新的码。",
            "This QR code has expired or was already used. Reopen Add Device on your computer and scan the new code.").into(),
        e => crate::localized_format!("登录失败：{}", "Sign-in failed: {}", diagnostic(&e.to_string())),
    }
}

fn device_link_auth_expired() -> &'static str {
    tr("登录已过期，请重新登录轻羽账号", "Your session expired. Sign in to QingYu again.")
}

fn device_link_unavailable() -> &'static str {
    tr("无法生成设备码", "Could not generate a device code.")
}

fn device_link_error(error: Option<&ApiError>, now: Instant) -> DeviceLinkFailure {
    let message = match error {
        Some(e) if e.status == 429 => tr("生成太频繁，一分钟后自动重试", "Too many codes requested. Retrying in one minute."),
        Some(e) if e.is_auth_expired() => device_link_auth_expired(),
        Some(e) if e.code == "network" => tr("连不上轻羽云，请检查网络", "Could not reach QingYu Cloud. Check your network connection."),
        Some(e) if e.status == 404 => tr("当前轻羽云服务暂不支持扫码登录", "This QingYu Cloud server does not support QR sign-in yet."),
        _ => device_link_unavailable(),
    };
    let retry_at = error.filter(|e| e.status == 429 || e.status >= 500 || e.code == "network")
        .map(|_| now + Duration::from_secs(60));
    DeviceLinkFailure { message, retry_at }
}

/// 同步报错给人看的一句话：原始错误记进日志，界面只展示明确原因和建议动作。
fn sync_error_message(raw: &str) -> String {
    crate::logging::write(&format!("qingyu sync failed: {raw}"));
    let lower = raw.to_ascii_lowercase();
    if lower.contains("storage_config_changed") {
        tr("云端存储配置已变更，正在重新连接，请稍后重试。", "Cloud storage configuration changed. Reconnecting — try again shortly.").into()
    } else if lower.contains("storage_expired") {
        tr("云存储已到期，开通或续费后可继续上传。", "Cloud storage has expired. Renew your plan to continue uploading.").into()
    } else if lower.contains("quota") || lower.contains("insufficientstorage") || lower.contains("http 507") || lower.contains("http 402") {
        tr("云端空间已满，请清理无用资源或升级空间。", "Cloud storage is full. Free up space or upgrade your plan.").into()
    } else if lower.contains("401") || lower.contains("403") || lower.contains("invalidaccesskeyid") || lower.contains("signaturedoesnotmatch") || lower.contains("accessdenied") || lower.contains("unauthorized") {
        tr("认证失效或权限不足，请重新登录或检查 S3 密钥。", "Authentication failed or access denied. Sign in again or check your S3 credentials.").into()
    } else if lower.contains("429") || lower.contains("too many") || lower.contains("slowdown") {
        tr("同步请求过于频繁，稍后会自动重试。", "Too many sync requests. Will retry automatically.").into()
    } else if lower.contains("timed out") || lower.contains("timeout") || lower.contains("dns") || lower.contains("connection refused") || lower.contains("network") || lower.contains("failed to connect") || lower.contains("broken pipe") {
        tr("连不上同步服务器，请检查网络。", "Couldn’t reach the sync server. Check your network connection.").into()
    } else {
        diagnostic(raw)
    }
}

fn run_live_loop(
    api: Arc<ApiClient<AccountHttp>>,
    device_id: String,
    tx: Sender<Cmd>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) {
    use fdl_core::remote::qingyu::live::{self, LiveError};
    use std::sync::atomic::Ordering;

    let mut backoff = Duration::from_secs(2);
    let mut connected_once = false;
    let mut auth_retries = 0u32;
    let mut auth_expired = false;
    while !stop.load(Ordering::Relaxed) {
        let token = match api.ensure_access_token() {
            Ok(t) => t,
            Err(e) if e.is_auth_expired() => {
                auth_expired = true;
                let _ = tx.send(Cmd::AuthExpired(Arc::clone(&stop)));
                break;
            }
            Err(_) => {
                if sleep_interruptible(&stop, backoff) { break; }
                backoff = (backoff * 2).min(Duration::from_secs(30));
                continue;
            }
        };
        match live::connect(API_ORIGIN, &token, &device_id) {
            Ok(mut feed) => {
                crate::logging::write(&format!("qingyu live: connected (reconnect={connected_once})"));
                backoff = Duration::from_secs(2);
                auth_retries = 0;
                if connected_once {
                    let _ = tx.send(Cmd::RemotePoke);
                }
                connected_once = true;
                let mut last_ping = Instant::now();
                while !stop.load(Ordering::Relaxed) {
                    if last_ping.elapsed() >= LIVE_PING_INTERVAL {
                        if let Err(e) = feed.ping() {
                            crate::logging::write(&format!("qingyu live: ping err={e:?}"));
                            break;
                        }
                        last_ping = Instant::now();
                    }
                    match feed.read() {
                        Ok(Some(ev)) => {
                            crate::logging::write(&format!("qingyu live: recv sync device={} seq={}", ev.device, ev.seq));
                            if ev.device.is_empty() || ev.device != device_id {
                                let _ = tx.send(Cmd::RemotePoke);
                            }
                        }
                        Ok(None) => {}
                        Err(e) => {
                            crate::logging::write(&format!("qingyu live: read err={e:?}"));
                            break;
                        }
                    }
                }
                feed.close();
            }
            Err(LiveError::Auth) => {
                crate::logging::write("qingyu live: auth error, refreshing token");
                match api.refresh() {
                    Ok(_) => {
                        if auth_retries > 0 {
                            if sleep_interruptible(&stop, backoff) { break; }
                            backoff = (backoff * 2).min(Duration::from_secs(30));
                        }
                        auth_retries = auth_retries.saturating_add(1);
                    }
                    Err(e) if e.is_auth_expired() => {
                        auth_expired = true;
                        let _ = tx.send(Cmd::AuthExpired(Arc::clone(&stop)));
                        break;
                    }
                    Err(_) => {
                        if sleep_interruptible(&stop, backoff) { break; }
                        backoff = (backoff * 2).min(Duration::from_secs(30));
                    }
                }
            }
            Err(LiveError::Offline(e)) => {
                crate::logging::write(&format!("qingyu live: offline ({e}), retry in {}s", backoff.as_secs()));
                if sleep_interruptible(&stop, backoff) { break; }
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    }
    if !auth_expired {
        stop.store(true, Ordering::Relaxed);
    }
}

fn sleep_interruptible(stop: &std::sync::atomic::AtomicBool, dur: Duration) -> bool {
    let end = Instant::now() + dur;
    while Instant::now() < end {
        if stop.load(std::sync::atomic::Ordering::Relaxed) { return true; }
        std::thread::sleep(Duration::from_millis(250).min(end.saturating_duration_since(Instant::now())));
    }
    stop.load(std::sync::atomic::Ordering::Relaxed)
}

fn worker_loop(rx: Receiver<Cmd>, cmd_tx: Sender<Cmd>, tx: UpdateTx, initial_ws: Option<BoundFolder>) {
    let mut w = Worker::new(tx, initial_ws);
    w.boot();
    loop {
        w.ensure_live(&cmd_tx);
        w.update_saved_share(Instant::now());
        let next = match w.next_timeout(Instant::now()) {
            Some(timeout) => rx.recv_timeout(timeout),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match next {
            Ok(Cmd::Login { email, password, window }) => w.handle_login(window, false, |api| api.login(&email, &password)),
            Ok(Cmd::LinkDevice) => w.handle_device_link(),
            #[cfg(mobile)]
            Ok(Cmd::RedeemLink { code, window }) => w.handle_login(window, true, |api| api.redeem_device_link(&code, &fdl_core::device::device().name)),
            Ok(Cmd::ConnectS3(config)) => w.handle_connect_s3(config),
            Ok(Cmd::Activate(backend)) => w.handle_activate(backend),
            Ok(Cmd::DisconnectS3 { window }) => w.handle_disconnect_s3(window),
            Ok(Cmd::ChangeKey { old, new }) => w.handle_change_key(old, new),
            Ok(Cmd::ExportRecovery { password, reply }) => w.handle_export_recovery(password, reply),
            Ok(Cmd::Logout { window }) => w.handle_logout(window),
            Ok(Cmd::Unlock { key, reply }) => w.handle_unlock(key, reply),
            Ok(Cmd::Redeem { code }) => w.handle_redeem(code),
            Ok(Cmd::RefreshAccount) => w.refresh_account_inner(true),
            Ok(Cmd::UpdateProfile { display_name, avatar, reply }) => w.handle_update_profile(display_name, avatar, reply),
            Ok(Cmd::Share { account, source, action, control, reply }) => {
                let key = (account.clone(), source.clone());
                let publish = matches!(&*action, share::Action::Publish { .. });
                if publish { w.share_updates.remove(&key); }
                let result = w.run_share(&account, &source, *action, &control);
                if publish && result.is_ok() {
                    if w.view.share_errors.remove(&source).is_some() { w.emit(); }
                    w.share_updates.remove(&key);
                }
                let _ = reply.send(result);
            }
            Ok(Cmd::ShareSaved { account, source, note, control }) => {
                if w.view.profile.as_ref().is_some_and(|p| p.id == account) {
                    w.share_updates.insert((account, source), QueuedShare { note, control, due: Instant::now() + SAVE_SYNC_DEBOUNCE });
                }
            }
            Ok(Cmd::ShareRevoked { account, source }) => {
                w.share_updates.remove(&(account.clone(), source.clone()));
                if w.view.profile.as_ref().is_some_and(|p| p.id == account) && w.view.share_errors.remove(&source).is_some() { w.emit(); }
            }
            Ok(Cmd::SetWorkspace(ws)) => w.handle_set_workspace(ws),
            Ok(Cmd::SyncNow) => w.handle_sync_now(),
            Ok(Cmd::RemotePoke) => {
                if w.sync_enabled && w.sync_key.is_some() && w.view.folder.is_some() {
                    w.handle_sync(false);
                }
            }
            Ok(Cmd::AuthExpired(who)) => {
                if !w.live.as_ref().is_some_and(|l| Arc::ptr_eq(&l.stop, &who)) { continue; }
                w.live = None;
                if w.view.profile.is_some() {
                    w.expire_session();
                    w.emit();
                }
            }
            Ok(Cmd::Saved) => w.handle_saved(Instant::now()),
            Ok(Cmd::ResolveConflict { conflict_rel, action }) => w.handle_resolve_conflict(conflict_rel, action),
            Ok(Cmd::Focused) => w.handle_focused(),
            Ok(Cmd::Blurred) => w.handle_blurred(),
            #[cfg(target_os = "android")]
            Ok(Cmd::Online) => w.handle_online(),
            Ok(Cmd::SetSyncEnabled(e)) => w.handle_set_sync_enabled(e),
            Ok(Cmd::Quit(done)) => { w.live = None; w.handle_quit(done); break; }
            Err(RecvTimeoutError::Timeout) => {
                if w.sync_enabled && w.pending_save_due(Instant::now()) {
                    w.handle_sync(false);
                } else {
                    w.maybe_auto_sync();
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_link_renews_at_expiry_and_backs_off_on_temporary_errors() {
        let now = Instant::now();
        let profile = serde_json::from_value(serde_json::json!({ "id": "test", "email": "test@example.com" })).unwrap();
        let mut view = View {
            profile: Some(profile),
            device_link: Some(Ok(DeviceCode { url: String::new(), deadline: now + Duration::from_secs(2) })),
            ..View::default()
        };
        assert!(!view.device_link_refresh_due(now));
        assert!(view.device_link_refresh_due(now + Duration::from_secs(2)));
        view.busy = true;
        assert!(!view.device_link_refresh_due(now + Duration::from_secs(2)));
        view.busy = false;
        for (status, code) in [(429, "rate_limited"), (0, "network"), (503, "unavailable")] {
            view.device_link = Some(Err(device_link_error(Some(&ApiError::new(status, code, "")), now)));
            assert!(!view.device_link_refresh_due(now + Duration::from_secs(59)));
            assert!(view.device_link_refresh_due(now + Duration::from_secs(60)));
        }
        for (status, code) in [(401, "invalid_token"), (404, "not_found")] {
            view.device_link = Some(Err(device_link_error(Some(&ApiError::new(status, code, "")), now)));
            assert!(!view.device_link_refresh_due(now + Duration::from_secs(60)));
        }
    }

    #[test]
    fn device_code_uses_the_relative_expiry_and_falls_back_for_older_servers() {
        let received = Instant::now();
        let link = |expires_in| DeviceLink { code: "x".repeat(43), expires_at: 1_300, expires_in };
        assert_eq!(device_code(link(Some(300)), received, || panic!("relative expiry reads the wall clock")).deadline,
            received + Duration::from_secs(300));
        assert_eq!(device_code(link(None), received, || 1_200).deadline, received + Duration::from_secs(100));
        assert_eq!(device_code(link(None), received, || 1_600).deadline, received);
    }

    #[test]
    fn restores_only_sessions_issued_by_the_official_server() {
        let secrets: SavedSecrets = serde_json::from_value(serde_json::json!({
            "tokens": {"accessToken": "test-access", "refreshToken": "test-refresh", "expiresAt": 100, "sessionExpiresAt": 200},
            "cachedKeyRepo": "old-repository",
            "cachedKeyB64": "test-key"
        })).unwrap();
        for origin in [Some(API_ORIGIN), Some("https://custom.example"), None] {
            let mut json = serde_json::json!({
                "profile": {"id": "test-profile"},
                "folderKey": "test-folder",
                "folderName": "Notes",
                "folderPath": "/notes"
            });
            if let Some(origin) = origin { json["apiOrigin"] = origin.into(); }
            let worker = Worker::restore(serde_json::from_value(json).unwrap(), secrets.clone(), channel().0);
            let trusted = origin == Some(API_ORIGIN);
            assert_eq!(worker.secrets.tokens.is_some(), trusted);
            assert_eq!(!worker.secrets.cached_keys.is_empty(), trusted);
            assert_eq!(worker.view.profile.is_some(), trusted);
            assert_eq!(worker.view.folder.is_some(), trusted);
        }
    }

    /// 仓库已解锁、云同步开着时，选中的后端才能同步
    fn syncing_to(view: &View, backend: SyncBackend) -> bool {
        view.sync_enabled && view.active == Some(backend) && view.key_unlocked
    }

    fn both_backends() -> (SavedState, SavedSecrets) {
        let state = serde_json::from_value(serde_json::json!({
            "backend": "CustomS3",
            "apiOrigin": API_ORIGIN,
            "profile": {"id": "test-profile", "email": "test@example.com"},
            "recoverySaved": ["qingyu:cloud-repo", "s3:notes"]
        })).unwrap();
        let secrets = serde_json::from_value(serde_json::json!({
            "tokens": {"accessToken": "test-access", "refreshToken": "test-refresh", "expiresAt": 100, "sessionExpiresAt": 200},
            "s3": {"endpoint": "https://s3.example.com", "region": "auto", "bucket": "b", "prefix": "notes",
                "accessKeyId": "test-id", "secretAccessKey": "test-secret", "forcePathStyle": true},
            "cachedKeys": {"qingyu:cloud-repo": "test-key-1", "s3:notes": "test-key-2"}
        })).unwrap();
        (state, secrets)
    }

    #[test]
    fn a_qingyu_session_and_a_custom_s3_setup_live_side_by_side() {
        let (state, secrets) = both_backends();
        let worker = Worker::restore(state.clone(), secrets.clone(), channel().0);
        assert_eq!(worker.active(), Some(Backend::CustomS3));
        assert!(worker.secrets.tokens.is_some() && worker.view.profile.is_some());
        assert_eq!(worker.secrets.cached_keys.len(), 2);

        // 别处签发的会话不能用在轻羽云上，但 S3 配置和它的密钥留着
        let mut foreign = state;
        foreign.api_origin = "https://custom.example".into();
        let worker = Worker::restore(foreign, secrets, channel().0);
        assert!(worker.secrets.tokens.is_none() && worker.view.profile.is_none());
        assert_eq!(worker.active(), Some(Backend::CustomS3));
        assert_eq!(worker.secrets.cached_keys.keys().collect::<Vec<_>>(), ["s3:notes"]);
    }

    #[test]
    fn signing_out_and_disconnecting_only_touch_their_own_side() {
        let (state, secrets) = both_backends();
        let mut worker = Worker::restore(state.clone(), secrets.clone(), channel().0);
        worker.sign_out();
        assert!(worker.secrets.tokens.is_none() && worker.view.profile.is_none());
        assert_eq!(worker.active(), Some(Backend::CustomS3));
        assert_eq!(worker.secrets.cached_keys.keys().collect::<Vec<_>>(), ["s3:notes"]);
        assert_eq!(worker.state.recovery_saved.iter().collect::<Vec<_>>(), ["s3:notes"]);

        let mut worker = Worker::restore(state, secrets, channel().0);
        worker.sync_key = Some(SyncKey::from_raw([7u8; 32]).unwrap());
        worker.disconnect_s3();
        assert!(worker.secrets.s3.is_none() && worker.sync_key.is_none());
        assert_eq!(worker.active(), None);
        assert!(worker.secrets.tokens.is_some());
        assert_eq!(worker.secrets.cached_keys.keys().collect::<Vec<_>>(), ["qingyu:cloud-repo"]);
        // 选回轻羽云就能用，不用重新登录
        worker.state.backend = Backend::Official;
        assert_eq!(worker.active(), Some(Backend::Official));
    }

    #[test]
    fn the_old_single_key_cache_moves_under_its_backend() {
        let secrets: SavedSecrets = serde_json::from_value(serde_json::json!({
            "cachedKeyRepo": "notes", "cachedKeyB64": "test-key"
        })).unwrap();
        let moved = secrets.migrated(Backend::CustomS3);
        assert_eq!(moved.cached_keys.get("s3:notes").map(String::as_str), Some("test-key"));
        let saved = serde_json::to_value(&moved).unwrap();
        assert!(saved.get("cachedKeyRepo").is_none() && saved.get("cachedKeyB64").is_none());
    }

    #[test]
    fn sync_switch_stays_off_without_vault_key() {
        let (mut state, secrets) = both_backends();
        state.folder_key = Some("test-notes".into());
        state.folder_name = Some("Notes".into());
        state.folder_path = Some(PathBuf::from("/notes"));
        for backend in [Backend::Official, Backend::CustomS3] {
            state.backend = backend;
            let (tx, rx) = channel();
            let mut worker = Worker::restore(state.clone(), secrets.clone(), tx);
            let now = Instant::now() + AUTO_SYNC_INTERVAL;
            assert!(!worker.should_auto_sync(now));
            assert!(!worker.should_focus_sync(now));
            worker.handle_saved(now);
            assert!(worker.pending_save_at.is_none());

            worker.emit();
            let view = rx.try_recv().unwrap().view;
            assert_eq!(view.active, Some(backend.public()));
            assert!(!syncing_to(&view, backend.public()));

            worker.sync_key = Some(SyncKey::from_raw([7u8; 32]).unwrap());
            worker.view.key_unlocked = true;
            worker.emit();
            let mut view = rx.try_recv().unwrap().view;
            assert!(syncing_to(&view, backend.public()));
            view.sync_enabled = false;
            assert!(!syncing_to(&view, backend.public()));
        }
    }

    #[test]
    fn sync_triggers_respect_intervals_throttle_and_master_switch() {
        let now = Instant::now();
        let mut worker = Worker::restore(SavedState::default(), SavedSecrets::default(), channel().0);
        worker.sync_enabled = true;
        worker.view.sync_enabled = true;
        worker.view.folder = Some(BoundFolder { key: "k".into(), name: "Notes".into(), path: PathBuf::from("/notes") });
        worker.sync_key = Some(SyncKey::from_raw([7u8; 32]).unwrap());
        worker.last_sync_attempt = now;

        // 定时全量扫描兜底：180s 正常间隔，出错后 300s 退避
        assert!(!worker.should_auto_sync(now + Duration::from_secs(179)));
        assert!(worker.should_auto_sync(now + Duration::from_secs(180)));
        worker.view.sync = SyncPhase::Error("boom".into());
        assert!(!worker.should_auto_sync(now + Duration::from_secs(299)));
        assert!(worker.should_auto_sync(now + Duration::from_secs(300)));

        // 窗口切回前台：首次立即触发，之后 3s 节流
        assert!(worker.should_focus_sync(now));
        worker.last_focus_sync = Some(now);
        assert!(!worker.should_focus_sync(now + Duration::from_secs(2)));
        assert!(worker.should_focus_sync(now + FOCUS_SYNC_THROTTLE));

        // 关掉云同步后，定时、前台、保存都不再触发
        worker.sync_enabled = false;
        assert!(!worker.should_auto_sync(now + Duration::from_secs(600)));
        assert!(!worker.should_focus_sync(now + Duration::from_secs(600)));
        worker.handle_saved(now);
        assert!(worker.pending_save_at.is_none());

        // 保存即触发：2s 防抖，连续保存向后顺延
        worker.sync_enabled = true;
        worker.handle_saved(now);
        assert!(!worker.pending_save_due(now + Duration::from_millis(1999)));
        assert!(worker.pending_save_due(now + Duration::from_secs(2)));
        assert!(worker.next_timeout(now).is_some_and(|d| d <= SAVE_SYNC_DEBOUNCE));
        worker.handle_saved(now + Duration::from_secs(1));
        assert!(!worker.pending_save_due(now + Duration::from_secs(2)));
        assert!(worker.pending_save_due(now + Duration::from_secs(3)));
    }

    #[test]
    fn paused_from_an_older_version_becomes_sync_off() {
        let (mut state, secrets) = both_backends();
        state.sync_enabled = Some(true);
        let mut saved = serde_json::to_value(&state).unwrap();
        saved["paused"] = true.into();
        let worker = Worker::restore(serde_json::from_value(saved).unwrap(), secrets, channel().0);
        assert!(!worker.sync_enabled && !worker.view.sync_enabled);
        assert!(worker.view.profile.is_some());
        // 之后存下来的不再带暂停，重新打开云同步就不会又被它关掉
        let saved = serde_json::to_value(&worker.state).unwrap();
        assert_eq!(saved["syncEnabled"], false);
        assert!(saved.get("paused").is_none());
    }

    #[test]
    fn idle_worker_sleeps_until_next_deadline_and_update_tx_wakes_pump() {
        let now = Instant::now();
        let mut worker = Worker::restore(SavedState::default(), SavedSecrets::default(), channel().0);
        // 未开启同步且无待处理任务时，不应定时唤醒。
        assert_eq!(worker.next_timeout(now), None);

        worker.sync_enabled = true;
        worker.view.sync_enabled = true;
        worker.view.folder = Some(BoundFolder { key: "k".into(), name: "Notes".into(), path: PathBuf::from("/notes") });
        worker.sync_key = Some(SyncKey::from_raw([7u8; 32]).unwrap());
        worker.last_sync_attempt = now;
        assert_eq!(worker.next_timeout(now), Some(AUTO_SYNC_INTERVAL));

        worker.sync_enabled = false;
        assert_eq!(worker.next_timeout(now), None);

        let sem = Arc::new(async_lock::Semaphore::new(0));
        let (tx, rx) = channel();
        let update_tx = UpdateTx::new(tx, Some(sem.clone()));
        assert!(sem.try_acquire().is_none());
        update_tx.send(Update { view: View::default(), share_api: None, toast: None, poke: false });
        assert!(sem.try_acquire().is_some());
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn sync_error_messages_are_human_readable() {
        assert!(!sync_error_message("HTTP 401 Unauthorized").contains("HTTP 401"));
        assert!(!sync_error_message("storage_quota_exceeded").contains("storage_quota_exceeded"));
        assert!(!sync_error_message("dns error: failed to lookup").contains("dns error"));
        assert!(!sync_error_message("HTTP 429 Too Many Requests").contains("429"));
    }

    #[test]
    fn secrets_round_trip_in_private_file_with_restricted_permissions() {
        let dir = std::env::temp_dir().join(format!("qingyu-secrets-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("secrets.json");
        let (_, secrets) = both_backends();
        write_secrets_to(&path, &secrets).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let loaded = load_secrets_from(&path, Backend::Official);
        assert_eq!(loaded.tokens.as_ref().map(|t| t.access_token.as_str()), Some("test-access"));
        assert_eq!(loaded.s3.as_ref().map(|s| s.bucket.as_str()), Some("b"));
        assert_eq!(loaded.cached_keys, secrets.cached_keys);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_cache_renders_immediately_and_clears_on_sign_out() {
        let (mut state, secrets) = both_backends();
        state.backend = Backend::Official;
        state.subscription = Some(Subscription {
            active: true,
            paid: true,
            quota_bytes: 10 * 1024 * 1024 * 1024,
            expires_at: Some("2027-01-01".into()),
            quota_expires_at: None,
            plan_name: Some("Pro".into()),
        });
        state.usage = Some(Usage { used_bytes: 512 * 1024, quota_bytes: 10 * 1024 * 1024 * 1024 });
        state.key_state = Some(KeyState::Locked);
        state.last_repo = Some("cloud-repo".into());
        state.last_synced_at = Some(1_700_000_000);

        let mut worker = Worker::restore(state, secrets, channel().0);
        assert!(worker.sync_enabled);
        assert!(worker.view.subscription.is_some());
        assert_eq!(worker.view.usage.as_ref().map(|u| u.used_bytes), Some(512 * 1024));
        assert!(worker.view.key_unlocked);
        assert!(matches!(worker.view.sync, SyncPhase::Synced { at: 1_700_000_000, .. }));

        worker.sign_out();
        assert!(worker.state.subscription.is_none());
        assert!(worker.state.usage.is_none());
        assert!(worker.view.subscription.is_none());
        assert!(worker.view.usage.is_none());
    }

    #[test]
    fn master_sync_switch_keeps_session_and_keys_while_stopping_sync() {
        let now = Instant::now();
        let (mut state, secrets) = both_backends();
        state.backend = Backend::Official;
        state.folder_key = Some("ws".into());
        state.folder_name = Some("Notes".into());
        state.folder_path = Some(PathBuf::from("/notes"));
        let mut worker = Worker::restore(state, secrets, channel().0);
        worker.sync_key = Some(SyncKey::from_raw([7u8; 32]).unwrap());
        worker.view.key_unlocked = true;
        worker.last_sync_attempt = now;
        assert!(worker.sync_enabled);
        assert!(syncing_to(&worker.view, SyncBackend::QingYu));

        // Turn off master switch: stops all triggers while preserving session, profile, S3 config, and cached keys.
        worker.sync_enabled = false;
        worker.state.sync_enabled = Some(false);
        worker.view.sync_enabled = false;
        assert!(!syncing_to(&worker.view, SyncBackend::QingYu));
        assert!(!worker.should_auto_sync(now + Duration::from_secs(600)));
        assert!(!worker.should_focus_sync(now + Duration::from_secs(600)));
        worker.handle_saved(now);
        assert!(worker.pending_save_at.is_none());
        assert!(worker.secrets.tokens.is_some() && worker.view.profile.is_some() && !worker.secrets.cached_keys.is_empty());

        // Fresh install (no tokens, no S3, sync_enabled = None) starts OFF.
        let fresh = Worker::restore(SavedState::default(), SavedSecrets::default(), channel().0);
        assert!(!fresh.sync_enabled && !fresh.view.sync_enabled);
    }

    #[test]
    fn expired_session_keeps_who_it_was_until_signing_out() {
        let (mut state, secrets) = both_backends();
        state.backend = Backend::Official;
        let mut worker = Worker::restore(state.clone(), secrets.clone(), channel().0);
        let who = worker.view.profile.clone().unwrap();
        worker.mark_expired();
        assert!(worker.view.profile.is_none() && worker.state.profile.is_none());
        assert_eq!(worker.view.expired.as_ref(), Some(&who));
        assert_eq!(worker.active(), None);
        assert!(worker.secrets.s3.is_some() && worker.secrets.cached_keys.contains_key("qingyu:cloud-repo"), "same account signs back in without the key");

        // 重启后还认得，资料仍不算已登录
        let restarted = Worker::restore(worker.state.clone(), secrets.clone(), channel().0);
        assert!(restarted.view.profile.is_none() && restarted.view.expired.is_some());
        worker.sign_out();
        assert!(worker.view.expired.is_none() && worker.state.expired.is_none());

        // S3 在同步时，轻羽账号过期不影响它
        state.backend = Backend::CustomS3;
        let mut worker = Worker::restore(state, secrets, channel().0);
        worker.mark_expired();
        assert_eq!(worker.active(), Some(Backend::CustomS3));
    }

    #[test]
    fn booting_with_sync_off_still_connects_the_account() {
        let (mut state, secrets) = both_backends();
        state.backend = Backend::Official;
        state.sync_enabled = Some(false);
        let (tx, rx) = channel();
        let mut worker = Worker::restore(state, secrets, tx);
        worker.boot();
        assert!(worker.api.is_some() && worker.store.is_none());
        let updates: Vec<_> = rx.try_iter().collect();
        assert_eq!(updates.len(), 1, "no refresh goes out while sync is off");
        assert!(updates[0].view.ready && updates[0].view.profile.is_some() && !updates[0].view.sync_enabled);
    }

    #[test]
    fn sync_log_redacts_home_and_secrets_and_lists_missing_paths() {
        assert_eq!(redact_log_line("/Users/alice/Notes Bearer abc123", Some("/Users/alice")), "~/Notes Bearer <redacted>");
        assert_eq!(redact_log_line("secretAccessKey=topsecret", None), "secretAccessKey<redacted>");
        let mut view = View {
            sync_enabled: true,
            active: Some(SyncBackend::QingYu),
            key_unlocked: true,
            folder: Some(BoundFolder { key: "k".into(), name: "Notes".into(), path: PathBuf::from("/tmp/notes") }),
            ..View::default()
        };
        view.missing_downloads.push(fdl_core::remote::qingyu::model::MissingDownload {
            vpath: "notes/abc.md".into(),
            label: "日记/broken.md".into(),
            hash: "0123456789abcdef0123".into(),
            reason: "云端缺少笔记对象".into(),
            strikes: 2,
            next_try_at: 999,
        });
        let log = sync_log(&view);
        assert!(log.contains("QingYu Cloud"));
        assert!(log.contains("日记/broken.md"));
        assert!(log.contains("strikes=2"));
    }
}
