//! Excalidraw library item types shared between `fdl_document` (JSON serialization) and `fdl_core`.

use super::mutate::get_updated_timestamp;
use super::random::random_id;
use super::types::Element;
use serde_json::{Map, Value};

/// `EXPORT_DATA_TYPES.excalidrawLibrary`.
pub const EXPORT_DATA_TYPE_LIBRARY: &str = "excalidrawlib";
/// `VERSIONS.excalidrawLibrary`: the version written.
pub const LIBRARY_FILE_VERSION: u32 = 2;

/// `LibraryItem["status"]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryStatus { Published, Unpublished }

impl LibraryStatus {
    pub fn as_str(self) -> &'static str { match self { LibraryStatus::Published => "published", LibraryStatus::Unpublished => "unpublished" } }
}

/// `LibraryItem`.
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryItem {
    pub id: String,
    pub status: LibraryStatus,
    pub elements: Vec<Element>,
    /// Epoch ms.
    pub created: i64,
    pub name: Option<String>,
    /// Keys we don't model (`error`, a host's own), written back as they came.
    pub extra: Map<String, Value>,
}

impl LibraryItem {
    /// A new personal item (`actionAddToLibrary`: `randomId()`, `Date.now()`).
    pub fn new(elements: Vec<Element>) -> LibraryItem {
        LibraryItem { id: random_id(), status: LibraryStatus::Unpublished, elements, created: get_updated_timestamp(), name: None, extra: Map::new() }
    }
}
