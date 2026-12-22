//! Local conflict bars on the open document: where a save merged with a change made outside
//! (`Store::save_editor_since`), load the conflict records, refresh bars across tabs and windows,
//! and apply the user's pick back to disk.

use crate::app::Workspace;
use crate::editor::conflict_bar::{Keep, bars};
use fdl_core::conflict_record::{self, Conflict, Pick};
use gpui::*;
use std::path::PathBuf;

impl Workspace {
    /// Bring the open document's conflict bars up to date when another document opens.
    pub(crate) fn sync_conflicts(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.clone() else { self.conflicts_for = None; return };
        let Some(id) = self.current.clone() else { return };
        let now = Some((id.clone(), 0));
        if self.conflicts_for == now { return }
        self.conflicts_for = now;
        let records = self.conflict_records(&id);
        ed.update(cx, |e, cx| e.set_cloud_bars(bars(&records), cx));
    }

    fn conflict_records(&self, id: &str) -> Vec<(PathBuf, Conflict)> {
        let key = self.store.top_of(id);
        let rel = key.as_ref().zip(self.store.file_path(id)).and_then(|(key, file)| {
            let dir = self.store.top_keys_dirs().into_iter().find(|(k, _)| k == key).map(|(_, d)| d)?;
            file.strip_prefix(&dir).ok().map(|r| r.to_string_lossy().replace('\\', "/"))
        });
        match (&key, &rel) {
            (Some(key), Some(rel)) => conflict_record::load(&fdl_core::app_dirs::local_data_dir(), key, rel),
            _ => vec![],
        }
    }

    /// Every page showing `id` takes its bars afresh: this tab, the tabs and panes behind, and other windows.
    pub(crate) fn refresh_conflict_bars(&mut self, id: &str, cx: &mut Context<Self>) {
        self.conflicts_for = None;
        self.sync_conflicts(cx);
        let records = self.conflict_records(id);
        let mut parked = self.parked_editors(id);
        for peer in Self::other_workspaces(cx) {
            parked.extend(peer.read(cx).parked_editors(id));
            if peer.read(cx).current.as_deref().is_some_and(|c| self.store.same_file(c, id)) {
                peer.update(cx, |w, cx| { w.conflicts_for = None; w.sync_conflicts(cx) });
            }
        }
        for ed in parked { ed.update(cx, |e, cx| e.set_cloud_bars(bars(&records), cx)) }
    }

    /// A pick on a bar: flush edits first, apply the pick to the file, and remove the record.
    pub(crate) fn resolve_conflict(&mut self, record: PathBuf, keep: Keep, cx: &mut Context<Self>) {
        if !self.flush(cx) { self.confirm = Some(crate::app::Confirm::SaveFailed); cx.notify(); return }
        if self.resolve_local_conflict(&record, keep, cx) {
            if let Some(id) = self.current.clone() { self.refresh_conflict_bars(&id, cx) }
            cx.notify();
            return;
        }
        self.conflicts_for = None;
        cx.notify();
    }

    fn resolve_local_conflict(&mut self, record: &std::path::Path, keep: Keep, cx: &mut Context<Self>) -> bool {
        if !record.starts_with(fdl_core::app_dirs::local_data_dir().join("roots")) { return false }
        let Some(key) = record.ancestors().nth(3).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()) else { return false };
        let Some(dir) = self.store.top_keys_dirs().into_iter().find(|(k, _)| *k == key).map(|(_, d)| d) else { return false };
        let Ok(c) = std::fs::read(record).map_err(anyhow::Error::from).and_then(|b| Ok(serde_json::from_slice::<Conflict>(&b)?)) else { return false };
        let pick = match keep { Keep::Mine => Pick::Mine, Keep::Theirs => Pick::Theirs, Keep::Both => Pick::Both };
        if let Err(e) = conflict_record::apply_to_dir(&dir, &c, pick) {
            crate::logging::write(&format!("conflict: writing {e}"));
            self.show_toast_kind(crate::ui::ToastKind::Error, &e, cx);
            return true;
        }
        let _ = conflict_record::resolve(record);
        true
    }
}
