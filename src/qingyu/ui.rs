//! 轻羽云同步在「设置 › 同步」中的区块与弹窗（桌面端登录、注册、密钥、激活码、添加设备均走弹窗；移动端登录/注册/密钥走页面内流程 `flow.rs`）。

use super::{QingYu, SyncBackend, SyncPhase, View};
use crate::app::Workspace;
use crate::design::{
    Avatar, Button, ButtonSize, Card, Dialog, Field, Item, Notice, Progress, Separator,
    Spinner, color, geo, icon, scrim,
};
use crate::input::{TextField, TextFieldEvent};
use crate::design::rows::group;
use crate::l10n::tr;
use crate::ui::TipExt;
use fdl_core::remote::qingyu::model::{API_ORIGIN, KeyState};
use gpui::prelude::FluentBuilder;
use gpui::*;
#[cfg(not(any(target_family = "wasm", mobile)))]
use std::time::Duration;
#[cfg(not(target_family = "wasm"))]
use web_time::Instant;

#[derive(Default)]
pub struct State {
    #[cfg(not(target_family = "wasm"))]
    pub tab: Option<SyncTab>,
    #[cfg(not(target_family = "wasm"))]
    pub(super) s3_form: Option<super::s3_form::S3Form>,
    pub dialog: Option<QingYuDialog>,
    #[cfg(mobile)]
    /// 登录或连上 S3 之后，等解锁完收尾欢迎流程、打开笔记库（只在手机上）
    pub(super) auto_bind: bool,
    /// 登录中点了「取消」：请求回来后丢掉结果（已登录就退出）。
    #[cfg(mobile)]
    pub(super) discard: bool,
}

#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SyncTab { QingYu, CustomS3 }

// The Play app can use existing cloud plans. Only the direct Android download accepts codes.
#[cfg(not(target_family = "wasm"))]
fn can_redeem() -> bool {
    #[cfg(target_os = "android")]
    {
        static DIRECT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *DIRECT.get_or_init(|| crate::android::with_activity(|env, activity|
            Ok(crate::android::string(env, activity, "getPackageName").as_deref() == Some(crate::APP_ID))
        ).unwrap_or(false))
    }
    #[cfg(not(target_os = "android"))]
    { true }
}

pub(super) fn field(id: &'static str, label: &'static str, input: &Entity<TextField>, window: &Window, cx: &App) -> Div {
    div().flex().flex_col().gap(px(crate::design::geo().label_gap))
        .child(crate::design::Label::new(label))
        .child(crate::design::Field::new(id).focused(input.read(cx).is_focused(window)).child(div().flex_1().min_w_0().child(input.clone())))
}

impl Workspace {
    /// 绑定了轻羽云的顶层文件夹 `top` 旁的小标记，和 Quiet 云同步的标记一个样子：同步中转一个 12pt
    /// 的细圈，出错时一个琥珀色圆点（点它打开「设置 › 同步」），平时什么都不显示。`slot` 是点击区边长。
    pub(crate) fn qingyu_mark(&self, top: &str, slot: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let v = QingYu::view(cx);
        if !v.sync_enabled || v.folder.as_ref()?.key != top { return None }
        let custom_s3 = v.active == Some(SyncBackend::S3);
        let id = SharedString::from(format!("qy-mark-{top}"));
        let base = || div().id(id.clone()).size(px(slot)).flex_none().flex().items_center().justify_center();
        Some(match &v.sync {
            SyncPhase::Syncing => base().child(Spinner::new(12.).id(SharedString::from(format!("{id}-spin"))))
                .tip(if custom_s3 { tr("正在与自定义 S3 同步…", "Syncing with custom S3…") }
                    else { tr("正在与轻羽云同步…", "Syncing with QingYu Cloud…") }, None).into_any_element(),
            SyncPhase::Error(_) => base().cursor_pointer().rounded(px(5.)).hover(|s| s.bg(crate::theme::Theme::sidebar_hover()))
                .child(crate::design::StatusDot::new().size(px(7.)))
                .tip(if custom_s3 { tr("自定义 S3 同步出错，点按查看", "Custom S3 sync failed. Click for details.") }
                    else { tr("轻羽云同步出错，点按查看", "QingYu sync failed. Click for details.") }, None)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |w, _, _, cx| {
                    cx.stop_propagation();
                    #[cfg(not(target_family = "wasm"))]
                    { w.qingyu.tab = Some(if custom_s3 { SyncTab::CustomS3 } else { SyncTab::QingYu }); }
                    w.open_settings(crate::settings::Page::Sync, cx);
                }))
                .into_any_element(),
            _ => {
                #[cfg(not(target_family = "wasm"))]
                if !v.conflicts.is_empty() {
                    let count = v.conflicts.len();
                    return Some(base().cursor_pointer().rounded(px(5.)).hover(|s| s.bg(crate::theme::Theme::sidebar_hover()))
                        .child(crate::design::StatusDot::new().size(px(7.)))
                        .tip(&crate::localized_format!("有 {} 处同步冲突待处理，点按查看", "{} sync conflicts to review. Click for details.", count), None)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |w, _, _, cx| {
                            cx.stop_propagation();
                            w.qingyu.tab = Some(if custom_s3 { SyncTab::CustomS3 } else { SyncTab::QingYu });
                            w.open_settings(crate::settings::Page::Sync, cx);
                        }))
                        .into_any_element());
                }
                #[cfg(not(target_family = "wasm"))]
                if !v.missing_downloads.is_empty() {
                    let count = v.missing_downloads.len();
                    return Some(base().cursor_pointer().rounded(px(5.)).hover(|s| s.bg(crate::theme::Theme::sidebar_hover()))
                        .child(crate::design::StatusDot::new().size(px(7.)))
                        .tip(&crate::localized_format!("有 {} 个文件没能下载到这台设备，点按查看", "{} files couldn’t be downloaded. Click for details.", count), None)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |w, _, _, cx| {
                            cx.stop_propagation();
                            w.qingyu.tab = Some(if custom_s3 { SyncTab::CustomS3 } else { SyncTab::QingYu });
                            w.open_settings(crate::settings::Page::Sync, cx);
                        }))
                        .into_any_element());
                }
                return None;
            }
        })
    }
}

pub enum QingYuDialog {
    #[cfg(not(target_family = "wasm"))]
    Account(super::account::AccountForm),
    Login {
        email: Entity<TextField>,
        password: Entity<TextField>,
        error: Option<String>,
    },
    Unlock {
        password: Entity<TextField>,
        confirm: Option<Entity<TextField>>,
        /// 改用恢复密钥解锁时的输入框
        recovery: Option<Entity<TextField>>,
        is_new: bool,
        #[cfg(not(target_family = "wasm"))]
        resume_sync: bool,
        submitting: bool,
        error: Option<String>,
    },
    /// 另一边正在同步时打开这一边的开关：先确认
    #[cfg(not(target_family = "wasm"))]
    Switch(SyncBackend),
    /// 已登录或配置同步时关闭云同步总开关：先确认（保留本机文件、登录态与配置）
    #[cfg(not(target_family = "wasm"))]
    ConfirmSyncOff,
    /// 导出恢复密钥：先核对当前密钥（`code` 为 None），再显示；`fresh` 是刚设好密钥时主动弹出的那次
    #[cfg(not(target_family = "wasm"))]
    Export {
        password: Entity<TextField>,
        code: Option<SharedString>,
        error: Option<String>,
        checking: bool,
        fresh: bool,
    },
    /// 修改数据仓库密钥；刚用恢复密钥解锁时 `old` 为 None
    #[cfg(not(target_family = "wasm"))]
    ChangeKey {
        old: Option<Entity<TextField>>,
        new: Entity<TextField>,
        confirm: Entity<TextField>,
        error: Option<String>,
    },
    #[cfg(not(target_family = "wasm"))]
    Redeem {
        code: Entity<TextField>,
        error: Option<String>,
    },
    #[cfg(not(target_family = "wasm"))]
    #[cfg_attr(mobile, allow(dead_code))]
    DeviceLink {
        _ticker: Task<()>,
    },
    #[cfg(target_family = "wasm")]
    ServerDeviceCode(Entity<TextField>),
    #[cfg(target_family = "wasm")]
    BindServer,
    #[cfg(mobile)]
    S3(super::s3_form::S3Form),
    #[cfg(mobile)]
    Scan(Option<String>),
    #[cfg(mobile)]
    AccountActions,
}

/// 轻羽的输入框用设计系统的字色和占位色；`TextField` 默认的是文档那套，暗色下占位字看不清。
pub(super) fn qy_text(mut f: TextField) -> TextField {
    f.color = color::foreground();
    f.placeholder_color = color::placeholder();
    f
}

pub(super) fn qy_unlock_error(error: String) -> Div {
    div().text_size(px(geo().text - 1.)).line_height(px(geo().text + 4.)).text_color(color::destructive())
        .child(crate::ui::ui_para(error))
}

/// 同步开关下面那句说明
#[cfg(not(target_family = "wasm"))]
fn qy_switch_desc(backend: SyncBackend, v: &View) -> &'static str {
    let here = v.active == Some(backend);
    if here && !v.key_unlocked {
        tr("请先解锁数据仓库密钥", "Unlock the vault key first")
    } else if v.syncing_to(backend) {
        tr("正在同步当前笔记库。", "Syncing this note library.")
    } else if here {
        tr("已暂停，本机修改不会上传。", "Paused. Changes here won’t be uploaded.")
    } else if v.active.is_some_and(|other| v.syncing_to(other)) {
        match backend {
            SyncBackend::QingYu => tr("自定义 S3 正在同步。打开后改为同步到轻羽云。", "Custom S3 is syncing. Turn this on to sync to QingYu Cloud instead."),
            SyncBackend::S3 => tr("轻羽云正在同步。打开后改为同步到自定义 S3。", "QingYu Cloud is syncing. Turn this on to sync to custom S3 instead."),
        }
    } else {
        tr("没有在同步。打开后开始同步当前笔记库。", "Not syncing. Turn this on to sync this note library.")
    }
}

/// 还没解锁时密钥那一行：说明、按钮文字、是不是新建密钥
fn qy_key_prompt(custom_s3: bool, key: Option<&KeyState>) -> (&'static str, &'static str, bool) {
    match key {
        Some(KeyState::New) => (
            if custom_s3 { tr("请先设置数据仓库密钥。其他设备连接此仓库时需要输入同一密钥。", "Set an encryption key for this vault. Enter the same key on your other devices.") }
            else { tr("云端尚未初始化密钥，请设置一个新的数据仓库密钥（与轻羽 App 保持一致）。", "No vault key on cloud yet. Set a new vault password.") },
            tr("设置密钥", "Set key"),
            true,
        ),
        Some(KeyState::MissingKey) => (
            tr("云端存在清单但缺少密钥文件，已暂停同步以保护已有数据。", "Cloud manifest exists without key file; sync paused."),
            tr("重试检查", "Retry"),
            false,
        ),
        _ => (
            if custom_s3 { tr("输入此 S3 仓库已有的数据仓库密钥以解锁同步。", "Enter the existing encryption key for this S3 vault to unlock sync.") }
            else { tr("请输入你在轻羽 App 中设置的数据仓库密钥以解锁同步。", "Enter your QingYu vault password to unlock sync.") },
            tr("输入密钥", "Unlock"),
            false,
        ),
    }
}

fn ago(ms: u64) -> String {
    let secs = ms / 1000;
    let ago = crate::time::now().saturating_sub(secs);
    match ago {
        0..60 => tr("刚刚", "just now").to_string(),
        60..3600 => crate::localized_count!(ago / 60, "{} 分钟前", "{} minute ago", "{} minutes ago", ago / 60),
        3600..86_400 => crate::localized_count!(ago / 3600, "{} 小时前", "{} hour ago", "{} hours ago", ago / 3600),
        _ => crate::ui::format_time(secs),
    }
}

