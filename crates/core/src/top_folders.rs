//! `TopFolders`: the active workspace library (`Store`, its `.quiet/` holding its index,
//! settings, 回收站 and history) and the remembered workspace keys in `folders.json`, plus
//! `loose` for standalone Markdown files opened without a workspace.

use crate::store::{Entry, Store};
use crate::vfs::PathExt as _;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// One line of `folders.json`. The key names what this computer keeps about
/// the workspace (its caches, its lock); it stays when the folder is renamed or switched back to.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TopFolderEntry {
    pub key: String,
    pub path: PathBuf,
    /// A macOS / iOS bookmark that finds the folder after a move (not yet written).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bookmark: Option<String>,
    #[serde(default)]
    pub added: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct FolderList {
    v: u32,
    /// `roots` in builds before the rename (`roots.json`).
    #[serde(default, alias = "roots")]
    folders: Vec<TopFolderEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    workspaces: Vec<TopFolderEntry>,
}

/// An open workspace folder: its library, or why it could not be opened (an unplugged
/// disk, a folder renamed in the Finder, a newer format).
pub struct TopFolder {
    pub key: String,
    pub path: PathBuf,
    pub store: Option<Store>,
    pub error: Option<String>,
}

impl TopFolder {
    /// What the sidebar calls it: the folder's own name.
    pub fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.path.to_string_lossy().into_owned())
    }
}

/// Why a folder could not be opened as the workspace.
#[derive(Debug, PartialEq)]
pub enum AddError {
    /// Already open as this workspace.
    Open(String),
    /// A disk's top or the home folder: everything on it would be listed.
    TooBroad,
    /// A folder the system keeps (its programs, settings and libraries).
    System,
    Other(String),
}

impl std::fmt::Display for AddError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self { AddError::Open(_) => write!(f, "这个文件夹已经打开"), AddError::TooBroad => write!(f, "请分别添加文稿、桌面等文件夹"), AddError::System => write!(f, "请添加存放笔记的文件夹"), AddError::Other(e) => write!(f, "{e}") }
    }
}

/// Why the workspace folder could not be renamed; the folder keeps its name.
#[derive(Debug, PartialEq)]
pub enum RenameError {
    /// Something else in the same folder has this name.
    Taken(String),
    Empty,
    /// No permission, or a read-only disk.
    Denied,
    /// Not open (an unplugged disk, a folder gone missing).
    Unavailable,
    /// A folder the system names, or a test run's fixed workspace folder.
    Fixed,
    Other(String),
}

#[derive(Default)]
pub struct TopFolders {
    pub folders: Vec<TopFolder>,
    /// Previous workspaces remembered without opening their stores, so keys survive switching back.
    workspaces: Option<Vec<TopFolderEntry>>,
    /// Which library each id is in (active workspace or `LOOSE_KEY`), as of the last `list`.
    owner: HashMap<String, std::sync::Arc<str>>,
    /// `QUIET_MD_HOME`: one workspace folder, nothing remembered.
    fixed: bool,
    /// What keeps the Markdown files opened on their own while no workspace is open (#520,
    /// workspaces.md 2.8): a library of the app's own in its data folder (`loose_dir`), never one
    /// in a folder of the user's, listed in no sidebar and never where new pages go. It is not
    /// among `folders`: only `owner`, `store_of`, `store`, `list` and `local_owner` see it.
    loose: Option<TopFolder>,
    /// A fixed run's own `loose` library, a temporary folder removed with it.
    loose_tmp: Option<crate::vfs::TestDir>,
}

/// The key of the app's own library for files opened on their own (`TopFolders::loose`).
pub const LOOSE_KEY: &str = "loose-files";


fn canonical(p: &Path) -> PathBuf { crate::vfs::plain(p.fs_canonicalize().unwrap_or_else(|_| p.to_path_buf())) }

use crate::time::now;

static WEB_LISTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The web client: the workspace open in this browser, listed in `folders.json`
/// (the site's demo keeps its one fixed library).
pub fn set_web_listed() { WEB_LISTED.store(true, std::sync::atomic::Ordering::Relaxed) }
pub fn web_listed() -> bool { WEB_LISTED.load(std::sync::atomic::Ordering::Relaxed) }

impl TopFolders {
    /// `folders.json`: beside the other things this computer keeps, or where
    /// `QUIET_MD_FOLDERS` says (test runs, which must not touch this computer's list).
    pub fn list_file() -> PathBuf {
        if let Some(f) = std::env::var_os("QUIET_MD_FOLDERS") { return PathBuf::from(f); }
        dirs::data_local_dir().unwrap_or_else(crate::vfs::temp_dir).join("quiet-md").join("folders.json")
    }

    /// Where builds before the rename kept the list (`roots.json`): read once
    /// when `folders.json` is not there yet, and left in place.
    fn old_list_file() -> Option<PathBuf> {
        if std::env::var_os("QUIET_MD_FOLDERS").is_some() { return None; }
        Some(dirs::data_local_dir().unwrap_or_else(crate::vfs::temp_dir).join("quiet-md").join("roots.json"))
    }

    /// The list in `path`, if it is there and reads.
    fn read_list(path: &Path) -> Option<Vec<TopFolderEntry>> { serde_json::from_slice::<FolderList>(&crate::vfs::read(path).ok()?).ok().map(|f| f.folders.into_iter().map(|e| TopFolderEntry { path: crate::paths::rehome(e.path), ..e }).collect()) }

