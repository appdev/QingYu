//! 版本历史: a drawer on the right while the page itself shows the chosen
//! snapshot in place, read-only — the Google Docs / 飞书 shape. The drawer is
//! the index (grouped by day, with the size of each change); the page is the
//! preview; 显示改动 tints the blocks that version added or rewrote.
//!
//! Nothing here writes the previewed text back: the editor is put in reading
//! mode (`Editor::set_preview`) and `flush` refuses while a preview is up.

use crate::design::HEADER_H;
use crate::editor::core::Core;
use crate::input::{TextField, TextFieldEvent};
use crate::theme::{self, Theme};
use crate::ui::{format_date, format_time};
use crate::design::{Button, ButtonSize, Popover, Segment, Segmented, menu as dmenu};
use fdl_core::changes::Change;
use fdl_core::model::BlockId;
use fdl_core::versions::Version;
use fdl_core::remote::cloud::api::FileVersion;
use gpui::{prelude::FluentBuilder, *};
use std::collections::{HashMap, HashSet};

mod drawer;
pub(crate) use drawer::{Act, OnAct, banner, drawer};
mod versions;
pub(crate) use versions::{CloudReads, Versions};
#[cfg(not(target_family = "wasm"))]
pub(crate) use drawer::ask;

pub type Past = ();

/// 撤回这一轮 / 撤回这次改动 are offered: only when folder history is available.
pub(crate) const UNDO: bool = false;

/// The drawer sits inside the note, flush with its right edge.
pub const DRAWER_W: f32 = 300.;
pub const BANNER_H: f32 = 40.;

pub struct HistoryView {
    pub id: String,
    pub versions: Vec<Version>,
    pub selected: Option<String>,
    /// 显示改动: tint the blocks this version added or rewrote.
    pub marks: bool,
    /// 仅看命名版本.
    pub named_only: bool,
    /// `+lines −lines` per snapshot, against the one before it.
    pub delta: HashMap<String, (usize, usize)>,
    pub error: Option<String>,
    pub list_scroll: ScrollHandle,
    /// The file's versions in the cloud (cloud sync), newest first, once read; `cloud_from`: its
    /// top-level folder and path there, while it syncs.
    pub cloud: Vec<FileVersion>,
    pub cloud_from: Option<(String, String)>,
}

/// What a cloud version is called in `selected` (local snapshots go by their file name).
pub(crate) const CLOUD: &str = "cloud:";

pub(crate) fn cloud_sha(name: &str) -> Option<&str> { name.strip_prefix(CLOUD) }

/// A row of the drawer: a snapshot kept here, or a version in the cloud.
pub(crate) enum Row<'a> { Local(&'a Version), Cloud(&'a FileVersion) }
impl Row<'_> {
    pub(crate) fn ms(&self) -> u64 { match self { Row::Local(v) => v.ms, Row::Cloud(v) => v.time } }
    pub(crate) fn name(&self) -> String { match self { Row::Local(v) => v.name.clone(), Row::Cloud(v) => format!("{CLOUD}{}", v.sha.as_deref().unwrap_or_default()) } }
}

/// The editor state before the preview began — document, caret, selection and
/// undo stack — so 返回当前 is exact.
pub struct Preview {
    pub core: Core,
    pub reading: bool,
    pub name: String,
}

pub struct VersionRename {
    pub name: String,
    pub field: Entity<TextField>,
    pub(crate) _subs: Vec<Subscription>,
}

pub(crate) fn day_key(secs: u64) -> (i64, u32, u32) {
    let (y, m, d, _, _) = crate::time::civil(secs);
    (y, m, d)
}

pub(crate) fn day_label(secs: u64) -> SharedString {
    let now = crate::time::now();
    let day = day_key(secs);
    if day == day_key(now) {
        crate::l10n::tr("今天", "Today").into()
    } else if day == day_key(now.saturating_sub(86_400)) {
        crate::l10n::tr("昨天", "Yesterday").into()
    } else {
        format_date(secs).into()
    }
}

pub(crate) fn hhmm(secs: u64) -> String {
    let (_, _, _, h, mi) = crate::time::civil(secs);
    format!("{h:02}:{mi:02}")
}

/// `+12 行 −3 行`, or the note that this is the earliest snapshot.
pub(crate) fn delta_text(name: &str, delta: &HashMap<String, (usize, usize)>) -> String {
    match delta.get(name).copied() {
        None => crate::l10n::tr("最早的一份", "Earliest").to_string(),
        // Same line count, different text (a rewrite inside one line): the
        // version exists, it just cannot be summarised in lines.
        Some((0, 0)) => crate::l10n::tr("与上一份同行数", "Same length").to_string(),
        Some((a, 0)) => crate::localized_format!("+{} 行", "+{} lines", a),
        Some((0, r)) => crate::localized_format!("−{} 行", "−{} lines", r),
        Some((a, r)) => crate::localized_format!("+{} 行 −{} 行", "+{} −{} lines", a, r),
    }
}

