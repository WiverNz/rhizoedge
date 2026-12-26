//! Outbound HTTP webhooks. The destination is resolved once, every address is
//! checked against the configured scope, and the request is pinned to those
//! addresses, so a DNS answer cannot change between the check and the request
//! (rebinding). No redirects, bounded time and response size.
use super::delivery::Outcome;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

/// Webhook settings. The HMAC or bearer secret is kept in its own file.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Config {
    pub(super) enabled: bool,
    pub(super) url: String,
    /// "local": private network addresses only (a home server, Node-RED).
    /// "external": public addresses over HTTPS only.
    pub(super) scope: String,
    /// "hmac" (X-Rhizo-Signature), "bearer" (Authorization) or "none".
    pub(super) auth: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            url: String::new(),
            scope: "local".into(),
            auth: "hmac".into(),
        }
    }
}

impl Config {
    pub(super) fn valid(&self) -> bool {
        matches!(self.scope.as_str(), "local" | "external")
            && matches!(self.auth.as_str(), "hmac" | "bearer" | "none")
            && self.url.len() <= 512
            && (self.url.is_empty() || target(&self.url, &self.scope).is_some())
            && (!self.enabled || !self.url.is_empty())
    }
}

/// Scheme and form check only; addresses are checked at each send.
fn target(url: &str, scope: &str) -> Option<reqwest::Url> {
    let u = reqwest::Url::parse(url).ok()?;
    let scheme_ok = match scope {
        "external" => u.scheme() == "https",
        _ => matches!(u.scheme(), "http" | "https"),
    };
    (scheme_ok
        && u.host().is_some()
        && u.username().is_empty()
        && u.password().is_none()
        && u.fragment().is_none())
    .then_some(u)
}

/// Whether an address may be contacted in this scope. Loopback is refused in
/// both: inside the Hub's container it is the Hub itself, whose API has no
/// login. Link-local covers cloud metadata endpoints.
pub(super) fn permitted(scope: &str, ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    };
    let never = ip.is_loopback() || ip.is_unspecified() || ip.is_multicast();
    let (private, special) = match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            (
                v4.is_private() || (a == 100 && (64..128).contains(&b)),
                v4.is_link_local()
                    || v4.is_broadcast()
                    || v4.is_documentation()
                    || a == 0
                    || a >= 240
                    || (a == 192 && b == 0)
                    || (a == 198 && (18..20).contains(&b)),
            )
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            (
                (first & 0xfe00) == 0xfc00,
                (first & 0xffc0) == 0xfe80 || first == 0x2001 && v6.segments()[1] == 0x0db8,
            )
        }
    };
    if never || special {
        return false;
    }
    match scope {
        "external" => !private,
        _ => private,
    }
}

/// HMAC-SHA256 (RFC 2104) over the existing SHA-256; no new crypto crate.
pub(super) fn hmac(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let pad = |byte: u8| block.map(|b| b ^ byte);
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(message)
        .finalize();
    Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize()
        .into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Resolve, check every address, then deliver to the checked addresses only.
pub(super) async fn send(
    c: &Config,
    secret: Option<&str>,
    id: i64,
    body: &[u8],
    now: i64,
    timeout: Duration,
) -> Outcome {
    send_via(c, secret, id, body, now, timeout, |host, port| async move {
        tokio::net::lookup_host((host.as_str(), port))
            .await
            .map(Iterator::collect)
    })
    .await
}

/// As [`send`], with the resolver given: tests stand in for a resolver that
/// hangs or answers with an address the scope forbids.
#[allow(clippy::too_many_arguments)]
pub(super) async fn send_via<F, Fut>(
    c: &Config,
    secret: Option<&str>,
    id: i64,
    body: &[u8],
    now: i64,
    timeout: Duration,
    lookup: F,
) -> Outcome
where
    F: FnOnce(String, u16) -> Fut,
    Fut: std::future::Future<Output = std::io::Result<Vec<SocketAddr>>>,
{
    let Some(url) = target(&c.url, &c.scope) else {
        return Outcome::Failed;
    };
    let Some(host) = url
        .host_str()
        .map(|h| h.trim_matches(['[', ']']).to_owned())
    else {
        return Outcome::Failed;
    };
    let port = url.port_or_known_default().unwrap_or(443);
    let addrs: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        // A resolver that hangs is cut off; one that fails is retried later.
        Err(_) => {
            match tokio::time::timeout(Duration::from_secs(5), lookup(host.clone(), port)).await {
                Ok(Ok(found)) => found,
                _ => return Outcome::Retry(0),
            }
        }
    };
    if addrs.is_empty() || !addrs.iter().all(|a| permitted(&c.scope, a.ip())) {
        // A refused destination is a configuration problem, not a transient one.
        return Outcome::Failed;
    }
    deliver(c, secret, &url, &host, &addrs, id, body, now, timeout).await
}