    /// The configured workspace entry (at most one active entry on disk; older files with
    /// several entries have the extras parked in `workspaces` on `load_workspace`). With
    /// `QUIET_MD_HOME`, that folder alone (test runs touch nothing else).
    pub fn entries() -> (Vec<TopFolderEntry>, bool) {
        if std::env::var_os("QUIET_MD_FOLDERS").is_some() {
            if let Some(v) = Self::read_list(&Self::list_file()) { return (v, false); }
            let home = std::env::var_os("QUIET_MD_HOME").map(|h| TopFolderEntry { key: new_key(), path: PathBuf::from(h), bookmark: None, added: now() });
            return (home.into_iter().collect(), false);
        }
        if let Some(home) = std::env::var_os("QUIET_MD_HOME") {
            // Named by its path, so two test runs never share what this computer keeps.
            let path = PathBuf::from(home);
            return (vec![TopFolderEntry { key: crate::app_dirs::library_key(&path), path, bookmark: None, added: 0 }], true);
        }
        if web_listed() || cfg!(mobile) { return (Self::read_list(&Self::list_file()).unwrap_or_default(), false); }
        if cfg!(target_family = "wasm") {
            let path = Store::default_dir();
            return (vec![TopFolderEntry { key: crate::app_dirs::library_key(&path), path, bookmark: None, added: 0 }], true);
        }
        if let Some(v) = Self::read_list(&Self::list_file()) { return (v, false); }
        if let Some(v) = Self::old_list_file().and_then(|p| Self::read_list(&p)) { return (v, false); }
        (Self::from_legacy(), false)
    }

    /// The legacy library directory if it already exists on disk.
    fn from_legacy() -> Vec<TopFolderEntry> {
        let lib = Store::legacy_dir();
        if Store::is_library(&lib) {
            vec![TopFolderEntry { key: new_key(), path: lib, bookmark: None, added: now() }]
        } else {
            vec![]
        }
    }

    /// Open the workspace entries. The legacy directory still moves to the new layout when needed.
    pub fn open(entries: Vec<TopFolderEntry>, fixed: bool) -> Self {
        let legacy = Store::legacy_dir();
        Self::open_with(entries, fixed, |e| if e.path == legacy && e.path.fs_is_dir() { Store::open_library_as(e.path.clone(), &e.key) } else { Store::open_top_folder_as(&e.path, &e.key) })
    }

    /// `open`, opening the workspace library via `open`: tools beside the app
    /// (the `qingyu` CLI) open it as it is and leave crash copies alone.
    pub fn open_with(entries: Vec<TopFolderEntry>, fixed: bool, mut open: impl FnMut(&TopFolderEntry) -> Result<Store>) -> Self {
        let mut tops = TopFolders { fixed, ..Default::default() };
        for e in entries {
            let store = open(&e);
            tops.push(e.key, e.path, store);
        }
        tops
    }

    /// Load the active single workspace (parking any legacy extra entries in `workspaces`),
    /// along with `loose` if standalone files were opened previously.
    pub fn load_workspace() -> Self {
        let (mut entries, fixed) = Self::entries();
        let first = !fixed && !Self::list_file().fs_exists();
        let migrate = entries.len() > 1;
        let mut saved = if fixed { Vec::new() } else { Self::saved_workspaces() };
        saved.extend(entries.drain(1.min(entries.len())..));
        let mut tops = Self::open(entries, fixed);
        tops.workspaces = Some(saved);
        if !fixed && Store::is_library(&Self::loose_dir()) { let _ = tops.loose_store(); }
        if migrate || first && (!tops.folders.is_empty() || Self::old_list_file().is_some_and(|p| p.fs_exists())) { let _ = tops.save(); }
        tops
    }

    fn saved_workspaces() -> Vec<TopFolderEntry> {
        crate::vfs::read(Self::list_file()).ok().and_then(|b| serde_json::from_slice::<FolderList>(&b).ok())
            .map_or_else(Vec::new, |f| f.workspaces.into_iter().map(|e| TopFolderEntry { path: crate::paths::rehome(e.path), ..e }).collect())
    }

    fn push(&mut self, key: String, path: PathBuf, store: Result<Store>) {
        let (store, error) = match store { Ok(s) => (Some(s), None), Err(e) => (None, Some(e.to_string())) };
        self.folders.push(TopFolder { key, path, store, error });
    }

    pub fn save(&self) -> Result<()> {
        if self.fixed { return Ok(()); }
        let workspaces = self.workspaces.clone().unwrap_or_else(Self::saved_workspaces);
        let f = FolderList { v: 1, folders: self.folders.iter().map(|r| TopFolderEntry { key: r.key.clone(), path: r.path.clone(), bookmark: None, added: 0 }).collect(), workspaces };
        let path = Self::list_file();
        crate::vfs::create_dir_all(path.parent().unwrap())?;
        crate::disk::write_atomic(&path, &serde_json::to_vec_pretty(&f)?)?;
        // Older builds look for one library: the open one.
        if let Some(r) = self.folders.iter().find(|r| r.store.is_some()) { let _ = Store::remember_dir(r.path.clone()); }
        Ok(())
    }

    /// Whether `dir` may be opened as the workspace: its canonical path when allowed.
    pub fn check(&self, dir: &Path) -> std::result::Result<PathBuf, AddError> {
        if disk_root(dir) { return Err(AddError::TooBroad); }
        let dir = canonical(dir);
        if disk_or_home(&dir) { return Err(AddError::TooBroad); }
        if system_folder(&dir) { return Err(AddError::System); }
        match self.folders.iter().find(|r| canonical(&r.path) == dir) { Some(r) => Err(AddError::Open(r.key.clone())), None => Ok(dir) }
    }

