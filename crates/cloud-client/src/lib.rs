//! Typed client for the optional append-only cloud history service.
#![forbid(unsafe_code)]
#![allow(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use chrono::{DateTime, SecondsFormat, Utc};
pub use reqwest::Url;
use reqwest::{Client, StatusCode};
use rhizo_telemetry::{Classify, FailureKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;
use thiserror::Error;
use uuid::Uuid;

/// One immutable fact waiting in the Hub outbox.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OutboxEvent {
    pub event_id: Uuid,
    pub kind: String,
    pub occurred_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plant_id: Option<String>,
    pub payload: Value,
}

/// Per-event cloud ingestion outcome.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum EventResult {
    Accepted { event_id: Uuid },
    Duplicate { event_id: Uuid },
    Rejected { event_id: Uuid, error: String },
}

#[derive(Serialize)]
struct Batch<'a> {
    events: &'a [OutboxEvent],
}
#[derive(Deserialize)]
struct BatchResult {
    results: Vec<EventResult>,
}

/// Classifiable cloud transport failure.
#[derive(Debug, Error)]
pub enum CloudError {
    #[error("cloud transport failed: {0}")]
    Transport(#[from] reqwest::Error),
    #[error("cloud server returned {status}")]
    Server { status: u16 },
    #[error("cloud rejected the batch envelope with {status}")]
    BadRequest { status: u16 },
    /// The token is missing or wrong. Fixing it is a configuration step, so
    /// nothing is set aside meanwhile: the data waits and is retried.
    #[error("cloud refused the token ({status})")]
    Unauthorized { status: u16 },
    #[error("cloud rate limited the Hub")]
    RateLimited { retry_after: Option<Duration> },
    #[error("invalid cloud value: {0}")]
    Invalid(String),
}

impl Classify for CloudError {
    fn classify(&self) -> FailureKind {
        match self {
            Self::Transport(_)
            | Self::Server { .. }
            | Self::RateLimited { .. }
            | Self::Unauthorized { .. } => FailureKind::Transient,
            Self::BadRequest { .. } | Self::Invalid(_) => FailureKind::Permanent,
        }
    }
}

/// Reusable connection-pooled cloud client, owned only by the drain task.
#[derive(Clone)]
pub struct CloudClient {
    base: Url,
    http: Client,
    hub_id: String,
    /// Sent with every request; [`CloudClient::new`] refuses an address where
    /// it could travel in clear text across the internet.
    token: Option<String>,
}

/// One photo of a plant on its way to the Cloud.
#[derive(Clone, Debug)]
pub struct PhotoUpload<'a> {
    pub photo_id: &'a str,
    pub plant_id: &'a str,
    pub sha256: &'a str,
    pub taken_at: &'a str,
    pub width: u32,
    pub height: u32,
    pub bytes: &'a [u8],
}

/// How the Hub may reach the Cloud (ADR-028).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transport {
    /// Plain HTTP to a local host (loopback, private address, Docker name).
    /// Only for a trusted local bench, set explicitly; never across the internet.
    pub plain_http_on_local_network: bool,
    /// Only the hybrid `X25519MLKEM768` key exchange: no classical fallback.
    /// A server without it is refused. For production.
    pub require_post_quantum: bool,
}

/// Whether a host is on this computer or the local network.
#[must_use]
pub fn local_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Some(url::Host::Ipv6(ip)) => {
            ip.is_loopback()
                || (ip.segments()[0] & 0xfe00) == 0xfc00
                || (ip.segments()[0] & 0xffc0) == 0xfe80
        }
        Some(url::Host::Domain(name)) => name == "localhost" || !name.contains('.'),
        None => false,
    }
}

/// Whether this policy lets private data (history, photos, the token) travel
/// to this address: HTTPS anywhere, plain HTTP only when the bench allowed it
/// and only to a local host.
#[must_use]
pub fn allowed(url: &Url, transport: Transport) -> bool {
    match url.scheme() {
        "https" => true,
        "http" => {
            transport.plain_http_on_local_network
                && !transport.require_post_quantum
                && local_host(url)
        }
        _ => false,
    }
}

