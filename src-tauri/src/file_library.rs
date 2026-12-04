use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
#[cfg(feature = "app")]
use tauri::{Manager, State};
use uuid::Uuid;

type Result<T> = std::result::Result<T, String>;
#[derive(Debug, Serialize)]
#[serde(tag = "code", content = "message", rename_all = "snake_case")]
pub enum NoteSaveError {
    Conflict(String),
    Failure(String),
}

impl From<String> for NoteSaveError {
    fn from(message: String) -> Self {
        Self::Failure(message)
    }
}

impl From<&str> for NoteSaveError {
    fn from(message: &str) -> Self {
        Self::Failure(message.into())
    }
}

impl From<NoteSaveError> for String {
    fn from(error: NoteSaveError) -> Self {
        match error {
            NoteSaveError::Conflict(message) | NoteSaveError::Failure(message) => message,
        }
    }
}

const META: &str = ".qingyu";
const INDEX: &str = ".qingyu/library.json";
const JOURNAL: &str = ".qingyu/transaction.json";
#[cfg(any(feature = "server", all(feature = "app", desktop)))]
pub mod api;
pub(crate) mod assets;
pub(crate) mod attachments;
#[cfg(any(feature = "app", test))]
pub(crate) mod card_preview;
pub(crate) mod commands;
pub(crate) mod external;
pub(crate) mod folders;
pub(crate) mod history;
pub(crate) mod note_links;
#[cfg(any(feature = "app", feature = "server"))]
pub(crate) mod remote_image;
#[cfg_attr(not(feature = "app"), allow(dead_code))]
pub(crate) mod search;
pub(crate) mod storage_usage;
#[cfg(any(feature = "app", test))]
pub(crate) mod summary;
#[cfg(any(feature = "app", feature = "server", test))]
pub(crate) mod thumbnails;
#[cfg(feature = "app")]
pub(crate) mod workspace;

#[must_use = "请持有守卫，直到受锁保护的操作完成"]
struct FileLock(fs::File);

impl Drop for FileLock {
    fn drop(&mut self) {
        // 子进程在 exec 前可能仍持有 fork 时继承的文件描述符，因此要在关闭文件前显式解锁。
        #[cfg(target_os = "android")]
        {
            use std::os::fd::AsRawFd;
            unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
        }
        #[cfg(not(target_os = "android"))]
        let _ = self.0.unlock();
    }
}

fn try_lock(file: fs::File) -> std::result::Result<FileLock, fs::TryLockError> {
    try_lock_file(&file)?;
    Ok(FileLock(file))
}

fn try_lock_file(file: &fs::File) -> std::result::Result<(), fs::TryLockError> {
    #[cfg(target_os = "android")]
    {
        use std::os::fd::AsRawFd;
        // Rust 1.96's std file locks do not support Android yet.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        return Err(if error.kind() == io::ErrorKind::WouldBlock {
            fs::TryLockError::WouldBlock
        } else {
            fs::TryLockError::Error(error)
        });
    }
    #[cfg(not(target_os = "android"))]
    file.try_lock()
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct Folder {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub path: String,
}
#[derive(Clone, Copy, Serialize, Deserialize, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ShareStatus {
    #[default]
    Unshared,
    Shared,
}
/// 分享状态只记在元数据里，不写进正文。服务端才是准的，这里是本机缓存。
#[derive(Clone, Serialize, Deserialize, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NoteShare {
    #[serde(default)]
    pub status: ShareStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub id: String,
    pub folder_id: String,
    pub source: String,
    pub created_at: f64,
    pub updated_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub trashed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_of: Option<String>,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<NoteShare>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_title: Option<String>,
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Library {
    pub version: u8,
    pub folders: Vec<Folder>,
    pub notes: Vec<Note>,
    pub active_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<serde_json::Value>,
}
#[derive(Serialize, Deserialize)]
struct Index {
    generation: u64,
    library: Library,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind")]
enum Operation {
    Create {
        path: String,
        bytes: Vec<u8>,
        staged: String,
        modified: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        identity: Option<[u64; 2]>,
    },
    Move {
        from: String,
        to: String,
        bytes: Vec<u8>,
    },
    Purge {
        from: String,
        staged: String,
        bytes: Vec<u8>,
    },
    Write {
        path: String,
        before: Vec<u8>,
        after: Vec<u8>,
        modified: f64,
    },
    Asset(assets::AssetOperation),
}
#[derive(Serialize, Deserialize)]
struct Transaction {
    generation: u64,
    operations: Vec<Operation>,
    #[serde(default)]
    asset_sync: bool,
}
#[derive(Serialize)]
pub struct Snapshot {
    pub library: Library,
    pub root: String,
    pub revision: u64,
    pub trashed_folders: Vec<String>,
}
#[derive(Clone)]
pub struct DiskLibrary {
    pub(crate) root: PathBuf,
    pub data: Library,
    pub(crate) revision: u64,
    bytes: HashMap<String, Vec<u8>>,
    folder_identities: HashMap<String, [u64; 2]>,
    index_stamp: StampCell,
    disk_state: Option<DiskState>,
    search_index: search::SearchIndex,
}
/// 上次读盘或自己写盘后看到的笔记目录：每个笔记文件的指纹，加上文件夹列表。
/// 监听到变化时先按它用 stat 核对，都没变就不用把所有笔记重读一遍。
#[derive(Clone, PartialEq, Default, Debug)]
struct DiskState {
    directories: Vec<PathBuf>,
    trashed_folders: Vec<String>,
    files: HashMap<String, IndexStamp>,
}
/// library.json 写完后的文件指纹。每次写入都会换成新文件，inode 和 ctime 必然变化，
/// 指纹没变就说明没有别的实例动过它，提交前不用再读一遍整份索引核对版本。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct IndexStamp {
    identity: [u64; 2],
    len: u64,
    changed: [i64; 2],
}
/// 写索引时在 `&self` 里记下指纹；命令要跨线程，所以用锁而不是 Cell。
#[derive(Default)]
struct StampCell(Mutex<Option<IndexStamp>>);
impl StampCell {
    fn get(&self) -> Option<IndexStamp> {
        *self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
    fn set(&self, stamp: Option<IndexStamp>) {
        *self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = stamp;
    }
}
impl Clone for StampCell {
    fn clone(&self) -> Self {
        Self(Mutex::new(self.get()))
    }
}
fn index_stamp(path: &Path) -> Option<IndexStamp> {
    metadata_stamp(&fs::metadata(path).ok()?)
}
// ctime 由系统维护，改内容、改名、改时间戳都会变，比修改时间可靠。
fn metadata_stamp(meta: &fs::Metadata) -> Option<IndexStamp> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(IndexStamp {
            identity: [meta.dev(), meta.ino()],
            len: meta.len(),
            changed: [meta.ctime(), meta.ctime_nsec()],
        })
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}
/// 保存正文的结果：窗口里的版本还是最新的就只回传这一篇，否则回整份快照。
#[cfg_attr(not(feature = "app"), allow(dead_code))]
#[derive(Serialize)]
#[serde(untagged)]
pub enum SavedNote {
    Note {
        root: String,
        revision: u64,
        note: Note,
    },
    Snapshot(Snapshot),
}
#[cfg(feature = "app")]
#[derive(Default)]
pub struct FileLibrary(
    pub std::sync::Arc<Mutex<Option<DiskLibrary>>>,
    #[cfg(desktop)] Mutex<Option<external::Watch>>,
);
pub(crate) struct Imported {
    bytes: Vec<u8>,
    from: PathBuf,
}

fn now() -> f64 {
    millis(SystemTime::now())
}
fn millis(time: SystemTime) -> f64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as f64
}
fn id() -> String {
    Uuid::new_v4().to_string()
}
fn unique_folder_path(
    root: &Path,
    directory: &str,
    occupied: &HashSet<String>,
) -> Result<String> {
    for n in 1..10_000 {
        let candidate = format!("{directory} {n}");
        if !occupied.contains(&candidate.to_lowercase()) && !checked(root, &candidate)?.exists() {
            return Ok(candidate);
        }
    }
    Err(format!("无法为文件夹「{directory}」分配唯一路径"))
}

fn rebase_folder_path(directory: &str, remapped: &[(String, String)]) -> String {
    let mut current = directory.to_string();
    for (from, to) in remapped {
        let prefix = format!("{from}/");
        if current.len() > prefix.len()
            && current.is_char_boundary(prefix.len())
            && current[..prefix.len()].eq_ignore_ascii_case(&prefix)
        {
            current = format!("{to}/{}", &current[prefix.len()..]);
        }
    }
    current
}

fn file_library_folder_leaf(directory: &str) -> String {
    Path::new(directory)
        .file_name()
        .map(|n| n.to_string_lossy().replace(':', "/"))
        .unwrap_or_else(|| directory.to_string())
}

fn remove_dir_if_empty(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    let mut ds_store = None;
    for entry in entries {
        let Ok(entry) = entry else {
            return;
        };
        if entry.file_name() == ".DS_Store"
            && entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            ds_store = Some(entry.path());
            continue;
        }
        return;
    }
    if let Some(file) = ds_store {
        let _ = fs::remove_file(file);
    }
    let _ = fs::remove_dir(path);
}

