mod library;
mod qingyu;

use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{ConnectInfo, DefaultBodyLimit, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}};
use fdl_core::web_library::{FILE, QINGYU, QingYuCommand as Command, SNAPSHOT, Save, WRITE_HEADER};
use library::{Error, Library};
use qingyu::QingYu;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    env, fs,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tower_http::services::ServeDir;

const SESSION_COOKIE: &str = "quiet_session";
const SESSION_MAX_AGE: u64 = 30 * 24 * 60 * 60;

/// The password docker-compose.yml used to fall back to: published, so no protection.
const PUBLISHED_PASSWORD: &str = "change-me-to-a-strong-password";
/// Wrong passwords an address may send in a minute before it has to wait the minute out.
const ATTEMPTS: u32 = 10;
const ATTEMPT_WINDOW: Duration = Duration::from_secs(60);

struct Auth {
    basic: [u8; 32],
    password: [u8; 32],
    file: PathBuf,
    sessions: Mutex<Sessions>,
    attempts: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

/// The browsers signed in, one session each, so signing out ends that one. Only hashes are written down.
#[derive(Default, Serialize, Deserialize)]
struct Sessions {
    /// Tells the password they were opened with: changing it signs everyone out.
    password: String,
    expires: BTreeMap<String, u64>,
}

impl Auth {
    fn new(password: &str, state_dir: &Path) -> Result<Self> {
        ensure!(password.chars().count() >= 12, "QUIET_WEB_PASSWORD must have at least 12 characters");
        ensure!(password != PUBLISHED_PASSWORD, "QUIET_WEB_PASSWORD is still the example from docker-compose.yml: choose your own");
        let salt = load_or_create_salt(state_dir)?;
        let mut mac = Sha256::new();
        mac.update(b"quiet-web-session-v2:");
        mac.update(password.as_bytes());
        mac.update(b":");
        mac.update(&salt);
        let opened_with = URL_SAFE_NO_PAD.encode(mac.finalize());
        let file = state_dir.join("sessions.json");
        let sessions = library::read_json::<Sessions>(&file).ok().flatten().filter(|s| s.password == opened_with)
            .unwrap_or(Sessions { password: opened_with, expires: BTreeMap::new() });
        Ok(Self {
            basic: Sha256::digest(format!("quiet:{password}")).into(),
            password: Sha256::digest(password.as_bytes()).into(),
            file, sessions: Mutex::new(sessions), attempts: Mutex::default(),
        })
    }

    fn check_password(&self, candidate: &str) -> bool {
        let digest = Sha256::digest(candidate.as_bytes());
        bool::from(digest.as_slice().ct_eq(&self.password))
    }

    fn sign_in(&self) -> Result<String> {
        let token = URL_SAFE_NO_PAD.encode(random()?);
        let mut sessions = self.sessions.lock().unwrap();
        let now = unix_now();
        sessions.expires.retain(|_, until| *until > now);
        sessions.expires.insert(session_hash(&token), now + SESSION_MAX_AGE);
        self.keep(&sessions)?;
        Ok(token)
    }

    fn sign_out(&self, headers: &HeaderMap) -> Result<()> {
        let mut sessions = self.sessions.lock().unwrap();
        let mut ended = false;
        for token in session_cookies(headers) { ended |= sessions.expires.remove(&session_hash(token)).is_some(); }
        if ended { self.keep(&sessions)?; }
        Ok(())
    }

    fn keep(&self, sessions: &Sessions) -> Result<()> { library::atomic(&self.file, |out| Ok(serde_json::to_writer(out, sessions)?)) }

    fn check_session(&self, headers: &HeaderMap) -> bool {
        let sessions = self.sessions.lock().unwrap();
        session_cookies(headers).any(|token| sessions.expires.get(&session_hash(token)).is_some_and(|until| *until > unix_now()))
    }

    fn check_basic(&self, headers: &HeaderMap) -> bool {
        basic_credentials(headers).is_some_and(|value| bool::from(Sha256::digest(value).as_slice().ct_eq(&self.basic)))
    }

