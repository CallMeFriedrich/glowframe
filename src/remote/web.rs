//! Phone control page in the local network (SPEC §6.6): a tiny HTTP/1.1
//! server on `std::net` with one page and a JSON API, guarded by a token.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use super::secret::same;
use super::{RemoteCommand, RemoteState, SharedState, read, style_index};
use crate::settings::model::LyricsStyle;

const PAGE: &str = include_str!("page.html");
/// Requests larger than this are refused (only small GET/POST expected).
const MAX_REQUEST: usize = 8 * 1024;

pub struct WebServer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WebServer {
    /// Listens on all interfaces at `port`; commands go to `send`.
    pub fn start(
        port: u16,
        token: String,
        state: SharedState,
        send: impl Fn(RemoteCommand) + Send + 'static,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("0.0.0.0", port))?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("remote-web".into())
            .spawn(move || {
                tracing::info!(port, "remote web server listening");
                while !flag.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if let Err(e) = serve(stream, &token, &state, &send) {
                                tracing::debug!(error = %e, "remote request failed");
                            }
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "remote accept failed");
                            std::thread::sleep(Duration::from_millis(500));
                        }
                    }
                }
                tracing::info!("remote web server stopped");
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for WebServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn serve(
    mut stream: TcpStream,
    token: &str,
    state: &SharedState,
    send: &impl Fn(RemoteCommand),
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > MAX_REQUEST {
            return write_response(&mut stream, &Response::status(413));
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let Some((method, target)) = request_line(&text) else {
        return write_response(&mut stream, &Response::status(400));
    };
    let (resp, cmd) = route(method, target, token, &read(state));
    if let Some(c) = cmd {
        send(c);
    }
    write_response(&mut stream, &resp)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
}

impl Response {
    fn status(status: u16) -> Self {
        Self {
            status,
            content_type: "text/plain; charset=utf-8",
            body: String::new(),
        }
    }
}

fn write_response(stream: &mut TcpStream, r: &Response) -> std::io::Result<()> {
    let reason = match r.status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        r.status,
        r.content_type,
        r.body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(r.body.as_bytes())?;
    stream.flush()
}

/// Method and target of the first request line.
pub fn request_line(text: &str) -> Option<(&str, &str)> {
    let line = text.lines().next()?;
    let mut parts = line.split(' ');
    let method = parts.next()?;
    let target = parts.next()?;
    parts
        .next()?
        .starts_with("HTTP/")
        .then_some((method, target))
}

/// Value of `key` in the query string (no percent-decoding needed: all
/// values are hex, digits or words).
fn query<'a>(target: &'a str, key: &str) -> Option<&'a str> {
    let q = target.split_once('?')?.1;
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then_some(v)
    })
}

/// Command from `c`/`v` of a POST to /api/cmd.
pub fn parse_command(c: &str, v: &str) -> Option<RemoteCommand> {
    let on = || match v {
        "on" | "1" | "true" => Some(true),
        "off" | "0" | "false" => Some(false),
        _ => None,
    };
    match c {
        "style" => {
            let d: u32 = v.parse().ok()?;
            LyricsStyle::from_digit(d).map(RemoteCommand::Style)
        }
        "show" if v == "toggle" => Some(RemoteCommand::ToggleShow),
        "show" => on().map(RemoteCommand::Show),
        "auto" => on().map(RemoteCommand::Auto),
        _ => None,
    }
}

pub fn state_json(s: &RemoteState) -> String {
    serde_json::json!({
        "style": style_index(s.style) + 1,
        "show": s.show,
        "auto": s.auto,
        "title": s.title,
        "artist": s.artist,
        "styles": s.style_names,
        "labels": {
            "show": s.label_show,
            "auto": s.label_auto,
            "style": s.label_style,
            "nothing": s.label_nothing,
        },
    })
    .to_string()
}

/// Request routing (pure, for tests): the response and an optional command.
pub fn route(
    method: &str,
    target: &str,
    token: &str,
    state: &RemoteState,
) -> (Response, Option<RemoteCommand>) {
    let path = target.split('?').next().unwrap_or("");
    let authorized = query(target, "t").is_some_and(|t| !token.is_empty() && same(t, token));
    if !authorized {
        return (Response::status(403), None);
    }
    let json = |body: String| Response {
        status: 200,
        content_type: "application/json; charset=utf-8",
        body,
    };
    match (method, path) {
        ("GET", "/") => (
            Response {
                status: 200,
                content_type: "text/html; charset=utf-8",
                body: PAGE.to_string(),
            },
            None,
        ),
        ("GET", "/api/state") => (json(state_json(state)), None),
        ("POST", "/api/cmd") => {
            let cmd = query(target, "c")
                .zip(query(target, "v"))
                .and_then(|(c, v)| parse_command(c, v));
            match cmd {
                Some(c) => (json(state_json(state)), Some(c)),
                None => (Response::status(400), None),
            }
        }
        (_, "/" | "/api/state" | "/api/cmd") => (Response::status(405), None),
        _ => (Response::status(404), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> RemoteState {
        RemoteState {
            style: LyricsStyle::Code,
            show: true,
            ..Default::default()
        }
    }

    #[test]
    fn token_is_required() {
        let (r, c) = route("GET", "/", "abc", &state());
        assert_eq!((r.status, c), (403, None));
        let (r, _) = route("GET", "/?t=abd", "abc", &state());
        assert_eq!(r.status, 403);
        // An empty token never authorizes.
        let (r, _) = route("GET", "/?t=", "", &state());
        assert_eq!(r.status, 403);
        let (r, _) = route("GET", "/?t=abc", "abc", &state());
        assert_eq!(r.status, 200);
        assert!(r.body.contains("<html"));
    }

    #[test]
    fn commands() {
        let (r, c) = route("POST", "/api/cmd?t=abc&c=style&v=3", "abc", &state());
        assert_eq!(r.status, 200);
        assert_eq!(c, Some(RemoteCommand::Style(LyricsStyle::Constellation)));
        let (_, c) = route("POST", "/api/cmd?t=abc&c=show&v=toggle", "abc", &state());
        assert_eq!(c, Some(RemoteCommand::ToggleShow));
        let (_, c) = route("POST", "/api/cmd?t=abc&c=auto&v=on", "abc", &state());
        assert_eq!(c, Some(RemoteCommand::Auto(true)));
        let (r, c) = route("POST", "/api/cmd?t=abc&c=style&v=10", "abc", &state());
        assert_eq!((r.status, c), (400, None));
        // Commands only by POST.
        let (r, c) = route("GET", "/api/cmd?t=abc&c=auto&v=on", "abc", &state());
        assert_eq!((r.status, c), (405, None));
    }

    #[test]
    fn state_reports_style_number() {
        let (r, _) = route("GET", "/api/state?t=abc", "abc", &state());
        let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(v["style"], 5);
        assert_eq!(v["show"], true);
    }

    #[test]
    fn request_line_parsing() {
        assert_eq!(
            request_line("GET /api/state?t=1 HTTP/1.1\r\nHost: x\r\n\r\n"),
            Some(("GET", "/api/state?t=1"))
        );
        assert_eq!(request_line("garbage"), None);
    }
}
