//! Browser operations share the desktop transactions, never accept an entire client library.
use super::*;
use crate::file_library::commands::{valid_share, NoteCommand};
use crate::file_library::storage_usage::{StorageUsage, UsageTarget};

pub(super) fn router(state: Arc<Service>) -> Router<Arc<Service>> {
    Router::new()
        .route("/web/library", get(snapshot))
        .route("/web/notes/{id}/versions", get(versions))
        .route("/web/notes/{id}/versions/{revision}", get(version_source))
        .route("/web/notes/{id}/relations", get(note_relations))
        .route("/web/storage-usage", get(storage_usage))
        .route("/web/commands", axum::routing::post(change))
        .route(
            "/web/import",
            axum::routing::post(import).layer(DefaultBodyLimit::max(MAX_IMPORT * 2)),
        )
        .route(
            "/web/link-preview",
            axum::routing::post(link_preview).layer(DefaultBodyLimit::max(12 * 1024)),
        )
        .route("/web/typography", axum::routing::post(typography))
        .route(
            "/web/assets/{id}",
            get(asset)
                .post(upload)
                .layer(DefaultBodyLimit::max(assets::MAX_FILE * 4 + 65536)),
        )
        .route(
            "/web/assets/{id}/remote",
            axum::routing::post(upload_remote).layer(DefaultBodyLimit::max(12 * 1024)),
        )
        .merge(account::routes())
        .merge(server_sync::routes())
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .route_layer(middleware::from_fn_with_state(state, browser_only))
}

/// 一次导入的总大小上限（解码后），按 base64 上传时请求体约为它的 4/3。
const MAX_IMPORT: usize = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportFile {
    /// 文件名；导入文件夹时是相对路径，例如「旅行/京都.md」
    path: String,
    data: String,
}

/// 导入本机文件，和 App 的「导入文件…」「导入文件夹…」相同：先写进临时目录，再交给 DiskLibrary::import。
async fn import(
    State(state): State<Arc<Service>>,
    body: std::result::Result<Json<Vec<ImportFile>>, JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let files = payload(body)?;
    let staging = tempfile::tempdir().map_err(|_| ApiError::internal())?;
    let mut total = 0;
    for file in files {
        let parts: Vec<&str> = file.path.split('/').collect();
        if parts.iter().any(|part| {
            part.is_empty() || part.starts_with('.') || part.chars().any(|c| c.is_control() || c == '\\')
        }) || parts.len() > 32
        {
            return Err(ApiError::bad_request("Invalid import file name"));
        }
        let bytes = STANDARD
            .decode(file.data)
            .map_err(|_| ApiError::bad_request("Invalid import file content"))?;
        total += bytes.len();
        if total > MAX_IMPORT {
            return Err(ApiError::bad_request("Import exceeds 32 MiB"));
        }
        let target = parts.iter().fold(staging.path().to_path_buf(), |path, part| path.join(part));
        fs::create_dir_all(target.parent().ok_or_else(ApiError::internal)?).map_err(|_| ApiError::internal())?;
        fs::write(&target, bytes).map_err(|_| ApiError::internal())?;
    }
    let root = staging.path().to_path_buf();
    let result = with_store(state, move |store| {
        store.import(&[root]).map_err(library_error)?;
        view(store)
    })
    .await;
    drop(staging);
    result
}

