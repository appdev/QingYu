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
    /// 原子打开或创建今日笔记：避免多端并发建文件夹与重复建日记
    OpenToday {
        #[serde(default)]
        today_folder: String,
        date_key: String,
        title: String,
        #[serde(default)]
        long_title: String,
        day_start_ms: f64,
        day_end_ms: f64,
        #[serde(default)]
        now_ms: Option<f64>,
        #[serde(default = "default_true")]
        activate: bool,
    },
    /// 重命名笔记：替换正文首行标题、生成文件名并重写全库指向它的链接
    RenameNote {
        id: String,
        title: String,
    },
    /// 确认标题（保存并同步文件名 + 重写全库链接）
    ConfirmTitle {
        id: String,
        source: String,
        #[serde(default)]
        expected_source: Option<String>,
    },
}

pub struct CommandOutcome {
    pub note_id: Option<String>,
    pub created: Option<bool>,
}

#[cfg(feature = "app")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandReply {
    #[serde(flatten)]
    pub snapshot: SnapshotReply,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<bool>,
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

fn find_daily_folder<'a>(folders: &'a [Folder], today_folder: &str) -> Option<&'a Folder> {
    if !today_folder.is_empty() {
        if let Some(found) = folders.iter().find(|f| f.id == today_folder) {
            return Some(found);
        }
    }
    let mut matches: Vec<&Folder> = folders
        .iter()
        .filter(|f| {
            let n = normalized_folder_name(&f.name);
            n == "每日笔记" || n == "daily"
        })
        .collect();
    matches.sort_by_key(|f| {
        if f.path.is_empty() {
            1
        } else {
            f.path.split('/').count()
        }
    });
    matches.into_iter().next()
}

fn looks_iso_dated(title: &str) -> bool {
    let b = title.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
}