    /// Count a password about to be checked. Too many from there lately: the seconds left to wait.
    fn attempt(&self, from: IpAddr, now: Instant) -> Result<(), u64> {
        let mut attempts = self.attempts.lock().unwrap();
        attempts.retain(|_, (_, since)| now.duration_since(*since) < ATTEMPT_WINDOW);
        let (count, since) = attempts.entry(network(from)).or_insert((0, now));
        if *count >= ATTEMPTS { return Err((ATTEMPT_WINDOW - now.duration_since(*since)).as_secs().max(1)) }
        *count += 1;
        Ok(())
    }

    fn succeeded(&self, from: IpAddr) { self.attempts.lock().unwrap().remove(&network(from)); }
}

/// An IPv6 host picks its own addresses within its /64, so that counts as one.
fn network(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) >> 64 << 64).into()),
        v4 => v4,
    }
}

fn session_cookies(headers: &HeaderMap) -> impl Iterator<Item = &str> {
    headers.get_all(header::COOKIE).iter().filter_map(|h| h.to_str().ok()).flat_map(|h| h.split(';'))
        .filter_map(|part| part.trim().split_once('=')).filter(|(name, _)| *name == SESSION_COOKIE).map(|(_, value)| value)
}

fn session_hash(token: &str) -> String { format!("{:x}", Sha256::digest(token)) }

fn basic_credentials(headers: &HeaderMap) -> Option<Vec<u8>> {
    let (scheme, value) = headers.get(header::AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    scheme.eq_ignore_ascii_case("basic").then(|| STANDARD.decode(value).ok())?
}

fn unix_now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() }

fn random() -> Result<[u8; 32]> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no random numbers from the system: {e}"))?;
    Ok(bytes)
}

fn load_or_create_salt(state_dir: &Path) -> Result<Vec<u8>> {
    let path = state_dir.join("session-salt");
    if let Ok(bytes) = fs::read(&path) && bytes.len() >= 32 { return Ok(bytes) }
    let salt = random()?;
    library::atomic(&path, |out| { use std::io::Write; out.write_all(&salt)?; Ok(()) })?;
    Ok(salt.to_vec())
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
    let addr: SocketAddr = env::var("QUIET_WEB_LISTEN").unwrap_or_else(|_| "127.0.0.1:8787".into()).parse()?;
    let library = Library::open(&directory)?;
    let root = library.root().to_path_buf();
    let assets = assets.canonicalize()?;
    ensure!(!root.starts_with(&assets) && !assets.starts_with(&root), "the notes directory and Web assets must be separate");
    let auth = Auth::new(&password, library.state_dir())?;
    let qingyu = QingYu::open(library.state_dir());
    let shared = Arc::new(Host { library: Mutex::new(library), qingyu: Mutex::new(qingyu), saved: AtomicBool::new(false), auth });
    let app = router(shared.clone(), assets);
    let socket = tokio::net::TcpListener::bind(addr).await?;
    tokio::spawn(sync_periodically(shared.clone()));
    eprintln!("QingYu Web listening at http://{}", socket.local_addr()?);
    let app = app.into_make_service_with_connect_info::<SocketAddr>();
    // Docker kills what hasn't stopped after ten seconds. Requests under way get a few, then so does a sync.
    let (stopping, stopped) = tokio::sync::oneshot::channel();
    let server = axum::serve(socket, app).with_graceful_shutdown(async move { stop_signal().await; let _ = stopping.send(()); });
    tokio::select! {
        result = server => result?,
        _ = async { let _ = stopped.await; tokio::time::sleep(Duration::from_secs(4)).await } => {}
    }
    let idle = tokio::task::spawn_blocking(move || drop(shared.library.lock()));
    let _ = tokio::time::timeout(Duration::from_secs(4), idle).await;
    // A sync still on the network would hold the runtime open; its next run picks up from the last checkpoint.
    std::process::exit(0)
}