async fn link_preview(
    body: std::result::Result<Json<crate::link_preview::PreviewRequest>, JsonRejection>,
) -> ApiResult<Json<Option<crate::link_preview::PreviewResource>>> {
    Ok(Json(crate::link_preview::fetch(payload(body)?).await))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TypographyRequest {
    source: String,
}

/// 清理排版，和 App 的 typography_clean 相同，只返回结果，不写笔记；写回仍走 /web/commands 的版本检查。
async fn typography(
    body: std::result::Result<Json<TypographyRequest>, JsonRejection>,
) -> ApiResult<Json<String>> {
    let request = payload(body)?;
    tokio::task::spawn_blocking(move || crate::typography::clean(&request.source))
        .await
        .map(Json)
        .map_err(|_| ApiError::internal())
}

async fn browser_only(State(state): State<Arc<Service>>, request: Request, next: Next) -> Response {
    // These richer editor routes do not expand the public AI token's scope to trash or metadata.
    if request.headers().contains_key(header::AUTHORIZATION)
        || !state
            .web
            .as_ref()
            .is_some_and(|web| web.authenticated(request.headers()))
    {
        return ApiError(
            StatusCode::UNAUTHORIZED,
            "session_required",
            "Sign in to use the editor".into(),
        )
        .into_response();
    }
    next.run(request).await
}

fn library_version(store: &DiskLibrary) -> ApiResult<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&store.data).map_err(|_| ApiError::internal())?)
    ))
}

fn view_with_note(
    store: &DiskLibrary,
    note_id: Option<String>,
    created: Option<bool>,
) -> ApiResult<Json<serde_json::Value>> {
    let versions: std::collections::BTreeMap<_, _> = store
        .data
        .notes
        .iter()
        .map(|note| Ok((note.id.clone(), note_info(note)?.version)))
        .collect::<ApiResult<_>>()?;
    let mut payload = json!({ "folders": store.data.folders, "notes": store.data.notes,
        "trashedFolders": crate::file_library::folders::trashed_folders(&store.root),
        "versions": versions, "version": library_version(store)? });
    if let Some(id) = note_id {
        payload["noteId"] = json!(id);
    }
    if let Some(flag) = created {
        payload["created"] = json!(flag);
    }
    Ok(Json(payload))
}

fn view(store: &DiskLibrary) -> ApiResult<Json<serde_json::Value>> {
    view_with_note(store, None, None)
}

async fn snapshot(State(state): State<Arc<Service>>) -> ApiResult<Json<serde_json::Value>> {
    with_store(state, |store| view(store)).await
}

async fn versions(
    State(state): State<Arc<Service>>,
    RoutePath(id): RoutePath<String>,
) -> ApiResult<Json<Vec<crate::file_library::history::NoteVersion>>> {
    with_store(state, move |store| {
        store
            .note_versions(&id)
            .map(Json)
            .map_err(|_| ApiError::not_found())
    })
    .await
}

async fn version_source(
    State(state): State<Arc<Service>>,
    RoutePath((id, revision)): RoutePath<(String, String)>,
) -> ApiResult<Json<String>> {
    with_store(state, move |store| {
        store
            .note_version_source(&id, &revision)
            .map(Json)
            .map_err(|_| ApiError::not_found())
    })
    .await
}

async fn note_relations(
    State(state): State<Arc<Service>>,
    RoutePath(id): RoutePath<String>,
) -> ApiResult<Json<crate::file_library::note_links::NoteRelations>> {
    let library = {
        let store = state.store.lock().map_err(|_| ApiError::internal())?;
        store.data.clone()
    };
    tokio::task::spawn_blocking(move || {
        crate::file_library::note_links::find_note_relations(&library, &id)
    })
    .await
    .map(Json)
    .map_err(|_| ApiError::internal())
}

