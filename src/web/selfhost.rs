//! The server hosts this page's library. The editor still reads and writes the normal VFS.

use super::*;
use crate::l10n::tr;
use base64::{Engine, engine::general_purpose::STANDARD};
use fdl_core::{
    vfs::{self, PathExt},
    web_library::{Change, Contents, FILE, SNAPSHOT, Save, Saved, Snapshot, Stamps, WRITE_HEADER, visible},
};
use std::{cell::RefCell, collections::BTreeSet, path::{Path, PathBuf}};
use wasm_bindgen::{JsValue, closure::Closure, prelude::wasm_bindgen};
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen(module = "/web/selfhost.js")]
extern "C" {
    #[wasm_bindgen(catch)]
    async fn drafts() -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch)]
    async fn keep(id: &str, body: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch)]
    async fn forget(id: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = saveStatus)]
    fn save_status(busy: bool, state: &str, message: &str, recovery: bool, dark: bool);
    #[wasm_bindgen(js_name = setLabels)]
    fn set_labels(download: &str, discard: &str, confirm: &str, reload: &str, unreadable: &str);
    #[wasm_bindgen(js_name = guardExit)]
    fn guard_exit(flush: &js_sys::Function);
    #[wasm_bindgen(js_name = showLibraryUpdate)]
    pub(crate) fn show_library_update(revision: &str);
    #[wasm_bindgen(js_name = setLibraryRevision)]
    fn set_library_revision(revision: &str);
}

struct Library {
    root: PathBuf,
    revision: String,
    known: BTreeSet<String>,
    /// The server's version of each file as this page last read or wrote it.
    stamps: Stamps,
    client: String,
    /// Where text went that others had changed the note under. Theirs shows after a reload.
    copies: BTreeSet<String>,
    problem: Option<Problem>,
    pending: Option<Save>,
    busy: bool,
    retry_at: f64,
    blocked: bool,
    recovery: bool,
}

#[derive(Clone, Copy)]
enum Problem { Rejected, Offline, SignedOut }

thread_local! { static LIB: RefCell<Option<Library>> = const { RefCell::new(None) }; }

pub fn enabled() -> bool {
    web_sys::window().and_then(|w| js_sys::Reflect::get(&w, &"QUIET_SELFHOST".into()).ok()).is_some_and(|v| v.is_truthy())
}

pub fn start() {
    super::status("Loading library…");
    crate::web_state::restore();
    wasm_bindgen_futures::spawn_local(async {
        let (loaded, fonts, _) = futures::join!(open(), futures::future::join_all(FONTS.iter().map(|f| fetch_font(f))), crate::l10n::load(crate::prefs::prefs().lang()));
        if let Err(error) = loaded { super::status(&error); return }
        vfs::journal(true);
        super::status("");
        super::run(fonts.into_iter().flatten().map(Cow::Owned).collect());
    });
}

fn lazy_url_for(rel: &str) -> String {
    format!("{FILE}?path={}", String::from(js_sys::encode_uri_component(rel)))
}

fn lazy_rel_from(url: &str) -> Option<String> {
    let encoded = url.strip_prefix(FILE)?.strip_prefix("?path=")?;
    js_sys::decode_uri_component(encoded).ok().map(String::from)
}

fn install_lazy_fetcher() {
    vfs::set_fetcher(|path, url| wasm_bindgen_futures::spawn_local(async move {
        let mut result = fetch(&url).await;
        if result.is_err() {
            let (send, wait) = futures::channel::oneshot::channel();
            let wake = wasm_bindgen::closure::Closure::once_into_js(move || { let _ = send.send(()); });
            if let Some(window) = web_sys::window()
                && window.set_timeout_with_callback_and_timeout_and_arguments_0(wake.unchecked_ref(), 350).is_ok() {
                let _ = wait.await;
                result = fetch(&url).await;
            }
        }
        if let Err(e) = &result { log::warn!("{e}"); }
        if vfs::unjournaled(|| vfs::finish_lazy(&path, &url, result.ok())) { super::mark_arrived(); }
    }));
}

