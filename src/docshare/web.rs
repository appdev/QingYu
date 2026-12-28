use super::{copy, share_divider, share_hint, share_secondary};
use crate::{app::Workspace, design::{Button, ButtonSize, Dialog, Field, Spinner, Switch, color, scrim, shadow}, input::{TextField, TextFieldEvent}, qingyu::{QingYu, queue_share_update, share_request}, l10n::tr, settings::Page, shared_store::SharedStore};
use fdl_core::{model::Document, remote::qingyu::share::{self, Action, RemoteIssue, SavedNote, ShareFailure, State}, store::WebShare};
use futures::{FutureExt, StreamExt};
use gpui::{prelude::FluentBuilder, *};
use std::{collections::BTreeMap, path::{Path, PathBuf}, sync::{Arc, mpsc::{Receiver, TryRecvError}}, time::Duration};

enum Confirm { Publish { importable: bool, author: Entity<TextField> }, Revoke }

#[derive(Default)]
pub(super) struct WebPanel {
    account: Option<String>,
    cached: Option<WebShare>,
    loaded: Option<State>,
    busy: bool,
    publishing: bool,
    uploading: Option<share::Revision>,
    request: Option<Arc<()>>,
    confirm: Option<Confirm>,
    error: Option<String>,
}

fn account(cx: &App) -> Option<&str> {
    QingYu::view(cx).profile.as_ref().map(|p| p.id.as_str()).filter(|id| !id.is_empty())
}

fn share_source(store: &SharedStore, id: &str) -> String {
    if let Some(ws) = store.web_share(id) && !ws.source.is_empty() { return ws.source; }
    let library = store.share_library_id(id).unwrap_or_default();
    share::source_id(&format!("{library}\0{id}"))
}

fn should_clear_cached_web_share(cached: Option<&WebShare>, account: &str, source: &str, state: &State) -> bool {
    state.active.is_none() && !state.pending
        && cached.is_some_and(|ws| ws.account == account && ws.source == source)
}

fn cached_images(doc: &Document, root: &Path) -> BTreeMap<String, PathBuf> {
    share::remote_images(doc).into_iter().filter_map(|(url, _)| {
        let path = crate::editor::image::cached_remote_in(root, &url)?;
        Some((url, path))
    }).collect()
}

fn images_to_prepare(note: &SavedNote, enabled: bool) -> Vec<(String, PathBuf)> {
    if !enabled { return Vec::new() }
    share::remote_images(&note.doc).into_iter().filter(|(url, _)| !note.remote.contains_key(url)).map(|(url, _)| {
        let path = crate::editor::image::remote_cache_path(&note.root, &url);
        (url, path)
    }).collect()
}

fn saved_note(store: &SharedStore, id: &str, doc: &Document) -> Option<SavedNote> {
    let base = store.file_path(id).or_else(|| store.local_path(id)).and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    let root = store.top_of(id).and_then(|k| store.top_path(&k)).or_else(|| base.clone())?;
    let remote = cached_images(doc, &root);
    Some(SavedNote { doc: doc.clone(), base: base.unwrap_or_else(|| root.clone()), root, theme: crate::themes::share_theme(), remote })
}

pub(crate) fn queue_web_share_update(store: &SharedStore, id: &str, doc: &Document, cx: &App) {
    let Some(account) = account(cx) else { return };
    if let Some(ws) = store.web_share(id) && ws.account != account { return; }
    let Some(note) = saved_note(store, id, doc) else { return };
    queue_share_update(account.into(), share_source(store, id), note, cx);
}

async fn receive(reply: Receiver<anyhow::Result<State>>, cx: &mut AsyncApp, mut waiting: impl FnMut(&mut AsyncApp)) -> anyhow::Result<State> {
    loop {
        match reply.try_recv() {
            Ok(value) => return value,
            Err(TryRecvError::Disconnected) => return Err(ShareFailure::Unavailable.into()),
            Err(TryRecvError::Empty) => {
                waiting(cx);
                cx.background_executor().timer(Duration::from_millis(60)).await;
            }
        }
    }
}

#[derive(Clone)]
struct ShareRequest { account: String, source: String, id: String, focus: FocusHandle, token: Arc<()> }

enum ShareNotice { Images(Vec<(String, RemoteIssue)>), Failure(ShareFailure) }

impl ShareNotice {
    fn pending_images(issues: Vec<(String, RemoteIssue)>) -> Option<Self> {
        (!issues.is_empty()).then_some(Self::Images(issues))
    }
}

pub(crate) struct WebShareDialog { request: ShareRequest, action: Action, notice: ShareNotice }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice { Dismiss, Proceed, Retry, Login, Refresh }

enum ImageDecision { Cancel, Publish(Action), Retry(Action, Vec<(String, PathBuf)>) }