/// The TLS configuration of every Cloud request: TLS 1.3 only, the aws-lc-rs
/// provider, the hybrid group first or alone, and the platform's trust store
/// unless test roots are given.
///
/// # Errors
/// If the library refuses the configuration.
pub fn tls_config(
    transport: Transport,
    roots: Option<rustls::RootCertStore>,
) -> Result<rustls::ClientConfig, CloudError> {
    use rustls_platform_verifier::BuilderVerifierExt as _;
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    if transport.require_post_quantum {
        provider.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768];
    }
    let builder = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| CloudError::Invalid(e.to_string()))?;
    let config = match roots {
        Some(roots) => builder.with_root_certificates(roots).with_no_client_auth(),
        None => builder
            .with_platform_verifier()
            .map_err(|e| CloudError::Invalid(e.to_string()))?
            .with_no_client_auth(),
    };
    Ok(config)
}

impl CloudClient {
    /// A client for HTTPS only, with the hybrid key exchange preferred.
    ///
    /// # Errors
    /// For an address that is not HTTPS.
    pub fn new(
        base: &str,
        hub_id: impl Into<String>,
        timeout: Duration,
    ) -> Result<Self, CloudError> {
        Self::with_transport(base, hub_id, timeout, Transport::default(), None)
    }

    /// A client that may also use plain HTTP to a local host: the trusted
    /// local bench and tests only.
    ///
    /// # Errors
    /// As [`CloudClient::with_transport`].
    pub fn local(
        base: &str,
        hub_id: impl Into<String>,
        timeout: Duration,
    ) -> Result<Self, CloudError> {
        let transport = Transport {
            plain_http_on_local_network: true,
            require_post_quantum: false,
        };
        Self::with_transport(base, hub_id, timeout, transport, None)
    }

    /// A client with an explicit policy, and test roots instead of the
    /// platform's trust store where given.
    ///
    /// # Errors
    /// For an address the policy does not allow, or a TLS configuration the
    /// library refuses.
    pub fn with_transport(
        base: &str,
        hub_id: impl Into<String>,
        timeout: Duration,
        transport: Transport,
        roots: Option<rustls::RootCertStore>,
    ) -> Result<Self, CloudError> {
        let base = Url::parse(base).map_err(|e| CloudError::Invalid(e.to_string()))?;
        // History, photos and the token are private: never in clear text across
        // the internet, and plain HTTP only where the bench said so (ADR-028).
        if !allowed(&base, transport) {
            return Err(CloudError::Invalid(
                "the Cloud is reached over HTTPS; plain HTTP only to a local host on a bench that allows it"
                    .into(),
            ));
        }
        let http = Client::builder()
            .timeout(timeout)
            .use_preconfigured_tls(tls_config(transport, roots)?)
            .build()?;
        Ok(Self {
            base,
            http,
            hub_id: hub_id.into(),
            token: None,
        })
    }

    /// The bearer token the Cloud asks for with photos. Empty means none.
    #[must_use]
    pub fn with_token(mut self, token: &str) -> Self {
        self.token = (!token.is_empty()).then(|| token.to_owned());
        self
    }

    fn photo_url(&self, photo_id: &str) -> Result<Url, CloudError> {
        self.base
            .join(&format!("api/v1/hubs/{}/photos/{photo_id}", self.hub_id))
            .map_err(|e| CloudError::Invalid(e.to_string()))
    }

