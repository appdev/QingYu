//! The top-level folders the windows share: every top-level folder's library behind one
//! handle. A call about a document goes to the top-level folder it is in; a new one goes
//! into its folder's top-level folder, else the top-level folder of the document in front (`active`),
//! else the first top-level folder. Links stay inside one (docs/design/workspaces.md, W6); a
//! page or folder moved into another is handed from one library to the other (`move_across`).

use crate::store::*;
use crate::model::Document;
use anyhow::Result;
use fdl_core::top_folders::{AddError, LOOSE_KEY, RenameError, TopFolder, TopFolders};
use std::{cell::RefCell, path::{Path, PathBuf}, rc::Rc, sync::{atomic::{AtomicBool, Ordering}, Arc, Weak}};

struct Shared {
    tops: TopFolders,
    active: Option<String>,
    /// Each top-level folder's entries and 回收站 as last listed, so a background writer's
    /// list (one top-level folder's) can stand in for that top-level folder among the others.
    entries: Vec<(String, Vec<Entry>)>,
    /// Moves with every change to `entries`.
    entries_gen: u64,
    /// The window's rows as last made (`rows`), for every window to hold the same list.
    rows: Option<(RowsKey, Weak<Vec<Entry>>)>,
    trash: Vec<(String, Vec<TrashEntry>)>,
    /// `Store::set_place_by_hand` for every top-level folder, also those opened later.
    place_by_hand: bool,
    new_first: bool,
    auto_folders: Rc<crate::page_order::FolderSorts>,
    /// The first listing is still running off the main thread (`loading`):
    /// listing here reads no document, and whether anything was listed
    /// (after a write) meanwhile.
    loading: bool,
    listed_meanwhile: bool,
    /// `begin_relist` until `end_relist`.
    relisting: bool,
}

/// What the window's rows are made from: `entries` (its `entries_gen`), all of them or only the
/// open top-level folders' (`ordered_rows`), and the top-level folders' rows (`with_top_rows`).
type RowsKey = (u64, bool, bool, Vec<(String, String, bool)>);
/// The window's rows, shared by every window on them (entries.rs).
pub type Rows = Arc<Vec<Entry>>;

#[derive(Clone)]
pub struct SharedStore(Rc<RefCell<Shared>>, Arc<AtomicBool>);
pub struct FileTaskGuard(Arc<AtomicBool>);

impl Drop for FileTaskGuard {
    fn drop(&mut self) { self.0.store(false, Ordering::Release); }
}

/// With two or more top-level folders, each shows as a row at the top of the sidebar's
/// tree, its own top level inside it; this is that row's id. Only the
/// window sees these rows: a library is handed its own top level (`None`).
const TOP_ROW: &str = "top:";
pub fn top_row(key: &str) -> String { format!("{TOP_ROW}{key}") }
/// The top-level folder whose row `id` is.
pub fn top_of_row(id: &str) -> Option<&str> { id.strip_prefix(TOP_ROW) }

/// Said when something needs a top-level folder and none is open (or can be).
pub fn no_folder() -> anyhow::Error { anyhow::anyhow!("{}", crate::l10n::tr("还没有打开任何文件夹", "No folder is open yet")) }

