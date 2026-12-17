//! 锁定 in the window (the library's side is `store::Locked`): 锁定 / 解锁 in the 「…」 menus of a
//! page, a folder and a top-level folder; the open page read-only while locked, with a lock by
//! its title that unlocks it in one click; and 已锁定, with a way to unlock, for a change it
//! refuses (editing, renaming, moving, deleting, adding to a locked folder). A page locked
//! through its folder says so and unlocks the folder.

use crate::app::Workspace;
use crate::design::{MenuItem, Toast};
use crate::settings::tr;
use crate::store::{Locked, LockedBy};
use crate::ui::{TipExt, ToastKind};
use gpui::*;

/// What a refused change says, in the interface's language: the library's `Locked`, or `None`
/// for any other error.
pub(crate) fn message(e: &anyhow::Error) -> Option<String> {
    let l = e.chain().find_map(|e| e.downcast_ref::<Locked>())?;
    Some(match l.by {
        LockedBy::Own => crate::localized_format!("「{}」已锁定，解锁后才能修改", "“{}” is locked. Unlock it to make changes.", l.title),
        LockedBy::Folder(_) | LockedBy::Top => crate::localized_format!("「{}」所在的文件夹「{}」已锁定，解锁后才能修改", "“{}” is in the locked folder “{}”. Unlock the folder to make changes.", l.title, l.folder),
    })
}

impl Workspace {
    /// 锁定 of `id` (a page, a folder, a top-level folder's row), by what.
    pub(crate) fn lock_of(&self, id: &str) -> Option<LockedBy> { self.store.lock_of(id) }

    /// The open page is locked, itself or by a folder it is in.
    pub(crate) fn current_locked(&self) -> bool { self.current.as_deref().is_some_and(|id| self.lock_of(id).is_some()) }

    /// What unlocks `id`: itself, the folder holding it, or its top-level folder's row.
    fn unlocks(&self, id: &str, by: &LockedBy) -> String {
        match by {
            LockedBy::Own => id.to_string(),
            LockedBy::Folder(f) => f.clone(),
            LockedBy::Top => self.store.top_of(id).map(|k| crate::shared_store::top_row(&k)).unwrap_or_else(|| id.to_string()),
        }
    }

    /// A 「…」 menu's row: 锁定, or 解锁. One locked through its folder shows 解锁 greyed, saying why.
    pub(crate) fn lock_row(&self, key: &'static str, id: &str, cx: &Context<Self>) -> MenuItem {
        let by = self.lock_of(id);
        let row = MenuItem::new(key).icon(if by.is_some() { "lock-open" } else { "lock" }).label(crate::settings::label(if by.is_some() { tr("解锁", "Unlock") } else { tr("锁定", "Lock") }));
        match by {
            Some(LockedBy::Own) | None => { let (id, on) = (id.to_string(), by.is_none()); row.on_click(cx.listener(move |w, _, window, cx| w.set_locked(&id, on, window, cx))) }
            Some(_) => row.disabled(true).description(tr("随所在的文件夹锁定", "Locked with its folder")),
        }
    }

    /// 锁定 / 解锁 `id`. The open page's edits are written first: what is locked is what is on disk.
    pub(crate) fn set_locked(&mut self, id: &str, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.row_menu = None;
        self.doc_menu = false;
        self.doc_sub = None;
        self.phone.drop_held();
        let later = id.to_string();
        if on && self.current.is_some() && !self.save_before(cx, move |w, window, cx| w.set_locked(&later, on, window, cx)) { return }
        match self.store.set_locked(id, on) {
            Ok(()) => {
                if let Some(e) = self.entries.edit().iter_mut().find(|e| e.id == id) { e.meta.locked = on; }
                self.follow_lock(cx);
                crate::phone::haptic(crate::phone::Haptic::Selection);
                self.show_toast(if on { tr("已锁定", "Locked") } else { tr("已解锁", "Unlocked") }, cx);
            }
            Err(e) => self.show_toast_kind(ToastKind::Error, &message(&e).unwrap_or_else(|| crate::settings::diagnostic(&e.to_string())), cx),
        }
        let _ = window;
        cx.notify();
    }

    /// The open page as its lock says: read-only while locked (its board in view mode, its table
    /// taking no edits), as its mode says once unlocked.
    pub(crate) fn follow_lock(&mut self, cx: &mut Context<Self>) {
        let locked = self.current_locked();
        let reading = self.current.as_deref().and_then(|id| self.entries.iter().find(|e| e.id == id)).is_some_and(|e| e.meta.reading || e.meta.html());
        if let Some(ed) = &self.editor && ed.read(cx).locked != locked { ed.update(cx, |e, cx| e.set_locked(locked, reading, cx)); }
    }

    /// 已锁定 for a change to `id`, with what unlocks it; true when it is locked (the change stops).
    pub(crate) fn refuse_locked(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let Some(by) = self.lock_of(id) else { return false };
        let target = self.unlocks(id, &by);
        let (desc, label) = match by {
            LockedBy::Own => (tr("解锁后才能编辑、重命名、移动或删除", "Unlock it to edit, rename, move or delete it"), tr("解锁", "Unlock")),
            _ => (tr("所在的文件夹已锁定，解锁文件夹后才能修改", "Its folder is locked. Unlock the folder to change it"), tr("解锁文件夹", "Unlock Folder")),
        };
        let ws = cx.entity().downgrade();
        self.show_toast_with(Toast::new(ToastKind::Info, tr("已锁定", "Locked")).description(desc)
            .action(label, move |window, cx| { let _ = ws.update(cx, |w, cx| w.set_locked(&target, false, window, cx)); }), cx);
        true
    }

    /// `refuse_locked` for adding to folder `parent` (`None`: the top-level folder in front).
    pub(crate) fn refuse_locked_folder(&mut self, parent: Option<&str>, cx: &mut Context<Self>) -> bool {
        let at = match parent { Some(p) => p.to_string(), None => match self.store.active_top() { Some(k) => crate::shared_store::top_row(&k), None => return false } };
        self.refuse_locked(&at, cx)
    }

    /// `refuse_locked` for deleting `id`: also a folder holding something locked of its own.
    pub(crate) fn refuse_locked_delete(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        if self.refuse_locked(id, cx) { return true }
        let inside = self.store.with(Some(id), |s| Ok(s.ensure_none_locked_in(id))).ok().and_then(|r| r.err());
        match inside {
            Some(e) => { self.show_toast_kind(ToastKind::Info, &message(&e).unwrap_or_default(), cx); true }
            None => false,
        }
    }

    /// The lock by the open page's title: there while it is locked; a click unlocks it (or tells
    /// what holds it, and unlocks that).
    pub(crate) fn render_lock_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = self.current.clone()?;
        let by = self.lock_of(&id)?;
        let own = by == LockedBy::Own;
        Some(crate::design::Button::ghost("doc-lock").sized(crate::design::ButtonSize::Xs).icon("lock")
            .tip(if own { tr("已锁定，点击解锁", "Locked — click to unlock") } else { tr("随所在的文件夹锁定", "Locked with its folder") }, None)
            .on_click(cx.listener(move |w, _, window, cx| if own { w.set_locked(&id, false, window, cx) } else { w.refuse_locked(&id, cx); }))
            .into_any_element())
    }
}
