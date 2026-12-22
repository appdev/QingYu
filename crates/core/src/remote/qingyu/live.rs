//! 轻羽云实时同步唤醒通道（`GET /api/client/v1/sync/live`）：
//! 仅接收同账号其他设备推送的轻量「有更新」信号，不中转文件内容。

#[cfg(not(target_os = "ios"))]
use crate::remote::proxy;
use serde::Deserialize;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket, client::IntoClientRequest};

/// 每次 [`Feed::read`] 等待消息的超时，便于线程及时响应停止/退后台信号。
pub const TICK: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct SyncEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub seq: u64,
}

#[derive(Debug)]
pub enum LiveError {
    Auth,
    Offline(String),
}

pub struct Feed {
    ws: WebSocket<MaybeTlsStream<TcpStream>>,
}

fn offline(e: impl std::fmt::Display) -> LiveError {
    LiveError::Offline(e.to_string())
}

pub fn connect(origin: &str, token: &str, device_id: &str) -> Result<Feed, LiveError> {
    let origin = origin.trim_end_matches('/');
    let (scheme, rest) = origin
        .split_once("://")
        .ok_or_else(|| LiveError::Offline(format!("bad origin {origin}")))?;
    let tls = scheme == "https";
    let hostport = rest.split('/').next().unwrap_or(rest);
    let has_port = if let Some((_, after)) = hostport.split_once(']') {
        after.starts_with(':')
    } else {
        hostport.contains(':')
    };
    let addr = if has_port {
        hostport.to_owned()
    } else {
        format!("{hostport}:{}", if tls { 443 } else { 80 })
    };
    let url = format!("{}://{rest}/api/client/v1/sync/live", if tls { "wss" } else { "ws" });
    let mut req = url.as_str().into_client_request().map_err(offline)?;
    let headers = req.headers_mut();
    headers.insert("Authorization", format!("Bearer {token}").parse().map_err(offline)?);
    if !device_id.is_empty() {
        headers.insert("X-Device-Id", device_id.parse().map_err(offline)?);
    }
    let host = if let Some(rest_v6) = hostport.strip_prefix('[') {
        rest_v6.split(']').next().unwrap_or("")
    } else {
        hostport.split(':').next().unwrap_or(hostport)
    };
    let stream = if host.eq_ignore_ascii_case("localhost") || host == "::1" || host.starts_with("127.") {
        dial(&addr)?
    } else {
        through(&addr)?
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(20)));
    let (ws, _) = tungstenite::client_tls_with_config(req, stream, None, None).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r))
            if r.status().as_u16() == 401 => LiveError::Auth,
        tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r)) => {
            LiveError::Offline(format!("sync live: HTTP {}", r.status().as_u16()))
        }
        other => offline(other),
    })?;
    let sock = match ws.get_ref() {
        MaybeTlsStream::Plain(s) => s,
        MaybeTlsStream::Rustls(s) => s.get_ref(),
        _ => return Ok(Feed { ws }),
    };
    let _ = sock.set_read_timeout(Some(TICK));
    Ok(Feed { ws })
}

#[cfg(target_os = "ios")]
fn through(addr: &str) -> Result<TcpStream, LiveError> {
    dial(addr)
}

#[cfg(not(target_os = "ios"))]
fn through(addr: &str) -> Result<TcpStream, LiveError> {
    let attempt = |r: &proxy::Route| {
        let mut errs = Vec::new();
        for way in r.ways() {
            let res = match way.as_deref() {
                None => dial(addr),
                Some(p) => tunnel(p, addr),
            };
            match res {
                Ok(s) => return Ok(s),
                Err(LiveError::Offline(e)) => errs.push(format!("{}: {e}", way.as_deref().unwrap_or("direct"))),
                Err(e) => return Err(e),
            }
        }
        Err(LiveError::Offline(format!("{addr}: {}", errs.join("; "))))
    };
    attempt(&proxy::route()).or_else(|e| match proxy::refresh() {
        (r, true) => attempt(&r),
        _ => Err(e),
    })
}

fn dial(addr: &str) -> Result<TcpStream, LiveError> {
    let addrs: Vec<_> = addr.to_socket_addrs().map_err(offline)?.collect();
    if addrs.is_empty() {
        return Err(LiveError::Offline(format!("{addr}: no address")));
    }
    let mut last_err = None;
    for to in addrs {
        match TcpStream::connect_timeout(&to, Duration::from_secs(10)) {
            Ok(s) => return Ok(s),
            Err(e) => last_err = Some(e),
        }
    }
    Err(offline(last_err.unwrap()))
}

