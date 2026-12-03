//! 桌面端与网页端共用的笔记意图命令。
//! 前端只发操作意图（新建、置顶、移动、删除、复制、分享、新建随记），规则与落盘集中在 Rust 端。

use super::*;
use serde::Deserialize;
#[cfg(feature = "app")]
use serde::Serialize;
use unicode_normalization::UnicodeNormalization;

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum NoteCommand {
    CreateNote {
        #[serde(default)]
        id: Option<String>,
        folder_id: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        source: String,
        #[serde(default)]
        created_at: Option<f64>,
        #[serde(default = "default_true")]
        activate: bool,
    },
    TogglePin {
        id: String,
    },
    TrashNote {
        id: String,
        #[serde(default = "default_true")]
        trashed: bool,
    },
    MoveNote {
        id: String,
        folder_id: String,
        #[serde(default)]
        source: Option<String>,
    },
    SetShare {
        id: String,
        share: NoteShare,
    },
    DuplicateNote {
        id: String,
        #[serde(default)]
        new_id: Option<String>,
        #[serde(default = "default_true")]
        activate: bool,
    },
    CreateMemo {
        source: String,
        stem: String,
        #[serde(default)]
        now_ms: Option<f64>,
    },
}

pub struct CommandOutcome {
    pub note_id: Option<String>,
}

#[cfg(feature = "app")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandReply {
    #[serde(flatten)]
    pub snapshot: SnapshotReply,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_id: Option<String>,
}

/// 与前端 validShare 一致：分享链接只允许 http(s)，长度不超过 2048，不能含空白字符。
pub(crate) fn valid_share(share: &NoteShare) -> bool {
    share.url.as_deref().is_none_or(|url| {
        url.len() <= 2048
            && (url.starts_with("https://") || url.starts_with("http://"))
            && !url.chars().any(char::is_whitespace)
    })
}

fn normalized_folder_name(value: &str) -> String {
    value
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .collect::<String>()
        .trim()
        .to_lowercase()
}

fn is_memo_folder_name(value: &str) -> bool {
    let normalized = normalized_folder_name(value);
    normalized == "随记" || normalized == "jots"
}

fn find_memo_folder(folders: &[Folder]) -> Option<&Folder> {
    let roots = || {
        folders
            .iter()
            .filter(|folder| folder.id != "default" && !folder.path.contains('/'))
    };
    roots()
        .find(|folder| normalized_folder_name(&folder.name) == "随记")
        .or_else(|| roots().find(|folder| is_memo_folder_name(&folder.name)))
}

fn note_display_title(note: &Note) -> String {
    let body = search::markdown_body(&note.source);
    if let Some(first_line) = body.lines().find(|line| !line.trim().is_empty()) {
        let title = search::plain_markdown_line(first_line);
        if !title.is_empty() {
            return title;
        }
    }
    if let Some(title) = note.title.as_deref().filter(|t| !t.is_empty()) {
        return title.to_owned();
    }
    if let Some(filename) = note.filename.as_deref() {
        let stem = strip_extension(filename);
        if !stem.is_empty() {
            return stem.to_owned();
        }
    }
    "未命名".to_owned()
}

fn strip_extension(filename: &str) -> &str {
    match filename.rfind('.') {
        Some(pos) if pos > 0 => &filename[..pos],
        _ => filename,
    }
}

fn strip_copy_suffix(value: &str) -> &str {
    if let Some(prefix) = value.strip_suffix(" Copy") {
        return prefix;
    }
    if let Some(idx) = value.rfind(" Copy ") {
        let rest = &value[idx + " Copy ".len()..];
        if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
            return &value[..idx];
        }
    }
    value
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

