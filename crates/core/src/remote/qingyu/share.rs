//! Public snapshots, independent of the encrypted sync vault.

use super::{api::{ApiClient, ApiError}, crypto::sha256_hex};
use crate::{share_theme::ShareTheme, markdown, model::{Block, BlockKind, Document, RichText}, remote::{Http, Request}, store};
use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{cell::{Cell, RefCell}, collections::{BTreeMap, BTreeSet}, fs, io::{ErrorKind, Read}, path::{Path, PathBuf}, sync::{Arc, Mutex, MutexGuard}};
use uuid::Uuid;

pub(super) const SITE: &str = "https://share.qynotes.com";
pub(super) const FILE_LIMIT: u64 = 10 * 1024 * 1024;
pub(super) const ATTACHMENT_LIMIT: usize = 20;
pub(super) const TOTAL_LIMIT: u64 = 100 * 1024 * 1024;
pub(super) const MD_LIMIT: usize = 256 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub slug: String,
    pub url: String,
    pub version: u64,
    #[serde(default = "import_allowed")]
    pub importable: bool,
    #[serde(default)]
    pub likes: u64,
    #[serde(default)]
    pub imports: u64,
    #[serde(default)]
    author: String,
    source_id: String,
    title: String,
    markdown: String,
    #[serde(default)]
    theme_hash: Option<String>,
}

fn import_allowed() -> bool { true }

impl Record {
    fn validate(self, source: &str) -> Result<Self> {
        ensure!(source_matches(&self.source_id, source) && self.version > 0 && self.slug.len() == 43
            && self.slug.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
            && self.url == format!("{SITE}/n/{}", self.slug), "Invalid share record");
        Ok(self)
    }

    pub fn revision(&self) -> Revision { Revision { slug: self.slug.clone(), version: self.version } }
    pub fn source_id(&self) -> &str { &self.source_id }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Revision { slug: String, version: u64 }

impl Revision {
    pub fn for_slug(slug: String) -> Self { Self { slug, version: 0 } }
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub active: Option<Record>,
    pub pending: bool,
    pub complete: bool,
    pub can_discard: bool,
    pub remote_skipped: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareFailure {
    TooManyAttachments, AttachmentTooLarge, QuotaFull, MissingAttachment, Network, Unavailable, AuthExpired, Conflict, Other,
}

impl std::fmt::Display for ShareFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "Share failure: {self:?}") }
}
impl std::error::Error for ShareFailure {}

pub fn failure(error: &anyhow::Error) -> ShareFailure {
    use ShareFailure::*;
    if let Some(reason) = error.downcast_ref::<ShareFailure>() { return *reason }
    let Some(api) = error.downcast_ref::<ApiError>() else { return Other };
    if api.is_auth_expired() { return AuthExpired }
    match api.code.as_str() {
        "attachment_too_large" => AttachmentTooLarge,
        "share_storage_limit" => QuotaFull,
        "version_conflict" | "already_shared" => Conflict,
        _ if matches!(api.status, 0 | 408) => Network,
        _ if api.status == 429 || api.status >= 500 => Unavailable,
        _ => Other,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteIssue { DownloadFailed, UnsupportedFormat, Limit }

/// The cache changed after the user checked the pictures. No share was submitted.
#[derive(Debug)]
pub struct RemoteConfirmation(pub Vec<(String, RemoteIssue)>);
impl std::fmt::Display for RemoteConfirmation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("Network images now require confirmation") }
}
impl std::error::Error for RemoteConfirmation {}

#[derive(Deserialize, Serialize)]
struct Attachment { id: String, name: String }

#[derive(Deserialize, Serialize)]
struct Pending {
    previous: Option<Revision>,
    title: String,
    markdown: String,
    #[serde(default)]
    theme: Option<ShareTheme>,
    files: Vec<Attachment>,
    #[serde(default)]
    remote_skipped: usize,
    #[serde(default)]
    importable: Option<bool>,
    #[serde(default)]
    author: Option<String>,
}

impl Pending {
    fn payload(&self, source: &str) -> Value {
        let mut body = json!({"title":self.title,"markdown":self.markdown});
        if let Some(theme) = &self.theme { body["theme"] = json!(theme); }
        if let Some(importable) = self.importable { body["importable"] = json!(importable); }
        if let Some(author) = &self.author { body["author"] = json!(author); }
        if let Some(revision) = &self.previous { body["version"] = json!(revision.version); }
        else { body["sourceId"] = json!(source); }
        body
    }
}

#[derive(Clone)]
pub enum Action {
    Inspect,
    Publish { note: Arc<SavedNote>, previous: Option<Revision>, accepted_remote: BTreeSet<String>, importable: bool, author: String, retry: bool },
    Sync(Arc<SavedNote>),
    Resume,
    Revoke(Revision),
    Discard,
}

#[derive(Default)]
pub struct Control {
    mutation: Mutex<()>,
    uploading: Mutex<Option<Revision>>,
}

impl Control {
    pub fn uploading(&self) -> Option<Revision> { self.uploading.lock().unwrap().clone() }
}

#[derive(Clone)]
pub struct SavedNote {
    pub doc: Document,
    pub root: PathBuf,
    pub base: PathBuf,
    pub theme: Option<ShareTheme>,
    pub remote: BTreeMap<String, PathBuf>,
}

/// A note's existing library ID is stable over moves and is never sent as a source path.
pub fn source_id(id: &str) -> String { format!("qingyu-{}", sha256_hex(id.as_bytes())) }

fn legacy_source_id(source: &str) -> Option<String> {
    source.strip_prefix("qingyu-").map(|rest| format!("quiet-{rest}"))
}

fn source_matches(actual: &str, expected: &str) -> bool {
    actual == expected || legacy_source_id(expected).as_deref() == Some(actual)
}