async fn storage_usage(State(state): State<Arc<Service>>) -> ApiResult<Json<StorageUsage>> {
    let target = {
        let store = state.store.lock().map_err(|_| ApiError::internal())?;
        UsageTarget::new(&store)
    };
    tokio::task::spawn_blocking(move || {
        target.measure().map(Json).map_err(|_| ApiError::internal())
    })
    .await
    .map_err(|_| ApiError::internal())?
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Command {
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
    },
    TogglePin {
        id: String,
        version: String,
    },
    TrashNote {
        id: String,
        version: String,
        #[serde(default = "default_true")]
        trashed: bool,
    },
    MoveNote {
        id: String,
        version: String,
        folder_id: String,
        #[serde(default)]
        source: Option<String>,
    },
    SetShare {
        id: String,
        version: String,
        share: NoteShare,
    },
    CreateMemo {
        source: String,
        stem: String,
        #[serde(default)]
        now_ms: Option<f64>,
    },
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
    },
    RenameNote {
        id: String,
        version: String,
        title: String,
    },
    ConfirmTitle {
        id: String,
        version: String,
        source: String,
    },
    EditTitle {
        version: String,
        id: String,
        title: Option<String>,
        follow_title: Option<String>,
        edits: Vec<TitleSource>,
    },
    UpdateNote {
        id: String,
        version: String,
        source: String,
        title: Option<String>,
        pinned: bool,
        trashed: bool,
        folder_id: String,
        #[serde(default)]
        share: Option<NoteShare>,
    },
    DuplicateNote {
        id: String,
        version: String,
        #[serde(default)]
        new_id: Option<String>,
    },
    RestoreNoteVersion {
        id: String,
        version: String,
        revision: String,
    },
    CreateFolder {
        parent_id: String,
        name: String,
    },
    RenameFolder {
        id: String,
        version: String,
        name: String,
    },
    MoveFolder {
        id: String,
        version: String,
        destination_id: String,
    },
    /// 和 App 移动端相同的文件夹操作：复制、移到指定文件夹、移到笔记库废纸篓、从废纸篓恢复
    FolderAction {
        action: String,
        id: Option<String>,
        version: String,
        #[serde(default)]
        value: String,
    },
    PurgeNotes {
        ids: Vec<String>,
        version: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TitleSource {
    id: String,
    source: String,
}

fn library_changed(store: &DiskLibrary, version: &str) -> ApiResult<()> {
    if version != library_version(store)? {
        return Err(ApiError(
            StatusCode::PRECONDITION_FAILED,
            "version_conflict",
            "The library changed; reload before changing it".into(),
        ));
    }
    Ok(())
}

/// 带上笔记库给出的原因，网页和 App 显示同样的提示
fn library_error(error: impl std::fmt::Display) -> ApiError {
    ApiError(
        StatusCode::CONFLICT,
        "library_conflict",
        error.to_string().into(),
    )
}

fn versioned_note<'a>(store: &'a DiskLibrary, id: &str, version: &str) -> ApiResult<&'a Note> {
    let note = store
        .data
        .notes
        .iter()
        .find(|n| n.id == id)
        .ok_or_else(ApiError::not_found)?;
    if note_info(note)?.version != version {
        return Err(ApiError(
            StatusCode::PRECONDITION_FAILED,
            "version_conflict",
            "The document changed; keep your draft and reload".into(),
        ));
    }
    if note.read_only {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "read_only_document",
            "This document cannot be modified".into(),
        ));
    }
    Ok(note)
}

fn default_true() -> bool {
    true
}

fn check_id(store: &DiskLibrary, value: &str) -> ApiResult<()> {
    if Uuid::parse_str(value).is_err() || store.data.notes.iter().any(|n| n.id == value) {
        return Err(ApiError::bad_request("Invalid or duplicate note ID"));
    }
    Ok(())
}