    fn authorised(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    /// Stores one photo. The Cloud checks the checksum; the same photo with the
    /// same checksum again is a duplicate, never a second copy.
    pub async fn put_photo(&self, photo: &PhotoUpload<'_>) -> Result<(), CloudError> {
        let url = self.photo_url(photo.photo_id)?;
        let request = self
            .http
            .put(url)
            .header(reqwest::header::CONTENT_TYPE, "image/jpeg")
            .header("x-rhizo-sha256", photo.sha256)
            .header("x-rhizo-plant-id", photo.plant_id)
            .header("x-rhizo-taken-at", photo.taken_at)
            .header("x-rhizo-size", format!("{}x{}", photo.width, photo.height))
            .body(photo.bytes.to_vec());
        check(self.authorised(request).send().await?).await
    }

    /// Deletes one photo. A photo the Cloud never had is deleted too.
    pub async fn delete_photo(&self, photo_id: &str) -> Result<(), CloudError> {
        let url = self.photo_url(photo_id)?;
        check(self.authorised(self.http.delete(url)).send().await?).await
    }

    /// Sends one already-selected outbox batch.
    pub async fn send_batch(&self, events: &[OutboxEvent]) -> Result<Vec<EventResult>, CloudError> {
        let url = self
            .base
            .join(&format!("api/v1/hubs/{}/events", self.hub_id))
            .map_err(|e| CloudError::Invalid(e.to_string()))?;
        let response = self
            .authorised(self.http.post(url).json(&Batch { events }))
            .send()
            .await?;
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|value| {
                    // HTTP-date Retry-After values are relative to wall time;
                    // this client is outside every Hub decision path.
                    #[allow(clippy::disallowed_methods)]
                    let now = std::time::SystemTime::now();
                    parse_retry_after(value, now)
                });
            return Err(CloudError::RateLimited { retry_after });
        }
        if status.is_server_error() {
            return Err(CloudError::Server {
                status: status.as_u16(),
            });
        }
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(CloudError::Unauthorized {
                status: status.as_u16(),
            });
        }
        if status.is_client_error() {
            return Err(CloudError::BadRequest {
                status: status.as_u16(),
            });
        }
        Ok(response.json::<BatchResult>().await?.results)
    }
}

/// The error of an answer, as for event batches.
async fn check(response: reqwest::Response) -> Result<(), CloudError> {
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(CloudError::RateLimited { retry_after: None });
    }
    if status.is_server_error() {
        return Err(CloudError::Server {
            status: status.as_u16(),
        });
    }
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(CloudError::Unauthorized {
            status: status.as_u16(),
        });
    }
    if status.is_client_error() {
        return Err(CloudError::BadRequest {
            status: status.as_u16(),
        });
    }
    Ok(())
}

fn parse_retry_after(value: &str, now: std::time::SystemTime) -> Option<Duration> {
    if let Ok(seconds) = value.trim().parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    httpdate::parse_http_date(value)
        .ok()
        .map(|deadline| deadline.duration_since(now).unwrap_or(Duration::ZERO))
}

/// Converts integer milliseconds to RFC 3339 UTC without precision loss.
pub fn millis_to_rfc3339(value: i64) -> Result<String, CloudError> {
    DateTime::<Utc>::from_timestamp_millis(value)
        .map(|v| v.to_rfc3339_opts(SecondsFormat::Millis, true))
        .ok_or_else(|| CloudError::Invalid(format!("timestamp {value} is out of range")))
}