async fn open() -> Result<(), String> {
    install_lazy_fetcher();
    let mut recovery = false;
    let mut copies = BTreeSet::new();
    if let Ok(saved) = drafts().await {
        for body in js_sys::Array::from(&saved).iter().filter_map(|v| v.as_string()) {
            let Ok(batch) = serde_json::from_str::<Save>(&body) else { continue };
            match submit(&body).await {
                Ok(saved) => { copies.extend(saved.copies); let _ = forget(&batch.id).await; }
                Err(_) => recovery = true,
            }
        }
    }
    let snapshot: Snapshot = serde_json::from_slice(&fetch(SNAPSHOT).await?).map_err(|e| format!("Invalid server library: {e}"))?;
    let root = store::Store::default_dir();
    vfs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let mut known = BTreeSet::new();
    for file in snapshot.files {
        if !visible(&file.path) { return Err("Invalid path in the server library".into()) }
        let path = root.join(&file.path);
        match file.value {
            Contents::Directory => vfs::create_dir_all(&path).map_err(|e| e.to_string())?,
            Contents::File(bytes) => vfs::seed(&path, STANDARD.decode(bytes).map_err(|e| e.to_string())?),
            Contents::Lazy => vfs::add_lazy(&path, lazy_url_for(&file.path)),
            Contents::Copy(_) | Contents::Delete => return Err("Invalid entry in the server library".into()),
        }
        known.insert(file.path);
    }
    // A browser keeps one identity for the library's per-device metadata across reloads.
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let key = "quiet.selfhost.device";
        let id = storage.get_item(key).ok().flatten().and_then(|s| uuid::Uuid::parse_str(&s).ok()).unwrap_or_else(uuid::Uuid::new_v4);
        let _ = storage.set_item(key, &id.to_string());
        let bytes = serde_json::to_vec(&serde_json::json!({"id": id, "name": "Web", "platform": "web"})).map_err(|e| e.to_string())?;
        vfs::seed(&fdl_core::app_dirs::local_data_dir().join("device.json"), bytes);
    }
    set_library_revision(&snapshot.revision);
    LIB.with(|v| *v.borrow_mut() = Some(Library { root, revision: snapshot.revision, known, stamps: snapshot.stamps, client: uuid::Uuid::new_v4().to_string(), copies, problem: None, pending: None, busy: false, retry_at: 0., blocked: false, recovery }));
    Ok(())
}

pub fn install(cx: &mut App) {
    set_labels(tr("下载未保存的修改", "Download unsaved edits"), tr("放弃", "Discard"),
        tr("放弃这些没有保存到服务器的修改？此操作无法撤销。", "Discard the edits that didn’t reach the server? This can’t be undone."),
        tr("服务器笔记已更新 · 刷新", "Server notes updated · Reload"),
        tr("无法读取浏览器里的草稿。请先别关闭此页，并复制没有保存的内容。", "Couldn’t read this browser’s drafts. Keep this tab open and copy your unsaved edits."));
    let cx = cx.to_async();
    let away = Closure::<dyn FnMut()>::new(move || {
        cx.update(|cx| {
            for window in app::workspaces(cx) {
                let _ = window.update(cx, |w, _, cx| {
                    if !w.store.file_task_busy() && !w.tree_writes_pending() { w.flush(cx); }
                });
            }
            tick(cx);
            crate::app::web_state::save_now(cx);
        });
    });
    if let Some(w) = web_sys::window() {
        if let Some(d) = w.document() { let _ = d.add_event_listener_with_callback("visibilitychange", away.as_ref().unchecked_ref()); }
        let _ = w.add_event_listener_with_callback("pagehide", away.as_ref().unchecked_ref());
    }
    guard_exit(away.as_ref().unchecked_ref());
    away.forget();
}

