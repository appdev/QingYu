//! A file written into the library from outside (a model writing a note, say) joins it without
//! going away and back. One look for the whole app, whatever the number of windows (#497):
//! one watch over what all the windows show (`disk_watch`), each top-level folder's shape compared
//! once, and those that changed listed again once, off the main thread (`Workspace::relist`), for
//! every window to take. Each window's open document or 画板 is looked at for that window: a
//! clean editor takes in what another program (the `quiet` CLI, an agent drawing) wrote to it; a
//! file caught half written is read again next time. What changed goes to `on_external_change`.
use gpui::App;
use std::{cell::Cell, path::PathBuf};

/// A top-level folder whose files changed since the last look.
#[derive(Clone, Debug)]
#[allow(dead_code, reason = "read by what follows a change (`on_external_change`)")]
pub struct ChangedFolder {
    pub key: String,
    pub path: PathBuf,
    /// This app wrote into it since the last look (a save, a sync, an import, a move): the change
    /// may be its own. Only a hint: another program writing in the same couple of seconds looks
    /// the same, so compare `Changes::paths` with what the app wrote where that matters.
    pub wrote_here: bool,
}

/// What a look at the disk found changed.
#[derive(Clone, Debug, Default)]
pub struct Changes {
    /// The top-level folders listed again for it (every window's rows follow once that listing,
    /// off the main thread, is done).
    pub folders: Vec<ChangedFolder>,
    /// The files and folders the system reported under what the windows show, since the last
    /// change was passed on (resolved as the system writes them: /private/var for /var), by
    /// anyone, this app too. None when the system doesn't say which (`Watch::take_paths`).
    pub paths: Option<Vec<PathBuf>>,
    /// Documents open in a window that changed on disk and were read again there.
    pub open_files: Vec<PathBuf>,
}

/// Every external change, once for the app, after the windows took it in. The hook for what
/// follows a change made outside.
pub fn on_external_change(cx: &mut App, changes: &Changes, root: Option<&std::path::Path>, saved: fn(&App)) {
    #[cfg(feature = "devtools")]
    eprintln!("disk-poll: folders {:?}, open files {:?}, paths {:?}", changes.folders.iter().map(|f| (&f.key, f.wrote_here)).collect::<Vec<_>>(), changes.open_files, changes.paths.as_ref().map(Vec::len));
    if !sync_echo_active() && root.is_some_and(|r| external(r, changes)) { saved(cx); }
}

pub(crate) fn shared_path(root: &std::path::Path, path: &std::path::Path) -> bool {
    path.strip_prefix(root).is_ok_and(|p| fdl_core::library_files::synced(&p.to_string_lossy().replace('\\', "/")))
}

fn external(root: &std::path::Path, changes: &Changes) -> bool {
    // A relist also advances Store::writes. A named external edit still counts.
    if changes.folders.iter().any(|f| f.path == root && !f.wrote_here) || changes.open_files.iter().any(|p| p.starts_with(root)) { return true }
    let Some(paths) = changes.paths.as_ref().filter(|p| !p.is_empty()) else { return false };
    paths.iter().any(|p| shared_path(root, p)) || fdl_core::vfs::canonicalize(root).is_ok_and(|real| real != root && paths.iter().any(|p| shared_path(&real, p)))
}

fn sync_echo_active() -> bool { SYNC_ECHO_UNTIL.get().is_some_and(|until| web_time::Instant::now() < until) }

thread_local! { pub(crate) static RUNNING: Cell<bool> = const { Cell::new(false) }; }

/// A window shown again: look now.
pub fn poke() { crate::disk_watch::look_again(); }

thread_local! {
    static SYNC_ECHO_UNTIL: std::cell::Cell<Option<web_time::Instant>> = const { std::cell::Cell::new(None) };
}

/// 轻羽同步刚把远端改动落盘时调用：短窗口内忽略由此产生的 FSEvents 回声，避免无意义的二次同步。
#[cfg(not(target_family = "wasm"))]
pub fn suppress_sync_echo() {
    SYNC_ECHO_UNTIL.with(|t| t.set(Some(web_time::Instant::now() + std::time::Duration::from_secs(2))));
}

#[cfg(all(test, not(target_family = "wasm")))]
#[test]
fn external_writes_are_scoped_to_the_binding() {
    let path = PathBuf::from("notes");
    let mut changes = Changes { folders: vec![ChangedFolder { key: "k".into(), path: path.clone(), wrote_here: false }], ..Default::default() };
    assert!(external(&path, &changes));
    assert!(!external(&PathBuf::from("other"), &changes));
    changes.folders[0].wrote_here = true;
    assert!(!external(&path, &changes));
    changes.paths = Some(vec![path.join("external.md")]);
    assert!(external(&path, &changes));
    assert!(shared_path(&path, &path.join(".quiet/meta/dev/01.json")));
    assert!(shared_path(&path, &path.join("table.sqlite")));
    assert!(!shared_path(&path, &path.join(".quiet/local/state.json")));
    suppress_sync_echo();
    assert!(sync_echo_active());
    SYNC_ECHO_UNTIL.set(None);
}