impl gpui::Global for SharedStore {}
impl SharedStore {
    pub fn open() -> Self { Self::with_top_folders(TopFolders::load_workspace()) }
    pub(crate) fn same_store(&self, other: &Self) -> bool { Rc::ptr_eq(&self.0, &other.0) }
    pub fn with_top_folders(tops: TopFolders) -> Self {
        let s = Self(Rc::new(RefCell::new(Shared { tops, active: None, entries: vec![], entries_gen: 0, rows: None, trash: vec![], place_by_hand: true, new_first: false, auto_folders: Default::default(), loading: false, listed_meanwhile: false, relisting: false })), Arc::new(AtomicBool::new(false)));
        if let Some(r) = s.0.borrow().tops.first() { Store::set_active_dir(&r.path); }
        s.folders_changed();
        s
    }
    /// After top-level folders came or went: whether there is a top-level folder's look to use.
    fn folders_changed(&self) { crate::prefs::set_has_folders(self.0.borrow().tops.first().is_some(), crate::prefs::Looks { read: crate::store::Store::look_at, write: crate::store::Store::save_look_at }); crate::disk_watch::look_again(); }
    pub fn file_task_busy(&self) -> bool { self.1.load(Ordering::Acquire) }
    pub fn begin_file_task(&self) -> Option<FileTaskGuard> {
        self.1.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed).is_ok().then(|| FileTaskGuard(self.1.clone()))
    }

    // ---- top-level folders

    /// The top-level folders, in sidebar order: (key, name, path, error).
    pub fn top_folders(&self) -> Vec<(String, String, PathBuf, Option<String>)> {
        self.0.borrow().tops.folders.iter().map(|r: &TopFolder| (r.key.clone(), r.name(), r.path.clone(), r.error.clone())).collect()
    }
    /// Whether `dir` may be opened as the workspace (`TopFolders::check`); nothing changes.
    pub fn check_folder(&self, dir: &Path) -> std::result::Result<PathBuf, AddError> { self.0.borrow().tops.check(dir) }
    #[allow(dead_code)]
    pub(crate) fn workspace_busy(&self) -> bool {
        let sh = self.0.borrow();
        sh.loading || sh.relisting || self.file_task_busy()
    }
    #[allow(dead_code)]
    pub(crate) fn switch_workspace(&self, dir: &Path) -> std::result::Result<(), AddError> {
        let mut sh = self.0.borrow_mut();
        let key = sh.tops.switch_workspace(dir)?;
        sh.active = Some(key);
        sh.entries.clear();
        sh.entries_gen += 1;
        sh.rows = None;
        sh.trash.clear();
        if let Some(folder) = sh.tops.first() { Store::set_active_dir(&folder.path); }
        drop(sh);
        self.folders_changed();
        Ok(())
    }
    pub fn retry_folder(&self, key: &str) { self.0.borrow_mut().tops.retry(key); crate::disk_watch::look_again(); }
    /// The workspace folder the window shows (one gone from the disk is not shown).
    pub fn shown_tops(&self) -> Vec<(String, String, PathBuf, Option<String>)> { self.top_folders().into_iter().filter(|r| r.3.is_none()).collect() }
    /// `.quiet/format.json` say: what an older release would have to read (更新日志's 回滚).
    #[allow(dead_code)]
    pub fn library_format(&self) -> u32 {
        let read = |p: &Path| fdl_core::vfs::read(p.join(fdl_core::library_paths::INTERNAL).join("format.json")).ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).and_then(|v| v.get("format")?.as_u64()).map(|f| f as u32);
        self.top_folders().iter().filter_map(|t| read(&t.2)).max().unwrap_or(fdl_core::library_paths::FORMAT)
    }
    /// Each top-level folder against the disk: one whose folder is gone (no `.quiet/format.json`
    /// any more) closes and leaves the window; one gone before that is back opens again.
    /// The keys lost and found.
    pub fn check_presence(&self, presence: &std::collections::HashMap<PathBuf, bool>) -> (Vec<String>, Vec<String>) {
        let mut sh = self.0.borrow_mut();
        let lost: Vec<String> = sh.tops.folders.iter().filter(|r| r.store.is_some() && presence.get(&r.path) == Some(&false)).map(|r| r.key.clone()).collect();
        let back: Vec<String> = sh.tops.folders.iter().filter(|r| r.store.is_none() && presence.get(&r.path) == Some(&true)).map(|r| r.key.clone()).collect();
        for k in &lost { sh.tops.lose(k, crate::l10n::tr("文件夹不在原来的位置了", "The folder is no longer where it was").to_string()); sh.entries.retain(|(e, _)| e != k); sh.entries_gen += 1; }
        for k in &back { sh.tops.retry(k); }
        let back: Vec<String> = back.into_iter().filter(|k| sh.tops.store(k).is_some()).collect();
        if !lost.is_empty() || !back.is_empty() { crate::disk_watch::look_again(); }
        (lost, back)
    }
    /// The window's rows from what was last listed, without reading the disk.
    pub fn listed_rows(&self) -> Rows { self.rows(false) }
    /// The window's rows, newest first as the windows sort them (`entries::newest_first`), made
    /// once for all windows while nothing they are made from changed: each window holds the
    /// same list, about 14 MB for 15,000 pages, and copies it only to change it.
    /// `ordered`: the open top-level folders' only, in sidebar order (`ordered_rows`).
    fn rows(&self, ordered: bool) -> Rows {
        let tops = self.top_folders().into_iter().map(|t| (t.0, t.1, t.3.is_some())).collect();
        let key = (self.0.borrow().entries_gen, ordered, self.top_rows(), tops);
        if let Some((k, made)) = &self.0.borrow().rows && *k == key && let Some(rows) = made.upgrade() { return rows }
        let mut rows = if ordered { self.ordered_rows() } else {
            let all: Vec<Entry> = self.0.borrow().entries.iter().flat_map(|(_, v)| v.iter().cloned()).collect();
            self.with_top_rows(all)
        };
        rows.sort_by(crate::entries::newest_first);
        // as each window would make them (`Workspace::sync_note_rows`), so none needs a copy of its own
        for (f, title, icon) in crate::entries::note_faces(&rows) { rows[f].title = title; rows[f].icon = icon; }
        let rows = Arc::new(rows);
        self.0.borrow_mut().rows = Some((key, Arc::downgrade(&rows)));
        rows
    }
    /// 重命名 a top-level folder: its folder on disk (2.11). Ids and the key stay.
    pub fn rename_folder_top(&self, key: &str, name: &str) -> std::result::Result<PathBuf, RenameError> {
        let mut sh = self.0.borrow_mut();
        if let Some(r) = sh.tops.folder(key) { crate::disk_watch::let_go(&r.path); }
        let r = sh.tops.rename(key, name);
        // Writing `folders.json` points `active_dir` at the first top-level folder; the one in front stays in front.
        let front = sh.active.clone().and_then(|k| sh.tops.folder(&k).filter(|r| r.store.is_some()).map(|r| r.path.clone())).or_else(|| sh.tops.first().map(|r| r.path.clone()));
        if let Some(p) = front { Store::set_active_dir(&p); }
        crate::disk_watch::look_again();
        r
    }
    pub fn can_rename_folder_top(&self, key: &str) -> bool { self.0.borrow().tops.can_rename(key) }
    pub fn folder_top_keeps_name(&self, key: &str) -> bool { self.0.borrow().tops.keeps_name(key) }
    /// Where a 快速笔记 goes: the top-level folder picked in Settings while it is open, else the first open one.
    pub fn quick_note_folder(&self) -> Option<String> { self.0.borrow().tops.quick_note_folder(&crate::prefs::prefs().quick_note_folder).map(|r| r.key.clone()) }
    pub fn top_path(&self, key: &str) -> Option<PathBuf> { self.0.borrow().tops.folder(key).map(|r| r.path.clone()) }
    /// The top-level folder `id` is in (a top-level folder's row: that top-level folder).
    pub fn top_of(&self, id: &str) -> Option<String> {
        if let Some(k) = top_of_row(id) { return Some(k.to_string()); }
        self.0.borrow_mut().tops.owner(id)
    }
    /// The top-level folder holding `path`, if one is open.
    pub fn folder_of_path(&self, path: &Path) -> Option<String> { self.0.borrow().tops.folder_of_path(path).map(|r| r.key.clone()) }

    /// The document in front is `id`: new ones without a folder go to its
    /// top-level folder, and images, 数据库 and 画板 resolve against it.
    /// True when that is another top-level folder than before (its look should take over).
    pub fn set_active(&self, id: &str) -> bool {
        let key = self.top_of(id);
        key.is_some_and(|k| self.set_active_top(&k))
    }
    /// `set_active` for top-level folder `key`; true when the top-level folder in front changed.
    pub fn set_active_top(&self, key: &str) -> bool {
        let mut sh = self.0.borrow_mut();
        let Some(path) = sh.tops.folder(key).filter(|r| r.store.is_some()).map(|r| r.path.clone()) else { return false };
        let changed = Store::active_dir() != path;
        Store::set_active_dir(&path);
        sh.active = Some(key.to_string());
        changed
    }
    /// The top-level folder things go to when nothing else says: the active one, else the first.
    pub fn active_top(&self) -> Option<String> {
        let sh = self.0.borrow();
        sh.active.clone().filter(|k| sh.tops.folder(k).is_some_and(|r| r.store.is_some())).or_else(|| sh.tops.first().map(|r| r.key.clone()))
    }

    // ---- routing

    /// `f` on the library `id` is in.
    fn on<R>(&self, id: &str, f: impl FnOnce(&mut Store) -> R) -> Option<R> {
        self.0.borrow_mut().tops.store_of(id).map(f)
    }
    /// Whether `a` and `b` refer to the same document.
    pub fn same_file(&self, a: &str, b: &str) -> bool { a == b }
    fn on_res<R>(&self, id: &str, f: impl FnOnce(&mut Store) -> Result<R>) -> Result<R> {
        self.on(id, f).unwrap_or_else(|| Err(anyhow::anyhow!("文档或文件夹不存在")))
    }
    /// `f` on the library a new entry in `parent` goes to, with `parent` as
    /// that library sees it (a top-level folder's own row is its top level).
    fn put<R>(&self, parent: Option<&str>, f: impl FnOnce(&mut Store, Option<&str>) -> Result<R>) -> Result<R> {
        let (key, real) = match parent.and_then(top_of_row) { Some(k) => (Some(k.to_string()), None), None => (match parent { Some(p) => self.top_of(p), None => self.active_top() }, parent) };
        let mut sh = self.0.borrow_mut();
        let by_hand = sh.place_by_hand;
        let s = key.and_then(|k| sh.tops.store(&k)).ok_or_else(no_folder)?;
        s.set_place_by_hand(by_hand);
        f(s, real)
    }
    /// Whether new pages get a hand-order number: only under 手动排序.
    pub(crate) fn set_new_order(&self, manual: bool, first: bool, overrides: Rc<crate::page_order::FolderSorts>) {
        let mut sh = self.0.borrow_mut();
        sh.place_by_hand = manual;
        sh.new_first = first;
        sh.auto_folders = overrides;
    }

    /// A 新建 command only: imports, copies and drops keep their own placement.
    fn put_new(&self, parent: Option<&str>, make: impl FnOnce(&mut Store, Option<&str>) -> Result<String>) -> Result<String> {
        let (global, first, auto) = {
            let sh = self.0.borrow();
            (sh.place_by_hand, sh.new_first, sh.auto_folders.clone())
        };
        let top = if parent.is_none() { self.active_top().map(|k| top_row(&k)) } else { None };
        let manual = global && (auto.is_empty() || crate::page_order::sort_owner(&auto, parent.or(top.as_deref()), &self.listed_rows()).is_none());
        self.put(parent, |s, real| {
            s.set_place_by_hand(false);
            let made = make(s, real);
            s.set_place_by_hand(global);
            let id = made?;
            if manual { s.position_new(&id, first); }
            Ok(id)
        })
    }
    /// `f` on the library `id` is in, else (no id) the active top-level folder's.
    pub fn with<R>(&self, id: Option<&str>, f: impl FnOnce(&mut Store) -> Result<R>) -> Result<R> {
        match id { Some(id) => self.on_res(id, f), None => self.put(None, |s, _| f(s)) }
    }
    /// `f` on every open top-level folder's library.
    pub fn each(&self, mut f: impl FnMut(&mut Store)) {
        for r in self.0.borrow_mut().tops.folders.iter_mut() { if let Some(s) = r.store.as_mut() { f(s); } }
    }

    pub fn take_warnings(&self) -> Vec<String> { self.0.borrow_mut().tops.take_warnings() }
    pub fn list(&mut self) -> Rows {
        {
            let mut sh = self.0.borrow_mut();
            let parse = !sh.loading;
            sh.listed_meanwhile |= !parse;
            let all = sh.tops.list_with(parse);
            let keys: Vec<String> = sh.tops.folders.iter().map(|r| r.key.clone()).chain([LOOSE_KEY.to_string()]).collect();
            let mut by: Vec<(String, Vec<Entry>)> = keys.into_iter().map(|k| (k, vec![])).collect();
            for e in all { if let Some(g) = by.iter_mut().find(|g| g.0 == e.top) { g.1.push(e); } }
            sh.entries = by;
            sh.entries_gen += 1;
        }
        self.rows(true)
    }
    /// The rows as last listed, each top-level folder's under its key, without reading the
    /// disk: for a view that only looks documents up (数据库's 笔记 cells).
    pub fn listed<R>(&self, f: impl FnOnce(&[(String, Vec<Entry>)]) -> R) -> R { f(&self.0.borrow().entries) }
    /// Bring a listed row up to date after a save made outside a window's own list, for `listed`'s readers.
    pub fn update_listed(&self, id: &str, f: impl FnOnce(&mut Entry)) {
        let mut sh = self.0.borrow_mut();
        if let Some(e) = sh.entries.iter_mut().flat_map(|r| r.1.iter_mut()).find(|e| e.id == id) { f(e); sh.entries_gen += 1; }
    }
    /// The first listing goes off the main thread: until `end_loading`,
    /// `list` reads no document (one opened from the Finder still works).
    #[cfg(not(target_family = "wasm"))]
    pub fn begin_loading(&self) { let mut sh = self.0.borrow_mut(); sh.loading = true; sh.listed_meanwhile = false; }
    /// Takes over each top-level folder's `tree_writer` that listed it; true
    /// when something was written (and listed) meanwhile, so a `list` is due.
    #[cfg(not(target_family = "wasm"))]
    pub fn end_loading(&self, done: Vec<(String, Store)>) -> bool {
        let mut sh = self.0.borrow_mut();
        for (key, w) in done { if let Some(s) = sh.tops.store(&key) { s.adopt(w); } }
        sh.loading = false;
        std::mem::take(&mut sh.listed_meanwhile)
    }
    pub fn loading(&self) -> bool { self.0.borrow().loading }
    /// Writers to list top-level folders `keys` again off the main thread, each with
    /// its library's `Store::writes` now; `None` while another listing runs.
    pub fn begin_relist(&self, keys: &[String]) -> Option<Vec<(String, u64, Store)>> {
        let mut sh = self.0.borrow_mut();
        if sh.relisting || sh.loading { return None }
        sh.relisting = true;
        Some(keys.iter().filter_map(|k| { let s = sh.tops.store(k)?; Some((k.clone(), s.writes(), s.tree_writer())) }).collect())
    }
    /// What the writers listed: taken over where nothing was written meanwhile, else
    /// that top-level folder is listed here. The window's rows.
    pub fn end_relist(&self, done: Vec<(String, u64, Store, Vec<Entry>)>) -> Rows {
        self.0.borrow_mut().relisting = false;
        let mut replaced = false;
        for (key, n, w, entries) in done {
            let fresh = {
                let mut sh = self.0.borrow_mut();
                match sh.tops.store(&key) { Some(s) if s.writes() == n => { s.adopt(w); Some(entries) } Some(s) => Some(s.list()), None => None }
            };
            if let Some(e) = fresh { self.replace_entries(&key, e); replaced = true; }
        }
        if replaced { self.rows(true) } else { self.listed_rows() }
    }
    /// A writer of top-level folder `key` done writing and listing (an import): its library
    /// takes over what it read and wrote, and every top-level folder's entries with `entries` for `key`.
    pub fn adopt_listed(&self, key: &str, writer: Store, entries: Vec<Entry>) -> Rows {
        if let Some(s) = self.0.borrow_mut().tops.store(key) { s.adopt(writer); }
        self.merge_entries(key, entries)
    }
    /// Whether top-level folders show as rows of the tree: always, one or many (
    /// every top-level folder a folder under it, with a page and a "+" of its own; 2026-11-25).
    pub fn top_rows(&self) -> bool { !self.0.borrow().tops.folders.is_empty() }
    /// `entries` as the window shows them: a row for each top-level folder, holding what is at its top level.
    fn with_top_rows(&self, mut entries: Vec<Entry>) -> Vec<Entry> {
        if !self.top_rows() { return entries; }
        for e in entries.iter_mut().filter(|e| e.meta.parent.is_none() && !e.meta.local() && !e.top.is_empty()) {
            e.meta.parent = Some(top_row(&e.top));
            // Its place at the top of its top-level folder, now that it sits in the top-level folder's row.
            e.meta.order = e.meta.top_order.unwrap_or(0);
        }
        // a top-level folder gone from the disk has no row (`check_presence`)
        for (i, (key, name, _, _)) in self.shown_tops().into_iter().enumerate() {
            // The row sorts by time like any other, so it carries the times of what is in it: the
            // newest for the two "最近" fields, and for 创建时间 the oldest — that is when the
            // folder came to hold anything, and it is what its 创建时间 cell shows
            // (`folder_page::Col::Created`), which a document made since must not move. An empty
            // folder has no time of its own and keeps 0.
            let inside = entries.iter().filter(|e| e.top == key);
            let modified = inside.clone().map(|e| e.meta.modified).max().unwrap_or(0);
            let opened = inside.clone().map(|e| e.meta.opened).max().unwrap_or(0);
            let created = inside.map(|e| e.meta.created).filter(|c| *c > 0).min().unwrap_or(0);
            let meta = Meta { folder: Some(name.clone()), top_order: Some(i as u64 + 1), modified, created, opened, ..Default::default() };
            entries.push(Entry { id: top_row(&key), meta, title: name, icon: None, body: Default::default(), props: None, reminders: vec![], links: vec![], note: None, top: key, tags: vec![], aliases: vec![] });
        }
        entries
    }
    /// A `Meta` a library hands back for `id`, as the window's rows hold it
    /// (`with_top_rows`): at a top-level folder's top level, under that top-level folder's row.
    pub fn as_row(&self, id: &str, mut m: Meta) -> Meta {
        if m.parent.is_none() && !m.local() && self.top_rows() && let Some(k) = self.top_of(id) {
            m.parent = Some(top_row(&k));
            m.order = m.top_order.unwrap_or(0);
        }
        m
    }
    /// `parent` as its library sees it: a top-level folder's row is that top-level folder's top level.
    pub fn real_parent<'a>(&self, parent: Option<&'a str>) -> Option<&'a str> { parent.filter(|p| top_of_row(p).is_none()) }
    /// Every top-level folder's entries, top-level folder `key`'s replaced by `fresh` (a background
    /// writer's list of that top-level folder).
    pub fn merge_entries(&self, key: &str, fresh: Vec<Entry>) -> Rows {
        self.replace_entries(key, fresh);
        self.rows(true)
    }

    fn replace_entries(&self, key: &str, mut fresh: Vec<Entry>) {
        for e in &mut fresh { e.top = key.to_string(); }
        let mut sh = self.0.borrow_mut();
        // (the list replaced freed off the main thread: thousands of entries take milliseconds)
        match sh.entries.iter_mut().find(|(k, _)| k == key) { Some((_, v)) => fdl_core::drop_later::drop_later(std::mem::replace(v, fresh)), None => sh.entries.push((key.to_string(), fresh)) }
        sh.entries_gen += 1;
    }

    fn ordered_rows(&self) -> Vec<Entry> {
        let sh = self.0.borrow();
        let mut out = Vec::with_capacity(sh.entries.iter().map(|(_, rows)| rows.len()).sum::<usize>() + sh.tops.folders.len());
        // and the files opened on their own while no top-level folder was open, last (`TopFolders::loose`)
        for key in sh.tops.folders.iter().map(|r| r.key.as_str()).chain([LOOSE_KEY]) {
            if let Some((_, rows)) = sh.entries.iter().find(|(k, _)| k == key) { out.extend(rows.iter().cloned()); }
        }
        drop(sh);
        self.with_top_rows(out)
    }
    /// `merge_entries` for the 回收站.
    pub fn merge_trash(&self, key: &str, fresh: Vec<TrashEntry>) -> Vec<TrashEntry> {
        let mut sh = self.0.borrow_mut();
        let order: Vec<String> = sh.tops.folders.iter().map(|r| r.key.clone()).collect();
        match sh.trash.iter_mut().find(|(k, _)| k == key) { Some((_, v)) => *v = fresh, None => sh.trash.push((key.to_string(), fresh)) }
        let mut out = vec![];
        for k in order { if let Some((_, v)) = sh.trash.iter().find(|(x, _)| *x == k) { out.extend(v.iter().cloned()); } }
        out
    }
    pub fn load(&self, id: &str) -> Result<Document> { self.on_res(id, |s| s.load(id)) }
    /// The file of `id` while it is still only in iCloud (#406).
    pub fn cloud_only(&self, id: &str) -> Option<std::path::PathBuf> { self.on(id, |s| s.cloud_only(id)).flatten() }
    pub fn loaded_html(&self, id: &str) -> Option<std::sync::Arc<str>> { self.on(id, |s| s.loaded_html(id)).flatten() }
    pub fn load_for_edit(&self, id: &str, shared: bool) -> Result<Document> { self.on_res(id, |s| s.load_for_edit(id, shared)) }
    pub fn preview_load(&self, id: &str) -> Option<crate::store::PreviewLoad> { self.on(id, |s| s.preview_load(id)).flatten() }
    pub fn finish_preview(&self, id: &str, read: crate::store::ReadPreview) -> Result<Document> { self.on_res(id, |s| s.finish_preview(id, read)) }
    pub fn markdown_load(&self, id: &str) -> Option<crate::store::MarkdownLoad> { self.on(id, |s| s.markdown_load(id)).flatten() }
    pub fn finish_markdown_load(&self, id: &str, read: crate::store::ReadMarkdown, shared: bool, wait: bool) -> Result<(Document, Option<crate::store::MarkdownRest>)> {
        self.on_res(id, |s| s.finish_markdown_load(id, read, shared, wait))
    }
    pub fn forget_loaded(&self, id: &str) { self.on(id, |s| s.forget_loaded(id)); }
    pub fn recover_later(&self, doc: &Document) -> Result<()> { self.put(None, |s, _| s.recover_later(doc)) }
    pub fn save(&mut self, id: &str, doc: &Document) -> Result<Meta> { self.on_res(id, |s| s.save(id, doc)).map(|m| self.as_row(id, m)) }
    pub fn create(&mut self) -> Result<(String, Document)> {
        let doc = Document::default();
        self.create_from(&doc).map(|id| (id, doc))
    }
    pub fn create_from(&mut self, doc: &Document) -> Result<String> { self.put_new(None, |s, _| s.create_from(doc)) }
    pub fn size_of(&self, id: &str, doc: &Document) -> u64 { self.on(id, |s| s.size_of(id, doc)).unwrap_or(0) }
    pub fn list_trash(&mut self) -> Vec<TrashEntry> {
        let mut sh = self.0.borrow_mut();
        let mut lists = vec![];
        for r in sh.tops.folders.iter_mut() { if let Some(s) = r.store.as_mut() { lists.push((r.key.clone(), s.list_trash())); } }
        let out = lists.iter().flat_map(|(_, v)| v.iter().cloned()).collect();
        sh.trash = lists;
        out
    }
    pub fn restore(&mut self, id: &str) -> Result<bool> {
        let mut sh = self.0.borrow_mut();
        let active = sh.tops.folders.iter().filter_map(|r| r.store.as_ref())
            .flat_map(Store::active_share_sources).map(str::to_owned).collect();
        let s = sh.tops.folders.iter_mut().filter_map(|r| r.store.as_mut()).find_map(|s| s.trashed(id).then_some(s)).ok_or_else(|| anyhow::anyhow!("回收站里没有这篇文档"))?;
        s.restore_with_share_sources(id, &active)
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn local_share(&self, slug: &str) -> Result<Option<fdl_core::store::LocalShare>> {
        let sh = self.0.borrow();
        let mut found: Option<fdl_core::store::LocalShare> = None;
        for store in sh.tops.folders.iter().filter_map(|r| r.store.as_ref()) {
            if let Some(copy) = store.local_share(slug)? {
                anyhow::ensure!(found.as_ref().is_none_or(|other| other.id == copy.id), "此分享在本地有多个关联副本");
                found = Some(copy);
            }
        }
        Ok(found)
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn install_share(&self, download: fdl_core::remote::qingyu::share_import::Download, parent: Option<&str>, local: Option<&fdl_core::store::LocalShare>, detached: bool) -> Result<String> {
        if let Some(copy) = local {
            self.on_res(&copy.id, |s| s.install_share(download, None, local, false))
        } else {
            self.put(parent, |s, folder| s.install_share(download, folder, None, detached))
        }
    }
    /// The top-level folder whose 回收站 holds `id`.
    pub fn trash_top(&self, id: &str) -> Option<String> {
        self.0.borrow_mut().tops.folders.iter_mut().find_map(|r| r.store.as_mut().is_some_and(|s| s.trashed(id)).then(|| r.key.clone()))
    }
    pub fn set_width(&mut self, id: &str, width: PageWidth) -> Result<()> { self.on_res(id, |s| s.set_width(id, width)) }
    pub fn update_meta(&mut self, id: &str, f: impl FnOnce(&mut Meta)) -> Result<()> { self.on_res(id, |s| s.update_meta(id, f)) }
    pub fn set_catalogue(&mut self, id: &str, pinned: bool) -> Result<()> { self.on_res(id, |s| s.set_catalogue(id, pinned)) }
    /// 应用级 settings: this computer's, the same whatever top-level folder is in front.
    pub fn settings(&self) -> Settings { Store::app_settings() }
    pub fn folder_preferences(&self, id: &str) -> (Option<FolderSort>, Option<serde_json::Value>) {
        self.put((!id.is_empty()).then_some(id), |s, folder| Ok(s.folder_preferences(folder))).unwrap_or_default()
    }
    pub fn set_folder_preferences(&self, id: &str, sort: Option<FolderSort>, view: Option<serde_json::Value>, migrate: bool) -> Result<()> {
        self.put((!id.is_empty()).then_some(id), |s, folder| s.set_folder_preferences(folder, sort, view, migrate))
    }
    pub fn save_settings(&self, s: &Settings) -> Result<()> { Store::save_app_settings(s) }
    /// 版本历史's snapshots kept per document: the top-level folder in front's (文件夹级, 2.1).
    pub fn history_limit(&self) -> u32 { self.put(None, |s, _| Ok(s.settings().history_limit())).unwrap_or_else(|_| fdl_core::versions::default_history_limit()) }
    pub fn set_history_limit(&self, n: u32) -> Result<()> { self.put(None, |s, _| { let mut v = s.settings(); v.set_history_limit(n); s.save_settings(&v) }) }
    /// 保存本机历史版本 (#611): the top-level folder in front's; set on every one, as the switch is one.
    pub fn keeps_history(&self) -> bool { self.put(None, |s, _| Ok(s.settings().keeps_history())).unwrap_or(true) }
    pub fn set_keeps_history(&self, on: bool) -> Result<()> {
        let mut out = Ok(());
        self.each(|s| { let mut v = s.settings(); v.set_keeps_history(on); if let Err(e) = s.save_settings(&v) { out = Err(e) } });
        out
    }
    /// 本机历史版本's files and bytes, every open top-level folder's.
    pub fn history_usage(&self) -> (usize, u64) {
        let (mut n, mut b) = (0, 0);
        self.each(|s| { let (x, y) = s.history_usage(); n += x; b += y; });
        (n, b)
    }
    /// 清除本机历史版本 in every open top-level folder.
    pub fn clear_history(&self) -> Result<()> {
        let mut out = Ok(());
        self.each(|s| if let Err(e) = s.clear_history() { out = Err(e) });
        out
    }
    /// 回收站's 自动删除 days: the top-level folder in front's; set on every one, as the 回收站 shows them all.
    pub fn trash_days(&self) -> u64 { self.put(None, |s, _| Ok(s.settings().trash_days())).unwrap_or(fdl_core::store::TRASH_DAYS) }
    pub fn set_trash_days(&self, n: u64) -> Result<()> {
        let mut out = Ok(());
        self.each(|s| { let mut v = s.settings(); v.set_trash_days(n); if let Err(e) = s.save_settings(&v) { out = Err(e) } });
        out
    }
    /// 图片存放位置 (#833): the top-level folder in front's; set on every one, as the setting is one.
    pub fn assets_beside(&self) -> bool { self.put(None, |s, _| Ok(s.assets_beside())).unwrap_or(true) }
    pub fn set_assets_beside(&self, on: bool) -> Result<()> {
        let mut out = Ok(());
        self.each(|s| { let mut v = s.settings(); v.set_assets_beside(on); if let Err(e) = s.save_settings(&v) { out = Err(e) } });
        out
    }
    /// Resolve only. Plain clipboard text doesn't need an attachment folder (#913).
    pub fn assets_path_for(&self, id: &str) -> std::path::PathBuf {
        self.0.try_borrow_mut().ok().and_then(|mut sh| sh.tops.store_of(id).map(|s| s.assets_dir_for(id))).unwrap_or_else(Store::assets_dir)
    }
    /// Where page `id`'s new pictures and attachments go (`Store::assets_dir_for`), made; the
    /// top-level folder in front's `.assets/` when the page is not in a library (or the store is
    /// busy: never waited on here).
    pub fn assets_dir_for(&self, id: &str) -> std::path::PathBuf {
        let d = self.assets_path_for(id);
        let _ = fdl_core::vfs::create_dir_all(&d);
        d
    }
    /// `blocks`, going into page `id`, showing files in another page's own folder: those copied
    /// into `id`'s (`Store::adopt_into`). Left as they are when the store is busy.
    pub fn adopt_files(&self, id: &str, blocks: &mut Vec<fdl_core::model::Block>) {
        let Ok(mut sh) = self.0.try_borrow_mut() else { return };
        let Some(s) = sh.tops.store_of(id) else { return };
        let mut doc = fdl_core::model::Document { blocks: std::mem::take(blocks), ..Default::default() };
        s.adopt_into(id, &mut doc, &mut Default::default());
        *blocks = doc.blocks;
    }
    pub fn scroll_top(&self, id: &str) -> Option<(usize, f32)> { self.on(id, |s| s.scroll_top(id)).flatten() }
    pub fn remember_scroll(&self, id: &str, top: Option<(usize, f32)>) { self.on(id, |s| s.remember_scroll(id, top)); }
    pub fn flush_view_state(&self) -> Result<()> {
        let mut r = Ok(());
        self.each(|s| if let Err(e) = s.flush_view_state() { r = Err(e) });
        r
    }
    pub fn versions(&self, id: &str) -> Vec<fdl_core::versions::Version> { self.on(id, |s| s.versions(id)).unwrap_or_default() }
    pub fn version_diff(&self, id: &str, name: &str, baseline: Option<&str>) -> Result<Vec<fdl_core::diff::Line>> { self.on_res(id, |s| s.version_diff(id, name, baseline)) }
    pub fn version_document(&self, id: &str, name: &str) -> Result<Document> { self.on_res(id, |s| s.version_document(id, name)) }
    pub fn set_version_label(&self, id: &str, name: &str, label: Option<&str>) -> Result<()> { self.on_res(id, |s| s.set_version_label(id, name, label)) }
    pub fn delete_version(&self, id: &str, name: &str) -> Result<()> { self.on_res(id, |s| s.delete_version(id, name)) }
    pub fn restore_version(&self, id: &str, name: &str) -> Result<Document> { self.on_res(id, |s| s.restore_version(id, name)) }
    pub fn save_version_now(&self, id: &str) -> Result<bool> { self.on_res(id, |s| s.save_version_now(id)) }
    pub fn convert(&mut self, id: &str, markdown: bool) -> Result<()> { self.on_res(id, |s| s.convert(id, markdown)) }
    pub fn touch(&mut self, id: &str) -> Option<Meta> { self.on(id, |s| s.touch(id)).flatten().map(|m| self.as_row(id, m)) }
    pub fn create_folder(&mut self, title: &str, parent: Option<&str>) -> Result<String> { self.put_new(parent, |s, parent| s.create_folder(title, parent)) }
    /// `Store::folder_at` in `parent`'s top-level folder; `parent` itself for an empty path.
    pub fn folder_at(&mut self, parent: Option<&str>, path: &[&str]) -> Result<Option<String>> {
        let here = parent.map(str::to_string);
        self.put(parent, |s, parent| s.folder_at(parent, path)).map(|f| f.or(here))
    }
    /// One page to the 回收站, nothing asked (an empty 快速笔记 closed).
    pub fn delete(&self, id: &str) -> Result<()> { self.on_res(id, |s| s.delete(id, None)) }
    pub fn accept_file_title(&self, id: &str, title: &str) -> Result<()> { self.on_res(id, |s| s.accept_file_title(id, title)) }
    /// True when some top-level folder numbered something.
    pub fn initialize_manual_order(&mut self) -> Result<bool> {
        let mut r = Ok(false);
        self.each(|s| match s.initialize_manual_order() { Err(e) => r = Err(e), Ok(true) => if let Ok(c) = &mut r { *c = true }, Ok(false) => {} });
        r
    }
    /// One journal of file changes across every top-level folder.
    pub fn track_file_changes(&mut self) -> FileChanges {
        let mut sh = self.0.borrow_mut();
        let mut stores = sh.tops.folders.iter_mut().filter_map(|r| r.store.as_mut());
        let Some(first) = stores.next() else { return FileChanges::none() };
        let changes = first.track_file_changes();
        for s in stores { s.share_file_changes(&changes); }
        changes
    }
    /// A copy of the library `id` is in (else the active top-level folder's) and its
    /// top-level folder's key, for writes off the main thread; what it lists afterwards
    /// goes back through `merge_entries`.
    pub fn tree_writer(&self, id: Option<&str>) -> Option<(String, Store)> {
        let key = match id { Some(id) => self.top_of(id), None => self.active_top() }?;
        let mut sh = self.0.borrow_mut();
        let w = sh.tops.store(&key)?.tree_writer();
        Some((key, w))
    }
    /// `tree_writer` for a write of the tree made ahead on screen (`tree_writes.rs`), with
    /// its library's `Store::writes` now, for `adopt_written`.
    pub fn tree_writer_at(&self, id: &str) -> Option<(String, u64, Store)> {
        let key = self.top_of(id)?;
        let mut sh = self.0.borrow_mut();
        let s = sh.tops.store(&key)?;
        Some((key, s.writes(), s.tree_writer()))
    }
    /// That writer done and listed: its library takes it over when nothing was written
    /// here meanwhile, else lists itself (reading what the writer left). The window's rows.
    pub fn adopt_written(&self, key: &str, n: u64, writer: Store, entries: Vec<Entry>) -> Rows {
        let fresh = match self.0.borrow_mut().tops.store(key) { Some(s) if s.writes() == n => { s.adopt(writer); entries } Some(s) => s.list(), None => entries };
        self.merge_entries(key, fresh)
    }
    /// Writers of top-level folders `keys`, each with its library's `Store::writes` now (`adopt_written`).
    pub fn writers(&self, keys: &[String]) -> Vec<(String, u64, Store)> {
        let mut sh = self.0.borrow_mut();
        keys.iter().filter_map(|k| { let s = sh.tops.store(k)?; Some((k.clone(), s.writes(), s.tree_writer())) }).collect()
    }
    /// `tree_writer` for top-level folder `key`.
    pub fn top_writer(&self, key: &str) -> Option<Store> { self.0.borrow_mut().tops.store(key).map(|s| s.tree_writer()) }
    /// A drop in the tree, inside one top-level folder.
    pub fn move_in_tree(&mut self, id: &str, parent: Option<&str>, before: Option<&str>) -> Result<()> {
        self.same_top(id, parent)?;
        let (parent, before) = (self.real_parent(parent), self.real_parent(before));
        self.on_res(id, |s| s.move_in_tree(id, parent, before))
    }
    /// A move in one top-level folder (`set_parent`, `move_in_tree`); between two, `move_across`.
    pub fn same_top(&self, id: &str, parent: Option<&str>) -> Result<()> {
        // With top-level folders as rows, the very top is no top-level folder's: nothing goes there.
        let stray = parent.is_none() && self.top_rows();
        if stray || parent.is_some_and(|p| self.top_of(p) != self.top_of(id)) { anyhow::bail!("{}", crate::l10n::tr("暂不支持在文件夹之间移动", "Moving between folders isn't supported yet")); }
        Ok(())
    }
    /// `Store::set_pin`: 置顶 at a place of its own (`fdl_core::pins`), or off.
    pub fn set_pin(&mut self, id: &str, pin: Option<Option<String>>) -> Result<()> { self.on_res(id, |s| s.set_pin(id, pin)) }
    pub fn set_folder_pinned(&mut self, id: &str, on: bool) -> Result<()> { self.on_res(id, |s| s.set_folder_pinned(id, on)) }
    /// 锁定 of `id` (a page, a folder, or a top-level folder's row), by what; `None`: not locked.
    pub fn lock_of(&self, id: &str) -> Option<LockedBy> {
        let mut sh = self.0.borrow_mut();
        match top_of_row(id) {
            Some(k) => sh.tops.store(k).filter(|s| s.top_locked()).map(|_| LockedBy::Own),
            None => sh.tops.store_of(id).and_then(|s| s.lock_of(id)),
        }
    }
    /// 锁定 / 解锁 `id`; a top-level folder's row, that folder as a whole.
    pub fn set_locked(&self, id: &str, on: bool) -> Result<()> {
        match top_of_row(id) {
            Some(k) => self.0.borrow_mut().tops.store(k).ok_or_else(no_folder)?.set_top_locked(on),
            None => self.on_res(id, |s| s.set_locked(id, on)),
        }
    }
    pub fn is_markdown(&self, id: &str) -> bool { self.on(id, |s| s.is_markdown(id)).unwrap_or(false) }
    pub fn kind(&self, id: &str) -> crate::doc_kind::DocKind { self.on(id, |s| s.kind(id)).unwrap_or_default() }
    pub fn create_markdown(&mut self, doc: &Document, front: &str) -> Result<String> { self.put_new(None, |s, _| s.create_markdown(doc, front)) }
    pub fn create_markdown_in(&mut self, doc: &Document, front: &str, parent: Option<&str>) -> Result<String> { self.put_new(parent, |s, parent| s.create_markdown_in(doc, front, parent)) }
    pub fn create_from_in(&mut self, doc: &Document, parent: Option<&str>) -> Result<String> { self.put_new(parent, |s, parent| s.create_from_in(doc, parent)) }
    /// A child page of document `id` (#357): `id` becomes its folder's 正文, in its own top-level folder.
    pub fn create_child(&mut self, id: &str, doc: &Document) -> Result<String> { self.put_new(Some(id), |s, _| s.create_child(id, doc)) }
    /// A top-level folder's own row is a folder, never a 正文: it takes no child page this way.
    pub fn can_have_children(&self, id: &str) -> bool { top_of_row(id).is_none() && self.on(id, |s| s.can_have_children(id)).unwrap_or(false) }
    /// 从模板新建: template `id` copied into `parent` (both in one top-level folder), filled at `now`.
    pub fn from_template(&mut self, id: &str, parent: Option<&str>, now: u64, zh: bool) -> Result<String> { self.put_new(parent, |s, parent| s.from_template(id, parent, now, zh)) }
    /// The templates of the top-level folder a new entry in `parent` goes to, and that folder's key.
    pub fn templates_for(&self, parent: Option<&str>) -> (Option<String>, Vec<String>) {
        let key = match parent.and_then(top_of_row) { Some(k) => Some(k.to_string()), None => match parent { Some(p) => self.top_of(p), None => self.active_top() } };
        let list = self.put(parent, |s, _| Ok(s.templates())).unwrap_or_default();
        (key, list)
    }
    /// The templates folder of the top-level folder `parent` is in (made as `make` if asked).
    pub fn templates_folder(&self, parent: Option<&str>, make: Option<&str>) -> Result<Option<String>> { self.put(parent, |s, _| s.templates_folder(make)) }
    /// 存为模板: `id` copied into its own top-level folder's templates folder.
    pub fn save_as_template(&mut self, id: &str, folder_name: &str) -> Result<String> { self.on_res(id, |s| s.save_as_template(id, folder_name)) }
    pub fn create_board_in(&mut self, title: &str, board: &crate::whiteboard::Board, parent: Option<&str>) -> Result<String> { self.put_new(parent, |s, parent| s.create_board_in(title, board, parent)) }
    #[cfg(any(not(target_family = "wasm"), feature = "web-library"))]
    pub fn create_table_in(&mut self, title: &str, base: &crate::table::Base, parent: Option<&str>) -> Result<String> { self.put_new(parent, |s, parent| s.create_table_in(title, base, parent)) }
    #[cfg(all(target_family = "wasm", not(feature = "web-library")))]
    pub fn create_table_in(&mut self, _title: &str, _base: &crate::table::Base, _parent: Option<&str>) -> Result<String> { anyhow::bail!("unsupported") }
    #[cfg(any(not(target_family = "wasm"), feature = "web-library"))]
    pub fn copy_table_version(&mut self, src: &str, name: &str, title: &str) -> Result<String> { self.on_res(src, |s| s.copy_table_version(src, name, title)) }
    #[cfg(all(target_family = "wasm", not(feature = "web-library")))]
    pub fn copy_table_version(&mut self, _src: &str, _name: &str, _title: &str) -> Result<String> { anyhow::bail!("unsupported") }
    #[cfg(any(not(target_family = "wasm"), feature = "web-library"))]
    pub fn snapshot_table(&self, id: &str, force: bool) -> Result<bool> { self.on_res(id, |s| s.snapshot_table(id, force)) }
    #[cfg(all(target_family = "wasm", not(feature = "web-library")))]
    pub fn snapshot_table(&self, _id: &str, _force: bool) -> Result<bool> { Ok(false) }
    /// A Markdown file opened where it is: in the top-level folder holding it, else with the
    /// library already keeping it, else kept with the active top-level folder's 本机文件; with
    /// no top-level folder open, in the app's own library for them (#520, `TopFolders::loose`).
    pub fn open_local(&mut self, path: &Path) -> Result<String> {
        let key = self.folder_of_path(path).or_else(|| self.0.borrow().tops.local_owner(path)).or_else(|| self.active_top());
        let mut sh = self.0.borrow_mut();
        match key { Some(k) => sh.tops.store(&k).ok_or_else(no_folder)?.open_local(path), None => sh.tops.loose_store()?.open_local(path) }
    }
    pub fn local_path(&self, id: &str) -> Option<PathBuf> { self.on(id, |s| s.local_path(id)).flatten() }
    /// A folder on disk; `None` the active top-level folder itself.
    pub fn folder_dir(&self, id: Option<&str>) -> Option<PathBuf> {
        match id { Some(id) => self.on(id, |s| s.folder_dir(Some(id))).flatten(), None => self.active_top().and_then(|k| self.top_path(&k)) }
    }
    pub fn file_path(&self, id: &str) -> Option<PathBuf> { self.on(id, |s| s.file_path(id)).flatten() }
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn share_library_id(&self, id: &str) -> Option<String> { self.on(id, |s| s.library_id()).filter(|s| !s.is_empty()) }
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn web_share(&self, id: &str) -> Option<fdl_core::store::WebShare> { self.on(id, |s| s.web_share(id)).flatten() }
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn set_web_share(&self, id: &str, share: Option<fdl_core::store::WebShare>) -> Result<bool> { self.on_res(id, |s| s.set_web_share(id, share)) }
    /// Every open top-level folder by key, for the 2 s look.
    /// How many writes top-level folder `key`'s library made (`Store::writes`): moved since a look,
    /// the app wrote there meanwhile (`disk_poll`).
    pub fn writes(&self, key: &str) -> Option<u64> { self.0.borrow_mut().tops.store(key).map(|s| s.writes()) }
    pub fn top_keys_dirs(&self) -> Vec<(String, PathBuf)> { self.0.borrow().tops.folders.iter().filter(|r| r.store.is_some()).map(|r| (r.key.clone(), r.path.clone())).collect() }
    /// The pictures the documents of the top-level folders holding `dir` show or link to, on disk
    /// (`Store::pictures_used`): a 瀑布流 leaves them out, as a document's.
    pub fn pictures_used_under(&self, dir: &Path) -> std::collections::HashSet<PathBuf> {
        let sh = self.0.borrow();
        sh.tops.folders.iter().filter(|r| dir.starts_with(&r.path)).filter_map(|r| r.store.as_ref().map(|s| (r.path.clone(), s.pictures_used())))
            .flat_map(|(top, used)| used.into_iter().map(move |rel| top.join(rel))).collect()
    }
    /// Every open top-level folder, for what scans them all (unused images, wiki links).
    pub fn top_dirs(&self) -> Vec<PathBuf> { self.0.borrow().tops.folders.iter().filter(|r| r.store.is_some()).map(|r| r.path.clone()).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Block, BlockKind, RichText};

    fn single_lib(name: &str, body: &str) -> (fdl_core::vfs::TestDir, SharedStore) {
        let o = fdl_core::vfs::TestDir::new("quiet-shared").canonical();
        fdl_core::vfs::create_dir_all(&o).unwrap();
        fdl_core::vfs::write(o.join(name), body).unwrap();
        let mut tops = TopFolders::transient();
        tops.switch_workspace(&o).unwrap();
        (o, SharedStore::with_top_folders(tops))
    }

    #[test]
    fn empty_folder_preferences_are_the_active_top_row() {
        let (_dir, store) = single_lib("one.md", "one");
        let row = top_row(&store.active_top().unwrap());
        let sort = FolderSort { sort: Some("title".into()), dir: None };
        let grid = serde_json::json!({"view":"grid"});
        store.set_folder_preferences("", Some(sort.clone()), Some(grid.clone()), false).unwrap();
        assert_eq!(store.folder_preferences(&row), (Some(sort.clone()), Some(grid)));
        let list = serde_json::json!({"view":"list"});
        store.set_folder_preferences(&row, None, Some(list.clone()), false).unwrap();
        assert_eq!(store.folder_preferences(""), (Some(sort), Some(list)));
    }

    #[test]
    fn a_file_opens_on_its_own_without_any_folder() {
        let dir = fdl_core::vfs::TestDir::new("quiet-loose");
        fdl_core::vfs::create_dir_all(dir.join("lib")).unwrap();
        let file = dir.join("note.md");
        fdl_core::vfs::write(&file, "# Note\n\nfirst\n").unwrap();
        let mut s = SharedStore::with_top_folders(TopFolders::transient());
        assert!(s.active_top().is_none());
        let id = s.open_local(&file).unwrap();
        assert_eq!(s.open_local(&file).unwrap(), id);
        let e = s.list().iter().find(|e| e.id == id).cloned().unwrap();
        assert!(e.meta.local() && e.top == LOOSE_KEY);
        assert_eq!(s.top_of(&id).as_deref(), Some(LOOSE_KEY));
        // not where new pages go, and in no sidebar
        assert!(!s.set_active(&id) && s.active_top().is_none() && !s.top_rows());
        assert!(s.create().is_err());
        let mut d = s.load_for_edit(&id, false).unwrap();
        d.blocks.push(Block::new(BlockKind::Text, RichText::plain("typed")));
        s.with(Some(&id), |st| st.save_editor_naming_later(&id, &d)).unwrap();
        assert!(fdl_core::vfs::read_to_string(&file).unwrap().contains("typed"));
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        // a workspace switched in afterwards: the file stays where it is kept, a new one goes with the workspace
        s.switch_workspace(&dir.join("lib")).unwrap();
        let key = s.top_folders()[0].0.clone();
        assert_eq!(s.open_local(&file).unwrap(), id);
        let other = dir.join("other.md");
        fdl_core::vfs::write(&other, "other\n").unwrap();
        let o = s.open_local(&other).unwrap();
        assert_eq!(s.top_of(&o).as_deref(), Some(key.as_str()));
        assert!(s.list().iter().any(|e| e.id == id));
    }

    #[test]
    fn a_top_row_carries_the_times_of_what_is_in_it() {
        let dir = fdl_core::vfs::TestDir::new("quiet-shared-times");
        fdl_core::vfs::create_dir_all(&dir).unwrap();
        let mut tops = TopFolders::transient();
        let ka = tops.switch_workspace(&dir).unwrap();
        let s = SharedStore::with_top_folders(tops);
        let entry = |key: &str, id: &str, created: u64, modified: u64, opened: u64| Entry {
            id: id.into(), meta: Meta { created, modified, opened, ..Default::default() }, title: id.into(), icon: None,
            body: "".into(), props: None, reminders: vec![], links: vec![], note: None, top: key.into(), tags: vec![], aliases: vec![],
        };
        let rows = s.with_top_rows(vec![
            entry(&ka, "a1", 30, 100, 0), entry(&ka, "a2", 10, 200, 50), entry(&ka, "a3", 0, 0, 0),
        ]);
        let row = rows.iter().find(|e| e.id == top_row(&ka)).unwrap();
        let m = &row.meta;
        assert_eq!((m.created, m.modified, m.opened), (10, 200, 50));
        assert_eq!(m.top_order, Some(1));
    }
}