fn show(lib: &Library, unsaved: bool) {
    let (state, message) = match lib.problem {
        Some(Problem::SignedOut) => ("error", tr("登录已过期，请重新登录后继续保存。", "Session expired. Sign in again to keep saving.").to_string()),
        Some(Problem::Rejected) => ("error", tr("服务器拒绝了这次保存。请下载未保存的修改，再刷新页面。", "The server rejected this save. Download your unsaved edits, then reload.").to_string()),
        Some(Problem::Offline) => ("error", tr("无法连接服务器，正在重试…", "Couldn’t reach the server. Retrying…").to_string()),
        None if lib.recovery => ("error", tr("之前有修改没能保存到服务器。", "Some earlier edits couldn’t be saved to the server.").to_string()),
        None if !lib.copies.is_empty() => {
            let names = lib.copies.iter().filter_map(|p| p.rsplit('/').next()).collect::<Vec<_>>().join(tr("、", ", "));
            ("note", format!("{}{names}", tr("这篇笔记在别处也有修改。你的内容已另存为：", "This note was also changed elsewhere. Your version was saved as: ")))
        }
        None if unsaved || lib.busy || lib.pending.is_some() => ("saving", tr("正在保存…", "Saving…").to_string()),
        None => ("saved", tr("已保存", "Saved").to_string()),
    };
    save_status(unsaved || lib.busy || lib.pending.is_some(), state, &message, lib.recovery || matches!(lib.problem, Some(Problem::Rejected)), crate::theme::dark());
}

fn unsaved(cx: &App) -> bool {
    app::workspaces(cx).into_iter().any(|w| w.read(cx).is_ok_and(|w| w.unsaved || w.tree_writes_pending()))
}

/// End this browser's session with the server, once what was typed is there.
pub(crate) fn sign_out(cx: &mut App) {
    for window in app::workspaces(cx) { let _ = window.update(cx, |w, _, cx| w.flush(cx)); }
    cx.spawn(async |cx| {
        let mut saved = false;
        for _ in 0..40 {
            cx.background_executor().timer(std::time::Duration::from_millis(200)).await;
            saved = cx.update(|cx| !unsaved(cx)) && LIB.with(|l| l.borrow().as_ref().is_some_and(|l| !l.busy && l.pending.is_none()));
            if saved { break }
        }
        if saved && post("/api/auth/logout", "").await.is_ok() {
            if let Some(w) = web_sys::window() { let _ = w.location().replace("/login"); }
            return;
        }
        let message = if saved { tr("无法连接服务器，还没有退出。", "Couldn’t reach the server. You’re still signed in.") }
            else { tr("还有修改没有保存到服务器，还没有退出。", "Some edits aren’t on the server yet. You’re still signed in.") };
        cx.update(|cx| for window in app::workspaces(cx) {
            let _ = window.update(cx, |w, _, cx| w.show_toast_kind(crate::ui::ToastKind::Error, message, cx));
        });
    }).detach();
}

pub fn tick(cx: &mut App) {
    crate::app::web_state::tick(cx);
    let unsaved = unsaved(cx);
    let body = LIB.with(|lib| {
        let mut lib = lib.borrow_mut();
        let lib = lib.as_mut()?;
        show(lib, unsaved);
        if lib.blocked || lib.busy || super::now_ms() < lib.retry_at { return None }
        if lib.pending.is_none() {
            let changes = collect(lib);
            if changes.is_empty() { return None }
            let base = changes.iter().flat_map(|c| {
                let inside = matches!(c.value, Contents::Delete).then(|| under(&lib.stamps, &c.path)).into_iter().flatten();
                lib.stamps.get_key_value(&c.path).into_iter().chain(inside)
            }).map(|(p, s)| (p.clone(), s.clone())).collect();
            lib.pending = Some(Save { id: uuid::Uuid::new_v4().to_string(), revision: lib.revision.clone(), changes, base: Some(base), client: lib.client.clone() });
        }
        lib.busy = true;
        show(lib, unsaved);
        let pending = lib.pending.as_ref()?;
        Some((pending.id.clone(), serde_json::to_string(pending).expect("save request encodes")))
    });
    if let Some((id, body)) = body {
        wasm_bindgen_futures::spawn_local(async move {
            let kept = keep(&id, &body).await.is_ok();
            let result = submit(&body).await;
            if result.is_ok() && kept { let _ = forget(&id).await; }
            LIB.with(|lib| {
                let mut lib = lib.borrow_mut();
                let Some(lib) = lib.as_mut() else { return };
                lib.busy = false;
                match result {
                    Ok(saved) => {
                        lib.problem = None;
                        // Behind: others' changes aren't on this page, so it stays at what it read.
                        if !saved.behind {
                            set_library_revision(&saved.revision);
                            lib.revision = saved.revision;
                        }
                        lib.stamps.extend(saved.stamps);
                        lib.copies.extend(saved.copies);
                        for change in lib.pending.take().expect("save in flight").changes {
                            match change.value {
                                Contents::Delete => {
                                    lib.known.retain(|p| !Path::new(p).starts_with(&change.path));
                                    lib.stamps.retain(|p, _| !Path::new(p).starts_with(&change.path));
                                }
                                Contents::Copy(src) => {
                                    vfs::retarget_lazy(&lib.root.join(&change.path), &lazy_url_for(&src), lazy_url_for(&change.path));
                                    lib.known.insert(change.path);
                                }
                                _ => { lib.known.insert(change.path); }
                            }
                        }
                    }
                    Err(401) => {
                        lib.blocked = true;
                        lib.problem = Some(Problem::SignedOut);
                        if let Some(w) = web_sys::window() { let _ = w.location().replace("/login"); }
                    }
                    Err(400 | 403 | 413 | 422) => {
                        lib.blocked = true;
                        lib.problem = Some(Problem::Rejected);
                    }
                    // Something wrote to the library during the save: the same one goes again.
                    Err(409) => lib.retry_at = super::now_ms() + 1000.,
                    Err(_) => {
                        lib.retry_at = super::now_ms() + 3000.;
                        lib.problem = Some(Problem::Offline);
                    }
                }
            });
        });
    }
}