async fn change(
    State(state): State<Arc<Service>>,
    body: std::result::Result<Json<Command>, JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    let command = payload(body)?;
    with_store(state, move |store| {
        let mut created_note_id = None;
        let mut created_flag = None;
        match command {
            Command::CreateNote {
                id,
                folder_id,
                title,
                source,
                created_at,
            } => {
                if let Some(ref value) = id {
                    check_id(store, value)?;
                }
                validate_input(if title.is_empty() { None } else { Some(&title) }, &source)?;
                if !store.data.folders.iter().any(|f| f.id == folder_id) {
                    return Err(ApiError::not_found());
                }
                let outcome = store
                    .apply_note_command(NoteCommand::CreateNote {
                        id,
                        folder_id,
                        title,
                        source,
                        created_at,
                        activate: false,
                    })
                    .map_err(library_error)?;
                created_note_id = outcome.note_id;
            }
            Command::TogglePin { id, version } => {
                versioned_note(store, &id, &version)?;
                store
                    .apply_note_command(NoteCommand::TogglePin { id })
                    .map_err(library_error)?;
            }
            Command::TrashNote {
                id,
                version,
                trashed,
            } => {
                versioned_note(store, &id, &version)?;
                store
                    .apply_note_command(NoteCommand::TrashNote { id, trashed })
                    .map_err(library_error)?;
            }
            Command::MoveNote {
                id,
                version,
                folder_id,
                source,
            } => {
                versioned_note(store, &id, &version)?;
                if let Some(ref body) = source {
                    validate_input(None, body)?;
                }
                if !store.data.folders.iter().any(|f| f.id == folder_id) {
                    return Err(ApiError::not_found());
                }
                store
                    .apply_note_command(NoteCommand::MoveNote {
                        id,
                        folder_id,
                        source,
                    })
                    .map_err(library_error)?;
            }
            Command::SetShare { id, version, share } => {
                versioned_note(store, &id, &version)?;
                if !valid_share(&share) {
                    return Err(ApiError::bad_request("Invalid share link"));
                }
                store
                    .apply_note_command(NoteCommand::SetShare { id, share })
                    .map_err(library_error)?;
            }
            Command::CreateMemo {
                source,
                stem,
                now_ms,
            } => {
                validate_input(Some(&stem), &source)?;
                let outcome = store
                    .apply_note_command(NoteCommand::CreateMemo {
                        source,
                        stem,
                        now_ms,
                    })
                    .map_err(library_error)?;
                created_note_id = outcome.note_id;
                created_flag = outcome.created;
            }
            Command::OpenToday {
                today_folder,
                date_key,
                title,
                long_title,
                day_start_ms,
                day_end_ms,
                now_ms,
            } => {
                validate_input(Some(&title), "")?;
                let outcome = store
                    .apply_note_command(NoteCommand::OpenToday {
                        today_folder,
                        date_key,
                        title,
                        long_title,
                        day_start_ms,
                        day_end_ms,
                        now_ms,
                        activate: false,
                    })
                    .map_err(library_error)?;
                created_note_id = outcome.note_id;
                created_flag = outcome.created;
            }
            Command::RenameNote { id, version, title } => {
                library_changed(store, &version)?;
                validate_input(Some(&title), "")?;
                let outcome = store
                    .apply_note_command(NoteCommand::RenameNote { id, title })
                    .map_err(library_error)?;
                created_note_id = outcome.note_id;
            }
            Command::ConfirmTitle {
                id,
                version,
                source,
            } => {
                versioned_note(store, &id, &version)?;
                validate_input(None, &source)?;
                let outcome = store
                    .apply_note_command(NoteCommand::ConfirmTitle {
                        id,
                        source,
                        expected_source: None,
                    })
                    .map_err(library_error)?;
                created_note_id = outcome.note_id;
            }
            Command::EditTitle {
                version,
                id,
                title,
                follow_title,
                edits,
            } => {
                library_changed(store, &version)?;
                let mut next = store.data.clone();
                let note = next
                    .notes
                    .iter_mut()
                    .find(|note| note.id == id && !note.trashed)
                    .ok_or_else(ApiError::not_found)?;
                validate_input(title.as_deref(), &note.source)?;
                if note.read_only {
                    return Err(ApiError::bad_request("This note is read-only"));
                }
                note.title = title;
                note.follow_title = follow_title;
                for edit in edits {
                    let note = next
                        .notes
                        .iter_mut()
                        .find(|note| note.id == edit.id && !note.trashed)
                        .ok_or_else(ApiError::not_found)?;
                    validate_input(None, &edit.source)?;
                    note.source = edit.source;
                    note.updated_at = now();
                }
                commit(store, next, "title-edit")?;
            }
            Command::UpdateNote {
                id,
                version,
                source,
                title,
                pinned,
                trashed,
                folder_id,
                share,
            } => {
                versioned_note(store, &id, &version)?;
                validate_input(title.as_deref(), &source)?;
                if share.as_ref().is_some_and(|share| !valid_share(share)) {
                    return Err(ApiError::bad_request("Invalid share link"));
                }
                if !store.data.folders.iter().any(|f| f.id == folder_id) {
                    return Err(ApiError::not_found());
                }
                let mut next = store.data.clone();
                let note = next.notes.iter_mut().find(|n| n.id == id).unwrap();
                if note.source != source {
                    note.updated_at = now();
                }
                note.source = source;
                note.title = title;
                note.pinned = pinned;
                note.trashed = trashed;
                note.folder_id = folder_id;
                note.share = share;
                commit(store, next, "edit")?;
            }
            Command::DuplicateNote {
                id,
                version,
                new_id,
            } => {
                if let Some(ref value) = new_id {
                    check_id(store, value)?;
                }
                versioned_note(store, &id, &version)?;
                let outcome = store
                    .apply_note_command(NoteCommand::DuplicateNote {
                        id,
                        new_id,
                        activate: false,
                    })
                    .map_err(library_error)?;
                created_note_id = outcome.note_id;
            }
            Command::RestoreNoteVersion {
                id,
                version,
                revision,
            } => {
                let current = versioned_note(store, &id, &version)?.source.clone();
                let root = store.root.to_string_lossy().into_owned();
                store
                    .restore_note_version(&root, &id, &revision, &current)
                    .map_err(|_| {
                        ApiError(
                            StatusCode::CONFLICT,
                            "history_restore_failed",
                            "The version could not be restored".into(),
                        )
                    })?;
            }
            Command::CreateFolder { parent_id, name } => {
                store
                    .folder_change("create", &parent_id, &name, None)
                    .map_err(|_| {
                        ApiError(
                            StatusCode::CONFLICT,
                            "folder_conflict",
                            "The folder cannot be created".into(),
                        )
                    })?;
            }
            Command::RenameFolder { id, version, name } => {
                if version != library_version(store)? {
                    return Err(ApiError(
                        StatusCode::PRECONDITION_FAILED,
                        "version_conflict",
                        "The library changed; reload before moving folders".into(),
                    ));
                }
                store
                    .folder_change("rename", &id, &name, None)
                    .map_err(|_| {
                        ApiError(
                            StatusCode::CONFLICT,
                            "folder_conflict",
                            "The folder cannot be renamed".into(),
                        )
                    })?;
            }
            Command::MoveFolder {
                id,
                version,
                destination_id,
            } => {
                if version != library_version(store)? {
                    return Err(ApiError(
                        StatusCode::PRECONDITION_FAILED,
                        "version_conflict",
                        "The library changed; reload before moving folders".into(),
                    ));
                }
                let folder = store
                    .data
                    .folders
                    .iter()
                    .find(|f| f.id == destination_id)
                    .ok_or_else(ApiError::not_found)?;
                let destination = store.root.join(&folder.path);
                store
                    .folder_change(
                        "move",
                        &id,
                        destination.to_str().ok_or_else(ApiError::internal)?,
                        None,
                    )
                    .map_err(|_| {
                        ApiError(
                            StatusCode::CONFLICT,
                            "folder_conflict",
                            "The folder cannot be moved".into(),
                        )
                    })?;
            }
            Command::FolderAction {
                action,
                id,
                version,
                value,
            } => {
                if !matches!(
                    action.as_str(),
                    "duplicate" | "move-to-folder" | "trash-local" | "restore-folder"
                ) {
                    return Err(ApiError::bad_request("Unsupported folder action"));
                }
                library_changed(store, &version)?;
                store
                    .folder_change(&action, id.as_deref().unwrap_or("default"), &value, None)
                    .map_err(library_error)?;
            }
            Command::PurgeNotes { ids, version } => {
                library_changed(store, &version)?;
                store.purge_notes(&ids).map_err(library_error)?;
            }
        }
        view_with_note(store, created_note_id, created_flag)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AssetQuery {
    path: String,
    /// 只要缩略图时带上想要的像素宽度，画廊卡片的封面用。
    #[serde(default)]
    w: Option<String>,
}

/// 缩略图缓存放在笔记库外面（放进去会被同步），可用 QINGYU_CACHE_DIR 指定。
fn thumbnail_cache_dir() -> PathBuf {
    environment("CACHE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("qingyu-thumbnails")
}

async fn asset(
    State(state): State<Arc<Service>>,
    RoutePath(id): RoutePath<String>,
    Query(query): Query<AssetQuery>,
) -> ApiResult<Response> {
    let width = thumbnails::parse_width(query.w.as_deref());
    let path = with_store(state, move |store| {
        attachments::resolve(store, &id, &query.path).map_err(|_| ApiError::not_found())
    })
    .await?;
    // 解码缩放可能要几百毫秒，放在笔记库锁外面做，不挡住别的请求。
    tokio::task::spawn_blocking(move || {
        let (mime, content) = match width
            .and_then(|width| thumbnails::get_or_create_thumbnail(&path, width, Some(&thumbnail_cache_dir())))
        {
            Some(scaled) => scaled,
            None => (
                attachments::mime(&path),
                attachments::read(&path).map_err(|_| ApiError::not_found())?,
            ),
        };
        let filename: String = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .as_bytes()
            .iter()
            .map(|byte| {
                if byte.is_ascii_alphanumeric() || b"-_.".contains(byte) {
                    (*byte as char).to_string()
                } else {
                    format!("%{byte:02X}")
                }
            })
            .collect();
        let disposition = format!(
            "{}; filename*=UTF-8''{filename}",
            if mime.starts_with("image/")
                || mime.starts_with("audio/")
                || ["video/webm", "application/pdf", "text/plain"].contains(&mime)
            {
                "inline"
            } else {
                "attachment"
            }
        );
        Ok((
            [
                (header::CONTENT_TYPE, mime),
                (
                    header::CONTENT_SECURITY_POLICY,
                    "sandbox; default-src 'none'; style-src 'unsafe-inline'",
                ),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CONTENT_DISPOSITION, disposition.as_str()),
            ],
            content,
        )
            .into_response())
    })
    .await
    .map_err(|_| ApiError::internal())?
}

#[derive(Deserialize)]
struct AttachmentUpload {
    version: String,
    upload: attachments::Upload,
}
async fn upload(
    State(state): State<Arc<Service>>,
    RoutePath(id): RoutePath<String>,
    Json(request): Json<AttachmentUpload>,
) -> ApiResult<Json<attachments::ImportedAttachment>> {
    with_store(state, move |store| {
        versioned_note(store, &id, &request.version)?;
        attachments::import(store, &id, request.upload)
            .map(Json)
            .map_err(|_| ApiError::bad_request("Invalid attachment name or file exceeds 64 MiB"))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoteImageUpload {
    version: String,
    url: String,
}
async fn upload_remote(
    State(state): State<Arc<Service>>,
    RoutePath(id): RoutePath<String>,
    body: std::result::Result<Json<RemoteImageUpload>, JsonRejection>,
) -> ApiResult<Json<attachments::ImportedAttachment>> {
    let request = payload(body)?;
    let check_id = id.clone();
    let check_version = request.version.clone();
    with_store(Arc::clone(&state), move |store| {
        versioned_note(store, &check_id, &check_version)?;
        let note = store
            .data
            .notes
            .iter()
            .find(|note| note.id == check_id)
            .ok_or_else(ApiError::not_found)?;
        if note.read_only || note.trashed {
            return Err(ApiError::bad_request("Note is read-only or trashed"));
        }
        Ok(())
    })
    .await?;
    let downloaded = crate::file_library::remote_image::fetch(&request.url, false)
        .await
        .map_err(|message| ApiError(StatusCode::BAD_REQUEST, "remote_image_failed", message.into()))?;
    with_store(state, move |store| {
        versioned_note(store, &id, &request.version)?;
        attachments::import_flat(
            store,
            &id,
            &downloaded.preferred_name,
            &downloaded.ext,
            &downloaded.bytes,
        )
        .map(Json)
        .map_err(|message| ApiError(StatusCode::BAD_REQUEST, "remote_image_failed", message.into()))
    })
    .await
}

#[cfg(test)]
mod tests;