fn error(error: impl std::fmt::Display) -> String {
    format!("本地文件操作失败：{error}")
}
fn validate(library: &Library) -> Result<()> {
    let mut folders = HashSet::new();
    let mut notes = HashSet::new();
    if library.version != 1 || library.folders.is_empty() {
        return Err("笔记库格式无效，未覆盖原有文件".into());
    }
    for folder in &library.folders {
        if folder.id.is_empty()
            || folder.id.len() > 500
            || folder.name.trim().is_empty()
            || !folders.insert(&folder.id)
        {
            return Err("文件夹元数据无效，未覆盖原有文件".into());
        }
    }
    for note in &library.notes {
        if note.id.is_empty()
            || note.id.len() > 500
            || !notes.insert(&note.id)
            || !folders.contains(&note.folder_id)
            || note
                .follow_title
                .as_ref()
                .is_some_and(|title| title.len() > 500 || title.chars().any(char::is_control))
            || [note.created_at, note.updated_at]
                .iter()
                .any(|n| !n.is_finite() || *n < 0. || *n > 8_640_000_000_000_000.)
        {
            return Err("笔记元数据无效，未覆盖原有文件".into());
        }
    }
    Ok(())
}
fn allowed(path: &Path) -> bool {
    path.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|x| ["md", "markdown", "txt"].contains(&x.to_lowercase().as_str()))
}
fn trash_note_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("Trash/") else {
        return false;
    };
    let allowed_names = |path: &str| {
        path.split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.'))
    };
    allowed(Path::new(path))
        && if let Some(nested) = rest.strip_prefix(".folders/") {
            nested.contains('/') && allowed_names(nested)
        } else {
            !rest.contains('/') && allowed_names(rest)
        }
}
fn name(title: &str) -> Result<String> {
    let value = title
        .trim_matches(|c: char| c.is_whitespace() && c != '\n' && c != '\r')
        .replace(':', "-")
        .replace('/', ":");
    if value.chars().any(|c| c.is_control())
        || value.starts_with('.')
        || cfg!(windows) && value.contains('\\')
    {
        return Err("文件名称不能以点开头，或包含换行、反斜杠及控制字符".into());
    }
    Ok(value)
}
fn display_title(path: &str) -> String {
    let stem = Path::new(path)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    if Uuid::parse_str(&stem).is_ok() {
        "无标题".into()
    } else {
        stem.replace(':', "/")
    }
}
fn relative(folder: &str, filename: &str) -> String {
    if folder.is_empty() {
        filename.into()
    } else {
        format!("{folder}/{filename}")
    }
}
fn checked(root: &Path, value: &str) -> Result<PathBuf> {
    if value.is_empty()
        || Path::new(value)
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("笔记文件路径无效".into());
    }
    let path = root.join(value);
    let mut current = root.to_path_buf();
    for part in Path::new(value).components() {
        current.push(part);
        if fs::symlink_metadata(&current).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err("请直接选择真实文件夹，不能写入符号链接".into());
        }
    }
    Ok(path)
}
fn atomic(path: &Path, bytes: &[u8], existing: bool) -> Result<()> {
    let mut temporary =
        tempfile::NamedTempFile::new_in(path.parent().ok_or("文件路径无效")?).map_err(error)?;
    temporary.write_all(bytes).map_err(error)?;
    // 先把旧文件的属性抄过来再落盘，一次 fsync 同时带上内容和属性。
    if existing {
        copy_metadata(path, temporary.path())?;
    }
    temporary.as_file().sync_all().map_err(error)?;
    if existing {
        exchange(temporary.path(), path).map_err(error)?;
    } else {
        temporary.persist_noclobber(path).map_err(error)?;
    }
    Ok(())
}
fn copy_metadata(from: &Path, to: &Path) -> Result<()> {
    #[cfg(target_vendor = "apple")]
    {
        use std::os::darwin::fs::FileTimesExt;
        use std::os::unix::ffi::OsStrExt;
        let created = fs::metadata(from)
            .map_err(error)?
            .created()
            .map_err(error)?;
        let target_file = fs::File::open(to).map_err(error)?;
        unsafe extern "C" {
            fn copyfile(
                from: *const std::ffi::c_char,
                to: *const std::ffi::c_char,
                state: *mut std::ffi::c_void,
                flags: u32,
            ) -> i32;
        }
        let from = std::ffi::CString::new(from.as_os_str().as_bytes()).map_err(error)?;
        let to = std::ffi::CString::new(to.as_os_str().as_bytes()).map_err(error)?;
        // Preserve file metadata (COPYFILE_METADATA) when replacing an existing file.
        if unsafe { copyfile(from.as_ptr(), to.as_ptr(), std::ptr::null_mut(), 7) } != 0 {
            return Err(error(io::Error::last_os_error()));
        }
        target_file
            .set_times(fs::FileTimes::new().set_created(created))
            .map_err(error)?;
    }
    #[cfg(not(target_vendor = "apple"))]
    fs::set_permissions(to, fs::metadata(from).map_err(error)?.permissions()).map_err(error)?;
    Ok(())
}
// Like Note.swapExistingFile: both paths must still exist at the instant of replacement.
#[cfg(unix)]
fn exchange(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let a = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let b = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    #[cfg(target_vendor = "apple")]
    let result = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) };
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
#[cfg(windows)]
fn exchange(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let a: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let b: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::ReplaceFileW(
            b.as_ptr(),
            a.as_ptr(),
            std::ptr::null(),
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
fn modified(path: &Path, millis: f64) -> Result<()> {
    if !millis.is_finite() || millis < 0.0 || millis > 8_640_000_000_000_000.0 {
        return Err("笔记时间无效".into());
    }
    if fs::metadata(path)
        .and_then(|meta| meta.modified())
        .is_ok_and(|time| self::millis(time) == millis)
    {
        return Ok(());
    }
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .access_mode(0x0100)
            .open(path)
            .map_err(error)?
    };
    #[cfg(not(windows))]
    let file = fs::File::open(path).map_err(error)?;
    file.set_times(
        fs::FileTimes::new()
            .set_modified(UNIX_EPOCH + std::time::Duration::from_millis(millis as u64)),
    )
    .map_err(error)
}
fn move_exclusive(from: &Path, to: &Path) -> Result<()> {
    if from == to {
        return Ok(());
    }
    #[cfg(target_vendor = "apple")]
    {
        use std::os::unix::ffi::OsStrExt;
        let a = std::ffi::CString::new(from.as_os_str().as_bytes()).map_err(error)?;
        let b = std::ffi::CString::new(to.as_os_str().as_bytes()).map_err(error)?;
        let result = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) };
        if result == 0 {
            return Ok(());
        }
        // APFS case-only names refer to the same file; normal rename keeps the spelling.
        if from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase()
            && same_file(from, to)
        {
            return fs::rename(from, to).map_err(error);
        }
        return Err(error(io::Error::last_os_error()));
    }
    #[cfg(target_os = "android")]
    {
        use std::os::unix::ffi::OsStrExt;
        let from = std::ffi::CString::new(from.as_os_str().as_bytes()).map_err(error)?;
        let to = std::ffi::CString::new(to.as_os_str().as_bytes()).map_err(error)?;
        // Android's app sandbox forbids hard links, including links within app data.
        if unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        } == 0
        {
            return Ok(());
        }
        return Err(error(io::Error::last_os_error()));
    }
    #[cfg(not(any(target_vendor = "apple", target_os = "android")))]
    {
        if from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase()
            && same_file(from, to)
        {
            return fs::rename(from, to).map_err(error);
        }
        fs::hard_link(from, to).map_err(error)?;
        if let Err(reason) = fs::remove_file(from) {
            let _ = fs::remove_file(to);
            return Err(error(reason));
        }
        Ok(())
    }
}
fn same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(a), Ok(b)) = (fs::metadata(a), fs::metadata(b)) {
            return a.dev() == b.dev() && a.ino() == b.ino();
        }
    }
    #[cfg(windows)]
    {
        return fs::canonicalize(a)
            .ok()
            .zip(fs::canonicalize(b).ok())
            .is_some_and(|(a, b)| a == b);
    }
    false
}
fn file_identity(path: &Path) -> Option<[u64; 2]> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(path).ok().map(|m| [m.dev(), m.ino()])
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}
fn decode(bytes: &[u8]) -> (String, bool) {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return (text.into(), false);
    }
    if let Some((encoding, skip)) = encoding_rs::Encoding::for_bom(bytes) {
        let (text, bad) = encoding.decode_without_bom_handling(&bytes[skip..]);
        return (text.into_owned(), bad);
    }
    let mut valid = 0;
    let mut invalid = 0;
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(text) => {
                valid += text.chars().filter(|c| !c.is_ascii()).count();
                break;
            }
            Err(e) => {
                valid += std::str::from_utf8(&rest[..e.valid_up_to()])
                    .unwrap()
                    .chars()
                    .filter(|c| !c.is_ascii())
                    .count();
                invalid += 1;
                rest = &rest
                    [e.valid_up_to() + e.error_len().unwrap_or(rest.len() - e.valid_up_to())..];
            }
        }
    }
    if valid > 0 && valid >= 4 * invalid {
        return (String::from_utf8_lossy(bytes).into_owned(), true);
    }
    let mut detector = chardetng::EncodingDetector::new();
    detector.feed(bytes, true);
    let encoding = detector.guess(None, true);
    let (text, bad) = encoding.decode_without_bom_handling(bytes);
    (text.into_owned(), bad || valid > 0 && valid >= invalid)
}
fn unique(
    root: &Path,
    folder: &str,
    title: &str,
    ext: &str,
    occupied: &mut HashSet<String>,
    intent: &str,
) -> Result<String> {
    use unicode_segmentation::UnicodeSegmentation;
    let raw = name(title)?;
    let raw = if raw.is_empty() {
        Uuid::new_v4().to_string().to_uppercase()
    } else {
        raw
    };
    static COPY_NUMBER_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let regex = COPY_NUMBER_RE.get_or_init(|| regex::Regex::new(r"(.+)\s(\d)+").unwrap());
    let mut current = raw.clone();
    let mut number = 0;
    loop {
        let candidate = format!("{current}.{ext}");
        let path = relative(folder, &candidate);
        if !occupied.contains(&path.to_lowercase())
            && fs::symlink_metadata(root.join(&path)).is_err()
        {
            checked(root, &path)?;
            occupied.insert(path.to_lowercase());
            return Ok(path);
        }
        number += 1;
        if intent == "import" {
            current = if number == 1 {
                format!("{raw} Copy")
            } else {
                format!("{raw} Copy {number}")
            };
        } else {
            // Measure length in UTF-16 units for compatibility with platform range offsets.
            let limit = current.graphemes(true).count();
            let mut units = 0;
            let prefix: String = current
                .chars()
                .take_while(|c| {
                    units += c.len_utf16();
                    units <= limit
                })
                .collect();
            let base = regex
                .captures(&prefix)
                .and_then(|c| c.get(1))
                .map_or(current.as_str(), |m| m.as_str());
            current = name(&format!("{base} {number}"))?;
        }
    }
}

fn duplicate_name(root: &Path, folder: &str, original: &str, ext: &str) -> String {
    let base = original
        .strip_suffix(" Copy")
        .or_else(|| original.split_once(" Copy ").map(|p| p.0))
        .unwrap_or(original);
    let mut number = 1;
    loop {
        let candidate = if number == 1 {
            format!("{base} Copy")
        } else {
            format!("{base} Copy {number}")
        };
        if !root
            .join(relative(folder, &format!("{candidate}.{ext}")))
            .exists()
        {
            return candidate;
        }
        number += 1;
    }
}

impl Operation {
    fn check(&self, root: &Path) -> Result<()> {
        match self {
            Self::Create { path, .. } => {
                if checked(root, path)?.exists() {
                    return Err("目标文件已存在，未覆盖".into());
                }
            }
            Self::Write {
                path,
                before: expected,
                ..
            }
            | Self::Move {
                from: path,
                bytes: expected,
                ..
            }
            | Self::Purge {
                from: path,
                bytes: expected,
                ..
            } => {
                if fs::read(checked(root, path)?).map_err(error)? != *expected {
                    return Err("磁盘文件已被外部修改，未覆盖，请重新读取笔记文件夹".into());
                }
                if matches!(self, Self::Write { .. })
                    && fs::metadata(checked(root, path)?)
                        .map_err(error)?
                        .permissions()
                        .readonly()
                {
                    return Err("文件为只读状态，未覆盖".into());
                }
            }
            Self::Asset(asset) => asset.check(root)?,
        }
        Ok(())
    }
    fn apply(&self, root: &Path) -> Result<()> {
        self.check(root)?;
        match self {
            Self::Create {
                path,
                bytes,
                staged,
                modified: time,
                ..
            } => {
                let path = checked(root, path)?;
                let stage = checked(root, staged)?;
                if fs::read(&stage).map_err(error)? != *bytes {
                    return Err("暂存笔记内容发生变化，已停止提交".into());
                }
                #[cfg(target_os = "android")]
                move_exclusive(&stage, &path)?;
                #[cfg(not(target_os = "android"))]
                fs::hard_link(stage, &path).map_err(error)?;
                modified(&path, *time)
            }
            Self::Move { from, to, bytes }
            | Self::Purge {
                from,
                staged: to,
                bytes,
            } => {
                let from = checked(root, from)?;
                let to = checked(root, to)?;
                if fs::read(&from).map_err(error)? != *bytes {
                    return Err("磁盘文件已被外部修改，未覆盖，请重新打开笔记库".into());
                }
                move_exclusive(&from, &to)
            }
            Self::Write {
                path,
                before,
                after,
                modified: time,
            } => {
                let path = checked(root, path)?;
                if fs::read(&path).map_err(error)? != *before {
                    return Err("磁盘文件已被外部修改，未覆盖，请重新打开笔记库".into());
                }
                atomic(&path, after, true)?;
                modified(&path, *time)
            }
            Self::Asset(asset) => asset.apply(root),
        }
    }
    fn undo(&self, root: &Path) -> Result<()> {
        match self {
            Self::Create {
                path,
                staged,
                identity,
                ..
            } => {
                let path = checked(root, path)?;
                if path.exists()
                    && (same_file(&path, &checked(root, staged)?)
                        || identity.is_some() && file_identity(&path) == *identity)
                {
                    fs::remove_file(path).map_err(error)?;
                }
                Ok(())
            }
            Self::Move { from, to, bytes }
            | Self::Purge {
                from,
                staged: to,
                bytes,
            } => {
                let from = checked(root, from)?;
                let to = checked(root, to)?;
                if same_file(&from, &to) {
                    fs::rename(&to, &from).map_err(error)?;
                } else if !from.exists() && to.exists() {
                    if fs::read(&to).map_err(error)? != *bytes {
                        return Err("恢复时发现外部修改，已保留文件和事务日志".into());
                    }
                    move_exclusive(&to, &from)?;
                } else if from.exists() && to.exists() {
                    return Err("恢复路径被其他文件占用，已保留文件和事务日志".into());
                }
                Ok(())
            }
            Self::Write {
                path,
                before,
                after,
                ..
            } => {
                let path = checked(root, path)?;
                let current = fs::read(&path).map_err(error)?;
                if current == *after {
                    atomic(&path, before, true)
                } else if current == *before {
                    Ok(())
                } else {
                    Err("恢复时发现外部修改，已保留文件和事务日志".into())
                }
            }
            Self::Asset(asset) => asset.undo(root),
        }
    }
    fn cleanup(&self, root: &Path) -> Result<()> {
        if let Self::Asset(asset) = self {
            return asset.cleanup(root);
        }
        if let Self::Create { staged, .. } = self {
            let path = checked(root, staged)?;
            if path.exists() {
                fs::remove_file(path).map_err(error)?;
            }
        }
        if let Self::Purge { staged, bytes, .. } = self {
            let path = checked(root, staged)?;
            if path.exists() {
                if fs::read(&path).map_err(error)? != *bytes {
                    return Err("待清理文件已变化，已保留文件和事务日志".into());
                }
                fs::remove_file(path).map_err(error)?;
            }
        }
        Ok(())
    }
}

