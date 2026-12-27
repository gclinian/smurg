//! Plain HTTP request and response values, shared by both shells, and small parsing helpers.

use serde::Serialize;
use smurg_proto::ErrorCode;
use smurg_proto::ids::WorkspaceId;
use smurg_proto::relay::HttpError;

/// The largest request body the router reads.
pub const MAX_BODY_BYTES: usize = 64 * 1024;

/// An HTTP request as the shell received it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Request {
    /// `GET`, `POST`, … (uppercase).
    pub method: String,
    /// The path without the query (`/api/identity`).
    pub path: String,
    /// The raw query without `?` (empty when none).
    pub query: String,
    /// The headers; names in lowercase.
    pub headers: Vec<(String, String)>,
    /// The body (the shell may stop reading after [`MAX_BODY_BYTES`] + 1 bytes).
    pub body: Vec<u8>,
    /// The client's address as the shell knows it (`CF-Connecting-IP` on Cloudflare, the peer address
    /// in the dev relay); used only for rate limits and the device-login confirmation screen.
    pub client_ip: Option<String>,
}

impl Request {
    /// A request with a method and a target (`/path?query`).
    pub fn new(method: &str, target: &str) -> Self {
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p.to_string(), q.to_string()),
            None => (target.to_string(), String::new()),
        };
        Request {
            method: method.to_ascii_uppercase(),
            path,
            query,
            ..Request::default()
        }
    }

    /// Adds a header (builder style).
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_ascii_lowercase(), value.to_string()));
        self
    }

    /// Sets the body (builder style).
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    /// Sets a JSON body and its content type (builder style).
    pub fn json<T: Serialize>(self, value: &T) -> Self {
        let body = serde_json::to_vec(value).unwrap_or_default();
        self.header("content-type", "application/json").body(body)
    }

    /// The first header with this (lowercase) name.
    pub fn header_value(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The query parameters, percent-decoded.
    pub fn query_pairs(&self) -> Vec<(String, String)> {
        parse_urlencoded(&self.query)
    }

    /// The first query parameter with this name.
    pub fn query_param(&self, name: &str) -> Option<String> {
        self.query_pairs()
            .into_iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
    }
}

/// An HTTP response for the shell to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// The status code.
    pub status: u16,
    /// The headers (lowercase names). `set-cookie` may appear more than once.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Vec<u8>,
    /// Not sent: the workspaces in whose rooms somebody's access changed. The shell asks again what the
    /// sockets there may do ([`crate::plan::Gate::renew`]).
    pub rooms: Vec<WorkspaceId>,
}

impl Response {
    /// A JSON response.
    pub fn json<T: Serialize>(status: u16, value: &T) -> Self {
        match serde_json::to_vec(value) {
            Ok(body) => Response {
                status,
                headers: vec![
                    ("content-type".into(), "application/json".into()),
                    ("cache-control".into(), "no-store".into()),
                ],
                body,
                rooms: Vec::new(),
            },
            Err(_) => Response::error(500, ErrorCode::Internal, "cannot encode the response"),
        }
    }

    /// A JSON error ([`HttpError`]).
    pub fn error(status: u16, code: ErrorCode, message: &str) -> Self {
        let body = serde_json::to_vec(&HttpError {
            error: code,
            message: message.to_string(),
        })
        .unwrap_or_default();
        Response {
            status,
            headers: vec![
                ("content-type".into(), "application/json".into()),
                ("cache-control".into(), "no-store".into()),
            ],
            body,
            rooms: Vec::new(),
        }
    }

    /// An HTML page with a strict content security policy and no caching.
    pub fn html(status: u16, html: String) -> Self {
        Response {
            status,
            headers: vec![
                ("content-type".into(), "text/html; charset=utf-8".into()),
                ("cache-control".into(), "no-store".into()),
                (
                    "content-security-policy".into(),
                    "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"
                        .into(),
                ),
                ("x-content-type-options".into(), "nosniff".into()),
                ("referrer-policy".into(), "same-origin".into()),
                ("x-frame-options".into(), "DENY".into()),
            ],
            body: html.into_bytes(),
            rooms: Vec::new(),
        }
    }