fn decide_images(mut action: Action, issues: Vec<(String, RemoteIssue)>, choice: Choice, enabled: bool) -> ImageDecision {
    let Action::Publish { note, accepted_remote, .. } = &mut action else { return ImageDecision::Cancel };
    match choice {
        Choice::Proceed => {
            accepted_remote.extend(issues.into_iter().map(|(url, _)| url));
            ImageDecision::Publish(action)
        }
        Choice::Retry if enabled => {
            let downloads: Vec<_> = issues.into_iter().filter(|(_, issue)| *issue == RemoteIssue::DownloadFailed).map(|(url, _)| {
                let path = crate::editor::image::remote_cache_path(&note.root, &url);
                (url, path)
            }).collect();
            ImageDecision::Retry(action, downloads)
        }
        _ => ImageDecision::Cancel,
    }
}

fn image_reason(issues: &[(String, RemoteIssue)]) -> String {
    let count = issues.len();
    let kind = issues.first().map(|(_, issue)| *issue).filter(|kind| issues.iter().all(|(_, issue)| issue == kind));
    match kind {
        Some(RemoteIssue::DownloadFailed) => crate::localized_format!("有 {} 张网络图片下载失败。", "Could not download {} remote images.", count),
        Some(RemoteIssue::UnsupportedFormat) => crate::localized_format!("有 {} 张图片的格式不支持。", "The formats of {} images are unsupported.", count),
        Some(RemoteIssue::Limit) => crate::localized_format!("附件数量或大小超出限制，有 {} 张图片无法上传。", "{} images exceed the attachment count or size limit.", count),
        None => crate::localized_format!("有 {} 张网络图片无法上传。", "{} remote images cannot be uploaded.", count),
    }
}

fn failure_copy(failure: ShareFailure) -> (&'static str, &'static str, &'static str, Option<Choice>) {
    use ShareFailure::*;
    match failure {
        TooManyAttachments => (tr("附件数量超出限制", "Too many attachments"),
            tr("每篇分享最多包含 20 个附件。", "A share can contain up to 20 attachments."),
            tr("删减一些图片或文件后重新发布。", "Remove some images or files, then publish again."), None),
        AttachmentTooLarge => (tr("附件过大", "Attachment too large"),
            tr("有附件超过 10 MB。", "An attachment exceeds 10 MB."),
            tr("压缩或替换后重新发布。", "Compress or replace the attachment, then publish again."), None),
        QuotaFull => (tr("分享空间已满", "Share storage is full"),
            tr("所有分享的附件合计已达上限。", "Your shared attachments have reached the account limit."),
            tr("撤销不再需要的分享后重新发布。", "Revoke shares you no longer need, then publish again."), None),
        MissingAttachment => (tr("找不到附件", "Attachment unavailable"),
            tr("笔记里有附件已被移动或删除。", "An attachment in this note was moved or deleted."),
            tr("重新插入或删除它后再发布。", "Reinsert or remove the attachment, then publish again."), None),
        Network => (tr("发布未完成", "Publishing incomplete"),
            tr("网络连接中断。", "The network connection was interrupted."),
            tr("检查网络后重新发布，已上传的附件不会重复上传。", "Check your connection and publish again. Uploaded attachments will be reused."), Some(Choice::Retry)),
        Unavailable => (tr("发布未完成", "Publishing incomplete"),
            tr("分享服务暂时不可用。", "The sharing service is temporarily unavailable."),
            tr("请稍后重新发布。", "Try publishing again later."), Some(Choice::Retry)),
        AuthExpired => (tr("需要重新登录", "Sign in again"),
            tr("登录已过期。", "Your session has expired."),
            tr("重新登录轻羽账号后再发布。", "Sign in to QingYu again before publishing."), Some(Choice::Login)),
        Conflict => (tr("分享已更新", "Share updated"),
            tr("这条分享已在其他地方更新。", "This share was updated elsewhere."),
            tr("刷新分享状态后再试。", "Refresh the share status and try again."), Some(Choice::Refresh)),
        Other => (tr("发布失败", "Publishing failed"),
            tr("发布时出现问题。", "A problem occurred while publishing."),
            tr("请稍后重试。", "Try again later."), None),
    }
}

fn status_error(error: &anyhow::Error) -> String {
    match share::failure(error) {
        ShareFailure::AuthExpired => tr("登录已过期，请重新登录轻羽账号。", "Your session expired. Sign in to QingYu again.").into(),
        ShareFailure::Network => tr("网络请求未确认。请刷新状态后重试。", "The request outcome is unknown. Refresh before retrying.").into(),
        ShareFailure::Unavailable => tr("分享服务暂时不可用。", "The sharing service is temporarily unavailable.").into(),
        _ => {
            let raw = error.downcast_ref::<fdl_core::remote::qingyu::api::ApiError>().map_or_else(|| error.to_string(), |e| e.message.clone());
            crate::l10n::diagnostic(&raw)
        }
    }
}

