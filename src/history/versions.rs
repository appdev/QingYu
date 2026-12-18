//! The open page's 版本历史 as its own state: the drawer's list, the version shown in the page's
//! place and the one being named; the cloud's versions read beside the ones kept here and what one
//! did undone. Each tab holds one (`TabState`). What only the window does (saving what's typed first,
//! writing a version back, opening a copy) stays the window's (app/versions.rs), which calls in here
//! with the page's editor and the library.
#![allow(dead_code)]
use super::{HistoryView, Preview, VersionRename};
use crate::editor::view::Editor;
use crate::editor_ui::ToastKind;
use crate::input::{TextField, TextFieldEvent};
use crate::shared_store::SharedStore;
use fdl_core::changes::Change;
use fdl_core::editor::core::Core;
use fdl_core::model::BlockId;
use gpui::*;
use std::collections::HashMap;

/// Placeholder for upstream cloud version reads (unused in QingYu).
pub(crate) struct CloudReads;
impl Global for CloudReads {}

fn toast(window: AnyWindowHandle, kind: ToastKind, msg: &str, cx: &mut App) {
    crate::design::toast::show(window, crate::design::Toast::new(kind, msg.to_string()), cx);
}

/// A page's 版本历史: none open, or its list and what the page shows of it.
#[derive(Default)]
pub(crate) struct Versions {
    pub(crate) view: Option<HistoryView>,
    /// The version in the page's place; what the editor held before.
    pub(crate) preview: Option<Preview>,
    pub(crate) rename: Option<VersionRename>,
}

impl Versions {
    /// The drawer over `id`'s versions, the newest shown. `false`: there are none.
    pub(crate) fn open(&mut self, id: &str, store: &SharedStore, ed: Option<&Entity<Editor>>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let versions = store.versions(id);
        let mut delta = HashMap::new();
        for (i, v) in versions.iter().enumerate() {
            let Some(older) = versions.get(i + 1) else { continue };
            if let Ok(lines) = store.version_diff(id, &v.name, Some(&older.name)) {
                delta.insert(v.name.clone(), fdl_core::diff::counts(&lines));
            }
        }
        let first = versions.first().map(|v| v.name.clone());
        self.view = Some(HistoryView {
            id: id.to_string(),
            versions,
            selected: None,
            marks: true,
            named_only: false,
            delta,
            error: None,
            list_scroll: ScrollHandle::new(),
            cloud: vec![],
            cloud_from: None,
        });
        mark_drawer(ed, true, cx);
        match first {
            Some(name) => { self.preview(&name, store, ed, window, cx); true }
            None => { self.preview = None; cx.notify(); false }
        }
    }