/// Everything about the library is behind the password. The program itself isn't: /login downloads it while the password is typed.
fn router(shared: Shared, assets: PathBuf) -> Router {
    let api = Router::new()
        .route(SNAPSHOT, get(snapshot).post(save))
        .route(FILE, get(read_file))
        .route(QINGYU, get(qingyu_status).post(qingyu_command).layer(DefaultBodyLimit::max(16 * 1024)))
        .layer(DefaultBodyLimit::max(256 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(shared.clone(), authorize));
    let page = Router::new()
        .fallback_service(web_assets(assets))
        .layer(middleware::from_fn_with_state(shared.clone(), authorize_page));
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/login", get(login_page))
        .route("/api/auth/login", post(login).layer(DefaultBodyLimit::max(4 * 1024)))
        .route("/api/auth/logout", post(logout))
        .merge(api)
        .merge(page)
        .layer(middleware::from_fn(security_headers))
        .with_state(shared)
}

/// The built page, sent as the `.br` or `.gz` web/build.sh left beside each file: Brotli where the browser takes both.
fn web_assets(directory: PathBuf) -> ServeDir { ServeDir::new(directory).precompressed_br().precompressed_gzip() }

/// `docker stop` sends SIGTERM, which the container's first process ignores unless it asks for it.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn security_headers(request: Request, next: Next) -> Response {
    let path = request.uri().path().to_string();
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    if !headers.contains_key(header::CACHE_CONTROL) {
        let cache = if is_program_file(&path) {
            "private, no-cache"
        } else {
            "no-store"
        };
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    }
    response
}

/// The built program (web/build.sh): the same for everyone, so cached, and sent without signing in.
fn is_program_file(path: &str) -> bool {
    if path.starts_with("/api/") || path == "/" || path == "/login" || path.ends_with(".html") { return false }
    matches!(
        path.rsplit('.').next(),
        Some("wasm" | "js" | "bin" | "ttf" | "woff2" | "css" | "svg" | "png" | "webp" | "ico")
    )
}

/// The page asks for the password, its program files don't.
async fn authorize_page(state: State<Shared>, from: ConnectInfo<SocketAddr>, request: Request, next: Next) -> Response {
    if is_program_file(request.uri().path()) { return next.run(request).await }
    authorize(state, from, request, next).await
}

async fn authorize(State(shared): State<Shared>, ConnectInfo(from): ConnectInfo<SocketAddr>, request: Request, next: Next) -> Response {
    if shared.auth.check_session(request.headers()) { return next.run(request).await }
    if basic_credentials(request.headers()).is_some() {
        if let Err(wait) = shared.auth.attempt(from.ip(), Instant::now()) { return too_many(wait) }
        if shared.auth.check_basic(request.headers()) {
            shared.auth.succeeded(from.ip());
            return next.run(request).await;
        }
    }
    if request.uri().path().starts_with("/api/") {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    Redirect::to("/login").into_response()
}

fn too_many(wait: u64) -> Response { (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, wait.to_string())], "too many attempts").into_response() }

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
    if shared.auth.check_session(&headers) { return Redirect::to("/").into_response() }
    Html(LOGIN_HTML).into_response()
}

async fn login(State(shared): State<Shared>, ConnectInfo(from): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(body): Json<LoginBody>) -> Response {
    if let Err(wait) = shared.auth.attempt(from.ip(), Instant::now()) { return too_many(wait) }
    if !shared.auth.check_password(&body.password) {
        tokio::time::sleep(Duration::from_millis(300)).await;
        return (StatusCode::UNAUTHORIZED, "Invalid password").into_response();
    }
    shared.auth.succeeded(from.ip());
    let token = match shared.auth.sign_in() {
        Ok(token) => token,
        Err(error) => { eprintln!("QingYu session: {error:#}"); return StatusCode::INTERNAL_SERVER_ERROR.into_response() }
    };
    let cookie = session_cookie(&token, SESSION_MAX_AGE, is_https(&headers));
    let mut response = StatusCode::OK.into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, val);
    }
    response
}

