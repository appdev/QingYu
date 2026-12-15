use crate::{app::Workspace, design::{Button, Dialog, scrim}, settings::tr, tree::FolderPicker, ui::ToastKind};
use fdl_core::{remote::qingyu::share_import::{PublicShare, Source, Unavailable}, store::{ImportDecision, LocalShare}};
use gpui::*;

pub(crate) struct ImportDialog {
    service: PublicShare,
    slug: String,
    source: Source,
    local: Option<LocalShare>,
    decision: ImportDecision,
    folder: Option<String>,
    picker: Option<Entity<FolderPicker>>,
}

#[derive(Clone, Copy)]
enum Choice { Install, SaveCopy }

impl Workspace {
    pub(crate) fn begin_share_import(&mut self, slug: String, window: &Window, cx: &mut Context<Self>) {
        if self.share_import_busy || self.share_import.is_some() {
            return self.show_toast(tr("请先完成当前导入", "Finish the current import first"), cx);
        }
        #[cfg(target_os = "ios")]
        let http = crate::url_session::PublicShareHttp::new();
        #[cfg(not(target_os = "ios"))]
        let http = fdl_core::remote::UreqHttp::for_public_share();
        let Ok(service) = PublicShare::new(slug.clone(), move |request, limit| http.send_limited(request, limit)) else { return };
        self.share_import_busy = true;
        cx.spawn_in(window, async move |this, cx| {
            let (service, source) = cx.background_executor().spawn(async move {
                let source = service.source();
                (service, source)
            }).await;
            let _ = cx.update(|window, cx| this.update(cx, |w, cx| {
                w.share_import_busy = false;
                let result = source.and_then(|source| w.confirm_share_source(slug, service, source, window, cx));
                if let Err(error) = result { w.share_import_error(&error, cx); }
                cx.notify();
            }));
        }).detach();
    }

    fn confirm_share_source(&mut self, slug: String, service: PublicShare, source: Source, window: &mut Window, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let local = self.store.local_share(&slug)?;
        let mut decision = ImportDecision::for_version(local.as_ref(), source.version);
        if local.as_ref().is_some_and(|copy| self.share_copy_busy(&copy.id, cx)) { decision = ImportDecision::Edited; }
        if decision == ImportDecision::Current && let Some(copy) = local {
            if self.try_open(&copy.id, window, cx) { self.show_toast(tr("已是最新版本", "Already up to date"), cx); }
            return Ok(());
        }
        let folder = local.as_ref().and_then(|copy| self.entries.iter().find(|entry| entry.id == copy.id))
            .map(|entry| entry.meta.parent.clone().unwrap_or_else(|| crate::shared_store::top_row(&entry.top)));
        let picker = (decision == ImportDecision::New).then(|| {
            FolderPicker::new(self.store.active_top(), Self::close_share_import, window, cx)
        });
        self.share_import = Some(ImportDialog { service, slug, source, local, decision, folder, picker });
        Ok(())
    }

    fn share_copy_busy(&self, id: &str, cx: &mut Context<Self>) -> bool {
        let pending = |w: &Self| w.current.as_deref().is_some_and(|current| self.store.same_file(current, id))
            && (w.unsaved || w.tree_writes_pending());
        pending(self) || Self::other_workspaces(cx).iter().any(|peer| pending(peer.read(cx)))
    }

    fn close_share_import(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.share_import = None;
        cx.notify();
    }

    fn choose_share_import(&mut self, choice: Choice, window: &Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.share_import.take() else { return };
        let ImportDialog { service, slug, source, local, decision, folder, picker } = dialog;
        let folder = picker.and_then(|picker| picker.read(cx).target.clone()).or(folder);
        if decision == ImportDecision::New && folder.is_none() { return; }
        let detached = matches!(choice, Choice::SaveCopy);
        let local = if detached { None } else { local };
        let expected = if decision == ImportDecision::Edited && local.is_some() {
            // An autosave while the warning was open is part of the edited version
            // the user just chose to replace. Changes after this point stop the write.
            match self.store.local_share(&slug) {
                Ok(Some(current)) if local.as_ref().is_some_and(|was| was.id == current.id && was.source == current.source) => Some(current),
                _ => return self.share_import_error(&Unavailable::Changed.into(), cx),
            }
        } else { local };
        self.share_import_busy = true;
        self.show_toast(tr("正在准备导入…", "Preparing import…"), cx);
        cx.spawn_in(window, async move |this, cx| {
            let (service, downloaded) = cx.background_executor().spawn(async move {
                let result = service.download(source);
                (service, result)
            }).await;
            let saved = cx.update(|window, cx| this.update(cx, |w, cx| {
                w.share_import_busy = false;
                let result = downloaded.and_then(|download| {
                    anyhow::ensure!(!w.store.file_task_busy() && !w.tree_writes_pending(), "文档库正在处理文件，请稍后重试");
                    if !detached && (w.store.local_share(&slug)? != expected || expected.as_ref().is_some_and(|copy| w.share_copy_busy(&copy.id, cx))) {
                        return Err(Unavailable::Changed.into());
                    }
                    let result = w.store.install_share(download, folder.as_deref(), expected.as_ref(), detached)?;
                    w.entries.set(w.store.list());
                    w.sort();
                    w.store.saved(&result);
                    crate::qingyu::QingYu::saved(cx);
                    if expected.is_some() && let Ok(doc) = w.store.load(&result) { w.adopt_external(&result, doc, cx); }
                    w.try_open(&result, window, cx);
                    w.show_toast(if expected.is_some() { tr("已更新", "Updated") } else { tr("已导入", "Imported") }, cx);
                    Ok(())
                });
                if let Err(error) = &result { w.share_import_error(error, cx); }
                cx.notify();
                result.is_ok()
            })).ok().and_then(Result::ok).unwrap_or(false);
            if saved {
                cx.background_executor().spawn(async move { let _ = service.count_import(); }).detach();
            }
        }).detach();
        cx.notify();
    }