impl DiskLibrary {
    pub(crate) fn apply_note_command(&mut self, command: NoteCommand) -> Result<CommandOutcome> {
        match command {
            NoteCommand::CreateNote {
                id: requested_id,
                folder_id,
                title,
                source,
                created_at,
                activate,
            } => {
                if !self.data.folders.iter().any(|f| f.id == folder_id) {
                    return Err("文件夹不存在".into());
                }
                let note_id = match requested_id {
                    Some(value) => {
                        if Uuid::parse_str(&value).is_err()
                            || self.data.notes.iter().any(|n| n.id == value)
                        {
                            return Err("笔记 ID 无效或重复".into());
                        }
                        value
                    }
                    None => id(),
                };
                let time = created_at.unwrap_or_else(now);
                let mut next = self.data.clone();
                next.notes.insert(
                    0,
                    Note {
                        id: note_id.clone(),
                        folder_id,
                        source,
                        created_at: time,
                        updated_at: time,
                        title: (!title.is_empty()).then_some(title),
                        pinned: false,
                        trashed: false,
                        conflict_of: None,
                        path: String::new(),
                        read_only: false,
                        filename: None,
                        share: None,
                        follow_title: None,
                    },
                );
                if activate || next.active_id.is_empty() {
                    next.active_id = note_id.clone();
                }
                self.commit(next, "create")?;
                Ok(CommandOutcome {
                    note_id: Some(note_id),
                })
            }
            NoteCommand::TogglePin { id: note_id } => {
                let mut next = self.data.clone();
                let note = next
                    .notes
                    .iter_mut()
                    .find(|n| n.id == note_id)
                    .ok_or("笔记不存在")?;
                note.pinned = !note.pinned;
                self.commit(next, "edit")?;
                Ok(CommandOutcome { note_id: None })
            }
            NoteCommand::TrashNote {
                id: note_id,
                trashed,
            } => {
                let mut next = self.data.clone();
                let note = next
                    .notes
                    .iter_mut()
                    .find(|n| n.id == note_id)
                    .ok_or("笔记不存在")?;
                note.trashed = trashed;
                self.commit(next, "edit")?;
                Ok(CommandOutcome { note_id: None })
            }
            NoteCommand::MoveNote {
                id: note_id,
                folder_id,
                source,
            } => {
                if !self.data.folders.iter().any(|f| f.id == folder_id) {
                    return Err("文件夹不存在".into());
                }
                let mut next = self.data.clone();
                let note = next
                    .notes
                    .iter_mut()
                    .find(|n| n.id == note_id)
                    .ok_or("笔记不存在")?;
                note.folder_id = folder_id;
                note.trashed = false;
                if let Some(updated_source) = source {
                    if note.source != updated_source {
                        if note.read_only {
                            return Err("文件内容损坏或不可读，已阻止覆盖".into());
                        }
                        note.source = updated_source;
                        note.updated_at = now();
                    }
                }
                self.commit(next, "edit")?;
                Ok(CommandOutcome { note_id: None })
            }
            NoteCommand::SetShare { id: note_id, share } => {
                if !valid_share(&share) {
                    return Err("分享链接无效".into());
                }
                let mut next = self.data.clone();
                let note = next
                    .notes
                    .iter_mut()
                    .find(|n| n.id == note_id)
                    .ok_or("笔记不存在")?;
                note.share = Some(share);
                self.commit(next, "edit")?;
                Ok(CommandOutcome { note_id: None })
            }
            NoteCommand::DuplicateNote {
                id: source_id,
                new_id,
                activate,
            } => {
                let original = self
                    .data
                    .notes
                    .iter()
                    .find(|n| n.id == source_id)
                    .ok_or("笔记不存在")?
                    .clone();
                if original.read_only {
                    return Err("文件不可读，无法复制".into());
                }
                let duplicate_id = match new_id {
                    Some(value) => {
                        if Uuid::parse_str(&value).is_err()
                            || self.data.notes.iter().any(|n| n.id == value)
                        {
                            return Err("笔记 ID 无效或重复".into());
                        }
                        value
                    }
                    None => id(),
                };
                let raw_base = match original.filename.as_deref() {
                    Some(filename) => strip_extension(filename).to_owned(),
                    None => note_display_title(&original),
                };
                let base = truncate_chars(strip_copy_suffix(&raw_base), 145);
                let existing_titles: HashSet<String> = self
                    .data
                    .notes
                    .iter()
                    .filter(|other| other.folder_id == original.folder_id)
                    .map(|other| {
                        other
                            .title
                            .clone()
                            .unwrap_or_else(|| note_display_title(other))
                    })
                    .collect();
                let mut title = format!("{base} Copy");
                let mut suffix = 2usize;
                while existing_titles.contains(&title) {
                    title = format!("{base} Copy {suffix}");
                    suffix += 1;
                }
                let time = now();
                let mut next = self.data.clone();
                next.notes.insert(
                    0,
                    Note {
                        id: duplicate_id.clone(),
                        folder_id: original.folder_id,
                        source: original.source,
                        created_at: time,
                        updated_at: time,
                        title: Some(title),
                        pinned: false,
                        trashed: false,
                        conflict_of: None,
                        path: String::new(),
                        read_only: false,
                        filename: None,
                        share: None,
                        follow_title: None,
                    },
                );
                if activate || next.active_id.is_empty() {
                    next.active_id = duplicate_id.clone();
                }
                self.commit(next, &format!("duplicate:{source_id}"))?;
                Ok(CommandOutcome {
                    note_id: Some(duplicate_id),
                })
            }
            NoteCommand::CreateMemo {
                source,
                stem,
                now_ms,
            } => {
                let folder_id = match find_memo_folder(&self.data.folders) {
                    Some(folder) => folder.id.clone(),
                    None => {
                        self.folder_change("create", "default", "随记", None)?;
                        find_memo_folder(&self.data.folders)
                            .ok_or("无法创建随记文件夹")?
                            .id
                            .clone()
                    }
                };
                let existing: HashSet<&str> = self
                    .data
                    .notes
                    .iter()
                    .filter(|n| !n.trashed && n.folder_id == folder_id)
                    .filter_map(|n| n.title.as_deref())
                    .collect();
                let mut title = stem.clone();
                let mut suffix = 1usize;
                while existing.contains(title.as_str()) {
                    title = format!("{stem} {suffix}");
                    suffix += 1;
                }
                let note_id = id();
                let time = now_ms.unwrap_or_else(now);
                let mut next = self.data.clone();
                next.notes.insert(
                    0,
                    Note {
                        id: note_id.clone(),
                        folder_id,
                        source,
                        created_at: time,
                        updated_at: time,
                        title: Some(title),
                        pinned: false,
                        trashed: false,
                        conflict_of: None,
                        path: String::new(),
                        read_only: false,
                        filename: None,
                        share: None,
                        follow_title: None,
                    },
                );
                if next.active_id.is_empty() {
                    next.active_id = note_id.clone();
                }
                self.commit(next, "create")?;
                Ok(CommandOutcome {
                    note_id: Some(note_id),
                })
            }
        }
    }
}
