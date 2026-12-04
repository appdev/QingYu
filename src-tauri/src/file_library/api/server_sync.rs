//! 网页客户端的同步。用户在设置里填写 S3 或选择轻羽云存储，配置保存在客户端配置目录；
//! 同步与加解密直接由 Rust 原生 `sync_engine` 执行，不再启动 Node.js 子进程。
use super::*;
use crate::{
    client_account::ClientAccount,
    sync_engine::{self, adapter::PasswordAction},
    sync_profile::{self, Profile},
};
use std::{
    io::Write,
    time::{Duration, Instant},
};

const INTERVALS: [u64; 7] = [1, 3, 5, 10, 15, 30, 60];

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SyncStatus {
    busy: bool,
    error: bool,
    message: String,
    last_synced_at: Option<u64>,
    last_synced_account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unavailable: Option<&'static str>,
}

/// 自动同步设置，含义和 App 的偏好设置相同：S3 自动同步开关、开启了云存储自动同步的账号、同步间隔（分钟）。
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Schedule {
    s3: bool,
    cloud_account: String,
    interval: u64,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            s3: true,
            cloud_account: String::new(),
            interval: 3,
        }
    }
}

pub(super) struct ServerSync {
    config: Option<PathBuf>,
    status: Mutex<SyncStatus>,
    started: Mutex<Option<Instant>>,
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().ok_or("配置目录无效")?;
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(error)?;
    }
    temp.write_all(bytes).map_err(error)?;
    temp.as_file().sync_all().map_err(error)?;
    temp.persist(path).map_err(error)?;
    Ok(())
}

struct ServiceStore(Arc<Service>);

impl sync_engine::adapter::LibraryStore for ServiceStore {
    fn snapshot_for_sync(
        &self,
    ) -> std::result::Result<
        (
            Library,
            PathBuf,
            u64,
            Vec<crate::file_library::assets::AssetStat>,
            crate::file_library::assets::placeholders::Placeholders,
        ),
        String,
    > {
        let guard = self.0.store.lock().map_err(|e| e.to_string())?;
        if guard.data.notes.iter().any(|n| n.read_only) {
            return Err("笔记库含不可读或损坏的文件，已停止同步，避免上传不完整正文".into());
        }
        let disk_assets = crate::file_library::assets::scan_assets(&guard.root)?;
        let placeholders = crate::file_library::assets::placeholders::load(&guard)?;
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
        asset_sync: &crate::file_library::assets::AssetSync,
    ) -> std::result::Result<(), String> {
        let mut guard = self.0.store.lock().map_err(|e| e.to_string())?;
        if guard.root != root || guard.revision != expected_revision {
            return Err(sync_engine::adapter::SNAPSHOT_CHANGED.into());
        }
        guard.commit_bytes(merged, "sync", &HashMap::new(), Some(asset_sync))
    }

    fn record_sync_state(
        &self,
        root: &Path,
        expected: Option<&serde_json::Value>,
        next: serde_json::Value,
    ) -> std::result::Result<(), String> {
        let mut guard = self.0.store.lock().map_err(|e| e.to_string())?;
        guard.record_sync_state(root, expected, next)
    }

    fn materialize_placeholder(
        &self,
        rel_path: &str,
        expected_hash: &str,
        bytes: &[u8],
    ) -> std::result::Result<(), String> {
        let mut guard = self.0.store.lock().map_err(|e| e.to_string())?;
        crate::file_library::assets::placeholders::update(
            &mut guard,
            rel_path,
            expected_hash,
            Some(bytes),
        )
    }
}

impl ServerSync {
    pub(super) fn open(config: Option<PathBuf>, root: &Path) -> Result<Arc<Self>> {
        let sync = Arc::new(Self {
            config,
            status: Default::default(),
            started: Default::default(),
        });
        sync.import_legacy(root)?;
        Ok(sync)
    }