    fn share_import_error(&mut self, error: &anyhow::Error, cx: &mut Context<Self>) {
        let detail = match error.downcast_ref::<Unavailable>() {
            Some(Unavailable::Missing) => tr("分享已撤销或链接已失效。", "The share was revoked or the link has expired.").into(),
            Some(Unavailable::Disabled) => tr("作者已关闭导入。", "The author disabled imports.").into(),
            Some(Unavailable::Incomplete) => tr("作者还在上传分享附件，请稍后重试。", "The author is still uploading attachments. Try again later.").into(),
            Some(Unavailable::Changed) => tr("分享或本地笔记已变化，请重新打开分享链接。", "The share or local note changed. Open the share link again.").into(),
            Some(Unavailable::RateLimited) => tr("操作频繁，请稍后重试。", "Too many requests. Try again later.").into(),
            None => crate::settings::diagnostic(&error.to_string()),
        };
        self.show_toast_with(crate::design::Toast::new(ToastKind::Error, tr("无法导入分享", "Could not import the share")).description(detail), cx);
    }

    pub(crate) fn render_share_import(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.share_import.as_ref()?;
        let source = &dialog.source;
        let title = match dialog.decision {
            ImportDecision::New => tr("导入到…", "Import to…").into(),
            ImportDecision::Edited => tr("本地笔记已修改", "The local note has edits").into(),
            _ => crate::localized_format!("更新《{}》到作者的最新版本？", "Update “{}” to the author’s latest version?", source.title),
        };
        let author = if source.author.trim().is_empty() { tr("未署名", "No byline").into() }
            else { crate::localized_format!("作者 {}", "By {}", source.author) };
        let description = crate::localized_format!("来自轻羽分享站 · {}\n{} · 更新于 {} · {} 个附件",
            "From QingYu Share · {}\n{} · Updated {} · {} attachments",
            source.title, author, source.updated_at, source.file_count());
        let workspace = cx.entity().downgrade();
        let cancel = Button::outline("import-cancel").label(tr("取消", "Cancel"));
        let cancel = if dialog.picker.is_none() { cancel.autofocus() } else { cancel };
        let mut footer = div().flex().flex_wrap().justify_end().gap(px(8.))
            .child(cancel.on_click(cx.listener(|w, _, window, cx| w.close_share_import(window, cx))));
        let card = if dialog.picker.is_some() {
            Dialog::new("import-share").w(px(480.))
                .closable(cx.listener(|w, _, window, cx| w.close_share_import(window, cx)))
        } else { Dialog::alert("import-share") };
        let mut card = card.title(title).description(description)
            .keys(&self.dialog_focus, move |window, cx| { let _ = workspace.update(cx, |w, cx| w.close_share_import(window, cx)); }, None::<fn(&mut Window, &mut App)>);
        if let Some(picker) = &dialog.picker {
            crate::design::focus::autofocus(&picker.read(cx).focus_handle(cx));
            let height = (f32::from(window.viewport_size().height) - 220.).clamp(140., 460.);
            card = card.child(self.render_folder_picker(picker, &[], None, true, height, cx));
        } else if dialog.decision == ImportDecision::Edited {
            card = card.child(crate::ui::ui_para(tr("覆盖前的内容会保存在版本历史里。", "Your edits will be kept in version history.")));
            footer = footer.child(Button::outline("import-copy").label(tr("另存为一份", "Save a separate copy"))
                .on_click(cx.listener(|w, _, window, cx| w.choose_share_import(Choice::SaveCopy, window, cx))));
        }
        let action = match dialog.decision {
            ImportDecision::New => Button::primary("import-confirm").label(tr("确认导入", "Import")).disabled(!dialog.picker.as_ref().is_some_and(|picker| picker.read(cx).target.is_some())),
            ImportDecision::Edited => Button::destructive("import-confirm").label(tr("用作者的新版覆盖", "Replace with the author’s version")),
            _ => Button::primary("import-confirm").label(tr("确认更新", "Update")),
        };
        let footer = footer.child(action.on_click(cx.listener(|w, _, window, cx| w.choose_share_import(Choice::Install, window, cx))));
        Some(deferred(scrim().child(card.footer(footer))).with_priority(4).into_any_element())
    }
}
