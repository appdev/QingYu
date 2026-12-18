//! Where Quiet keeps its own files on this computer: settings, the folder list, logs, caches,
//! cloud sync's state. The system's app-data and cache folders, unless the program is portable
//! (#565): a `portable.txt` beside it (Windows' ZIP, a Scoop install) keeps all of that in a
//! `data` folder beside it instead, and nothing in %APPDATA% / %LOCALAPPDATA%.

use crate::vfs::PathExt;
use std::path::{Path, PathBuf};

/// The marker beside the program that makes it portable.
pub const MARKER: &str = "portable.txt";

/// `<program folder>/data` when the program is portable.
pub fn portable() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        if cfg!(test) { return None }
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        dir.join(MARKER).is_file().then(|| dir.join("data"))
    }).clone()
}

/// The system's local app data (`dirs::data_local_dir`), or the portable `data`.
pub fn data_local() -> Option<PathBuf> { portable().or_else(dirs::data_local_dir) }

/// The system's cache folder (`dirs::cache_dir`), or the portable `data/cache`.
pub fn cache() -> Option<PathBuf> { portable().map(|d| d.join("cache")).or_else(dirs::cache_dir) }

/// A short stable name for a library folder, for data kept about it elsewhere:
/// a lone `Store`'s (tests, `QUIET_MD_HOME`). A top-level folder's is its key in
/// `folders.json` instead, which a rename leaves alone (`Store::open_at_as`).
pub fn library_key(root: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut hash);
    format!("{:016x}", hash.finish())
}

/// The application data folder `local_file_for` uses; `root` empty: this
/// computer's. A scripted run with `QUIET_MD_HOME` gets a temporary one of
/// its own, by that home: its own device (`meta::device`), cloud session and
/// sync state, so a scratch home (the app's or the CLI's) is never this
/// computer, nor the same device as another scratch home.
pub(crate) fn local_base(root: &Path) -> PathBuf {
    let tmp = crate::vfs::temp_dir();
    if root.as_os_str().is_empty() && let Some(home) = std::env::var_os("QUIET_MD_HOME").filter(|h| !h.is_empty()) {
        let home = PathBuf::from(home);
        return tmp.join("quiet-md-local").join("homes").join(library_key(&home.fs_canonicalize().unwrap_or(home)));
    }
    if cfg!(test) || (!root.as_os_str().is_empty() && (root.starts_with(&tmp) || tmp.fs_canonicalize().is_ok_and(|t| root.starts_with(t)))) { tmp.join("quiet-md-local") }
    else { data_local().unwrap_or_else(crate::vfs::temp_dir).join("quiet-md") }
}

/// This computer's application data folder (`quiet-md/`), a temporary one
/// for tests and each scripted run's home (`QUIET_MD_HOME`): cloud sync keeps its state there.
pub fn local_data_dir() -> PathBuf { local_base(Path::new("")) }