/// The request itself, to addresses already checked.
#[allow(clippy::too_many_arguments)]
pub(super) async fn deliver(
    c: &Config,
    secret: Option<&str>,
    url: &reqwest::Url,
    host: &str,
    addrs: &[SocketAddr],
    id: i64,
    body: &[u8],
    now: i64,
    timeout: Duration,
) -> Outcome {
    let Ok(client) = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(5))
        .https_only(c.scope == "external")
        .no_proxy()
        .resolve_to_addrs(host, addrs)
        .user_agent("rhizo-edge-hub")
        .build()
    else {
        return Outcome::Retry(0);
    };
    let mut request = client
        .post(url.clone())
        .header("content-type", "application/json")
        .header("x-rhizo-delivery", id.to_string())
        .header("x-rhizo-timestamp", (now / 1000).to_string());
    match (c.auth.as_str(), secret) {
        ("hmac", Some(key)) => {
            let mut signed = format!("{}.", now / 1000).into_bytes();
            signed.extend_from_slice(body);
            request = request.header(
                "x-rhizo-signature",
                format!("sha256={}", hex(&hmac(key.as_bytes(), &signed))),
            );
        }
        ("bearer", Some(key)) => request = request.bearer_auth(key),
        ("none", _) => (),
        // A configured scheme without its secret is never sent unsigned.
        _ => return Outcome::Failed,
    }
    let Ok(mut response) = request.body(body.to_vec()).send().await else {
        return Outcome::Retry(0);
    };
    let code = response.status().as_u16();
    let after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<i64>().ok());
    let mut read = 0usize;
    while let Ok(Some(chunk)) = response.chunk().await {
        read += chunk.len();
        if read > 65536 {
            break;
        }
    }
    match code {
        200..=299 => Outcome::Sent,
        408 | 425 | 429 | 500..=599 => Outcome::Retry(after.unwrap_or(0).clamp(0, 86400)),
        _ => Outcome::Failed,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    const T: Duration = Duration::from_secs(10);

    /// A resolver that never answers, one that fails, and one whose answer
    /// mixes a permitted and a forbidden address (a rebinding attempt).
    #[tokio::test]
    async fn resolution_hangs_fails_or_rebinds() {
        let c = Config {
            enabled: true,
            url: "http://hooks.test:1880/rhizo".into(),
            ..Config::default()
        };
        let started = std::time::Instant::now();
        let hung = send_via(&c, None, 1, b"{}", 0, T, |_, _| std::future::pending()).await;
        assert!(matches!(hung, Outcome::Retry(_)));
        assert!(
            started.elapsed() < Duration::from_secs(7),
            "cut off at five seconds"
        );
        let failed = send_via(&c, None, 1, b"{}", 0, T, |_, _| async {
            Err(std::io::ErrorKind::NotFound.into())
        })
        .await;
        assert!(matches!(failed, Outcome::Retry(_)));
        let mixed = send_via(&c, None, 1, b"{}", 0, T, |_, port| async move {
            Ok(vec![
                SocketAddr::from(([192, 168, 1, 5], port)),
                SocketAddr::from(([127, 0, 0, 1], port)),
            ])
        })
        .await;
        assert!(
            matches!(mixed, Outcome::Failed),
            "one forbidden address refuses the whole answer"
        );
        let metadata = send_via(&c, None, 1, b"{}", 0, T, |_, port| async move {
            Ok(vec![SocketAddr::from(([169, 254, 169, 254], port))])
        })
        .await;
        assert!(matches!(metadata, Outcome::Failed));
    }

    /// A slow receiver is cut off at the request timeout; the bearer secret
    /// is only in its header, never in the body.
    #[tokio::test]
    async fn slow_receiver_and_secret_placement() {
        use axum::{Router, body::Bytes, http::HeaderMap, routing::post};
        let (tx, mut rx) = tokio::sync::mpsc::channel::<(HeaderMap, Bytes)>(4);
        let app = Router::new()
            .route(
                "/slow",
                post(|| async {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    "late"
                }),
            )
            .route(
                "/ok",
                post(move |h: HeaderMap, b: Bytes| {
                    let tx = tx.clone();
                    async move {
                        tx.send((h, b)).await.unwrap();
                        "ok"
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let c = Config {
            enabled: true,
            url: String::new(),
            auth: "bearer".into(),
            ..Config::default()
        };
        let url = |p: &str| {
            reqwest::Url::parse(&format!("http://hooks.test:{}{p}", addr.port())).unwrap()
        };
        let started = std::time::Instant::now();
        let slow = deliver(
            &c,
            Some("b3arer-secret-value"),
            &url("/slow"),
            "hooks.test",
            &[addr],
            1,
            b"{}",
            0,
            Duration::from_millis(300),
        )
        .await;
        assert!(matches!(slow, Outcome::Retry(_)));
        assert!(started.elapsed() < Duration::from_secs(3));
        let ok = deliver(
            &c,
            Some("b3arer-secret-value"),
            &url("/ok"),
            "hooks.test",
            &[addr],
            1,
            br#"{"kind":"x"}"#,
            0,
            T,
        )
        .await;
        assert!(matches!(ok, Outcome::Sent));
        let (h, body) = rx.recv().await.unwrap();
        assert_eq!(h["authorization"], "Bearer b3arer-secret-value");
        assert!(!String::from_utf8_lossy(&body).contains("b3arer"));
    }

    #[test]
    fn rfc4231_case_2() {
        assert_eq!(
            hex(&hmac(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn scopes() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        for bad in [
            "127.0.0.1",
            "::1",
            "0.0.0.0",
            "169.254.169.254",
            "::ffff:127.0.0.1",
            "224.0.0.1",
            "fe80::1",
        ] {
            assert!(
                !permitted("local", ip(bad)) && !permitted("external", ip(bad)),
                "{bad}"
            );
        }
        for local in [
            "192.168.1.5",
            "10.0.0.2",
            "172.16.4.4",
            "fd00::5",
            "100.64.1.1",
            "::ffff:192.168.0.9",
        ] {
            assert!(
                permitted("local", ip(local)) && !permitted("external", ip(local)),
                "{local}"
            );
        }
        for public in ["1.1.1.1", "2606:4700::1111"] {
            assert!(
                permitted("external", ip(public)) && !permitted("local", ip(public)),
                "{public}"
            );
        }
        assert!(target("http://example.com/x", "external").is_none());
        assert!(target("https://user:pw@example.com/", "external").is_none());
        assert!(target("http://192.168.1.5:1880/rhizo", "local").is_some());
    }

    #[tokio::test]
    async fn signed_delivery_to_a_test_server() {
        use axum::{Router, body::Bytes, http::HeaderMap, routing::post};
        let (tx, mut rx) = tokio::sync::mpsc::channel::<(HeaderMap, Bytes)>(4);
        let app = Router::new()
            .route(
                "/ok",
                post(move |h: HeaderMap, b: Bytes| {
                    let tx = tx.clone();
                    async move {
                        tx.send((h, b)).await.unwrap();
                        "ok"
                    }
                }),
            )
            .route(
                "/busy",
                post(|| async { (axum::http::StatusCode::SERVICE_UNAVAILABLE, "") }),
            )
            .route("/gone", post(|| async { axum::http::StatusCode::GONE }))
            .route(
                "/moved",
                post(|| async { axum::response::Redirect::temporary("http://127.0.0.1:1/") }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let c = Config {
            enabled: true,
            url: format!("http://hooks.test:{}/ok", addr.port()),
            ..Config::default()
        };
        let at = |path: &str| {
            reqwest::Url::parse(&format!("http://hooks.test:{}{path}", addr.port())).unwrap()
        };
        let body = br#"{"schema_version":1}"#;
        let outcome = deliver(
            &c,
            Some("k3y"),
            &at("/ok"),
            "hooks.test",
            &[addr],
            7,
            body,
            1_700_000_000_000,
            T,
        )
        .await;
        assert!(matches!(outcome, Outcome::Sent));
        let (headers, got) = rx.recv().await.unwrap();
        assert_eq!(&got[..], body);
        let mut signed = b"1700000000.".to_vec();
        signed.extend_from_slice(body);
        assert_eq!(
            headers["x-rhizo-signature"],
            format!("sha256={}", hex(&hmac(b"k3y", &signed)))
        );
        assert_eq!(headers["x-rhizo-delivery"], "7");
        assert!(matches!(
            deliver(
                &c,
                Some("k"),
                &at("/busy"),
                "hooks.test",
                &[addr],
                1,
                body,
                0,
                T
            )
            .await,
            Outcome::Retry(_)
        ));
        assert!(matches!(
            deliver(
                &c,
                Some("k"),
                &at("/gone"),
                "hooks.test",
                &[addr],
                1,
                body,
                0,
                T
            )
            .await,
            Outcome::Failed
        ));
        // A redirect is not followed and counts as a refusal.
        assert!(matches!(
            deliver(
                &c,
                Some("k"),
                &at("/moved"),
                "hooks.test",
                &[addr],
                1,
                body,
                0,
                T
            )
            .await,
            Outcome::Failed
        ));
        // HMAC configured without its secret: nothing is sent unsigned.
        assert!(matches!(
            deliver(&c, None, &at("/ok"), "hooks.test", &[addr], 1, body, 0, T).await,
            Outcome::Failed
        ));
        // The scope check refuses this loopback server before any request.
        let direct = Config {
            url: format!("http://{addr}/ok"),
            ..c.clone()
        };
        assert!(matches!(
            send(&direct, Some("k"), 1, body, 0, T).await,
            Outcome::Failed
        ));
        assert!(rx.try_recv().is_err());
    }
}