    /// Open the replacement workspace before committing the selection. On failure the previous store stays open.
    pub fn switch_workspace(&mut self, dir: &Path) -> std::result::Result<String, AddError> {
        let dir = match self.check(dir) {
            Ok(dir) => dir,
            Err(AddError::Open(key)) if self.folder(&key).is_some_and(|r| r.store.is_none()) => canonical(dir),
            Err(e) => return Err(e),
        };
        let mut workspaces = self.workspaces.clone().unwrap_or_else(|| if self.fixed { Vec::new() } else { Self::saved_workspaces() });
        let key = self.folders.iter().find(|r| canonical(&r.path) == dir).map(|r| r.key.clone())
            .or_else(|| workspaces.iter().position(|e| canonical(&e.path) == dir).map(|i| workspaces.remove(i).key))
            .unwrap_or_else(new_key);
        let store = Store::open_top_folder_as(&dir, &key).map_err(|e| AddError::Other(e.to_string()))?;
        workspaces.extend(self.folders.iter().filter(|r| r.key != key).map(|r| TopFolderEntry { key: r.key.clone(), path: r.path.clone(), bookmark: None, added: 0 }));
        let old = std::mem::replace(&mut self.folders, vec![TopFolder { key: key.clone(), path: dir, store: Some(store), error: None }]);
        let parked = self.workspaces.replace(workspaces);
        if let Err(e) = self.save() {
            self.folders = old;
            self.workspaces = parked;
            return Err(AddError::Other(e.to_string()));
        }
        self.owner.clear();
        Ok(key)
    }

    /// Make folder `dir` (it must not exist yet, or be empty) and open it as the workspace.
    pub fn create(&mut self, dir: &Path) -> std::result::Result<String, AddError> {
        crate::vfs::create_dir_all(dir).map_err(|e| AddError::Other(e.to_string()))?;
        self.switch_workspace(dir)
    }

    /// None open, and nothing remembered (folders.json): a test's or a tool's.
    pub fn transient() -> Self { TopFolders { fixed: true, ..Default::default() } }

    /// Workspace `key`'s folder is gone from the disk: its library closes, so nothing is
    /// written there again (writing would make the folder anew, empty); it stays listed,
    /// unopened, until it is back (`retry`) or switched away.
    pub fn lose(&mut self, key: &str, why: String) {
        if let Some(r) = self.folders.iter_mut().find(|r| r.key == key) { r.store = None; r.error = Some(why); }
    }

    /// Try opening workspace `key` again (the disk is back).
    pub fn retry(&mut self, key: &str) {
        let Some(r) = self.folders.iter_mut().find(|r| r.key == key && r.store.is_none()) else { return };
        match Store::open_top_folder_as(&r.path, &r.key) { Ok(s) => { r.store = Some(s); r.error = None; } Err(e) => r.error = Some(e.to_string()) }
    }

