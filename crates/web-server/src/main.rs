mod library;
mod qingyu;

use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}};
use fdl_core::web_library::{FILE, QINGYU, QingYuCommand as Command, SNAPSHOT, Save, WRITE_HEADER};
use library::{Error, Library};
use qingyu::QingYu;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tower_http::services::ServeDir;

const SESSION_COOKIE: &str = "quiet_session";
const SESSION_MAX_AGE: u64 = 30 * 24 * 60 * 60;

struct Auth {
    basic: [u8; 32],
    password: [u8; 32],
    session: String,
}

impl Auth {
    fn new(password: &str, state_dir: &Path) -> Result<Self> {
        let salt = load_or_create_salt(state_dir)?;
        let basic: [u8; 32] = Sha256::digest(format!("quiet:{password}")).into();
        let pass_hash: [u8; 32] = Sha256::digest(password.as_bytes()).into();
        let mut mac = Sha256::new();
        mac.update(b"quiet-web-session-v1:");
        mac.update(password.as_bytes());
        mac.update(b":");
        mac.update(&salt);
        let session = URL_SAFE_NO_PAD.encode(mac.finalize());
        Ok(Self { basic, password: pass_hash, session })
    }

    fn check_password(&self, candidate: &str) -> bool {
        let digest = Sha256::digest(candidate.as_bytes());
        bool::from(digest.as_slice().ct_eq(&self.password))
    }

    fn check_request(&self, headers: &HeaderMap) -> bool {
        if let Some(cookie) = headers.get(header::COOKIE).and_then(|h| h.to_str().ok()) {
            for part in cookie.split(';') {
                if let Some((k, v)) = part.trim().split_once('=')
                    && k == SESSION_COOKIE
                    && bool::from(v.as_bytes().ct_eq(self.session.as_bytes()))
                {
                    return true;
                }
            }
        }
        let supplied = headers.get(header::AUTHORIZATION).and_then(|h| h.to_str().ok())
            .and_then(|h| h.split_once(' ')).filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
            .and_then(|(_, value)| STANDARD.decode(value).ok());
        supplied.is_some_and(|value| bool::from(Sha256::digest(value).as_slice().ct_eq(&self.basic)))
    }
}

fn load_or_create_salt(state_dir: &Path) -> Result<Vec<u8>> {
    let path = state_dir.join("session-salt");
    if let Ok(bytes) = fs::read(&path) && bytes.len() >= 32 { return Ok(bytes) }
    let mut salt = vec![0u8; 32];
    #[cfg(unix)]
    {
        use std::io::Read;
        if let Ok(mut f) = fs::File::open("/dev/urandom") && f.read_exact(&mut salt).is_ok() {
            let _ = library::atomic(&path, |out| { use std::io::Write; out.write_all(&salt)?; Ok(()) });
            return Ok(salt);
        }
    }
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let fallback = Sha256::digest(format!("{nanos}:{}:{}", std::process::id(), state_dir.display()));
    salt.copy_from_slice(&fallback);
    let _ = library::atomic(&path, |out| { use std::io::Write; out.write_all(&salt)?; Ok(()) });
    Ok(salt)
}

struct Host {
    library: Mutex<Library>,
    qingyu: Mutex<QingYu>,
    saved: AtomicBool,
    auth: Auth,
}

type Shared = Arc<Host>;

#[derive(Deserialize)]
struct FileQuery {
    path: String,
}

