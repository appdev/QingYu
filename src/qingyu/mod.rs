//! 轻羽云同步的共享设置与平台入口：
//! - 与轻羽原 App 互通 `vault-v2/`（端到端加密，仅互通 Markdown 与图片）
//! - 轻羽云与自定义 S3 各有一个页签，桌面和手机同一套页面。

#[cfg(not(target_family = "wasm"))]
mod account;
#[cfg(not(target_family = "wasm"))]
mod flow;
#[cfg(mobile)]
mod mobile;
#[cfg(not(target_family = "wasm"))]
mod runtime;
#[cfg(not(target_family = "wasm"))]
pub(crate) use runtime::{queue_share_update, share_request};
#[cfg(not(target_family = "wasm"))]
mod s3_form;
pub mod ui;
#[cfg(target_family = "wasm")]
mod web;

#[cfg(not(target_family = "wasm"))]
use fdl_core::remote::qingyu::api::{ApiClient, ClientInfo, Tokens};
use fdl_core::remote::qingyu::model::{KeyState, Profile, Subscription, Usage};
#[cfg(not(target_family = "wasm"))]
use fdl_core::remote::qingyu::model::SyncReport;
#[cfg(not(target_family = "wasm"))]
pub use fdl_core::remote::qingyu::sync::{ConflictAction, ConflictFile, MissingDownload};
#[cfg(target_family = "wasm")]
use fdl_core::web_library::QingYuCommand;
use gpui::{AnyWindowHandle, App, Global};
use std::path::PathBuf;
#[cfg(not(target_family = "wasm"))]
use web_time::Instant;

#[cfg(target_os = "ios")]
type AccountHttp = crate::url_session::NsHttp;
#[cfg(not(any(target_os = "ios", target_family = "wasm")))]
type AccountHttp = fdl_core::remote::UreqHttp;