async fn logout(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    if let Err(error) = shared.auth.sign_out(&headers) { eprintln!("QingYu session: {error:#}"); }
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
<link rel="icon" type="image/png" href="/favicon.png">
<link rel="icon" href="/favicon.ico">
<link rel="apple-touch-icon" href="/apple-touch-icon.png">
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
  button { width: 100%; height: 38px; margin-top: 14px; border: 0; border-radius: 8px; background: var(--accent); color: var(--accent-fg); font: inherit; font-weight: 500; line-height: 1; cursor: pointer; }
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
<script type="module">
  const zh = (navigator.language || "").toLowerCase().startsWith("zh");
  if (zh) {
    document.title = "轻羽 · 登录";
    document.getElementById("title").textContent = "轻羽";
    document.getElementById("desc").textContent = "输入服务器访问密码以打开笔记库。";
    document.getElementById("lbl").textContent = "访问密码";
    document.getElementById("btn").textContent = "登录";
  }
  // The program, downloaded while the password is typed. web/index.html takes it over from here.
  window.quietProgram = fetch("/quiet_md_bg.wasm");
  window.quietProgram.catch(() => {});
  // The library's page takes this one's place without a navigation, which would cancel the download. Leaving it to the
  // HTTP cache isn't enough either: a private window's keeps nothing this large, so the program would come twice.
  async function enter() {
    const page = await fetch("/").catch(() => null);
    if (!page?.ok || page.redirected) return location.replace("/");
    const html = await page.text();
    history.replaceState(null, "", "/");
    document.open();
    document.write(html);
    document.close();
  }
  const f = document.getElementById("f"), pw = document.getElementById("pw"), btn = document.getElementById("btn"), err = document.getElementById("err");
  f.addEventListener("submit", async (e) => {
    e.preventDefault();
    err.textContent = "";
    btn.disabled = true;
    try {
      const r = await fetch("/api/auth/login", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ password: pw.value }) });
      if (r.ok) return await enter();
      const wait = r.headers.get("Retry-After");
      if (r.status === 429) err.textContent = zh ? `尝试次数过多，请 ${wait} 秒后再试。` : `Too many attempts. Try again in ${wait} seconds.`;
      else if (r.status === 401) err.textContent = zh ? "密码错误，请重试。" : "Incorrect password.";
      else err.textContent = zh ? "服务器出错，请稍后再试。" : "The server had a problem. Try again later.";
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
    let body = Save { id: "7d8b859a-e603-46df-a139-180124781409".into(), revision, base: None, client: String::new(), changes: vec![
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

#[cfg(test)]
async fn fetch(addr: SocketAddr, path: &str, headers: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream.write_all(format!("GET /{path} HTTP/1.1\r\nHost: test\r\n{headers}Connection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    reply
}

#[tokio::test]
async fn signed_out_browsers_get_the_program_and_nothing_of_the_library() {
    let (assets, notes) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::create_dir(assets.path().join("fonts")).unwrap();
    for name in ["index.html", "qingyu.html", "quiet_md.js", "quiet_md_bg.wasm", "fonts/Inter-Regular.ttf"] { std::fs::write(assets.path().join(name), "built").unwrap(); }
    std::fs::write(notes.path().join("app.js"), "secret").unwrap();
    let library = Library::open(notes.path()).unwrap();
    let auth = Auth::new("test-password-123", library.state_dir()).unwrap();
    let token = auth.sign_in().unwrap();
    let qingyu = QingYu::open(library.state_dir());
    let shared = Arc::new(Host { library: Mutex::new(library), qingyu: Mutex::new(qingyu), saved: AtomicBool::new(false), auth });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let app = router(shared, assets.path().into()).into_make_service_with_connect_info::<SocketAddr>();
    let server = tokio::spawn(async move { axum::serve(socket, app).await });
    let status = |reply: &str| reply.split(' ').nth(1).unwrap().to_string();
    for path in ["quiet_md.js", "quiet_md_bg.wasm", "fonts/Inter-Regular.ttf", "login"] {
        assert_eq!(status(&fetch(addr, path, "").await), "200", "{path}");
    }
    for path in ["", "index.html", "qingyu.html", "?x=a.js"] {
        let reply = fetch(addr, path, "").await;
        assert!(status(&reply) == "303" && reply.contains("location: /login"), "{path}: {reply}");
    }
    let (snapshot, file, qingyu) = (&SNAPSHOT[1..], format!("{}?path=app.js", &FILE[1..]), &QINGYU[1..]);
    for path in [snapshot, &file, qingyu, "api/unknown.js"] {
        assert_eq!(status(&fetch(addr, path, "").await), "401", "{path}");
    }
    // Written another way, a library path is only a file the program doesn't have.
    for path in [file.replacen("api", "%61pi", 1), format!("/{file}"), "../app.js".into(), "%2e%2e/app.js".into()] {
        let reply = fetch(addr, &path, "").await;
        assert!(status(&reply) != "200" && !reply.contains("secret"), "{path}: {reply}");
    }
    let cookie = format!("Cookie: {SESSION_COOKIE}={token}\r\n");
    for path in ["", snapshot, &file] { assert_eq!(status(&fetch(addr, path, &cookie).await), "200", "{path}"); }
    server.abort();
}

#[tokio::test]
async fn assets_go_out_as_brotli_then_gzip_then_plain() {
    let tmp = tempfile::tempdir().unwrap();
    for (name, body) in [("app.wasm", "plain"), ("app.wasm.gz", "gzipped"), ("app.wasm.br", "brotli"), ("old.wasm", "plain"), ("old.wasm.gz", "gzipped")] {
        std::fs::write(tmp.path().join(name), body).unwrap();
    }
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(socket, Router::new().fallback_service(web_assets(tmp.path().into()))).await });
    for (path, accept, encoding, body) in [
        ("app.wasm", "gzip, deflate, br, zstd", Some("br"), "brotli"),
        ("app.wasm", "gzip, deflate", Some("gzip"), "gzipped"), // plain HTTP on a LAN
        ("app.wasm", "identity", None, "plain"),
        ("old.wasm", "gzip, deflate, br, zstd", Some("gzip"), "gzipped"),
    ] {
        let reply = fetch(addr, path, &format!("Accept-Encoding: {accept}\r\n")).await;
        let (head, sent) = reply.split_once("\r\n\r\n").unwrap();
        let header = |name: &str| head.lines().find_map(|l| l.strip_prefix(name)).map(str::trim);
        assert_eq!((header("content-encoding:"), header("content-type:"), sent), (encoding, Some("application/wasm"), body), "{path}, {accept}");
    }
    server.abort();
}

#[test]
fn auth_accepts_session_cookie_and_basic_header() {
    let tmp = tempfile::tempdir().unwrap();
    let auth = Auth::new("secret-pass-1234", tmp.path()).unwrap();
    assert!(auth.check_password("secret-pass-1234"));
    assert!(!auth.check_password("wrong-pass-1234"));
    let token = auth.sign_in().unwrap();
    let mut cookie_headers = HeaderMap::new();
    cookie_headers.insert(header::COOKIE, format!("foo=bar; {SESSION_COOKIE}={token}").parse().unwrap());
    assert!(auth.check_session(&cookie_headers));
    let mut basic_headers = HeaderMap::new();
    basic_headers.insert(header::AUTHORIZATION, format!("Basic {}", STANDARD.encode("quiet:secret-pass-1234")).parse().unwrap());
    assert!(auth.check_basic(&basic_headers));
    assert!(!auth.check_session(&HeaderMap::new()) && !auth.check_basic(&HeaderMap::new()));
    // Reopening with the same password and state dir keeps the browser signed in.
    let reopened = Auth::new("secret-pass-1234", tmp.path()).unwrap();
    assert!(reopened.check_session(&cookie_headers));
    // Another password, or signing out, ends the session on the server too.
    assert!(!Auth::new("another-pass-1234", tmp.path()).unwrap().check_session(&cookie_headers));
    let other = reopened.sign_in().unwrap();
    reopened.sign_out(&cookie_headers).unwrap();
    assert!(!reopened.check_session(&cookie_headers));
    let mut other_headers = HeaderMap::new();
    other_headers.insert(header::COOKIE, format!("{SESSION_COOKIE}={other}").parse().unwrap());
    assert!(reopened.check_session(&other_headers));
}

#[test]
fn the_published_password_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(Auth::new(PUBLISHED_PASSWORD, tmp.path()).is_err());
    assert!(Auth::new("too-short", tmp.path()).is_err());
}

#[test]
fn wrong_passwords_run_out_for_a_minute() {
    let tmp = tempfile::tempdir().unwrap();
    let auth = Auth::new("secret-pass-1234", tmp.path()).unwrap();
    let (here, there): (IpAddr, IpAddr) = ("192.0.2.1".parse().unwrap(), "192.0.2.2".parse().unwrap());
    let now = Instant::now();
    for _ in 0..ATTEMPTS { assert!(auth.attempt(here, now).is_ok()); }
    assert_eq!(auth.attempt(here, now + Duration::from_secs(20)), Err(40));
    assert!(auth.attempt(there, now).is_ok());
    assert!(auth.attempt(here, now + ATTEMPT_WINDOW).is_ok());
}