#[derive(Deserialize)]
struct LoginBody {
    password: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    let directory = PathBuf::from(env::var_os("QUIET_WEB_LIBRARY").context("set QUIET_WEB_LIBRARY to the server's notes directory")?);
    let assets = PathBuf::from(env::var_os("QUIET_WEB_ASSETS").context("set QUIET_WEB_ASSETS to the built self-hosted Web directory")?);
    ensure!(assets.join("index.html").is_file() && assets.join("quiet_md_bg.wasm").is_file(), "build the self-hosted Web assets first");
    let password = env::var("QUIET_WEB_PASSWORD").context("set QUIET_WEB_PASSWORD (at least 12 characters)")?;
    ensure!(password.chars().count() >= 12, "QUIET_WEB_PASSWORD must have at least 12 characters");
    let addr: SocketAddr = env::var("QUIET_WEB_LISTEN").unwrap_or_else(|_| "127.0.0.1:8787".into()).parse()?;
    let library = Library::open(&directory)?;
    let root = library.root().to_path_buf();
    let assets = assets.canonicalize()?;
    ensure!(!root.starts_with(&assets) && !assets.starts_with(&root), "the notes directory and Web assets must be separate");
    let auth = Auth::new(&password, library.state_dir())?;
    let qingyu = QingYu::open(library.state_dir());
    let shared = Arc::new(Host { library: Mutex::new(library), qingyu: Mutex::new(qingyu), saved: AtomicBool::new(false), auth });
    let protected = Router::new()
        .route(SNAPSHOT, get(snapshot).post(save))
        .route(FILE, get(read_file))
        .route(QINGYU, get(qingyu_status).post(qingyu_command).layer(DefaultBodyLimit::max(16 * 1024)))
        .fallback_service(ServeDir::new(assets).precompressed_gzip())
        .layer(DefaultBodyLimit::max(256 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(shared.clone(), authorize));
    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/login", get(login_page))
        .route("/api/auth/login", post(login).layer(DefaultBodyLimit::max(4 * 1024)))
        .route("/api/auth/logout", post(logout))
        .merge(protected)
        .layer(middleware::from_fn(security_headers))
        .with_state(shared.clone());
    let socket = tokio::net::TcpListener::bind(addr).await?;
    tokio::spawn(sync_periodically(shared));
    eprintln!("QingYu Web listening at http://{}", socket.local_addr()?);
    axum::serve(socket, app).await?;
    Ok(())
}

async fn security_headers(request: Request, next: Next) -> Response {
    let path = request.uri().path().to_string();
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    if !headers.contains_key(header::CACHE_CONTROL) {
        let cache = if is_cacheable_asset(&path) {
            "private, no-cache"
        } else {
            "no-store"
        };
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    }
    response
}

fn is_cacheable_asset(path: &str) -> bool {
    if path.starts_with("/api/") || path == "/" || path == "/login" || path.ends_with(".html") { return false }
    matches!(
        path.rsplit('.').next(),
        Some("wasm" | "js" | "bin" | "ttf" | "woff2" | "css" | "svg" | "png" | "webp" | "ico")
    )
}

async fn authorize(State(shared): State<Shared>, request: Request, next: Next) -> Response {
    if shared.auth.check_request(request.headers()) {
        return next.run(request).await;
    }
    if request.uri().path().starts_with("/api/") {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    Redirect::to("/login").into_response()
}

fn is_https(headers: &HeaderMap) -> bool {
    headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("https"))
}

fn session_cookie(value: &str, max_age: u64, secure: bool) -> String {
    if secure {
        format!("{SESSION_COOKIE}={value}; HttpOnly; SameSite=Lax; Path=/; Max-Age={max_age}; Secure")
    } else {
        format!("{SESSION_COOKIE}={value}; HttpOnly; SameSite=Lax; Path=/; Max-Age={max_age}")
    }
}

async fn login_page(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    if shared.auth.check_request(&headers) { return Redirect::to("/").into_response() }
    Html(LOGIN_HTML).into_response()
}

async fn login(State(shared): State<Shared>, headers: HeaderMap, Json(body): Json<LoginBody>) -> Response {
    if !shared.auth.check_password(&body.password) {
        tokio::time::sleep(Duration::from_millis(300)).await;
        return (StatusCode::UNAUTHORIZED, "Invalid password").into_response();
    }
    let cookie = session_cookie(&shared.auth.session, SESSION_MAX_AGE, is_https(&headers));
    let mut response = StatusCode::OK.into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, val);
    }
    response
}

async fn logout(headers: HeaderMap) -> Response {
    let cookie = session_cookie("", 0, is_https(&headers));
    let mut response = StatusCode::OK.into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, val);
    }
    response
}