    /// 重命名: workspace `key`'s folder takes `name` on disk, in the same
    /// folder as before. The key stays, so the ids the windows hold and what
    /// this computer keeps about the workspace stay valid. The new path.
    pub fn rename(&mut self, key: &str, name: &str) -> std::result::Result<PathBuf, RenameError> {
        if self.folder(key).is_none_or(|r| r.store.is_none()) { return Err(RenameError::Unavailable); }
        if !self.can_rename(key) { return Err(RenameError::Fixed); }
        let r = self.folders.iter_mut().find(|r| r.key == key).ok_or(RenameError::Unavailable)?;
        let store = r.store.as_mut().ok_or(RenameError::Unavailable)?;
        if name.trim().is_empty() { return Err(RenameError::Empty); }
        let name = crate::library_paths::file_name_for(name.trim());
        let to = r.path.with_file_name(&name);
        if to == r.path { return Ok(to); }
        // Taken: anything there but the folder itself (a change of case on a disk that ignores case).
        let same = |a: &Path, b: &Path| a.file_name().map(|n| n.to_string_lossy().to_lowercase()) == b.file_name().map(|n| n.to_string_lossy().to_lowercase()) && canonical(a) == canonical(b);
        if crate::vfs::symlink_metadata(&to).is_ok() && !same(&r.path, &to) { return Err(RenameError::Taken(name)); }
        store.flush_view_state().map_err(|e| RenameError::Other(e.to_string()))?;
        crate::vfs::unjournaled(|| crate::vfs::rename(&r.path, &to)).map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => RenameError::Denied,
            std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::DirectoryNotEmpty => RenameError::Taken(name.clone()),
            _ => RenameError::Other(e.to_string()),
        })?;
        store.moved_to(to.clone());
        // The default folder (the library's location): launches and new libraries follow it.
        let was_default = follows_default(&r.path, &Store::legacy_dir());
        r.path = to.clone();
        if was_default && std::env::var_os("QUIET_MD_HOME").is_none() { let _ = Store::remember_dir(to.clone()); }
        let _ = self.save();
        Ok(to)
    }

    /// Whether workspace `key` may be renamed from the sidebar: open, not the folder a
    /// test run or preview was started on (`QUIET_MD_HOME`), and not a folder the system names
    /// (home, Desktop, Documents, Downloads …).
    pub fn can_rename(&self, key: &str) -> bool {
        let started_on = if cfg!(test) || std::env::var_os("QUIET_MD_FOLDERS").is_some() { None } else { std::env::var_os("QUIET_MD_HOME").map(PathBuf::from) };
        self.can_rename_beside(key, started_on.as_deref())
    }

    /// `can_rename`, `started_on` the folder the run's launch named, which stays where it put it.
    fn can_rename_beside(&self, key: &str, started_on: Option<&Path>) -> bool {
        let Some(r) = self.folder(key).filter(|r| r.store.is_some()) else { return false };
        if cfg!(target_family = "wasm") { return web_listed() && r.path.starts_with("/Cloud") && r.path.parent() == Some(Path::new("/Cloud")); }
        if started_on.is_some_and(|h| canonical(h) == canonical(&r.path)) { return false; }
        let system = [dirs::home_dir(), dirs::desktop_dir(), dirs::document_dir(), dirs::download_dir(), dirs::picture_dir(), dirs::audio_dir(), dirs::video_dir(), dirs::public_dir()];
        r.path.parent().is_some() && !system.into_iter().flatten().any(|d| canonical(&d) == canonical(&r.path))
    }

    pub fn folder(&self, key: &str) -> Option<&TopFolder> { self.folders.iter().find(|r| r.key == key) }

    /// Why workspace `key` keeps its name, for the menu: the folder a test run or preview
    /// was started on (`QUIET_MD_HOME`), or a folder the system names.
    pub fn keeps_name(&self, key: &str) -> bool { self.folder(key).is_some_and(|r| r.store.is_some()) && !self.can_rename(key) }

    /// The open workspace: where things go when nothing says otherwise.
    pub fn first(&self) -> Option<&TopFolder> { self.folders.iter().find(|r| r.store.is_some()) }

    /// Where a 快速笔记 goes: the chosen workspace if open, else the open workspace.
    pub fn quick_note_folder(&self, chosen: &str) -> Option<&TopFolder> {
        self.folders.iter().find(|r| r.key == chosen && r.store.is_some()).or_else(|| self.first())
    }

    /// The key of the library `id` is in (`LOOSE_KEY`: a file opened on its own with none open).
    pub fn owner(&mut self, id: &str) -> Option<String> {
        if let Some(k) = self.owner.get(id) { return Some(k.to_string()); }
        let k = self.folders.iter().chain(&self.loose).find(|r| r.store.as_ref().is_some_and(|s| s.has(id)))?.key.clone();
        self.owner.insert(id.to_string(), k.as_str().into());
        Some(k)
    }

    /// The library `id` is in.
    pub fn store_of(&mut self, id: &str) -> Option<&mut Store> {
        let key = self.owner(id)?;
        self.store(&key)
    }

    pub fn store(&mut self, key: &str) -> Option<&mut Store> { self.folders.iter_mut().chain(&mut self.loose).find(|r| r.key == key)?.store.as_mut() }

    /// Where the app keeps the files opened on their own while no workspace is open (`loose`):
    /// a library of its own beside `folders.json`, in the app's data folder.
    pub fn loose_dir() -> PathBuf { dirs::data_local_dir().unwrap_or_else(crate::vfs::temp_dir).join("quiet-md").join(LOOSE_KEY) }

    /// The app's own library for files opened on their own (`loose`), opened (made) the first
    /// time; a test run's or a tool's (`fixed`) is a temporary one of its own.
    pub fn loose_store(&mut self) -> Result<&mut Store> {
        if self.loose.is_none() {
            let dir = if self.fixed || cfg!(test) { self.loose_tmp.insert(crate::vfs::TestDir::new("quiet-md-loose")).to_path_buf() } else { Self::loose_dir() };
            crate::vfs::create_dir_all(&dir)?;
            let store = Store::open_at_as(dir.clone(), LOOSE_KEY)?;
            self.loose = Some(TopFolder { key: LOOSE_KEY.into(), path: dir, store: Some(store), error: None });
        }
        self.loose.as_mut().and_then(|r| r.store.as_mut()).ok_or_else(|| anyhow::anyhow!("还没有打开任何文件夹"))
    }

    /// The library already keeping file `path` opened on its own, if one does: it opens there again.
    pub fn local_owner(&self, path: &Path) -> Option<String> {
        let path = canonical(path);
        self.folders.iter().chain(&self.loose).find(|r| r.store.as_ref().is_some_and(|s| s.ids().any(|id| s.local_path(id).is_some_and(|p| canonical(&p) == path)))).map(|r| r.key.clone())
    }

    /// The workspace holding `path`, if it lies inside the open workspace.
    pub fn folder_of_path(&self, path: &Path) -> Option<&TopFolder> {
        let path = canonical(path);
        self.folders.iter().find(|r| path.starts_with(canonical(&r.path)))
    }

    /// The workspace's entries (and any `loose` files), each marked with its key.
    pub fn list(&mut self) -> Vec<Entry> { self.list_with(true) }

    /// `list`; with `parse` off, documents not read yet go by their file's name (`Store::list_with`).
    pub fn list_with(&mut self, parse: bool) -> Vec<Entry> {
        let mut out = vec![];
        self.owner.clear();
        for r in self.folders.iter_mut().chain(&mut self.loose) {
            let Some(s) = r.store.as_mut() else { continue };
            let mut rows = s.list_with(None, parse);
            let owner: std::sync::Arc<str> = r.key.as_str().into();
            for e in &mut rows {
                self.owner.insert(e.id.clone(), owner.clone());
                e.top.clone_from(&r.key);
            }
            if out.is_empty() { out = rows; } else { out.append(&mut rows); }
        }
        out
    }

    /// Problems the workspace met while opening or listing, each once.
    pub fn take_warnings(&mut self) -> Vec<String> {
        self.folders.iter_mut().chain(&mut self.loose).filter_map(|r| r.store.as_mut()).flat_map(|s| std::mem::take(&mut s.warnings)).collect()
    }
}