fn daily_note_id(folder_id: &str, date_key: &str, generation: u64) -> String {
    use sha2::{Digest, Sha256};
    let payload = serde_json::json!([folder_id, date_key, generation]).to_string();
    let digest = Sha256::digest(payload.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn apply_title_change(
    library: &Library,
    before: &Note,
    updated: Note,
    time: f64,
) -> Library {
    let renamed = updated.title != before.title && updated.title.is_some();
    let new_title = updated.title.as_deref().unwrap_or("");
    let notes = library
        .notes
        .iter()
        .map(|other| {
            if other.id == updated.id {
                let mut current = updated.clone();
                if renamed && !current.read_only && !current.trashed {
                    let retargeted =
                        note_links::retarget_note_links(library, before, new_title, &current);
                    if retargeted != current.source {
                        current.source = retargeted;
                    }
                }
                if current.source != before.source {
                    current.updated_at = time;
                }
                current
            } else if renamed && !other.read_only && !other.trashed {
                let retargeted = note_links::retarget_note_links(library, before, new_title, other);
                if retargeted != other.source {
                    let mut edited = other.clone();
                    edited.source = retargeted;
                    edited.updated_at = time;
                    edited
                } else {
                    other.clone()
                }
            } else {
                other.clone()
            }
        })
        .collect();
    Library {
        notes,
        ..library.clone()
    }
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
                    created: Some(true),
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
                Ok(CommandOutcome {
                    note_id: None,
                    created: None,
                })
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
                Ok(CommandOutcome {
                    note_id: None,
                    created: None,
                })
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
                Ok(CommandOutcome {
                    note_id: None,
                    created: None,
                })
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
                Ok(CommandOutcome {
                    note_id: None,
                    created: None,
                })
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
                    created: Some(true),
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
                    created: Some(true),
                })
            }
            NoteCommand::OpenToday {
                today_folder,
                date_key,
                title,
                long_title,
                day_start_ms,
                day_end_ms,
                now_ms,
                activate,
            } => {
                let folder = find_daily_folder(&self.data.folders, &today_folder);
                let folder_id_existing = folder.map(|f| f.id.clone());
                let mut live: Vec<&Note> = self
                    .data
                    .notes
                    .iter()
                    .filter(|n| !n.trashed && !n.read_only)
                    .collect();
                live.sort_by(|a, b| {
                    a.created_at
                        .partial_cmp(&b.created_at)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                let matches_title = |n: &Note| -> bool {
                    let t = n.title.as_deref().unwrap_or("");
                    let d = note_links::note_display_title(n);
                    t == date_key
                        || d == date_key
                        || (!long_title.is_empty() && (t == long_title || d == long_title))
                };
                let existing_note_id = folder_id_existing
                    .as_deref()
                    .and_then(|fid| {
                        live.iter()
                            .find(|n| {
                                n.folder_id == fid
                                    && n.created_at >= day_start_ms
                                    && n.created_at < day_end_ms
                            })
                            .or_else(|| {
                                live.iter()
                                    .find(|n| n.folder_id == fid && matches_title(n))
                            })
                    })
                    .or_else(|| {
                        live.iter().find(|n| {
                            matches_title(n)
                                && live.iter().all(|other| {
                                    other.folder_id != n.folder_id
                                        || looks_iso_dated(other.title.as_deref().unwrap_or(""))
                                        || looks_iso_dated(&note_links::note_display_title(other))
                                })
                        })
                    })
                    .map(|n| n.id.clone());

                if let Some(found_id) = existing_note_id {
                    if activate && self.data.active_id != found_id {
                        self.data.active_id = found_id.clone();
                        self.persist_index(&self.data, self.revision)?;
                    }
                    return Ok(CommandOutcome {
                        note_id: Some(found_id),
                        created: Some(false),
                    });
                }

                let target_folder_id = match folder_id_existing {
                    Some(fid) => fid,
                    None => {
                        self.folder_change("create", "default", "每日笔记", None)?;
                        find_daily_folder(&self.data.folders, &today_folder)
                            .ok_or("无法创建每日笔记文件夹")?
                            .id
                            .clone()
                    }
                };
                let mut generation = 0u64;
                let mut note_id = daily_note_id(&target_folder_id, &date_key, generation);
                while self.data.notes.iter().any(|n| n.id == note_id) {
                    generation += 1;
                    note_id = daily_note_id(&target_folder_id, &date_key, generation);
                }
                let time = now_ms.unwrap_or_else(now);
                let mut next = self.data.clone();
                next.notes.insert(
                    0,
                    Note {
                        id: note_id.clone(),
                        folder_id: target_folder_id,
                        source: format!("# {title}\n"),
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
                    next.active_id = note_id.clone();
                }
                self.commit(next, "create")?;
                Ok(CommandOutcome {
                    note_id: Some(note_id),
                    created: Some(true),
                })
            }
            NoteCommand::RenameNote { id: note_id, title } => {
                let trimmed = title.trim();
                if trimmed.is_empty()
                    || trimmed.chars().count() > 500
                    || trimmed.chars().any(|c| matches!(c, '\r' | '\n' | '\0'))
                {
                    return Err("文件名称无效，不能包含换行或为空".into());
                }
                if note_links::first_title_text(trimmed).is_empty() {
                    return Err("请输入有效的标题文字".into());
                }
                let before = self
                    .data
                    .notes
                    .iter()
                    .find(|n| n.id == note_id)
                    .ok_or("笔记不存在")?
                    .clone();
                if before.read_only || before.trashed {
                    return Err("当前笔记不可重命名".into());
                }
                let source = note_links::replace_first_title_line(&before.source, trimmed);
                let (next_title, next_follow) =
                    note_links::title_from_source(&self.data.notes, &before, &source, false);
                let time = now();
                if before.follow_title != next_follow || before.title != next_title {
                    let mut updated = before.clone();
                    updated.source = source;
                    updated.title = next_title;
                    updated.follow_title = next_follow;
                    let next = apply_title_change(&self.data, &before, updated, time);
                    self.commit(next, "title-edit")?;
                } else if before.source != source {
                    let mut next = self.data.clone();
                    if let Some(n) = next.notes.iter_mut().find(|n| n.id == note_id) {
                        n.source = source;
                        n.updated_at = time;
                    }
                    self.commit(next, "edit")?;
                }
                Ok(CommandOutcome {
                    note_id: Some(note_id),
                    created: None,
                })
            }
            NoteCommand::ConfirmTitle {
                id: note_id,
                source,
                expected_source,
            } => {
                let before = self
                    .data
                    .notes
                    .iter()
                    .find(|n| n.id == note_id)
                    .ok_or("笔记不存在")?
                    .clone();
                if let Some(ref expected) = expected_source {
                    if before.source != *expected || before.trashed {
                        return Err("笔记正文已更新，请重新查看引用".into());
                    }
                }
                let changed = before.source != source;
                if changed && before.read_only {
                    return Err("文件内容损坏或不可读，已阻止覆盖".into());
                }
                let time = now();
                if !before.trashed && !before.read_only {
                    let (next_title, next_follow) =
                        note_links::title_from_source(&self.data.notes, &before, &source, true);
                    if next_follow != before.follow_title {
                        let mut updated = before.clone();
                        updated.source = source;
                        updated.title = next_title;
                        updated.follow_title = next_follow;
                        let next = apply_title_change(&self.data, &before, updated, time);
                        self.commit(next, "title-edit")?;
                        return Ok(CommandOutcome {
                            note_id: Some(note_id),
                            created: None,
                        });
                    }
                }
                if changed {
                    let mut next = self.data.clone();
                    if let Some(n) = next.notes.iter_mut().find(|n| n.id == note_id) {
                        n.source = source;
                        n.updated_at = time;
                    }
                    self.commit(next, "edit")?;
                }
                Ok(CommandOutcome {
                    note_id: Some(note_id),
                    created: None,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_commands_create_pin_move_trash_share_duplicate_and_create_memo() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = DiskLibrary::open(dir.path().to_path_buf(), None).unwrap();

        // Create note
        let created = store
            .apply_note_command(NoteCommand::CreateNote {
                id: None,
                folder_id: "default".into(),
                title: "初稿".into(),
                source: "# 初稿\n\n正文".into(),
                created_at: Some(1000.0),
                activate: true,
            })
            .unwrap()
            .note_id
            .unwrap();
        assert_eq!(store.data.active_id, created);

        // Pin & Share
        store
            .apply_note_command(NoteCommand::TogglePin {
                id: created.clone(),
            })
            .unwrap();
        assert!(store.data.notes.iter().find(|n| n.id == created).unwrap().pinned);
        store
            .apply_note_command(NoteCommand::SetShare {
                id: created.clone(),
                share: NoteShare {
                    status: ShareStatus::Shared,
                    url: Some("https://share.example.com/n/1".into()),
                },
            })
            .unwrap();
        assert!(store
            .apply_note_command(NoteCommand::SetShare {
                id: created.clone(),
                share: NoteShare {
                    status: ShareStatus::Shared,
                    url: Some("javascript:alert(1)".into()),
                },
            })
            .is_err());

        // Duplicate computes " Copy" / " Copy 2" and strips share
        let copy1 = store
            .apply_note_command(NoteCommand::DuplicateNote {
                id: created.clone(),
                new_id: None,
                activate: true,
            })
            .unwrap()
            .note_id
            .unwrap();
        let copy1_note = store.data.notes.iter().find(|n| n.id == copy1).unwrap();
        assert_eq!(copy1_note.title.as_deref(), Some("初稿 Copy"));
        assert!(copy1_note.share.is_none());
        let copy2 = store
            .apply_note_command(NoteCommand::DuplicateNote {
                id: created.clone(),
                new_id: None,
                activate: false,
            })
            .unwrap()
            .note_id
            .unwrap();
        assert_eq!(
            store.data.notes.iter().find(|n| n.id == copy2).unwrap().title.as_deref(),
            Some("初稿 Copy 2")
        );
        assert_eq!(store.data.active_id, copy1);

        // Trash & restore via MoveNote
        store
            .apply_note_command(NoteCommand::TrashNote {
                id: created.clone(),
                trashed: true,
            })
            .unwrap();
        assert!(store.data.notes.iter().find(|n| n.id == created).unwrap().trashed);
        store
            .apply_note_command(NoteCommand::MoveNote {
                id: created.clone(),
                folder_id: "default".into(),
                source: None,
            })
            .unwrap();
        assert!(!store.data.notes.iter().find(|n| n.id == created).unwrap().trashed);

        // CreateMemo creates 随记 folder on demand and deduplicates timestamps
        let m1 = store
            .apply_note_command(NoteCommand::CreateMemo {
                source: "hello #ideas".into(),
                stem: "2026-12-03 16-00-00".into(),
                now_ms: Some(2000.0),
            })
            .unwrap()
            .note_id
            .unwrap();
        let m2 = store
            .apply_note_command(NoteCommand::CreateMemo {
                source: "second".into(),
                stem: "2026-12-03 16-00-00".into(),
                now_ms: Some(2001.0),
            })
            .unwrap()
            .note_id
            .unwrap();
        assert_eq!(
            store.data.notes.iter().find(|n| n.id == m1).unwrap().title.as_deref(),
            Some("2026-12-03 16-00-00")
        );
        assert_eq!(
            store.data.notes.iter().find(|n| n.id == m2).unwrap().title.as_deref(),
            Some("2026-12-03 16-00-00 1")
        );
        // Active note stays unchanged when creating memos
        assert_eq!(store.data.active_id, copy1);
    }

    #[test]
    fn open_today_and_rename_note_with_link_retargeting_work_in_rust() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = DiskLibrary::open(dir.path().to_path_buf(), None).unwrap();

        // OpenToday creates folder & note once, second call reopens it
        let first = store
            .apply_note_command(NoteCommand::OpenToday {
                today_folder: String::new(),
                date_key: "2026-12-03".into(),
                title: "2026-12-03".into(),
                long_title: "2026年12月3日".into(),
                day_start_ms: 1_000_000.0,
                day_end_ms: 2_000_000.0,
                now_ms: Some(1_500_000.0),
                activate: true,
            })
            .unwrap();
        assert_eq!(first.created, Some(true));
        let today_id = first.note_id.unwrap();
        assert_eq!(store.data.active_id, today_id);

        let second = store
            .apply_note_command(NoteCommand::OpenToday {
                today_folder: String::new(),
                date_key: "2026-12-03".into(),
                title: "2026-12-03".into(),
                long_title: "2026年12月3日".into(),
                day_start_ms: 1_000_000.0,
                day_end_ms: 2_000_000.0,
                now_ms: Some(1_600_000.0),
                activate: true,
            })
            .unwrap();
        assert_eq!(second.created, Some(false));
        assert_eq!(second.note_id.as_deref(), Some(today_id.as_str()));

        // Create two linked notes, then rename target and confirm both wiki & markdown links rewrite
        let target_id = store
            .apply_note_command(NoteCommand::CreateNote {
                id: None,
                folder_id: "default".into(),
                title: "项目方案".into(),
                source: "# 项目方案\n\n详细内容".into(),
                created_at: Some(3_000_000.0),
                activate: true,
            })
            .unwrap()
            .note_id
            .unwrap();
        let target_path = store
            .data
            .notes
            .iter()
            .find(|n| n.id == target_id)
            .unwrap()
            .path
            .clone();
        let referrer_id = store
            .apply_note_command(NoteCommand::CreateNote {
                id: None,
                folder_id: "default".into(),
                title: "总览".into(),
                source: format!(
                    "# 总览\n\n见 [[项目方案#步骤|看这里]] 和 [旧链接]({})。\n\n`[[项目方案]]`\n",
                    target_path.replace(' ', "%20")
                ),
                created_at: Some(3_000_001.0),
                activate: false,
            })
            .unwrap()
            .note_id
            .unwrap();

        store
            .apply_note_command(NoteCommand::RenameNote {
                id: target_id.clone(),
                title: "新方案".into(),
            })
            .unwrap();
        let renamed_target = store.data.notes.iter().find(|n| n.id == target_id).unwrap();
        assert_eq!(renamed_target.title.as_deref(), Some("新方案"));
        assert!(renamed_target.source.starts_with("# 新方案\n"));

        let referrer = store
            .data
            .notes
            .iter()
            .find(|n| n.id == referrer_id)
            .unwrap();
        assert!(referrer.source.contains("[[备忘录/新方案#步骤|看这里]]"));
        assert!(referrer.source.contains("`[[项目方案]]`"));
        assert!(!referrer.source.contains(&target_path));

        // ConfirmTitle avoids collision when another note already has the same title
        let dup_id = store
            .apply_note_command(NoteCommand::CreateNote {
                id: None,
                folder_id: "default".into(),
                title: String::new(),
                source: String::new(),
                created_at: Some(3_000_002.0),
                activate: true,
            })
            .unwrap()
            .note_id
            .unwrap();
        store
            .apply_note_command(NoteCommand::ConfirmTitle {
                id: dup_id.clone(),
                source: "# 新方案\n\n另一篇".into(),
                expected_source: None,
            })
            .unwrap();
        let confirmed = store.data.notes.iter().find(|n| n.id == dup_id).unwrap();
        assert_eq!(confirmed.title.as_deref(), Some("新方案 2"));
        assert_eq!(confirmed.follow_title.as_deref(), Some("新方案"));
    }
}
