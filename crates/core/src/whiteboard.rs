//! Whiteboard file access for local document exports.
pub use fdl_document::whiteboard::*;

/// A file's picture as a data URL: its own, else read from `.assets` under `root`.
pub fn data_url_in(root: &std::path::Path, f: &crate::board::types::FileData) -> Option<String> {
    use base64::Engine;
    if let Some(u) = &f.data_url && (f.path.is_none() || inline_picture_bytes(u).is_some()) { return Some(u.clone()); }
    let p = crate::library_paths::export_path_in(root, f.path.as_deref()?)?;
    let bytes = crate::vfs::read_bounded(&p, crate::vfs::EXPORT_FILE_LIMIT).ok()?;
    Some(format!("data:{};base64,{}", f.mime_type, base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// `svg` with images read from the library at `root` (or their data URL).
pub fn svg_in(board: &Board, root: &std::path::Path) -> String { board.svg(&ApproxMeasure, &|f| data_url_in(root, f)) }

/// The board as it leaves the library (a copy, an exported `.excalidraw`): each image file carries
/// its picture as a data URL, read from `.assets` under `root`.
pub fn with_inline_files(board: &Board, root: &std::path::Path, keep_path: bool) -> Board {
    let mut out = board.clone();
    for f in out.files.values_mut() {
        if f.path.is_none() { continue }
        if let Some(u) = data_url_in(root, f) {
            f.data_url = Some(u);
            if !keep_path { f.path = None; }
        }
    }
    out
}

/// `file_json` with the pictures inside (`with_inline_files`): what an export writes, so the file opens anywhere.
pub fn file_json_in(board: &Board, root: &std::path::Path) -> String { with_inline_files(board, root, false).file_json() }

/// Extension methods on `Board` for store-backed image inlining & SVG export.
pub trait BoardStoreExt {
    fn svg_in(&self, root: &std::path::Path) -> String;
    fn with_inline_files(&self, root: &std::path::Path, keep_path: bool) -> Board;
    fn file_json_in(&self, root: &std::path::Path) -> String;
}

impl BoardStoreExt for Board {
    fn svg_in(&self, root: &std::path::Path) -> String { svg_in(self, root) }
    fn with_inline_files(&self, root: &std::path::Path, keep_path: bool) -> Board { with_inline_files(self, root, keep_path) }
    fn file_json_in(&self, root: &std::path::Path) -> String { file_json_in(self, root) }
}