    /// 旧部署用 QINGYU_SYNC_PROFILE 指定 S3 配置。配置目录里还没有配置时导入一次，之后以设置页为准。
    fn import_legacy(&self, root: &Path) -> Result<()> {
        let (Some(legacy), Some(config)) = (environment("SYNC_PROFILE"), &self.config) else {
            return Ok(());
        };
        let target = sync_profile::profile_path(config);
        if target.exists() {
            return Ok(());
        }
        let legacy = fs::canonicalize(legacy).map_err(|_| "无法读取 QINGYU_SYNC_PROFILE")?;
        if legacy.starts_with(fs::canonicalize(root).map_err(error)?) {
            return Err("QINGYU_SYNC_PROFILE 必须在笔记目录以外".into());
        }
        let profile = sync_profile::load(&legacy)?.ok_or("无法读取 QINGYU_SYNC_PROFILE")?;
        sync_profile::save(&target, &profile)?;
        self.save_schedule(&Schedule {
            interval: 1,
            ..Default::default()
        })
    }

    fn unavailable(&self) -> Option<&'static str> {
        if self.config.is_none() {
            Some("部署时没有设置配置目录（QINGYU_CONFIG_DIR），不能保存同步设置")
        } else {
            None
        }
    }

    fn config(&self) -> Result<&Path> {
        self.config
            .as_deref()
            .ok_or_else(|| self.unavailable().unwrap_or("配置目录不可用").into())
    }

    pub(super) fn status(&self) -> SyncStatus {
        let mut status = self
            .status
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone();
        status.unavailable = self.unavailable();
        status
    }

    fn set_progress(&self, message: &str) {
        let mut status = self.status.lock().unwrap_or_else(|err| err.into_inner());
        status.message = message.to_owned();
    }

    pub(super) fn profile(&self) -> Result<Option<Profile>> {
        Ok(sync_profile::load(&sync_profile::profile_path(
            self.config()?,
        ))?)
    }

    pub(super) fn save_profile(&self, profile: &Profile) -> Result<()> {
        Ok(sync_profile::save(
            &sync_profile::profile_path(self.config()?),
            profile,
        )?)
    }

    pub(super) fn schedule(&self) -> Result<Schedule> {
        let path = self.config()?.join("sync-schedule.json");
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| "自动同步设置损坏".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Schedule::default()),
            Err(error) => Err(error.to_string().into()),
        }
    }

    pub(super) fn save_schedule(&self, schedule: &Schedule) -> Result<()> {
        if !INTERVALS.contains(&schedule.interval)
            || schedule.cloud_account.len() > 512
            || schedule.cloud_account.chars().any(char::is_control)
        {
            return Err("自动同步设置无效".into());
        }
        let path = self.config()?.join("sync-schedule.json");
        write_private(&path, &serde_json::to_vec(schedule).map_err(error)?)
    }

    /// 开始一次同步。带账号时用轻羽云存储，否则用保存的 S3 配置。同步在后台进行，进度从 status 读取。
    pub(super) fn trigger(
        self: &Arc<Self>,
        state: Arc<Service>,
        account: Option<String>,
    ) -> std::result::Result<(), String> {
        if let Some(reason) = self.unavailable() {
            return Err(reason.into());
        }
        {
            let mut status = self.status.lock().unwrap_or_else(|err| err.into_inner());
            if status.busy {
                return Err("同步正在进行，请稍候".into());
            }
            status.busy = true;
            status.error = false;
            status.message = if account.is_some() {
                "正在连接轻羽云存储…"
            } else {
                "正在连接 S3…"
            }
            .into();
        }
        *self.started.lock().unwrap_or_else(|err| err.into_inner()) = Some(Instant::now());
        let sync = self.clone();
        tokio::spawn(async move {
            let result = sync.run(&state, account.as_deref()).await;
            let mut status = sync.status.lock().unwrap_or_else(|err| err.into_inner());
            status.busy = false;
            match result {
                Ok(message) => {
                    status.error = false;
                    status.message = message.unwrap_or_else(|| "同步完成".into());
                    status.last_synced_at = Some(now() as u64);
                    status.last_synced_account = account;
                }
                Err(message) => {
                    status.error = true;
                    status.message = message;
                }
            }
        });
        Ok(())
    }

    async fn run(
        self: &Arc<Self>,
        state: &Arc<Service>,
        account: Option<&str>,
    ) -> std::result::Result<Option<String>, String> {
        let dir = self.config().map_err(|e| e.to_string())?.to_owned();
        let profile = self.profile().map_err(|e| e.to_string())?;
        let progress_sync = self.clone();
        let progress = move |msg: &str| progress_sync.set_progress(msg);

        let outcome = match account {
            Some(account_id) => {
                if !profile.as_ref().is_none_or(Profile::cloud) {
                    return Err("请先切换至轻羽云存储".into());
                }
                let out = sync_engine::sync_with_cloud(
                    ServiceStore(state.clone()),
                    Arc::new(state.account.clone()),
                    dir.clone(),
                    account_id.to_owned(),
                    false,
                    progress,
                )
                .await?;
                let _ = state
                    .account
                    .refresh_storage_usage(ClientAccount::session_path(&dir), account_id, None)
                    .await;
                out
            }
            None => {
                let profile = profile.ok_or("请先填写 S3 连接配置")?;
                if profile.cloud() {
                    return Err("请先切换至 S3 同步".into());
                }
                sync_engine::sync_with_s3_profile(
                    ServiceStore(state.clone()),
                    &profile,
                    dir,
                    false,
                    progress,
                )
                .await?
            }
        };

        let message = outcome.notice.or_else(|| {
            if outcome.conflicts > 0 {
                Some(format!(
                    "已同步（已保留 {} 个冲突副本）",
                    outcome.conflicts
                ))
            } else {
                Some("同步完成".into())
            }
        });
        Ok(message)
    }

    /// 测试连接：用表单里的配置跑一次读写删检查，不保存配置。
    pub(super) async fn test(&self, profile: Profile) -> std::result::Result<(), String> {
        if let Some(reason) = self.unavailable() {
            return Err(reason.into());
        }
        profile.validate()?;
        if profile.cloud() {
            return Err("请先切换至 S3 同步".into());
        }
        sync_engine::test_profile_connection(&profile).await
    }

    /// 按自动同步设置定时同步：S3 开关或云存储账号开启时，按间隔触发。
    pub(super) fn start(self: &Arc<Self>, state: Arc<Service>) {
        let sync = self.clone();
        tokio::spawn(async move {
            let mut poll = tokio::time::interval(Duration::from_secs(30));
            poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                poll.tick().await;
                let (Ok(schedule), Ok(profile)) = (sync.schedule(), sync.profile()) else {
                    continue;
                };
                let account = if profile.as_ref().is_none_or(Profile::cloud) {
                    if schedule.cloud_account.is_empty() {
                        continue;
                    }
                    Some(schedule.cloud_account.clone())
                } else if schedule.s3 && profile.as_ref().is_some_and(Profile::complete) {
                    None
                } else {
                    continue;
                };
                let due = sync
                    .started
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .is_none_or(|last| {
                        last.elapsed() >= Duration::from_secs(schedule.interval * 60)
                    });
                if due {
                    let _ = sync.trigger(state.clone(), account);
                }
            }
        });
    }
}