const LOGIN_HTML: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>QingYu · Sign in</title>
<style>
  :root { color-scheme: light dark; --bg: #f4f5f4; --card: #fff; --fg: #181a19; --muted: #6b716e; --border: #e1e3e2; --accent: #181a19; --accent-fg: #fff; --err: #c9372c; }
  @media (prefers-color-scheme: dark) {
    :root { --bg: #141515; --card: #1c1e1d; --fg: #eceeed; --muted: #9aa09d; --border: #2c2f2d; --accent: #eceeed; --accent-fg: #141515; --err: #f87171; }
  }
  * { box-sizing: border-box; }
  html, body { margin: 0; height: 100%; font: 14px/1.5 -apple-system, BlinkMacSystemFont, "Segoe UI", Inter, sans-serif; background: var(--bg); color: var(--fg); display: grid; place-items: center; }
  main { width: min(360px, calc(100vw - 32px)); background: var(--card); border: 1px solid var(--border); border-radius: 12px; padding: 28px 24px; box-shadow: 0 8px 30px rgba(0,0,0,.06); }
  h1 { margin: 0 0 6px; font-size: 18px; font-weight: 600; }
  p { margin: 0 0 20px; color: var(--muted); font-size: 13px; }
  label { display: block; font-size: 13px; font-weight: 500; margin-bottom: 6px; }
  input { width: 100%; height: 38px; padding: 0 12px; border: 1px solid var(--border); border-radius: 8px; background: transparent; color: var(--fg); font: inherit; outline: none; }
  input:focus { border-color: var(--fg); }
  button { width: 100%; height: 38px; margin-top: 14px; border: 0; border-radius: 8px; background: var(--accent); color: var(--accent-fg); font: 500 14px/1 inherit; cursor: pointer; }
  button:disabled { opacity: .6; cursor: default; }
  #err { margin-top: 12px; min-height: 18px; font-size: 13px; color: var(--err); }
</style>
</head>
<body>
<main>
  <h1 id="title">QingYu</h1>
  <p id="desc">Enter your server password to open this library.</p>
  <form id="f">
    <label for="pw" id="lbl">Password</label>
    <input id="pw" type="password" autocomplete="current-password" required autofocus>
    <button id="btn" type="submit">Sign in</button>
    <div id="err" role="alert"></div>
  </form>
</main>
<script>
  const zh = (navigator.language || "").toLowerCase().startsWith("zh");
  if (zh) {
    document.title = "轻羽 · 登录";
    document.getElementById("title").textContent = "轻羽笔记";
    document.getElementById("desc").textContent = "输入服务器访问密码以打开笔记库。";
    document.getElementById("lbl").textContent = "访问密码";
    document.getElementById("btn").textContent = "登录";
  }
  const f = document.getElementById("f"), pw = document.getElementById("pw"), btn = document.getElementById("btn"), err = document.getElementById("err");
  f.addEventListener("submit", async (e) => {
    e.preventDefault();
    err.textContent = "";
    btn.disabled = true;
    try {
      const r = await fetch("/api/auth/login", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ password: pw.value }) });
      if (r.ok) { location.replace("/"); return; }
      err.textContent = zh ? "密码错误，请重试。" : "Incorrect password.";
      pw.select();
    } catch {
      err.textContent = zh ? "无法连接到服务器。" : "Could not reach server.";
    } finally { btn.disabled = false; }
  });
</script>
</body>
</html>"#;

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "json" => "application/json",
        "md" | "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

async fn read_file(State(shared): State<Shared>, Query(query): Query<FileQuery>) -> Result<Response, Error> {
    let path = query.path;
    let mime = content_type(&path);
    let bytes = on_disk(shared, move |lib| lib.read_file(&path)).await?;
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(mime)),
            (header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox")),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        bytes,
    ).into_response())
}

async fn on_disk<T: Send + 'static>(shared: Shared, job: impl FnOnce(&mut Library) -> Result<T, Error> + Send + 'static) -> Result<T, Error> {
    tokio::task::spawn_blocking(move || {
        let mut library = shared.library.lock().map_err(|_| anyhow::anyhow!("library lock poisoned"))?;
        job(&mut library)
    }).await.map_err(anyhow::Error::from)?
}

async fn snapshot(State(shared): State<Shared>) -> Result<impl IntoResponse, Error> {
    Ok(Json(on_disk(shared, Library::snapshot).await?))
}

async fn save(State(shared): State<Shared>, headers: HeaderMap, Json(save): Json<Save>) -> Result<impl IntoResponse, Error> {
    // A cross-origin page cannot attach this header without a successful CORS preflight.
    if !headers.get(WRITE_HEADER).is_some_and(|value| value == "1") { return Err(Error::Forbidden) }
    let saved = on_disk(shared.clone(), move |lib| lib.save(save)).await?;
    shared.saved.store(true, Ordering::Relaxed);
    Ok(Json(saved))
}