fn owner<H: Http>(api: &ApiClient<H>, source: &str) -> Result<Option<Record>> {
    let listing: Vec<Record> = api.authed("GET", "shares", None)?;
    let legacy = legacy_source_id(source);
    let row = listing.iter().find(|r| r.source_id == source)
        .or_else(|| legacy.as_deref().and_then(|l| listing.iter().find(|r| r.source_id == l)))
        .cloned();
    let Some(row) = row else { return Ok(None) };
    let row = row.validate(source)?;
    match api.authed::<Record>("GET", &format!("shares/{}", row.slug), None) {
        Ok(detail) => Ok(Some(detail.validate(source)?)),
        Err(e) if e.status == 404 => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn refs(markdown: &str) -> impl Iterator<Item = String> + '_ {
    crate::share_markdown::references(markdown)
}

fn live_files<H: Http>(api: &ApiClient<H>, record: &Record) -> Result<BTreeMap<String, Value>> {
    let response = api.http.send(Request { method: "GET".into(), url: format!("{SITE}/api/public/v1/shares/{}", record.slug), ..Request::default() })
        .map_err(|_| ApiError::new(0, "network", "Could not check the public share"))?;
    if response.status == 429 || response.status >= 500 {
        return Err(ApiError::new(response.status, "unavailable", "Could not check the public share").into());
    }
    let reply: Value = serde_json::from_slice(&response.body)?;
    ensure!(response.status == 200 && reply["status"] == "ok", "Could not check the public share");
    Ok(serde_json::from_value(reply["data"]["files"].clone())?)
}

fn read_pending(dir: &Path) -> Result<Option<Pending>> {
    match fs::read(dir.join("publish.json")) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn clear(dir: &Path) -> Result<()> {
    match fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn private_dir(dir: &Path, parents: bool) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(parents);
    #[cfg(unix)]
    { use std::os::unix::fs::DirBuilderExt; builder.mode(0o700); }
    builder.create(dir)?;
    Ok(())
}

fn name_ok(name: &str) -> bool { !name.is_empty() && name.len() <= 255 && !name.contains(['/', '\\', '\0', '\r', '\n']) }

fn remote_image(src: &str) -> bool { src.starts_with("http://") || src.starts_with("https://") }

/// The network images in document order, with one entry per source URL.
pub fn remote_images(doc: &Document) -> Vec<(String, Option<String>)> {
    let mut seen = BTreeSet::new();
    let mut images = Vec::new();
    doc.for_each_block(|block| {
        if let BlockKind::Image { src, caption, .. } = &block.kind && remote_image(src) && seen.insert(src.clone()) {
            images.push((src.clone(), caption.clone()));
        }
    });
    images
}

fn read_attachment(path: &Path) -> Result<Vec<u8>> {
    let file = fs::File::open(path).map_err(|e| if e.kind() == ErrorKind::NotFound { ShareFailure::MissingAttachment.into() } else { anyhow::Error::from(e) })?;
    ensure!(file.metadata()?.len() <= FILE_LIMIT, ShareFailure::AttachmentTooLarge);
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= FILE_LIMIT, ShareFailure::AttachmentTooLarge);
    Ok(bytes)
}

fn cached_image(src: &str, path: &Path, cache: &Path) -> std::result::Result<(String, Vec<u8>), RemoteIssue> {
    let path = fs::canonicalize(path).map_err(|_| RemoteIssue::DownloadFailed)?;
    if path.parent() != Some(cache) || !path.is_file() { return Err(RemoteIssue::DownloadFailed) }
    let bytes = read_attachment(&path).map_err(|e| match failure(&e) {
        ShareFailure::AttachmentTooLarge => RemoteIssue::Limit,
        _ => RemoteIssue::DownloadFailed,
    })?;
    let ext = match crate::image_bytes::image_mime(&bytes) {
        Some("image/png") if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => "png",
        Some("image/gif") if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") => "gif",
        Some("image/jpeg") => "jpg",
        Some("image/webp") => "webp",
        _ => return Err(RemoteIssue::UnsupportedFormat),
    };
    let stem = url::Url::parse(src).ok().and_then(|url| url.path_segments()?.next_back().map(crate::paths::percent_decode))
        .filter(|name| name_ok(name) && !name.chars().any(char::is_control))
        .and_then(|name| Path::new(&name).file_stem()?.to_str().map(str::to_owned));
    let name = format!("{}.{ext}", stem.as_deref().unwrap_or("image"));
    Ok((if name_ok(&name) { name } else { format!("image.{ext}") }, bytes))
}

/// Check what the snapshot can include without staging files or contacting the server.
pub fn check_remote(note: &SavedNote) -> Vec<(String, RemoteIssue)> {
    snapshot(note, None, None, "").map(|(_, issues)| issues).unwrap_or_default()
}

fn snapshot(note: &SavedNote, previous: Option<Revision>, dir: Option<&Path>, scope: &str) -> Result<(Pending, Vec<(String, RemoteIssue)>)> {
    let SavedNote { doc, theme, root, base, remote } = note;
    let title = crate::model::display_title(&doc.title.text);
    ensure!(title.chars().count() <= 300, "Share title exceeds 300 characters");
    let root = fs::canonicalize(root)?;
    let files = RefCell::new(BTreeMap::<String, Attachment>::new());
    let total = Cell::new(0);
    let stage = |key: String, name: String, bytes: &[u8]| -> Result<String> {
        ensure!(!bytes.is_empty(), "An attachment must not be empty");
        ensure!(bytes.len() as u64 <= FILE_LIMIT, ShareFailure::AttachmentTooLarge);
        let size = total.get() + bytes.len() as u64;
        ensure!(size <= TOTAL_LIMIT, ShareFailure::QuotaFull);
        ensure!(name_ok(&name), "An attachment has an invalid filename");
        // Keep unchanged attachments on the server when a text edit replaces the snapshot.
        let mut hash = Sha256::new();
        hash.update(scope.as_bytes());
        hash.update(name.as_bytes());
        hash.update([0]);
        hash.update(bytes);
        let id = uuid::Builder::from_random_bytes(hash.finalize()[..16].try_into().unwrap()).into_uuid().to_string();
        if let Some(dir) = dir { crate::disk::write_atomic(&dir.join(&id), bytes).context("Could not save an attachment for retry")?; }
        let target = format!("pane-file:{id}");
        files.borrow_mut().insert(key, Attachment { id, name });
        total.set(size);
        Ok(target)
    };
    let add = |src: &str, explicit: Option<&str>, register: bool| -> Result<Option<String>> {
        if crate::paste::link_ok(src) || explicit.is_none() && src.starts_with('#') { return Ok(Some(src.into())); }
        let src = if explicit.is_none() { src.split('#').next().unwrap_or(src) } else { src };
        if explicit.is_none() && !crate::paste::relative_link(src) && crate::paths::file_url(src).is_none() { return Ok(None); }
        let decoded = crate::paths::percent_decode(src);
        let url_path = crate::paths::file_url(src);
        let raw = url_path.as_deref().unwrap_or(Path::new(&decoded));
        if explicit.is_none() && raw.extension().and_then(|e| e.to_str()).is_none_or(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "xml" | "sqlite" | "excalidraw")) { return Ok(None); }
        let key = if src.starts_with("data:image/") && explicit == Some("") {
            src.to_owned()
        } else {
            let relative = if raw.is_relative() && raw.starts_with(".assets") { root.join(raw) } else { base.join(raw) };
            let path = crate::library_paths::export_path_in(&root, &relative.to_string_lossy()).ok_or(ShareFailure::MissingAttachment)?;
            let rel = path.strip_prefix(&root)?;
            ensure!(!rel.components().any(|c| matches!(c.as_os_str().to_str(), Some(".quiet" | ".git" | ".qingyu" | ".qingyu-server" | ".quiet-server"))), "A private library file cannot be attached");
            if explicit.is_none() && path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "xml" | "sqlite" | "excalidraw")) { return Ok(None); }
            path.to_string_lossy().into_owned()
        };
        if let Some(file) = files.borrow().get(&key) { return Ok(Some(format!("pane-file:{}", file.id))); }
        if !register { return Ok(None); }
        ensure!(files.borrow().len() < ATTACHMENT_LIMIT, ShareFailure::TooManyAttachments);
        let (bytes, basename) = if let Some(data) = key.strip_prefix("data:image/") {
            let (kind, encoded) = data.split_once(";base64,").ok_or_else(|| anyhow!("Unsupported embedded image"))?;
            ensure!(matches!(kind, "png" | "jpeg" | "gif" | "webp"), "Unsupported embedded image");
            ensure!(encoded.len() as u64 <= FILE_LIMIT.div_ceil(3) * 4, ShareFailure::AttachmentTooLarge);
            (STANDARD.decode(encoded)?, format!("image.{kind}"))
        } else {
            let path = Path::new(&key);
            let bytes = read_attachment(path)?;
            (bytes, path.file_name().and_then(|s| s.to_str()).unwrap_or("attachment").to_owned())
        };
        let name = explicit.filter(|n| !n.is_empty()).unwrap_or(&basename).to_owned();
        stage(key, name, &bytes).map(Some)
    };
    let export = |doc: &Document, link: &markdown::ShareLink<'_>| {
        markdown::export(doc, &markdown::Options { library_dir: Some(&root), share_link: Some(link), ..Default::default() }).text
    };
    let error = RefCell::new(None);
    let link = |src: &str, explicit: Option<&str>| match add(src, explicit, true) {
        Ok(url) => url,
        Err(err) => { error.borrow_mut().get_or_insert(err); None }
    };
    let original = export(doc, &link);
    if let Some(error) = error.into_inner() { return Err(error); }
    let images = remote_images(doc);
    let cache = crate::library_paths::assets_in(&root).join("remote");
    let mut uploaded = BTreeMap::new();
    let mut issues = Vec::new();
    // Register every local attachment before reserving space for optional network images.
    for (src, _) in &images {
        let candidate = if files.borrow().len() == ATTACHMENT_LIMIT || total.get() == TOTAL_LIMIT {
            Err(RemoteIssue::Limit)
        } else {
            remote.get(src).ok_or(RemoteIssue::DownloadFailed).and_then(|path| cached_image(src, path, &cache))
        };
        let target = candidate.and_then(|(name, bytes)| stage(src.clone(), name, &bytes).map_err(|error| match failure(&error) {
            ShareFailure::QuotaFull | ShareFailure::AttachmentTooLarge => RemoteIssue::Limit,
            _ => RemoteIssue::DownloadFailed,
        }));
        match target {
            Ok(target) => { uploaded.insert(src.clone(), target); }
            Err(reason) => issues.push((src.clone(), reason)),
        }
    }
    let seen = RefCell::new(BTreeSet::new());
    let resolve = |src: &str, explicit: Option<&str>| {
        if explicit == Some("") && remote_image(src) {
            seen.borrow_mut().insert(src.to_owned());
            return Some(uploaded.get(src).cloned().unwrap_or_else(|| src.into()));
        }
        add(src, explicit, false).ok().flatten()
    };
    let mut visible = if images.is_empty() { original.clone() } else { export(doc, &resolve) };
    // A pipe table drops image blocks. Keep those references in the plain Markdown fallback,
    // while the layout comment restores the images to their original cells in the reader.
    let extra: Vec<_> = images.iter().filter(|(src, _)| !seen.borrow().contains(src)).map(|(src, caption)| {
        Block::new(BlockKind::Image { src: src.clone(), src_kind: "src".into(), width: None, height: None, caption: caption.clone(), crop: None, share: None }, RichText::default())
    }).collect();
    if !extra.is_empty() {
        visible.push('\n');
        visible.push_str(&export(&Document { blocks: extra, ..Default::default() }, &resolve));
    }
    let local_link = |src: &str, explicit: Option<&str>| add(src, explicit, false).ok().flatten();
    let (visible, layout_link): (_, &markdown::ShareLink<'_>) = if visible.len() <= MD_LIMIT {
        (visible, &resolve)
    } else {
        // Optional image references must not push an otherwise valid share past the limit.
        issues = images.into_iter().map(|(src, _)| {
            let issue = issues.iter().find(|(url, _)| url == &src).map_or(RemoteIssue::Limit, |(_, issue)| *issue);
            (src, issue)
        }).collect();
        (original, &local_link)
    };
    let markdown = crate::share_markdown::export_layout(doc, visible, &root, layout_link, MD_LIMIT);
    let referenced: std::collections::BTreeSet<_> = refs(&markdown).collect();
    let files: BTreeMap<_, _> = files.into_inner().into_values().filter(|f| referenced.contains(&f.id)).map(|f| (f.id.clone(), f)).collect();
    ensure!(referenced.len() == files.len(), "The note contains an existing public attachment reference");
    ensure!(!markdown.trim().is_empty() && markdown.len() <= MD_LIMIT, "Markdown must be nonempty and at most 256 KiB");
    let theme = theme.as_ref().filter(|theme| theme.valid()).cloned();
    let remote_skipped = issues.len();
    Ok((Pending { previous, title, markdown, theme, files: files.into_values().collect(), remote_skipped, importable: None, author: None }, issues))
}