#[cfg(not(target_family = "wasm"))]
fn account_api(tokens: Option<Tokens>) -> ApiClient<AccountHttp> {
    #[cfg(target_os = "ios")]
    let http = AccountHttp::new();
    #[cfg(not(target_os = "ios"))]
    let http = AccountHttp::new(None);
    let device = fdl_core::device::device();
    ApiClient::new(http, tokens).with_client(ClientInfo::new(device.id, device.name, device.platform))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SyncPhase {
    #[default]
    Idle,
    Syncing,
    Synced {
        at: u64,
        uploaded: usize,
        downloaded: usize,
        conflicts: usize,
        skipped_non_md: usize,
    },
    Error(String),
}

#[cfg(not(target_family = "wasm"))]
impl SyncPhase {
    pub fn from_report(at: u64, r: &SyncReport) -> Self {
        Self::Synced {
            at,
            uploaded: r.uploaded,
            downloaded: r.downloaded,
            conflicts: r.conflicts,
            skipped_non_md: r.skipped_non_md,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundFolder {
    pub key: String,
    pub name: String,
    pub path: PathBuf,
}

#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceCode {
    pub(super) url: String,
    pub(super) deadline: Instant,
}

#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DeviceLinkFailure {
    pub(super) message: &'static str,
    pub(super) retry_at: Option<Instant>,
}

/// 两个同步后端。两边可以都登录 / 配置着，同一时间只有一边在同步（[`View::active`]）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncBackend { QingYu, S3 }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub ready: bool,
    pub busy: bool,
    /// 云同步总开关：关闭时停止全部后台同步，但保留登录态、密钥和配置；账号本身（资料、添加设备）照常可用。
    pub sync_enabled: bool,
    pub profile: Option<Profile>,
    /// 登录过期的账号，等着重新登录；这时 `profile` 为 None
    pub expired: Option<Profile>,
    /// 本机缓存的轻羽云账号头像路径（登录或刷新资料时从 `profile.avatar` 下载）
    pub avatar_path: Option<String>,
    /// 配置好的自定义 S3（桶、端点），在不在同步看 `active`
    pub bucket: Option<(String, String)>,
    /// 正在同步的那一边；两边都没连上时为 None
    pub active: Option<SyncBackend>,
    pub conditional_writes: bool,
    #[cfg(not(target_family = "wasm"))]
    pub(super) device_link: Option<Result<DeviceCode, DeviceLinkFailure>>,
    pub subscription: Option<Subscription>,
    pub usage: Option<Usage>,
    pub key_state: Option<KeyState>,
    pub key_unlocked: bool,
    /// 当前仓库在本机导出过恢复密钥
    pub recovery_saved: bool,
    /// 刚用恢复密钥解锁：可以不输旧密钥直接设新的
    pub recovered: bool,
    pub folder: Option<BoundFolder>,
    pub sync: SyncPhase,
    /// 本次同步进行中的对象进度 `(done, total)`，非同步中为 `None`。
    pub progress: Option<(usize, usize)>,
    #[cfg(not(target_family = "wasm"))]
    pub conflicts: Vec<ConflictFile>,
    #[cfg(not(target_family = "wasm"))]
    pub missing_downloads: Vec<MissingDownload>,
    #[cfg(not(target_family = "wasm"))]
    pub(crate) share_errors: std::collections::BTreeMap<String, fdl_core::remote::qingyu::share::ShareFailure>,
    pub error: Option<String>,
    pub notice: Option<String>,
}

impl View {
    #[cfg(not(target_family = "wasm"))]
    #[cfg_attr(mobile, allow(dead_code))]
    fn device_link_refresh_due(&self, now: Instant) -> bool {
        !self.busy && self.profile.is_some() && match &self.device_link {
            Some(Ok(code)) => code.deadline <= now,
            Some(Err(failure)) => failure.retry_at.is_some_and(|retry| retry <= now),
            None => false,
        }
    }

    #[cfg(mobile)]
    pub fn connected(&self) -> bool { self.active.is_some() }

    /// 轻羽云在同步却没有可用的密钥：要问用户，`true` 是新账号，得先设一个。自定义 S3 在同步时不问。
    #[cfg(not(any(target_family = "wasm", mobile)))]
    fn key_needed(&self) -> Option<bool> {
        if !self.sync_enabled || self.active != Some(SyncBackend::QingYu) || self.key_unlocked { return None }
        match self.key_state { Some(KeyState::Locked) => Some(false), Some(KeyState::New) => Some(true), _ => None }
    }
}

pub struct QingYu {
    view: View,
    #[cfg(target_family = "wasm")]
    request: Option<(bool, gpui::Task<()>)>,
}

impl Global for QingYu {}

pub fn init(cx: &mut App) {
    #[cfg(target_family = "wasm")]
    if !crate::web::server_library() { return }
    cx.set_global(QingYu { view: View::default(), #[cfg(target_family = "wasm")] request: None });
    #[cfg(not(target_family = "wasm"))]
    runtime::init(cx);
    #[cfg(target_family = "wasm")]
    web::init(cx);
}

impl QingYu {
    #[cfg(not(target_family = "wasm"))]
    #[cfg_attr(mobile, allow(dead_code))]
    pub fn create_device_link(cx: &mut App) {
        runtime::create_device_link(cx);
    }

    pub fn view(cx: &App) -> &View {
        static NONE: std::sync::OnceLock<View> = std::sync::OnceLock::new();
        if cx.has_global::<QingYu>() {
            &cx.global::<QingYu>().view
        } else {
            NONE.get_or_init(View::default)
        }
    }

    /// 收下新的状态。提示（`notice`）不留在页面上：新的一句弹成 toast，存下来的 view 里不带它。
    pub(crate) fn set(cx: &mut App, mut view: View) {
        if let Some(msg) = view.notice.take() {
            let windows: Vec<_> = cx.windows().into_iter().filter(|w| crate::app::Win::of(*w, cx).is_some()).collect();
            let target = cx.active_window().filter(|w| windows.contains(w)).or_else(|| windows.first().copied());
            if let Some(window) = target { crate::design::toast::show(window, crate::design::Toast::new(crate::design::ToastTone::Success, msg), cx); }
        }
        if cx.global::<QingYu>().view != view {
            cx.global_mut::<QingYu>().view = view;
            cx.refresh_windows();
        }
    }

    pub fn login(email: String, password: String, window: AnyWindowHandle, cx: &mut App) {
        #[cfg(not(target_family = "wasm"))]
        runtime::login(email, password, window, cx);
        #[cfg(target_family = "wasm")]
        { let _ = window; web::send(cx, Some(QingYuCommand::Login { email, password })); }
    }

    pub fn logout(window: AnyWindowHandle, cx: &mut App) {
        #[cfg(not(target_family = "wasm"))]
        runtime::logout(window, cx);
        #[cfg(target_family = "wasm")]
        { let _ = window; web::send(cx, Some(QingYuCommand::Logout)); }
    }

    #[cfg(target_family = "wasm")]
    pub fn unlock(password: String, cx: &mut App) {
        web::send(cx, Some(QingYuCommand::Unlock { password }));
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn redeem(code: String, cx: &mut App) { runtime::redeem(code, cx); }

    #[cfg(target_family = "wasm")]
    pub fn link_device(code: String, cx: &mut App) { web::send(cx, Some(QingYuCommand::DeviceLink { code })); }

    #[cfg(target_family = "wasm")]
    pub fn bind_server_library(cx: &mut App) { web::send(cx, Some(QingYuCommand::Bind)); }

    pub fn refresh_account(cx: &mut App) {
        #[cfg(not(target_family = "wasm"))]
        runtime::refresh_account(cx);
        #[cfg(target_family = "wasm")]
        {
            let command = Self::view(cx).profile.is_some().then_some(QingYuCommand::Refresh);
            web::send(cx, command);
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn update_profile(display_name: Option<String>, avatar: Option<String>, cx: &App) -> std::sync::mpsc::Receiver<Result<(), String>> {
        runtime::update_profile(display_name, avatar, cx)
    }

    #[cfg(not(target_family = "wasm"))]
    #[allow(dead_code)]
    pub fn set_workspace(key: String, name: String, path: PathBuf, cx: &mut App) { runtime::set_workspace(key, name, path, cx); }

    #[cfg(not(target_family = "wasm"))]
    pub fn focused(cx: &mut App) { runtime::focused(cx); }

    #[cfg(not(target_family = "wasm"))]
    pub fn blurred(cx: &mut App) { runtime::blurred(cx); }

    /// 编辑器保存文档或本地清理文件后通知同步线程，经短防抖立即推送（不再等 180 秒轮询）。
    pub fn saved(cx: &App) {
        #[cfg(not(target_family = "wasm"))]
        runtime::saved(cx);
        #[cfg(target_family = "wasm")]
        let _ = cx;
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn resolve_conflict(conflict_rel: String, action: ConflictAction, cx: &mut App) {
        runtime::resolve_conflict(conflict_rel, action, cx);
    }

    #[cfg(target_os = "android")]
    pub fn online(cx: &mut App) { runtime::online(cx); }

    /// 云同步总开关：关闭时停掉全部后台同步与网络请求，但保留会话、密钥和 S3 配置；重新开启即续传。
    #[cfg(not(target_family = "wasm"))]
    pub fn set_sync_enabled(enabled: bool, cx: &mut App) { runtime::set_sync_enabled(enabled, cx); }

    /// 生成脱敏的同步诊断日志（仅含路径与状态，绝不含笔记正文和密钥），供一键复制排障。
    #[cfg(not(target_family = "wasm"))]
    pub fn sync_log(cx: &App) -> String { runtime::sync_log(Self::view(cx)) }

    /// 改为同步到 `backend`，另一边停下，账号和配置都留着。
    #[cfg(not(target_family = "wasm"))]
    pub fn activate(backend: SyncBackend, cx: &mut App) { runtime::activate(backend, cx); }

    #[cfg(not(target_family = "wasm"))]
    pub fn disconnect_s3(window: AnyWindowHandle, cx: &mut App) { runtime::disconnect_s3(window, cx); }

    /// 换数据仓库密钥；`old` 为 None 只在刚用恢复密钥解锁后可以。
    #[cfg(not(target_family = "wasm"))]
    pub fn change_key(old: Option<String>, new: String, cx: &mut App) { runtime::change_key(old, new, cx); }

    pub fn sync_now(cx: &mut App) {
        #[cfg(not(target_family = "wasm"))]
        runtime::sync_now(cx);
        #[cfg(target_family = "wasm")]
        web::send(cx, Some(QingYuCommand::Sync));
    }

    pub fn dismiss_message(cx: &mut App) {
        let mut v = Self::view(cx).clone();
        v.error = None;
        v.notice = None;
        Self::set(cx, v);
    }
}