/// 设置页使用的同步接口，挂在 browser_library 下，需要先用访问密码解锁。
pub(super) fn routes() -> Router<Arc<Service>> {
    Router::new()
        .route("/web/sync", get(status).post(start))
        .route("/web/sync/profile", get(load_profile).put(store_profile))
        .route("/web/sync/schedule", get(load_schedule).put(store_schedule))
        .route("/web/sync/test", axum::routing::post(test))
        .route("/web/sync/password", axum::routing::post(password))
}

fn failed(message: impl Into<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": message.into() })),
    )
        .into_response()
}

fn sync_of(state: &Service) -> std::result::Result<&Arc<ServerSync>, Response> {
    state.sync.as_ref().ok_or_else(|| failed("同步不可用"))
}

async fn status(State(state): State<Arc<Service>>) -> Json<SyncStatus> {
    Json(
        state
            .sync
            .as_ref()
            .map(|sync| sync.status())
            .unwrap_or(SyncStatus {
                unavailable: Some("同步不可用"),
                ..Default::default()
            }),
    )
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Start {
    account_id: Option<String>,
}

async fn start(State(state): State<Arc<Service>>, body: Option<Json<Start>>) -> Response {
    let sync = match sync_of(&state) {
        Ok(sync) => sync.clone(),
        Err(response) => return response,
    };
    let account = body
        .and_then(|Json(body)| body.account_id)
        .filter(|id| !id.is_empty());
    match sync.trigger(state.clone(), account) {
        Ok(()) => Json(sync.status()).into_response(),
        Err(message) => failed(message),
    }
}

async fn blocking<T: Send + 'static>(
    state: &Arc<Service>,
    action: impl FnOnce(&ServerSync) -> Result<T> + Send + 'static,
) -> std::result::Result<T, Response> {
    let sync = sync_of(state)?.clone();
    tokio::task::spawn_blocking(move || action(&sync))
        .await
        .map_err(|_| failed("操作未完成"))?
        .map_err(|e| failed(e.to_string()))
}