fn matches_pending(current: &Record, pending: &Pending) -> bool {
    pending.previous.as_ref().map_or(current.version == 1, |v| {
        current.slug == v.slug && (current.version == v.version || v.version.checked_add(1) == Some(current.version))
    })
        && current.title == pending.title && current.markdown == pending.markdown
        && current.theme_hash == pending.theme.as_ref().map(ShareTheme::hash)
        && pending.importable.is_none_or(|value| current.importable == value)
        && pending.author.as_ref().is_none_or(|value| current.author == *value)
}

fn filename_header(name: &str) -> String {
    name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

fn resume<H: Http>(api: &ApiClient<H>, source: &str, dir: &Path, pending: Pending, current: Option<Record>,
    control: &Control, mutation: MutexGuard<'_, ()>) -> Result<Record> {
    let current = match current {
        Some(current) if matches_pending(&current, &pending) => current,
        current => {
            ensure!(current.as_ref().map(Record::revision) == pending.previous, ShareFailure::Conflict);
            let result = if let Some(old) = &pending.previous {
                api.authed::<Record>("PUT", &format!("shares/{}", old.slug), Some(&pending.payload(source)))
            } else {
                api.authed::<Record>("POST", "shares", Some(&pending.payload(source)))
            };
            match result {
                Ok(record) => record.validate(source)?,
                Err(e) if e.status == 0 || e.status >= 500 || matches!(e.code.as_str(), "already_shared" | "invalid_response" | "version_conflict") => {
                    owner(api, source)?.filter(|r| matches_pending(r, &pending)).ok_or(e)?
                }
                Err(e) => return Err(e.into()),
            }
        }
    };
    ensure!(matches_pending(&current, &pending), ShareFailure::Conflict);
    if pending.files.is_empty() {
        clear(dir)?;
        return Ok(current);
    }
    // The link already exists. Release the mutation lock so DELETE can run during a file PUT.
    *control.uploading.lock().unwrap() = Some(current.revision());
    drop(mutation);
    let upload = || -> Result<()> {
        let uploaded = live_files(api, &current)?;
        for file in pending.files.iter().filter(|f| !uploaded.contains_key(&f.id)) {
            if control.uploading().is_none() { return Ok(()); }
            ensure!(name_ok(&file.name), "Invalid saved filename");
            ensure!(Uuid::parse_str(&file.id).is_ok_and(|id| id.to_string() == file.id), "Invalid saved attachment identifier");
            let bytes = read_attachment(&dir.join(&file.id))?;
            let path = format!("/api/client/v1/shares/{}/files/{}", current.slug, file.id);
            let _: Value = api.with_access(|token| api.request("PUT", &path, vec![
                ("Authorization".into(), format!("Bearer {token}")), ("Content-Type".into(), "application/octet-stream".into()),
                ("X-File-Name".into(), filename_header(&file.name)),
            ], Some(bytes.clone())))?;
        }
        if control.uploading().is_none() { return Ok(()); }
        let uploaded = live_files(api, &current)?;
        ensure!(pending.files.iter().all(|file| uploaded.contains_key(&file.id)), ShareFailure::Unavailable);
        Ok(())
    };
    let result = upload();
    let _mutation = control.mutation.lock().unwrap();
    if control.uploading.lock().unwrap().take().is_none() {
        return Err(ApiError::new(404, "share_revoked", "分享已撤销").into());
    }
    result?;
    clear(dir)?;
    Ok(current)
}

fn resume_state<H: Http>(api: &ApiClient<H>, source: &str, dir: &Path, pending: Pending, current: Option<Record>,
    control: &Control, mutation: MutexGuard<'_, ()>) -> Result<State> {
    let remote_skipped = pending.remote_skipped;
    let active = resume(api, source, dir, pending, current, control, mutation)?;
    Ok(State { active: Some(active), complete: true, remote_skipped, ..State::default() })
}

pub fn run<H: Http>(api: &ApiClient<H>, local: &Path, account: &str, source: &str, action: Action, control: &Control) -> Result<State> {
    let root = local.join("public-share-drafts");
    let scope = sha256_hex(format!("{account}\n{source}").as_bytes());
    let dir = root.join(&scope);
    if matches!(action, Action::Inspect) {
        let current = owner(api, source)?;
        let pending = read_pending(&dir);
        // A corrupt upload journal must still leave an active link visible and revocable.
        let pending = if current.is_some() { pending.unwrap_or_default() } else { pending? };
        return Ok(state(api, current, pending.as_ref()));
    }
    let mutation = control.mutation.lock().unwrap();
    if let Action::Revoke(expected) = action {
        let path = format!("shares/{}", expected.slug);
        ensure!(expected.slug.len() == 43 && expected.slug.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)), "Invalid share link");
        let deleted = api.authed::<Value>("DELETE", &path, None);
        let missing = |e: &ApiError| e.status == 404 && e.code == "not_found";
        let clear_draft = match deleted {
            Ok(_) => true,
            Err(e) => {
                if !missing(&e) && !api.authed::<Record>("GET", &path, None).is_err_and(|e| missing(&e)) {
                    return Err(e.into());
                }
                // Another client may already have replaced the retired link.
                matches!(owner(api, source), Ok(None))
            }
        };
        let mut uploading = control.uploading.lock().unwrap();
        if uploading.as_ref().is_some_and(|r| r.slug == expected.slug) { uploading.take(); }
        drop(uploading);
        if clear_draft { let _ = clear(&dir); }
        return Ok(State::default());
    }
    let pending = read_pending(&dir)?;
    let current = owner(api, source)?;
    match action {
        Action::Inspect | Action::Revoke(_) => unreachable!(),
        Action::Publish { note, previous, accepted_remote, importable, author, retry } => {
            if retry && let Some(pending) = pending {
                return resume_state(api, source, &dir, pending, current, control, mutation);
            }
            ensure!(pending.is_none(), "Resume or discard the pending snapshot first");
            ensure!(current.as_ref().map(Record::revision) == previous, ShareFailure::Conflict);
            publish(api, source, &dir, &scope, &note, current, Some((&accepted_remote, importable, &author)), control, mutation)
        }
        Action::Sync(note) => {
            // An automatic save can only update an existing public link. It may never create one.
            let Some(active) = current else { return Ok(state(api, None, pending.as_ref())) };
            publish(api, source, &dir, &scope, &note, Some(active), None, control, mutation)
        }
        Action::Resume => {
            let pending = pending.ok_or_else(|| anyhow!("No pending snapshot"))?;
            resume_state(api, source, &dir, pending, current, control, mutation)
        }
        Action::Discard => {
            ensure!(!current.as_ref().zip(pending.as_ref()).is_some_and(|(r, p)| matches_pending(r, p)), "Revoke the published snapshot before discarding its pending uploads");
            clear(&dir)?;
            Ok(state(api, current, None))
        }
    }
}

