//! The key exchange the Cloud client really negotiates (ADR-028), checked on
//! the server side of a real TLS 1.3 handshake, not from the preference order.
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]
use rhizo_cloud_client::{CloudClient, Transport, tls_config};
use rustls::{NamedGroup, crypto::aws_lc_rs::kx_group};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::{TlsAcceptor, TlsConnector};

struct Server {
    port: u16,
    root: rustls::RootCertStore,
    /// The group of every completed handshake.
    groups: Arc<Mutex<Vec<NamedGroup>>>,
}

/// A TLS 1.3 server for "localhost" offering only `groups`, answering any
/// request with a tiny HTTP response.
async fn server(groups: Vec<&'static dyn rustls::crypto::SupportedKxGroup>) -> Server {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let der = cert.cert.der().clone();
    let key = rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der()).unwrap();
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    provider.kx_groups = groups;
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![der.clone()], key)
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let acceptor = acceptor.clone();
            let record = record.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let group = tls
                    .get_ref()
                    .1
                    .negotiated_key_exchange_group()
                    .map(|g| g.name());
                record.lock().unwrap().extend(group);
                let mut buf = [0u8; 2048];
                let _ = tls.read(&mut buf).await;
                let body = br#"{"results":[]}"#;
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = tls.write_all(head.as_bytes()).await;
                let _ = tls.write_all(body).await;
                let _ = tls.shutdown().await;
            });
        }
    });
    let mut root = rustls::RootCertStore::empty();
    root.add(der).unwrap();
    Server {
        port,
        root,
        groups: seen,
    }
}

/// One handshake with the client's own TLS configuration. `None`: refused.
async fn handshake(server: &Server, transport: Transport) -> Option<NamedGroup> {
    let config = tls_config(transport, Some(server.root.clone())).unwrap();
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", server.port))
        .await
        .unwrap();
    let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let tls = TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .ok()?;
    tls.get_ref()
        .1
        .negotiated_key_exchange_group()
        .map(|g| g.name())
}

const PREFER: Transport = Transport {
    plain_http_on_local_network: false,
    require_post_quantum: false,
};
const ONLY_PQ: Transport = Transport {
    plain_http_on_local_network: false,
    require_post_quantum: true,
};

#[tokio::test]
async fn the_hybrid_group_is_negotiated_where_the_server_has_it() {
    // A server that would rather use X25519: the client's choice still wins.
    let s = server(vec![kx_group::X25519, kx_group::X25519MLKEM768]).await;
    assert_eq!(
        handshake(&s, PREFER).await,
        Some(NamedGroup::X25519MLKEM768)
    );
    assert_eq!(
        handshake(&s, ONLY_PQ).await,
        Some(NamedGroup::X25519MLKEM768)
    );
}

#[tokio::test]
async fn a_classical_server_gets_x25519_unless_post_quantum_is_required() {
    let s = server(vec![kx_group::X25519, kx_group::SECP256R1]).await;
    assert_eq!(
        handshake(&s, PREFER).await,
        Some(NamedGroup::X25519),
        "the default falls back"
    );
    assert_eq!(
        handshake(&s, ONLY_PQ).await,
        None,
        "production refuses the classical fallback"
    );
}

#[tokio::test]
async fn the_cloud_client_itself_negotiates_the_hybrid_group() {
    let s = server(vec![kx_group::X25519, kx_group::X25519MLKEM768]).await;
    let base = format!("https://localhost:{}/", s.port);
    for transport in [PREFER, ONLY_PQ] {
        let client = CloudClient::with_transport(
            &base,
            "hub-01",
            Duration::from_secs(5),
            transport,
            Some(s.root.clone()),
        )
        .unwrap()
        .with_token("t");
        client.send_batch(&[]).await.unwrap();
    }
    assert_eq!(
        *s.groups.lock().unwrap(),
        [NamedGroup::X25519MLKEM768, NamedGroup::X25519MLKEM768]
    );
    // Against a classical server the production client sends nothing at all.
    let classical = server(vec![kx_group::X25519]).await;
    let base = format!("https://localhost:{}/", classical.port);
    let strict = CloudClient::with_transport(
        &base,
        "hub-01",
        Duration::from_secs(5),
        ONLY_PQ,
        Some(classical.root.clone()),
    )
    .unwrap();
    assert!(strict.send_batch(&[]).await.is_err());
    assert!(classical.groups.lock().unwrap().is_empty());
}

/// Against a public server that offers the hybrid group. Needs the internet,
/// so it runs only on request: `cargo test -p rhizo-cloud-client -- --ignored`.
#[tokio::test]
#[ignore = "needs the internet"]
async fn a_public_server_negotiates_the_hybrid_group() {
    let config = tls_config(ONLY_PQ, None).unwrap();
    let tcp = tokio::net::TcpStream::connect(("cloudflare.com", 443))
        .await
        .unwrap();
    let name = rustls::pki_types::ServerName::try_from("cloudflare.com").unwrap();
    let tls = TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .unwrap();
    assert_eq!(
        tls.get_ref()
            .1
            .negotiated_key_exchange_group()
            .map(|g| g.name()),
        Some(NamedGroup::X25519MLKEM768)
    );
}
