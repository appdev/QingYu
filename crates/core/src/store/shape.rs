//! The two-second library poll. Keep one stamp per visited directory or ignore file,
//! including empty directories that might gain their first note.
use super::{layout, meta};
use crate::vfs::{self, KindExt};
use std::{hash::{Hash, Hasher}, path::{Path, PathBuf}};

pub(super) fn directory(root: &Path) -> PathBuf {
    if crate::library_paths::flat_at(root) { root.join("docs") } else { root.to_path_buf() }
}

type Digests = std::collections::HashMap<PathBuf, (meta::Seen, u64)>;

fn shared(root: &Path, rel: &str, observe: &mut impl FnMut(&Path), old: &Digests, next: &mut Digests) -> std::io::Result<()> {
    let dir = root.join(rel);
    observe(&dir);
    let entries = match vfs::read_dir(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    for e in entries {
        let e = e?;
        let Some(name) = e.file_name().to_str().map(str::to_owned) else { continue };
        let child = format!("{rel}/{name}");
        let ty = e.file_type()?;
        if ty.fs_is_dir() && !name.ends_with(".tmp") {
            shared(root, &child, observe, old, next)?;
        } else if ty.fs_is_file() && crate::library_paths::shared_state(&child) {
            let p = e.path();
            observe(&p);
            let Some(seen) = meta::seen_now(&p) else { continue };
            // Retain a stable digest across the racy → settled transition. Never download a placeholder.
            let hash = match old.get(&p) {
                Some((last, hash)) if !cfg!(target_family = "wasm") && seen.stat == last.stat && last.contents.is_none() => *hash,
                _ if cfg!(all(not(unix), not(target_family = "wasm"))) => seen.stat.written,
                _ if seen.stat.dataless => seen.stat.written,
                _ => seen.contents.unwrap_or_else(|| meta::contents(&p)),
            };
            next.insert(p, (seen, hash));
        }
    }
    Ok(())
}

fn read(root: &Path, observe: &mut impl FnMut(&Path), cache: &mut Digests) -> (u64, bool) {
    let found = layout::scan_observing(&directory(root), &mut |_, _, _, _| true, observe);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // a folder of pictures shows by its pictures (`Store::list_with`)
    (found.dirs, found.docs, found.pdfs, found.pending, found.pictured).hash(&mut h);
    let mut next = Digests::default();
    let mut complete = !found.partial;
    for dir in [".quiet/meta", ".quiet/comments", ".quiet/trash", ".quiet/themes"] {
        complete &= shared(root, dir, observe, cache, &mut next).is_ok();
    }
    let mut files: Vec<_> = next.iter().map(|(p, (_, hash))| (p, hash)).collect();
    files.sort_unstable();
    files.hash(&mut h);
    *cache = next;
    (h.finish(), complete)
}

pub(super) fn shape_at(root: &Path) -> u64 { read(root, &mut |_| {}, &mut Digests::default()).0 }

/// Reuse the last shape while all filesystem inputs to its scan are unchanged.
#[derive(Default)]
pub struct FolderShape {
    cache: Digests,
    #[cfg(unix)]
    snapshot: Option<Snapshot>,
}

#[cfg(unix)]
struct Snapshot {
    dir: PathBuf,
    since: std::time::Instant,
    hash: u64,
    inputs: Vec<(PathBuf, Option<Stamp>)>,
}

#[cfg(unix)]
#[derive(PartialEq)]
struct Stamp { device: u64, inode: u64, modified: (i64, i64), changed: (i64, i64) }

#[cfg(unix)]
fn stamp(path: &Path) -> std::io::Result<Option<Stamp>> {
    use std::os::unix::fs::MetadataExt;
    match std::fs::metadata(path) {
        // A second-resolution stamp can stay equal across two directory edits.
        Ok(m) if m.mtime_nsec() == 0 && m.ctime_nsec() == 0 => Err(std::io::ErrorKind::Unsupported.into()),
        Ok(m) => Ok(Some(Stamp { device: m.dev(), inode: m.ino(), modified: (m.mtime(), m.mtime_nsec()), changed: (m.ctime(), m.ctime_nsec()) })),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl FolderShape {
    #[cfg(unix)]
    pub fn poll(&mut self, root: &Path) -> u64 {
        let dir = directory(root);
        // Periodically reconcile even on volumes that coalesce directory timestamps.
        if let Some(s) = &self.snapshot && s.dir == dir && s.since.elapsed().as_secs() < 60
            && s.inputs.iter().all(|(p, old)| stamp(p).is_ok_and(|now| &now == old)) { return s.hash }
        let mut inputs = vec![];
        let mut valid = true;
        let since = std::time::Instant::now();
        let (hash, complete) = read(root, &mut |p| match stamp(p) {
            Ok(s) => inputs.push((p.to_owned(), s)),
            Err(_) => valid = false,
        }, &mut self.cache);
        // As git's racy clean: a stamp from the last couple of seconds can still be shared by the next
        // edit (Linux stamps by clock tick), so a scan that saw one is not reused, only redone.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let settled = inputs.iter().all(|(_, s)| s.as_ref().is_none_or(|s| now - s.modified.0.max(s.changed.0) >= 2));
        self.snapshot = (valid && complete && settled).then_some(Snapshot { dir, since, hash, inputs });
        hash
    }

    #[cfg(not(unix))]
    pub fn poll(&mut self, root: &Path) -> u64 { read(root, &mut |_| {}, &mut self.cache).0 }
}