impl DiskLibrary {
    pub fn open(root: PathBuf, seed: Option<Library>) -> Result<Self> {
        Self::open_inner(root, seed, false)
    }

    #[cfg(feature = "app")]
    fn open_for_app(root: PathBuf, seed: Option<Library>) -> Result<Self> {
        Self::open_inner(root, seed, true)
    }

    fn open_inner(root: PathBuf, seed: Option<Library>, create_starter: bool) -> Result<Self> {
        fs::create_dir_all(&root).map_err(error)?;
        let root = fs::canonicalize(root).map_err(error)?;
        let meta = checked(&root, META)?;
        fs::create_dir_all(meta).map_err(error)?;
        let scan_lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(checked(&root, ".qingyu/write.lock")?)
            .map_err(error)?;
        let scan_lock =
            try_lock(scan_lock).map_err(|_| "笔记库正在被另一实例写入，请稍后重试".to_string())?;
        folders::recover(&root)?;
        let index_path = checked(&root, INDEX)?;
        let journal = checked(&root, JOURNAL)?;
        let mut index = if index_path.exists() {
            Some(
                serde_json::from_slice::<Index>(&fs::read(&index_path).map_err(error)?)
                    .map_err(error)?,
            )
        } else {
            None
        };
        if let Some(index) = &index {
            validate(&index.library)?;
        }
        if journal.exists() {
            let transaction: Transaction =
                serde_json::from_slice(&fs::read(&journal).map_err(error)?).map_err(error)?;
            let previous = index.as_ref().map_or(0, |index| index.generation);
            if transaction.generation == 0
                || (transaction.generation != previous
                    && transaction.generation != previous.saturating_add(1))
            {
                return Err("事务版本与笔记库不匹配，已保留原文件，请检查事务日志".into());
            }
            for operation in &transaction.operations {
                let note_path = |path: &str| -> Result<()> {
                    checked(&root, path)?;
                    if transaction.asset_sync
                        && (assets::valid_path(path)
                            || assets::trash_path(path)
                            || path == assets::placeholders::INDEX_PATH)
                    {
                        return Ok(());
                    }
                    if !allowed(Path::new(path))
                        || Path::new(path)
                            .components()
                            .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
                    {
                        return Err("恢复日志中的笔记路径无效，未修改文件".into());
                    }
                    Ok(())
                };
                match operation {
                    Operation::Create { path, staged, .. } => {
                        note_path(path)?;
                        let token = staged
                            .strip_prefix(".qingyu/staged-")
                            .ok_or("恢复日志中的暂存路径无效")?;
                        if Uuid::parse_str(token).is_err() {
                            return Err("恢复日志中的暂存文件无效".into());
                        }
                        checked(&root, staged)?;
                    }
                    Operation::Move { from, to, .. } => {
                        note_path(from)?;
                        note_path(to)?;
                    }
                    Operation::Purge { from, staged, .. } => {
                        if !trash_note_path(from) && !history::version_path(from) {
                            return Err("永久删除事务的来源路径无效".into());
                        }
                        checked(&root, from)?;
                        let token = staged
                            .strip_prefix(".qingyu/staged-")
                            .ok_or("永久删除暂存路径无效")?;
                        Uuid::parse_str(token).map_err(error)?;
                        checked(&root, staged)?;
                    }
                    Operation::Write { path, .. } => note_path(path)?,
                    Operation::Asset(asset) if transaction.asset_sync => asset.validate(&root)?,
                    Operation::Asset(_) => return Err("恢复日志中的附件事务无效".into()),
                }
            }
            if index
                .as_ref()
                .is_none_or(|index| index.generation != transaction.generation)
            {
                for operation in transaction.operations.iter().rev() {
                    operation.undo(&root)?;
                }
            }
            for operation in &transaction.operations {
                operation.cleanup(&root)?;
            }
            fs::remove_file(&journal).map_err(error)?;
        }
        assets::reap_stages(&root)?;
        let empty = Library {
            version: 1,
            folders: vec![Folder {
                id: "default".into(),
                name: "备忘录".into(),
                path: String::new(),
            }],
            notes: vec![],
            active_id: String::new(),
            sync: None,
        };
        let generation = index.as_ref().map_or(0, |index| index.generation);
        let mut store = Self {
            root,
            data: index
                .take()
                .map_or_else(|| empty.clone(), |index| index.library),
            revision: generation,
            bytes: HashMap::new(),
            folder_identities: HashMap::new(),
            index_stamp: Default::default(),
            disk_state: None,
            search_index: Default::default(),
        };
        store.scan()?;
        if store.revision == 0 {
            if let Some(seed) = seed {
                let backup = checked(&store.root, ".qingyu/localStorage-backup.json")?;
                if !backup.exists() {
                    atomic(
                        &backup,
                        &serde_json::to_vec_pretty(&seed).map_err(error)?,
                        false,
                    )?;
                }
                let mut merged = seed;
                for folder in &merged.folders {
                    let expected = if folder.id == "default" {
                        String::new()
                    } else {
                        name(&folder.name)?
                    };
                    if let Some(existing) =
                        store.data.folders.iter_mut().find(|f| f.path == expected)
                    {
                        let previous = existing.id.clone();
                        existing.id = folder.id.clone();
                        for note in &mut store.data.notes {
                            if note.folder_id == previous {
                                note.folder_id = folder.id.clone();
                            }
                        }
                    }
                }
                let known: HashSet<_> = merged.folders.iter().map(|f| f.id.clone()).collect();
                merged.folders.extend(
                    store
                        .data
                        .folders
                        .iter()
                        .filter(|f| !known.contains(&f.id))
                        .cloned(),
                );
                merged.notes.extend(store.data.notes.clone());
                drop(scan_lock);
                store.commit(merged, "migration")?;
            } else if create_starter && store.data.notes.is_empty() {
                drop(scan_lock);
                store.commit(starter_library(), "starter")?;
            } else {
                store.persist_index(&store.data, 1)?;
                store.revision = 1;
            }
        } else {
            store.revision += 1;
            store.persist_index(&store.data, store.revision)?;
        }
        Ok(store)
    }
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            library: self.data.clone(),
            root: self.root.to_string_lossy().into(),
            revision: self.revision,
            trashed_folders: folders::trashed_folders(&self.root),
        }
    }
    fn persist_index(&self, library: &Library, generation: u64) -> Result<()> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct NoteMetaRef<'a> {
            id: &'a str,
            folder_id: &'a str,
            source: &'static str,
            created_at: f64,
            updated_at: f64,
            #[serde(skip_serializing_if = "Option::is_none")]
            title: Option<&'a str>,
            pinned: bool,
            trashed: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            conflict_of: Option<&'a str>,
            path: &'a str,
            read_only: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            filename: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            share: Option<&'a NoteShare>,
            #[serde(skip_serializing_if = "Option::is_none")]
            follow_title: Option<&'a str>,
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct LibraryRef<'a> {
            version: u8,
            folders: &'a [Folder],
            notes: Vec<NoteMetaRef<'a>>,
            active_id: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            sync: Option<&'a serde_json::Value>,
        }
        #[derive(Serialize)]
        struct IndexRef<'a> {
            generation: u64,
            library: LibraryRef<'a>,
        }
        let notes = library
            .notes
            .iter()
            .map(|note| NoteMetaRef {
                id: &note.id,
                folder_id: &note.folder_id,
                source: "",
                created_at: note.created_at,
                updated_at: note.updated_at,
                title: note.title.as_deref(),
                pinned: note.pinned,
                trashed: note.trashed,
                conflict_of: note.conflict_of.as_deref(),
                path: &note.path,
                read_only: note.read_only,
                filename: note.filename.as_deref(),
                share: note.share.as_ref(),
                follow_title: note.follow_title.as_deref(),
            })
            .collect();
        let bytes = serde_json::to_vec(&IndexRef {
            generation,
            library: LibraryRef {
                version: library.version,
                folders: &library.folders,
                notes,
                active_id: &library.active_id,
                sync: library.sync.as_ref(),
            },
        })
        .map_err(error)?;
        let path = checked(&self.root, INDEX)?;
        atomic(&path, &bytes, path.exists())?;
        self.index_stamp.set(index_stamp(&path));
        Ok(())
    }
    /// 笔记目录和上次读盘、写盘后是否一模一样。只用 stat，不读文件内容；
    /// 有任何对不上的（包括没记录过），都按有变化处理，交给完整对账。
    pub(crate) fn disk_unchanged(&self) -> bool {
        let Some(known) = &self.disk_state else {
            return false;
        };
        let pending =
            [INDEX, JOURNAL, folders::FOLDER_JOURNAL].map(|path| checked(&self.root, path));
        let [Ok(index), Ok(journal), Ok(folder_journal)] = pending else {
            return false;
        };
        if journal.exists() || folder_journal.exists() {
            return false;
        }
        if index.exists() && index_stamp(&index) != self.index_stamp.get() {
            return false;
        }
        let mut directories = vec![];
        let mut entries = vec![];
        if collect_directories(&self.root, &mut directories).is_err()
            || directories != known.directories
            || folders::trashed_folders(&self.root) != known.trashed_folders
            || scan(&self.root, &mut entries, false).is_err()
            || entries.len() != known.files.len()
        {
            return false;
        }
        entries.iter().all(|path| {
            let Ok(relative) = path.strip_prefix(&self.root) else {
                return false;
            };
            let relative = relative.to_string_lossy().replace('\\', "/");
            known
                .files
                .get(&relative)
                .is_some_and(|stamp| index_stamp(path) == Some(*stamp))
        })
    }
    /// 自己写完笔记文件后更新记录的指纹，下一次文件监听不会把自己的保存当成外部修改。
    fn remember_written_files(&mut self, operations: &[Operation], folders_changed: bool) {
        if folders_changed {
            // 新建的文件夹目录交给下一次完整对账重新记录。
            self.disk_state = None;
        }
        let Some(mut state) = self.disk_state.take() else {
            return;
        };
        for operation in operations {
            let (removed, written) = match operation {
                Operation::Create { path, .. } | Operation::Write { path, .. } => {
                    (None, Some(path))
                }
                Operation::Move { from, to, .. } => (Some(from), Some(to)),
                Operation::Purge { from, .. } => (Some(from), None),
                Operation::Asset(_) => (None, None),
            };
            if let Some(path) = removed {
                state.files.remove(path);
            }
            // 历史版本等隐藏目录里的文件不在扫描范围内，不记。
            if let Some(path) =
                written.filter(|path| !path.split('/').any(|part| part.starts_with('.')))
            {
                let stamp = checked(&self.root, path)
                    .ok()
                    .and_then(|path| index_stamp(&path));
                match stamp {
                    Some(stamp) => {
                        state.files.insert(path.clone(), stamp);
                    }
                    None => return,
                }
            }
        }
        state.trashed_folders = folders::trashed_folders(&self.root);
        self.disk_state = Some(state);
    }
    /// 磁盘上的索引是不是本实例最后写的那一版。指纹对得上直接放行，对不上才读出来比版本号。
    fn index_is_current(&self, path: &Path) -> Result<bool> {
        if let Some(stamp) = index_stamp(path) {
            if Some(stamp) == self.index_stamp.get() {
                return Ok(true);
            }
        }
        let index: Index =
            serde_json::from_slice(&fs::read(path).map_err(error)?).map_err(error)?;
        Ok(index.generation == self.revision)
    }
    /// 只换当前笔记。这不算内容变化，版本号不变，也不用走文件事务。
    #[cfg_attr(not(feature = "app"), allow(dead_code))]
    pub(crate) fn select_note(&mut self, note_id: &str) -> Result<()> {
        if self.data.active_id == note_id {
            return Ok(());
        }
        if !self.data.notes.iter().any(|note| note.id == note_id) {
            return Err("笔记不存在".into());
        }
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(checked(&self.root, ".qingyu/write.lock")?)
            .map_err(error)?;
        let _lock = try_lock(lock).map_err(|_| "另一个窗口正在写入此笔记库，请稍后重试".to_string())?;
        let index_path = checked(&self.root, INDEX)?;
        if index_path.exists() && !self.index_is_current(&index_path)? {
            return Err("磁盘笔记库已被另一实例更新，请重新打开".into());
        }
        if checked(&self.root, JOURNAL)?.exists()
            || checked(&self.root, folders::FOLDER_JOURNAL)?.exists()
        {
            return Err("存在未恢复的文件事务，请重新打开笔记库".into());
        }
        let previous = std::mem::replace(&mut self.data.active_id, note_id.into());
        if let Err(reason) = self.persist_index(&self.data, self.revision) {
            self.data.active_id = previous;
            return Err(reason);
        }
        Ok(())
    }
    fn remember_folder_identities(&mut self) {
        let ids: HashSet<_> = self.data.folders.iter().map(|folder| &folder.id).collect();
        self.folder_identities.retain(|id, _| ids.contains(id));
        for folder in &self.data.folders {
            // Selection/pin commits may race a Finder move before the rescan.
            // Keep the registered identity until that scan reconciles its new path.
            if self.folder_identities.contains_key(&folder.id) {
                continue;
            }
            let path = self.root.join(&folder.path);
            if fs::symlink_metadata(&path)
                .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
            {
                if let Some(identity) = file_identity(&path) {
                    self.folder_identities.insert(folder.id.clone(), identity);
                }
            }
        }
    }
    fn scan(&mut self) -> Result<()> {
        let mut entries = Vec::new();
        scan(&self.root, &mut entries, false)?;
        let mut seen = DiskState {
            trashed_folders: folders::trashed_folders(&self.root),
            ..Default::default()
        };
        let root = self
            .data
            .folders
            .iter()
            .find(|folder| folder.path.is_empty())
            .cloned()
            .unwrap_or(Folder {
                id: "default".into(),
                name: "备忘录".into(),
                path: String::new(),
            });
        let mut folders = vec![root];
        let identities: HashMap<_, _> = self
            .folder_identities
            .iter()
            .map(|(id, identity)| (*identity, id))
            .collect();
        let mut directories = vec![];
        collect_directories(&self.root, &mut directories)?;
        seen.directories.clone_from(&directories);
        for directory in directories {
            let path = directory
                .strip_prefix(&self.root)
                .map_err(error)?
                .to_string_lossy()
                .replace('\\', "/");
            checked(&self.root, &path)?;
            let identity = file_identity(&directory);
            let existing = identity
                .and_then(|identity| identities.get(&identity))
                .and_then(|id| self.data.folders.iter().find(|folder| &folder.id == *id))
                .or_else(|| {
                    self.data.folders.iter().find(|folder| {
                        folder.path == path && !self.folder_identities.contains_key(&folder.id)
                    })
                });
            folders.push(Folder {
                id: existing.map_or_else(id, |folder| folder.id.clone()),
                name: directory
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .replace(':', "/"),
                path,
            });
        }
        // Storage.relocateFolder preserves every descendant's identity. Rebase
        // direct owners before matching note paths, even if the old path was reused.
        let paths: HashMap<_, _> = folders
            .iter()
            .map(|folder| (&folder.id, &folder.path))
            .collect();
        let mut old: HashMap<_, _> = self
            .data
            .notes
            .iter()
            .filter_map(|note| {
                let mut note = note.clone();
                if !note.trashed {
                    let parent = paths.get(&note.folder_id)?;
                    let filename = Path::new(&note.path).file_name()?.to_str()?;
                    note.path = relative(parent, filename);
                }
                Some((note.path.clone(), note))
            })
            .collect();
        let mut notes = vec![];
        self.bytes.clear();
        for path in entries {
            let relative = path
                .strip_prefix(&self.root)
                .map_err(error)?
                .to_string_lossy()
                .replace('\\', "/");
            let parent = Path::new(&relative)
                .parent()
                .unwrap_or(Path::new(""))
                .to_string_lossy()
                .into_owned();
            let trashed = parent == "Trash" || relative.starts_with("Trash/.folders/");
            let folder_id = if trashed {
                old.get(&relative)
                    .map(|n| n.folder_id.as_str())
                    .filter(|id| folders.iter().any(|f| f.id == *id))
                    .unwrap_or(&folders[0].id)
                    .to_string()
            } else {
                if folders.iter().all(|f| f.path != parent) {
                    folders.push(Folder {
                        id: id(),
                        name: parent
                            .rsplit('/')
                            .next()
                            .unwrap_or("备忘录")
                            .replace(':', "/"),
                        path: parent.clone(),
                    });
                }
                folders
                    .iter()
                    .find(|f| f.path == parent)
                    .unwrap()
                    .id
                    .clone()
            };
            let meta = fs::metadata(&path).map_err(error)?;
            // 指纹在读内容之前取：读的过程中文件又被改了，下次核对就对不上，会重新读。
            let stamp = metadata_stamp(&meta);
            let mut note = old.remove(&relative).unwrap_or_else(|| Note {
                id: id(),
                folder_id: folder_id.clone(),
                source: String::new(),
                created_at: millis(meta.created().unwrap_or(SystemTime::now())),
                updated_at: now(),
                title: None,
                pinned: false,
                trashed,
                conflict_of: None,
                path: relative.clone(),
                read_only: false,
                filename: None,
                share: None,
                follow_title: None,
            });
            match fs::read(&path) {
                Ok(bytes) => {
                    let (source, bad) = decode(&bytes);
                    note.source = source;
                    note.read_only = bad;
                    self.bytes.insert(note.id.clone(), bytes);
                }
                Err(_) => {
                    note.source.clear();
                    note.read_only = true;
                }
            }
            note.folder_id = folder_id;
            note.trashed = trashed;
            note.path = relative.clone();
            note.title = Some(display_title(&relative));
            note.filename = path.file_name().map(|n| n.to_string_lossy().into());
            note.updated_at = millis(meta.modified().map_err(error)?);
            notes.push(note);
            match stamp {
                Some(stamp) => {
                    seen.files.insert(relative, stamp);
                }
                None => seen.directories.clear(),
            }
        }
        // 拿不到指纹的平台（Windows）不记录，每次都完整重读。
        self.disk_state = (seen.files.len() == notes.len()).then_some(seen);
        folders.retain(|f| f.path.is_empty() || self.root.join(&f.path).is_dir());
        for note in &mut notes {
            if !folders.iter().any(|f| f.id == note.folder_id) {
                note.folder_id = folders
                    .iter()
                    .find(|f| f.path.is_empty())
                    .unwrap()
                    .id
                    .clone();
            }
        }
        if !notes.iter().any(|n| n.id == self.data.active_id) {
            self.data.active_id = notes.first().map_or(String::new(), |n| n.id.clone());
        }
        self.data.folders = folders;
        self.data.notes = notes;
        self.remember_folder_identities();
        Ok(())
    }
    pub fn commit(&mut self, next: Library, intent: &str) -> Result<()> {
        self.commit_bytes(next, intent, &HashMap::new(), None)
    }
    /// 远端已经发布、本地结果却没能落盘时，只更新同步记录，笔记和附件保持原样。
    /// 同步记录在这期间被改过（换了库、另一次同步已经提交）就不写。
    pub(crate) fn record_sync_state(
        &mut self,
        root: &Path,
        expected: Option<&serde_json::Value>,
        next: serde_json::Value,
    ) -> Result<()> {
        if self.root != root || self.data.sync.as_ref() != expected {
            return Ok(());
        }
        let mut library = self.data.clone();
        library.sync = Some(next);
        self.commit(library, "sync-state")
    }

    fn check_note_bytes(&self, note: &Note) -> std::result::Result<(), NoteSaveError> {
        let bytes = self.bytes.get(&note.id).ok_or("文件不可读，未覆盖原文件")?;
        match fs::read(checked(&self.root, &note.path)?) {
            Ok(current) if current == *bytes => Ok(()),
            Err(reason) if reason.kind() != io::ErrorKind::NotFound => Err(error(reason).into()),
            _ => Err(NoteSaveError::Conflict(
                "磁盘文件已被外部修改，未覆盖，请重新读取笔记文件夹".into(),
            )),
        }
    }

    fn save_note_body(
        &mut self,
        root: &str,
        note_id: &str,
        expected_source: &str,
        source: String,
        intent: &str,
    ) -> std::result::Result<(), NoteSaveError> {
        if root != self.root.to_string_lossy() {
            return Err("笔记库位置已更改，未保存旧窗口中的正文".into());
        }
        let index = self
            .data
            .notes
            .iter()
            .position(|note| note.id == note_id)
            .ok_or("笔记不存在")?;
        let note = &self.data.notes[index];
        if note.read_only {
            return Err("文件内容损坏或不可读，已阻止保存".into());
        }
        if note.source == source {
            return self.check_note_bytes(note);
        }
        if note.source != expected_source {
            return Err(NoteSaveError::Conflict(
                "笔记正文已更新，未覆盖磁盘版本，当前草稿仍保留在编辑器".into(),
            ));
        }
        let mut next = self.data.clone();
        next.notes[index].source = source;
        next.notes[index].updated_at = now();
        self.commit(next, intent).map_err(|reason| {
            // Classify an external write from the file contents, even when the transaction detected it.
            match self.check_note_bytes(&self.data.notes[index]) {
                Err(NoteSaveError::Conflict(_)) => NoteSaveError::Conflict(reason),
                _ => NoteSaveError::Failure(reason),
            }
        })
    }

    pub(crate) fn commit_bytes(
        &mut self,
        mut next: Library,
        intent: &str,
        imports: &HashMap<String, Imported>,
        assets: Option<&assets::AssetSync>,
    ) -> Result<()> {
        let lock_path = checked(&self.root, ".qingyu/write.lock")?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .map_err(error)?;
        let _lock = try_lock(lock).map_err(|_| "另一个窗口正在写入此笔记库，请稍后重试".to_string())?;
        let index_path = checked(&self.root, INDEX)?;
        if index_path.exists() && !self.index_is_current(&index_path)? {
            return Err("磁盘笔记库已被另一实例更新，请重新打开".into());
        }
        if checked(&self.root, JOURNAL)?.exists()
            || checked(&self.root, folders::FOLDER_JOURNAL)?.exists()
        {
            return Err("存在未恢复的文件事务，请重新打开笔记库".into());
        }
        validate(&next)?;
        if intent == "sync" {
            let fallback_folder_id = next
                .folders
                .iter()
                .find(|f| f.path.is_empty())
                .or_else(|| next.folders.first())
                .map(|f| f.id.clone())
                .unwrap_or_else(|| "default".into());
            // 先收集一次 id，避免每篇旧笔记都把新列表扫一遍。
            let next_ids: HashSet<String> = next.notes.iter().map(|n| n.id.clone()).collect();
            for old in &self.data.notes {
                if !next_ids.contains(&old.id) {
                    let mut old = old.clone();
                    old.trashed = true;
                    if !next.folders.iter().any(|f| f.id == old.folder_id) {
                        old.folder_id = fallback_folder_id.clone();
                    }
                    next.notes.push(old);
                }
            }
        }
        let mut asset_stage = assets::StageFiles::new(&self.root);
        let mut operations = match assets {
            Some(sync) if intent == "sync" => {
                assets::operations(&self.root, sync, &mut asset_stage, &self.data, &mut next)?
            }
            Some(_) => return Err("附件只能随同步事务提交".into()),
            None => vec![],
        };
        let generation = self.revision + 1;
        let committed_at = now() as u64;
        // A sync result carries logical names. Native attachment-only commits keep the existing aliases.
        let sync_names = intent == "sync"
            && next.sync.as_ref().is_some_and(|sync| {
                sync.is_object()
                    && sync.get("localNoteNames").is_none()
                    && sync.get("localFolderNames").is_none()
            });
        let mut local_note_names = serde_json::Map::new();
        let mut local_folder_names = serde_json::Map::new();
        let mut occupied: HashSet<String> = HashSet::new();
        let mut occupied_folders: HashSet<String> = self
            .data
            .folders
            .iter()
            .filter(|old| next.folders.iter().any(|f| f.id == old.id))
            .map(|f| f.path.to_lowercase())
            .collect();
        let mut remapped_folders: Vec<(String, String)> = Vec::new();
        let mut create_dirs: Vec<PathBuf> = Vec::new();
        let mut folder_order: Vec<usize> = (0..next.folders.len()).collect();
        if intent == "sync" {
            folder_order.sort_by_key(|&i| next.folders[i].path.matches('/').count());
        }
        for index in folder_order {
            let folder = &mut next.folders[index];
            let requested_folder =
                sync_names.then(|| (folder.name.clone(), folder.path.clone()));
            if let Some(old) = self.data.folders.iter().find(|f| f.id == folder.id) {
                folder.path = old.path.clone();
                if sync_names {
                    let alias = self
                        .data
                        .sync
                        .as_ref()
                        .and_then(|sync| sync.get("localFolderNames"))
                        .and_then(|names| names.get(&folder.id));
                    if alias.is_some_and(|alias| {
                        alias["localName"].as_str() == Some(old.name.as_str())
                            && alias["localPath"].as_str() == Some(old.path.as_str())
                    }) {
                        folder.name = old.name.clone();
                    }
                }
            } else {
                let mut directory = if intent == "sync" && !folder.path.is_empty() {
                    if folder.path.split('/').any(|part| {
                        part.is_empty()
                            || part == "."
                            || part == ".."
                            || part.starts_with('.')
                            || part.contains(['\\', ':'])
                    }) {
                        return Err(format!(
                            "远端文件夹路径无效：\"{}\" (id={})",
                            folder.path, folder.id
                        ));
                    }
                    folder.path.clone()
                } else {
                    name(&folder.name)?
                };
                if directory.is_empty() {
                    return Err("请输入文件夹名称".into());
                }
                if intent == "sync" {
                    directory = rebase_folder_path(&directory, &remapped_folders);
                    // Ensure no ancestor segment is blocked by a non-directory file on disk.
                    let segments: Vec<&str> = directory.split('/').collect();
                    if segments.len() > 1 {
                        let mut prefix = String::new();
                        for segment in &segments[..segments.len() - 1] {
                            if !prefix.is_empty() {
                                prefix.push('/');
                            }
                            prefix.push_str(segment);
                            let ancestor = checked(&self.root, &prefix)?;
                            if ancestor.exists() && !ancestor.is_dir() {
                                let replacement =
                                    unique_folder_path(&self.root, &prefix, &occupied_folders)?;
                                occupied_folders.insert(replacement.to_lowercase());
                                remapped_folders.push((prefix.clone(), replacement));
                                directory = rebase_folder_path(&directory, &remapped_folders);
                                break;
                            }
                        }
                    }
                    let mut path = checked(&self.root, &directory)?;
                    if occupied_folders.contains(&directory.to_lowercase())
                        || (path.exists() && !path.is_dir())
                    {
                        let replacement =
                            unique_folder_path(&self.root, &directory, &occupied_folders)?;
                        remapped_folders.push((directory.clone(), replacement.clone()));
                        directory = replacement;
                        path = checked(&self.root, &directory)?;
                    }
                    if !path.exists() {
                        create_dirs.push(path);
                    }
                    occupied_folders.insert(directory.to_lowercase());
                    folder.path = directory.clone();
                    folder.name = file_library_folder_leaf(&directory);
                } else {
                    let path = checked(&self.root, &directory)?;
                    if path.exists() {
                        return Err("已有同名文件夹或文件".into());
                    }
                    create_dirs.push(path);
                    occupied_folders.insert(directory.to_lowercase());
                    folder.path = directory;
                }
            }
            if let Some((req_name, req_path)) = requested_folder {
                if req_name != folder.name || (!req_path.is_empty() && req_path != folder.path) {
                    local_folder_names.insert(
                        folder.id.clone(),
                        serde_json::json!({
                            "name": req_name,
                            "path": if req_path.is_empty() { serde_json::Value::Null } else { req_path.into() },
                            "localName": folder.name,
                            "localPath": folder.path,
                        }),
                    );
                }
            }
        }
        let mut ids = HashSet::new();
        // 几千篇笔记时按 id 线性查找旧版本是 O(N²)，每次保存都要比较上千万次。
        let old_notes: HashMap<&str, &Note> =
            self.data.notes.iter().map(|n| (n.id.as_str(), n)).collect();
        for note in &mut next.notes {
            let requested_name = sync_names.then(|| (note.title.clone(), note.filename.clone()));
            if !ids.insert(note.id.clone()) {
                return Err(if intent == "sync" {
                    format!("同步数据包含重复的笔记标识：\"{}\"", note.id)
                } else {
                    "笔记 ID 重复".into()
                });
            }
            let folder = next
                .folders
                .iter()
                .find(|f| f.id == note.folder_id)
                .ok_or_else(|| {
                    if intent == "sync" {
                        format!("笔记 \"{}\" 所属文件夹 \"{}\" 不存在", note.id, note.folder_id)
                    } else {
                        "笔记文件夹不存在".into()
                    }
                })?;
            let target_folder = if note.trashed { "Trash" } else { &folder.path };
            if note.trashed {
                let trash = checked(&self.root, "Trash")?;
                if !trash.exists() {
                    create_dirs.push(trash);
                }
            }
            let old = old_notes.get(note.id.as_str()).copied();
            if let Some(old) = old {
                let changed = note.source != old.source;
                if changed && old.read_only {
                    return Err("文件内容损坏或不可读，已阻止保存".into());
                }
                let moving = note.folder_id != old.folder_id || note.trashed != old.trashed;
                let alias = sync_names
                    .then(|| {
                        self.data
                            .sync
                            .as_ref()?
                            .get("localNoteNames")?
                            .get(&note.id)
                    })
                    .flatten();
                let keeping_alias = alias.is_some_and(|alias| {
                    alias["localTitle"].as_str() == old.title.as_deref()
                        && alias["localFilename"].as_str() == old.filename.as_deref()
                        && alias["title"].as_str() == note.title.as_deref()
                        && alias["filename"].as_str() == note.filename.as_deref()
                });
                let renaming = note.title != old.title && !moving && !keeping_alias;
                if (changed || moving || renaming) && !self.bytes.contains_key(&old.id) {
                    return Err("文件不可读，未覆盖原文件".into());
                }
                let bytes = self.bytes.get(&old.id).map(Vec::as_slice).unwrap_or(&[]);
                let mut path = old.path.clone();
                if moving {
                    path = unique(
                        &self.root,
                        target_folder,
                        Path::new(&old.path)
                            .file_stem()
                            .unwrap()
                            .to_string_lossy()
                            .replace(':', "/")
                            .as_ref(),
                        Path::new(&old.path)
                            .extension()
                            .unwrap()
                            .to_str()
                            .ok_or("文件扩展名无效")?,
                        &mut occupied,
                        "create",
                    )?;
                } else if renaming {
                    let title = name(note.title.as_deref().unwrap_or(""))?;
                    if title.is_empty() {
                        return Err("文件名称不能为空".into());
                    }
                    path = relative(
                        target_folder,
                        &format!(
                            "{}.{}",
                            title,
                            Path::new(&old.path).extension().unwrap().to_string_lossy()
                        ),
                    );
                    let destination = checked(&self.root, &path)?;
                    if path != old.path
                        && (occupied.contains(&path.to_lowercase())
                            || destination.exists()
                                && !(path.to_lowercase() == old.path.to_lowercase()
                                    && same_file(&checked(&self.root, &old.path)?, &destination)))
                    {
                        if !sync_names {
                            return Err("该文件夹中已有同名笔记，未覆盖".into());
                        }
                        let ext = Path::new(&old.path).extension().unwrap().to_string_lossy();
                        path = unique(
                            &self.root,
                            target_folder,
                            note.title.as_deref().unwrap_or(""),
                            &ext,
                            &mut occupied,
                            intent,
                        )?;
                    } else if sync_names {
                        occupied.insert(path.to_lowercase());
                    }
                }
                if path != old.path {
                    operations.push(Operation::Move {
                        from: old.path.clone(),
                        to: path.clone(),
                        bytes: bytes.to_vec(),
                    });
                }
                if changed {
                    if let Some(version) =
                        history::capture(&self.root, old, intent, generation, committed_at)?
                    {
                        operations.push(version);
                    }
                    operations.push(Operation::Write {
                        path: path.clone(),
                        before: bytes.to_vec(),
                        after: note.source.as_bytes().to_vec(),
                        modified: note.updated_at,
                    });
                }
                note.path = path;
                note.read_only = old.read_only;
            } else {
                let hint = if note.path.is_empty() {
                    note.filename.as_deref().unwrap_or("")
                } else {
                    &note.path
                };
                let mut title = if hint.is_empty() {
                    note.title.clone().unwrap_or_default()
                } else {
                    Path::new(hint)
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .replace(':', "/")
                };
                let ext = if hint.is_empty() {
                    "md"
                } else {
                    Path::new(hint)
                        .extension()
                        .and_then(|e| e.to_str())
                        .filter(|e| ["md", "markdown", "txt"].contains(&e.to_lowercase().as_str()))
                        .ok_or("不支持该文件类型")?
                };
                if let Some(source_id) = intent.strip_prefix("duplicate:") {
                    let original = self
                        .data
                        .notes
                        .iter()
                        .find(|n| n.id == source_id)
                        .ok_or("要复制的笔记不存在")?;
                    let source = Path::new(&original.path);
                    title = duplicate_name(
                        &self.root,
                        target_folder,
                        &source.file_stem().unwrap().to_string_lossy(),
                        source
                            .extension()
                            .unwrap()
                            .to_str()
                            .ok_or("文件扩展名无效")?,
                    );
                }
                note.path = unique(
                    &self.root,
                    target_folder,
                    &title,
                    ext,
                    &mut occupied,
                    intent,
                )?;
                let bytes = imports
                    .get(&note.id)
                    .map(|file| file.bytes.clone())
                    .unwrap_or_else(|| note.source.as_bytes().to_vec());
                operations.push(Operation::Create {
                    path: note.path.clone(),
                    bytes,
                    staged: format!(".qingyu/staged-{}", id()),
                    modified: note.updated_at,
                    identity: None,
                });
                note.read_only = imports
                    .get(&note.id)
                    .is_some_and(|file| decode(&file.bytes).1);
            }
            note.title = Some(display_title(&note.path));
            note.filename = Path::new(&note.path)
                .file_name()
                .map(|n| n.to_string_lossy().into());
            if let Some((title, filename)) = requested_name {
                if title != note.title || filename != note.filename {
                    local_note_names.insert(
                        note.id.clone(),
                        serde_json::json!({
                            "title": title, "filename": filename,
                            "localTitle": note.title, "localFilename": note.filename,
                        }),
                    );
                }
            }
        }
        if !local_note_names.is_empty() {
            next.sync.as_mut().unwrap()["localNoteNames"] = local_note_names.into();
        }
        if !local_folder_names.is_empty() {
            next.sync.as_mut().unwrap()["localFolderNames"] = local_folder_names.into();
        }
        let mut destinations = HashSet::new();
        if next
            .notes
            .iter()
            .any(|note| !destinations.insert(note.path.to_lowercase()))
        {
            return Err("同一文件夹中有笔记名称冲突，未覆盖文件".into());
        }
        if intent == "purge" {
            for old in self
                .data
                .notes
                .iter()
                .filter(|old| !next.notes.iter().any(|note| note.id == old.id))
            {
                if !old.trashed || !trash_note_path(&old.path) {
                    return Err("只能永久删除废纸篓里的笔记".into());
                }
                let bytes = self
                    .bytes
                    .get(&old.id)
                    .ok_or("笔记文件不可读，请重新打开笔记库后再试")?;
                operations.push(Operation::Purge {
                    from: old.path.clone(),
                    staged: format!(".qingyu/staged-{}", id()),
                    bytes: bytes.clone(),
                });
                operations.extend(history::purge_operations(&self.root, &old.id)?);
            }
        } else if self
            .data
            .notes
            .iter()
            .any(|old| !next.notes.iter().any(|n| n.id == old.id))
        {
            return Err("请使用废纸篓保留待移除笔记，不能直接删除本地文件".into());
        }
        if !next.notes.iter().any(|note| note.id == next.active_id) {
            next.active_id = next
                .notes
                .first()
                .map_or(String::new(), |note| note.id.clone());
        }
        let journal = checked(&self.root, JOURNAL)?;
        let mut transaction = Transaction {
            generation,
            operations,
            asset_sync: assets.is_some(),
        };
        for operation in &transaction.operations {
            if let Operation::Write { path, before, .. } = operation {
                if transaction.operations.iter().any(|op| matches!(op,Operation::Move {to,bytes,..} if to == path && bytes == before)) { continue; }
            }
            operation.check(&self.root)?;
        }
        for operation in &mut transaction.operations {
            if let Operation::Create {
                path,
                staged,
                bytes,
                identity,
                ..
            } = operation
            {
                let staged = checked(&self.root, staged)?;
                atomic(&staged, bytes, false)?;
                if let Some(file) = next
                    .notes
                    .iter()
                    .find(|n| n.path == *path)
                    .and_then(|n| imports.get(&n.id))
                {
                    copy_metadata(&file.from, &staged)?;
                }
                #[cfg(target_os = "android")]
                {
                    *identity = Some(file_identity(&staged).ok_or("无法读取暂存文件标识")?);
                }
                #[cfg(not(target_os = "android"))]
                let _ = identity;
            }
        }
        // 置顶、改当前笔记这类提交不动任何文件，只换索引，不必先写恢复日志。
        let journaled = !transaction.operations.is_empty();
        if journaled {
            atomic(
                &journal,
                &serde_json::to_vec(&transaction).map_err(error)?,
                false,
            )?;
        }
        let mut created_dirs: Vec<PathBuf> = Vec::new();
        let result = (|| {
            for dir in &create_dirs {
                let mut missing = Vec::new();
                let mut current = dir.as_path();
                while !current.exists() && current != self.root {
                    missing.push(current.to_path_buf());
                    let Some(parent) = current.parent() else {
                        break;
                    };
                    current = parent;
                }
                for part in missing.into_iter().rev() {
                    fs::create_dir(&part).map_err(error)?;
                    created_dirs.push(part);
                }
            }
            for operation in &transaction.operations {
                operation.apply(&self.root)?;
            }
            self.persist_index(&next, generation)
        })();
        if let Err(reason) = result {
            for operation in transaction.operations.iter().rev() {
                if let Err(recovery) = operation.undo(&self.root) {
                    return Err(format!("{reason}；{recovery}"));
                }
            }
            for operation in &transaction.operations {
                operation.cleanup(&self.root)?;
            }
            for dir in created_dirs.into_iter().rev() {
                let _ = fs::remove_dir(&dir);
            }
            if journaled {
                fs::remove_file(journal).map_err(error)?;
            }
            return Err(reason);
        }
        let folders_changed = next.folders != self.data.folders;
        let mut remove_empty_dirs: Vec<String> = if intent == "sync" {
            self.data
                .folders
                .iter()
                .filter(|old| {
                    !old.path.is_empty()
                        && !next.folders.iter().any(|f| {
                            f.id == old.id || f.path.eq_ignore_ascii_case(&old.path)
                        })
                })
                .map(|old| old.path.clone())
                .collect()
        } else {
            vec![]
        };
        remove_empty_dirs.sort_by(|a, b| {
            b.matches('/')
                .count()
                .cmp(&a.matches('/').count())
                .then_with(|| b.len().cmp(&a.len()))
        });
        self.data = next;
        self.revision = generation;
        self.remember_folder_identities();
        for operation in &transaction.operations {
            match operation {
                Operation::Create { path, bytes, .. }
                | Operation::Write {
                    path, after: bytes, ..
                } => {
                    if let Some(note) = self.data.notes.iter().find(|n| n.path == *path) {
                        self.bytes.insert(note.id.clone(), bytes.clone());
                    }
                }
                Operation::Move { .. } | Operation::Purge { .. } | Operation::Asset(_) => {}
            }
            operation.cleanup(&self.root)?;
        }
        if journaled {
            fs::remove_file(journal).map_err(error)?;
        }
        for relative in &remove_empty_dirs {
            if let Ok(path) = checked(&self.root, relative) {
                remove_dir_if_empty(&path);
            }
        }
        // 收尾步骤也会动文件属性，等全部做完再记指纹。
        self.remember_written_files(&transaction.operations, folders_changed);
        if intent == "purge" {
            self.bytes
                .retain(|id, _| self.data.notes.iter().any(|note| &note.id == id));
        }
        Ok(())
    }
    // App 和网页客户端的废纸篓都用它永久删除笔记
    pub(crate) fn purge_notes(&mut self, note_ids: &[String]) -> Result<()> {
        if note_ids.is_empty()
            || note_ids.iter().any(|id| {
                !self
                    .data
                    .notes
                    .iter()
                    .any(|note| note.id == *id && note.trashed)
            })
        {
            return Err("笔记已变化，只能永久删除仍在废纸篓里的笔记".into());
        }
        let mut next = self.data.clone();
        next.notes.retain(|note| !note_ids.contains(&note.id));
        if let Some(names) = next
            .sync
            .as_mut()
            .and_then(|sync| sync.get_mut("localNoteNames"))
            .and_then(serde_json::Value::as_object_mut)
        {
            for id in note_ids {
                names.remove(id);
            }
        }
        self.commit(next, "purge")
    }
    pub fn import(&mut self, paths: &[PathBuf]) -> Result<usize> {
        let mut working = self.clone();
        let count = working.import_inner(paths)?;
        *self = working;
        Ok(count)
    }
    fn import_inner(&mut self, paths: &[PathBuf]) -> Result<usize> {
        let files = collect_imports(paths)?;
        if files.is_empty() {
            return Err("没有可导入的 Markdown 文件".into());
        }
        self.scan()?;
        let mut next = self.data.clone();
        let mut bytes = HashMap::new();
        let mut count = 0;
        let folder_id = next
            .folders
            .iter()
            .find(|folder| folder.path.is_empty())
            .ok_or("主文件夹不存在")?
            .id
            .clone();
        for path in files {
            let canonical = fs::canonicalize(&path).map_err(error)?;
            if let Some(note) = next
                .notes
                .iter()
                .find(|n| self.root.join(&n.path) == canonical)
            {
                next.active_id = note.id.clone();
                continue;
            }
            let raw = fs::read(&path).map_err(error)?;
            let meta = fs::metadata(&path).map_err(error)?;
            let (source, read_only) = decode(&raw);
            let new_id = id();
            next.active_id = new_id.clone();
            bytes.insert(
                new_id.clone(),
                Imported {
                    bytes: raw,
                    from: path.clone(),
                },
            );
            next.notes.push(Note {
                id: new_id,
                folder_id: folder_id.clone(),
                source,
                created_at: millis(meta.created().unwrap_or(SystemTime::now())),
                updated_at: millis(meta.modified().map_err(error)?),
                title: None,
                pinned: false,
                trashed: false,
                conflict_of: None,
                path: path
                    .file_name()
                    .ok_or("文件名无效")?
                    .to_string_lossy()
                    .into(),
                read_only,
                filename: None,
                share: None,
                follow_title: None,
            });
            count += 1;
        }
        self.commit_bytes(next, "import", &bytes, None)?;
        Ok(count)
    }
}