fn new_key() -> String { uuid::Uuid::new_v4().to_string() }

/// A disk's top or the home folder (`dir` canonical): never opened as a workspace.
// Canonicalization can turn a Windows SUBST drive root into an ordinary directory.
fn disk_root(dir: &Path) -> bool { dir.has_root() && dir.parent().is_none() }
fn disk_or_home(dir: &Path) -> bool { disk_root(dir) || dirs::home_dir().is_some_and(|h| canonical(&h) == dir) }

/// A folder the system keeps (`dir` canonical): its programs, settings and libraries.
fn system_folder(dir: &Path) -> bool {
    let system: &[&str] = if cfg!(windows) { &[r"C:\Windows", r"C:\Program Files", r"C:\Program Files (x86)", r"C:\ProgramData"] }
        else { &["/System", "/Library", "/Applications", "/usr", "/bin", "/sbin", "/etc", "/var", "/private", "/opt", "/dev", "/proc", "/sys", "/boot", "/tmp"] };
    system.iter().any(|s| { let s = canonical(Path::new(s)); dir == s })
        || dirs::home_dir().is_some_and(|h| [h.join("Library"), h.join("AppData")].iter().any(|l| dir == canonical(l)))
}

/// A folder too broad to open as a workspace: a disk's top, the home folder, or one the
/// system keeps (`TopFolders::check` says which).
pub fn too_broad(dir: &Path) -> bool {
    if disk_root(dir) { return true; }
    let dir = canonical(dir);
    disk_or_home(&dir) || system_folder(&dir)
}