async fn qingyu_status(State(shared): State<Shared>) -> Response {
    tokio::task::spawn_blocking(move || {
        let Ok(sync) = shared.qingyu.try_lock() else { return StatusCode::LOCKED.into_response() };
        let mut status = sync.status();
        drop(sync);
        status.revision = shared.library.try_lock().ok().and_then(|l| l.revision().ok());
        Json(status).into_response()
    }).await.unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn qingyu_command(State(shared): State<Shared>, headers: HeaderMap, Json(command): Json<Command>) -> Response {
    if !headers.get(WRITE_HEADER).is_some_and(|value| value == "1") { return StatusCode::FORBIDDEN.into_response() }
    tokio::task::spawn_blocking(move || {
        let Ok(mut sync) = shared.qingyu.try_lock() else { return StatusCode::LOCKED.into_response() };
        let result = match command {
            Command::Sync => match shared.library.lock() {
                Ok(mut library) => sync.sync(&mut library),
                Err(_) => Err("无法读取服务器笔记库。"),
            },
            other => sync.command(other),
        };
        match result {
            Ok(()) => Json(sync.status()).into_response(),
            Err(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        }
    }).await.unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn sync_periodically(shared: Shared) {
    let mut clock = tokio::time::interval(Duration::from_millis(500));
    loop {
        clock.tick().await;
        let shared = shared.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let Ok(mut sync) = shared.qingyu.try_lock() else { return };
            if shared.saved.swap(false, Ordering::Relaxed) { sync.saved(std::time::Instant::now()); }
            if sync.due() && let Ok(mut library) = shared.library.try_lock() { let _ = sync.sync(&mut library); }
        }).await;
    }
}

#[tokio::test]
async fn web_save_signals_sync_without_waiting_for_the_account_lock() {
    use fdl_core::web_library::{Change, Contents};
    let tmp = tempfile::tempdir().unwrap();
    let library = Library::open(tmp.path()).unwrap();
    let revision = library.revision().unwrap();
    let auth = Auth::new("test-password-123", library.state_dir()).unwrap();
    let qingyu = QingYu::open(library.state_dir());
    let shared = Arc::new(Host { library: Mutex::new(library), qingyu: Mutex::new(qingyu), saved: AtomicBool::new(false), auth });
    let mut headers = HeaderMap::new();
    headers.insert(WRITE_HEADER, "1".parse().unwrap());
    let body = Save { id: "7d8b859a-e603-46df-a139-180124781409".into(), revision, changes: vec![
        Change { path: "test.md".into(), value: Contents::File(STANDARD.encode("test")) },
    ] };
    let (locked, ready) = std::sync::mpsc::channel();
    let (release, waiting) = std::sync::mpsc::channel();
    let host = shared.clone();
    let worker = std::thread::spawn(move || {
        let _guard = host.qingyu.lock().unwrap();
        locked.send(()).unwrap();
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
    });
    ready.recv().unwrap();
    assert!(save(State(shared.clone()), headers, Json(body)).await.is_ok());
    assert!(shared.saved.load(Ordering::Relaxed));
    release.send(()).unwrap();
    worker.join().unwrap();
}

#[test]
fn auth_accepts_session_cookie_and_basic_header() {
    let tmp = tempfile::tempdir().unwrap();
    let auth = Auth::new("secret-pass-1234", tmp.path()).unwrap();
    assert!(auth.check_password("secret-pass-1234"));
    assert!(!auth.check_password("wrong-pass-1234"));
    let mut cookie_headers = HeaderMap::new();
    cookie_headers.insert(header::COOKIE, format!("foo=bar; {SESSION_COOKIE}={}", auth.session).parse().unwrap());
    assert!(auth.check_request(&cookie_headers));
    let mut basic_headers = HeaderMap::new();
    basic_headers.insert(header::AUTHORIZATION, format!("Basic {}", STANDARD.encode("quiet:secret-pass-1234")).parse().unwrap());
    assert!(auth.check_request(&basic_headers));
    assert!(!auth.check_request(&HeaderMap::new()));
    // Reopening with the same password and state dir preserves the session token.
    let reopened = Auth::new("secret-pass-1234", tmp.path()).unwrap();
    assert_eq!(auth.session, reopened.session);
}
