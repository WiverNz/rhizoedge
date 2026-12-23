//! The one HTTP request a Node makes: a picture PUT to the Hub's ingest
//! listener (PRD 200). Built here so every firmware family sends the same
//! bytes; the platform only moves them over its own TCP socket and streams the
//! body from the camera.
#[allow(unused_imports)]
use crate::prelude::*;

/// A parsed `http://host[:port]/path` address. HTTPS is not built yet; the
/// Hub only grants plain HTTP on a trusted bench.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Target {
    /// Host name or address.
    pub host: String,
    /// Port.
    pub port: u16,
    /// Path with leading slash.
    pub path: String,
}

/// Parses a grant URL. Anything but `http://` is refused.
pub fn parse_url(url: &str) -> Option<Target> {
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (authority, 80),
    };
    if host.is_empty()
        || path.bytes().any(|b| b <= b' ' || b == 0x7F)
        || host
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || b == b'.' || b == b'-'))
    {
        return None;
    }
    Some(Target {
        host: host.into(),
        port,
        path: path.into(),
    })
}

/// The request head of a picture upload. `token` and `sha256` come from the
/// grant and the frame; neither may contain a line break.
pub fn put_head(target: &Target, token: &str, bytes: u32, sha256: Option<&str>) -> Option<String> {
    let clean = |s: &str| s.bytes().all(|b| b.is_ascii_graphic());
    if !clean(token) || !sha256.is_none_or(clean) {
        return None;
    }
    let mut head = format!(
        "PUT {} HTTP/1.1\r\nHost: {}:{}\r\nAuthorization: Bearer {}\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n",
        target.path, target.host, target.port, token, bytes
    );
    if let Some(h) = sha256 {
        head.push_str(&format!("X-Rhizo-Sha256: {h}\r\n"));
    }
    head.push_str("\r\n");
    Some(head)
}

/// The status code of a response's first line, once it has arrived.
pub fn status(response: &[u8]) -> Option<u16> {
    let line_end = response.windows(2).position(|w| w == b"\r\n")?;
    let line = core::str::from_utf8(&response[..line_end]).ok()?;
    let mut parts = line.split(' ');
    if !parts.next()?.starts_with("HTTP/1.") {
        return None;
    }
    parts.next()?.parse().ok()
}

/// Whether a status means the Hub has the picture.
pub const fn stored(status: u16) -> bool {
    matches!(status, 200 | 201)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grant_url_becomes_a_put_head() {
        let t = parse_url("http://192.168.1.10:8091/ingest/v1/captures/abc").unwrap();
        assert_eq!(t.port, 8091);
        let head = put_head(&t, "tok", 1234, Some("aa")).unwrap();
        assert!(head.starts_with("PUT /ingest/v1/captures/abc HTTP/1.1\r\n"));
        assert!(head.contains("Content-Length: 1234\r\n"));
        assert!(head.contains("X-Rhizo-Sha256: aa\r\n"));
        assert!(head.ends_with("\r\n\r\n"));
        assert!(put_head(&t, "bad\r\nX: y", 1, None).is_none());
    }

    #[test]
    fn only_plain_local_style_urls_are_accepted() {
        assert!(parse_url("https://hub/x").is_none());
        assert!(parse_url("http://user:pw@hub/x").is_none());
        assert!(parse_url("http://hub:notaport/x").is_none());
        assert_eq!(parse_url("http://hub").unwrap().path, "/");
    }

    #[test]
    fn the_status_line_is_read() {
        assert_eq!(status(b"HTTP/1.1 201 Created\r\n\r\n"), Some(201));
        assert_eq!(status(b"HTTP/1.1 20"), None);
        assert!(stored(200) && stored(201) && !stored(409));
    }
}