/// Whether folder `path` is the library's location `legacy`, the default folder.
fn follows_default(path: &Path, legacy: &Path) -> bool { path == legacy || canonical(path) == canonical(legacy) }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Document, RichText};

    /// `name` inside a folder of its own (made, by its resolved path): a rename beside it stays in what's removed.
    fn tdir(name: &str) -> crate::vfs::TestDir {
        let d = crate::vfs::TestDir::inside(&format!("quiet-tops-{name}"), name);
        crate::vfs::create_dir_all(&d).unwrap();
        d.canonical()
    }
    fn dir(name: &str) -> crate::vfs::TestDir {
        let d = crate::vfs::TestDir::new(&format!("quiet-tops-{name}"));
        crate::vfs::create_dir_all(&d).unwrap();
        d
    }

    fn doc(t: &str) -> Document { Document { title: RichText::plain(t), ..Default::default() } }
    fn under(dir: &Path, rel: &str) -> PathBuf { crate::paths::resolve(rel, dir) }
    fn id_at(tops: &mut TopFolders, k: &str, rel: &str) -> Option<String> { tops.list().into_iter().find(|e| e.top == k && e.meta.rel == rel).map(|e| e.id) }

    #[test]
    fn workspace_is_a_library_of_its_own() {
        let (a, b) = (dir("a"), dir("b"));
        crate::vfs::write(b.join("note.md"), "# note\n").unwrap();
        let mut tops = TopFolders::transient();
        let ka = tops.switch_workspace(&a).unwrap();
        assert!(under(&a, ".quiet/format.json").fs_is_file());
        let made = tops.store(&ka).unwrap().create_from(&doc("in a")).unwrap();
        let list = tops.list();
        assert_eq!(list.iter().find(|e| e.id == made).unwrap().top, ka);
        assert_eq!(tops.owner(&made).as_deref(), Some(ka.as_str()));
        // The same folder again: already open.
        assert_eq!(tops.switch_workspace(&a), Err(AddError::Open(ka.clone())));
        assert_eq!(tops.switch_workspace(&a.join(".")), Err(AddError::Open(ka.clone())), "however written");
        // Switching away leaves the files untouched and switching back keeps the key and document id.
        let kb = tops.switch_workspace(&b).unwrap();
        assert!(a.join("in a.xml").fs_is_file() || a.join("in a.md").fs_is_file());
        assert_eq!(tops.list().iter().find(|e| e.title == "note").unwrap().top, kb);
        let back = tops.switch_workspace(&a).unwrap();
        assert_eq!(back, ka);
        assert!(tops.list().iter().any(|e| e.id == made && e.top == back), "same id after reopening");
    }

    #[test]
    fn a_folder_gone_from_the_disk_is_never_written_again() {
        let a = dir("gone");
        let mut tops = TopFolders::transient();
        let ka = tops.switch_workspace(&a).unwrap();
        let made = tops.store(&ka).unwrap().create_from(&doc("in a")).unwrap();
        // Moved away while open (in the Finder): the window finds it gone and closes its library.
        let moved = a.with_file_name(format!("{}-moved", a.file_name().unwrap().to_string_lossy()));
        crate::vfs::rename(&a, &moved).unwrap();
        tops.lose(&ka, "gone".into());
        assert!(tops.store(&ka).is_none(), "no library left to write with");
        // Whatever the app does meanwhile, nothing appears at the old path, not even an empty .quiet/.
        let _ = tops.list();
        tops.save().unwrap();
        tops.retry(&ka);
        assert!(tops.store(&ka).is_none() && !a.fs_exists(), "the folder is not made anew at its old path");
        assert!(!tops.list().iter().any(|e| e.top == ka), "its documents are not listed");
        // Back where it was: it opens again, as it was.
        crate::vfs::rename(&moved, &a).unwrap();
        tops.retry(&ka);
        assert!(tops.store(&ka).is_some());
        assert!(tops.list().iter().any(|e| e.id == made && e.top == ka));
    }

    #[test]
    fn workspace_switch_keeps_the_folder_keys_and_the_previous_store_on_failure() {
        let (a, b) = (dir("workspace-a"), dir("workspace-b"));
        let mut tops = TopFolders::transient();
        let ka = tops.switch_workspace(&a).unwrap();
        let id = tops.store(&ka).unwrap().create_from(&doc("in A")).unwrap();
        let kb = tops.switch_workspace(&b).unwrap();
        assert_eq!(tops.folders.len(), 1);
        assert!(tops.store(&ka).is_none());
        assert!(tops.switch_workspace(&b.join("unavailable")).is_err());
        assert_eq!(tops.first().unwrap().key, kb);
        assert_eq!(tops.switch_workspace(&a).unwrap(), ka);
        assert!(tops.list().iter().any(|entry| entry.id == id));
    }

    #[test]
    fn quick_notes_go_to_the_open_workspace() {
        let a = dir("qa");
        let mut tops = TopFolders::transient();
        let ka = tops.switch_workspace(&a).unwrap();
        let at = |tops: &TopFolders, chosen: &str| tops.quick_note_folder(chosen).map(|r| r.key.clone());
        assert_eq!(at(&tops, ""), Some(ka.clone()));
        assert_eq!(at(&tops, "gone"), Some(ka.clone()));
        tops.folders[0].store = None;
        assert_eq!(at(&tops, &ka), None, "none open: the empty state");
        assert!(TopFolders::default().quick_note_folder("").is_none());
    }

    #[test]
    fn renaming_the_default_folder_moves_the_default() {
        let d = dir("follows-default");
        let lib = d.join("Quiet.md");
        crate::vfs::create_dir_all(&lib).unwrap();
        assert!(follows_default(&lib, &lib) && follows_default(&lib.join("."), &lib), "the same folder, however written");
        assert!(!follows_default(&d.join("Other"), &lib));
    }

    #[test]
    fn a_run_keeps_the_folder_it_was_started_on_and_renames_others() {
        let (home_dir, other_dir) = (dir("started-on"), dir("added"));
        let (home, other) = (home_dir.join("lib"), other_dir.join("vault"));
        crate::vfs::create_dir_all(&home).unwrap();
        crate::vfs::create_dir_all(&other).unwrap();
        let mut tops = TopFolders::transient();
        let kh = tops.switch_workspace(&home).unwrap();
        assert!(!tops.can_rename_beside(&kh, Some(&home)) && !tops.can_rename_beside(&kh, Some(&home.join("."))), "the run's own folder, however written");
        assert!(tops.can_rename_beside(&kh, None), "an ordinary launch renames it");
        let ko = tops.switch_workspace(&other).unwrap();
        assert!(tops.can_rename_beside(&ko, Some(&home)), "a switched folder renames");
    }

    #[test]
    fn a_renamed_folder_keeps_its_key_ids_and_data() {
        let ra = dir("ra");
        let a = ra.join("a");
        crate::vfs::create_dir_all(&a).unwrap();
        let mut tops = TopFolders::transient();
        let ka = tops.switch_workspace(&a).unwrap();
        let id = tops.store(&ka).unwrap().create_from(&doc("kept")).unwrap();
        tops.store(&ka).unwrap().touch(&id);
        tops.list();
        let to = tops.rename(&ka, " renamed/root ").unwrap();
        assert_eq!(to.file_name().unwrap().to_str(), Some(crate::library_paths::file_name_for("renamed/root").as_str()), "the same name rules as a document's file");
        assert_ne!(to.file_name().unwrap(), "renamed/root");
        assert!(!a.fs_exists() && under(&to, ".quiet/format.json").fs_is_file(), "the folder itself moved");
        assert_eq!(tops.folder(&ka).unwrap().path, to);
        assert_eq!(tops.store(&ka).unwrap().top_dir(), to.as_path());
        let list = tops.list();
        let e = list.iter().find(|e| e.id == id).expect("same id after the rename");
        assert_eq!((e.top.as_str(), e.title.as_str()), (ka.as_str(), "kept"));
        assert!(e.meta.opened > 0, "this computer's 最近打开 still found by the key");
        assert!(tops.store_of(&id).unwrap().load(&id).is_ok());
        // Taken by a sibling, empty, or not open: the name stays.
        crate::vfs::create_dir_all(to.with_file_name("other")).unwrap();
        assert_eq!(tops.rename(&ka, "other"), Err(RenameError::Taken("other".into())));
        assert_eq!(tops.rename(&ka, "  "), Err(RenameError::Empty));
        assert_eq!(tops.rename("nope", "x"), Err(RenameError::Unavailable));
        assert_eq!(tops.folder(&ka).unwrap().path, to);
        // A change of case only is a rename of the same folder.
        let upper = tops.rename(&ka, &to.file_name().unwrap().to_string_lossy().to_uppercase()).unwrap();
        assert!(upper != to && upper.fs_is_dir() && tops.folder(&ka).unwrap().path == upper);
    }

    #[test]
    fn data_kept_by_path_moves_to_the_key_once() {
        let a = dir("adopt");
        let mut s = Store::open_top_folder(&a).unwrap();
        let id = s.create_from(&doc("one")).unwrap();
        s.touch(&id);
        s.list();
        s.recover_later(&doc("unsaved")).unwrap();
        drop(s);
        let key = new_key();
        let mut tops = TopFolders::open(vec![TopFolderEntry { key: key.clone(), path: a.to_path_buf(), bookmark: None, added: 0 }], true);
        let s = tops.store(&key).unwrap();
        assert_eq!(s.key(), key);
        let list = s.list();
        assert!(list.iter().any(|e| e.title == "unsaved (recovered copy)"), "the recovery copy kept by path comes back");
        assert!(list.iter().find(|e| e.id == id).unwrap().meta.opened > 0, "最近打开 kept by path is found");
        drop(tops);
        // Taken over once: the next launch neither restores nor loses anything.
        let mut tops = TopFolders::open(vec![TopFolderEntry { key: key.clone(), path: a.to_path_buf(), bookmark: None, added: 0 }], true);
        assert_eq!(tops.list().len(), 2);
        if let Some(d) = dirs::data_local_dir() { let _ = crate::vfs::remove_dir_all(under(&d, "quiet-md/recovery").join(&key)); }
    }

    /// A list written before the rename (`roots.json`, its `roots`) still reads.
    #[test]
    fn the_list_from_before_the_rename_reads() {
        let d = dir("old-list");
        let old = d.join("roots.json");
        crate::vfs::write(&old, r#"{"v":1,"roots":[{"key":"k1","path":"/tmp/a"}]}"#).unwrap();
        let v = TopFolders::read_list(&old).unwrap();
        assert_eq!((v.len(), v[0].key.as_str()), (1, "k1"));
    }

    #[test]
    fn a_disk_or_the_home_folder_is_never_added() {
        let mut tops = TopFolders::transient();
        let top = if cfg!(windows) { PathBuf::from(r"C:\") } else { PathBuf::from("/") };
        assert_eq!(tops.switch_workspace(&top), Err(AddError::TooBroad));
        if let Some(h) = dirs::home_dir() { assert_eq!(tops.check(&h), Err(AddError::TooBroad)); assert_eq!(tops.check(&h.join(".")), Err(AddError::TooBroad)); }
        assert!(tops.folders.is_empty());
        assert!(!AddError::TooBroad.to_string().is_empty());
    }

    #[test]
    fn a_folder_the_system_keeps_is_never_added() {
        let tops = TopFolders::transient();
        if cfg!(unix) {
            for d in ["/usr", "/etc/", "/private", "/Library", "/Applications"] { if Path::new(d).fs_is_dir() { assert_eq!(tops.check(Path::new(d)), Err(AddError::System), "{d}"); } }
            if let Some(h) = dirs::home_dir().map(|h| h.join("Library")).filter(|l| l.fs_is_dir()) { assert_eq!(tops.check(&h), Err(AddError::System)); }
        }
        assert!(tops.check(&dir("notes")).is_ok() && tops.folders.is_empty());
        assert_ne!(AddError::System.to_string(), AddError::TooBroad.to_string());
    }

    /// Renamed in the Finder: found by its inode where it turns up, the same id and pin.
    #[test]
    fn a_rename_in_the_finder_keeps_what_it_had() {
        if !cfg!(any(unix, windows)) { return; }
        let o = tdir("finder");
        crate::vfs::create_dir_all(o.join("inner")).unwrap();
        crate::vfs::write(under(&o, "inner/note.md"), "# note\n").unwrap();
        crate::vfs::write(o.join("top.md"), "# top\n").unwrap();
        let mut tops = TopFolders::transient();
        let k = tops.switch_workspace(&o).unwrap();
        let note = id_at(&mut tops, &k, "inner/note.md").unwrap();
        let top = id_at(&mut tops, &k, "top.md").unwrap();
        tops.store(&k).unwrap().set_pinned(&note, true).unwrap();
        tops.store(&k).unwrap().set_pinned(&top, true).unwrap();
        tops.list();
        crate::vfs::rename(under(&o, "inner/note.md"), under(&o, "inner/renamed.md")).unwrap();
        crate::vfs::rename(o.join("top.md"), under(&o, "inner/top.md")).unwrap();
        let list = tops.list();
        assert!(list.iter().find(|e| e.id == note).is_some_and(|e| e.meta.rel == "inner/renamed.md" && e.meta.pinned));
        assert!(list.iter().find(|e| e.id == top).is_some_and(|e| e.meta.rel == "inner/top.md" && e.meta.pinned), "moved into a folder too");
    }

    /// One workspace with `a.md` pinned and a folder `sub`, listed, then closed (the app quit).
    fn closed_with_a_pin() -> (crate::vfs::TestDir, String) {
        let o = tdir("again");
        crate::vfs::create_dir_all(o.join("sub")).unwrap();
        crate::vfs::write(o.join("a.md"), "# a\n\nfirst\n").unwrap();
        crate::vfs::write(o.join("sub").join("keep.md"), "# keep\n").unwrap();
        let mut tops = TopFolders::transient();
        let k = tops.switch_workspace(&o).unwrap();
        let a = id_at(&mut tops, &k, "a.md").unwrap();
        tops.store(&k).unwrap().set_pinned(&a, true).unwrap();
        // Saved by the app just before it quit: a new file (number) the table must know.
        let mut d = tops.store(&k).unwrap().load(&a).unwrap();
        d.blocks.push(crate::model::Block::new(crate::model::BlockKind::Text, RichText::plain("more")));
        tops.store(&k).unwrap().save(&a, &d).unwrap();
        (o, a)
    }
    /// The app started again: what it lists, by path.
    fn reopened(o: &Path) -> Vec<Entry> {
        let mut tops = TopFolders::transient();
        let k = tops.switch_workspace(o).unwrap();
        tops.list().into_iter().filter(|e| e.top == k).collect()
    }
    fn at<'a>(list: &'a [Entry], rel: &str) -> &'a Entry { list.iter().find(|e| e.meta.rel == rel).unwrap_or_else(|| panic!("{rel} not listed")) }
    /// This computer's table of the files' numbers, edited as `f` says (standing in for what a test cannot make happen).
    fn edit_table(o: &Path, a: &str, f: impl FnOnce(&mut crate::file_ids::FileId)) {
        let local = o.join(".quiet").join("local");
        let dev = crate::vfs::read_dir(&local).unwrap().flatten().next().unwrap().path();
        let p = dev.join("files.json");
        let mut t: crate::file_ids::Table = serde_json::from_slice(&crate::vfs::read(&p).unwrap()).unwrap();
        f(&mut t.files.get_mut(a).unwrap().id);
        crate::vfs::write(&p, serde_json::to_vec(&t).unwrap()).unwrap();
    }

    /// Renamed and moved in the Finder while the app was closed: the next start finds it by
    /// the table in `.quiet/local/`, the same id and pin.
    #[test]
    fn a_rename_while_closed_keeps_what_it_had() {
        if !cfg!(any(unix, windows)) { return; }
        let (o, a) = closed_with_a_pin();
        crate::vfs::rename(o.join("a.md"), o.join("sub").join("renamed.md")).unwrap();
        let list = reopened(&o);
        let e = at(&list, "sub/renamed.md");
        assert!(e.id == a && e.meta.pinned, "{e:?}");
        assert!(list.iter().all(|e| e.meta.rel != "a.md"));
    }

    /// The deleted file's number given to a new one (`edit_table` makes the table say so): not
    /// inherited, as it was made at another time. With the time it was made, it would be.
    #[test]
    fn a_number_used_again_is_not_inherited() {
        if !cfg!(any(unix, windows)) { return; }
        let (o, a) = closed_with_a_pin();
        crate::vfs::remove_file(o.join("a.md")).unwrap();
        crate::vfs::write(o.join("new.md"), "# new\n").unwrap();
        let now = crate::file_ids::of(&o.join("new.md"), &crate::vfs::metadata(o.join("new.md")).unwrap()).unwrap();
        edit_table(&o, &a, |f| { f.dev = now.dev; f.ino = now.ino; f.born = now.born.map(|b| b + 1_000_000_000); f.size = now.size; });
        let list = reopened(&o);
        assert!(at(&list, "new.md").id != a && !at(&list, "new.md").meta.pinned);
        assert!(list.iter().all(|e| e.id != a && !e.meta.pinned));
        // The same, made at the time it says: that is the file renamed, and it keeps the pin.
        let (o, a) = closed_with_a_pin();
        crate::vfs::rename(o.join("a.md"), o.join("moved.md")).unwrap();
        let now = crate::file_ids::of(&o.join("moved.md"), &crate::vfs::metadata(o.join("moved.md")).unwrap()).unwrap();
        edit_table(&o, &a, |f| { f.born = now.born; });
        let list = reopened(&o);
        assert!(at(&list, "moved.md").id == a && at(&list, "moved.md").meta.pinned);
    }

    /// Deleted, and a new file of the same name made elsewhere: a new file, nothing inherited.
    #[test]
    fn a_new_file_of_the_same_name_is_not_inherited() {
        let (o, a) = closed_with_a_pin();
        crate::vfs::remove_file(o.join("a.md")).unwrap();
        crate::vfs::write(o.join("sub").join("a.md"), "# a\n\nfirst\n").unwrap();
        let list = reopened(&o);
        assert!(at(&list, "sub/a.md").id != a && !at(&list, "sub/a.md").meta.pinned);
        assert!(list.iter().all(|e| !e.meta.pinned));
    }

    /// Moved to another disk and one with the same number brought in: another disk's file (the
    /// table says the number was on another `dev`), nothing inherited.
    #[test]
    fn a_file_from_another_disk_is_not_taken_for_one_renamed() {
        if !cfg!(any(unix, windows)) { return; }
        let (o, a) = closed_with_a_pin();
        crate::vfs::rename(o.join("a.md"), o.join("b.md")).unwrap();
        edit_table(&o, &a, |f| f.dev = f.dev.wrapping_add(1));
        let list = reopened(&o);
        assert!(at(&list, "b.md").id != a && !at(&list, "b.md").meta.pinned);
    }

    #[test]
    fn broad_folders_are_too_broad() {
        assert!(too_broad(Path::new("/")));
        if let Some(h) = dirs::home_dir() { assert!(too_broad(&h) && !too_broad(&h.join("Notes"))); }
        if cfg!(unix) { assert!(too_broad(Path::new("/usr")) && too_broad(Path::new("/etc/")) && !too_broad(&dir("narrow"))); }
    }

    #[test]
    fn a_missing_folder_is_listed_not_fatal() {
        let a = dir("gone");
        let entries = vec![TopFolderEntry { key: "k".into(), path: a.join("not-here"), bookmark: None, added: 0 }];
        let mut tops = TopFolders::open(entries, true);
        assert!(tops.folders[0].store.is_none() && tops.folders[0].error.is_some());
        assert!(!a.join("not-here").fs_exists(), "never made anew");
        assert!(tops.list().is_empty());
    }

    #[test]
    fn switch_workspace_reopens_lost_current_folder() {
        let a = dir("reopen-lost");
        let mut tops = TopFolders::transient();
        let key = tops.switch_workspace(&a).unwrap();
        tops.lose(&key, "文件夹不在原来的位置了".into());
        assert!(tops.folder(&key).unwrap().store.is_none());
        let reopened = tops.switch_workspace(&a).unwrap();
        assert_eq!(reopened, key);
        assert!(tops.folder(&key).unwrap().store.is_some());
        assert!(tops.folder(&key).unwrap().error.is_none());
    }
}