fn publish<H: Http>(api: &ApiClient<H>, source: &str, dir: &Path, scope: &str, note: &SavedNote, current: Option<Record>,
    confirmed: Option<(&BTreeSet<String>, bool, &str)>, control: &Control, mutation: MutexGuard<'_, ()>) -> Result<State> {
    private_dir(dir.parent().unwrap(), true)?;
    let stage = dir.with_file_name(Uuid::new_v4().to_string());
    private_dir(&stage, false)?;
    let prepare = || {
        let (mut pending, issues) = snapshot(note, current.as_ref().map(Record::revision), Some(&stage), scope)?;
        if let Some((accepted, importable, author)) = confirmed {
            if issues.iter().any(|(url, _)| !accepted.contains(url)) { return Err(RemoteConfirmation(issues).into()); }
            pending.importable = Some(importable);
            pending.author = Some(author.into());
        }
        if serde_json::to_vec(&pending.payload(source))?.len() > 1024 * 1024 {
            pending.theme = None;
            ensure!(serde_json::to_vec(&pending.payload(source))?.len() <= 1024 * 1024, "Share request exceeds 1 MiB");
        }
        let journal = serde_json::to_vec(&pending)?;
        if dir.is_dir() {
            // The previous draft stays recoverable until its replacement has all its files.
            for file in &pending.files {
                let target = dir.join(&file.id);
                if !target.exists() { fs::rename(stage.join(&file.id), target)?; }
            }
            crate::disk::write_atomic(&dir.join("publish.json"), &journal)?;
        } else {
            crate::disk::write_atomic(&stage.join("publish.json"), &journal)?;
            fs::rename(&stage, dir)?;
        }
        Ok::<_, anyhow::Error>(pending)
    };
    let pending = prepare();
    let _ = clear(&stage);
    resume_state(api, source, dir, pending?, current, control, mutation)
}

