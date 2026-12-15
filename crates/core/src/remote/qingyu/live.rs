//! 轻羽云实时同步唤醒通道（`GET /api/client/v1/sync/live`）：
//! 仅接收同账号其他设备推送的轻量「有更新」信号，不中转文件内容。

#[cfg(not(target_os = "ios"))]
use crate::remote::proxy;
use serde::Deserialize;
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
                Some(p) => crate::remote::cloud::live::tunnel(p, addr).map_err(offline),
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
