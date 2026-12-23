//! Minimal localhost HTTP webhook listener for Dynamic Island notifications.
//!
//! Strictly binds to `127.0.0.1:<port>` using `std::net::TcpListener` (zero extra crates).
//! Endpoints:
//! - `GET /health` -> `{"ok":true}`
//! - `POST /notify` -> JSON `{"title":"...","detail":"..."}` or plain-text body
//! - `GET /notify?title=...&detail=...`

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use serde_json::Value;

use crate::events::{AppEvent, EventSender};

const MAX_REQUEST_BYTES: usize = 8192;
const MAX_TITLE_CHARS: usize = 80;
const MAX_DETAIL_CHARS: usize = 160;
const GLYPH_WEBHOOK: char = '\u{EA8F}';

#[derive(Debug, PartialEq, Eq)]
pub enum WebhookReply {
    Health,
    Notify { glyph: char, title: String, detail: String },
    NotFound,
}

fn sanitize(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_query(query: &str) -> (Option<String>, Option<String>, Option<char>) {
    let mut title = None;
    let mut detail = None;
    let mut glyph = None;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            let val = percent_decode(v);
            match k {
                "title" => title = Some(val),
                "detail" | "message" | "body" => detail = Some(val),
                "glyph" => glyph = val.chars().next(),
                _ => {}
            }
        }
    }
    (title, detail, glyph)
}

/// Parses a raw HTTP/1.x request string into a webhook action.
pub fn parse_webhook_request(raw: &str) -> WebhookReply {
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .or_else(|| raw.split_once("\n\n"))
        .unwrap_or((raw, ""));
    let mut parts = head.lines().next().unwrap_or("").split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let target = parts.next().unwrap_or("");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    match (method.as_str(), path) {
        ("GET", "/health") => WebhookReply::Health,
        ("POST", "/notify") | ("GET", "/notify") => {
            let body = body.trim();
            let (mut title, mut detail, mut glyph) = (None, None, None);

            if !query.is_empty() {
                let (qt, qd, qg) = parse_query(query);
                title = qt;
                detail = qd;
                glyph = qg;
            }
            if !body.is_empty() {
                if let Ok(v) = serde_json::from_str::<Value>(body) {
                    if let Some(t) = v.get("title").and_then(Value::as_str) {
                        title = Some(t.to_string());
                    }
                    if let Some(d) = v
                        .get("detail")
                        .or_else(|| v.get("message"))
                        .or_else(|| v.get("body"))
                        .and_then(Value::as_str)
                    {
                        detail = Some(d.to_string());
                    }
                    if let Some(g) = v.get("glyph").and_then(Value::as_str) {
                        glyph = g.chars().next();
                    }
                } else if detail.is_none() {
                    detail = Some(body.to_string());
                }
            }

            let t = title
                .as_deref()
                .map(|s| sanitize(s, MAX_TITLE_CHARS))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Webhook".to_string());
            let d = detail
                .as_deref()
                .map(|s| sanitize(s, MAX_DETAIL_CHARS))
                .unwrap_or_default();
            WebhookReply::Notify { glyph: glyph.unwrap_or(GLYPH_WEBHOOK), title: t, detail: d }
        }
        _ => WebhookReply::NotFound,
    }
}

fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn handle_client(mut stream: TcpStream, tx: &EventSender) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut buf = vec![0u8; MAX_REQUEST_BYTES];
    let mut total = 0usize;
    // Read until headers + optional Content-Length body arrive (or timeout/cap).
    loop {
        match stream.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => {
                total += n;
                if total >= MAX_REQUEST_BYTES {
                    break;
                }
                let text = String::from_utf8_lossy(&buf[..total]);
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let expected = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok()).flatten()
                        })
                        .unwrap_or(0);
                    if body.len() >= expected {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
    let raw = String::from_utf8_lossy(&buf[..total]);
    match parse_webhook_request(&raw) {
        WebhookReply::Health => respond(&mut stream, "200 OK", r#"{"ok":true}"#),
        WebhookReply::Notify { glyph, title, detail } => {
            tx.send(AppEvent::Notify { glyph, title, detail });
            respond(&mut stream, "200 OK", r#"{"ok":true}"#);
        }
        WebhookReply::NotFound => respond(&mut stream, "404 Not Found", r#"{"error":"not found"}"#),
    }
}

/// Starts the localhost webhook HTTP listener on `127.0.0.1:<port>`.
pub fn start(port: u16, tx: EventSender) {
    if port == 0 {
        return;
    }
    let spawned = std::thread::Builder::new().name("kortex-webhook".into()).spawn(move || {
        let listener = match TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => l,
            Err(e) => {
                crate::log::debug(&format!("webhook bind 127.0.0.1:{port} failed: {e}"));
                return;
            }
        };
        for conn in listener.incoming().flatten() {
            handle_client(conn, &tx);
        }
    });
    if let Err(e) = spawned {
        crate::log::debug(&format!("webhook thread failed: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_post() {
        let raw = "POST /notify HTTP/1.1\r\nContent-Length: 42\r\n\r\n{\"title\":\"Build\",\"detail\":\"Cargo passed\"}";
        assert_eq!(
            parse_webhook_request(raw),
            WebhookReply::Notify { glyph: GLYPH_WEBHOOK, title: "Build".into(), detail: "Cargo passed".into() }
        );
    }

    #[test]
    fn parses_plain_text_post_and_sanitizes() {
        let raw = "POST /notify HTTP/1.1\r\n\r\nHello\nworld!";
        assert_eq!(
            parse_webhook_request(raw),
            WebhookReply::Notify { glyph: GLYPH_WEBHOOK, title: "Webhook".into(), detail: "Hello world!".into() }
        );
    }

    #[test]
    fn parses_get_query_and_health_and_404() {
        let raw = "GET /notify?title=CI+OK&detail=main%20green HTTP/1.1\r\n\r\n";
        assert_eq!(
            parse_webhook_request(raw),
            WebhookReply::Notify { glyph: GLYPH_WEBHOOK, title: "CI OK".into(), detail: "main green".into() }
        );
        assert_eq!(parse_webhook_request("GET /health HTTP/1.1\r\n\r\n"), WebhookReply::Health);
        assert_eq!(parse_webhook_request("GET /other HTTP/1.1\r\n\r\n"), WebhookReply::NotFound);
    }
}