    /// Lets the forms of an HTML page lead to another origin as well.
    pub fn with_form_target(mut self, origin: &str) -> Self {
        for (n, v) in &mut self.headers {
            if n == "content-security-policy" {
                *v = v.replace("form-action 'self'", &format!("form-action 'self' {origin}"));
            }
        }
        self
    }

    /// A redirect (`303 See Other` after a form post or a login, `302` to the identity provider).
    pub fn redirect(status: u16, location: &str) -> Self {
        Response {
            status,
            headers: vec![
                ("location".into(), location.to_string()),
                ("cache-control".into(), "no-store".into()),
            ],
            body: Vec::new(),
            rooms: Vec::new(),
        }
    }

    /// Adds a header (builder style).
    pub fn with_header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_ascii_lowercase(), value.into()));
        self
    }

    /// The first header with this name.
    pub fn header_value(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The body as UTF-8 text (lossy).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-decodes `s` (`+` is a space, as in forms); invalid escapes stay as they are, invalid UTF-8
/// is replaced.
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < b.len() => match (hex_val(b[i + 1]), hex_val(b[i + 2])) {
                (Some(h), Some(l)) => {
                    out.push(h * 16 + l);
                    i += 3;
                }
                _ => {
                    out.push(b'%');
                    i += 1;
                }
            },
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Percent-encodes everything but the RFC 3986 unreserved characters.
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Parses `a=1&b=2` (a query or a form body), percent-decoding names and values. At most 64 pairs.
pub fn parse_urlencoded(s: &str) -> Vec<(String, String)> {
    s.split('&')
        .filter(|p| !p.is_empty())
        .take(64)
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(p), String::new()),
        })
        .collect()
}

/// Builds `a=1&b=2` with percent-encoding.
pub fn encode_urlencoded(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// The value of cookie `name` in a `Cookie` header; `None` when absent, malformed or given twice with
/// different values (an ambiguous cookie counts as none).
pub fn read_cookie(header: Option<&str>, name: &str) -> Option<String> {
    let header = header?;
    let mut found: Option<&str> = None;
    for part in header.split(';') {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        if k.trim() != name {
            continue;
        }
        let v = v.trim();
        if v.is_empty()
            || v.len() > 4096
            || !v
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return None;
        }
        match found {
            Some(f) if f != v => return None,
            _ => found = Some(v),
        }
    }
    found.map(str::to_string)
}

/// A `Set-Cookie` value: HttpOnly, SameSite=Lax, Path=/, Secure when `secure`.
pub fn set_cookie(name: &str, value: &str, max_age_secs: u64, secure: bool) -> String {
    let mut c = format!("{name}={value}; Path=/; Max-Age={max_age_secs}; HttpOnly; SameSite=Lax");
    if secure {
        c.push_str("; Secure");
    }
    c
}

/// Escapes text for HTML element content and attribute values.
pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urlencoding() {
        assert_eq!(percent_decode("a%20b+c%2"), "a b c%2");
        assert_eq!(percent_decode("%"), "%");
        assert_eq!(percent_decode("%4"), "%4");
        assert_eq!(percent_decode("%41"), "A");
        assert_eq!(percent_encode("a b/é"), "a%20b%2F%C3%A9");
        assert_eq!(
            parse_urlencoded("code=AB-CD&x&y=%2Fdevice%3Fcode%3D1"),
            vec![
                ("code".into(), "AB-CD".into()),
                ("x".into(), String::new()),
                ("y".into(), "/device?code=1".into())
            ]
        );
        let r = Request::new("get", "/p?machine=ab&token=t");
        assert_eq!(r.method, "GET");
        assert_eq!(r.query_param("token").as_deref(), Some("t"));
    }

    #[test]
    fn cookies() {
        assert_eq!(
            read_cookie(Some("a=1; s=tok.x-y"), "s").as_deref(),
            Some("tok.x-y")
        );
        assert_eq!(read_cookie(Some("s=a; s=b"), "s"), None);
        assert_eq!(read_cookie(Some("s=a; s=a"), "s").as_deref(), Some("a"));
        assert_eq!(read_cookie(Some("s=a<b"), "s"), None);
        assert_eq!(read_cookie(None, "s"), None);
        assert!(set_cookie("s", "v", 10, true).ends_with("; Secure"));
        assert_eq!(
            escape_html("<a href=\"x\">&'"),
            "&lt;a href=&quot;x&quot;&gt;&amp;&#39;"
        );
    }
}