async fn load_profile(State(state): State<Arc<Service>>) -> Response {
    match blocking(&state, |sync| sync.profile()).await {
        Ok(profile) => Json(profile).into_response(),
        Err(response) => response,
    }
}

async fn store_profile(
    State(state): State<Arc<Service>>,
    body: std::result::Result<Json<Profile>, JsonRejection>,
) -> Response {
    let Ok(Json(profile)) = body else {
        return failed("连接配置无效");
    };
    match blocking(&state, move |sync| sync.save_profile(&profile)).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(response) => response,
    }
}

async fn load_schedule(State(state): State<Arc<Service>>) -> Response {
    match blocking(&state, |sync| sync.schedule()).await {
        Ok(schedule) => Json(schedule).into_response(),
        Err(response) => response,
    }
}

async fn store_schedule(
    State(state): State<Arc<Service>>,
    body: std::result::Result<Json<Schedule>, JsonRejection>,
) -> Response {
    let Ok(Json(schedule)) = body else {
        return failed("自动同步设置无效");
    };
    match blocking(&state, move |sync| sync.save_schedule(&schedule)).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(response) => response,
    }
}

async fn test(
    State(state): State<Arc<Service>>,
    body: std::result::Result<Json<Profile>, JsonRejection>,
) -> Response {
    let Ok(Json(profile)) = body else {
        return failed("连接配置无效");
    };
    let sync = match sync_of(&state) {
        Ok(sync) => sync.clone(),
        Err(response) => return response,
    };
    match sync.test(profile).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(message) => failed(message),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PasswordRequest {
    account_id: String,
    action: Option<PasswordAction>,
}

async fn password(
    State(state): State<Arc<Service>>,
    body: std::result::Result<Json<PasswordRequest>, JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return failed("密钥请求无效");
    };
    let sync = match sync_of(&state) {
        Ok(sync) => sync.clone(),
        Err(response) => return response,
    };
    if let Some(reason) = sync.unavailable() {
        return failed(reason);
    }
    let dir = match sync.config() {
        Ok(dir) => dir.to_owned(),
        Err(error) => return failed(error.to_string()),
    };
    let profile = match sync.profile() {
        Ok(p) => p,
        Err(error) => return failed(error.to_string()),
    };
    if !profile.as_ref().is_none_or(Profile::cloud) {
        return failed("请先切换至轻羽云存储");
    }
    {
        let mut status = sync.status.lock().unwrap_or_else(|err| err.into_inner());
        if status.busy {
            return failed("同步正在进行，请稍候");
        }
        status.busy = true;
    }
    struct Busy(Arc<ServerSync>);
    impl Drop for Busy {
        fn drop(&mut self) {
            self.0
                .status
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .busy = false;
        }
    }
    let busy = Busy(sync.clone());
    let unlock = body
        .action
        .as_ref()
        .is_some_and(|action| matches!(action.state.as_str(), "new" | "locked"));
    let result = sync_engine::manage_cloud_password(
        Arc::new(state.account.clone()),
        dir,
        body.account_id.clone(),
        body.action,
    )
    .await;
    drop(busy);
    if unlock
        && matches!(&result, Ok(info) if info.state == "unlocked")
        && sync
            .schedule()
            .is_ok_and(|schedule| schedule.cloud_account == body.account_id)
    {
        let _ = sync.trigger(state, Some(body.account_id));
    }
    match result {
        Ok(info) => Json(info).into_response(),
        Err(error) => failed(error),
    }
}
