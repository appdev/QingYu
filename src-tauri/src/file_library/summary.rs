use super::card_preview::{bounded, PREVIEW_SCAN_BYTES};
use super::search::{markdown_body, plain_markdown_line};
use super::{DiskLibrary, Folder, Library, Note, NoteShare};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NotePreviewMeta {
    pub preview_title: String,
    pub summary: String,
    pub first_image: Option<String>,
    pub byte_len: usize,
}

/// IPC 轻量笔记结构：非活跃且未加载正文的笔记只传摘要与首图，不传完整 `source`。
#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SlimNote {
    pub id: String,
    pub folder_id: String,
    pub source: String,
    pub created_at: f64,
    pub updated_at: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub pinned: bool,
    pub trashed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_of: Option<String>,
    pub path: String,
    pub read_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub share: Option<NoteShare>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow_title: Option<String>,
    pub source_loaded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_image: Option<String>,
    pub byte_len: usize,
}

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SlimLibrary {
    pub version: u8,
    pub folders: Vec<Folder>,
    pub notes: Vec<SlimNote>,
    pub active_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync: Option<serde_json::Value>,
}

#[derive(Serialize)]
pub struct SlimSnapshot {
    pub library: SlimLibrary,
    pub root: String,
    pub revision: u64,
    pub trashed_folders: Vec<String>,
}

/// 按需读取单篇/批量笔记正文时返回的结构。
#[derive(Clone, Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NoteBody {
    pub id: String,
    pub source: String,
    pub updated_at: f64,
    pub read_only: bool,
    pub byte_len: usize,
}

/// 轻量提交时的笔记输入：携带 `source_loaded == Some(false)` 时，
/// Rust 侧自动用 `DiskLibrary` 内存中的真实正文补回，杜绝覆盖未加载笔记。
#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CommitNote {
    pub id: String,
    pub folder_id: String,
    pub source: String,
    pub created_at: f64,
    pub updated_at: f64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub trashed: bool,
    #[serde(default)]
    pub conflict_of: Option<String>,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub share: Option<NoteShare>,
    #[serde(default)]
    pub follow_title: Option<String>,
    #[serde(default)]
    pub source_loaded: Option<bool>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CommitLibrary {
    pub version: u8,
    pub folders: Vec<Folder>,
    pub notes: Vec<CommitNote>,
    pub active_id: String,
    #[serde(default)]
    pub sync: Option<serde_json::Value>,
}

fn skip_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*(?:[-=]{3,}|`{3,}.*|~{3,}.*|\$\$)\s*$").unwrap())
}

fn fence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*(`{3,}|~{3,})").unwrap())
}

fn image_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)!\[(?:\\.|[^\]\\])*\]\(\s*(<[^>]+>|[^\s)]+)|<img\b[^>]*?\bsrc\s*=\s*["']([^"']+)["']"#,
        )
        .unwrap()
    })
}

fn image_ext_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\.(?:png|jpe?g|gif|webp|heic|heif|avif|bmp|tiff?)(?:[?#]|$)").unwrap()
    })
}

fn is_local_asset(target: &str) -> bool {
    let t = target.trim();
    if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    !(lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("data:")
        || lower.starts_with("mailto:")
        || lower.starts_with("blob:")
        || lower.starts_with("javascript:"))
}

fn first_local_image(body: &str) -> Option<String> {
    let mut fence = String::new();
    for line in body.lines() {
        if let Some(caps) = fence_re().captures(line) {
            let marker = caps.get(1).map_or("", |m| m.as_str());
            if fence.is_empty() {
                fence = marker.to_string();
            } else if marker.starts_with(&fence) {
                fence.clear();
            }
            continue;
        }
        if !fence.is_empty() {
            continue;
        }
        for caps in image_re().captures_iter(line) {
            let raw = caps
                .get(1)
                .or_else(|| caps.get(2))
                .map_or("", |m| m.as_str())
                .trim_matches(|c| c == '<' || c == '>');
            if is_local_asset(raw) && image_ext_re().is_match(raw) {
                return Some(raw.to_string());
            }
        }
    }
    None
}