fn attachment_only(path: &Path) -> Result<bool> {
    for entry in fs::read_dir(path).map_err(error)? {
        let entry = entry.map_err(error)?;
        if entry.file_type().map_err(error)?.is_file() && allowed(&entry.path()) {
            return Ok(false);
        }
    }
    Ok(true)
}
fn collect_directories(directory: &Path, result: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(directory).map_err(error)? {
        let entry = entry.map_err(error)?;
        let filename = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().map_err(error)?.is_dir()
            && !filename.starts_with('.')
            && filename != "Trash"
        {
            if ["i", "files"].contains(&filename.as_str()) && attachment_only(&entry.path())? {
                continue;
            }
            result.push(entry.path());
            collect_directories(&entry.path(), result)?;
        }
    }
    result.sort();
    Ok(())
}
fn scan(directory: &Path, files: &mut Vec<PathBuf>, importing: bool) -> Result<()> {
    let mut entries = fs::read_dir(directory)
        .map_err(error)?
        .collect::<io::Result<Vec<_>>>()
        .map_err(error)?;
    entries.sort_by_key(|entry| entry.path());
    for entry in entries {
        let filename = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type().map_err(error)?;
        if filename.starts_with('.') || kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            if ["i", "files"].contains(&filename.as_str())
                && (importing || attachment_only(&entry.path())?)
            {
                continue;
            }
            if !importing && filename == "Trash" {
                for child in fs::read_dir(entry.path()).map_err(error)? {
                    let child = child.map_err(error)?;
                    let kind = child.file_type().map_err(error)?;
                    if kind.is_file() && allowed(&child.path()) {
                        files.push(child.path());
                    } else if kind.is_dir() && child.file_name() == ".folders" {
                        scan(&child.path(), files, false)?;
                    }
                }
            } else {
                scan(&entry.path(), files, importing)?;
            }
        } else if kind.is_file() && allowed(&entry.path()) {
            files.push(entry.path());
        }
    }
    Ok(())
}
pub fn collect_imports(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut files = vec![];
    for path in paths {
        if path.is_dir() {
            if !fs::symlink_metadata(path)
                .map_err(error)?
                .file_type()
                .is_symlink()
            {
                scan(path, &mut files, true)?;
            }
        } else if path.is_file() && allowed(path) {
            files.push(path.clone());
        }
    }
    let mut seen = HashSet::new();
    files.retain(|path| fs::canonicalize(path).is_ok_and(|path| seen.insert(path)));
    files.sort();
    Ok(files)
}