fn state<H: Http>(api: &ApiClient<H>, active: Option<Record>, draft: Option<&Pending>) -> State {
    let pending = draft.is_some();
    let can_discard = draft.is_some_and(|p| active.as_ref().is_none_or(|r| !matches_pending(r, p)));
    let mut complete = false;
    if let Some(record) = &active {
        complete = if refs(&record.markdown).next().is_none() { true } else {
            match live_files(api, record) { Ok(files) => refs(&record.markdown).all(|id| files.contains_key(&id)), Err(_) => false }
        };
    }
    State { active, pending, complete, can_discard, remote_skipped: draft.map_or(0, |p| p.remote_skipped) }
}

pub fn auth_error(error: &anyhow::Error) -> bool { error.downcast_ref::<ApiError>().is_some_and(ApiError::is_auth_expired) }
pub fn upload_revoked(error: &anyhow::Error) -> bool { error.downcast_ref::<ApiError>().is_some_and(|e| e.code == "share_revoked") }

/// A share slug is a capability. Keep it out of the optional HTTP trace.
pub fn trace_path(path: &str) -> &str {
    for prefix in ["/api/client/v1/shares", "/api/public/v1/shares"] {
        if path.strip_prefix(prefix).is_some_and(|rest| rest.starts_with('/')) { return prefix; }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::{Error, Response};

    #[derive(Default)]
    struct Service(RefCell<Server>);
    #[derive(Default)]
    struct Server {
        row: Option<Value>, files: BTreeMap<String, Value>, posts: usize, puts: usize, updates: usize,
        failed: bool, fail_update: bool, fail_create: bool,
        fail_delete_reply: bool, fail_listing_after_delete: bool,
    }

    fn theme_hash(body: &Value) -> Option<String> {
        serde_json::from_value::<ShareTheme>(body["theme"].clone()).ok().map(|theme| theme.hash())
    }

    fn theme() -> Option<ShareTheme> {
        Some(ShareTheme { css: ":root{--theme-base:feishu}".into(), doc_font: None, code_font: None, body_size: 16. })
    }

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aPNsAAAAASUVORK5CYII=";

    fn note_with_images(doc: Document) -> SavedNote {
        let root = std::env::temp_dir().join(format!("quiet-remote-share-{}", Uuid::new_v4()));
        fs::create_dir_all(crate::library_paths::assets_in(&root).join("remote")).unwrap();
        SavedNote { doc, base: root.clone(), root, theme: None, remote: BTreeMap::new() }
    }

    fn publish_note(note: SavedNote, previous: Option<Revision>) -> Action {
        Action::Publish { note: Arc::new(note), previous, accepted_remote: BTreeSet::new(), importable: true, author: String::new(), retry: false }
    }

    fn cache(note: &mut SavedNote, url: &str, bytes: &[u8]) -> PathBuf {
        let path = crate::library_paths::assets_in(&note.root).join("remote").join(sha256_hex(url.as_bytes()));
        fs::write(&path, bytes).unwrap();
        note.remote.insert(url.into(), path.clone());
        path
    }

    #[test]
    fn public_share_uploads_cached_remote_images_once_and_preserves_page_links() {
        let url = "https://images.example/remote.bin?token=not-in-markdown";
        let doc = markdown::parse_file(&format!("![first]({url})\n\n![second]({url})\n\n[website](https://images.example/page)"), "Pictures", None);
        let mut note = note_with_images(doc);
        let root = note.root.clone();
        cache(&mut note, url, &STANDARD.decode(PNG).unwrap());
        let api = ApiClient::new(Service::default(), Some(super::super::api::Tokens { access_token: "test-access".into(), refresh_token: "test-refresh".into(), expires_at: u64::MAX, session_expires_at: u64::MAX }));
        let state = run(&api, &root, "owner", &source_id("remote"), publish_note(note, None), &Control::default()).unwrap();
        let active = state.active.unwrap();
        assert!(state.complete && state.remote_skipped == 0);
        assert!(!active.markdown.contains(url));
        assert!(active.markdown.contains("[website](https://images.example/page)"));
        let refs: Vec<_> = refs(&active.markdown).collect();
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0], refs[1]);
        assert_eq!(api.http.0.borrow().puts, 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unsupported_uncached_and_oversized_remote_images_stay_links() {
        let images = ["https://example.test/uncached", "https://example.test/image.svg", "https://example.test/large.png"];
        let text = images.map(|url| format!("![picture]({url})")).join("\n\n");
        let mut note = note_with_images(markdown::parse_file(&text, "Pictures", None));
        cache(&mut note, images[1], b"<svg/>");
        let large = cache(&mut note, images[2], &STANDARD.decode(PNG).unwrap());
        fs::OpenOptions::new().write(true).open(large).unwrap().set_len(FILE_LIMIT + 1).unwrap();
        let expected = vec![(images[0].into(), RemoteIssue::DownloadFailed),
            (images[1].into(), RemoteIssue::UnsupportedFormat), (images[2].into(), RemoteIssue::Limit)];
        assert_eq!(check_remote(&note), expected);
        let (pending, issues) = snapshot(&note, None, Some(&note.root), "scope").unwrap();
        assert_eq!(issues, expected);
        assert!(pending.files.is_empty());
        assert_eq!(pending.remote_skipped, images.len());
        for url in images { assert!(pending.markdown.contains(url)); }
        fs::remove_dir_all(note.root).unwrap();
    }

    #[test]
    fn local_attachments_get_their_slots_before_remote_images() {
        let images = ["https://example.test/z.png", "https://example.test/a.png", "https://example.test/b.png"];
        let mut text = images.map(|url| format!("![picture]({url})")).join("\n\n");
        let mut note = note_with_images(Document::default());
        let bytes = STANDARD.decode(PNG).unwrap();
        for url in images { cache(&mut note, url, &bytes); }
        for n in 0..19 {
            let name = format!("local-{n}.png");
            fs::write(note.root.join(&name), &bytes).unwrap();
            text.push_str(&format!("\n\n![local]({name})"));
        }
        note.doc = markdown::parse_file(&text, "Pictures", None);
        let entries_before = fs::read_dir(&note.root).unwrap().count();
        let expected = vec![(images[1].into(), RemoteIssue::Limit), (images[2].into(), RemoteIssue::Limit)];
        assert_eq!(check_remote(&note), expected);
        assert_eq!(fs::read_dir(&note.root).unwrap().count(), entries_before);
        let (pending, issues) = snapshot(&note, None, Some(&note.root), "scope").unwrap();
        assert_eq!(issues, expected);
        assert_eq!(pending.files.len(), 20);
        assert_eq!(pending.remote_skipped, 2);
        assert!(!pending.markdown.contains(images[0]));
        assert!(pending.markdown.contains(images[1]) && pending.markdown.contains(images[2]));
        fs::remove_dir_all(note.root).unwrap();
    }

    #[test]
    fn manual_share_requires_confirmation_for_remote_links_but_automatic_updates_do_not() {
        let url = "https://example.test/missing.png";
        let note = note_with_images(markdown::parse_file(&format!("![photo]({url})"), "Pictures", None));
        let root = note.root.clone();
        let api = ApiClient::new(Service::default(), Some(super::super::api::Tokens { access_token: "test-access".into(), refresh_token: "test-refresh".into(), expires_at: u64::MAX, session_expires_at: u64::MAX }));
        let source = source_id("remote-confirmation");
        let control = Control::default();
        let mut action = publish_note(note, None);
        let error = run(&api, &root, "owner", &source, action.clone(), &control).unwrap_err();
        assert_eq!(error.downcast_ref::<RemoteConfirmation>().unwrap().0, vec![(url.into(), RemoteIssue::DownloadFailed)]);
        assert_eq!(api.http.0.borrow().posts, 0);
        assert_eq!(api.http.0.borrow().puts, 0);
        assert_eq!(fs::read_dir(root.join("public-share-drafts")).unwrap().count(), 0);
        let Action::Publish { accepted_remote, note, .. } = &mut action else { unreachable!() };
        accepted_remote.insert(url.into());
        let mut edited = (**note).clone();
        let state = run(&api, &root, "owner", &source, action, &control).unwrap();
        assert!(state.complete && state.active.unwrap().markdown.contains(url));
        assert_eq!(state.remote_skipped, 1);
        let next = "https://example.test/also-missing.png";
        edited.doc = markdown::parse_file(&format!("![new photo]({next})"), "Updated", None);
        let state = run(&api, &root, "owner", &source, Action::Sync(Arc::new(edited)), &control).unwrap();
        assert!(state.complete && state.active.unwrap().markdown.contains(next));
        assert_eq!(state.remote_skipped, 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn remote_image_in_a_table_cell_is_available_to_the_reader_and_markdown_fallback() {
        let url = "https://example.test/picture.png";
        let doc = crate::docxml::parse(&format!("<title>Table</title><table><tr><td><img src=\"{url}\" caption=\"Cell image\"/></td></tr></table>")).unwrap();
        let mut note = note_with_images(doc);
        cache(&mut note, url, &STANDARD.decode(PNG).unwrap());
        let (pending, issues) = snapshot(&note, None, Some(&note.root), "scope").unwrap();
        assert_eq!(issues, check_remote(&note));
        let src = format!("pane-file:{}", pending.files[0].id);
        assert!(crate::share_markdown::references(&pending.markdown).any(|id| id == pending.files[0].id));
        assert!(fdl_document::share_markdown::visible(&pending.markdown).contains(&format!("![Cell image]({src})")));
        let rendered = fdl_document::share_markdown::parse(&pending.markdown, "Table");
        let BlockKind::Table(table) = &rendered.blocks[0].kind else { panic!("expected table") };
        assert!(matches!(&table.rows[0][0].blocks[0].kind, BlockKind::Image { src: image, .. } if image == &src));
        fs::remove_dir_all(note.root).unwrap();
    }

    impl Http for Service {
        fn send(&self, request: Request) -> crate::remote::Result<Response> {
            let mut s = self.0.borrow_mut();
            let body = || serde_json::from_slice::<Value>(request.body.as_deref().unwrap()).unwrap();
            let reply = |status, data| Ok(Response { status, body: serde_json::to_vec(&json!({ "status":"ok", "data":data })).unwrap(), ..Default::default() });
            let slug = "s".repeat(43);
            let base = "/api/client/v1/shares";
            if request.url.starts_with(SITE) {
                assert!(!request.headers.iter().any(|(key, _)| key == "Authorization"));
                return reply(200, json!({"files":s.files}));
            }
            assert!(request.headers.iter().any(|(key, value)| key == "Authorization" && value == "Bearer test-access"));
            let route = request.url.split_once(base).unwrap().1;
            let not_found = || Ok(Response { status: 404, body: br#"{"status":"error","code":"not_found","msg":"missing"}"#.to_vec(), ..Default::default() });
            match (request.method.as_str(), route) {
                ("GET", "") if s.row.is_none() && s.fail_listing_after_delete => Err(Error::Offline("listing unavailable".into())),
                ("GET", "") => reply(200, json!(s.row.iter().collect::<Vec<_>>())),
                ("GET", _) => s.row.clone().map_or_else(not_found, |row| reply(200, row)),
                ("POST", "") => {
                    s.posts += 1;
                    assert!(s.row.is_none());
                    if std::mem::take(&mut s.fail_create) { return Err(Error::Offline("create interrupted".into())); }
                    let body = body();
                    assert!(body.get("html").is_none());
                    s.row = Some(json!({"title": body["title"], "markdown":body["markdown"], "themeHash":theme_hash(&body), "sourceId":body["sourceId"], "slug":slug,
                        "url":format!("{SITE}/n/{slug}"), "version":1,"importable":body["importable"].as_bool().unwrap_or(true),"author":body["author"].as_str().unwrap_or("")}));
                    Err(Error::Offline("create reply lost".into()))
                }
                ("PUT", route) if route.contains("/files/") => {
                    s.puts += 1;
                    let id = route.rsplit('/').next().unwrap();
                    let Some(row) = s.row.as_ref() else { return not_found(); };
                    assert!(refs(row["markdown"].as_str().unwrap()).any(|r| r == id));
                    if s.puts == 2 && !s.failed { s.failed = true; return Err(Error::Offline("attachment interrupted".into())); }
                    assert!(request.headers.iter().any(|(key, value)| key == "X-File-Name" && ["photo.png", "%E9%99%84%E4%BB%B6.txt", "remote.png"].contains(&value.as_str())));
                    assert!(request.body.as_deref().is_some_and(|b| b == b"synthetic file" || b == b"synthetic image" || b == STANDARD.decode(PNG).unwrap()));
                    s.files.insert(id.into(), json!({}));
                    reply(200, json!({"id":id}))
                }
                ("PUT", _) => {
                    if std::mem::take(&mut s.fail_update) { return Err(Error::Offline("update interrupted".into())); }
                    s.updates += 1;
                    let body = body();
                    let row = s.row.as_mut().unwrap();
                    assert_eq!(row["version"], body["version"]);
                    row["version"] = json!(row["version"].as_u64().unwrap() + 1);
                    row["title"] = body["title"].clone();
                    row["markdown"] = body["markdown"].clone();
                    row["themeHash"] = json!(theme_hash(&body));
                    let result = row.clone();
                    let keep: std::collections::BTreeSet<_> = refs(result["markdown"].as_str().unwrap()).collect();
                    s.files.retain(|id, _| keep.contains(id));
                    reply(200, result)
                }
                ("DELETE", _) => {
                    if s.row.take().is_none() { return not_found(); }
                    s.files.clear();
                    if s.fail_delete_reply { return Err(Error::Offline("delete reply lost".into())); }
                    reply(200, Value::Null)
                }
                _ => panic!("unexpected request: {} {route}", request.method),
            }
        }
    }

    #[test]
    fn revoke_during_upload_works_with_a_corrupt_draft_and_stops_remaining_files() {
        use std::{sync::mpsc, time::Duration};
        struct PausedFile {
            service: Mutex<Service>,
            started: mpsc::Sender<()>,
            resume: Mutex<mpsc::Receiver<()>>,
        }
        impl Http for PausedFile {
            fn send(&self, request: Request) -> crate::remote::Result<Response> {
                if request.method == "PUT" && request.url.contains("/files/") {
                    self.started.send(()).unwrap();
                    self.resume.lock().unwrap().recv_timeout(Duration::from_secs(5)).unwrap();
                }
                self.service.lock().unwrap().send(request)
            }
        }
        let dir = std::env::temp_dir().join(format!("quiet-revoke-share-{}", Uuid::new_v4()));
        let assets = dir.join(".assets");
        fs::create_dir_all(&assets).unwrap();
        fs::write(assets.join("photo.png"), b"synthetic image").unwrap();
        fs::write(assets.join("附件.txt"), b"synthetic file").unwrap();
        let doc = markdown::parse_file("![photo](.assets/photo.png)\n\n[附件](.assets/附件.txt)", "Synthetic", None);
        let (started_tx, started) = mpsc::channel();
        let (resume, resume_rx) = mpsc::channel();
        let api = ApiClient::new(PausedFile { service: Mutex::default(), started: started_tx, resume: Mutex::new(resume_rx) },
            Some(super::super::api::Tokens { access_token: "test-access".into(), refresh_token: "test-refresh".into(), expires_at: u64::MAX, session_expires_at: u64::MAX }));
        let control = Control::default();
        let source = source_id("revoke-during-upload");
        let perform = |action| run(&api, &dir, "owner", &source, action, &control);
        let draft = dir.join("public-share-drafts").join(sha256_hex(format!("owner\n{source}").as_bytes()));
        std::thread::scope(|scope| {
            let note = SavedNote { doc, root: dir.clone(), base: dir.clone(), theme: theme(), remote: BTreeMap::new() };
            let perform = &perform;
            let publishing = scope.spawn(move || perform(publish_note(note, None)));
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            fs::write(draft.join("publish.json"), b"{corrupt").unwrap();
            let open = perform(Action::Inspect).unwrap().active.unwrap();
            assert_eq!(control.uploading(), Some(open.revision()));
            api.http.service.lock().unwrap().0.borrow_mut().fail_listing_after_delete = true;

            // A failing local cleanup also must not turn a confirmed DELETE into an error.
            fs::remove_dir_all(&draft).unwrap();
            fs::write(&draft, b"broken draft path").unwrap();
            let stopped = perform(Action::Revoke(open.revision())).unwrap();
            assert!(stopped.active.is_none() && !stopped.pending);
            assert!(control.uploading().is_none());
            resume.send(()).unwrap();
            assert!(upload_revoked(&publishing.join().unwrap().unwrap_err()));
            assert_eq!(api.http.service.lock().unwrap().0.borrow().puts, 1);
        });
        clear(&dir).unwrap();
    }

    #[test]
    fn lost_revoke_reply_is_success_when_the_exact_link_is_gone() {
        let dir = std::env::temp_dir().join(format!("quiet-revoke-share-{}", Uuid::new_v4()));
        let api = ApiClient::new(Service::default(), Some(super::super::api::Tokens {
            access_token: "test-access".into(), refresh_token: "test-refresh".into(), expires_at: u64::MAX, session_expires_at: u64::MAX,
        }));
        let control = Control::default();
        let source = source_id("lost-delete-reply");
        let perform = |action| run(&api, &dir, "owner", &source, action, &control);
        let doc = markdown::parse_file("Synthetic body", "Synthetic", None);
        private_dir(&dir, false).unwrap();
        let note = SavedNote { doc, root: dir.clone(), base: dir.clone(), theme: theme(), remote: BTreeMap::new() };
        let active = perform(publish_note(note, None)).unwrap().active.unwrap();
        api.http.0.borrow_mut().fail_delete_reply = true;
        api.http.0.borrow_mut().fail_listing_after_delete = true;
        assert!(perform(Action::Revoke(active.revision())).unwrap().active.is_none());
        assert!(perform(Action::Revoke(active.revision())).unwrap().active.is_none());
        clear(&dir).unwrap();
    }

    #[test]
    fn public_share_recovers_create_and_retries_only_unfinished_attachments() {
        let dir = std::env::temp_dir().join(format!("quiet-public-share-{}", Uuid::new_v4()));
        private_dir(&dir, false).unwrap();
        let assets = dir.join(".assets");
        fs::create_dir(&assets).unwrap();
        fs::write(assets.join("photo.png"), b"synthetic image").unwrap();
        fs::write(assets.join("附件.txt"), b"synthetic file").unwrap();
        let doc = markdown::parse_file("![photo](.assets/photo.png)\n\n[附件](.assets/附件.txt)\n\n[private](other.md)", "Synthetic", None);
        let api = ApiClient::new(Service::default(), Some(super::super::api::Tokens {
            access_token: "test-access".into(), refresh_token: "test-refresh".into(), expires_at: u64::MAX, session_expires_at: u64::MAX,
        }));
        let source = source_id("note-42");
        let control = Control::default();
        let perform = |account, action| run(&api, &dir, account, &source, action, &control);
        // what the app's HTML writer leaves for the snapshot to fill
        let publish = |doc, previous| publish_note(SavedNote { doc, root: dir.clone(), base: dir.clone(), theme: theme(), remote: BTreeMap::new() }, previous);
        let missing = markdown::parse_file("[attachment](missing.pdf)", "Missing attachment", None);
        assert!(perform("account-a", publish(missing, None)).is_err());
        assert_eq!(api.http.0.borrow().posts, 0);
        assert!(perform("account-a", publish(doc, None)).is_err());
        let incomplete = perform("account-a", Action::Inspect).unwrap();
        assert!(incomplete.pending && !incomplete.complete && !incomplete.can_discard);
        let remote = incomplete.active.unwrap();
        assert!(remote.theme_hash.is_some());
        assert_eq!(refs(&remote.markdown).count(), 2);
        assert!(!remote.markdown.contains(".assets") && !remote.markdown.contains("other.md"));
        assert!(!perform("account-b", Action::Inspect).unwrap().pending);
        fs::remove_dir_all(&assets).unwrap();
        let finished = perform("account-a", Action::Resume).unwrap();
        assert!(finished.complete && !finished.pending);
        assert_eq!(api.http.0.borrow().posts, 1);
        assert_eq!(api.http.0.borrow().puts, 3);
        let original = finished.active.unwrap();
        let new = markdown::parse_file("Updated snapshot", "Synthetic", None);
        let updated = perform("account-a", publish(new.clone(), Some(original.revision()))).unwrap().active.unwrap();
        assert_eq!(updated.slug, original.slug);
        assert_eq!(updated.version, 2);
        assert!(api.http.0.borrow().files.is_empty());
        assert!(perform("account-a", publish(new, Some(original.revision()))).is_err());
        assert!(perform("account-a", Action::Revoke(updated.revision())).unwrap().active.is_none());
        clear(&dir).unwrap();
    }

    #[test]
    fn saved_notes_update_existing_links_only_and_keep_unmodified_attachments() {
        let dir = std::env::temp_dir().join(format!("quiet-public-share-{}", Uuid::new_v4()));
        private_dir(&dir, false).unwrap();
        fs::create_dir(dir.join(".assets")).unwrap();
        fs::write(dir.join(".assets/photo.png"), b"synthetic image").unwrap();
        let api = ApiClient::new(Service::default(), Some(super::super::api::Tokens {
            access_token: "test-access".into(), refresh_token: "test-refresh".into(), expires_at: u64::MAX, session_expires_at: u64::MAX,
        }));
        let source = source_id("autosave-test");
        let control = Control::default();
        let perform = |action| run(&api, &dir, "owner", &source, action, &control);
        let note = |text| SavedNote { doc: markdown::parse_file(text, "Autosave", None), root: dir.clone(), base: dir.clone(), theme: theme(), remote: BTreeMap::new() };
        let sync = |text| perform(Action::Sync(std::sync::Arc::new(note(text))));
        let original = "Original\n\n![photo](.assets/photo.png)";
        assert!(sync(original).unwrap().active.is_none());
        assert_eq!(api.http.0.borrow().posts, 0);

        api.http.0.borrow_mut().fail_create = true;
        let created = perform(publish_note(note(original), None));
        assert!(created.is_err());
        let unstarted = sync("This save must not publish the draft").unwrap();
        assert!(unstarted.pending && unstarted.active.is_none());
        assert_eq!(api.http.0.borrow().posts, 1);
        let first = perform(Action::Resume).unwrap().active.unwrap();
        let first_files: Vec<_> = refs(&first.markdown).collect();
        assert_eq!(first_files.len(), 1);
        assert_eq!(api.http.0.borrow().puts, 1);

        let edited = "Saved edit\n\n![photo](.assets/photo.png)";
        api.http.0.borrow_mut().fail_update = true;
        assert!(sync("An earlier save\n\n![photo](.assets/photo.png)").is_err());
        let old = perform(Action::Inspect).unwrap();
        assert!(old.pending && old.complete);
        assert_eq!(old.active, Some(first.clone()));
        let updated = sync(edited).unwrap().active.unwrap();
        assert_eq!(updated.url, first.url);
        assert_eq!(updated.version, 2);
        assert!(updated.markdown.contains("Saved edit") && !updated.markdown.contains("An earlier save"));
        assert_eq!(refs(&updated.markdown).collect::<Vec<_>>(), first_files);
        assert_eq!(api.http.0.borrow().puts, 1);
        assert_eq!(sync(edited).unwrap().active, Some(updated));
        assert_eq!(api.http.0.borrow().updates, 1);

        // A version read before an automatic update still identifies the same link to revoke.
        assert!(perform(Action::Revoke(first.revision())).unwrap().active.is_none());
        assert!(sync("Edited after revocation").unwrap().active.is_none());
        assert_eq!(api.http.0.borrow().posts, 2);
        clear(&dir).unwrap();
    }

    #[test]
    fn persisted_source_id_inspects_and_revokes_from_another_device() {
        let dir = std::env::temp_dir().join(format!("quiet-cross-device-share-{}", Uuid::new_v4()));
        private_dir(&dir, false).unwrap();
        let api = ApiClient::new(Service::default(), Some(super::super::api::Tokens {
            access_token: "test-access".into(), refresh_token: "test-refresh".into(), expires_at: u64::MAX, session_expires_at: u64::MAX,
        }));
        let pc_source = source_id("pc-lib\0doc-1");
        let control = Control::default();
        let note = SavedNote { doc: markdown::parse_file("Hello mobile", "Shared Title", None), root: dir.clone(), base: dir.clone(), theme: None, remote: BTreeMap::new() };
        let published = run(&api, &dir, "owner", &pc_source, publish_note(note, None), &control).unwrap().active.unwrap();
        assert_eq!(published.source_id(), pc_source);

        // Another device using the synced `web_share.source` inspects and revokes the share directly.
        let inspected = run(&api, &dir, "owner", published.source_id(), Action::Inspect, &control).unwrap();
        assert_eq!(inspected.active.as_ref().map(|r| r.slug.as_str()), Some(published.slug.as_str()));
        let revoked = run(&api, &dir, "owner", published.source_id(), Action::Revoke(Revision::for_slug(published.slug.clone())), &control).unwrap();
        assert!(revoked.active.is_none());
        clear(&dir).unwrap();
    }

    #[test]
    fn private_qingyu_files_cannot_be_attached_and_legacy_source_id_is_found() {
        let dir = std::env::temp_dir().join(format!("quiet-private-share-{}", Uuid::new_v4()));
        private_dir(&dir, true).unwrap();
        fs::create_dir_all(dir.join(".qingyu-server")).unwrap();
        fs::write(dir.join(".qingyu-server/qingyu-session.json"), b"secret").unwrap();
        fs::create_dir_all(dir.join(".qingyu")).unwrap();
        fs::write(dir.join(".qingyu/sync.json"), b"secret").unwrap();
        for link in [".qingyu-server/qingyu-session.json", ".qingyu/sync.json"] {
            let note = SavedNote { doc: markdown::parse_file(&format!("[leak]({link})"), "Leak", None), root: dir.clone(), base: dir.clone(), theme: None, remote: BTreeMap::new() };
            let err = match snapshot(&note, None, None, "test") {
                Ok(_) => panic!("expected error for {link}"),
                Err(e) => e.to_string(),
            };
            assert!(err.contains("private library file"), "{link}: {err}");
        }
        let api = ApiClient::new(Service::default(), Some(super::super::api::Tokens {
            access_token: "test-access".into(), refresh_token: "test-refresh".into(), expires_at: u64::MAX, session_expires_at: u64::MAX,
        }));
        let control = Control::default();
        let new_src = source_id("legacy-doc");
        let old_src = format!("quiet-{}", new_src.strip_prefix("qingyu-").unwrap());
        let note = SavedNote { doc: markdown::parse_file("Legacy body", "Legacy", None), root: dir.clone(), base: dir.clone(), theme: None, remote: BTreeMap::new() };
        let published = run(&api, &dir, "owner", &old_src, publish_note(note, None), &control).unwrap().active.unwrap();
        let inspected = run(&api, &dir, "owner", &new_src, Action::Inspect, &control).unwrap();
        assert_eq!(inspected.active.as_ref().map(|r| r.slug.as_str()), Some(published.slug.as_str()));
        let revoked = run(&api, &dir, "owner", &new_src, Action::Revoke(published.revision()), &control).unwrap();
        assert!(revoked.active.is_none());
        clear(&dir).unwrap();
    }
}