/// A connection to `addr` (`host:port`) through `proxy`: HTTP's `CONNECT`, SOCKS v5 or
/// v4a (the proxy resolving the name either way, as it may not resolve here).
#[cfg_attr(target_os = "ios", allow(dead_code))]
fn tunnel(proxy: &str, addr: &str) -> Result<TcpStream, LiveError> {
    let (scheme, rest) = proxy.split_once("://").ok_or_else(|| LiveError::Offline(format!("bad proxy {proxy}")))?;
    let rest = rest.split('/').next().unwrap_or(rest);
    let (auth, host) = match rest.rsplit_once('@') { Some((a, h)) => (Some(a), h), None => (None, rest) };
    let scheme = scheme.to_ascii_lowercase();
    let port = match scheme.as_str() { "http" => 80, "socks5" | "socks5h" | "socks" | "socks4" | "socks4a" => 1080, _ => return Err(LiveError::Offline(format!("{scheme} proxies aren't supported for the live feed"))) };
    let host = if host.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) { host.to_string() } else { format!("{host}:{port}") };
    let mut s = dial(&host)?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(20)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(20)));
    let (target, target_port) = addr.rsplit_once(':').and_then(|(h, p)| Some((h, p.parse::<u16>().ok()?))).ok_or_else(|| LiveError::Offline(format!("bad address {addr}")))?;
    let read = |s: &mut TcpStream, n: usize| -> Result<Vec<u8>, LiveError> { let mut b = vec![0u8; n]; s.read_exact(&mut b).map_err(|e| LiveError::Offline(format!("proxy: {e}")))?; Ok(b) };
    let write = |s: &mut TcpStream, b: &[u8]| s.write_all(b).map_err(offline);
    match scheme.as_str() {
        "http" => {
            let mut req = format!("CONNECT {addr} HTTP/1.1\r\nHost: {addr}\r\n");
            if let Some(a) = auth {
                use base64::Engine;
                req += &format!("Proxy-Authorization: Basic {}\r\n", base64::engine::general_purpose::STANDARD.encode(a));
            }
            req += "\r\n";
            write(&mut s, req.as_bytes())?;
            let mut head = vec![];
            let mut b = [0u8];
            while !head.ends_with(b"\r\n\r\n") {
                if head.len() > 8192 || s.read(&mut b).map_err(offline)? == 0 { return Err(LiveError::Offline("proxy closed the connection".into())) }
                head.push(b[0]);
            }
            let status = String::from_utf8_lossy(&head);
            let status = status.lines().next().unwrap_or("");
            if status.split_whitespace().nth(1) != Some("200") { return Err(LiveError::Offline(format!("proxy: {status}"))) }
        }
        "socks4" | "socks4a" => {
            let mut req = vec![4, 1];
            req.extend(target_port.to_be_bytes());
            req.extend([0, 0, 0, 1]);
            req.extend(auth.unwrap_or("").as_bytes());
            req.push(0);
            req.extend(target.as_bytes());
            req.push(0);
            write(&mut s, &req)?;
            let r = read(&mut s, 8)?;
            if r[1] != 0x5a { return Err(LiveError::Offline(format!("proxy: SOCKS4 refused ({:#x})", r[1]))) }
        }
        _ => {
            let creds = auth.map(|a| a.split_once(':').unwrap_or((a, "")));
            write(&mut s, if creds.is_some() { &[5, 2, 0, 2] } else { &[5, 1, 0] })?;
            let r = read(&mut s, 2)?;
            match (r[0], r[1]) {
                (5, 0) => {}
                (5, 2) if let Some((u, p)) = creds => {
                    if u.len() > 255 || p.len() > 255 { return Err(LiveError::Offline("proxy: SOCKS5 credentials too long".into())) }
                    let mut a = vec![1, u.len() as u8];
                    a.extend(u.as_bytes());
                    a.push(p.len() as u8);
                    a.extend(p.as_bytes());
                    write(&mut s, &a)?;
                    if read(&mut s, 2)?[1] != 0 { return Err(LiveError::Offline("proxy: SOCKS5 refused the user name and password".into())) }
                }
                _ => return Err(LiveError::Offline("proxy: SOCKS5 offered no way to connect".into())),
            }
            let name = target.trim_start_matches('[').trim_end_matches(']');
            if name.len() > 255 { return Err(LiveError::Offline("proxy: SOCKS5 target host too long".into())) }
            let mut req = vec![5, 1, 0, 3, name.len() as u8];
            req.extend(name.as_bytes());
            req.extend(target_port.to_be_bytes());
            write(&mut s, &req)?;
            let r = read(&mut s, 4)?;
            if r[1] != 0 { return Err(LiveError::Offline(format!("proxy: SOCKS5 refused ({})", r[1]))) }
            let left = match r[3] { 1 => 4, 4 => 16, 3 => read(&mut s, 1)?[0] as usize, _ => return Err(LiveError::Offline("proxy: bad SOCKS5 reply".into())) };
            read(&mut s, left + 2)?;
        }
    }
    Ok(s)
}

impl Feed {
    pub fn read(&mut self) -> Result<Option<SyncEvent>, LiveError> {
        match self.ws.read() {
            Ok(Message::Text(t)) => Ok(serde_json::from_str::<SyncEvent>(t.as_str()).ok().filter(|e| e.kind == "sync")),
            Ok(Message::Close(_)) => Err(LiveError::Offline("sync live closed".into())),
            Ok(_) => Ok(None),
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Ok(None),
            Err(e) => Err(offline(e)),
        }
    }

    pub fn ping(&mut self) -> Result<(), LiveError> {
        self.ws.send(Message::Ping(Vec::new().into())).map_err(offline)
    }

    pub fn close(mut self) {
        let _ = self.ws.close(None);
        let _ = self.ws.flush();
    }
}