/// The files in a folder.
fn under<'a>(stamps: &'a Stamps, dir: &str) -> impl Iterator<Item = (&'a String, &'a String)> + use<'a> {
    let dir = format!("{dir}/");
    stamps.range(dir.clone()..).take_while(move |(p, _)| p.starts_with(&dir))
}

fn collect(lib: &Library) -> Vec<Change> {
    fn under(dir: &Path, all: &mut BTreeSet<PathBuf>) {
        for entry in vfs::read_dir(dir).into_iter().flatten().flatten() {
            let p = entry.path();
            let is_dir = p.fs_is_dir();
            if all.insert(p.clone()) && is_dir { under(&p, all); }
        }
        for p in vfs::lazy_under(dir) { all.insert(p); }
    }
    let mut files: BTreeSet<_> = vfs::take_journal().into_iter()
        .filter(|p| p.strip_prefix(&lib.root).ok().and_then(Path::to_str).is_some_and(visible)).collect();
    for dir in files.iter().filter(|p| p.fs_is_dir()).cloned().collect::<Vec<_>>() { under(&dir, &mut files); }
    files.into_iter().filter_map(|p| {
        let path = p.strip_prefix(&lib.root).ok()?.to_str()?;
        if !visible(path) { return None }
        let value = if p.fs_is_dir() { Contents::Directory }
            else if let Ok(bytes) = vfs::read(&p) { Contents::File(STANDARD.encode(bytes)) }
            else if let Some(url) = vfs::lazy_url(&p) {
                let src = lazy_rel_from(&url)?;
                if src == path { return None }
                Contents::Copy(src)
            }
            else if lib.known.contains(path) { Contents::Delete }
            else { return None };
        Some(Change { path: path.to_string(), value })
    }).collect()
}

async fn submit(body: &str) -> Result<Saved, u16> { serde_json::from_str(&post(SNAPSHOT, body).await?).map_err(|_| 0) }

async fn post(url: &str, body: &str) -> Result<String, u16> {
    let window = web_sys::window().ok_or(0u16)?;
    let options = web_sys::RequestInit::new();
    options.set_method("POST");
    options.set_body(&JsValue::from_str(body));
    let request = web_sys::Request::new_with_str_and_init(url, &options).map_err(|_| 0u16)?;
    request.headers().set("Content-Type", "application/json").map_err(|_| 0u16)?;
    request.headers().set(WRITE_HEADER, "1").map_err(|_| 0u16)?;
    let reply: web_sys::Response = JsFuture::from(window.fetch_with_request(&request)).await.map_err(|_| 0u16)?.dyn_into().map_err(|_| 0u16)?;
    if !reply.ok() { return Err(reply.status()) }
    JsFuture::from(reply.text().map_err(|_| 0u16)?).await.map_err(|_| 0u16)?.as_string().ok_or(0u16)
}