/// 笔记库那一行的同步状态
fn qy_status_text(v: &View) -> String {
    let syncing = matches!(v.sync, SyncPhase::Syncing);
    let text = match &v.sync {
        SyncPhase::Idle if !v.key_unlocked => tr("请先解锁数据仓库密钥", "Unlock the vault key first").to_string(),
        SyncPhase::Idle => tr("等待同步", "Ready to sync").to_string(),
        SyncPhase::Syncing => match v.progress {
            Some((done, total)) if total > 0 => format!("{} ({done}/{total})", tr("正在同步", "Syncing")),
            _ => tr("正在同步…", "Syncing…").to_string(),
        },
        SyncPhase::Paused => tr("已暂停", "Paused").to_string(),
        SyncPhase::Synced { at, uploaded, downloaded, conflicts, skipped_non_md } => {
            let mut parts = vec![format!("{} · {}", tr("已同步", "Synced"), ago(at.saturating_mul(1000)))];
            if *uploaded > 0 { parts.push(format!("{} {uploaded}", tr("上传", "Uploaded"))); }
            if *downloaded > 0 { parts.push(format!("{} {downloaded}", tr("下载", "Downloaded"))); }
            if *conflicts > 0 { parts.push(format!("{} {conflicts}", tr("冲突副本", "Conflicts"))); }
            if *skipped_non_md > 0 { parts.push(format!("{} {skipped_non_md}", tr("跳过的文件", "Skipped files"))); }
            parts.join(" · ")
        }
        SyncPhase::Error(e) => format!("{} · {e}", tr("同步失败", "Sync failed")),
    };
    #[cfg(not(target_family = "wasm"))]
    if !v.conflicts.is_empty() && !syncing {
        return format!("{} · {}", crate::localized_format!("有冲突 · {} 篇待处理", "Conflicts · {} to review", v.conflicts.len()), text);
    }
    let _ = syncing;
    text
}

fn fmt_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

impl Workspace {
    pub(crate) fn qingyu_tab_body(&self, cx: &mut Context<Self>) -> Div {
        let v = QingYu::view(cx).clone();
        let g = geo();
        let col = div().w_full().flex().flex_col().gap(px(g.section_gap)).children(self.qy_messages(&v, cx));
        if v.profile.is_none() { return col.child(self.qy_signed_out(&v, cx)); }
        #[cfg(mobile)]
        if crate::design::rows::NARROW.get() {
            return col.child(self.qy_account_phone(&v, cx))
                .child(self.qy_sync_group(SyncBackend::QingYu, &v, cx))
                .child(crate::settings::phone_group("qy-footer", None, Some(tr("本机文件夹和笔记会保留，只是停止与轻羽云同步。", "Local folders and notes stay on this device; syncing with QingYu stops.")), vec![
                    crate::design::mobile::ListRow::new("qy-sign-out").title(tr("退出登录", "Sign out")).destructive(true).centered()
                        .on_click(cx.listener(|w, _, _, cx| QingYu::logout(w.window, cx))),
                ]));
        }
        col.child(self.qy_account_card(&v, cx))
            .child(self.qy_sync_group(SyncBackend::QingYu, &v, cx))
            .child(self.qy_footer(cx))
    }

    /// 同步设置页顶部的「云同步」总开关：关掉后本机笔记保持为普通文件且不发任何网络请求，登录态与配置保留。
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn qy_master_switch_group(&self, cx: &mut Context<Self>) -> Div {
        let v = QingYu::view(cx).clone();
        let on = v.sync_enabled;
        let syncing = matches!(v.sync, SyncPhase::Syncing);
        let locked = v.busy || syncing;
        let desc = if on {
            tr("在你的各台设备间端到端加密同步笔记。", "End-to-end encrypted sync across your devices.")
        } else if cfg!(mobile) {
            tr("笔记只在这台设备上，是普通文件。开启后可使用轻羽云或自定义 S3 同步。", "Your notes stay on this device as ordinary files. Turn this on to sync with QingYu Cloud or custom S3.")
        } else {
            tr("笔记只在这台电脑上，是普通文件。开启后可使用轻羽云或自定义 S3 同步。", "Your notes stay on this computer as ordinary files. Turn this on to sync with QingYu Cloud or custom S3.")
        };
        #[cfg(mobile)]
        if crate::design::rows::NARROW.get() {
            use crate::design::mobile::ListRow;
            return crate::settings::phone_group("qy-master-sync", None, Some(desc), vec![
                ListRow::new("qy-master-switch").title(tr("云同步", "Cloud sync"))
                    .child(div().when(locked, |d| d.opacity(0.5)).child(crate::design::mobile::Switch::new(on)))
                    .when(locked, |r| r.passive())
                    .when(!locked, |r| r.on_click(cx.listener(|w, _, _, cx| w.qy_toggle_master_sync(cx)))),
            ]);
        }
        let switch = crate::design::rows::switch("qy-master-switch", on).when(locked, |s| s.opacity(0.5))
            .when(!locked, |s| s.on_click(cx.listener(|w, _, _, cx| w.qy_toggle_master_sync(cx))));
        group("qy-master-sync", None, vec![
            div().w_full().child(Item::new(tr("云同步", "Cloud sync").to_string()).description(Some(desc.to_string())).child(switch)).into_any_element(),
        ])
    }