    /// Show a snapshot in the page, read-only. The first call remembers what
    /// the editor held so 返回当前 can put it back untouched.
    pub(crate) fn preview(&mut self, name: &str, store: &SharedStore, ed: Option<&Entity<Editor>>, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(h) = self.view.as_ref() else { return };
        let id = h.id.clone();
        let marks_on = h.marks;
        let Some(index) = h.versions.iter().position(|v| v.name == name) else { return };
        let previous = h.versions.get(index + 1).map(|v| v.name.clone());
        let doc = match store.version_document(&id, name) {
            Ok(d) => d,
            Err(e) => return self.set_error(e.to_string(), cx),
        };
        // Marks must come from *this* parse: block ids are minted per parse,
        // so a separately parsed copy would tint nothing.
        let marks: HashMap<BlockId, Change> = match previous.filter(|_| marks_on) {
            Some(prev) => store.version_document(&id, &prev).ok()
                .map(|older| fdl_core::changes::block_changes(&older, &doc))
                .unwrap_or_default().into_iter().collect(),
            None => HashMap::new(),
        };
        if self.preview.is_none() && let Some(ed) = ed {
            let e = ed.read(cx);
            self.preview = Some(Preview { core: e.core.clone(), reading: e.read_only, name: name.to_string() });
        }
        if let Some(ed) = ed {
            ed.update(cx, |e, cx| {
                if e.table_file { e.reset_tables(); }
                e.receive_document(&Core::new(doc), cx);
                e.set_read_only(true, cx);
                e.set_preview(true, cx);
                e.diff_marks = (!marks.is_empty()).then_some(marks);
                // A much older version is often shorter: start at its top
                // instead of leaving the view past the end.
                e.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) });
                cx.notify();
            });
        }
        if let Some(p) = self.preview.as_mut() { p.name = name.to_string() }
        if let Some(h) = self.view.as_mut() {
            h.selected = Some(name.to_string());
            h.error = None;
        }
        cx.notify();
    }

    /// Back to the live document: the exact editor state from before.
    pub(crate) fn exit_preview(&mut self, ed: Option<&Entity<Editor>>, cx: &mut Context<Self>) {
        let Some(p) = self.preview.take() else { return };
        if let Some(ed) = ed {
            ed.update(cx, |e, cx| {
                if e.table_file { e.reset_tables(); }
                e.receive_document(&p.core, cx);
                e.diff_marks = None;
                e.set_preview(false, cx);
                e.set_read_only(p.reading || e.locked, cx);
                cx.notify();
            });
        }
        if let Some(h) = self.view.as_mut() { h.selected = None }
        cx.notify();
    }

    pub(crate) fn close(&mut self, ed: Option<&Entity<Editor>>, cx: &mut Context<Self>) {
        self.exit_preview(ed, cx);
        self.view = None;
        self.rename = None;
        mark_drawer(ed, false, cx);
        cx.notify();
    }

    /// Flip 显示改动 without reloading the page: only the tints change.
    pub(crate) fn toggle_marks(&mut self, store: &SharedStore, ed: Option<&Entity<Editor>>, cx: &mut Context<Self>) {
        let Some(h) = self.view.as_mut() else { return };
        h.marks = !h.marks;
        let on = h.marks;
        let Some(name) = h.selected.clone() else { return };
        let (id, versions) = (h.id.clone(), h.versions.clone());
        let previous = versions.iter().position(|v| v.name == name).and_then(|i| versions.get(i + 1).map(|v| v.name.clone()));
        // The snapshot on screen is the one the ids must match, so compare
        // against the editor's own document rather than a fresh parse.
        let shown = ed.map(|ed| ed.read(cx).core.doc.clone());
        let marks: HashMap<BlockId, Change> = match (previous.filter(|_| on), shown) {
            (Some(prev), Some(shown)) => store.version_document(&id, &prev).ok()
                .map(|older| fdl_core::changes::block_changes(&older, &shown))
                .unwrap_or_default().into_iter().collect(),
            _ => HashMap::new(),
        };
        if let Some(ed) = ed {
            ed.update(cx, |e, cx| {
                e.diff_marks = (!marks.is_empty()).then_some(marks);
                cx.notify();
            });
        }
        cx.notify();
    }

    pub(crate) fn set_named(&mut self, named: bool, cx: &mut Context<Self>) {
        if let Some(h) = self.view.as_mut() && h.named_only != named { h.named_only = named; cx.notify(); }
    }

    /// 保存当前版本 (what's typed saved first, by the window): bypasses the interval; identical text still adds nothing.
    pub(crate) fn save_now(&mut self, store: &SharedStore, ed: Option<&Entity<Editor>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(h) = self.view.as_ref() else { return };
        let to = window.window_handle();
        match store.save_version_now(&h.id) {
            Ok(true) => toast(to, ToastKind::Success, crate::l10n::tr("已保存当前版本", "Saved a version"), cx),
            // Identical text never adds a snapshot; say so rather than let the
            // click look broken.
            Ok(false) => toast(to, ToastKind::Info, crate::l10n::tr("与最新版本相同", "Same as the newest version"), cx),
            Err(e) => return self.set_error(e.to_string(), cx),
        }
        self.refresh(store, ed, window, cx);
    }

    pub(crate) fn delete_selected(&mut self, store: &SharedStore, ed: Option<&Entity<Editor>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, name)) = self.selected() else { return };
        if let Err(e) = store.delete_version(&id, &name) { return self.set_error(e.to_string(), cx) }
        self.refresh(store, ed, window, cx);
    }

    /// The page's id and the version picked in the drawer.
    pub(crate) fn selected(&self) -> Option<(String, String)> {
        self.view.as_ref().and_then(|h| h.selected.clone().map(|n| (h.id.clone(), n)))
    }

    /// Re-read the list, keeping the preview where it is (or on the newest).
    fn refresh(&mut self, store: &SharedStore, ed: Option<&Entity<Editor>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(h) = self.view.as_ref() else { return };
        let id = h.id.clone();
        let keep = h.selected.clone();
        let versions = store.versions(&id);
        let mut delta = HashMap::new();
        for (i, v) in versions.iter().enumerate() {
            let Some(older) = versions.get(i + 1) else { continue };
            if let Ok(lines) = store.version_diff(&id, &v.name, Some(&older.name)) {
                delta.insert(v.name.clone(), fdl_core::diff::counts(&lines));
            }
        }
        // Only follow a version if the page was already showing one: 保存当前
        // 版本 from the live document must leave the user on the live document.
        let was_previewing = self.preview.is_some();
        let target = keep
            .filter(|k| versions.iter().any(|v| &v.name == k))
            .or_else(|| was_previewing.then(|| versions.first().map(|v| v.name.clone())).flatten());
        if let Some(h) = self.view.as_mut() {
            h.versions = versions;
            h.delta = delta;
            h.error = None;
        }
        match target {
            Some(name) => self.preview(&name, store, ed, window, cx),
            None => {
                // The last version went away: the page must not stay on it.
                if was_previewing { self.exit_preview(ed, cx) }
                if let Some(h) = self.view.as_mut() { h.selected = None }
                cx.notify();
            }
        }
    }

    /// 命名版本: the row turns into an input; Enter or clicking away saves. `back`: where the keys
    /// go once it is done (the window's).
    pub(crate) fn start_rename(&mut self, name: &str, store: &SharedStore, back: FocusHandle, window: &mut Window, cx: &mut Context<Self>) {
        let Some(label) = self.view.as_ref().and_then(|h| h.versions.iter().find(|v| v.name == name)).map(|v| v.label.clone().unwrap_or_default()) else { return };
        let field = cx.new(|cx| {
            let mut f = TextField::new(crate::l10n::tr("给这个版本起个名字", "Name this version"), cx);
            f.set_text(&label, cx);
            f.select_all_text(cx);
            f
        });
        let focus = field.focus_handle(cx);
        window.focus(&focus, cx);
        let (s1, s2, b1, b2) = (store.clone(), store.clone(), back.clone(), back);
        let subs = vec![
            cx.subscribe_in(&field, window, move |v, _, ev: &TextFieldEvent, window, cx| match ev {
                TextFieldEvent::Submit => v.finish_rename(true, &s1, &b1, window, cx),
                TextFieldEvent::Cancel => v.finish_rename(false, &s1, &b1, window, cx),
                _ => {}
            }),
            cx.on_blur(&focus, window, move |v, window, cx| v.finish_rename(true, &s2, &b2, window, cx)),
        ];
        self.rename = Some(VersionRename { name: name.to_string(), field, _subs: subs });
        cx.notify();
    }

    fn finish_rename(&mut self, save: bool, store: &SharedStore, back: &FocusHandle, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.rename.take() else { return };
        let Some(h) = self.view.as_ref() else { return };
        let id = h.id.clone();
        let text = if save { r.field.read(cx).text.clone() } else { String::new() };
        let label = (!text.trim().is_empty()).then(|| text.trim().to_string());
        if store.set_version_label(&id, &r.name, label.as_deref()).is_err() {
            return self.set_error(crate::l10n::tr("重命名失败", "Could not rename").to_string(), cx);
        }
        if let Some(v) = self.view.as_mut().and_then(|h| h.versions.iter_mut().find(|v| v.name == r.name)) {
            v.label = label;
        }
        window.focus(back, cx);
        cx.notify();
    }

    pub(crate) fn set_error(&mut self, msg: String, cx: &mut Context<Self>) {
        if let Some(h) = self.view.as_mut() { h.error = Some(msg) }
        cx.notify();
    }
}

/// Tell the editor whether Esc belongs to the drawer.
fn mark_drawer(ed: Option<&Entity<Editor>>, on: bool, cx: &mut App) {
    if let Some(ed) = ed {
        ed.update(cx, |e, cx| {
            e.history_drawer = on;
            cx.notify();
        });
    }
}