#[cfg(any(desktop, test))]
fn default_library_directory(documents: PathBuf) -> PathBuf {
    documents.join("QingYu")
}

#[cfg(feature = "app")]
#[derive(Serialize)]
#[serde(untagged)]
pub enum SnapshotReply {
    Full(Snapshot),
    Slim(summary::SlimSnapshot),
}

/// 新建空笔记库又没有旧版 WebView 笔记可迁移时放入的语法指南，只在首次创建时用到。
const STARTER_NOTE: &str = include_str!("file_library/starter.md");

fn starter_library() -> Library {
    let time = now();
    let id = id();
    let title = STARTER_NOTE
        .lines()
        .next()
        .map(|line| line.trim_start_matches('#').trim().to_owned())
        .filter(|title| !title.is_empty());
    Library {
        version: 1,
        folders: vec![Folder {
            id: "default".into(),
            name: "备忘录".into(),
            path: String::new(),
        }],
        notes: vec![Note {
            id: id.clone(),
            folder_id: "default".into(),
            source: STARTER_NOTE.into(),
            created_at: time,
            updated_at: time,
            title,
            pinned: false,
            trashed: false,
            conflict_of: None,
            path: String::new(),
            read_only: false,
            filename: None,
            share: None,
            follow_title: None,
        }],
        active_id: id,
        sync: None,
    }
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_open(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, FileLibrary>,
    seed: Option<Library>,
    slim: Option<bool>,
) -> Result<SnapshotReply> {
    let want_slim = slim.unwrap_or(false);
    if window.label() != "main" {
        return Err("请在主窗口打开笔记库".into());
    }
    if let Some(store) = state.0.lock().map_err(error)?.as_ref() {
        return Ok(if want_slim {
            SnapshotReply::Slim(store.slim_snapshot(&HashSet::new()))
        } else {
            SnapshotReply::Full(store.snapshot())
        });
    }
    let config = app.path().app_config_dir().map_err(error)?;
    let location = config.join("library-location.json");
    let root = if location.exists() {
        serde_json::from_slice::<PathBuf>(&fs::read(location).map_err(error)?).map_err(error)?
    } else {
        #[cfg(desktop)]
        {
            default_library_directory(app.path().document_dir().map_err(error)?)
        }
        #[cfg(mobile)]
        {
            app.path().app_data_dir().map_err(error)?.join("notes")
        }
    };
    let opened = open_accessible_library(root, seed).await?;
    #[cfg(desktop)]
    let mcp = app.state::<api::desktop::LocalMcp>();
    #[cfg(desktop)]
    let mut listener = mcp.0.lock().await;
    if let Some(store) = state.0.lock().map_err(error)?.as_ref() {
        return Ok(if want_slim {
            SnapshotReply::Slim(store.slim_snapshot(&HashSet::new()))
        } else {
            SnapshotReply::Full(store.snapshot())
        });
    }
    #[cfg(desktop)]
    if let Err(reason) =
        api::desktop::restore(&mut listener, &opened, config, api::desktop::MCP_PORT).await
    {
        eprintln!("无法恢复 MCP 服务：{reason}");
    }
    let reply = if want_slim {
        SnapshotReply::Slim(opened.slim_snapshot(&HashSet::new()))
    } else {
        SnapshotReply::Full(opened.snapshot())
    };
    *state.0.lock().map_err(error)? = Some(opened);
    Ok(reply)
}

// Probe before taking the library lock or touching its index while the OS is asking for permission.
#[cfg(any(feature = "app", test))]
fn check_directory_access(
    root: PathBuf,
    timeout: Option<std::time::Duration>,
    probe: impl FnOnce(&Path) -> io::Result<()> + Send + 'static,
) -> Result<()> {
    let result = if let Some(timeout) = timeout {
        let (send, receive) = std::sync::mpsc::channel();
        let path = root.clone();
        std::thread::Builder::new()
            .name("library-access".into())
            .spawn(move || {
                let _ = send.send(probe(&path));
            })
            .map_err(error)?;
        match receive.recv_timeout(timeout) {
            Ok(result) => result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return Err(format!("读取笔记目录超时：{}。请检查系统的文件夹访问提示，完成后使用“文件 → 重新读取笔记文件夹”，或在设置中更改笔记位置。原笔记未被覆盖。", root.display())),
            Err(reason) => return Err(error(reason)),
        }
    } else {
        probe(&root)
    };
    result.map_err(|reason| {
        format!(
            "无法读取笔记目录 {}：{reason}。请检查目录访问权限，或在设置中更改笔记位置。",
            root.display()
        )
    })
}

#[cfg(any(feature = "app", test))]
fn read_library_directory(root: &Path) -> io::Result<()> {
    let mut path = root;
    loop {
        match fs::read_dir(path) {
            Ok(_) => return Ok(()),
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => {
                path = path.parent().ok_or(reason)?;
            }
            Err(reason) => return Err(reason),
        }
    }
}

#[cfg(feature = "app")]
async fn open_accessible_library(root: PathBuf, seed: Option<Library>) -> Result<DiskLibrary> {
    tauri::async_runtime::spawn_blocking(move || {
        // macOS can block this probe until the user answers the Documents access prompt.
        let timeout = (!cfg!(target_os = "macos")).then_some(std::time::Duration::from_secs(10));
        check_directory_access(root.clone(), timeout, read_library_directory)?;
        DiskLibrary::open_for_app(root, seed)
    })
    .await
    .map_err(error)?
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_commit(
    window: tauri::WebviewWindow,
    state: State<'_, FileLibrary>,
    next: summary::CommitLibrary,
    revision: u64,
    intent: String,
    slim: Option<bool>,
    loaded_ids: Option<Vec<String>>,
) -> Result<SnapshotReply> {
    if intent == "purge" {
        return Err("请从废纸篓永久删除笔记".into());
    }
    let mut lock = state.0.lock().map_err(error)?;
    let store = lock.as_mut().ok_or("请先打开本地笔记库")?;
    let note_window =
        workspace::check_library_window(window.app_handle(), window.label(), &store.root)?;
    if store.revision != revision {
        return Err("笔记库已发生变化，请重新打开后再操作".into());
    }
    let mut hydrated = store.hydrate_commit(next);
    if note_window {
        if hydrated.folders != store.data.folders
            || hydrated.sync != store.data.sync
            || !(matches!(intent.as_str(), "edit" | "create" | "title-edit")
                || intent.starts_with("duplicate:"))
        {
            return Err("请在主窗口管理笔记库".into());
        }
        hydrated.active_id.clone_from(&store.data.active_id);
    }
    store.commit_bytes(hydrated, &intent, &HashMap::new(), None)?;
    let root = store.root.to_string_lossy().into_owned();
    let reply = if slim.unwrap_or(false) {
        let keep: HashSet<String> = loaded_ids.unwrap_or_default().into_iter().collect();
        SnapshotReply::Slim(store.slim_snapshot(&keep))
    } else {
        SnapshotReply::Full(store.snapshot())
    };
    drop(lock);
    workspace::library_changed(window.app_handle(), &root, Some(window.label()));
    Ok(reply)
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_command(
    window: tauri::WebviewWindow,
    state: State<'_, FileLibrary>,
    command: commands::NoteCommand,
    revision: u64,
    slim: Option<bool>,
    loaded_ids: Option<Vec<String>>,
) -> Result<commands::CommandReply> {
    let mut lock = state.0.lock().map_err(error)?;
    let store = lock.as_mut().ok_or("请先打开本地笔记库")?;
    let note_window =
        workspace::check_library_window(window.app_handle(), window.label(), &store.root)?;
    if store.revision != revision {
        return Err("笔记库已发生变化，请重新打开后再操作".into());
    }
    if note_window && matches!(command, commands::NoteCommand::CreateMemo { .. }) {
        return Err("请在主窗口管理笔记库".into());
    }
    let previous_active = note_window.then(|| store.data.active_id.clone());
    let outcome = store.apply_note_command(command)?;
    if let Some(active_id) = previous_active {
        if store.data.active_id != active_id {
            store.data.active_id = active_id;
            store.persist_index(&store.data, store.revision)?;
        }
    }
    let root = store.root.to_string_lossy().into_owned();
    let snapshot = if slim.unwrap_or(false) {
        let mut keep: HashSet<String> = loaded_ids.unwrap_or_default().into_iter().collect();
        if let Some(ref id) = outcome.note_id {
            keep.insert(id.clone());
        }
        SnapshotReply::Slim(store.slim_snapshot(&keep))
    } else {
        SnapshotReply::Full(store.snapshot())
    };
    drop(lock);
    workspace::library_changed(window.app_handle(), &root, Some(window.label()));
    Ok(commands::CommandReply {
        snapshot,
        note_id: outcome.note_id,
        created: outcome.created,
    })
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_note_relations(
    state: State<'_, FileLibrary>,
    root: String,
    note_id: String,
) -> Result<note_links::NoteRelations> {
    let library = {
        let lock = state.0.lock().map_err(error)?;
        let store = lock.as_ref().ok_or("请先打开本地笔记库")?;
        if store.root.to_string_lossy() != root {
            return Ok(note_links::NoteRelations::default());
        }
        store.data.clone()
    };
    tauri::async_runtime::spawn_blocking(move || note_links::find_note_relations(&library, &note_id))
        .await
        .map_err(error)
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_purge_notes(
    window: tauri::WebviewWindow,
    state: State<'_, FileLibrary>,
    revision: u64,
    root: String,
    note_ids: Vec<String>,
) -> Result<Snapshot> {
    if window.label() != "main" {
        return Err("请在主窗口管理废纸篓".into());
    }
    let mut lock = state.0.lock().map_err(error)?;
    let store = lock.as_mut().ok_or("请先打开本地笔记库")?;
    if store.revision != revision || store.root.to_str() != Some(root.as_str()) {
        return Err("笔记库已发生变化，请重新选择笔记".into());
    }
    store.purge_notes(&note_ids)?;
    let snapshot = store.snapshot();
    drop(lock);
    workspace::library_changed(window.app_handle(), &snapshot.root, Some(window.label()));
    Ok(snapshot)
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_save_note(
    window: tauri::WebviewWindow,
    state: State<'_, FileLibrary>,
    root: String,
    note_id: String,
    expected_source: String,
    source: String,
    revision: Option<u64>,
) -> std::result::Result<SavedNote, NoteSaveError> {
    let mut lock = state.0.lock().map_err(error)?;
    let store = lock.as_mut().ok_or("请先打开本地笔记库")?;
    workspace::check_library_window(window.app_handle(), window.label(), &store.root)?;
    let before = store.revision;
    store.save_note_body(&root, &note_id, &expected_source, source, "edit")?;
    let saved = if revision == Some(before) {
        let note = store
            .data
            .notes
            .iter()
            .find(|note| note.id == note_id)
            .ok_or("笔记不存在")?
            .clone();
        SavedNote::Note {
            root: store.root.to_string_lossy().into(),
            revision: store.revision,
            note,
        }
    } else {
        SavedNote::Snapshot(store.snapshot())
    };
    let after = store.revision;
    let changed_root = store.root.to_string_lossy().into_owned();
    drop(lock);
    if after != before {
        workspace::library_changed(window.app_handle(), &changed_root, Some(window.label()));
    }
    Ok(saved)
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_select(
    window: tauri::WebviewWindow,
    state: State<'_, FileLibrary>,
    note_id: String,
    revision: u64,
) -> Result<()> {
    if window.label() != "main" {
        return Err("请在主窗口切换笔记".into());
    }
    let mut lock = state.0.lock().map_err(error)?;
    let store = lock.as_mut().ok_or("请先打开本地笔记库")?;
    if store.revision != revision {
        return Err("笔记库已发生变化，请重新打开后再操作".into());
    }
    store.select_note(&note_id)
}

#[cfg(all(feature = "app", desktop))]
#[tauri::command]
pub async fn library_reveal_note(
    window: tauri::WebviewWindow,
    state: State<'_, FileLibrary>,
    note_id: String,
) -> Result<()> {
    if window.label() != "main" {
        return Err("请在笔记库中定位文件".into());
    }
    let path = {
        let lock = state.0.lock().map_err(error)?;
        let store = lock.as_ref().ok_or("请先打开本地笔记库")?;
        let note = store
            .data
            .notes
            .iter()
            .find(|note| note.id == note_id && !note.trashed)
            .ok_or("笔记不存在或已移到废纸篓")?;
        checked(&store.root, &note.path)?
    };
    tauri::async_runtime::spawn_blocking(move || {
        if !path.is_file() {
            return Err("找不到笔记文件，可能已被移动或删除".into());
        }
        tauri_plugin_opener::reveal_item_in_dir(path)
            .map_err(|reason| format!("无法在文件管理器中显示笔记：{reason}"))
    })
    .await
    .map_err(error)?
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_import(
    window: tauri::WebviewWindow,
    state: State<'_, FileLibrary>,
    directory: bool,
) -> Result<Snapshot> {
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        let paths = tauri::async_runtime::spawn_blocking(move || {
            let dialog = window
                .dialog()
                .file()
                .set_parent(&window)
                .set_title("选择要导入的 Markdown 文件或文件夹");
            let selected = if directory {
                dialog.blocking_pick_folders()
            } else {
                dialog
                    .add_filter("Markdown", &["md", "markdown", "txt"])
                    .blocking_pick_files()
            };
            selected
                .unwrap_or_default()
                .into_iter()
                .map(|p| p.into_path().map_err(error))
                .collect::<Result<Vec<_>>>()
        })
        .await
        .map_err(error)??;
        let mut lock = state.0.lock().map_err(error)?;
        let store = lock.as_mut().ok_or("请先打开本地笔记库")?;
        if !paths.is_empty() {
            store.import(&paths)?;
        }
        Ok(store.snapshot())
    }
    #[cfg(mobile)]
    {
        let _ = (window, state, directory);
        Err("请先在桌面端导入本地笔记".into())
    }
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_choose(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: State<'_, FileLibrary>,
) -> Result<Snapshot> {
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        if app.state::<workspace::Workspace>().has_note_windows()? {
            return Err("请关闭独立笔记窗口后再更改笔记库位置".into());
        }
        let window = app
            .get_webview_window("settings")
            .filter(|settings| settings.is_focused().unwrap_or(false))
            .unwrap_or(window);
        let chosen = tauri::async_runtime::spawn_blocking(move || {
            window
                .dialog()
                .file()
                .set_parent(&window)
                .set_title("选择本地笔记文件夹")
                .blocking_pick_folder()
        })
        .await
        .map_err(error)?;
        if let Some(path) = chosen {
            let path = path.into_path().map_err(error)?;
            let opened = open_accessible_library(path, None).await?;
            let mcp = app.state::<api::desktop::LocalMcp>();
            let mut listener = mcp.0.lock().await;
            let stop_mcp = listener
                .as_ref()
                .is_some_and(|listener| listener.root != opened.root);
            {
                let workspace = app.state::<workspace::Workspace>();
                let _opening = workspace.opening.lock().map_err(error)?;
                if workspace.has_note_windows()? {
                    return Err("请关闭独立笔记窗口后再更改笔记库位置".into());
                }
                let mut lock = state.0.lock().map_err(error)?;
                let config = app.path().app_config_dir().map_err(error)?;
                fs::create_dir_all(&config).map_err(error)?;
                let path = config.join("library-location.json");
                atomic(
                    &path,
                    &serde_json::to_vec(&opened.root).map_err(error)?,
                    path.exists(),
                )?;
                *lock = Some(opened);
            }
            if stop_mcp {
                api::desktop::stop(&mut listener).await;
            }
        }
        let lock = state.0.lock().map_err(error)?;
        Ok(lock.as_ref().ok_or("尚未打开本地笔记库")?.snapshot())
    }
    #[cfg(mobile)]
    {
        let _ = (window, app, state);
        Err("请先在桌面端选择本地笔记目录".into())
    }
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_reload(
    window: tauri::WebviewWindow,
    state: State<'_, FileLibrary>,
    slim: Option<bool>,
    loaded_ids: Option<Vec<String>>,
) -> Result<SnapshotReply> {
    let mut lock = state.0.lock().map_err(error)?;
    let current = lock.as_ref().ok_or("请先打开本地笔记库")?;
    workspace::check_library_window(window.app_handle(), window.label(), &current.root)?;
    let reopened = DiskLibrary::open(current.root.clone(), None)?;
    let root = reopened.root.to_string_lossy().into_owned();
    let reply = if slim.unwrap_or(false) {
        let keep: HashSet<String> = loaded_ids.unwrap_or_default().into_iter().collect();
        SnapshotReply::Slim(reopened.slim_snapshot(&keep))
    } else {
        SnapshotReply::Full(reopened.snapshot())
    };
    *lock = Some(reopened);
    drop(lock);
    workspace::library_changed(window.app_handle(), &root, Some(window.label()));
    Ok(reply)
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_read_note(
    window: tauri::WebviewWindow,
    state: State<'_, FileLibrary>,
    root: String,
    note_id: String,
) -> Result<summary::NoteBody> {
    let lock = state.0.lock().map_err(error)?;
    let store = lock.as_ref().ok_or("请先打开本地笔记库")?;
    workspace::check_library_window(window.app_handle(), window.label(), &store.root)?;
    if store.root.to_str() != Some(root.as_str()) {
        return Err("笔记库位置已更改，请重新加载".into());
    }
    store.read_note_body(&note_id)
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_read_notes(
    window: tauri::WebviewWindow,
    state: State<'_, FileLibrary>,
    root: String,
    note_ids: Option<Vec<String>>,
) -> Result<Vec<summary::NoteBody>> {
    let lock = state.0.lock().map_err(error)?;
    let store = lock.as_ref().ok_or("请先打开本地笔记库")?;
    workspace::check_library_window(window.app_handle(), window.label(), &store.root)?;
    if store.root.to_str() != Some(root.as_str()) {
        return Err("笔记库位置已更改，请重新加载".into());
    }
    Ok(store.read_note_bodies(note_ids.as_deref()))
}

/// 检索要把整库过一遍，首次还要建缓存，放到阻塞线程里跑，不占用异步运行时。
#[cfg(feature = "app")]
async fn read_library_blocking<T: Send + 'static>(
    window: tauri::WebviewWindow,
    root: String,
    run: impl FnOnce(&DiskLibrary) -> T + Send + 'static,
) -> Result<T> {
    let app = window.app_handle().clone();
    let label = window.label().to_string();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<FileLibrary>();
        let lock = state.0.lock().map_err(error)?;
        let store = lock.as_ref().ok_or("请先打开本地笔记库")?;
        workspace::check_library_window(&app, &label, &store.root)?;
        if store.root.to_str() != Some(root.as_str()) {
            return Err("笔记库位置已更改，请重新加载".into());
        }
        Ok(run(store))
    })
    .await
    .map_err(error)?
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_search(
    window: tauri::WebviewWindow,
    root: String,
    query: String,
    folder_id: Option<String>,
    trashed: Option<bool>,
) -> Result<Vec<String>> {
    read_library_blocking(window, root, move |store| {
        store.search_note_ids(&query, folder_id.as_deref(), trashed)
    })
    .await
}

/// 画廊卡片的迷你页：只取前端要显示的那几篇，正文从内存里读，不碰磁盘。
#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_card_previews(
    window: tauri::WebviewWindow,
    root: String,
    note_ids: Vec<String>,
) -> Result<Vec<card_preview::CardPreview>> {
    read_library_blocking(window, root, move |store| store.card_previews(&note_ids)).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_text_search(
    window: tauri::WebviewWindow,
    root: String,
    query: String,
    exclude_ids: Vec<String>,
    exclude_folder_id: Option<String>,
    limit: usize,
) -> Result<Vec<search::TextHit>> {
    read_library_blocking(window, root, move |store| {
        let exclude: HashSet<String> = exclude_ids.into_iter().collect();
        store.text_search(&query, &exclude, exclude_folder_id.as_deref(), limit)
    })
    .await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn library_link_candidates(
    window: tauri::WebviewWindow,
    root: String,
    link_names: Vec<String>,
    needles: Vec<String>,
    exclude_id: Option<String>,
    include_read_only: bool,
) -> Result<Vec<String>> {
    read_library_blocking(window, root, move |store| {
        store.link_candidates(&link_names, &needles, exclude_id.as_deref(), include_read_only)
    })
    .await
}

#[cfg(all(feature = "app", desktop))]
pub fn install_menu(app: &tauri::App) -> tauri::Result<()> {
    use tauri::{
        menu::{MenuItem, PredefinedMenuItem, Submenu},
        Emitter,
    };
    let menu = app
        .menu()
        .unwrap_or(tauri::menu::Menu::default(app.handle())?);
    let existing = menu.items()?.into_iter().find(|entry| {
        entry
            .as_submenu()
            .is_some_and(|s| s.text().is_ok_and(|t| t == "File" || t == "文件"))
    });
    let files = if let Some(entry) = existing {
        entry.as_submenu().unwrap().clone()
    } else {
        let files = Submenu::new(app, "文件", true)?;
        menu.append(&files)?;
        files
    };
    files.append(&PredefinedMenuItem::separator(app)?)?;
    for (id, text, key) in [
        ("library-today", "今日笔记", Some("CmdOrCtrl+T")),
        #[cfg(target_os = "macos")]
        ("library-quick-open", "跳转到笔记…", None),
        ("workspace-open", "打开文件…", Some("CmdOrCtrl+O")),
        ("workspace-close", "返回笔记库", Some("CmdOrCtrl+Shift+W")),
        ("library-choose", "更改笔记库位置…", None),
        ("library-import", "导入文件…", None),
        ("library-import-folder", "导入文件夹…", None),
        ("library-reload", "重新读取笔记文件夹", None),
    ] {
        files.append(&MenuItem::with_id(app, id, text, true, key)?)?;
    }
    app.set_menu(menu)?;
    app.on_menu_event(|app, event| {
        if event.id().as_ref().starts_with("library-")
            || event.id().as_ref().starts_with("workspace-")
        {
            let target = if event.id().as_ref().starts_with("workspace-") {
                app.webview_windows()
                    .into_values()
                    .find(|window| {
                        window.is_focused().unwrap_or(false)
                            && workspace::is_document(app, window.label())
                    })
                    .map(|window| window.label().to_string())
                    .unwrap_or_else(|| "main".into())
            } else {
                "main".into()
            };
            let _ = app.emit_to(&target, "library-command", event.id().as_ref());
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests;