    #[cfg(not(target_family = "wasm"))]
    fn qy_toggle_master_sync(&mut self, cx: &mut Context<Self>) {
        let v = QingYu::view(cx);
        if v.sync_enabled {
            if v.profile.is_some() || v.bucket.is_some() {
                self.qingyu.dialog = Some(QingYuDialog::ConfirmSyncOff);
                cx.notify();
            } else {
                QingYu::set_sync_enabled(false, cx);
            }
        } else {
            QingYu::set_sync_enabled(true, cx);
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn copy_qy_sync_log(&mut self, cx: &mut Context<Self>) {
        let log = QingYu::sync_log(cx);
        cx.write_to_clipboard(ClipboardItem::new_string(log));
        self.show_toast_kind(crate::design::ToastTone::Success, tr("已复制同步日志", "Sync log copied"), cx);
    }

    /// 两个页签顶上共用的出错提示与单文件下载失败隔离提示（成功的提示弹成 toast，见 `QingYu::set`）
    pub(super) fn qy_messages(&self, v: &View, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if let Some(ref err) = v.error {
            let mut n = Notice::new(err.clone());
            #[cfg(not(target_family = "wasm"))]
            {
                n = n.action(
                    div().flex().items_center().gap(px(6.))
                        .child(Button::ghost("qy-err-copy-log").sized(ButtonSize::Sm).label(tr("复制同步日志", "Copy sync log"))
                            .on_click(cx.listener(|w, _, _, cx| w.copy_qy_sync_log(cx))))
                        .child(Button::outline("qy-dismiss-err").sized(ButtonSize::Sm).label(tr("知道了", "OK"))
                            .on_click(cx.listener(|_, _, _, cx| QingYu::dismiss_message(cx)))),
                );
            }
            #[cfg(target_family = "wasm")]
            {
                n = n.action(
                    Button::outline("qy-dismiss-err").sized(ButtonSize::Sm).label(tr("知道了", "OK"))
                        .on_click(cx.listener(|_, _, _, cx| QingYu::dismiss_message(cx))),
                );
            }
            out.push(n.into_any_element());
        }
        #[cfg(not(target_family = "wasm"))]
        if v.sync_enabled && !v.missing_downloads.is_empty() {
            let first = &v.missing_downloads[0].label;
            let count = v.missing_downloads.len();
            let msg = if count == 1 {
                crate::localized_format!(
                    "「{}」没能下载到这台设备，其余文件已同步，稍后会自动重试。",
                    "“{}” couldn’t be downloaded to this device. Other files synced and it will retry automatically.",
                    first
                )
            } else {
                crate::localized_format!(
                    "「{}」等 {} 个文件没能下载到这台设备，其余文件已同步，稍后会自动重试。",
                    "“{}” and {} more files couldn’t be downloaded to this device. Other files synced and they will retry automatically.",
                    first,
                    count - 1
                )
            };
            let syncing = matches!(v.sync, SyncPhase::Syncing);
            out.push(
                Notice::new(msg)
                    .action(
                        div().flex().items_center().gap(px(6.))
                            .child(Button::ghost("qy-missing-copy-log").sized(ButtonSize::Sm).label(tr("复制同步日志", "Copy sync log"))
                                .on_click(cx.listener(|w, _, _, cx| w.copy_qy_sync_log(cx))))
                            .child(Button::outline("qy-missing-retry").sized(ButtonSize::Sm).label(tr("立即重试", "Retry now"))
                                .disabled(syncing || v.busy)
                                .on_click(cx.listener(|_, _, _, cx| QingYu::sync_now(cx)))),
                    )
                    .into_any_element(),
            );
        }
        out
    }

    fn qy_signed_out(&self, v: &View, cx: &mut Context<Self>) -> Card {
        let g = geo();
        // 手机能扫电脑上的二维码登录
        #[cfg(mobile)]
        let scan = Some(Button::outline("qy-scan").icon("qr-code").label(tr("扫码登录", "Scan to sign in")).disabled(v.busy)
            .on_click(cx.listener(|w, _, _, cx| w.qy_scan(true, cx))));
        #[cfg(not(mobile))]
        let scan: Option<Button> = None;
        #[cfg(not(target_family = "wasm"))]
        let extra = [
            Button::outline("qy-signup").label(tr("注册账号", "Sign up")).disabled(v.busy)
                .on_click(cx.listener(|w, _, window, cx| w.open_qy_account(false, window, cx))),
            Button::outline("qy-forget").label(tr("找回密码", "Forgot password")).disabled(v.busy)
                .on_click(cx.listener(|w, _, window, cx| w.open_qy_account(true, window, cx))),
        ];
        #[cfg(target_family = "wasm")]
        let extra = [
            Button::outline("qy-server-device-code").label(tr("使用轻羽设备码", "Use a QingYu device code")).disabled(!v.ready || v.busy)
                .on_click(cx.listener(|w, _, window, cx| w.open_qy_server_code(window, cx))),
        ];
        Card::new("qy-intro")
            .w_full()
            .items_center()
            .px(px(32.))
            .py(px(36.))
            .gap(px(12.))
            .child(
                div()
                    .size(px(48.))
                    .rounded_full()
                    .bg(color::muted())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("cloud", 22., color::foreground())),
            )
            .child(
                div()
                    .pt(px(4.))
                    .text_size(px(16.))
                    .line_height(px(24.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color::foreground())
                    .child(tr("使用轻羽云同步你的笔记", "Sync your notes with QingYu Cloud")),
            )
            .child(
                div()
                    .max_w(px(420.))
                    .text_center()
                    .text_size(px(g.text))
                    .line_height(px(g.text * 1.5))
                    .text_color(color::muted_foreground())
                    .child(crate::ui::ui_para(SharedString::from(tr(
                        "笔记在你的各台设备间自动同步。内容经过端到端加密，除了你，没有人能看到。",
                        "Your notes sync automatically across your devices. They're end-to-end encrypted, so no one but you can read them.",
                    )))),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::primary("qy-open-login")
                            .label(if v.busy {
                                tr("正在登录…", "Signing in…")
                            } else {
                                tr("登录轻羽账号", "Sign in to QingYu")
                            })
                            .disabled(!v.ready || v.busy)
                            .on_click(cx.listener(|w, _, window, cx| w.open_qy_login("", window, cx))),
                    )
                    .children(scan)
                    .children(extra),
            )
    }

    fn qy_account_card(&self, v: &View, cx: &mut Context<Self>) -> Card {
        let g = geo();
        let p = v.profile.as_ref().unwrap();
        let who = if !p.display_name.is_empty() {
            p.display_name.clone()
        } else if !p.name.is_empty() {
            p.name.clone()
        } else {
            p.email.clone()
        };
        let sub_desc = match &v.subscription {
            Some(s) if s.active => {
                let kind = if s.paid { tr("付费套餐", "Paid plan") } else { tr("免费试用", "Free trial") };
                match &s.expires_at {
                    Some(exp) => format!("{kind} · {} {}", tr("到期", "Expires"), exp.split('T').next().unwrap_or(exp)),
                    None => kind.to_string(),
                }
            }
            Some(_) => tr("写入权益已到期（已有空间仍可读取）", "Write access expired (read-only)").to_string(),
            None => API_ORIGIN.to_string(),
        };

        let actions = div().flex_none().flex().items_center().gap(px(6.));
        #[cfg(not(any(target_family = "wasm", mobile)))]
        let actions = actions
            .child(
                Button::outline("qy-add-device").sized(ButtonSize::Sm).label(tr("添加设备", "Add Device"))
                    .disabled(v.busy).on_click(cx.listener(|w, _, _, cx| {
                        let ticker = cx.spawn(async move |weak, cx| loop {
                            cx.background_executor().timer(Duration::from_secs(1)).await;
                            if !weak.update(cx, |w, cx| {
                                if !matches!(w.qingyu.dialog, Some(QingYuDialog::DeviceLink { .. })) { return false }
                                if QingYu::view(cx).device_link_refresh_due(Instant::now()) { QingYu::create_device_link(cx); }
                                cx.notify();
                                true
                            }).unwrap_or(false) { break; }
                        });
                        w.qingyu.dialog = Some(QingYuDialog::DeviceLink { _ticker: ticker });
                        QingYu::create_device_link(cx);
                    })),
            );
        #[cfg(not(target_family = "wasm"))]
        let actions = actions.when(can_redeem(), |a| a
            .child(Button::outline("qy-redeem").sized(ButtonSize::Sm).label(tr("激活码", "Redeem")).disabled(v.busy)
                .on_click(cx.listener(|w, _, window, cx| w.open_qy_redeem(window, cx)))));

        let actions = actions.child(Button::ghost("qy-refresh").sized(ButtonSize::Sm).label(tr("刷新", "Refresh"))
            .disabled(v.busy).on_click(cx.listener(|_, _, _, cx| QingYu::refresh_account(cx))));
        let phone = crate::design::rows::NARROW.get();
        let detail = |text: String| div().text_size(px(g.text - 1.)).text_color(color::muted_foreground()).truncate().child(text);
        let names = div().flex_1().min_w_0().flex().flex_col().gap(px(2.))
            .child(div().text_size(px(g.text)).font_weight(FontWeight::MEDIUM).text_color(color::foreground()).truncate().child(who.clone()))
            .when(!phone, |d| d.child(detail(format!("{} · {}", p.email, sub_desc))))
            .when(phone && who != p.email && !p.email.is_empty(), |d| d.child(detail(p.email.clone())))
            .when(phone && v.subscription.is_some(), |d| d.child(div().text_size(px(g.text - 1.)).text_color(color::muted_foreground()).child(crate::ui::ui_para(sub_desc))));
        let head = div().w_full().flex().items_center().gap(px(12.)).child(Avatar::new(&who).picture(v.avatar_path.clone()).sized(38.)).child(names);
        #[cfg(mobile)]
        let head = head.when(phone, |d| d.child(Button::ghost("qy-account-actions").icon("ellipsis").size(px(crate::design::mobile::GLASS))
            .tip(tr("账号操作", "Account actions"), None)
            .on_click(cx.listener(|w, _, _, cx| { w.qingyu.dialog = Some(QingYuDialog::AccountActions); cx.notify(); }))));
        let mut card = Card::new("qy-account").w_full()
            .child(div().w_full().px(px(g.item_px)).py(px(g.item_py)).child(head.when(!phone, |d| d.child(actions))));

        if let Some(ref u) = v.usage {
            let quota = u.quota_bytes.max(1) as f32;
            let ratio = (u.used_bytes as f32 / quota).clamp(0.0, 1.0);
            card = card.child(Separator::new()).child(
                div()
                    .w_full()
                    .px(px(g.item_px))
                    .py(px(g.item_py))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(g.text))
                                    .text_color(color::foreground())
                                    .child(tr("轻羽云空间", "QingYu storage")),
                            )
                            .child(
                                div()
                                    .text_size(px(g.text - 1.))
                                    .text_color(color::muted_foreground())
                                    .child(format!(
                                        "{} / {}",
                                        fmt_bytes(u.used_bytes),
                                        fmt_bytes(u.quota_bytes)
                                    )),
                            ),
                    )
                    .child(Progress::new(ratio)),
            );
        }
        card
    }

    /// 手机上的账号分组：头像那一行点开「账号操作」，下面是套餐、激活码和空间用量，和其他设置页一样是 ListRow 分组。
    #[cfg(mobile)]
    fn qy_account_phone(&self, v: &View, cx: &mut Context<Self>) -> Div {
        use crate::design::mobile::{ListRow, tone, GROUP_R, ROW_PX};
        let t = crate::platform::text;
        let p = v.profile.as_ref().unwrap();
        let who = [&p.display_name, &p.name, &p.email].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default();
        let head = div().id("qy-account-head").w_full().px(px(ROW_PX)).py(px(14.)).flex().items_center().gap(px(14.))
            .rounded_t(px(GROUP_R)).active(|s| s.bg(tone::pressed()))
            .child(Avatar::new(&who).picture(v.avatar_path.clone()).sized(48.))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.))
                .child(div().text_size(px(t(17.))).line_height(px(t(22.))).font_weight(FontWeight::SEMIBOLD).text_color(tone::title()).truncate().child(who.clone()))
                .when(who != p.email && !p.email.is_empty(), |d| d.child(div().text_size(px(t(15.))).line_height(px(t(20.))).text_color(tone::caption()).truncate().child(p.email.clone()))))
            .child(icon("chevron-right", 16., tone::chevron()).flex_none())
            .on_click(cx.listener(|w, _, _, cx| {
                crate::platform::haptic(crate::platform::Haptic::Light);
                w.qingyu.dialog = Some(QingYuDialog::AccountActions);
                cx.notify();
            }));
        let mut rows = vec![head.into_any_element()];
        if let Some(s) = &v.subscription {
            let kind = if !s.active { tr("已到期", "Expired") } else if s.paid { tr("付费套餐", "Paid plan") } else { tr("免费试用", "Free trial") };
            let sub = if !s.active { Some(tr("写入权益已到期，已有空间仍可读取", "Write access expired; existing storage stays readable").to_string()) }
                else { s.expires_at.as_ref().map(|exp| format!("{} {}", tr("到期", "Expires"), exp.split('T').next().unwrap_or(exp))) };
            rows.push(ListRow::new("qy-plan").passive().title(tr("套餐", "Plan")).subtitle(sub).detail(kind).into_any_element());
        }
        if can_redeem() {
            rows.push(ListRow::new("qy-redeem").title(tr("激活码", "Redeem")).chevron()
                .when(v.usage.is_none(), |r| r.ends(false, true))
                .when(v.busy, |r| r.passive().opacity(0.5))
                .when(!v.busy, |r| r.on_click(cx.listener(|w, _, window, cx| w.open_qy_redeem(window, cx)))).into_any_element());
        }
        if let Some(ref u) = v.usage {
            let ratio = (u.used_bytes as f32 / u.quota_bytes.max(1) as f32).clamp(0.0, 1.0);
            rows.push(div().w_full().flex().flex_col()
                .child(ListRow::new("qy-usage").passive().title(tr("轻羽云空间", "QingYu storage"))
                    .detail(format!("{} / {}", fmt_bytes(u.used_bytes), fmt_bytes(u.quota_bytes))))
                .child(div().mx(px(ROW_PX)).mb(px(14.)).h(px(6.)).rounded_full().overflow_hidden().bg(color::muted())
                    .child(div().h_full().w(relative(ratio)).min_w(px(6.)).rounded_full().bg(tone::accent())))
                .into_any_element());
        }
        crate::settings::phone_group_mixed("qy-account", None, None, rows)
    }

    /// 手机上的「同步」：开关、笔记库和「立即同步」一组，密钥单独一组，说明放在组下面，
    /// 不再把桌面的按钮挤进一行里。
    #[cfg(mobile)]
    fn qy_sync_phone(&self, backend: SyncBackend, v: &View, cx: &mut Context<Self>) -> Div {
        use crate::design::mobile::ListRow;
        use crate::settings::phone_group;
        let here = v.active == Some(backend);
        let on = v.syncing_to(backend);
        let syncing = matches!(v.sync, SyncPhase::Syncing);
        let locked = v.busy || syncing;
        let title = match backend { SyncBackend::QingYu => tr("同步到轻羽云", "Sync to QingYu Cloud"), SyncBackend::S3 => tr("同步到自定义 S3", "Sync to custom S3") };
        let mut rows = vec![ListRow::new(("qy-sync-switch", backend as usize)).title(title)
            .child(div().when(locked, |d| d.opacity(0.5)).child(crate::design::mobile::Switch::new(on)))
            .when(locked, |r| r.passive())
            .when(!locked, |r| r.on_click(cx.listener(move |w, _, window, cx| w.qy_toggle_sync(backend, window, cx))))];
        if here && let Some(ref f) = v.folder {
            rows.push(ListRow::new("qy-folder").passive().title(f.name.clone()).subtitle(Some(qy_status_text(v)))
                .when(syncing, |r| r.child(Spinner::new(16.).id("qy-sync-spin"))));
            let idle = syncing || v.busy;
            rows.push(ListRow::new("qy-sync-now").title(tr("立即同步", "Sync now"))
                .when(idle, |r| r.passive().opacity(0.5))
                .when(!idle, |r| r.on_click(cx.listener(|w, _, window, cx| {
                    crate::platform::haptic(crate::platform::Haptic::Light);
                    if !QingYu::view(cx).key_unlocked { w.open_qy_key_for_sync(window, cx); return; }
                    QingYu::sync_now(cx);
                }))));
            rows.push(ListRow::new("qy-copy-sync-log").title(tr("复制同步日志", "Copy sync log"))
                .on_click(cx.listener(|w, _, _, cx| {
                    crate::platform::haptic(crate::platform::Haptic::Light);
                    w.copy_qy_sync_log(cx);
                })));
        }
        // 开着同步时状态已经写在笔记库那一行，说明只在没同步时给
        let desc = if on { None } else { Some(qy_switch_desc(backend, v)) };
        let col = div().w_full().flex().flex_col().gap(px(geo().section_gap))
            .child(phone_group(("qy-sync-group", backend as usize), Some(tr("同步", "Sync")), desc, rows));
        if !here { return col; }
        let custom_s3 = v.active == Some(SyncBackend::S3);
        let key = if v.key_unlocked {
            let desc = if v.recovered {
                tr("已用恢复密钥解锁。可以设置一个新的数据仓库密钥。", "Unlocked with the recovery key. You can set a new vault key now.")
            } else if v.recovery_saved {
                tr("已解锁，本机不会再要求输入。", "Unlocked. You won’t be asked again on this device.")
            } else {
                tr("已解锁，本机不会再要求输入。还没有保存恢复密钥。", "Unlocked. You won’t be asked again on this device. Recovery key not saved yet.")
            };
            let mut rows = Vec::new();
            if !v.recovered {
                rows.push(ListRow::new("qy-export-recovery").title(tr("导出恢复密钥", "Export Recovery Key")).chevron()
                    .when(v.busy, |r| r.passive().opacity(0.5))
                    .when(!v.busy, |r| r.on_click(cx.listener(|w, _, window, cx| w.open_qy_export(window, cx)))));
            }
            rows.push(ListRow::new("qy-change-key").title(if v.recovered { tr("设置新密钥", "Set New Key") } else { tr("修改密钥", "Change Key") }).chevron()
                .when(v.busy, |r| r.passive().opacity(0.5))
                .when(!v.busy, |r| r.on_click(cx.listener(|w, _, window, cx| w.open_qy_change_key(window, cx)))));
            Some(phone_group("qy-key-group", Some(tr("数据仓库密钥", "Vault encryption key")), Some(desc), rows))
        } else if custom_s3 && v.key_state == Some(KeyState::V1Ready) {
            None
        } else {
            let (desc, label, is_new) = qy_key_prompt(custom_s3, v.key_state.as_ref());
            Some(phone_group("qy-key-group", Some(tr("数据仓库密钥", "Vault encryption key")), Some(desc), vec![
                ListRow::new("qy-unlock-btn").title(label).chevron()
                    .when(v.busy, |r| r.passive().opacity(0.5))
                    .when(!v.busy, |r| r.on_click(cx.listener(move |w, _, window, cx| {
                        if matches!(QingYu::view(cx).key_state, Some(KeyState::MissingKey)) { QingYu::refresh_account(cx); }
                        else { w.open_qy_unlock(is_new, false, window, cx); }
                    }))),
            ]))
        };
        let col = col.children(key);
        if !v.conflicts.is_empty() && let Some(ref f) = v.folder { return col.child(self.qy_conflicts(&f.path, v, cx)); }
        col
    }

    #[cfg(mobile)]
    pub(super) fn close_qy_account_actions(&mut self, cx: &mut Context<Self>) {
        crate::phone::sheet_closed("qy-account-actions");
        self.qingyu.dialog = None;
        cx.notify();
    }

    #[cfg(mobile)]
    fn qy_account_actions(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        use crate::design::mobile::{self, ListRow};
        let busy = QingYu::view(cx).busy;
        let body = div().id("qy-account-actions-list").min_h_0().overflow_y_scroll().pb(px(8.)).flex().flex_col()
            .child(ListRow::new("qy-refresh").title(tr("刷新", "Refresh"))
                .when(busy, |r| r.passive().opacity(0.5))
                .when(!busy, |r| r.on_click(cx.listener(|w, _, _, cx| { w.close_qy_account_actions(cx); QingYu::refresh_account(cx); }))));
        crate::settings::phone_sheet("qy-account-actions", tr("账号操作", "Account actions").into(), false,
            body.px(px(mobile::EDGE)).into_any_element(), |w, _, cx| w.close_qy_account_actions(cx), window, cx)
    }

    /// 「同步」分组，轻羽云和自定义 S3 共用：第一行是这一边的同步开关，这一边是当前后端时下面接
    /// 密钥和笔记库两行（有冲突时再接一组待处理冲突）。
    pub(super) fn qy_sync_group(&self, backend: SyncBackend, v: &View, cx: &mut Context<Self>) -> Div {
        #[cfg(mobile)]
        if crate::design::rows::NARROW.get() { return self.qy_sync_phone(backend, v, cx); }
        let g = geo();
        let mut rows: Vec<AnyElement> = Vec::new();
        #[cfg(not(target_family = "wasm"))]
        rows.push(self.qy_switch_row(backend, v, cx).into_any_element());
        let here = v.active == Some(backend);
        if here {
            rows.push(self.qy_key_row(v, cx).into_any_element());
            rows.extend(self.qy_folder_rows(v, cx));
        }
        let sync = group(("qy-sync-group", backend as usize), Some(tr("同步", "Sync")), rows);
        #[cfg(not(target_family = "wasm"))]
        if here && !v.conflicts.is_empty() && let Some(ref f) = v.folder {
            return div().w_full().flex().flex_col().gap(px(g.section_gap)).child(sync).child(self.qy_conflicts(&f.path, v, cx));
        }
        let _ = g;
        sync
    }

    /// 同步开关：打开就是让这一边同步。另一边正在同步时先确认，确认后那边停下、账号和配置都留着；
    /// 这一边本来就是当前后端时，开关就是暂停 / 继续。同步进行中不让拨，免得半路换后端。
    #[cfg(not(target_family = "wasm"))]
    fn qy_switch_row(&self, backend: SyncBackend, v: &View, cx: &mut Context<Self>) -> Div {
        let on = v.syncing_to(backend);
        let title = match backend { SyncBackend::QingYu => tr("同步到轻羽云", "Sync to QingYu Cloud"), SyncBackend::S3 => tr("同步到自定义 S3", "Sync to custom S3") };
        let desc = qy_switch_desc(backend, v);
        let locked = v.busy || matches!(v.sync, SyncPhase::Syncing);
        let id = SharedString::from(format!("qy-sync-switch-{}", backend as usize));
        let switch = crate::design::rows::switch(id.clone(), on).when(locked, |s| s.opacity(0.5))
            .when(!locked, |s| s.on_click(cx.listener(move |w, _, window, cx| w.qy_toggle_sync(backend, window, cx))));
        div().w_full().child(Item::new(title.to_string()).description(Some(desc.to_string()))
            .child(div().relative().child(switch).children(crate::devtools::anchor_probe(id))))
    }

    #[cfg(not(target_family = "wasm"))]
    fn qy_toggle_sync(&mut self, backend: SyncBackend, window: &mut Window, cx: &mut Context<Self>) {
        let v = QingYu::view(cx);
        if v.active == Some(backend) {
            if v.key_unlocked { QingYu::pause(!v.paused, cx); }
            else { self.open_qy_key_for_sync(window, cx); }
        }
        else if v.active.is_some() { self.qingyu.dialog = Some(QingYuDialog::Switch(backend)); cx.notify(); }
        else { QingYu::activate(backend, cx); }
    }

    /// 欢迎页（手机）用的单独一张密钥卡片
    #[cfg_attr(not(mobile), allow(dead_code))]
    pub(super) fn qy_key_card(&self, v: &View, cx: &mut Context<Self>) -> Card {
        Card::new("qy-key").w_full().child(self.qy_key_row(v, cx))
    }

    /// 数据仓库密钥：解锁过一次就记在本机，不再要求输入；这时给「导出恢复密钥」和「修改密钥」。
    fn qy_key_row(&self, v: &View, cx: &mut Context<Self>) -> Div {
        let custom_s3 = v.active == Some(SyncBackend::S3);
        let row = Item::new(tr("数据仓库密钥", "Vault encryption key").to_string());
        if v.key_unlocked {
            #[cfg(not(target_family = "wasm"))]
            {
                let desc = if v.recovered {
                    tr("已用恢复密钥解锁。可以设置一个新的数据仓库密钥。", "Unlocked with the recovery key. You can set a new vault key now.")
                } else if v.recovery_saved {
                    tr("已解锁，本机不会再要求输入。", "Unlocked. You won’t be asked again on this device.")
                } else {
                    tr("已解锁，本机不会再要求输入。还没有保存恢复密钥。", "Unlocked. You won’t be asked again on this device. Recovery key not saved yet.")
                };
                return div().w_full().child(row.description(Some(desc.to_string()))
                    .child(Button::ghost("qy-change-key").sized(ButtonSize::Sm)
                        .label(if v.recovered { tr("设置新密钥", "Set New Key") } else { tr("修改密钥", "Change Key") })
                        .disabled(v.busy)
                        .on_click(cx.listener(|w, _, window, cx| w.open_qy_change_key(window, cx))))
                    .when(!v.recovered, |i| i.child(Button::outline("qy-export-recovery").sized(ButtonSize::Sm)
                        .label(tr("导出恢复密钥", "Export Recovery Key"))
                        .relative().children(crate::devtools::anchor_probe("qy-export-recovery"))
                        .disabled(v.busy)
                        .on_click(cx.listener(|w, _, window, cx| w.open_qy_export(window, cx))))));
            }
            #[cfg(target_family = "wasm")]
            return div().w_full().child(row.description(Some(tr("已解锁。", "Unlocked.").to_string())));
        }
        let (desc, btn_label, is_new) = qy_key_prompt(custom_s3, v.key_state.as_ref());
        div().w_full().child(row.description(Some(desc.to_string()))
            .when(!(custom_s3 && v.key_state == Some(KeyState::V1Ready)), |i| i.child(
                Button::outline("qy-unlock-btn")
                    .sized(ButtonSize::Sm)
                    .label(btn_label)
                    .relative().children(crate::devtools::anchor_probe("qy-unlock-btn"))
                    .disabled(v.busy)
                    .on_click(cx.listener(move |w, _, window, cx| {
                        if matches!(QingYu::view(cx).key_state, Some(KeyState::MissingKey)) {
                            QingYu::refresh_account(cx);
                        } else {
                            w.open_qy_unlock(is_new, false, window, cx);
                        }
                    })),
            )))
    }

    /// 同步的笔记库：就是当前笔记库，桌面和手机一样，不再单独绑定或解绑。
    fn qy_folder_rows(&self, v: &View, cx: &mut Context<Self>) -> Vec<AnyElement> {
        #[cfg(not(target_family = "wasm"))]
        let g = geo();
        let syncing = matches!(v.sync, SyncPhase::Syncing);
        let sync_now = Button::primary("qy-sync-now")
            .sized(ButtonSize::Sm)
            .label(tr("立即同步", "Sync now"))
            .disabled(syncing || v.busy || cfg!(target_family = "wasm") && !v.key_unlocked)
            .on_click(cx.listener(|w, _, window, cx| {
                #[cfg(not(target_family = "wasm"))]
                if !QingYu::view(cx).key_unlocked { w.open_qy_key_for_sync(window, cx); return; }
                let _ = (w, window);
                QingYu::sync_now(cx);
            }));
        if let Some(ref f) = v.folder {
            let status_text = qy_status_text(v);
            let mut item = Item::new(f.name.clone())
                .description(Some(if cfg!(mobile) || f.path.as_os_str().is_empty() { status_text } else { format!("{}\n{}", f.path.display(), status_text) }))
                .when(syncing, |i| i.child(Spinner::new(14.).id("qy-sync-spin")));
            #[cfg(not(target_family = "wasm"))]
            {
                item = item.child(
                    Button::ghost("qy-copy-sync-log")
                        .sized(ButtonSize::Sm)
                        .label(tr("复制同步日志", "Copy sync log"))
                        .on_click(cx.listener(|w, _, _, cx| w.copy_qy_sync_log(cx))),
                );
            }
            return vec![div().w_full().child(item.child(sync_now)).into_any_element()];
        }
        #[cfg(target_family = "wasm")]
        return vec![Item::new(super::web::library_name().to_string())
            .child(Button::outline("qy-bind-server").sized(ButtonSize::Sm)
                .label(tr("绑定此文件夹", "Bind folder")).disabled(!v.key_unlocked || v.busy)
                .on_click(cx.listener(|w, _, _, cx| { w.qingyu.dialog = Some(QingYuDialog::BindServer); cx.notify(); })))
            .into_any_element()];
        #[cfg(not(target_family = "wasm"))]
        {
            let _ = sync_now;
            vec![div().w_full().px(px(g.item_px)).py(px(g.item_py)).text_size(px(g.text)).text_color(color::muted_foreground())
                .child(tr("请先选择本机笔记库。", "Choose a local note library first.")).into_any_element()]
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn qy_conflicts(&self, folder_root: &std::path::Path, v: &View, cx: &mut Context<Self>) -> Div {
        let mut conflict_rows: Vec<AnyElement> = Vec::with_capacity(v.conflicts.len());
        for (idx, c) in v.conflicts.iter().enumerate() {
            let rel = c.conflict_rel.clone();
            let open_path = folder_root.join(&c.conflict_rel);
            let is_md = c.conflict_rel.ends_with(".md");
            let desc = if c.original_exists {
                format!("{} · {}", c.conflict_rel, fmt_bytes(c.size))
            } else {
                format!("{} · {} · {}", c.conflict_rel, fmt_bytes(c.size), tr("原文件已移除", "Original removed"))
            };
            let rel_local = rel.clone();
            let rel_remote = rel.clone();
            let open_btn = is_md.then(|| {
                Button::ghost(SharedString::from(format!("qy-cf-open-{idx}")))
                    .sized(ButtonSize::Sm)
                    .label(tr("打开", "Open"))
                    .on_click(cx.listener(move |w, _, window, cx| {
                        w.open_paths(std::slice::from_ref(&open_path), crate::local_files::Landing::Tab, window, cx);
                    }))
            });
            let local_btn = Button::outline(SharedString::from(format!("qy-cf-local-{idx}")))
                .sized(ButtonSize::Sm)
                .label(tr("保留本机", "Keep local"))
                .on_click(cx.listener(move |_, _, _, cx| {
                    QingYu::resolve_conflict(rel_local.clone(), super::ConflictAction::KeepLocal, cx);
                }));
            let remote_btn = Button::outline(SharedString::from(format!("qy-cf-remote-{idx}")))
                .sized(ButtonSize::Sm)
                .label(tr("用云端覆盖", "Use cloud"))
                .on_click(cx.listener(move |_, _, _, cx| {
                    QingYu::resolve_conflict(rel_remote.clone(), super::ConflictAction::KeepRemote, cx);
                }));
            if crate::design::rows::NARROW.get() {
                let g = geo();
                conflict_rows.push(
                    div().w_full().px(px(g.item_px)).py(px(g.item_py)).flex().flex_col().gap(px(8.))
                        .child(div().text_size(px(g.text)).line_height(px(g.text + 6.)).font_weight(FontWeight::MEDIUM)
                            .text_color(color::foreground()).child(c.original_rel.clone()))
                        .child(div().text_size(px(g.text - 1.)).line_height(px(g.text + 4.))
                            .text_color(color::muted_foreground()).child(crate::ui::ui_para(desc)))
                        .child(div().flex().flex_wrap().gap(px(8.)).children(open_btn).child(local_btn).child(remote_btn))
                        .into_any_element(),
                );
            } else {
                conflict_rows.push(
                    div().w_full().child(
                        Item::new(c.original_rel.clone())
                            .description(Some(desc))
                            .children(open_btn)
                            .child(local_btn)
                            .child(remote_btn),
                    ).into_any_element(),
                );
            }
        }
        group("qy-conflicts-group", Some(tr("待处理冲突", "Conflicts to Review")), conflict_rows)
    }

    fn qy_footer(&self, cx: &mut Context<Self>) -> Div {
        group(
            "qy-footer",
            None,
            vec![
                div()
                    .w_full()
                    .child(
                        Item::new(tr("退出轻羽账号", "Sign out of QingYu").to_string())
                            .description(Some(
                                if cfg!(target_family = "wasm") {
                                    tr("服务器上的笔记会保留，只是停止与轻羽云同步。", "Notes stay on the server and stop syncing with QingYu.")
                                } else if cfg!(mobile) {
                                    tr("本机文件夹和笔记会保留，只是停止与轻羽云同步。", "Local folders and notes stay on this device; syncing with QingYu stops.")
                                } else {
                                    tr("本机文件夹和笔记会保留，只是停止与轻羽云同步。", "Local folders and notes stay on this computer; syncing with QingYu stops.")
                                }.to_string(),
                            ))
                            .child(
                                Button::outline("qy-sign-out")
                                    .sized(ButtonSize::Sm)
                                    .label(tr("退出登录", "Sign out"))
                                    .disabled(cfg!(target_family = "wasm") && QingYu::view(cx).busy)
                                    .on_click(cx.listener(|w, _, _, cx| QingYu::logout(w.window, cx))),
                            ),
                    )
                    .into_any_element(),
            ],
        )
    }

    // ---------- 弹窗打开与提交 ----------

    pub(super) fn open_qy_login(&mut self, prefill: &str, window: &mut Window, cx: &mut Context<Self>) {
        let email = cx.new(|cx| {
            let mut f = qy_text(TextField::new("name@example.com", cx));
            f.set_text(prefill, cx);
            f.size = 14.;
            f
        });
        let password = cx.new(|cx| {
            let mut f = qy_text(TextField::password(tr("请输入账号密码", "Password"), cx));
            f.size = 14.;
            f
        });
        for input in [&email, &password] {
            cx.subscribe_in(input, window, |w, _, ev: &TextFieldEvent, window, cx| match ev {
                TextFieldEvent::Submit => w.submit_qy_login(cx),
                TextFieldEvent::Cancel => {
                    #[cfg(not(target_family = "wasm"))]
                    w.qy_flow_back(window, cx);
                    #[cfg(target_family = "wasm")]
                    { w.qingyu.dialog = None; window.focus(&w.focus, cx); cx.notify(); }
                }
                _ => {}
            })
            .detach();
        }
        let h = if prefill.is_empty() { email.focus_handle(cx) } else { password.focus_handle(cx) };
        window.focus(&h, cx);
        self.qingyu.dialog = Some(QingYuDialog::Login { email, password, error: None });
        cx.notify();
    }

    pub(super) fn submit_qy_login(&mut self, cx: &mut Context<Self>) {
        if QingYu::view(cx).busy { return; }
        let Some(QingYuDialog::Login { email, password, error }) = &mut self.qingyu.dialog
        else {
            return;
        };
        let e = email.read(cx).text.trim().to_string();
        let p = password.read(cx).text.clone();
        if e.is_empty() || !e.contains('@') {
            *error = Some(tr("请输入有效的轻羽注册邮箱。", "Enter a valid email address.").into());
            cx.notify();
            return;
        }
        if p.is_empty() {
            *error = Some(tr("请输入登录密码。", "Enter your password.").into());
            cx.notify();
            return;
        }
        #[cfg(mobile)]
        { self.qingyu.auto_bind = true; }
        #[cfg(not(mobile))]
        { self.qingyu.dialog = None; }
        QingYu::login(e, p, self.window, cx);
        cx.notify();
    }

    #[cfg(not(target_family = "wasm"))]
    fn open_qy_key_for_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let v = QingYu::view(cx);
        match v.key_state {
            Some(KeyState::MissingKey) => QingYu::refresh_account(cx),
            Some(KeyState::V1Ready) if v.active == Some(SyncBackend::S3) => QingYu::refresh_account(cx),
            _ => self.open_qy_unlock(v.key_state == Some(KeyState::New), true, window, cx),
        }
    }

    pub(super) fn open_qy_unlock(&mut self, is_new: bool, resume_sync: bool, window: &mut Window, cx: &mut Context<Self>) {
        let password = cx.new(|cx| {
            let mut f = TextField::password(
                if is_new {
                    tr("设置数据仓库密钥", "Set vault password")
                } else {
                    tr("输入数据仓库密钥", "Enter vault password")
                },
                cx,
            );
            f.size = 14.;
            qy_text(f)
        });
        let confirm = is_new.then(|| cx.new(|cx| qy_text(TextField::password(tr("确认密码", "Confirm password"), cx))));
        for input in std::iter::once(&password).chain(confirm.iter()) {
            cx.subscribe_in(input, window, |w, _, ev: &TextFieldEvent, window, cx| match ev {
                TextFieldEvent::Submit => w.submit_qy_unlock(window, cx),
                TextFieldEvent::Cancel => {
                    #[cfg(not(target_family = "wasm"))]
                    w.qy_flow_back(window, cx);
                    #[cfg(target_family = "wasm")]
                    { w.qingyu.dialog = None; window.focus(&w.focus, cx); cx.notify(); }
                }
                _ => {}
            })
            .detach();
        }
        let h = password.focus_handle(cx);
        window.focus(&h, cx);
        #[cfg(target_family = "wasm")]
        let _ = resume_sync;
        self.qingyu.dialog = Some(QingYuDialog::Unlock { password, confirm, recovery: None, is_new,
            #[cfg(not(target_family = "wasm"))]
            resume_sync,
            submitting: false, error: None });
        cx.notify();
    }

    /// 解锁页在「数据仓库密钥」和「恢复密钥」两种输入之间切换
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn toggle_qy_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.qingyu.dialog, Some(QingYuDialog::Unlock { submitting: false, .. })) { return; }
        QingYu::dismiss_message(cx);
        let Some(QingYuDialog::Unlock { password, recovery, error, .. }) = &mut self.qingyu.dialog else { return };
        *error = None;
        if recovery.take().is_some() {
            let h = password.focus_handle(cx);
            window.focus(&h, cx);
        } else {
            let field = cx.new(|cx| {
                let mut f = qy_text(TextField::new("QY1-XXXX-XXXX-…", cx));
                f.size = 14.;
                f
            });
            cx.subscribe_in(&field, window, |w, _, ev: &TextFieldEvent, window, cx| match ev {
                TextFieldEvent::Submit => w.submit_qy_unlock(window, cx),
                TextFieldEvent::Cancel => { w.qy_flow_back(window, cx); }
                _ => {}
            }).detach();
            window.focus(&field.focus_handle(cx), cx);
            *recovery = Some(field);
        }
        cx.notify();
    }

    pub(super) fn submit_qy_unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if QingYu::view(cx).busy { return; }
        let Some(QingYuDialog::Unlock { password, confirm, recovery, error, submitting: false, .. }) = &mut self.qingyu.dialog else {
            return;
        };
        #[cfg(not(target_family = "wasm"))]
        if let Some(field) = recovery {
            let code = field.read(cx).text.trim().to_string();
            if code.is_empty() {
                *error = Some(tr("请输入恢复密钥。", "Enter the recovery key.").into());
                cx.notify();
                return;
            }
            self.run_qy_unlock(super::runtime::UnlockKey::Recovery(code), window, cx);
            return;
        }
        let _ = &recovery;
        let p = password.read(cx).text.clone();
        if p.trim().is_empty() {
            *error = Some(tr("数据仓库密钥不能为空。", "Vault key cannot be empty.").into());
            cx.notify();
            return;
        }
        if confirm.as_ref().is_some_and(|f| f.read(cx).text != p) {
            *error = Some(tr("两次输入的密码不一致。", "The passwords do not match.").into());
            cx.notify();
            return;
        }
        #[cfg(not(target_family = "wasm"))]
        self.run_qy_unlock(super::runtime::UnlockKey::Password(p), window, cx);
        #[cfg(target_family = "wasm")]
        { let _ = window; self.qingyu.dialog = None; QingYu::unlock(p, cx); cx.notify(); }
    }

    #[cfg(not(target_family = "wasm"))]
    fn run_qy_unlock(&mut self, key: super::runtime::UnlockKey, window: &mut Window, cx: &mut Context<Self>) {
        let Some(QingYuDialog::Unlock { password, is_new, resume_sync, submitting, error, .. }) = &mut self.qingyu.dialog else { return };
        let id = password.entity_id();
        let fresh_key = if *is_new && let super::runtime::UnlockKey::Password(p) = &key { Some(p.clone()) } else { None };
        *submitting = true;
        *error = None;
        window.blur(cx);
        let rx = super::runtime::unlock(key, *resume_sync, cx);
        let task = cx.background_spawn(async move {
            rx.recv().unwrap_or_else(|_| Err(tr("无法解锁数据仓库，请重试。", "Could not unlock the vault. Try again.").into()))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |w, window, cx| {
                let Some(QingYuDialog::Unlock { password, confirm, recovery, submitting, error, .. }) = &mut w.qingyu.dialog else { return };
                if password.entity_id() != id { return; }
                match result {
                    Ok(()) => {
                        w.qingyu.dialog = None;
                        #[cfg(mobile)]
                        if QingYu::view(cx).key_unlocked { w.qy_mobile_update(window, cx); }
                        #[cfg(not(mobile))]
                        window.focus(&w.focus, cx);
                        if let Some(p) = fresh_key { w.request_qy_recovery(p, true, cx); }
                    }
                    Err(message) => {
                        let field = recovery.as_ref().unwrap_or(password);
                        field.update(cx, |f, cx| f.set_text("", cx));
                        if let Some(f) = confirm { f.update(cx, |f, cx| f.set_text("", cx)); }
                        *submitting = false;
                        *error = Some(message);
                        window.focus(&field.focus_handle(cx), cx);
                    }
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn qy_unlock_button(&self, is_new: bool, submitting: bool, cx: &mut Context<Self>) -> Button {
        Button::primary("qy-unlock-ok").label(if submitting { tr("正在解锁…", "Unlocking…") }
            else if is_new { tr("保存并解锁", "Save & Unlock") } else { tr("解锁", "Unlock") })
            .disabled(submitting || QingYu::view(cx).busy)
            .when(submitting, |b| b.child(Spinner::new(14.).id("qy-unlock-spinner").color(color::primary_foreground())))
            .relative().children(crate::devtools::anchor_probe("qy-unlock-ok"))
            .on_click(cx.listener(|w, _, window, cx| w.submit_qy_unlock(window, cx)))
    }

    #[cfg(not(target_family = "wasm"))]
    fn open_qy_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let password = cx.new(|cx| {
            let mut f = qy_text(TextField::password(tr("当前的数据仓库密钥", "Current vault key"), cx));
            f.size = 14.;
            f
        });
        cx.subscribe_in(&password, window, |w, _, ev: &TextFieldEvent, window, cx| match ev {
            TextFieldEvent::Submit => w.submit_qy_export(cx),
            TextFieldEvent::Cancel => { w.qy_flow_back(window, cx); }
            _ => {}
        }).detach();
        window.focus(&password.focus_handle(cx), cx);
        self.qingyu.dialog = Some(QingYuDialog::Export { password, code: None, error: None, checking: false, fresh: false });
        cx.notify();
    }

    #[cfg(not(target_family = "wasm"))]
    fn submit_qy_export(&mut self, cx: &mut Context<Self>) {
        let Some(QingYuDialog::Export { password, code: None, error, checking: checking @ false, .. }) = &mut self.qingyu.dialog else { return };
        let p = password.read(cx).text.clone();
        if p.trim().is_empty() {
            *error = Some(tr("请输入当前的数据仓库密钥。", "Enter your current vault key.").into());
            cx.notify();
            return;
        }
        *checking = true;
        *error = None;
        self.request_qy_recovery(p, false, cx);
        cx.notify();
    }

    /// 让同步线程核对密钥并交回恢复密钥（要跑一次 PBKDF2，放后台等）。`fresh`：刚设好密钥，
    /// 成功了才弹窗，失败就不打扰（解锁本身的错误另有提示）。
    #[cfg(not(target_family = "wasm"))]
    fn request_qy_recovery(&mut self, password: String, fresh: bool, cx: &mut Context<Self>) {
        let rx = super::runtime::export_recovery(password, cx);
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { rx.recv().unwrap_or_else(|_| Err(String::new())) }).await;
            let _ = this.update(cx, |w, cx| {
                match (&mut w.qingyu.dialog, result) {
                    (Some(QingYuDialog::Export { code, checking, error, .. }), Ok(c)) if !fresh => { *code = Some(c.into()); *checking = false; *error = None; }
                    (Some(QingYuDialog::Export { checking, error, .. }), Err(e)) if !fresh => { *checking = false; *error = Some(e); }
                    (_, Ok(c)) if fresh => {
                        let password = cx.new(|cx| qy_text(TextField::password("", cx)));
                        w.qingyu.dialog = Some(QingYuDialog::Export { password, code: Some(c.into()), error: None, checking: false, fresh: true });
                    }
                    _ => return,
                }
                cx.notify();
            });
        }).detach();
    }

    /// 复制恢复密钥；60 秒后剪贴板里还是它就清掉
    #[cfg(not(target_family = "wasm"))]
    fn copy_qy_recovery(&mut self, code: SharedString, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()));
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(60)).await;
            cx.update(|cx| {
                if cx.read_from_clipboard().and_then(|i| i.text()).is_some_and(|t| t == code.as_ref()) {
                    cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
                }
            });
        }).detach();
        self.show_toast_kind(crate::design::ToastTone::Success, tr("已复制恢复密钥，60 秒后从剪贴板清除。", "Recovery key copied. It will be cleared from the clipboard in 60 seconds."), cx);
    }

    /// 存成文本文件：恢复密钥、它属于哪个仓库、导出日期，不含其他凭据
    #[cfg(not(any(target_family = "wasm", mobile)))]
    fn save_qy_recovery(&mut self, code: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let v = QingYu::view(cx);
        let vault = match (v.active, &v.profile, &v.bucket) {
            (Some(SyncBackend::S3), _, Some((bucket, endpoint))) => format!("{} {bucket} · {endpoint}", tr("自定义 S3：", "Custom S3:")),
            (_, Some(p), _) => format!("{} {}", tr("轻羽账号：", "QingYu account:"), p.email),
            _ => String::new(),
        };
        let (y, m, d) = crate::design::calendar::today();
        let date = format!("{y}-{m:02}-{d:02}");
        let body = format!("{}\n\n{code}\n\n{vault}\n{} {date}\n\n{}\n",
            tr("轻羽数据仓库恢复密钥", "QingYu vault recovery key"), tr("导出日期：", "Exported:"),
            tr("有这串字符就能解开你的全部笔记。请离线保存，不要发给任何人。", "Anyone with this key can read all your notes. Keep it offline and share it with no one."));
        let name = format!("{}-{date}.txt", tr("轻羽恢复密钥", "QingYu Recovery Key"));
        let picked = crate::devtools::take_pick().and_then(|p| p.into_iter().next());
        let docs = dirs::document_dir().unwrap_or_default();
        let prompt = picked.is_none().then(|| cx.prompt_for_new_path(&docs, Some(&name)));
        cx.spawn_in(window, async move |this, cx| {
            let into = match prompt { Some(p) => p.await.ok().and_then(Result::ok).flatten(), None => picked };
            let Some(into) = into else { return };
            let result = std::fs::write(&into, body);
            let _ = this.update(cx, |w, cx| match result {
                Ok(()) => w.show_toast_kind(crate::design::ToastTone::Success, tr("恢复密钥已保存。", "Recovery key saved."), cx),
                Err(e) => w.show_toast_kind(crate::design::ToastTone::Error, &e.to_string(), cx),
            });
        }).detach();
    }

    #[cfg(not(target_family = "wasm"))]
    fn open_qy_change_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let make = |label: &'static str, cx: &mut Context<Self>| cx.new(|cx| {
            let mut f = qy_text(TextField::password(label, cx));
            f.size = 14.;
            f
        });
        let old = (!QingYu::view(cx).recovered).then(|| make(tr("当前的数据仓库密钥", "Current vault key"), cx));
        let new = make(tr("新的数据仓库密钥", "New vault key"), cx);
        let confirm = make(tr("再输一次新密钥", "Confirm new key"), cx);
        for input in old.iter().chain([&new, &confirm]) {
            cx.subscribe_in(input, window, |w, _, ev: &TextFieldEvent, window, cx| match ev {
                TextFieldEvent::Submit => w.submit_qy_change_key(cx),
                TextFieldEvent::Cancel => { w.qy_flow_back(window, cx); }
                _ => {}
            }).detach();
        }
        window.focus(&old.as_ref().unwrap_or(&new).focus_handle(cx), cx);
        self.qingyu.dialog = Some(QingYuDialog::ChangeKey { old, new, confirm, error: None });
        cx.notify();
    }

    #[cfg(not(target_family = "wasm"))]
    fn submit_qy_change_key(&mut self, cx: &mut Context<Self>) {
        if QingYu::view(cx).busy { return; }
        let Some(QingYuDialog::ChangeKey { old, new, confirm, error }) = &mut self.qingyu.dialog else { return };
        let old = old.as_ref().map(|f| f.read(cx).text.clone());
        let n = new.read(cx).text.clone();
        let problem = if old.as_ref().is_some_and(|o| o.trim().is_empty()) {
            Some(tr("请输入当前的数据仓库密钥。", "Enter your current vault key."))
        } else if n.trim().is_empty() {
            Some(tr("数据仓库密钥不能为空。", "Vault key cannot be empty."))
        } else if confirm.read(cx).text != n {
            Some(tr("两次输入的密码不一致。", "The passwords do not match."))
        } else { None };
        if let Some(p) = problem {
            *error = Some(p.into());
            cx.notify();
            return;
        }
        self.qingyu.dialog = None;
        QingYu::change_key(old, n, cx);
        cx.notify();
    }

    #[cfg(not(target_family = "wasm"))]
    fn open_qy_redeem(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let code = cx.new(|cx| {
            let mut f = qy_text(TextField::new(tr("输入激活码", "Activation code"), cx));
            f.size = 14.;
            f
        });
        cx.subscribe_in(&code, window, |w, _, ev: &TextFieldEvent, window, cx| match ev {
            TextFieldEvent::Submit => w.submit_qy_redeem(cx),
            TextFieldEvent::Cancel => { w.qy_flow_back(window, cx); }
            _ => {}
        })
        .detach();
        let h = code.focus_handle(cx);
        window.focus(&h, cx);
        self.qingyu.dialog = Some(QingYuDialog::Redeem { code, error: None });
        cx.notify();
    }

    #[cfg(not(target_family = "wasm"))]
    fn submit_qy_redeem(&mut self, cx: &mut Context<Self>) {
        let Some(QingYuDialog::Redeem { code, error }) = &mut self.qingyu.dialog else {
            return;
        };
        let c = code.read(cx).text.trim().to_string();
        if c.is_empty() {
            *error = Some(tr("请输入激活码。", "Enter an activation code.").into());
            cx.notify();
            return;
        }
        self.qingyu.dialog = None;
        QingYu::redeem(c, cx);
        cx.notify();
    }

    #[cfg(target_family = "wasm")]
    fn open_qy_server_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let code = cx.new(|cx| qy_text(TextField::password(tr("输入轻羽设备码", "Enter a QingYu device code"), cx)));
        cx.subscribe_in(&code, window, |w, _, ev: &TextFieldEvent, _, cx| match ev {
            TextFieldEvent::Submit => w.submit_qy_server_code(cx),
            TextFieldEvent::Cancel => { w.qingyu.dialog = None; cx.notify(); }
            _ => {}
        }).detach();
        window.focus(&code.focus_handle(cx), cx);
        self.qingyu.dialog = Some(QingYuDialog::ServerDeviceCode(code));
        cx.notify();
    }

    #[cfg(target_family = "wasm")]
    fn submit_qy_server_code(&mut self, cx: &mut Context<Self>) {
        if QingYu::view(cx).busy { return }
        let Some(QingYuDialog::ServerDeviceCode(code)) = &self.qingyu.dialog else { return };
        let code = code.read(cx).text.trim().to_owned();
        if code.is_empty() { return }
        self.qingyu.dialog = None;
        QingYu::link_device(code, cx);
        cx.notify();
    }

    pub(crate) fn render_qingyu(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dlg = self.qingyu.dialog.as_ref()?;
        match dlg {
            #[cfg(mobile)]
            QingYuDialog::AccountActions => Some(self.qy_account_actions(window, cx)),
            // 移动端这几步在设置页/欢迎页里走，不弹窗
            #[cfg(mobile)]
            QingYuDialog::Account(_) | QingYuDialog::Login { .. } | QingYuDialog::Unlock { .. } => None,
            #[cfg(not(any(target_family = "wasm", mobile)))]
            QingYuDialog::Account(form) => Some(
                scrim()
                    .child(
                        Dialog::new("qy-account-dialog")
                            .w(px(440.))
                            .closable(cx.listener(|w, _, _, cx| w.close_qy_account(cx)))
                            .child(self.render_qy_account(form, window, cx))
                            .child(super::flow::terms()),
                    )
                    .into_any_element(),
            ),
            #[cfg(target_family = "wasm")]
            QingYuDialog::ServerDeviceCode(code) => Some(scrim().child(Dialog::new("qy-server-code-dialog")
                .title(tr("使用轻羽设备码", "Use a QingYu device code"))
                .closable(cx.listener(|w, _, _, cx| { w.qingyu.dialog = None; cx.notify(); }))
                .child(Field::new("qy-device-code-field").focused(code.read(cx).is_focused(window)).child(div().flex_1().min_w_0().child(code.clone())))
                .footer(div().flex().justify_end().child(Button::primary("qy-device-code-ok")
                    .label(tr("连接设备", "Link device")).disabled(code.read(cx).text.trim().is_empty())
                    .on_click(cx.listener(|w, _, _, cx| w.submit_qy_server_code(cx)))))).into_any_element()),
            #[cfg(target_family = "wasm")]
            QingYuDialog::BindServer => Some(scrim().child(Dialog::new("qy-bind-server-dialog")
                .title(tr("绑定服务器笔记库", "Bind server library"))
                .description(tr("绑定后，服务器的 Markdown 笔记和图片将与当前轻羽云仓库双向同步。", "Binding enables two-way sync of Markdown notes and images with this QingYu vault."))
                .closable(cx.listener(|w, _, _, cx| { w.qingyu.dialog = None; cx.notify(); }))
                .footer(div().flex().justify_end().gap(px(8.))
                    .child(Button::outline("qy-bind-server-cancel").label(tr("取消", "Cancel"))
                        .on_click(cx.listener(|w, _, _, cx| { w.qingyu.dialog = None; cx.notify(); })))
                    .child(Button::primary("qy-bind-server-ok").label(tr("绑定", "Bind")).disabled(QingYu::view(cx).busy)
                        .on_click(cx.listener(|w, _, _, cx| { w.qingyu.dialog = None; QingYu::bind_server_library(cx); cx.notify(); }))))).into_any_element()),
            #[cfg(not(mobile))]
            QingYuDialog::Login { email, password, error } => Some(
                scrim()
                    .child(
                        Dialog::new("qy-login-dialog")
                            .w(px(420.))
                            .title(tr("登录轻羽账号", "Sign in to QingYu"))
                            .description(tr(
                                "使用轻羽注册邮箱和密码登录。",
                                "Sign in with your QingYu email and password.",
                            ))
                            .closable(cx.listener(|w, _, _, cx| {
                                w.qingyu.dialog = None;
                                cx.notify();
                            }))
                            .child(
                                crate::design::FieldGroup::new().nested()
                                    .child(field("qy-email-field", tr("注册邮箱", "Email"), email, window, cx))
                                    .child(field("qy-pass-field", tr("登录密码", "Password"), password, window, cx))
                                    .children(error.clone().map(Notice::new)),
                            )
                            .footer(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        div().flex().items_center().gap(px(4.))
                                            .when(!cfg!(target_family = "wasm"), |d| {
                                                #[cfg(not(target_family = "wasm"))]
                                                {
                                                    d.child(Button::ghost("qy-login-register").sized(ButtonSize::Sm)
                                                        .label(tr("注册账号", "Create account"))
                                                        .on_click(cx.listener(|w, _, window, cx| w.open_qy_account(false, window, cx))))
                                                    .child(Button::ghost("qy-login-reset").sized(ButtonSize::Sm)
                                                        .label(tr("找回密码", "Reset password"))
                                                        .on_click(cx.listener(|w, _, window, cx| w.open_qy_account(true, window, cx))))
                                                }
                                                #[cfg(target_family = "wasm")]
                                                { d }
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .justify_end()
                                            .gap(px(8.))
                                            .child(
                                                Button::outline("qy-login-cancel")
                                                    .label(tr("取消", "Cancel"))
                                                    .on_click(cx.listener(|w, _, _, cx| {
                                                        w.qingyu.dialog = None;
                                                        cx.notify();
                                                    })),
                                            )
                                            .child(
                                                Button::primary("qy-login-ok")
                                                    .label(tr("登录", "Sign in"))
                                                    .on_click(cx.listener(|w, _, _, cx| w.submit_qy_login(cx))),
                                            ),
                                    ),
                            ),
                    )
                    .into_any_element(),
            ),
            #[cfg(not(mobile))]
            QingYuDialog::Unlock { password, confirm, recovery, is_new, submitting, error, .. } => Some(
                scrim()
                    .child(
                        Dialog::new("qy-unlock-dialog")
                            .w(px(420.))
                            .title(if *is_new {
                                tr("设置数据仓库密钥", "Set Vault Key")
                            } else if recovery.is_some() {
                                tr("使用恢复密钥", "Use Recovery Key")
                            } else {
                                tr("解锁数据仓库密钥", "Unlock Vault Key")
                            })
                            .description(if *is_new {
                                tr(
                                    "用于端到端加密云端笔记（PBKDF2 + AES-256-GCM）。设好后会给你一份恢复密钥，忘了密钥时用它找回。",
                                    "Used to end-to-end encrypt your cloud vault. You’ll get a recovery key to use if you forget it.",
                                )
                            } else if recovery.is_some() {
                                tr("输入导出过的恢复密钥（QY1 开头）。解锁后可以设置新的数据仓库密钥。", "Enter the recovery key you exported (it starts with QY1). You can set a new vault key afterward.")
                            } else if QingYu::view(cx).active == Some(SyncBackend::S3) {
                                tr("输入这个 S3 仓库的加密密钥。", "Enter the encryption key for this S3 vault.")
                            } else {
                                tr(
                                    "输入在轻羽 App 中设置的数据仓库密钥以解密并同步同一份笔记库。",
                                    "Enter the vault password set in QingYu to decrypt and sync the same vault.",
                                )
                            })
                            .when(!*submitting, |d| d.closable(cx.listener(|w, _, _, cx| {
                                w.qingyu.dialog = None;
                                cx.notify();
                            })))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(10.))
                                    .when_some(recovery.as_ref(), |d, f| d.child(Field::new("qy-recovery-field").focused(f.read(cx).is_focused(window)).relative()
                                        .children(crate::devtools::anchor_probe("qy-recovery-field")).child(div().flex_1().min_w_0().font_family(crate::editor_theme::mono_font()).child(f.clone()))))
                                    .when(recovery.is_none(), |d| d.child(Field::new("qy-key-field").focused(password.read(cx).is_focused(window)).relative()
                                        .children(crate::devtools::anchor_probe("qy-key-field")).child(div().flex_1().min_w_0().child(password.clone()))))
                                    .when_some(confirm.as_ref(), |d, f| d.child(Field::new("qy-confirm-field").focused(f.read(cx).is_focused(window)).relative()
                                        .children(crate::devtools::anchor_probe("qy-confirm-field")).child(div().flex_1().min_w_0().child(f.clone()))))
                                    .children(error.clone().map(qy_unlock_error)),
                            )
                            .footer(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .when(!*is_new && !cfg!(target_family = "wasm"), |d| {
                                        #[cfg(not(target_family = "wasm"))]
                                        { d.child(Button::ghost("qy-use-recovery").sized(ButtonSize::Sm)
                                            .label(if recovery.is_some() { tr("改用数据仓库密钥", "Use Vault Key") } else { tr("使用恢复密钥", "Use Recovery Key") })
                                            .disabled(*submitting)
                                            .on_click(cx.listener(|w, _, window, cx| w.toggle_qy_recovery(window, cx)))) }
                                        #[cfg(target_family = "wasm")]
                                        { d }
                                    })
                                    .child(div().flex_1())
                                    .child(
                                        Button::outline("qy-unlock-cancel")
                                            .label(tr("取消", "Cancel"))
                                            .disabled(*submitting)
                                            .on_click(cx.listener(|w, _, _, cx| {
                                                w.qingyu.dialog = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(self.qy_unlock_button(*is_new, *submitting, cx)),
                            ),
                    )
                    .into_any_element(),
            ),
            #[cfg(not(target_family = "wasm"))]
            QingYuDialog::Redeem { code, error } => {
                let w = (f32::from(window.viewport_size().width) - 32.).clamp(240., 420.);
                Some(
                scrim()
                    .pb(window.insets().ime.bottom)
                    .child(
                        Dialog::new("qy-redeem-dialog")
                            .w(px(w))
                            .title(tr("兑换轻羽激活码", "Redeem Activation Code"))
                            .description(tr(
                                "输入轻羽套餐激活码以增加云存储空间与有效期。",
                                "Enter a QingYu activation code to add storage quota and duration.",
                            ))
                            .closable(cx.listener(|w, _, _, cx| {
                                w.qingyu.dialog = None;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(10.))
                                    .child(Field::new("qy-code-field").focused(code.read(cx).is_focused(window)).child(div().flex_1().min_w_0().child(code.clone())))
                                    .children(error.clone().map(Notice::new)),
                            )
                            .footer(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap(px(8.))
                                    .child(
                                        Button::outline("qy-redeem-cancel")
                                            .label(tr("取消", "Cancel"))
                                            .on_click(cx.listener(|w, _, _, cx| {
                                                w.qingyu.dialog = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::primary("qy-redeem-ok")
                                            .label(tr("兑换", "Redeem"))
                                            .on_click(cx.listener(|w, _, _, cx| w.submit_qy_redeem(cx))),
                                    ),
                            ),
                    )
                    .into_any_element(),
            ) },
            #[cfg(not(target_family = "wasm"))]
            QingYuDialog::DeviceLink { .. } => {
                fn qr_side(modules: usize, m: f32) -> Pixels { px((modules as f32 + 4.) * m + 2.) }
                fn qr(text: &str, m: f32) -> Div {
                    let rows = fdl_core::remote::qingyu::qr(text);
                    let n = rows.len() as f32;
                    div().flex_none().p(px(2. * m)).bg(gpui::white()).rounded(px(6.)).border_1().border_color(crate::design::alpha(color::foreground(), 0.1)).size(qr_side(rows.len(), m))
                        .child(div().size(px(n * m)).flex().flex_col().children(rows.into_iter().map(|r| div().h(px(m)).flex().children(r.into_iter().map(|on| div().size(px(m)).when(on, |d| d.bg(gpui::black())))))))
                }
                const MODULE: f32 = 4.;
                // The fixed-length base64url code determines the space the QR will need.
                static MODULES: std::sync::LazyLock<usize> = std::sync::LazyLock::new(|| {
                    let sample = fdl_core::app_url::Target::QingYuLink { code: "a".repeat(43) }.to_url();
                    fdl_core::remote::qingyu::qr(&sample).len()
                });
                let view = QingYu::view(cx);
                let code = view.device_link.as_ref().and_then(|result| result.as_ref().ok()).filter(|_| view.profile.is_some());
                let error = view.device_link.as_ref().and_then(|result| result.as_ref().err()).map(|failure| failure.message);
                let loading = view.busy && view.device_link.is_none();
                let remaining = code.map_or(0, |code| {
                    let left = code.deadline.saturating_duration_since(Instant::now());
                    left.as_secs() + u64::from(left.subsec_nanos() > 0)
                });
                let side = qr_side(*MODULES, MODULE);
                let picture = code.map(|code| qr(&code.url, MODULE).size(side).flex().items_center().justify_center()
                    .opacity(if remaining == 0 { 0.25 } else { 1. }));
                Some(scrim().child(Dialog::new("qy-device-link")
                    .title(tr("添加设备", "Add Device"))
                    .description(tr("在手机上打开轻羽，点「扫码登录」。", "Open QingYu on your phone and tap Scan to sign in."))
                    .closable(cx.listener(|w, _, _, cx| { w.qingyu.dialog = None; cx.notify(); }))
                    .child(div().flex().flex_col().items_center().gap(px(8.)).children(picture)
                        .when(loading, |d| d.child(div().size(side).rounded(px(6.)).bg(color::muted())
                            .flex().flex_col().items_center().justify_center().gap(px(8.))
                            .text_center().text_color(color::muted_foreground())
                            .child(Spinner::new(16.).id("qy-link-busy")).child(tr("正在生成…", "Generating…"))))
                        .when(remaining > 0, |d| d.child(div().text_color(color::muted_foreground())
                            .child(crate::localized_format!("{} 后过期", "Expires in {}", format!("{:02}:{:02}", remaining / 60, remaining % 60)))))
                        .children(error.map(Notice::new))
                        .child(div().pt(px(4.)).text_center().text_color(color::muted_foreground())
                            .child(tr("登录后，还要在手机上输入一次数据仓库密钥。", "After signing in, enter your vault password on the phone once.")))))
                    .into_any_element())
            }
            #[cfg(not(target_family = "wasm"))]
            QingYuDialog::Switch(backend) => {
                let backend = *backend;
                let w = (f32::from(window.viewport_size().width) - 32.).clamp(240., 420.);
                let (title, ok) = match backend {
                    SyncBackend::QingYu => (tr("改为同步到轻羽云？", "Sync to QingYu Cloud instead?"), tr("改为同步到轻羽云", "Sync to QingYu Cloud")),
                    SyncBackend::S3 => (tr("改为同步到自定义 S3？", "Sync to custom S3 instead?"), tr("改为同步到 S3", "Sync to S3")),
                };
                let desc = match backend {
                    SyncBackend::QingYu => tr("自定义 S3 的同步会停止，配置保留。本机笔记不会被删除。", "Syncing with custom S3 stops; its settings are kept. No notes on this device are deleted."),
                    SyncBackend::S3 => tr("轻羽云的同步会停止，账号保持登录。本机笔记不会被删除。", "Syncing with QingYu Cloud stops; you stay signed in. No notes on this device are deleted."),
                };
                Some(scrim().child(Dialog::new("qy-switch-dialog").w(px(w)).title(title).description(desc)
                    .closable(cx.listener(|w, _, _, cx| { w.qingyu.dialog = None; cx.notify(); }))
                    .footer(div().flex().justify_end().gap(px(8.))
                        .child(Button::outline("qy-switch-cancel").label(tr("取消", "Cancel"))
                            .on_click(cx.listener(|w, _, _, cx| { w.qingyu.dialog = None; cx.notify(); })))
                        .child(Button::primary("qy-switch-ok").label(ok).relative().children(crate::devtools::anchor_probe("qy-switch-ok"))
                            .on_click(cx.listener(move |w, _, _, cx| { w.qingyu.dialog = None; QingYu::activate(backend, cx); cx.notify(); })))))
                    .into_any_element())
            }
            #[cfg(not(target_family = "wasm"))]
            QingYuDialog::ConfirmSyncOff => {
                let w = (f32::from(window.viewport_size().width) - 32.).clamp(240., 420.);
                Some(scrim().child(Dialog::new("qy-sync-off-dialog").w(px(w))
                    .title(tr("关闭云同步？", "Turn off cloud sync?"))
                    .description(tr(
                        "本机笔记会原样保留，已登录的账号、数据仓库密钥和同步配置也会保留；重新开启后可继续同步。",
                        "Local notes stay on this device. Your signed-in account, vault key, and sync settings are kept so turning it back on picks up where you left off.",
                    ))
                    .closable(cx.listener(|w, _, _, cx| { w.qingyu.dialog = None; cx.notify(); }))
                    .footer(div().flex().justify_end().gap(px(8.))
                        .child(Button::outline("qy-sync-off-cancel").label(tr("取消", "Cancel"))
                            .on_click(cx.listener(|w, _, _, cx| { w.qingyu.dialog = None; cx.notify(); })))
                        .child(Button::primary("qy-sync-off-ok").label(tr("关闭云同步", "Turn off"))
                            .on_click(cx.listener(|w, _, _, cx| { w.qingyu.dialog = None; QingYu::set_sync_enabled(false, cx); cx.notify(); })))))
                    .into_any_element())
            }
            #[cfg(not(target_family = "wasm"))]
            QingYuDialog::Export { password, code, error, checking, fresh } => {
                let w = (f32::from(window.viewport_size().width) - 32.).clamp(240., 480.);
                let close = || cx.listener(|w, _, _, cx| { w.qingyu.dialog = None; cx.notify(); });
                let dialog = Dialog::new("qy-export-dialog").w(px(w))
                    .title(if *fresh { tr("保存你的恢复密钥", "Save Your Recovery Key") } else { tr("恢复密钥", "Recovery Key") })
                    .closable(close());
                let dialog = match code {
                    None => dialog
                        .description(tr("先输入当前的数据仓库密钥，确认是你本人。", "Enter your current vault key to confirm it’s you."))
                        .child(div().flex().flex_col().gap(px(10.))
                            .child(Field::new("qy-export-field").focused(password.read(cx).is_focused(window)).relative()
                                .children(crate::devtools::anchor_probe("qy-export-field")).child(div().flex_1().min_w_0().child(password.clone())))
                            .children(error.clone().map(Notice::new)))
                        .footer(div().flex().justify_end().gap(px(8.))
                            .child(Button::outline("qy-export-cancel").label(tr("取消", "Cancel")).on_click(close()))
                            .child(Button::primary("qy-export-ok").label(if *checking { tr("正在核对…", "Checking…") } else { tr("继续", "Continue") })
                                .disabled(*checking).relative().children(crate::devtools::anchor_probe("qy-export-ok"))
                                .on_click(cx.listener(|w, _, _, cx| w.submit_qy_export(cx))))),
                    Some(code) => {
                        let groups: Vec<&str> = code.split('-').collect();
                        let half = groups.len().div_ceil(2);
                        let line = |part: &[&str]| div().child(part.join("-"));
                        let copy_code = code.clone();
                        #[cfg(not(mobile))]
                        let save_code = code.clone();
                        dialog
                            .description(tr("忘了数据仓库密钥时，用它在新设备上解锁，或者设置新的密钥。", "If you forget your vault key, use this to unlock on a new device or to set a new key."))
                            .child(div().flex().flex_col().gap(px(10.))
                                .child(div().id("qy-recovery-code").w_full().px(px(12.)).py(px(10.)).rounded(px(geo().field_r)).bg(color::muted())
                                    .font_family(crate::editor_theme::mono_font()).text_size(px(15.)).line_height(px(22.)).text_color(color::foreground())
                                    .child(line(&groups[..half])).child(line(&groups[half..])))
                                .child(div().text_size(px(geo().text - 1.)).line_height(px(geo().text + 5.)).text_color(color::destructive())
                                    .child(crate::ui::ui_para(tr("有这串字符就能解开你的全部笔记。请离线保存，不要发给任何人。丢了无法找回。",
                                        "Anyone with this key can read all your notes. Keep it offline and share it with no one. It can’t be recovered if lost.")))))
                            .footer(div().flex().items_center().gap(px(8.))
                                .child(Button::outline("qy-recovery-copy").label(tr("复制", "Copy"))
                                    .on_click(cx.listener(move |w, _, _, cx| w.copy_qy_recovery(copy_code.clone(), cx))))
                                .when(!cfg!(mobile), |d| {
                                    #[cfg(not(mobile))]
                                    { d.child(Button::outline("qy-recovery-save").label(tr("存为文件…", "Save as File…"))
                                        .on_click(cx.listener(move |w, _, window, cx| w.save_qy_recovery(save_code.clone(), window, cx)))) }
                                    #[cfg(mobile)]
                                    { d }
                                })
                                .child(div().flex_1())
                                .child(Button::primary("qy-recovery-done").label(if *fresh { tr("我已保存", "I’ve Saved It") } else { tr("完成", "Done") })
                                    .relative().children(crate::devtools::anchor_probe("qy-recovery-done"))
                                    .on_click(close())))
                    }
                };
                Some(scrim().pb(window.insets().ime.bottom).child(dialog).into_any_element())
            }
            #[cfg(not(target_family = "wasm"))]
            QingYuDialog::ChangeKey { old, new, confirm, error } => {
                let w = (f32::from(window.viewport_size().width) - 32.).clamp(240., 420.);
                let field = |id: &'static str, f: &Entity<TextField>| Field::new(id).focused(f.read(cx).is_focused(window)).relative()
                    .children(crate::devtools::anchor_probe(id)).child(div().flex_1().min_w_0().child(f.clone()));
                Some(scrim().pb(window.insets().ime.bottom).child(Dialog::new("qy-change-key-dialog").w(px(w))
                    .title(if old.is_some() { tr("修改数据仓库密钥", "Change Vault Key") } else { tr("设置新的数据仓库密钥", "Set a New Vault Key") })
                    .description(tr("笔记不用重新加密，已解锁的设备照常同步；新设备和轻羽 App 要用新的密钥。",
                        "Your notes aren’t re-encrypted and unlocked devices keep syncing. New devices and the QingYu app need the new key."))
                    .closable(cx.listener(|w, _, _, cx| { w.qingyu.dialog = None; cx.notify(); }))
                    .child(div().flex().flex_col().gap(px(10.))
                        .when_some(old.as_ref(), |d, f| d.child(field("qy-change-old", f)))
                        .child(field("qy-change-new", new))
                        .child(field("qy-change-confirm", confirm))
                        .children(error.clone().map(Notice::new)))
                    .footer(div().flex().justify_end().gap(px(8.))
                        .child(Button::outline("qy-change-cancel").label(tr("取消", "Cancel"))
                            .on_click(cx.listener(|w, _, _, cx| { w.qingyu.dialog = None; cx.notify(); })))
                        .child(Button::primary("qy-change-ok").label(tr("修改", "Change")).relative().children(crate::devtools::anchor_probe("qy-change-ok"))
                            .on_click(cx.listener(|w, _, _, cx| w.submit_qy_change_key(cx))))))
                    .into_any_element())
            }
            #[cfg(mobile)]
            QingYuDialog::S3(_) | QingYuDialog::Scan(_) => None,
        }
    }
}