/// 在 Rust 侧提取笔记列表展示所需的轻量元数据（标题、摘要、首图、字节长度），
/// 与前端 `src/document-text.ts` 的 `noteText` / `firstLocalImage` 行为保持一致。
pub(crate) fn extract_preview(source: &str) -> NotePreviewMeta {
    // 只看开头 32 KiB，超大笔记也不会整篇扫描；字节长度仍按全文算。
    let body = bounded(markdown_body(source), PREVIEW_SCAN_BYTES);
    let mut title = String::new();
    let mut summary = String::new();

    for line in body.lines() {
        if line.trim().is_empty() || skip_line_re().is_match(line) {
            continue;
        }
        let text = plain_markdown_line(line);
        if text.is_empty() {
            continue;
        }
        if title.is_empty() {
            title = text.chars().take(160).collect();
        } else {
            summary = text.chars().take(180).collect();
            break;
        }
    }

    if summary.is_empty() {
        summary = "无更多文本".to_string();
    }

    NotePreviewMeta {
        preview_title: title,
        summary,
        first_image: first_local_image(body),
        byte_len: source.len(),
    }
}

fn memo_folder_id(folders: &[Folder]) -> Option<&str> {
    let is_root = |f: &&Folder| f.id != "default" && !f.path.contains('/');
    folders
        .iter()
        .filter(is_root)
        .find(|f| f.name.trim() == "随记")
        .or_else(|| {
            folders
                .iter()
                .filter(is_root)
                .find(|f| f.name.trim().eq_ignore_ascii_case("jots"))
        })
        .map(|f| f.id.as_str())
}

impl DiskLibrary {
    /// 生成轻量快照：保留 `active_id`、`loaded_ids` 以及未移入废纸篓的随记正文
    /// （随记时间线和侧栏待办/标签统计都直接依赖正文），其余笔记仅传输列表展示所需的摘要/首图/字节长度。
    pub(crate) fn slim_snapshot(&self, loaded_ids: &HashSet<String>) -> SlimSnapshot {
        let snap = self.snapshot();
        let active_id = snap.library.active_id.clone();
        let memo_folder = memo_folder_id(&snap.library.folders).map(str::to_owned);
        let notes = snap
            .library
            .notes
            .into_iter()
            .map(|note| {
                let meta = extract_preview(&note.source);
                let is_active_memo = !note.trashed
                    && memo_folder.as_deref() == Some(note.folder_id.as_str());
                let keep_body =
                    note.id == active_id || loaded_ids.contains(&note.id) || is_active_memo;
                SlimNote {
                    id: note.id,
                    folder_id: note.folder_id,
                    source: if keep_body {
                        note.source
                    } else {
                        String::new()
                    },
                    created_at: note.created_at,
                    updated_at: note.updated_at,
                    title: note.title,
                    pinned: note.pinned,
                    trashed: note.trashed,
                    conflict_of: note.conflict_of,
                    path: note.path,
                    read_only: note.read_only,
                    filename: note.filename,
                    share: note.share,
                    follow_title: note.follow_title,
                    source_loaded: keep_body,
                    preview_title: (!meta.preview_title.is_empty()).then_some(meta.preview_title),
                    summary: Some(meta.summary),
                    first_image: meta.first_image,
                    byte_len: meta.byte_len,
                }
            })
            .collect();

        SlimSnapshot {
            library: SlimLibrary {
                version: snap.library.version,
                folders: snap.library.folders,
                notes,
                active_id: snap.library.active_id,
                sync: snap.library.sync,
            },
            root: snap.root,
            revision: snap.revision,
            trashed_folders: snap.trashed_folders,
        }
    }

    /// 将前端提交的 `CommitLibrary` 中标记为 `source_loaded == Some(false)` 的笔记
    /// 还原为 `DiskLibrary` 内存中的真实正文，保证未加载正文的笔记绝不会被写空。
    pub(crate) fn hydrate_commit(&self, input: CommitLibrary) -> Library {
        let existing: HashMap<&str, &str> = self
            .data
            .notes
            .iter()
            .map(|n| (n.id.as_str(), n.source.as_str()))
            .collect();

        let notes = input
            .notes
            .into_iter()
            .map(|note| {
                let source = if note.source_loaded == Some(false) {
                    existing
                        .get(note.id.as_str())
                        .copied()
                        .map(ToOwned::to_owned)
                        .unwrap_or(note.source)
                } else {
                    note.source
                };
                Note {
                    id: note.id,
                    folder_id: note.folder_id,
                    source,
                    created_at: note.created_at,
                    updated_at: note.updated_at,
                    title: note.title,
                    pinned: note.pinned,
                    trashed: note.trashed,
                    conflict_of: note.conflict_of,
                    path: note.path,
                    read_only: note.read_only,
                    filename: note.filename,
                    share: note.share,
                    follow_title: note.follow_title,
                }
            })
            .collect();

        Library {
            version: input.version,
            folders: input.folders,
            notes,
            active_id: input.active_id,
            sync: input.sync,
        }
    }