/// Converts RFC 3339 back to exact integer milliseconds.
pub fn rfc3339_to_millis(value: &str) -> Result<i64, CloudError> {
    DateTime::parse_from_rfc3339(value)
        .map(|v| v.timestamp_millis())
        .map_err(|e| CloudError::Invalid(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    proptest! {
        #[test]
        fn time_roundtrip_is_exact_to_the_millisecond(ms in -62_135_596_800_000i64..253_402_300_799_999i64) {
            let encoded = millis_to_rfc3339(ms).unwrap();
            prop_assert!(encoded.ends_with('Z'));
            prop_assert_eq!(rfc3339_to_millis(&encoded).unwrap(), ms);
        }
    }
    #[test]
    fn time_boundaries_and_subseconds_are_preserved() {
        for value in [
            -2_208_988_799_123,
            -1,
            0,
            1_787_999_999_987,
            253_402_300_799_999,
        ] {
            assert_eq!(
                rfc3339_to_millis(&millis_to_rfc3339(value).unwrap()).unwrap(),
                value
            );
        }
    }
    #[test]
    fn the_hybrid_post_quantum_key_exchange_is_offered_first() {
        let first = rustls::crypto::aws_lc_rs::DEFAULT_KX_GROUPS[0].name();
        assert_eq!(first, rustls::NamedGroup::X25519MLKEM768);
        assert!(
            CloudClient::new(
                "http://cloud.example.org/",
                "hub-01",
                Duration::from_secs(1)
            )
            .is_err()
        );
        assert!(
            CloudClient::new(
                "https://cloud.example.org/",
                "hub-01",
                Duration::from_secs(1)
            )
            .is_ok()
        );
        // Plain HTTP only where the bench allowed it, and only to a local host.
        assert!(
            CloudClient::new("http://cloud-api:8081/", "hub-01", Duration::from_secs(1)).is_err()
        );
        assert!(
            CloudClient::local("http://cloud-api:8081/", "hub-01", Duration::from_secs(1)).is_ok()
        );
        assert!(
            CloudClient::local(
                "http://cloud.example.org/",
                "hub-01",
                Duration::from_secs(1)
            )
            .is_err()
        );
    }

    #[test]
    fn photos_never_cross_the_internet_unencrypted() {
        let bench = Transport {
            plain_http_on_local_network: true,
            require_post_quantum: false,
        };
        let ok = |u: &str| allowed(&Url::parse(u).unwrap(), bench);
        let strict = |u: &str| allowed(&Url::parse(u).unwrap(), Transport::default());
        assert!(strict("https://cloud.example.org/"));
        assert!(
            !strict("http://127.0.0.1:8081/"),
            "plain HTTP needs the bench's explicit yes"
        );
        let pq = Transport {
            plain_http_on_local_network: true,
            require_post_quantum: true,
        };
        assert!(
            !allowed(&Url::parse("http://cloud-api:8081/").unwrap(), pq),
            "post-quantum only means TLS"
        );
        assert!(ok("https://cloud.example.org/"));
        assert!(ok("http://cloud-api:8081/"));
        assert!(ok("http://localhost:8081/"));
        assert!(ok("http://127.0.0.1:8081/"));
        assert!(ok("http://192.168.178.20:8081/"));
        assert!(ok("http://[::1]:8081/"));
        assert!(!ok("http://cloud.example.org/"));
        assert!(!ok("http://8.8.8.8/"));
        assert!(!ok("ftp://cloud-api/"));
    }

    #[test]
    fn every_error_is_classified() {
        assert_eq!(
            CloudError::Server { status: 503 }.classify(),
            FailureKind::Transient
        );
        assert_eq!(
            CloudError::RateLimited {
                retry_after: Some(Duration::from_secs(4))
            }
            .classify(),
            FailureKind::Transient
        );
        assert_eq!(
            CloudError::Unauthorized { status: 401 }.classify(),
            FailureKind::Transient,
            "a wrong token never sets history aside"
        );
        assert_eq!(
            CloudError::BadRequest { status: 400 }.classify(),
            FailureKind::Permanent
        );
        assert_eq!(
            CloudError::Invalid("bad".into()).classify(),
            FailureKind::Permanent
        );
    }
    #[test]
    fn retry_after_delta_seconds_is_parsed() {
        let now = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert_eq!(
            parse_retry_after("120", now),
            Some(Duration::from_secs(120))
        );
        let deadline = now + Duration::from_secs(45);
        assert_eq!(
            parse_retry_after(&httpdate::fmt_http_date(deadline), now),
            Some(Duration::from_secs(45))
        );
        assert_eq!(parse_retry_after("not-a-delay", now), None);
    }
}