impl Workspace {
    fn ask_web_publish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.share_panel else { return };
        let default = QingYu::view(cx).profile.as_ref().map(|p| p.share_author().to_owned()).unwrap_or_default();
        let author = cx.new(|cx| {
            let mut field = TextField::new(tr("留空则不署名", "Leave blank for no byline"), cx);
            field.max_len = Some(80);
            field.set_text(&default, cx);
            field
        });
        cx.subscribe_in(&author, window, |w, _, event: &TextFieldEvent, _, cx| match event {
            TextFieldEvent::Changed => cx.notify(),
            TextFieldEvent::Cancel => w.cancel_web_confirmation(cx),
            _ => {}
        }).detach();
        panel.web.confirm = Some(Confirm::Publish { importable: true, author });
        cx.notify();
    }

    fn sync_web_share_meta(&mut self, id: &str, value: Option<WebShare>, cx: &mut Context<Self>) {
        if self.store.set_web_share(id, value.clone()).unwrap_or(false) {
            QingYu::saved(cx);
        }
        if let Some(p) = &mut self.share_panel && p.id == id {
            p.web.cached = value;
        }
    }

    pub(super) fn inspect_web_share(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(p) = &self.share_panel
            && let Some(ws) = &p.web.cached
            && account(cx) != Some(ws.account.as_str()) {
            return;
        }
        self.request_web_share(Action::Inspect, window, cx);
    }

    fn web_request_panel(&mut self, request: &ShareRequest) -> Option<&mut WebPanel> {
        self.share_panel.as_mut().filter(|p| p.focus == request.focus && p.web.is_request(&request.token)).map(|p| &mut p.web)
    }

    fn request_web_share(&mut self, action: Action, window: &Window, cx: &mut Context<Self>) {
        let Some(account) = account(cx).map(str::to_owned) else { return };
        let Some(p) = &mut self.share_panel else { return };
        let inspect = matches!(action, Action::Inspect);
        let revoke = matches!(action, Action::Revoke(_));
        let publishing = matches!(action, Action::Publish { .. } | Action::Resume);
        let account_ok = p.web.account.as_ref() == Some(&account)
            || (revoke && p.web.cached.as_ref().is_some_and(|ws| ws.account == account));
        if p.web.busy && !(revoke && p.web.uploading.is_some()) || !inspect && !account_ok { return; }
        let request = ShareRequest { account: account.clone(), source: share_source(&self.store, &p.id), id: p.id.clone(), focus: p.focus.clone(), token: Arc::new(()) };
        let cached = p.web.cached.clone();
        p.web = WebPanel { account: Some(account), cached, loaded: p.web.loaded.take(), busy: true, publishing, request: Some(request.token.clone()), ..Default::default() };
        if let Action::Publish { note, .. } = &action {
            let downloads = images_to_prepare(note, crate::prefs::prefs().remote_images);
            self.prepare_web_share(request, action, downloads, window, cx);
        } else {
            self.dispatch_web_share(request, action, window, cx);
        }
        cx.notify();
    }

    fn prepare_web_share(&mut self, request: ShareRequest, mut action: Action, missing: Vec<(String, PathBuf)>, window: &Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            if !missing.is_empty() {
                let app: AsyncApp = (**cx).clone();
                let downloads = futures::stream::iter(missing).map(|(url, path)| {
                    app.update(|cx| crate::editor::image::download_once(url, path, cx))
                }).buffer_unordered(crate::editor::image::MAX_DOWNLOADS).collect::<Vec<_>>().fuse();
                let deadline = cx.background_executor().timer(Duration::from_secs(30)).fuse();
                futures::pin_mut!(downloads, deadline);
                futures::select_biased! { _ = deadline => (), _ = downloads => () }
            }
            let Action::Publish { note, .. } = &mut action else { return };
            let note = Arc::make_mut(note);
            note.remote = cached_images(&note.doc, &note.root);
            let (action, issues) = cx.background_executor().spawn(async move {
                let Action::Publish { note, .. } = &action else { unreachable!() };
                let issues = share::check_remote(note);
                (action, issues)
            }).await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |w, cx| {
                    if let Some(notice) = ShareNotice::pending_images(issues) {
                        w.web_share_dialogs.push_back(WebShareDialog { request, action, notice });
                        cx.notify();
                    } else {
                        w.dispatch_web_share(request, action, window, cx);
                    }
                });
            });
        }).detach();
    }

    fn dispatch_web_share(&mut self, request: ShareRequest, action: Action, window: &Window, cx: &mut Context<Self>) {
        let inspect = matches!(action, Action::Inspect);
        let revoke = matches!(action, Action::Revoke(_));
        let publishing = matches!(action, Action::Publish { .. } | Action::Resume);
        if let Some(panel) = self.web_request_panel(&request) {
            panel.busy = true;
            panel.publishing = publishing;
            panel.error = None;
        }
        let (reply, control) = share_request(request.account.clone(), request.source.clone(), action.clone(), cx);
        cx.spawn_in(window, async move |this, cx| {
            let mut uploading = None;
            let result = receive(reply, cx, |cx| {
                if !publishing && !inspect { return; }
                let Some(revision) = control.uploading() else { return; };
                if uploading.as_ref() == Some(&revision) { return; }
                uploading = Some(revision.clone());
                let _ = this.update(cx, |w, cx| {
                    if let Some(panel) = w.web_request_panel(&request) {
                        panel.uploading = Some(revision);
                        cx.notify();
                    }
                });
            }).await;
            if let Err(error) = &result
                && publishing && let Some(issues) = error.downcast_ref::<share::RemoteConfirmation>() {
                let issues = issues.0.clone();
                let _ = this.update(cx, |w, cx| {
                    w.web_share_dialogs.push_back(WebShareDialog { request, action, notice: ShareNotice::Images(issues) });
                    cx.notify();
                });
                return;
            }
            if result.as_ref().is_err_and(share::upload_revoked) {
                let _ = this.update(cx, |w, cx| {
                    w.sync_web_share_meta(&request.id, None, cx);
                    if let Some(panel) = w.web_request_panel(&request) {
                        panel.loaded = Some(State::default());
                        panel.busy = false;
                        panel.uploading = None;
                        panel.confirm = None;
                        cx.notify();
                    }
                });
                return;
            }
            let (state, failure, status_error) = match result {
                Ok(state) => (Some(state), None, None),
                Err(error) => {
                    let state = if inspect || share::auth_error(&error) { None } else {
                        let reply = cx.update(|_, cx| share_request(request.account.clone(), request.source.clone(), Action::Inspect, cx)).ok();
                        if let Some((reply, _)) = reply { receive(reply, cx, |_| {}).await.ok() } else { None }
                    };
                    let confirmed = revoke && state.as_ref().is_some_and(|s| s.active.is_none() && !s.pending);
                    (state, (!confirmed && publishing).then(|| share::failure(&error)),
                        (!confirmed && !publishing).then(|| status_error(&error)))
                }
            };
            let _ = this.update(cx, |w, cx| {
                if revoke && status_error.is_none() {
                    w.sync_web_share_meta(&request.id, None, cx);
                } else if let Some(s) = &state {
                    if let Some(record) = &s.active {
                        w.sync_web_share_meta(&request.id, Some(WebShare {
                            slug: record.slug.clone(), url: record.url.clone(),
                            source: record.source_id().to_owned(), account: request.account.clone(),
                        }), cx);
                    } else if should_clear_cached_web_share(w.store.web_share(&request.id).as_ref(), &request.account, &request.source, s) {
                        w.sync_web_share_meta(&request.id, None, cx);
                    }
                }
                if let Some(p) = &w.share_panel && p.focus == request.focus && !p.web.is_request(&request.token) { return }
                if let Some(panel) = w.web_request_panel(&request) {
                    panel.loaded = state.or(panel.loaded.take());
                    panel.error = status_error;
                    panel.busy = false;
                    panel.uploading = None;
                    cx.notify();
                } else if revoke {
                    w.show_toast(status_error.as_deref().unwrap_or_else(|| tr("网页分享已撤销", "Public link revoked")), cx);
                } else if publishing && failure.is_none() {
                    w.show_toast(tr("网页分享已发布", "Public link published"), cx);
                }
                if let Some(reason) = failure.filter(|_| publishing) {
                    w.web_share_dialogs.push_back(WebShareDialog { request, action, notice: ShareNotice::Failure(reason) });
                    cx.notify();
                }
            });
        }).detach();
        cx.notify();
    }

    fn confirm_web_share(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.web_share_dialogs.is_empty() || !self.panel_confirmation_open(cx) { return; }
        let Some(p) = &self.share_panel else { return };
        let action = match &p.web.confirm {
            Some(Confirm::Revoke) => { let Some(previous) = p.web.revoke_revision() else { return }; Action::Revoke(previous) }
            Some(Confirm::Publish { importable, author }) => {
                let Some(editor) = &self.editor else { return };
                let Some(note) = saved_note(&self.store, &p.id, &editor.read(cx).core.doc) else { return };
                Action::Publish { note: Arc::new(note), previous: None, accepted_remote: Default::default(),
                    importable: *importable, author: author.read(cx).text.trim().to_owned(), retry: false }
            }
            None => return,
        };
        self.request_web_share(action, window, cx);
    }

    pub(crate) fn web_share_confirmation_open(&self, cx: &App) -> bool {
        !self.web_share_dialogs.is_empty() || self.panel_confirmation_open(cx)
    }

    fn panel_confirmation_open(&self, cx: &App) -> bool {
        self.share_open() && self.share_panel.as_ref().is_some_and(|p| {
            let signed = account(cx);
            let same_account = p.web.account.as_deref().is_some_and(|id| Some(id) == signed)
                || p.web.cached.as_ref().is_some_and(|ws| Some(ws.account.as_str()) == signed);
            p.tab == super::Tab::Web && same_account && match &p.web.confirm {
                Some(Confirm::Revoke) => p.web.revoke_revision().is_some(),
                Some(Confirm::Publish { .. }) => !p.web.busy && p.web.loaded.is_some(),
                None => false,
            }
        })
    }

    fn cancel_web_confirmation(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.share_panel { p.web.confirm = None; }
        cx.notify();
    }

    pub(super) fn render_web_confirmation(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.web_share_dialogs.is_empty() || !self.panel_confirmation_open(cx) { return None; }
        let p = self.share_panel.as_ref()?;
        let confirm = p.web.confirm.as_ref()?;
        let (title, detail, label) = match confirm {
            Confirm::Publish { .. } => (
                crate::localized_format!("公开分享「{}」？", "Share “{}” publicly?", p.title),
                tr("将公开整篇笔记和引用的附件，任何获得链接的人均可阅读。之后保存的修改会自动更新到同一网页，直至撤销分享。", "Anyone with the link can read the full note and its referenced attachments. Saved edits automatically update the same page until you revoke the link."),
                tr("确认公开发布", "Publish publicly"),
            ),
            Confirm::Revoke => (
                crate::localized_format!("撤销「{}」的网页分享？", "Revoke the public link for “{}”?", p.title),
                tr("撤销后，原链接的正文和附件都将无法访问。", "Revoking removes access to this link and its attachments."),
                tr("确认撤销", "Revoke link"),
            ),
        };
        let workspace = cx.entity().downgrade();
        let footer = div().flex().justify_end().gap(px(8.))
            .child(Button::outline("share-cancel-web").label(tr("取消", "Cancel")).autofocus()
                .on_click(cx.listener(|w, _, _, cx| w.cancel_web_confirmation(cx))))
            .child(Button::primary("share-confirm-web").label(label)
                .on_click(cx.listener(|w, _, window, cx| w.confirm_web_share(window, cx))));
        let mut dialog = Dialog::alert("web-share-confirmation").title(title).description(detail)
            .keys(&self.dialog_focus, move |_, cx| { let _ = workspace.update(cx, |w, cx| w.cancel_web_confirmation(cx)); }, None::<fn(&mut Window, &mut App)>);
        if let Confirm::Publish { importable, author } = confirm {
            let name = author.read(cx).text.trim();
            let byline = if name.is_empty() { tr("此分享将不署名。", "This share will have no byline.").into() }
                else { crate::localized_format!("将以「{}」署名。读者导入时会保留该署名。", "The byline will be “{}” and will be included in imported notes.", name) };
            dialog = dialog.child(div().flex().flex_col().gap(px(6.))
                .child(share_hint(tr("公开署名", "Public byline")))
                .child(Field::new("share-author").focused(author.read(cx).is_focused(window)).child(div().flex_1().min_w_0().child(author.clone())))
                .child(share_hint(byline))
                .child(Button::ghost("share-allow-import").w_full().justify_between()
                    .label(tr("允许他人导入", "Allow others to import")).child(Switch::new("share-web-importable", *importable))
                    .on_click(cx.listener(|w, _, _, cx| {
                        if let Some(panel) = &mut w.share_panel && let Some(Confirm::Publish { importable, .. }) = &mut panel.web.confirm { *importable = !*importable; }
                        cx.notify();
                    })))
                .child(share_hint(tr("文中的网络图片也会上传到分享页。", "Remote images in the note will also be uploaded to the public page."))));
        }
        let dialog = dialog.footer(footer);
        Some(deferred(scrim().child(dialog)).with_priority(crate::design::layer::DIALOG).into_any_element())
    }

    pub(crate) fn render_web_share_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let alert = self.web_share_dialogs.front()?;
        let (title, detail, choices) = match &alert.notice {
            ShareNotice::Images(issues) => {
                let retry = crate::prefs::prefs().remote_images && issues.iter().any(|(_, issue)| *issue == RemoteIssue::DownloadFailed);
                let remedy = if retry {
                    tr("可以重试，或继续发布，这些图片在网页上会显示为链接。也可以把图片保存到本地后重新插入笔记。",
                        "Retry or continue with links in place of those images. You can also save the images locally and reinsert them in the note.")
                } else {
                    tr("继续发布时，这些图片在网页上会显示为链接。也可以把图片保存到本地后重新插入笔记。",
                        "If you continue, these images will appear as links. You can also save them locally and reinsert them in the note.")
                };
                let mut choices = vec![(Choice::Dismiss, tr("取消", "Cancel")), (Choice::Proceed, tr("继续发布", "Continue publishing"))];
                if retry { choices.push((Choice::Retry, tr("重试", "Retry"))); }
                (tr("部分图片无法上传", "Some images cannot be uploaded"), format!("{}\n{remedy}", image_reason(issues)), choices)
            }
            ShareNotice::Failure(failure) => {
                let (title, cause, remedy, primary) = failure_copy(*failure);
                let mut choices = vec![(Choice::Dismiss, tr("知道了", "OK"))];
                if let Some(choice) = primary {
                    choices.push((choice, match choice {
                        Choice::Login => tr("去登录", "Sign in"),
                        Choice::Refresh => tr("刷新", "Refresh"),
                        _ => tr("重新发布", "Publish again"),
                    }));
                }
                (title, format!("{cause}\n{remedy}"), choices)
            }
        };
        let last = choices.len() - 1;
        let footer = div().flex().flex_wrap().justify_end().gap(px(8.)).children(choices.into_iter().enumerate().map(|(i, (choice, label))| {
            let ids = ["web-share-alert-dismiss", "web-share-alert-action", "web-share-alert-retry"];
            let token = alert.request.token.clone();
            let button = if i == last { Button::primary(ids[i]) } else { Button::outline(ids[i]) };
            button.label(label).when(i == 0, |b| b.autofocus())
                .on_click(cx.listener(move |w, _, window, cx| w.choose_web_share_dialog(&token, choice, window, cx)))
        }));
        let workspace = cx.entity().downgrade();
        let token = alert.request.token.clone();
        let dialog = Dialog::alert("web-share-result").title(title).description(detail)
            .keys(&self.dialog_focus, move |window, cx| {
                let _ = workspace.update(cx, |w, cx| w.choose_web_share_dialog(&token, Choice::Dismiss, window, cx));
            }, None::<fn(&mut Window, &mut App)>)
            .footer(footer);
        Some(deferred(scrim().child(dialog)).with_priority(crate::design::layer::LIFT).into_any_element())
    }

    fn choose_web_share_dialog(&mut self, token: &Arc<()>, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        if self.web_share_dialogs.front().is_none_or(|alert| !Arc::ptr_eq(token, &alert.request.token)) { return }
        let WebShareDialog { request, mut action, notice } = self.web_share_dialogs.pop_front().unwrap();
        match (choice, notice) {
            (choice, ShareNotice::Images(issues)) => {
                match decide_images(action, issues, choice, crate::prefs::prefs().remote_images) {
                    ImageDecision::Publish(action) => self.dispatch_web_share(request, action, window, cx),
                    ImageDecision::Retry(action, downloads) => self.prepare_web_share(request, action, downloads, window, cx),
                    ImageDecision::Cancel => {
                        if let Some(panel) = self.web_request_panel(&request) {
                            panel.busy = false;
                            panel.publishing = false;
                            panel.request = None;
                        }
                    }
                }
            }
            (Choice::Retry, ShareNotice::Failure(_)) => {
                if let Action::Publish { retry, .. } = &mut action { *retry = true; }
                self.dispatch_web_share(request, action, window, cx);
            }
            (Choice::Login, ShareNotice::Failure(_)) => {
                self.close_doc_share(cx);
                self.open_settings(Page::Account, cx);
            }
            (Choice::Refresh, ShareNotice::Failure(_)) => {
                if self.current.as_deref() == Some(&request.id) && account(cx) == Some(request.account.as_str()) {
                    if !self.share_open() { self.toggle_doc_share(window, cx); }
                    if let Some(panel) = &mut self.share_panel { panel.tab = super::Tab::Web; }
                    self.inspect_web_share(window, cx);
                } else {
                    self.dispatch_web_share(request, Action::Inspect, window, cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn share_web(&self, cx: &mut Context<Self>) -> Div {
        let p = self.share_panel.as_ref().unwrap();
        let web = &p.web;
        let controls = div().flex().flex_col().gap(px(8.));
        if web.busy && (web.publishing || web.uploading.is_some()) {
            return controls.child(div().flex().items_center().gap(px(8.)).child(Spinner::new(14.))
                .child(share_hint(tr("正在发布并上传附件…", "Publishing and uploading attachments…"))))
                .child(share_hint(tr("可关闭此弹窗，应用会继续在后台上传。", "You can close this panel. Uploads will continue in the app.")))
                .when(web.uploading.is_some() && web.account.as_deref() == account(cx), |d| d.child(Self::web_revoke_button(cx)))
                .child(share_secondary("share-close-upload").w_full().label(tr("关闭", "Close"))
                    .on_click(cx.listener(|w, _, _, cx| w.close_doc_share(cx))));
        }
        let refresh = || Button::ghost("share-refresh").w_full().px(px(2.)).justify_start().label(tr("刷新分享状态", "Refresh sharing status"))
            .on_click(cx.listener(|w, _, window, cx| w.inspect_web_share(window, cx)));
        let signed = account(cx);
        if let Some(ws) = &web.cached && web.loaded.as_ref().and_then(|s| s.active.as_ref()).is_none() {
            let same_account = signed == Some(ws.account.as_str());
            let mut controls = controls
                .child(share_hint(tr("笔记保存后，网页会自动更新，分享链接保持不变。", "The public page updates automatically after the note is saved. The link stays the same.")))
                .child(Self::web_link_actions(&ws.url, cx));
            if web.busy {
                controls = controls.child(div().flex().items_center().gap(px(6.)).child(Spinner::new(12.))
                    .child(share_hint(tr("正在校验分享状态…", "Checking share status…"))));
            } else if let Some(error) = &web.error {
                controls = controls.child(share_hint(error.clone())).child(refresh());
            } else if !same_account {
                let hint = if signed.is_some() {
                    tr("此链接由其他账号发布。", "This link was published by another account.")
                } else {
                    tr("登录发布此链接的轻羽账号后可管理或撤销分享。", "Sign in to the QingYu account that published this link to manage or revoke it.")
                };
                controls = controls.child(share_hint(hint));
            }
            let can_revoke = same_account && !web.busy && QingYu::view(cx).ready;
            return controls.child(share_divider()).child(Self::web_revoke_button(cx).disabled(!can_revoke));
        }
        if !QingYu::view(cx).ready || web.busy {
            return controls.child(div().flex().items_center().gap(px(8.)).child(Spinner::new(14.))
                .child(share_hint(tr("正在读取或更新分享…", "Checking or updating sharing…"))));
        }
        let Some(account) = signed else {
            let failure = QingYu::view(cx).share_errors.get(&share_source(&self.store, &p.id)).copied();
            let hint = failure.map_or_else(
                || tr("登录轻羽账号后即可发布网页分享。", "Sign in to QingYu to publish a web link.").to_owned(),
                |reason| { let (_, cause, remedy, _) = failure_copy(reason); format!("{cause} {remedy}") },
            );
            return controls.child(share_hint(hint))
                .child(web_excerpt(&p.title, &p.excerpt))
                .child(Button::primary("share-account").sized(ButtonSize::Tool).w_full().label(tr("打开账号设置", "Open account settings"))
                    .on_click(cx.listener(|w, _, _, cx| { w.close_doc_share(cx); w.open_settings(Page::Account, cx); })));
        };
        if web.account.as_deref() != Some(account) { return controls.child(refresh()); }
        let controls = controls.when_some(web.error.clone(), |el, error| el.child(share_hint(error)));
        let Some(state) = &web.loaded else { return controls.child(refresh()); };
        let mut controls = controls.child(share_hint(if state.active.is_some() {
            tr("笔记保存后，网页会自动更新，分享链接保持不变。", "The public page updates automatically after the note is saved. The link stays the same.")
        } else {
            tr("发布后，保存的修改会自动更新到网页。", "Once published, saved edits automatically update the page.")
        }));
        if state.active.is_some() && let Some(failure) = QingYu::view(cx).share_errors.get(&share_source(&self.store, &p.id)) {
            let (_, cause, remedy, _) = failure_copy(*failure);
            controls = controls.child(share_hint(format!("{cause} {remedy}")));
        }
        if state.pending {
            controls = controls.child(share_hint(tr("有一份已确认的快照待完成。继续发布会恢复这份快照及其附件。", "A confirmed snapshot is pending. Resume to publish that snapshot and its attachments.")))
                .child(Button::primary("share-resume").sized(ButtonSize::Tool).w_full().label(tr("继续发布", "Resume publishing"))
                    .on_click(cx.listener(|w, _, window, cx| w.request_web_share(Action::Resume, window, cx))))
                .when(state.can_discard, |d| d.child(Button::ghost("share-discard").label(tr("放弃待发布快照", "Discard pending snapshot"))
                    .on_click(cx.listener(|w, _, window, cx| w.request_web_share(Action::Discard, window, cx)))));
        } else if state.active.is_none() {
            controls = controls.child(web_excerpt(&p.title, &p.excerpt))
                .child(Button::primary("share-publish").sized(ButtonSize::Tool).w_full().label(tr("发布网页…", "Publish web page…"))
                    .on_click(cx.listener(|w, _, window, cx| w.ask_web_publish(window, cx))));
        }
        if let Some(record) = &state.active {
            controls = controls.child(share_hint(crate::localized_format!("收藏 {} 次 · 导入 {} 次", "{} favorites · {} imports", record.likes, record.imports)));
            if state.complete {
                controls = controls.child(Self::web_link_actions(&record.url, cx));
            } else {
                controls = controls.child(share_hint(tr("正文已发布，部分附件尚不可用。", "The note is public. Some attachments are still unavailable.")));
            }
            controls = controls.child(share_divider()).child(Self::web_revoke_button(cx));
        }
        controls.child(refresh())
    }

    fn web_link_actions(url: &str, cx: &Context<Self>) -> Div {
        let split = url.char_indices().rev().nth(19).map_or(0, |(i, _)| i);
        let (prefix, suffix) = url.split_at(split);
        div().flex().flex_col().gap(px(8.))
            .child(share_divider())
            .child(div().flex().text_size(px(crate::design::text::XS)).text_color(color::muted_foreground())
                .child(div().min_w(px(0.)).truncate().child(prefix.to_owned()))
                .child(div().flex_none().child(suffix.to_owned())))
            .child(Button::primary("share-copy-link").sized(ButtonSize::Tool).w_full().label(tr("复制链接", "Copy link"))
                .on_click(cx.listener(|w, _, _, cx| {
                    let Some(url) = w.public_share_url(cx) else { return };
                    copy(url, cx);
                    w.show_toast(tr("链接已复制", "Link copied"), cx);
                })))
            .child(Button::ghost("share-open-link").w_full().px(px(2.)).justify_start().icon("globe").label(tr("打开网页", "Open web page"))
                .on_click(cx.listener(|w, _, _, cx| { if let Some(url) = w.public_share_url(cx) { cx.open_url(&url); } })))
    }

    fn web_revoke_button(cx: &Context<Self>) -> Button {
        Button::ghost("share-stop").w_full().px(px(2.)).justify_start().text_color(color::destructive()).label(tr("撤销分享…", "Revoke link…"))
            .on_click(cx.listener(|w, _, _, cx| { if let Some(p) = &mut w.share_panel { p.web.confirm = Some(Confirm::Revoke); } cx.notify(); }))
    }

    fn public_share_url(&self, cx: &App) -> Option<String> {
        let web = &self.share_panel.as_ref()?.web;
        if let Some(record) = web.loaded.as_ref().filter(|s| s.complete).and_then(|s| s.active.as_ref())
            && web.account.as_deref() == account(cx) {
            return Some(record.url.clone());
        }
        web.cached.as_ref().map(|ws| ws.url.clone())
    }
}

impl WebPanel {
    pub(super) fn from_cached(cached: Option<WebShare>) -> Self { Self { cached, ..Default::default() } }

    fn is_request(&self, request: &Arc<()>) -> bool {
        self.request.as_ref().is_some_and(|active| Arc::ptr_eq(active, request))
    }

    fn revoke_revision(&self) -> Option<share::Revision> {
        if self.busy { return self.uploading.clone(); }
        self.loaded.as_ref().and_then(|s| s.active.as_ref()).map(|record| record.revision())
            .or_else(|| self.cached.as_ref().map(|ws| share::Revision::for_slug(ws.slug.clone())))
    }
}

fn web_excerpt(title: &str, text: &str) -> Div {
    div().h(px(116.)).flex_none().overflow_hidden().rounded(px(crate::design::R - 2.))
        .bg(color::background()).shadow(shadow::frame()).p(px(12.))
        .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(title.to_owned()))
        .child(share_hint(text.to_owned()).mt(px(4.)))
}

#[cfg(test)]
mod tests {
    use super::{Action, Choice, ImageDecision, RemoteIssue, SavedNote, ShareNotice, decide_images, images_to_prepare};
    use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

    #[test]
    fn remote_image_confirmation_cancels_or_retries_without_sending_the_share() {
        let failed = "https://images.example/missing.png";
        let unsupported = "https://images.example/image.svg";
        let limited = "https://images.example/large.png";
        assert!(ShareNotice::pending_images(Vec::new()).is_none());
        let Some(ShareNotice::Images(issues)) = ShareNotice::pending_images(vec![
            (failed.into(), RemoteIssue::DownloadFailed),
            (unsupported.into(), RemoteIssue::UnsupportedFormat),
            (limited.into(), RemoteIssue::Limit),
        ]) else { panic!("expected confirmation before publication") };
        let root = PathBuf::from("test-library");
        let note = Arc::new(SavedNote { doc: Default::default(), base: root.clone(), root, theme: None, remote: BTreeMap::new() });
        let pending = Action::Publish { note: note.clone(), previous: None, accepted_remote: Default::default(), importable: true, author: "Pen Name".into(), retry: false };
        assert!(matches!(decide_images(pending.clone(), issues.clone(), Choice::Dismiss, true), ImageDecision::Cancel));
        let ImageDecision::Retry(Action::Publish { accepted_remote, .. }, downloads) =
            decide_images(pending.clone(), issues.clone(), Choice::Retry, true) else { panic!("expected to check the downloads again") };
        assert!(accepted_remote.is_empty());
        assert_eq!(downloads, vec![(failed.into(), crate::editor::image::remote_cache_path(&note.root, failed))]);
        let ImageDecision::Publish(Action::Publish { accepted_remote, .. }) =
            decide_images(pending, issues, Choice::Proceed, true) else { panic!("expected to dispatch the confirmed share") };
        assert_eq!(accepted_remote, [failed, unsupported, limited].map(str::to_owned).into_iter().collect());
    }

    #[test]
    fn remote_image_preparation_only_downloads_missing_images_when_enabled() {
        let cached = "https://images.example/already-cached.png";
        let missing = "https://images.example/needs-download.png";
        let root = PathBuf::from("test-library");
        let doc = fdl_core::markdown::parse_file(&format!("![cached]({cached})\n\n![missing]({missing})\n\n![again]({missing})"), "Images", None);
        let cache = BTreeMap::from([(cached.to_owned(), crate::editor::image::remote_cache_path(&root, cached))]);
        let note = SavedNote { doc, base: root.clone(), root, theme: None, remote: cache };
        assert_eq!(images_to_prepare(&note, true), vec![(missing.into(), crate::editor::image::remote_cache_path(&note.root, missing))]);
        assert!(images_to_prepare(&note, false).is_empty());
        assert!(note.remote.contains_key(cached));
    }

    #[test]
    fn stale_inspect_does_not_clear_newer_web_share_binding() {
        use super::{State, WebShare, should_clear_cached_web_share};
        let bound = WebShare { slug: "slug-new".into(), url: "https://share.qynotes.com/n/slug-new".into(), source: "src-new".into(), account: "acc-1".into() };
        let empty = State::default();
        assert!(!should_clear_cached_web_share(Some(&bound), "acc-1", "src-old", &empty), "stale source must not clear newer binding");
        assert!(!should_clear_cached_web_share(Some(&bound), "acc-2", "src-new", &empty), "other account must not clear binding");
        assert!(should_clear_cached_web_share(Some(&bound), "acc-1", "src-new", &empty), "matching account and source clears revoked binding");
        let pending = State { pending: true, ..Default::default() };
        assert!(!should_clear_cached_web_share(Some(&bound), "acc-1", "src-new", &pending), "pending snapshot keeps binding");
    }
}