    pub(crate) fn read_note_body(&self, note_id: &str) -> Result<NoteBody, String> {
        let note = self
            .data
            .notes
            .iter()
            .find(|n| n.id == note_id)
            .ok_or_else(|| "笔记不存在".to_string())?;
        Ok(NoteBody {
            id: note.id.clone(),
            byte_len: note.source.len(),
            source: note.source.clone(),
            updated_at: note.updated_at,
            read_only: note.read_only,
        })
    }

    pub(crate) fn read_note_bodies(&self, note_ids: Option<&[String]>) -> Vec<NoteBody> {
        match note_ids {
            Some(ids) => {
                let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
                self.data
                    .notes
                    .iter()
                    .filter(|n| wanted.contains(n.id.as_str()))
                    .map(|note| NoteBody {
                        id: note.id.clone(),
                        byte_len: note.source.len(),
                        source: note.source.clone(),
                        updated_at: note.updated_at,
                        read_only: note.read_only,
                    })
                    .collect()
            }
            None => self
                .data
                .notes
                .iter()
                .map(|note| NoteBody {
                    id: note.id.clone(),
                    byte_len: note.source.len(),
                    source: note.source.clone(),
                    updated_at: note.updated_at,
                    read_only: note.read_only,
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn extracts_title_summary_and_first_local_image_skipping_frontmatter_and_code() {
        let src = "---\ntitle: demo\n---\n\n# 轻羽 **标题**\n\n第一段包含 [[目标笔记|自定义别名]] 和 `代码`。\n\n```md\n![ignore](code.png)\n```\n\n![remote](https://example.com/a.png)\n![local](assets/cover.webp)\n";
        let meta = extract_preview(src);
        assert_eq!(meta.preview_title, "轻羽 标题");
        assert_eq!(meta.summary, "第一段包含 自定义别名 和 代码。");
        assert_eq!(meta.first_image.as_deref(), Some("assets/cover.webp"));
        assert_eq!(meta.byte_len, src.len());
    }

    #[test]
    fn slim_snapshot_strips_inactive_bodies_and_hydrate_commit_preserves_them() {
        let dir = tempdir().unwrap();
        let mut store = DiskLibrary::open(dir.path().to_path_buf(), None).unwrap();
        let folder_id = store.data.folders[0].id.clone();

        let mut next = store.data.clone();
        next.notes.push(Note {
            id: "n1".into(),
            folder_id: folder_id.clone(),
            source: "# 活跃笔记\n\n这是活跃笔记正文".into(),
            created_at: 1.0,
            updated_at: 2.0,
            title: None,
            pinned: false,
            trashed: false,
            conflict_of: None,
            path: String::new(),
            read_only: false,
            filename: None,
            share: None,
            follow_title: None,
        });
        next.notes.push(Note {
            id: "n2".into(),
            folder_id,
            source: "# 背景大笔记\n\n包含关键字 SuperSecretToken 和很多内容".into(),
            created_at: 1.0,
            updated_at: 1.0,
            title: None,
            pinned: false,
            trashed: false,
            conflict_of: None,
            path: String::new(),
            read_only: false,
            filename: None,
            share: None,
            follow_title: None,
        });
        next.active_id = "n1".into();
        store.commit(next, "create").unwrap();

        // 1. 轻量快照：n1 保留正文，n2 正文剥离但保留摘要与字节数
        let slim = store.slim_snapshot(&HashSet::new());
        let s1 = slim.library.notes.iter().find(|n| n.id == "n1").unwrap();
        let s2 = slim.library.notes.iter().find(|n| n.id == "n2").unwrap();
        assert!(s1.source_loaded);
        assert!(s1.source.contains("活跃笔记正文"));
        assert!(!s2.source_loaded);
        assert!(s2.source.is_empty());
        assert_eq!(s2.preview_title.as_deref(), Some("背景大笔记"));
        assert!(s2.summary.as_deref().unwrap().contains("SuperSecretToken"));
        assert!(s2.byte_len > 20);

        // 2. Rust 全文搜索能在 n2 未发给 JS 的情况下直接命中 n2
        let hits = store.search_note_ids("supersecrettoken", None, Some(false));
        assert_eq!(hits, vec!["n2".to_string()]);

        // 3. 按需读取单篇正文
        let body = store.read_note_body("n2").unwrap();
        assert!(body.source.contains("SuperSecretToken"));

        // 4. 模拟前端提交置顶 n2（但 n2 仍标记 source_loaded = false 且 source 为空）
        let commit_input = CommitLibrary {
            version: slim.library.version,
            folders: slim.library.folders,
            active_id: slim.library.active_id,
            sync: slim.library.sync,
            notes: slim
                .library
                .notes
                .into_iter()
                .map(|n| CommitNote {
                    id: n.id.clone(),
                    folder_id: n.folder_id,
                    source: n.source,
                    created_at: n.created_at,
                    updated_at: n.updated_at,
                    title: n.title,
                    pinned: if n.id == "n2" { true } else { n.pinned },
                    trashed: n.trashed,
                    conflict_of: n.conflict_of,
                    path: n.path,
                    read_only: n.read_only,
                    filename: n.filename,
                    share: n.share,
                    follow_title: n.follow_title,
                    source_loaded: Some(n.source_loaded),
                })
                .collect(),
        };
        let hydrated = store.hydrate_commit(commit_input);
        store.commit(hydrated, "pin").unwrap();

        // 确认 n2 置顶成功，且磁盘上的正文完好无损！
        let reopened = DiskLibrary::open(dir.path().to_path_buf(), None).unwrap();
        let n2 = reopened.data.notes.iter().find(|n| n.id == "n2").unwrap();
        assert!(n2.pinned);
        assert!(n2.source.contains("SuperSecretToken"));
    }

    #[test]
    fn slim_snapshot_keeps_active_memo_bodies_loaded() {
        let dir = tempdir().unwrap();
        let mut store = DiskLibrary::open(dir.path().to_path_buf(), None).unwrap();
        let default_id = store.data.folders[0].id.clone();

        let mut next = store.data.clone();
        next.folders.push(Folder {
            id: "memo-folder".into(),
            name: "随记".into(),
            path: "随记".into(),
        });
        next.notes.push(Note {
            id: "n1".into(),
            folder_id: default_id,
            source: "# 活跃笔记\n\n正文".into(),
            created_at: 1.0,
            updated_at: 2.0,
            title: None,
            pinned: false,
            trashed: false,
            conflict_of: None,
            path: String::new(),
            read_only: false,
            filename: None,
            share: None,
            follow_title: None,
        });
        next.notes.push(Note {
            id: "m1".into(),
            folder_id: "memo-folder".into(),
            source: "今天记一条 #想法\n- [ ] 待办".into(),
            created_at: 3.0,
            updated_at: 3.0,
            title: Some("2026-12-03 10-47-00".into()),
            pinned: false,
            trashed: false,
            conflict_of: None,
            path: String::new(),
            read_only: false,
            filename: None,
            share: None,
            follow_title: None,
        });
        next.notes.push(Note {
            id: "m2".into(),
            folder_id: "memo-folder".into(),
            source: "已删除随记".into(),
            created_at: 4.0,
            updated_at: 4.0,
            title: Some("2026-12-03 10-48-00".into()),
            pinned: false,
            trashed: true,
            conflict_of: None,
            path: String::new(),
            read_only: false,
            filename: None,
            share: None,
            follow_title: None,
        });
        next.active_id = "n1".into();
        store.commit(next, "create").unwrap();

        let slim = store.slim_snapshot(&HashSet::new());
        let m1 = slim.library.notes.iter().find(|n| n.id == "m1").unwrap();
        let m2 = slim.library.notes.iter().find(|n| n.id == "m2").unwrap();
        assert!(m1.source_loaded);
        assert_eq!(m1.source, "今天记一条 #想法\n- [ ] 待办");
        assert!(!m2.source_loaded);
        assert!(m2.source.is_empty());
    }
}
